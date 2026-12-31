//! Per-stream storage in probe time.

use crate::{
    Ns,
    pyramid::{AnyBits, MinMax, Pyramid},
};
use bbench_protocol::Unit;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
    Critical,
}

#[derive(Clone, Copy, Debug)]
pub struct UartChunk {
    pub t0: Ns,
    pub t1: Ns,
    pub offset: usize,
    pub len: usize,
    pub flags: u8,
}

#[derive(Clone, Debug)]
pub struct Line {
    /// Start bit of the first character, end of the last.
    pub t0: Ns,
    pub t1: Ns,
    /// ANSI sequences and control characters removed.
    pub text: String,
    pub severity: Severity,
}

#[derive(Default)]
pub struct UartStore {
    pub baud: u32,
    pub data: Vec<u8>,
    pub chunks: Vec<UartChunk>,
    pub lines: Vec<Line>,
    open: Vec<u8>,
    open_t: (Ns, Ns),
}

const MAX_LINE: usize = 4096;

impl UartStore {
    pub fn new(baud: u32) -> Self {
        Self { baud, ..Default::default() }
    }
    /// Returns the index of the first line completed by this chunk.
    pub fn push(&mut self, t0: Ns, t1: Ns, bytes: &[u8], flags: u8) -> usize {
        let done = self.lines.len();
        if bytes.is_empty() {
            return done;
        }
        self.chunks.push(UartChunk { t0, t1, offset: self.data.len(), len: bytes.len(), flags });
        self.data.extend_from_slice(bytes);
        let step = (t1 - t0) as f64 / bytes.len() as f64;
        for (i, &b) in bytes.iter().enumerate() {
            let t = t0 + (i as f64 * step) as Ns;
            if self.open.is_empty() {
                self.open_t.0 = t;
            }
            if b == b'\n' || self.open.len() >= MAX_LINE {
                self.close_line();
            } else {
                self.open.push(b);
                self.open_t.1 = t + step as Ns;
            }
        }
        done
    }

    /// Text received after the last newline: a prompt, or a crash mid-line.
    pub fn open_line(&self) -> Option<Line> {
        (!self.open.is_empty()).then(|| self.make_line()).filter(|l| !l.text.is_empty())
    }
    fn make_line(&self) -> Line {
        let text = clean(&self.open);
        Line { t0: self.open_t.0, t1: self.open_t.1, severity: crate::analyze::classify(&text), text }
    }
    /// Also used at a gap, so text from both sides is never joined.
    pub fn close_line(&mut self) {
        let line = self.make_line();
        self.open.clear();
        if !line.text.trim().is_empty() {
            self.lines.push(line);
        }
    }
}

