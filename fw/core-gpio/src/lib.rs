//! GPIO edge capture. Two ways in, one way out:
//!
//! * interrupt or PIO driven targets push `(ticks, port state)` on every change;
//! * DMA samplers hand whole buffers to [`PackedSampler`], which finds the edges.
#![cfg_attr(not(test), no_std)]

use bbench_core_proto::{CaptureCore, FrameSink, Full, LossTracker, protocol::*};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use heapless::spsc::{Consumer, Producer, Queue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub ticks: u64,
    pub state: u32,
}

pub struct EdgeRing<const N: usize> {
    q: Queue<(Edge, u32), N>,
    lost: AtomicU32,
}
impl<const N: usize> Default for EdgeRing<N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize> EdgeRing<N> {
    pub const fn new() -> Self {
        Self { q: Queue::new(), lost: AtomicU32::new(0) }
    }
    pub fn split(&mut self) -> (EdgeProducer<'_>, EdgeConsumer<'_>) {
        let (p, c) = self.q.split();
        (EdgeProducer { q: p, lost: &self.lost }, EdgeConsumer { q: c, lost: &self.lost })
    }
}

pub struct EdgeProducer<'a> {
    q: Producer<'a, (Edge, u32)>,
    lost: &'a AtomicU32,
}
impl EdgeProducer<'_> {
    pub fn push(&mut self, ticks: u64, state: u32) {
        let lost = self.lost.load(Relaxed);
        if self.q.enqueue((Edge { ticks, state }, lost)).is_err() {
            self.add_lost(1);
        }
    }
    /// Account for samples the hardware dropped before edges could be found in them.
    pub fn add_lost(&mut self, n: u32) {
        // Single producer, so load + store cannot race with another writer.
        self.lost.store(self.lost.load(Relaxed).wrapping_add(n), Relaxed);
    }
}
pub struct EdgeConsumer<'a> {
    q: Consumer<'a, (Edge, u32)>,
    lost: &'a AtomicU32,
}

/// Rejects pulses shorter than `min_ticks`, separately on every line, while
/// keeping the original edge times of everything that survives.
struct GlitchFilter {
    min_ticks: u64,
    raw: u32,
    committed: u32,
    since: [u64; 32],
    rejected: u32,
}
impl GlitchFilter {
    /// Commit every line that has been stable for `min_ticks` by `now`, oldest first.
    fn settle(&mut self, now: u64, mut emit: impl FnMut(Edge) -> bool) -> bool {
        loop {
            let pending = self.raw ^ self.committed;
            let next = (0..32)
                .filter(|b| pending >> b & 1 == 1 && now.saturating_sub(self.since[*b]) >= self.min_ticks)
                .min_by_key(|b| self.since[*b]);
            let Some(b) = next else { return true };
            let ticks = self.since[b];
            let same = (0..32).filter(|i| pending >> i & 1 == 1 && self.since[*i] == ticks).fold(0, |m, i| m | 1 << i);
            if !emit(Edge { ticks, state: self.committed ^ same }) {
                return false;
            }
            self.committed ^= same;
        }
    }
    fn feed(&mut self, e: Edge) {
        let changed = self.raw ^ e.state;
        self.raw = e.state;
        for b in (0..32).filter(|b| changed >> b & 1 == 1) {
            if (self.raw ^ self.committed) >> b & 1 == 0 {
                self.rejected = self.rejected.wrapping_add(1);
            }
            self.since[b] = e.ticks;
        }
    }
}

pub struct GpioCore<'a> {
    id: u8,
    name: &'static str,
    lines: &'static [&'static str],
    rx: EdgeConsumer<'a>,
    loss: LossTracker,
    filter: GlitchFilter,
    w: EdgesWriter,
    primed: bool,
    last_frame: u64,
    keepalive: u64,
    /// Edges may still arrive with timestamps this far in the past (DMA latency).
    pub latency_ticks: u64,
}

