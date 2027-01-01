//! CAN traffic of one bus: storage, what each identifier does, and filters for it.

use crate::Ns;
use bbench_protocol::{CanMessage, can_error, can_flags};
use std::collections::BTreeMap;

/// An identifier as it is on the bus. Short and long ones are different, even if equal in value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CanId {
    pub extended: bool,
    pub id: u32,
}
impl std::fmt::Display for CanId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.extended { write!(f, "{:08X}", self.id) } else { write!(f, "{:03X}", self.id) }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Message {
    /// Start of frame and end of it.
    pub t0: Ns,
    pub t1: Ns,
    pub id: u32,
    pub flags: u8,
    pub len: u8,
    offset: usize,
    /// The message with this identifier before it, or its own index.
    previous: usize,
    /// Time the bus had been busy before.
    busy: Ns,
}
impl Message {
    pub fn is(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
    pub fn key(&self) -> Option<CanId> {
        (!self.is(can_flags::ERROR)).then_some(CanId { extended: self.is(can_flags::EXTENDED), id: self.id })
    }
    /// `Data`, `FD`, `Remote` or `Error`, for a narrow column.
    pub fn kind(&self) -> &'static str {
        match self.flags {
            f if f & can_flags::ERROR != 0 => "Error",
            f if f & can_flags::REMOTE != 0 => "Remote",
            f if f & can_flags::RATE_SWITCH != 0 => "FD fast",
            f if f & can_flags::FD != 0 => "FD",
            _ => "Data",
        }
    }
}

/// What one identifier has done so far.
#[derive(Clone, Copy, Debug)]
pub struct IdStats {
    pub count: u32,
    pub first: usize,
    pub last: usize,
    /// Shortest and longest time between two of them.
    pub gaps: Option<(Ns, Ns)>,
    /// Usual time between them. An interruption does not change it.
    usual: f64,
    odd: u32,
}
impl IdStats {
    fn next(&mut self, d: Ns) {
        self.gaps = Some(self.gaps.map_or((d, d), |(a, b)| (a.min(d), b.max(d))));
        let d = d as f64;
        if self.usual == 0.0 {
            self.usual = d;
        } else if d < self.usual * 2.5 {
            self.usual += (d - self.usual) * 0.1;
        } else {
            self.odd += 1;
            // Slower from now on, rather than interrupted once.
            if self.odd * 4 > self.count {
                self.usual += (d - self.usual) * 0.1;
            }
        }
    }
    pub fn cycle(&self) -> Option<Ns> {
        (self.count > 1 && self.usual > 0.0).then_some(self.usual as Ns)
    }
    /// It comes so regularly that it can be late.
    pub fn is_periodic(&self) -> bool {
        self.count >= 20 && self.odd * 10 < self.count
    }
}

pub struct CanStore {
    pub bitrate: u32,
    /// 0 on a bus without rate switching.
    pub data_bitrate: u32,
    pub messages: Vec<Message>,
    data: Vec<u8>,
    pub ids: BTreeMap<CanId, IdStats>,
    /// Positions of the errors in `messages`.
    pub errors: Vec<usize>,
    /// End of the last hole in the recording.
    pub resumed: Ns,
}

impl CanStore {
    pub fn new(bitrate: u32, data_bitrate: u32) -> Self {
        Self { bitrate, data_bitrate, messages: vec![], data: vec![], ids: BTreeMap::new(), errors: vec![], resumed: Ns::MIN }
    }

    /// Returns when the message ended.
    pub fn push(&mut self, t0: Ns, m: &CanMessage<'_>) -> Ns {
        // The display relies on order; a probe's clock may be read a moment late.
        let t0 = self.messages.last().map_or(t0, |l| l.t0.max(t0));
        let (slow, fast) = m.wire_bits();
        let time = |bits: u32, rate: u32| bits as i64 * 1_000_000_000 / rate.max(1) as i64;
        let rate = if self.data_bitrate > 0 { self.data_bitrate } else { self.bitrate };
        let t1 = t0 + time(slow, self.bitrate) + time(fast, rate);
        let i = self.messages.len();
        let busy = self.messages.last().map_or(0, |l| l.busy + l.t1 - l.t0);
        let mut new = Message { t0, t1, id: m.id, flags: m.flags, len: m.len, offset: self.data.len(), previous: i, busy };
        match new.key() {
            None => self.errors.push(i),
            Some(k) => {
                let last = self.ids.get(&k).map(|s| (s.last, self.messages[s.last].t0));
                let s = self.ids.entry(k).or_insert(IdStats { count: 0, first: i, last: i, gaps: None, usual: 0.0, odd: 0 });
                if let Some((index, before)) = last {
                    if before >= self.resumed {
                        s.next(t0 - before);
                    }
                    new.previous = index;
                }
                (s.count, s.last) = (s.count + 1, i);
            }
        }
        self.data.extend_from_slice(m.data);
        self.messages.push(new);
        t1
    }