/// Strip CSI/OSC escapes and controls, decode as UTF-8 with replacement.
fn clean(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut it = raw.iter().copied().peekable();
    while let Some(b) = it.next() {
        match b {
            0x1B => match it.next() {
                Some(b'[') => while it.next().is_some_and(|c| !(0x40..=0x7E).contains(&c)) {},
                Some(b']') => while it.next().is_some_and(|c| c != 0x07 && c != 0x1B) {},
                _ => {}
            },
            b'\t' => out.extend_from_slice(b"    "),
            0..0x20 | 0x7F => {}
            _ => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).trim_end().to_owned()
}

/// Changes on one port. Outside `known` the level is genuinely unknown.
#[derive(Default)]
pub struct EdgeStore {
    pub names: Vec<String>,
    pub t: Vec<Ns>,
    pub state: Vec<u32>,
    toggled: Pyramid<AnyBits>,
    pub known: Vec<Range<Ns>>,
    /// Data was lost: the next observation starts a new known region.
    broken: bool,
}

impl EdgeStore {
    pub fn new(names: Vec<String>) -> Self {
        Self { names, ..Default::default() }
    }
    /// Assert a state without implying a transition when it follows a gap.
    pub fn observe(&mut self, t: Ns, state: u32) {
        let t = self.t.last().map_or(t, |&l| t.max(l));
        match self.known.last_mut() {
            Some(k) if !self.broken => {
                k.end = k.end.max(t);
                let prev = *self.state.last().unwrap();
                if prev != state {
                    self.push(t, state, prev ^ state);
                }
            }
            _ => {
                self.broken = false;
                self.known.push(t..t);
                self.push(t, state, 0);
            }
        }
    }
    fn push(&mut self, t: Ns, state: u32, toggled: u32) {
        self.t.push(t);
        self.state.push(state);
        self.toggled.push(toggled);
    }
    pub fn mark_lost(&mut self) {
        self.broken = true;
    }

    /// The newest data was lost, so the level is not known to have held.
    pub fn is_broken(&self) -> bool {
        self.broken
    }
    /// Time, new state and lines that toggled. None toggle where a known region begins.
    pub fn change(&self, i: usize) -> (Ns, u32, u32) {
        (self.t[i], self.state[i], self.toggled.leaves()[i])
    }

    /// Index range of changes with `r.start <= t < r.end`.
    pub fn range(&self, r: Range<Ns>) -> Range<usize> {
        self.t.partition_point(|&t| t < r.start)..self.t.partition_point(|&t| t < r.end)
    }
    /// Which lines toggled at least once among these changes.
    pub fn toggled(&self, r: Range<usize>) -> u32 {
        self.toggled.query(r).map_or(0, |b| b.0)
    }
    pub fn state_at(&self, t: Ns) -> Option<u32> {
        let k = self.known.partition_point(|k| k.start <= t).checked_sub(1)?;
        if t > self.known[k].end {
            return None;
        }
        Some(self.state[self.t.partition_point(|&x| x <= t) - 1])
    }
    /// Next (`forward`) or previous transition of one line strictly beyond `t`.
    pub fn seek_edge(&self, bit: usize, t: Ns, forward: bool) -> Option<Ns> {
        let hit = |i: &usize| self.toggled.leaves()[*i] >> bit & 1 == 1;
        let i = if forward {
            (self.t.partition_point(|&x| x <= t)..self.t.len()).find(hit)
        } else {
            (0..self.t.partition_point(|&x| x < t)).rev().find(hit)
        };
        i.map(|i| self.t[i])
    }
    /// Transitions of one line inside a time range, as `(t, new level)`.
    pub fn transitions(&self, bit: usize, r: Range<Ns>) -> impl Iterator<Item = (Ns, bool)> + '_ {
        self.range(r).filter(move |&i| self.toggled.leaves()[i] >> bit & 1 == 1).map(move |i| (self.t[i], self.state[i] >> bit & 1 == 1))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub t0: Ns,
    pub dt: f64,
    pub first: usize,
    pub len: usize,
}
impl Segment {
    pub fn end(&self) -> Ns {
        self.t0 + (self.len as f64 * self.dt) as Ns
    }
    /// Whether `next` starts where this one ends, apart from the rounding of ticks.
    pub fn meets(&self, next: &Segment) -> bool {
        ((next.t0 - self.end()) as f64).abs() < (self.dt.min(next.dt) * 0.75).max(2_000.0)
    }
    pub fn time_of(&self, index: usize) -> Ns {
        self.t0 + ((index - self.first) as f64 * self.dt) as Ns
    }
}

pub struct AnalogStore {
    pub unit: Unit,
    /// Printed after a value.
    pub symbol: String,
    pub scale: f64,
    pub offset: f64,
    pub segments: Vec<Segment>,
    samples: Pyramid<MinMax>,
}

impl AnalogStore {
    pub fn new(unit: Unit, symbol: &str, scale: f64, offset: f64) -> Self {
        Self { unit, symbol: symbol.to_owned(), scale, offset, segments: vec![], samples: Pyramid::default() }
    }
    pub fn push(&mut self, t0: Ns, dt: f64, samples: impl Iterator<Item = u16>) {
        let first = self.samples.leaves().len();
        samples.for_each(|s| self.samples.push(s));
        let len = self.samples.leaves().len() - first;
        if len == 0 {
            return;
        }
        match self.segments.last_mut() {
            // Tick rounding moves block starts slightly; that is not a hole.
            Some(s) if (s.dt - dt).abs() < 1e-6 && ((s.end() - t0) as f64).abs() < dt * 0.75 => s.len += len,
            _ => self.segments.push(Segment { t0, dt, first, len }),
        }
    }
    pub fn volts(&self, raw: u16) -> f64 {
        raw as f64 * self.scale + self.offset
    }
    pub fn raw(&self) -> &[u16] {
        self.samples.leaves()
    }
    pub fn segments_in(&self, r: Range<Ns>) -> &[Segment] {
        let a = self.segments.partition_point(|s| s.end() < r.start);
        let b = self.segments.partition_point(|s| s.t0 < r.end);
        &self.segments[a.min(b)..b]
    }
    /// Sample indices of one segment that fall in a time range.
    pub fn indices(s: &Segment, r: &Range<Ns>) -> Range<usize> {
        let at = |t: Ns| (((t - s.t0) as f64 / s.dt).ceil().max(0.0) as usize).min(s.len);
        s.first + at(r.start)..s.first + at(r.end)
    }
    pub fn min_max_idx(&self, r: Range<usize>) -> Option<(f64, f64)> {
        let m = self.samples.query(r)?;
        let (a, b) = (self.volts(m.0), self.volts(m.1));
        Some((a.min(b), a.max(b)))
    }
    pub fn min_max(&self, r: Range<Ns>) -> Option<(f64, f64)> {
        self.segments_in(r.clone())
            .iter()
            .filter_map(|s| self.min_max_idx(Self::indices(s, &r)))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }
    pub fn mean(&self, r: Range<Ns>) -> Option<f64> {
        let (mut sum, mut n) = (0u64, 0u64);
        for s in self.segments_in(r.clone()) {
            for &v in &self.raw()[Self::indices(s, &r)] {
                sum += v as u64;
                n += 1;
            }
        }
        (n > 0).then_some(sum as f64 / n as f64 * self.scale + self.offset)
    }
    pub fn value_at(&self, t: Ns) -> Option<f64> {
        let i = self.segments.partition_point(|s| s.t0 <= t).checked_sub(1)?;
        let s = &self.segments[i];
        let k = ((t - s.t0) as f64 / s.dt) as usize;
        (k < s.len).then(|| self.volts(self.raw()[s.first + k]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_get_interpolated_times_and_lose_escapes() {
        let mut u = UartStore::default();
        u.push(
            1000,
            2000,
            b"[31mab[0m
",
            0,
        );
        u.push(
            2000, 2400, b"cd
e", 0,
        );
        assert_eq!(u.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["ab", "cd"]);
        assert_eq!((u.lines[1].t0, u.lines[1].t1), (2000, 2200));
        assert_eq!(u.open_line().unwrap().text, "e");
    }

    #[test]
    fn unknown_levels_stay_unknown() {
        let mut e = EdgeStore { names: vec!["a".into()], ..Default::default() };
        e.observe(100, 1);
        e.observe(200, 0);
        e.observe(300, 0);
        e.mark_lost();
        e.observe(500, 1);
        assert_eq!([50, 100, 250, 400, 500].map(|t| e.state_at(t)), [None, Some(1), Some(0), None, Some(1)]);
        assert_eq!(e.transitions(0, 0..1000).collect::<Vec<_>>(), [(200, false)], "a gap is not an edge");
        assert_eq!(e.seek_edge(0, 0, true), Some(200));
        e.observe(600, 0);
        assert_eq!(e.known.len(), 2, "one gap opens one new region");
        assert_eq!(e.transitions(0, 0..1000).last(), Some((600, false)));
    }

    #[test]
    fn analog_blocks_join_and_split() {
        let mut a = AnalogStore::new(Unit::Volt, "V", 0.001, 0.0);
        a.push(0, 100.0, [1000u16; 10].into_iter());
        a.push(1001, 100.0, [2000u16; 10].into_iter());
        a.push(5000, 100.0, [3000u16; 10].into_iter());
        assert_eq!(a.segments.len(), 2);
        assert!(!a.segments[0].meets(&a.segments[1]));
        a.push(6_000, 2_500_000.0, [3000u16].into_iter());
        assert!(a.segments[1].meets(&a.segments[2]), "another pace, but no hole");
        a.push(9_000_000, 2_500_000.0, [3000u16].into_iter());
        assert!(!a.segments[2].meets(&a.segments[3]));
        assert_eq!(a.min_max(500..1500), Some((1.0, 2.0)));
        assert_eq!(a.value_at(3000), None);
        assert_eq!(a.value_at(5100), Some(3.0));
    }
}