impl<'a> GpioCore<'a> {
    /// `min_pulse_ticks = 0` turns the glitch filter off.
    pub fn new(
        id: u8,
        name: &'static str,
        lines: &'static [&'static str],
        tick_hz: u32,
        min_pulse_ticks: u32,
        rx: EdgeConsumer<'a>,
    ) -> Self {
        assert!(!lines.is_empty() && lines.len() <= 32);
        Self {
            id,
            name,
            lines,
            rx,
            loss: LossTracker::default(),
            filter: GlitchFilter { min_ticks: min_pulse_ticks as u64, raw: 0, committed: 0, since: [0; 32], rejected: 0 },
            w: EdgesWriter::new(lines.len().div_ceil(8) as u8),
            primed: false,
            last_frame: 0,
            keepalive: (tick_hz / 20) as u64,
            latency_ticks: 0,
        }
    }
    pub fn rejected_pulses(&self) -> u32 {
        self.filter.rejected
    }
    fn flush(&mut self, out: &mut dyn FrameSink) -> Result<(), Full> {
        if self.w.count() > 0 {
            let start = self.w.start_ticks();
            let last = self.w.last_ticks();
            out.emit(FrameType::Edges, self.id, 0, start, &[self.w.payload()])?;
            self.w.begin(last, self.filter.committed);
            self.loss.last_good = last;
            self.last_frame = last;
        }
        Ok(())
    }
}

impl CaptureCore for GpioCore<'_> {
    fn describe(&self, m: &mut ManifestWriter<'_>) {
        m.gpio(self.id, self.name, self.lines);
    }

    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        loop {
            let next = self.rx.q.peek().copied();
            // Without a queued edge, time is only known up to `now - latency`.
            let horizon = next.map_or(now.saturating_sub(self.latency_ticks), |(e, _)| e.ticks);
            if self.primed {
                while !{
                    let w = &mut self.w;
                    self.filter.settle(horizon, |e| w.push(e.ticks, e.state))
                } {
                    self.flush(out)?;
                }
            }
            let Some((e, lost)) = next else { break };
            if lost != self.loss.seen() {
                self.flush(out)?;
                self.loss.report(lost, self.id, e.ticks, out)?;
                self.primed = false; // the state before this edge is unknown
            }
            if !self.primed {
                (self.filter.raw, self.filter.committed) = (e.state, e.state);
                self.w.begin(e.ticks, e.state);
                out.emit(FrameType::Edges, self.id, 0, e.ticks, &[self.w.payload()])?;
                (self.primed, self.last_frame, self.loss.last_good) = (true, e.ticks, e.ticks);
            } else {
                self.filter.feed(e);
            }
            self.rx.q.dequeue();
        }
        self.flush(out)?;
        if self.rx.lost.load(Relaxed) != self.loss.seen() {
            return Ok(()); // edges were just lost: the state is not known until the next one
        }
        let quiet_until = now.saturating_sub(self.latency_ticks + self.filter.min_ticks);
        if self.primed && self.filter.raw == self.filter.committed && quiet_until >= self.last_frame + self.keepalive {
            self.w.begin(quiet_until, self.filter.committed);
            out.emit(FrameType::Edges, self.id, 0, quiet_until, &[self.w.payload()])?;
            self.last_frame = quiet_until;
        }
        Ok(())
    }
}

/// Look-up table that moves the lines in `mask` next to each other, lowest first, for
/// ports where some lines in between are used for something else.
pub const fn pack_table(mask: u8) -> [u8; 256] {
    let mut table = [0; 256];
    let mut state = 0;
    while state < 256 {
        let (mut bit, mut to) = (0, 0);
        while bit < 8 {
            if mask >> bit & 1 == 1 {
                table[state] |= ((state >> bit & 1) as u8) << to;
                to += 1;
            }
            bit += 1;
        }
        state += 1;
    }
    table
}