    pub fn data(&self, i: usize) -> &[u8] {
        let m = &self.messages[i];
        let end = self.messages.get(i + 1).map_or(self.data.len(), |n| n.offset);
        &self.data[m.offset..end]
    }
    /// The message with the same identifier before this one.
    pub fn previous(&self, i: usize) -> Option<usize> {
        Some(self.messages[i].previous).filter(|p| *p != i)
    }
    /// First message that ends after `t`.
    pub fn first_after(&self, t: Ns) -> usize {
        self.messages.partition_point(|m| m.t1 <= t)
    }
    /// The message on the wire at `t`.
    pub fn at(&self, t: Ns) -> Option<usize> {
        let i = self.first_after(t);
        self.messages.get(i).filter(|m| m.t0 <= t).map(|_| i)
    }
    /// Share of the time between `a` and `b` in which the bus was busy, 0 to 1.
    pub fn load(&self, a: Ns, b: Ns) -> f64 {
        let busy = |t: Ns| {
            let i = self.messages.partition_point(|m| m.t0 <= t);
            i.checked_sub(1).map_or(0, |i| self.messages[i].busy + (t - self.messages[i].t0).min(self.messages[i].t1 - self.messages[i].t0))
        };
        ((busy(b) - busy(a)) as f64 / (b - a).max(1) as f64).clamp(0.0, 1.0)
    }
    /// The last message with this identifier that had begun by `t`.
    pub fn latest(&self, k: CanId, t: Ns) -> Option<usize> {
        let s = self.ids.get(&k)?;
        let before = self.messages.partition_point(|m| m.t0 <= t);
        // A short way back from `t` for anything regular, else along the chain from its end.
        (before.saturating_sub(4096)..before).rev().find(|&i| self.messages[i].key() == Some(k)).or_else(|| {
            let mut i = s.last;
            while self.messages[i].t0 > t {
                i = self.previous(i)?;
            }
            Some(i)
        })
    }
    /// `0C0  [4]  1A F8 00 7D`, or what the error was.
    pub fn describe(&self, i: usize) -> String {
        let m = &self.messages[i];
        match m.key() {
            None => error_text(m.id).into(),
            Some(k) if m.is(can_flags::REMOTE) => format!("{k}  [{}]  requested", m.len),
            Some(k) => format!("{k}  [{}]  {}", m.len, hex(self.data(i))),
        }
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

pub fn error_text(code: u32) -> &'static str {
    match u8::try_from(code).unwrap_or(0) {
        can_error::STUFF => "Stuff error: six equal bits in a row",
        can_error::FORM => "Form error: a fixed bit had the wrong level",
        can_error::ACK => "No acknowledge: nobody else received it",
        can_error::RECESSIVE => "Bit error: read low where high was sent",
        can_error::DOMINANT => "Bit error: read high where low was sent",
        can_error::CRC => "Checksum error",
        _ => "Bus error",
    }
}

/// Which identifiers to show. Written in hex: `123`, a range `200-2FF`, `7xx` for any
/// digit, `!7DF` to leave one out, `err` for errors; several are separated by spaces or commas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    terms: Vec<(bool, Term)>,
}
/// Without a leading `0x`. In `0xx` the x is a digit, not part of a prefix.
fn plain(t: &str) -> &str {
    let rest = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X"));
    rest.filter(|r| r.starts_with(|c: char| c.is_ascii_hexdigit())).unwrap_or(t)
}
#[derive(Clone, Debug, PartialEq)]
enum Term {
    Errors,
    Range(u32, u32),
    /// Value, mask, and number of digits: more than three mean a long identifier.
    Pattern(u32, u32, usize),
}
impl Filter {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut terms = vec![];
        for word in text.split([' ', ',', ';']).filter(|w| !w.is_empty()) {
            let (not, body) = word.strip_prefix('!').map_or((false, word), |b| (true, b));
            let number = |t: &str| u32::from_str_radix(plain(t), 16).ok().filter(|v| *v < 1 << 29);
            let digits = plain(body);
            let term = if body.eq_ignore_ascii_case("err") || body.eq_ignore_ascii_case("error") {
                Some(Term::Errors)
            } else if let Some((a, b)) = body.split_once('-') {
                number(a).zip(number(b)).map(|(a, b)| Term::Range(a.min(b), a.max(b)))
            } else {
                let any = |c: char| matches!(c, 'x' | 'X' | '*' | '?');
                let fits = (1..=8).contains(&digits.len()) && digits.chars().all(|c| any(c) || c.is_ascii_hexdigit());
                fits.then(|| {
                    let fold = |f: &dyn Fn(char) -> u32| digits.chars().fold(0u32, |v, c| v << 4 | f(c));
                    let value = fold(&|c| c.to_digit(16).unwrap_or(0));
                    Term::Pattern(value, fold(&|c| if any(c) { 0 } else { 15 }), digits.len())
                })
            };
            terms.push((not, term.ok_or_else(|| format!("{word} is not an identifier. Try 123, 200-2FF, 7xx or !7DF"))?));
        }
        Ok(Self { terms })
    }
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
    /// `None` stands for an error on the bus.
    pub fn matches(&self, k: Option<CanId>) -> bool {
        let hit = |t: &Term| match (t, k) {
            (Term::Errors, k) => k.is_none(),
            (_, None) => false,
            (Term::Range(a, b), Some(k)) => (*a..=*b).contains(&k.id),
            (Term::Pattern(v, mask, digits), Some(k)) => {
                // Digits that were not written are zero, and 123 does not mean 00000123.
                let above = if *digits < 8 { !0u32 << (4 * digits) } else { 0 };
                k.id & (mask | above) == *v && (*digits <= 3 || k.extended) && (*digits > 3 || !k.extended)
            }
        };
        let wanted = self.terms.iter().any(|t| !t.0);
        (!wanted || self.terms.iter().any(|(not, t)| !not && hit(t))) && !self.terms.iter().any(|(not, t)| *not && hit(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        let std = |id| Some(CanId { extended: false, id });
        let ext = |id| Some(CanId { extended: true, id });
        let f = |t: &str| Filter::parse(t).unwrap();
        assert!(f("").matches(std(1)) && f(" , ").matches(None));
        assert!(f("123").matches(std(0x123)) && !f("123").matches(ext(0x123)) && !f("123").matches(std(0x124)));
        assert!(f("00000123").matches(ext(0x123)) && !f("00000123").matches(std(0x123)));
        assert!(f("0x7xx").matches(std(0x7DF)) && !f("7xx").matches(std(0x6DF)));
        assert!(f("0xx").matches(std(0x0C0)) && !f("0xx").matches(std(0x1A0)) && f("0xC0").matches(std(0x0C0)));
        assert!(f("18FExxxx").matches(ext(0x18FE_EE00)) && !f("18FExxxx").matches(ext(0x18FF_EE00)));
        assert!(f("200-2ff, 7E8").matches(std(0x2A0)) && f("200-2FF,7e8").matches(std(0x7E8)) && !f("200-2FF").matches(std(0x300)));
        assert!(!f("!7DF").matches(std(0x7DF)) && f("!7DF").matches(std(1)) && f("!7DF").matches(None));
        assert!(!f("7xx !7DF").matches(std(0x7DF)) && f("7xx !7DF").matches(std(0x7E0)) && !f("7xx !7DF").matches(None));
        assert!(f("err").matches(None) && !f("err").matches(std(1)) && !f("!err").matches(None));
        assert!(["hello", "1234567890", "1-", "FFFFFFFF-1"].iter().all(|t| Filter::parse(t).is_err()));
    }

    #[test]
    fn identifiers_are_followed() {
        let mut s = CanStore::new(500_000, 0);
        for i in 0..10i64 {
            s.push(i * 10_000_000, &CanMessage { id: 0x100, flags: 0, len: 2, data: &[1, i as u8] });
            s.push(i * 10_000_000 + 100_000, &CanMessage { id: 0x100, flags: can_flags::EXTENDED, len: 1, data: &[7] });
        }
        s.push(200_000_000, &CanMessage { id: 3, flags: can_flags::ERROR, len: 0, data: &[] });
        let k = CanId { extended: false, id: 0x100 };
        assert_eq!((s.ids.len(), s.errors.len(), s.ids[&k].cycle()), (2, 1, Some(10_000_000)));
        assert_eq!((s.data(2), s.previous(2), s.previous(0)), (&[1, 1][..], Some(0), None));
        assert_eq!(s.at(50_000), Some(0));
        assert_eq!(s.describe(0), "100  [2]  01 00");
        // About 65 and 80 bits at 2 µs, twenty messages in 100 ms.
        let load = s.load(0, 100_000_000);
        assert!((0.02..0.04).contains(&load), "{load}");
    }
}