/// Finds edges in DMA buffers of port samples packed four 8-bit samples per word
/// (oldest in the low byte), as produced by the RP2040 PIO sampler. Unchanged
/// words cost one compare, so an idle 1 MS/s bus takes a few percent of an M0+.
pub struct PackedSampler {
    start: u64,
    period_q8: u32,
    index: u64,
    last: Option<u8>,
}
impl PackedSampler {
    pub const fn new(start_ticks: u64, period_q8: u32) -> Self {
        Self { start: start_ticks, period_q8, index: 0, last: None }
    }
    /// Step over samples that were never seen. The next one is reported as an edge,
    /// so the line state is known again after the hole.
    pub fn skip(&mut self, samples: u64) {
        self.index += samples;
        self.last = None;
    }
    pub fn scan(&mut self, words: &[u32], mut on_edge: impl FnMut(u64, u32)) {
        for &w in words {
            if self.last.is_none_or(|l| w != l as u32 * 0x0101_0101) {
                for (i, s) in w.to_le_bytes().into_iter().enumerate() {
                    if self.last != Some(s) {
                        on_edge(self.start + (((self.index + i as u64) * self.period_q8 as u64) >> 8), s as u32);
                        self.last = Some(s);
                    }
                }
            }
            self.index += 4;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_the_lines_that_are_left() {
        let all = pack_table(0xff);
        assert!((0..256).all(|s| all[s] as usize == s));
        let t = pack_table(0b1110_0101);
        assert_eq!(t[0b1010_0100], 0b10110);
        assert_eq!(t[0b0001_1010], 0, "other lines must not leak in");
    }

    #[derive(Default)]
    struct Log(Vec<(u64, u32)>, Vec<Gap>);
    impl FrameSink for Log {
        fn emit(&mut self, ty: FrameType, ch: u8, _: u8, t: u64, p: &[&[u8]]) -> Result<(), Full> {
            let body = p.concat();
            let f = Frame { header: FrameHeaderV1::new(ty, ch, 0, 0, t), payload: &body };
            match f.decode().unwrap() {
                Payload::Edges(e) => self.0.extend(e.iter().map(|(d, s)| (t + d, s))),
                Payload::Gap(g) => self.1.push(g),
                _ => panic!(),
            }
            Ok(())
        }
    }

    #[test]
    fn glitches_are_removed_per_line_and_times_are_kept() {
        let mut ring = EdgeRing::<32>::new();
        let (mut p, c) = ring.split();
        let mut core = GpioCore::new(0, "io", &["a", "b"], 1_000_000, 10, c);
        for (t, s) in [(0, 0b00), (100, 0b01), (103, 0b11), (105, 0b01), (200, 0b00), (204, 0b01), (300, 0b11)] {
            p.push(t, s);
        }
        let mut out = Log::default();
        core.poll(305, &mut out).unwrap();
        core.poll(400, &mut out).unwrap();
        assert_eq!(out.0, [(100, 0b01), (300, 0b11)]);
        assert_eq!(core.rejected_pulses(), 2);
    }

    #[test]
    fn overflow_reports_gap_then_recovers() {
        let mut ring = EdgeRing::<4>::new();
        let (mut p, c) = ring.split();
        let mut core = GpioCore::new(0, "io", &["a"], 1_000_000, 0, c);
        (0..10u64).for_each(|i| p.push(i * 10, i as u32 & 1));
        let mut out = Log::default();
        core.poll(100, &mut out).unwrap();
        p.push(200, 0);
        p.push(210, 1);
        core.poll(300, &mut out).unwrap();
        assert_eq!(out.1.iter().map(|g| (g.start_ticks, g.lost)).collect::<Vec<_>>(), [(20, 7)]);
        assert_eq!(out.0.last(), Some(&(210, 1)));
    }

    #[test]
    fn packed_sampler_times_edges_by_sample_index() {
        let mut s = PackedSampler::new(1_000, 256 * 2); // one sample every two ticks
        let mut v = vec![];
        s.scan(&[0, 0x0101_0000, 0x0101_0101, 0x0000_0001], |t, x| v.push((t, x)));
        assert_eq!(v, [(1_000, 0), (1_012, 1), (1_026, 0)]);
    }

    #[test]
    fn missed_samples_leave_a_gap_and_a_known_state() {
        let mut ring = EdgeRing::<8>::new();
        let (mut p, c) = ring.split();
        let mut core = GpioCore::new(0, "io", &["a"], 1_000_000, 0, c);
        let mut s = PackedSampler::new(0, 256);
        s.scan(&[0], |t, x| p.push(t, x));
        s.skip(96);
        p.add_lost(1);
        s.scan(&[0x0100_0000], |t, x| p.push(t, x));
        let mut out = Log::default();
        core.poll(1_000, &mut out).unwrap();
        assert_eq!(out.0, [(103, 1)], "the first sample after the hole is a state, not an edge");
        assert_eq!((out.1.len(), out.1[0].lost), (1, 1));
    }

    #[test]
    fn dense_traffic_spans_many_frames_losslessly() {
        let mut ring = EdgeRing::<4096>::new();
        let (mut p, c) = ring.split();
        let mut core = GpioCore::new(0, "io", &["a"; 12], 1_000_000, 3, c);
        let want: Vec<_> = (1..4000u64).map(|i| (i * 7, (i as u32 * 37) & 0xFFF)).collect();
        p.push(0, 0);
        want.iter().for_each(|&(t, s)| p.push(t, s));
        let mut out = Log::default();
        core.poll(1_000_000, &mut out).unwrap();
        assert_eq!(out.0, want);
    }
}
