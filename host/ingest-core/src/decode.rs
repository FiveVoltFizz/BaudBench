//! Bus decoders. They walk the edges a session already stores, so the same code
//! reads a live probe and a recording, and changing a setting decodes everything
//! again. Data on either side of a gap is never joined into one value.

use crate::{
    Ns, Session,
    analyze::fmt_ns,
    session::StreamData,
    store::{EdgeStore, Severity, UartStore},
};
use std::{collections::HashSet, fmt::Write};

/// How values are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Hex,
    Dec,
    Bin,
    Ascii,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Hex, Self::Dec, Self::Bin, Self::Ascii];

    pub fn name(self) -> &'static str {
        ["Hex", "Decimal", "Binary", "ASCII"][self as usize]
    }
    pub fn parse(s: &str) -> Option<Self> {
        ["hex", "dec", "bin", "ascii"].iter().position(|n| *n == s).map(|i| Self::ALL[i])
    }
    /// One value in a run of values, without a prefix.
    pub fn value(self, v: u32, bits: u8) -> String {
        let bits = bits.max(1) as usize;
        match self {
            Self::Hex => format!("{v:0w$X}", w = bits.div_ceil(4)),
            Self::Dec => v.to_string(),
            Self::Bin => format!("{v:0bits$b}"),
            Self::Ascii => match u8::try_from(v) {
                Ok(b @ 0x20..0x7F) => (b as char).to_string(),
                Ok(b'\n') => "\\n".into(),
                Ok(b'\r') => "\\r".into(),
                Ok(b'\t') => "\\t".into(),
                // Brackets, because a digit may follow.
                _ => format!("<{v:0w$X}>", w = bits.div_ceil(4)),
            },
        }
    }
    /// A value on its own, where the base would otherwise be a guess.
    pub fn single(self, v: u32, bits: u8) -> String {
        match self {
            Self::Dec => v.to_string(),
            Self::Bin => format!("0b{}", self.value(v, bits)),
            _ => format!("0x{}", Self::Hex.value(v, bits)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Parity {
    #[default]
    None,
    Even,
    Odd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uart {
    pub rx: usize,
    /// `None` measures it.
    pub baud: Option<u32>,
    pub bits: u8,
    pub parity: Parity,
    pub stop: u8,
    pub inverted: bool,
    pub msb_first: bool,
}
impl Uart {
    pub fn new(rx: usize) -> Self {
        Self { rx, baud: None, bits: 8, parity: Parity::None, stop: 1, inverted: false, msb_first: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spi {
    pub clk: usize,
    pub mosi: Option<usize>,
    pub miso: Option<usize>,
    pub cs: Option<usize>,
    /// 0 to 3; `None` works it out from the signals.
    pub mode: Option<u8>,
    pub bits: u8,
    pub lsb_first: bool,
    pub cs_high: bool,
}

/// What is on the wires, and which wires. Lines are bit numbers on one port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Uart(Uart),
    I2c {
        scl: usize,
        sda: usize,
    },
    Spi(Spi),
    /// Ethernet PHY management, IEEE 802.3 clauses 22 and 45.
    Mdio {
        mdc: usize,
        mdio: usize,
    },
    /// Ethernet frames on one direction of a 4-bit MII.
    Mii {
        clk: usize,
        dv: usize,
        data: [usize; 4],
    },
    /// Bytes a serial port already decoded.
    Port,
}

impl Protocol {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Uart(_) => "UART",
            Self::I2c { .. } => "I²C",
            Self::Spi(_) => "SPI",
            Self::Mdio { .. } => "MDIO",
            Self::Mii { .. } => "MII",
            Self::Port => "Serial",
        }
    }
    pub fn lines(&self) -> Vec<usize> {
        match *self {
            Self::Uart(u) => vec![u.rx],
            Self::I2c { scl, sda } => vec![scl, sda],
            Self::Spi(s) => [Some(s.clk), s.mosi, s.miso, s.cs].into_iter().flatten().collect(),
            Self::Mdio { mdc, mdio } => vec![mdc, mdio],
            Self::Mii { clk, dv, data } => [clk, dv].into_iter().chain(data).collect(),
            Self::Port => vec![],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Start,
    Stop,
    Address,
    Ack,
    Nack,
    Data,
    /// Received with a framing, parity or checksum error.
    Bad,
    /// A word that ended early.
    Partial,
    Break,
    Read,
    Write,
    Phy,
    Reg,
    Type,
    Check,
}

/// One decoded item and when it was on the wire, in probe time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub t0: Ns,
    pub t1: Ns,
    pub value: u32,
    pub bits: u8,
    pub kind: Kind,
}

/// One transaction, frame or burst.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub t0: Ns,
    pub t1: Ns,
    /// Index range of its marks on each row.
    marks: [(usize, usize); 2],
    pub severity: Severity,
    note: Option<Box<str>>,
}

#[derive(Default)]
struct Out {
    marks: [Vec<Mark>; 2],
    packets: Vec<Packet>,
    open: Option<Packet>,
    problems: usize,
}

impl Out {
    fn begin(&mut self, t: Ns) {
        let at = [0, 1].map(|r: usize| (self.marks[r].len(), self.marks[r].len()));
        self.open = Some(Packet { t0: t, t1: t, marks: at, severity: Severity::Info, note: None });
    }
    fn mark(&mut self, row: usize, t0: Ns, t1: Ns, kind: Kind, value: u32, bits: u8) {
        if self.open.is_none() {
            self.begin(t0);
        }
        // Items never overlap on screen, whatever the clock did.
        let t0 = self.marks[row].last().map_or(t0, |m| t0.max(m.t1));
        let t1 = t1.max(t0);
        self.marks[row].push(Mark { t0, t1, value, bits, kind });
        let p = self.open.as_mut().unwrap();
        (p.marks[row].1, p.t1) = (self.marks[row].len(), p.t1.max(t1));
    }
    fn flag(&mut self, severity: Severity, note: impl Into<Box<str>>) {
        if let Some(p) = &mut self.open {
            p.severity = p.severity.max(severity);
            p.note.get_or_insert(note.into());
        }
    }
    fn end(&mut self, t: Ns) {
        if let Some(mut p) = self.open.take() {
            p.t1 = p.t1.max(t);
            self.problems += (p.severity > Severity::Info) as usize;
            self.packets.push(p);
        }
    }
    /// Data was lost in the middle of something.
    fn cut(&mut self, t: Ns) {
        self.flag(Severity::Warning, "cut off by lost data");
        self.end(t);
    }
    fn count(&self, row: usize) -> usize {
        self.open.as_ref().map_or(0, |p| p.marks[row].1 - p.marks[row].0)
    }
}

/// A decoder that is driven by a clock line, one change of the port at a time.
trait Clocked {
    /// The port is known from here on; what came before is not.
    fn start(&mut self, t: Ns, state: u32);
    fn edge(&mut self, t: Ns, before: u32, now: u32, out: &mut Out);
    /// Nothing has changed up to `t`.
    fn idle(&mut self, _t: Ns, _out: &mut Out) {}
    fn clock_hz(&self) -> Option<f64> {
        None
    }
}

fn high(state: u32, line: usize) -> bool {
    state >> line & 1 == 1
}

fn left_over(bits: u32) -> String {
    format!("{bits} {} left over", if bits == 1 { "bit" } else { "bits" })
}

#[derive(Default)]
struct I2c {
    scl: usize,
    sda: usize,
    active: bool,
    read: bool,
    addressed: bool,
    bits: u32,
    shift: u32,
    /// Sampled when SCL rose; counts once SCL falls again without a START or STOP.
    pending: Option<bool>,
    begin: Ns,
    rise: Ns,
    period: Option<Ns>,
}

impl Clocked for I2c {
    fn start(&mut self, _: Ns, _: u32) {
        (self.active, self.pending) = (false, None);
    }
    fn edge(&mut self, t: Ns, before: u32, now: u32, out: &mut Out) {
        let (c0, c1) = (high(before, self.scl), high(now, self.scl));
        let (d0, d1) = (high(before, self.sda), high(now, self.sda));
        if c0 && c1 && d0 != d1 {
            if self.active {
                if self.bits > 0 {
                    out.flag(Severity::Warning, left_over(self.bits));
                }
                if out.count(0) < 2 {
                    out.flag(Severity::Warning, ""); // no byte at all: described as such
                }
                if d1 {
                    out.mark(0, t, t, Kind::Stop, 0, 0);
                }
                out.end(t);
            }
            self.active = !d1;
            if self.active {
                out.begin(t);
                out.mark(0, t, t, Kind::Start, 0, 0);
                (self.addressed, self.bits, self.shift, self.pending, self.begin) = (false, 0, 0, None, t);
            }
        } else if !c0 && c1 && self.active {
            self.pending = Some(d1);
            if self.bits > 0 {
                self.period = Some(t - self.rise);
            }
            self.rise = t;
        } else if c0 && !c1 && self.active {
            let Some(bit) = self.pending.take() else {
                self.begin = t;
                return;
            };
            if self.bits < 8 {
                (self.shift, self.bits) = (self.shift << 1 | bit as u32, self.bits + 1);
                if self.bits == 8 {
                    let v = std::mem::take(&mut self.shift);
                    if !self.addressed {
                        self.read = v & 1 == 1;
                    }
                    out.mark(0, self.begin, t, if self.addressed { Kind::Data } else { Kind::Address }, v, 8);
                    self.begin = t;
                }
                return;
            }
            out.mark(0, self.begin, t, if bit { Kind::Nack } else { Kind::Ack }, 0, 1);
            if bit && !self.addressed {
                out.flag(Severity::Warning, "no device answered");
            } else if bit && !self.read {
                out.flag(Severity::Warning, "data not acknowledged");
            }
            (self.addressed, self.bits, self.begin) = (true, 0, t);
        }
    }
    fn clock_hz(&self) -> Option<f64> {
        self.period.map(|p| 1e9 / p.max(1) as f64)
    }
}

/// A clock pause this many bits long separates transfers when there is no chip select.
const PAUSE: Ns = 16;

struct SpiState {
    cfg: Spi,
    /// Data is sampled when the clock goes to this level.
    sample: bool,
    /// The chip is selected, and was seen being selected.
    framed: bool,
    /// Joined in the middle of a word: wait for a pause.
    lost: bool,
    from: Ns,
    first: Ns,
    last: Option<Ns>,
    period: Option<Ns>,
    bits: u32,
    shift: [u32; 2],
}

impl SpiState {
    fn new(cfg: Spi, mode: u8) -> Self {
        Self {
            cfg,
            sample: matches!(mode, 0 | 3),
            framed: false,
            lost: false,
            from: 0,
            first: 0,
            last: None,
            period: None,
            bits: 0,
            shift: [0; 2],
        }
    }
    fn selected(&self, state: u32) -> bool {
        self.cfg.cs.is_none_or(|c| high(state, c) == self.cfg.cs_high)
    }
    fn word(&mut self, out: &mut Out, kind: Kind) {
        let half = self.period.unwrap_or(0) / 2;
        for (row, line) in [self.cfg.mosi, self.cfg.miso].into_iter().enumerate() {
            if line.is_some() {
                out.mark(row, self.first - half, self.last.unwrap_or(self.first) + half, kind, self.shift[row], self.bits as u8);
            }
        }
        (self.bits, self.shift) = (0, [0; 2]);
    }
    fn finish(&mut self, t: Ns, out: &mut Out) {
        if self.bits > 0 && !self.lost {
            let note = left_over(self.bits);
            self.word(out, Kind::Partial);
            out.flag(Severity::Warning, note);
        }
        out.end(t);
        (self.bits, self.shift, self.last) = (0, [0; 2], None);
    }
}

impl Clocked for SpiState {
    fn start(&mut self, t: Ns, _: u32) {
        (self.framed, self.lost, self.from, self.last, self.period, self.bits, self.shift) = (false, false, t, None, None, 0, [0; 2]);
    }
    fn edge(&mut self, t: Ns, before: u32, now: u32, out: &mut Out) {
        let (was, is) = (self.selected(before), self.selected(now));
        if self.cfg.cs.is_some() && was != is {
            if is {
                out.begin(t);
                (self.framed, self.lost, self.last, self.bits, self.shift) = (true, false, None, 0, [0; 2]);
            } else {
                if out.open.as_ref().is_some_and(|p| p.marks.iter().all(|m| m.0 == m.1)) && self.bits == 0 {
                    out.open = None; // selected, but never clocked
                }
                self.finish(t, out);
                self.framed = false;
            }
            return;
        }
        if !is || high(before, self.cfg.clk) == high(now, self.cfg.clk) || high(now, self.cfg.clk) != self.sample {
            return;
        }
        if let Some(last) = self.last {
            let gap = t - last;
            if self.period.is_some_and(|p| gap > p * PAUSE) && !self.framed {
                self.finish(last, out);
                (self.lost, self.period) = (false, None);
            } else if self.period.is_none_or(|p| gap < p * PAUSE) {
                if self.period.is_none() && !self.framed && self.first - self.from < gap * 3 / 2 {
                    self.lost = true;
                }
                self.period = Some(gap);
            }
        }
        if self.bits == 0 {
            self.first = t;
        }
        self.last = Some(t);
        for (v, line) in self.shift.iter_mut().zip([self.cfg.mosi, self.cfg.miso]) {
            // The level just before the edge: data may already change with it.
            let bit = line.is_some_and(|l| high(before, l)) as u32;
            *v = if self.cfg.lsb_first { *v | bit << self.bits } else { *v << 1 | bit };
        }
        self.bits += 1;
        if self.bits == self.cfg.bits as u32 {
            if self.lost {
                (self.bits, self.shift) = (0, [0; 2]);
            } else {
                self.word(out, Kind::Data);
            }
        }
    }
    fn idle(&mut self, t: Ns, out: &mut Out) {
        if let (false, Some(last), Some(p)) = (self.framed, self.last, self.period)
            && t - last > p * PAUSE
        {
            self.finish(last, out);
            (self.lost, self.period, self.from) = (false, None, last);
        }
    }
    fn clock_hz(&self) -> Option<f64> {
        self.period.map(|p| 1e9 / p.max(1) as f64)
    }
}

#[derive(Default)]
struct Mdio {
    mdc: usize,
    mdio: usize,
    ones: u32,
    /// The previous frame just ended, so the next needs no preamble.
    synced: bool,
    frame: Vec<(Ns, bool)>,
    last: Ns,
    period: Option<Ns>,
}

impl Clocked for Mdio {
    fn start(&mut self, _: Ns, _: u32) {
        (self.ones, self.synced) = (0, false);
        self.frame.clear();
    }
    fn edge(&mut self, t: Ns, before: u32, now: u32, out: &mut Out) {
        if high(before, self.mdc) || !high(now, self.mdc) {
            return;
        }
        let bit = high(before, self.mdio);
        let gap = t - std::mem::replace(&mut self.last, t);
        if self.frame.is_empty() {
            if bit {
                self.ones += 1;
                return;
            }
            if self.ones < 32 && !self.synced {
                self.ones = 0;
                return;
            }
        } else {
            self.period = Some(gap);
        }
        self.frame.push((t, bit));
        if self.frame.len() < 32 {
            return;
        }
        let f = std::mem::take(&mut self.frame);
        self.ones = 0;
        let half = (f[31].0 - f[0].0) / 62;
        let get = |a: usize, n: usize| f[a..a + n].iter().fold(0, |v, b| v << 1 | b.1 as u32);
        let (st, op) = (get(0, 2), get(2, 2));
        let read = match (st, op) {
            (0b01, 0b10) | (0b00, 0b10 | 0b11) => true,
            (0b01, 0b01) | (0b00, 0b00 | 0b01) => false,
            _ => {
                self.synced = false; // not a frame after all
                return;
            }
        };
        self.synced = true;
        let mut m = |a: usize, n: usize, kind, v| out.mark(0, f[a].0 - half, f[a + n - 1].0 + half, kind, v, n as u8);
        m(0, 4, if read { Kind::Read } else { Kind::Write }, st << 2 | op);
        m(4, 5, Kind::Phy, get(4, 5));
        m(9, 5, Kind::Reg, get(9, 5));
        // The PHY drives the second turnaround bit low when it answers.
        let silent = read && f[15].1;
        m(16, 16, if silent { Kind::Bad } else { Kind::Data }, get(16, 16));
        if silent {
            out.flag(Severity::Warning, "no PHY answered");
        }
        out.end(t);
    }
    fn clock_hz(&self) -> Option<f64> {
        self.period.map(|p| 1e9 / p.max(1) as f64)
    }
}

#[derive(Default)]
struct Mii {
    clk: usize,
    dv: usize,
    data: [usize; 4],
    /// Joined while a frame was already running.
    skip: bool,
    body: bool,
    nibble: Option<(Ns, u32)>,
    bytes: Vec<(Ns, Ns, u8)>,
    last: Ns,
    period: Ns,
}

impl Mii {
    fn finish(&mut self, out: &mut Out) {
        let b = std::mem::take(&mut self.bytes);
        self.body = false;
        let odd = self.nibble.take().is_some();
        if b.is_empty() {
            return;
        }
        let raw: Vec<u8> = b.iter().map(|x| x.2).collect();
        let good = crc32(&raw) == 0xDEBB_20E3;
        let n = b.len();
        for (i, &(t0, t1, v)) in b.iter().enumerate() {
            let kind = match i {
                0..12 => Kind::Address,
                12 | 13 => Kind::Type,
                _ if i + 4 >= n && good => Kind::Check,
                _ if i + 4 >= n => Kind::Bad,
                _ => Kind::Data,
            };
            out.mark(0, t0, t1, kind, v as u32, 8);
        }
        let (text, trouble) = ethernet(&raw);
        let fault = if odd {
            Some("ends on half a byte")
        } else if n < 64 {
            Some("shorter than 64 bytes")
        } else if !good {
            Some("checksum error")
        } else {
            trouble
        };
        match fault {
            Some(f) => out.flag(Severity::Error, format!("{text}, {f}")),
            None => out.flag(Severity::Info, text),
        }
        out.end(b[n - 1].1);
    }
}

impl Clocked for Mii {
    fn start(&mut self, _: Ns, state: u32) {
        (self.skip, self.body, self.nibble) = (high(state, self.dv), false, None);
        self.bytes.clear();
    }
    fn edge(&mut self, t: Ns, before: u32, now: u32, out: &mut Out) {
        if high(before, self.clk) || !high(now, self.clk) {
            return;
        }
        self.period = t - std::mem::replace(&mut self.last, t);
        if !high(before, self.dv) {
            self.skip = false;
            return self.finish(out);
        }
        if self.skip {
            return;
        }
        let v = self.data.iter().enumerate().fold(0, |v, (i, l)| v | (high(before, *l) as u32) << i);
        if !self.body {
            self.body = v == 0xD; // the end of the start delimiter
            return;
        }
        match self.nibble.take() {
            None => self.nibble = Some((t - self.period / 2, v)),
            Some((t0, low)) => self.bytes.push((t0, t + self.period / 2, (v << 4 | low) as u8)),
        }
    }
    fn clock_hz(&self) -> Option<f64> {
        (self.period > 0).then_some(1e9 / self.period as f64)
    }
}

/// Without the final inversion, so a frame with its checksum gives a constant.
fn crc32(data: &[u8]) -> u32 {
    data.iter().fold(!0, |c, b| (0..8).fold(c ^ *b as u32, |c, _| c >> 1 ^ (0xEDB8_8320 & (c & 1).wrapping_neg())))
}

/// One line about a frame, and what is wrong with it beyond the checksum.
fn ethernet(f: &[u8]) -> (String, Option<&'static str>) {
    let mac = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(":");
    if f.len() < 18 {
        return (format!("{} bytes", f.len()), None);
    }
    let to = if f[..6] == [0xFF; 6] { "everyone".into() } else { mac(&f[..6]) };
    let mut s = format!("{} → {to}  ", mac(&f[6..12]));
    let (mut p, end) = (12, f.len() - 4);
    let be = |i: usize| (f[i] as u16) << 8 | f[i + 1] as u16;
    let mut kind = be(p);
    if kind == 0x8100 && end >= 18 {
        let _ = write!(s, "VLAN {}  ", be(p + 2) & 0xFFF);
        p += 4;
        kind = be(p);
    }
    let b = &f[p + 2..end];
    let ip = |b: &[u8]| format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]);
    let ports = |s: &mut String, proto: u8, from: String, to: String, b: &[u8]| {
        let name = match proto {
            1 | 58 => "ICMP",
            6 => "TCP",
            17 => "UDP",
            _ => "",
        };
        let port = |i: usize| (b[i] as u16) << 8 | b[i + 1] as u16;
        let _ = match name {
            "TCP" | "UDP" if b.len() >= 4 => write!(s, "{name} {from}:{} → {to}:{}", port(0), port(2)),
            "" => write!(s, "IP protocol {proto} {from} → {to}"),
            _ => write!(s, "{name} {from} → {to}"),
        };
    };
    let mut trouble = None;
    match kind {
        0x0806 if b.len() >= 28 => {
            let _ = match b[7] {
                1 => write!(s, "ARP who has {}? tell {}", ip(&b[24..]), ip(&b[14..])),
                _ => write!(s, "ARP {} is at {}", ip(&b[14..]), mac(&b[8..14])),
            };
        }
        0x0800 if b.len() >= 20 => {
            let head = ((b[0] & 15) as usize * 4).clamp(20, b.len());
            let sum = b[..head].chunks(2).fold(0u32, |a, c| a + ((c[0] as u32) << 8 | *c.get(1).unwrap_or(&0) as u32));
            if (sum & 0xFFFF) + (sum >> 16) != 0xFFFF {
                trouble = Some("IP header checksum error");
            }
            ports(&mut s, b[9], ip(&b[12..]), ip(&b[16..]), &b[head..]);
        }
        0x86DD if b.len() >= 40 => {
            let addr = |b: &[u8]| std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&b[..16]).unwrap()).to_string();
            ports(&mut s, b[6], format!("[{}]", addr(&b[8..])), format!("[{}]", addr(&b[24..])), &b[40..]);
        }
        0x88CC => s.push_str("LLDP"),
        0..=1500 => {
            let _ = write!(s, "802.3 length {kind}");
        }
        _ => {
            let _ = write!(s, "type 0x{kind:04X}");
        }
    }
    let _ = write!(s, ", {} bytes", f.len());
    (s, trouble)
}

/// Reads a line by time instead of by clock.
#[derive(Default)]
struct UartState {
    /// Start of the current known region, and whether a character start is certain.
    from: Ns,
    aligned: bool,
    /// Last change of this line.
    changed: Ns,
}

pub const BAUDS: &[u32] = &[
    300, 1_200, 2_400, 4_800, 9_600, 14_400, 19_200, 28_800, 31_250, 38_400, 57_600, 74_880, 100_000, 115_200, 128_000, 230_400, 250_000,
    256_000, 460_800, 500_000, 921_600, 1_000_000, 1_500_000, 2_000_000, 3_000_000,
];

/// The rate of a serial line, from its shortest pulses.
pub fn measure_baud(g: &EdgeStore, line: usize) -> Option<u32> {
    let mut last = None;
    let mut w: Vec<Ns> = g.transitions(line, 0..Ns::MAX).take(4096).filter_map(|(t, _)| last.replace(t).map(|l| t - l)).collect();
    if w.len() < 24 {
        return None;
    }
    w.sort_unstable();
    // A few stray glitches must not set the scale.
    let unit = w[w.len() / 40].max(1);
    let one: Vec<Ns> = w.into_iter().filter(|x| *x * 3 > unit * 2 && *x * 3 < unit * 4).collect();
    let hz = one.len() as f64 * 1e9 / one.iter().sum::<Ns>() as f64;
    let near = BAUDS.iter().copied().min_by(|a, b| (*a as f64 / hz).ln().abs().total_cmp(&(*b as f64 / hz).ln().abs()))?;
    Some(if (near as f64 / hz - 1.0).abs() < 0.04 { near } else { hz.round() as u32 })
}

/// The mode follows from the level the clock rests at and the edge data moves on.
pub fn measure_spi_mode(g: &EdgeStore, s: &Spi) -> Option<u8> {
    let data = [s.mosi, s.miso].into_iter().flatten().fold(0, |m, l| m | 1u32 << l);
    let selected = |state: u32| s.cs.is_none_or(|c| high(state, c) == s.cs_high);
    let (mut after, mut rest, mut prev) = ([0u32; 2], [0 as Ns; 2], None::<(Ns, u32)>);
    let mut edge = None;
    for i in 0..g.t.len().min(60_000) {
        let (t, state, changed) = g.change(i);
        if let Some((t0, was)) = prev.filter(|_| changed != 0) {
            if s.cs.is_none() || !selected(was) {
                rest[high(was, s.clk) as usize] += t - t0;
            }
            if changed >> s.clk & 1 == 1 {
                edge = Some(high(state, s.clk));
            }
            if let (true, Some(e)) = (changed & data != 0 && selected(was) && selected(state), edge) {
                after[e as usize] += 1;
            }
        }
        prev = Some((t, state));
    }
    if after[0] + after[1] < 8 {
        return None;
    }
    let rests_high = rest[1] > rest[0];
    // Data moves on one edge and is read on the other.
    let read_on_rise = after[0] >= after[1];
    Some(match (rests_high, read_on_rise) {
        (false, true) => 0,
        (false, false) => 1,
        (true, false) => 2,
        (true, true) => 3,
    })
}

enum Engine {
    Clocked(Box<dyn Clocked + Send + Sync>),
    Uart(UartState),
    Port,
}

pub struct Decoder {
    /// Stays the same for as long as the decoder exists.
    pub id: usize,
    pub source: usize,
    pub stream: usize,
    pub format: Format,
    protocol: Protocol,
    /// Distinguishes results from before and after a change of settings.
    pub generation: u64,
    engine: Engine,
    out: Out,
    /// Next change or chunk to look at.
    next: usize,
    /// Known regions passed so far.
    region: usize,
    /// The port is known up to here.
    end: Ns,
    /// Baud rate or SPI mode found by measuring, and how much data that took.
    measured: Option<u32>,
    measured_at: usize,
    lossy_end: bool,
}

impl Decoder {
    pub fn new(id: usize, source: usize, stream: usize, protocol: Protocol) -> Self {
        let mut d = Self {
            id,
            source,
            stream,
            format: Format::Hex,
            protocol,
            generation: 0,
            engine: Engine::Port,
            out: Out::default(),
            next: 0,
            region: 0,
            end: 0,
            measured: None,
            measured_at: 0,
            lossy_end: false,
        };
        d.restart();
        d
    }
    pub fn protocol(&self) -> Protocol {
        self.protocol
    }
    /// Change the settings and decode everything again.
    pub fn set(&mut self, p: Protocol) {
        if p != self.protocol {
            (self.protocol, self.measured, self.measured_at) = (p, None, 0);
            self.restart();
        }
    }
    /// Decode everything again, for example from another port.
    pub fn restart(&mut self) {
        self.engine = match self.protocol {
            Protocol::Uart(_) => Engine::Uart(UartState::default()),
            Protocol::I2c { scl, sda } => Engine::Clocked(Box::new(I2c { scl, sda, ..Default::default() })),
            Protocol::Spi(s) => Engine::Clocked(Box::new(SpiState::new(s, s.mode.or(self.measured.map(|m| m as u8)).unwrap_or(0)))),
            Protocol::Mdio { mdc, mdio } => Engine::Clocked(Box::new(Mdio { mdc, mdio, ..Default::default() })),
            Protocol::Mii { clk, dv, data } => Engine::Clocked(Box::new(Mii { clk, dv, data, ..Default::default() })),
            Protocol::Port => Engine::Port,
        };
        (self.out, self.next, self.region, self.end) = (Out::default(), 0, 0, 0);
        self.generation += 1;
    }

    /// Baud rate or SPI mode in use when it is worked out from the signals.
    pub fn measured(&self) -> Option<u32> {
        self.measured
    }
    /// Bus clock, as last seen.
    pub fn clock_hz(&self) -> Option<f64> {
        if let Engine::Clocked(c) = &self.engine { c.clock_hz() } else { None }
    }
    /// Value rows: SPI has one per direction.
    pub fn rows(&self) -> usize {
        matches!(self.protocol, Protocol::Spi(Spi { mosi: Some(_), miso: Some(_), .. })) as usize + 1
    }
    /// Which stored row is shown at position `i`.
    fn row(&self, i: usize) -> usize {
        if let Protocol::Spi(Spi { mosi: None, .. }) = self.protocol { 1 } else { i }
    }
    pub fn problems(&self) -> usize {
        self.out.problems
    }
    /// Finished packets.
    pub fn len(&self) -> usize {
        self.out.packets.len()
    }
    pub fn is_empty(&self) -> bool {
        self.out.packets.is_empty() && self.out.open.is_none()
    }
    /// `len()` addresses the packet still being received, if there is one.
    pub fn packet(&self, i: usize) -> Option<&Packet> {
        self.out.packets.get(i).or(self.out.open.as_ref().filter(|_| i == self.out.packets.len()))
    }
    /// The first packet that ends at or after `t`.
    pub fn first_after(&self, t: Ns) -> usize {
        self.out.packets.partition_point(|p| p.t1 < t)
    }
    pub fn marks(&self, p: &Packet, row: usize) -> &[Mark] {
        let row = self.row(row);
        &self.out.marks[row][p.marks[row].0..p.marks[row].1]
    }
    /// The packet and mark on a row at `t`.
    pub fn at(&self, row: usize, t: Ns) -> Option<(&Packet, Option<&Mark>)> {
        let p = self.packet(self.first_after(t)).filter(|p| p.t0 <= t && t <= p.t1)?;
        let m = self.marks(p, row);
        Some((p, m.get(m.partition_point(|m| m.t1 < t)).filter(|m| m.t0 <= t)))
    }
    /// The lines are known up to here, whether or not anything moved.
    pub fn known_until(&self) -> Ns {
        self.end
    }
    /// For how long an unfinished transfer has not moved, once that is remarkable.
    pub fn stalled(&self) -> Option<Ns> {
        let p = self.out.open.as_ref().filter(|_| !self.lossy_end)?;
        Some(self.end - p.t1).filter(|d| *d > 20_000_000)
    }

    /// Continue with new data. Handles at most `budget` changes; false when more is waiting.
    pub fn update(&mut self, s: &Session, budget: usize) -> bool {
        let Some(st) = s.sources.get(self.source).and_then(|x| x.streams.get(self.stream)) else { return true };
        match &st.data {
            StreamData::Gpio(g) => self.logic(g, budget),
            StreamData::Uart(u) => self.port(u),
            StreamData::Adc(_) | StreamData::Can(_) => true,
        }
    }

    fn logic(&mut self, g: &EdgeStore, budget: usize) -> bool {
        if self.protocol.lines().iter().any(|l| *l >= g.names.len()) {
            return true;
        }
        let measure = match self.protocol {
            Protocol::Uart(Uart { baud: None, .. }) | Protocol::Spi(Spi { mode: None, .. }) => {
                g.t.len() >= (self.measured_at * 4).max(24) && self.measured_at < 60_000
            }
            _ => false,
        };
        if measure {
            self.measured_at = g.t.len();
            let found = match self.protocol {
                Protocol::Uart(u) => measure_baud(g, u.rx),
                Protocol::Spi(s) => measure_spi_mode(g, &s).map(|m| m as u32),
                _ => None,
            };
            // More data can only improve the estimate.
            if found.is_some() && found != self.measured {
                self.measured = found;
                self.restart();
            }
        }
        self.end = g.known.last().map_or(0, |k| k.end);
        self.lossy_end = g.is_broken();
        let last = g.t.len().min(self.next.saturating_add(budget));
        let done = last == g.t.len();
        match (&mut self.engine, self.protocol) {
            (Engine::Uart(state), Protocol::Uart(u)) => {
                let Some(baud) = u.baud.or(self.measured) else { return done };
                uart(state, &u, baud, g, &mut self.next, &mut self.region, last, &mut self.out);
            }
            (Engine::Clocked(c), _) => {
                let mut before = self.next.checked_sub(1).map_or(0, |i| g.state[i]);
                for i in self.next..last {
                    let (t, state, changed) = g.change(i);
                    if changed == 0 {
                        // Only the first observation after a hole changes nothing.
                        if self.region > 0 {
                            let end = g.known[self.region - 1].end;
                            c.idle(end, &mut self.out);
                            self.out.cut(end);
                        }
                        self.region += 1;
                        c.start(t, state);
                    } else {
                        c.edge(t, before, state, &mut self.out);
                    }
                    before = state;
                }
                self.next = last;
                if done && !self.lossy_end {
                    c.idle(self.end, &mut self.out);
                }
            }
            _ => {}
        }
        done
    }

    /// Bytes in rows of 16, a new row after every pause.
    fn port(&mut self, u: &UartStore) -> bool {
        let char_ns = (10e9 / u.baud.max(1) as f64) as Ns;
        for c in &u.chunks[self.next..] {
            let step = (c.t1 - c.t0) as f64 / c.len as f64;
            for (i, &b) in u.data[c.offset..c.offset + c.len].iter().enumerate() {
                let (t0, t1) = (c.t0 + (i as f64 * step) as Ns, c.t0 + ((i + 1) as f64 * step) as Ns);
                let paused = self.out.open.as_ref().is_some_and(|p| t0 - p.t1 > (char_ns * 20).max(5_000_000));
                if paused || self.out.count(0) >= 16 {
                    self.out.end(0);
                }
                self.out.mark(0, t0, t1, Kind::Data, b as u32, 8);
            }
            self.end = c.t1;
        }
        self.next = u.chunks.len();
        true
    }

    /// The values on one row, as many as fit in a line.
    pub fn values(&self, p: &Packet, row: usize, f: Format) -> String {
        const MOST: usize = 64;
        let (mut s, mut n) = (String::new(), 0);
        for m in self.marks(p, row).iter().filter(|m| matches!(m.kind, Kind::Data | Kind::Bad | Kind::Partial | Kind::Break)) {
            n += 1;
            if n > MOST {
                continue;
            }
            if n > 1 && f != Format::Ascii {
                s.push(' ');
            }
            match m.kind {
                Kind::Break => s.push_str("break"),
                // Fixed width, so the columns of a dump line up.
                _ if f == Format::Dec && self.protocol == Protocol::Port => {
                    let _ = write!(s, "{:>3}", m.value);
                }
                _ => s.push_str(&f.value(m.value, m.bits)),
            }
        }
        if n > MOST {
            let _ = write!(s, " … {} more", n - MOST);
        }
        s
    }

    /// A packet in one line, values in `f`.
    pub fn describe(&self, p: &Packet, f: Format) -> String {
        let values = |row| self.values(p, row, f);
        let first = |k: Kind| self.marks(p, 0).iter().find(|m| m.kind == k);
        let mut s = match self.protocol {
            Protocol::I2c { .. } => match first(Kind::Address) {
                Some(a) => {
                    let dir = if a.value & 1 == 1 { "read" } else { "write" };
                    format!("{dir} {}  {}", f.single(a.value >> 1, 7), values(0))
                }
                None => "start without address".into(),
            },
            Protocol::Spi(Spi { mosi: Some(_), miso: Some(_), .. }) => format!("MOSI {}   MISO {}", values(0), values(1)),
            Protocol::Spi(_) | Protocol::Uart(_) => values(0),
            Protocol::Port => {
                let mut s = values(0);
                let m = self.marks(p, 0);
                let width = match f {
                    Format::Hex => 3,
                    Format::Dec => 4,
                    Format::Bin => 9,
                    Format::Ascii => 0,
                };
                if width > 0 {
                    // The text next to the values, like a hex dump.
                    let pad = (16 * width + 2usize).saturating_sub(s.len());
                    s.extend(std::iter::repeat_n(' ', pad));
                    s.extend(m.iter().map(|m| if (0x20..0x7F).contains(&m.value) { m.value as u8 as char } else { '·' }));
                }
                s
            }
            Protocol::Mdio { .. } => {
                let of = |k| first(k).map_or(0, |m| m.value);
                let data = self.marks(p, 0).last().map_or(0, |m| m.value);
                let read = first(Kind::Read);
                let op = read.or(first(Kind::Write)).map_or(0, |m| m.value);
                let (phy, reg) = (of(Kind::Phy), of(Kind::Reg));
                let (dir, value) = (if read.is_some() { "read" } else { "write" }, f.single(data, 16));
                if op >> 2 == 1 {
                    let name = REGISTERS.get(reg as usize).copied().unwrap_or("");
                    let link = match (reg, read.is_some() && p.severity == Severity::Info) {
                        (1, true) if data & 4 != 0 => ", link up",
                        (1, true) => ", link down",
                        _ => "",
                    };
                    format!("{dir} PHY {phy} reg {reg} {name} = {value}{link}").replace("  ", " ")
                } else if op == 0 {
                    format!("address PHY {phy} device {reg} → {value}")
                } else {
                    format!("{dir} PHY {phy} device {reg} = {value}")
                }
            }
            Protocol::Mii { .. } => String::new(),
        };
        let mut add = |n: &str| {
            if !s.is_empty() && !s.ends_with(' ') {
                s.push_str("  ");
            }
            s.push_str(n);
        };
        if let Some(n) = &p.note {
            add(n);
        }
        if self.is_open(p)
            && let Some(d) = self.stalled()
        {
            match self.protocol {
                Protocol::I2c { .. } => add(&format!("no stop for {}", fmt_ns(d))),
                Protocol::Spi(_) => add("still selected"),
                _ => {}
            }
        }
        s.trim_end().to_owned()
    }
    fn is_open(&self, p: &Packet) -> bool {
        self.out.open.as_ref().is_some_and(|o| o.t0 == p.t0 && o.marks[0].0 == p.marks[0].0)
    }
    /// An I²C transfer that never ends is a fault in itself.
    pub fn severity(&self, p: &Packet) -> Severity {
        let hung = matches!(self.protocol, Protocol::I2c { .. }) && self.is_open(p) && self.stalled().is_some();
        if hung { Severity::Error } else { p.severity }
    }

    /// Ways to write a mark, longest first.
    pub fn labels(&self, m: &Mark, f: Format) -> Vec<String> {
        let v = f.value(m.value, m.bits);
        let two = |a: &str, b: &str| vec![a.to_owned(), b.to_owned()];
        match (m.kind, self.protocol) {
            (Kind::Start, _) => vec!["S".into()],
            (Kind::Stop, _) => vec!["P".into()],
            (Kind::Ack, _) => two("ACK", "A"),
            (Kind::Nack, _) => two("NACK", "N"),
            (Kind::Address, Protocol::I2c { .. }) => {
                let (long, short) = if m.value & 1 == 1 { ("Read", "R") } else { ("Write", "W") };
                let a = f.single(m.value >> 1, 7);
                vec![format!("{long} {a}"), format!("{short} {a}"), format!("{short} {}", f.value(m.value >> 1, 7)), short.into()]
            }
            (Kind::Read, _) => two("Read", "R"),
            (Kind::Write, _) => two("Write", "W"),
            (Kind::Phy, _) => vec![format!("PHY {}", m.value), m.value.to_string()],
            (Kind::Reg, _) => vec![format!("Reg {}", m.value), m.value.to_string()],
            (Kind::Break, _) => vec!["Break".into()],
            (Kind::Partial, _) => vec![format!("{} bits", m.bits)],
            (_, Protocol::Mdio { .. }) => vec![f.single(m.value, m.bits), v],
            _ => vec![v],
        }
    }
    /// A mark in every base at once.
    pub fn explain(&self, m: &Mark) -> String {
        let what = match (m.kind, self.protocol) {
            (Kind::Start, _) => return "Start".into(),
            (Kind::Stop, _) => return "Stop".into(),
            (Kind::Ack, _) => return "Acknowledged".into(),
            (Kind::Nack, _) => return "Not acknowledged".into(),
            (Kind::Read, _) => return "Read".into(),
            (Kind::Write, _) => return "Write".into(),
            (Kind::Break, _) => return "Break".into(),
            (Kind::Address, Protocol::I2c { .. }) => {
                let dir = if m.value & 1 == 1 { "Read from" } else { "Write to" };
                return format!("{dir} 0x{:02X} · {}   on the wire 0x{:02X}", m.value >> 1, m.value >> 1, m.value);
            }
            (Kind::Address, _) => "MAC address",
            (Kind::Type, _) => "Type",
            (Kind::Check, _) => "Checksum",
            (Kind::Bad, _) => "Error",
            (Kind::Partial, _) => "Incomplete",
            (Kind::Phy, _) => "PHY",
            (Kind::Reg, Protocol::Mdio { .. }) => "Register",
            _ => "Data",
        };
        let mut s =
            format!("{what}  0x{} · {} · 0b{:0w$b}", Format::Hex.value(m.value, m.bits), m.value, m.value, w = m.bits.max(1) as usize);
        if let (true, Some(c)) = (m.bits <= 8, char::from_u32(m.value).filter(|c| c.is_ascii_graphic())) {
            let _ = write!(s, " · '{c}'");
        }
        s
    }
}

const REGISTERS: [&str; 11] = [
    "Control",
    "Status",
    "ID 1",
    "ID 2",
    "Advertise",
    "Partner",
    "Expansion",
    "Next page",
    "Partner page",
    "1000BASE-T control",
    "1000BASE-T status",
];

fn uart(s: &mut UartState, u: &Uart, baud: u32, g: &EdgeStore, next: &mut usize, region: &mut usize, last: usize, out: &mut Out) {
    let bit = 1e9 / baud.max(1) as f64;
    let parity = u.parity != Parity::None;
    let count = 1 + u.bits as usize + parity as usize + u.stop as usize;
    let at = |t0: Ns, k: usize| t0 + ((k as f64 + 0.5) * bit) as Ns;
    // Characters further apart than this belong to different packets.
    let pause = (bit * 200.0) as Ns;
    let idle = !u.inverted;
    while *next < last {
        let i = *next;
        let (t, state, changed) = g.change(i);
        if changed == 0 {
            if *region > 0 {
                out.cut(0);
            }
            *region += 1;
            (s.from, s.changed, s.aligned) = (t, t, false);
        }
        let quiet = t - s.changed;
        if changed >> u.rx & 1 == 0 {
            *next += 1;
            continue;
        }
        s.changed = t;
        // After a hole, a falling edge may be any bit. A whole quiet character settles it.
        s.aligned |= quiet as f64 >= bit * count as f64 || (t - s.from) as f64 > bit * 200.0;
        if high(state, u.rx) == idle || !s.aligned {
            *next += 1;
            continue;
        }
        if out.open.as_ref().is_some_and(|p| t - p.t1 > pause) {
            out.end(0);
        }
        let known = g.known[*region - 1].end;
        if at(t, count - 1) > known {
            if *region == g.known.len() && !g.is_broken() {
                return; // the rest of this character is still to come
            }
            *next += 1;
            continue;
        }
        let mut j = i;
        let mut level = |k: usize| {
            let t = at(t, k);
            while j + 1 < g.t.len() && g.t[j + 1] <= t {
                j += 1;
            }
            high(g.state[j], u.rx) == idle
        };
        if level(0) {
            *next += 1; // too short for a start bit
            continue;
        }
        let mut v = 0u32;
        for k in 0..u.bits as usize {
            let b = level(k + 1) as u32;
            v |= b << if u.msb_first { u.bits as usize - 1 - k } else { k };
        }
        let parity_ok = !parity || {
            let odd = (v.count_ones() + level(1 + u.bits as usize) as u32) % 2 == 1;
            odd == (u.parity == Parity::Odd)
        };
        let stop_ok = (count - u.stop as usize..count).all(&mut level);
        let kind = match (stop_ok, parity_ok) {
            (true, true) => Kind::Data,
            (false, _) if v == 0 => Kind::Break,
            _ => Kind::Bad,
        };
        out.mark(0, t, t + (count as f64 * bit) as Ns, kind, v, u.bits);
        match kind {
            Kind::Break => out.flag(Severity::Warning, ""),
            Kind::Bad if !stop_ok => out.flag(Severity::Error, "framing error, check the baud rate"),
            Kind::Bad => out.flag(Severity::Error, "parity error"),
            _ => {}
        }
        if v == b'\n' as u32 || out.count(0) >= 32 {
            out.end(0);
        }
        (*next, s.changed) = (j + 1, g.t[j]);
    }
    if last == g.t.len() && !g.is_broken() {
        let end = g.known.last().map_or(0, |k| k.end);
        if out.open.as_ref().is_some_and(|p| end - p.t1 > pause) {
            out.end(0);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Scl,
    Sda,
    Clk,
    Mosi,
    Miso,
    Cs,
    Tx,
    Rx,
    Mdc,
    Mdio,
}

/// The part a line plays going by its name, and what is left of the name.
fn role(name: &str) -> Option<(Role, String)> {
    let up = name.to_uppercase();
    let tokens: Vec<&str> = up.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).collect();
    tokens.iter().enumerate().find_map(|(i, t)| {
        let base = t.trim_end_matches(|c: char| c.is_ascii_digit());
        let r = match base {
            "SCL" => Role::Scl,
            "SDA" => Role::Sda,
            "SCK" | "SCLK" | "SPICLK" => Role::Clk,
            "MOSI" | "SDO" | "COPI" => Role::Mosi,
            "MISO" | "SDI" | "CIPO" => Role::Miso,
            "CS" | "NCS" | "CSN" | "SS" | "NSS" | "SSN" => Role::Cs,
            "TX" | "TXD" | "UTX" => Role::Tx,
            "RX" | "RXD" | "URX" => Role::Rx,
            "MDC" => Role::Mdc,
            "MDIO" => Role::Mdio,
            _ => return None,
        };
        let mut rest: Vec<&str> = tokens.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, t)| *t).collect();
        rest.push(&t[base.len()..]);
        Some((r, rest.join(" ")))
    })
}

/// Buses that the names of the lines give away.
pub fn suggest(names: &[String]) -> Vec<Protocol> {
    let mut out = vec![];
    let plain: Vec<String> = names.iter().map(|n| n.to_uppercase().replace([' ', '-', '.'], "_")).collect();
    let mut used = HashSet::new();
    for dir in ["RX", "TX"] {
        let find = |ends: &[String]| plain.iter().position(|n| ends.iter().any(|e| n.ends_with(e.as_str())));
        let clk = find(&[format!("{dir}_CLK"), format!("{dir}CLK"), format!("{dir}C")]);
        let dv = find(&if dir == "RX" { ["RX_DV", "RXDV"] } else { ["TX_EN", "TXEN"] }.map(String::from));
        let data = [0, 1, 2, 3].map(|i| find(&[format!("{dir}D{i}"), format!("{dir}_D{i}")]));
        if let (Some(clk), Some(dv), [Some(a), Some(b), Some(c), Some(d)]) = (clk, dv, data) {
            used.extend([clk, dv, a, b, c, d]);
            out.push(Protocol::Mii { clk, dv, data: [a, b, c, d] });
        }
    }
    let roles: Vec<(usize, Role, String)> =
        names.iter().enumerate().filter(|(i, _)| !used.contains(i)).filter_map(|(i, n)| role(n).map(|(r, k)| (i, r, k))).collect();
    let find = |r: Role, key: &str| roles.iter().find(|x| x.1 == r && x.2 == key).map(|x| x.0);
    for (i, r, key) in &roles {
        match r {
            Role::Scl => out.extend(find(Role::Sda, key).map(|sda| Protocol::I2c { scl: *i, sda })),
            Role::Mdc => out.extend(find(Role::Mdio, key).map(|mdio| Protocol::Mdio { mdc: *i, mdio })),
            Role::Clk => {
                let (mosi, miso, cs) = (find(Role::Mosi, key), find(Role::Miso, key), find(Role::Cs, key));
                if mosi.or(miso).is_some() {
                    out.push(Protocol::Spi(Spi { clk: *i, mosi, miso, cs, mode: None, bits: 8, lsb_first: false, cs_high: false }));
                }
            }
            Role::Tx | Role::Rx => out.push(Protocol::Uart(Uart::new(*i))),
            _ => {}
        }
    }
    out
}

/// All decoders of a session. Buses with telling line names are set up on their own.
#[derive(Default)]
pub struct Decoders {
    pub buses: Vec<Decoder>,
    /// One per serial port, for reading its bytes instead of its text.
    ports: Vec<Decoder>,
    seen: HashSet<(usize, usize)>,
    /// Buses that another probe already covers: its number, then what to add without it.
    covered: Vec<(usize, usize, usize, Protocol)>,
    ids: usize,
    /// Bumped whenever a result may have changed.
    pub revision: u64,
    read: Option<u64>,
}

/// Changes looked at per call, so opening a large recording does not freeze the window.
const BUDGET: usize = 2_000_000;

impl Decoders {
    pub fn add(&mut self, source: usize, stream: usize, protocol: Protocol) -> usize {
        self.ids += 1;
        self.buses.push(Decoder::new(self.ids, source, stream, protocol));
        self.touch();
        self.ids
    }
    pub fn remove(&mut self, id: usize) {
        self.buses.retain(|d| d.id != id);
        self.touch();
    }
    /// Call after changing a decoder.
    pub fn touch(&mut self) {
        self.revision += 1;
        self.read = None;
    }
    pub fn port(&self, source: usize, stream: usize) -> Option<&Decoder> {
        self.ports.iter().find(|d| d.source == source && d.stream == stream)
    }
    pub fn get(&self, id: usize) -> Option<&Decoder> {
        self.buses.iter().chain(&self.ports).find(|d| d.id == id)
    }

    /// Decode what arrived since the last call. False when there is more to do.
    pub fn update(&mut self, s: &Session) -> bool {
        if self.read == Some(s.revision) {
            return true;
        }
        for (source, src) in s.sources.iter().enumerate() {
            for (stream, st) in src.streams.iter().enumerate() {
                if !self.seen.insert((source, stream)) {
                    continue;
                }
                match &st.data {
                    StreamData::Gpio(g) => {
                        for p in suggest(&g.names) {
                            // A second probe on the same nets would repeat every byte.
                            let nets = |s: &Session, a: usize, b: usize, p: &Protocol| -> Vec<String> {
                                let StreamData::Gpio(g) = &s.sources[a].streams[b].data else { return vec![] };
                                p.lines().iter().filter_map(|l| g.names.get(*l).cloned()).collect()
                            };
                            let mine = nets(s, source, stream, &p);
                            let same = |d: &&Decoder| d.source != source && nets(s, d.source, d.stream, &d.protocol) == mine;
                            match self.buses.iter().filter(|d| s.is_shown(d.source)).find(same).map(|d| d.source) {
                                Some(by) => self.covered.push((by, source, stream, p)),
                                None => {
                                    self.add(source, stream, p);
                                }
                            }
                        }
                    }
                    StreamData::Uart(_) => {
                        self.ids += 1;
                        self.ports.push(Decoder::new(self.ids, source, stream, Protocol::Port));
                    }
                    StreamData::Adc(_) | StreamData::Can(_) => {}
                }
            }
        }
        let (free, covered): (Vec<_>, Vec<_>) = std::mem::take(&mut self.covered).into_iter().partition(|c| !s.is_shown(c.0));
        self.covered = covered;
        for (_, source, stream, p) in free {
            self.add(source, stream, p);
        }
        let share = BUDGET / self.buses.len().max(1);
        let mut done = true;
        for d in self.buses.iter_mut().chain(&mut self.ports) {
            done &= d.update(s, share);
        }
        self.revision += 1;
        self.read = done.then_some(s.revision);
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws waveforms on one port. Knows the buses from their specifications only.
    struct Pen {
        g: EdgeStore,
        t: Ns,
        s: u32,
    }
    impl Pen {
        fn new(lines: usize, state: u32) -> Self {
            let mut g = EdgeStore::new((0..lines).map(|i| format!("L{i}")).collect());
            g.observe(0, state);
            Self { g, t: 0, s: state }
        }
        fn wait(&mut self, ns: Ns) -> &mut Self {
            self.t += ns;
            self.g.observe(self.t, self.s);
            self
        }
        fn put(&mut self, line: usize, level: bool) -> &mut Self {
            self.s = self.s & !(1 << line) | (level as u32) << line;
            self.g.observe(self.t, self.s);
            self
        }
        fn uart(&mut self, line: usize, bit: f64, v: u8) {
            let t = self.t;
            for (i, b) in [false].into_iter().chain((0..8).map(|i| v >> i & 1 == 1)).chain([true]).enumerate() {
                self.t = t + (i as f64 * bit) as Ns;
                self.put(line, b);
            }
            self.t = t + (10.0 * bit) as Ns;
            self.g.observe(self.t, self.s);
        }
        /// SCL is line 0, SDA line 1. The last flag is the level of the ninth bit.
        fn i2c_byte(&mut self, v: u8, nack: bool) {
            for b in (0..8).rev().map(|i| v >> i & 1 == 1).chain([nack]) {
                self.wait(1000).put(1, b).wait(1500).put(0, true).wait(2500).put(0, false);
            }
        }
        fn i2c_start(&mut self) {
            self.wait(1000).put(1, true).wait(1000).put(0, true).wait(2500).put(1, false).wait(2500).put(0, false);
        }
        fn i2c_stop(&mut self) {
            self.wait(1000).put(1, false).wait(1500).put(0, true).wait(2500).put(1, true).wait(2500);
        }
        /// CLK 0, MOSI 1, MISO 2.
        fn spi(&mut self, mode: u8, half: Ns, out: u8, back: u8) {
            let (cpol, cpha) = (mode >> 1 == 1, mode & 1 == 1);
            for i in (0..8).rev() {
                let data = |p: &mut Self| {
                    p.put(1, out >> i & 1 == 1).put(2, back >> i & 1 == 1);
                };
                if cpha {
                    self.put(0, !cpol);
                    data(self);
                    self.wait(half).put(0, cpol).wait(half);
                } else {
                    data(self);
                    self.wait(half).put(0, !cpol).wait(half).put(0, cpol);
                }
            }
        }
        fn mdio(&mut self, bits: impl Iterator<Item = bool>) {
            for b in bits {
                self.put(1, b).wait(200).put(0, true).wait(200).put(0, false);
            }
        }
        fn read(&self, p: Protocol) -> Decoder {
            let mut d = Decoder::new(0, 0, 0, p);
            assert!(d.logic(&self.g, usize::MAX));
            // Fed bit by bit, live data must decode to the same.
            let mut live = Decoder::new(0, 0, 0, d.measured().map_or(p, |m| fixed(p, m)));
            while !live.logic(&self.g, 7) {}
            assert_eq!(live.out.packets, d.out.packets);
            assert_eq!(live.out.marks, d.out.marks);
            d
        }
    }
    fn fixed(p: Protocol, m: u32) -> Protocol {
        match p {
            Protocol::Uart(u) => Protocol::Uart(Uart { baud: Some(m), ..u }),
            Protocol::Spi(s) => Protocol::Spi(Spi { mode: Some(m as u8), ..s }),
            p => p,
        }
    }
    fn lines(d: &Decoder, f: Format) -> Vec<String> {
        (0..=d.len()).filter_map(|i| d.packet(i)).map(|p| d.describe(p, f)).collect()
    }
    fn bytes(n: usize, mut seed: u32) -> Vec<u8> {
        std::iter::repeat_with(|| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        })
        .take(n)
        .collect()
    }
    const SPI: Spi = Spi { clk: 0, mosi: Some(1), miso: Some(2), cs: Some(3), mode: None, bits: 8, lsb_first: false, cs_high: false };

    #[test]
    fn formats() {
        assert_eq!(Format::ALL.map(|f| f.value(0x41, 8)), ["41", "65", "01000001", "A"]);
        assert_eq!(Format::ALL.map(|f| f.single(0x48, 7)), ["0x48", "72", "0b1001000", "0x48"]);
        assert_eq!(Format::Ascii.value(0, 8), "<00>");
    }

    #[test]
    fn uart_finds_its_baud_rate() {
        for baud in [9_600u32, 115_200, 921_600] {
            let mut p = Pen::new(2, 0b11);
            p.wait(5_000_000);
            for b in b"boot ok\nvolts 3.31\n" {
                p.uart(1, 1e9 / baud as f64, *b);
            }
            p.wait(50_000_000);
            let d = p.read(Protocol::Uart(Uart::new(1)));
            assert_eq!(d.measured(), Some(baud));
            assert_eq!(lines(&d, Format::Ascii), ["boot ok\\n", "volts 3.31\\n"]);
            assert_eq!(lines(&d, Format::Dec)[0], "98 111 111 116 32 111 107 10");
            let wrong = p.read(Protocol::Uart(Uart { baud: Some(baud * 2), ..Uart::new(1) }));
            assert!(wrong.problems() > 0);
        }
    }

    #[test]
    fn uart_settings_matter() {
        let mut p = Pen::new(1, 1);
        p.wait(5_000_000);
        // 7E1, as the bits of an 8N1 character.
        for v in [0x41u8, 0x43] {
            p.uart(0, 8680.0, v | ((v.count_ones() % 2) as u8) << 7);
        }
        p.wait(50_000_000);
        let u = Uart { baud: Some(115_200), bits: 7, parity: Parity::Even, ..Uart::new(0) };
        assert_eq!(lines(&p.read(Protocol::Uart(u)), Format::Ascii), ["AC"]);
        let odd = p.read(Protocol::Uart(Uart { parity: Parity::Odd, ..u }));
        assert_eq!(lines(&odd, Format::Ascii), ["AC  parity error"]);
        assert_eq!((odd.problems(), odd.packet(0).unwrap().severity), (1, Severity::Error));
        // Two stop bits are not there between back-to-back characters.
        let two = p.read(Protocol::Uart(Uart { baud: Some(115_200), stop: 2, ..Uart::new(0) }));
        assert!(lines(&two, Format::Hex)[0].contains("framing error"));
    }

    #[test]
    fn i2c_transfers() {
        let mut p = Pen::new(2, 0b11);
        p.i2c_start();
        [0x90, 0x05].iter().for_each(|b| p.i2c_byte(*b, false));
        p.i2c_start(); // repeated
        p.i2c_byte(0x91, false);
        p.i2c_byte(0x19, false);
        p.i2c_byte(0x40, true);
        p.i2c_stop();
        p.wait(100_000).i2c_start();
        p.i2c_byte(0xA0, true);
        p.i2c_stop();
        let d = p.read(Protocol::I2c { scl: 0, sda: 1 });
        assert_eq!(lines(&d, Format::Hex), ["write 0x48  05", "read 0x48  19 40", "write 0x50  no device answered"]);
        assert_eq!(lines(&d, Format::Dec)[1], "read 72  25 64");
        assert_eq!(d.problems(), 1, "a NACK at the end of a read is normal");
        assert!((d.clock_hz().unwrap() - 200e3).abs() < 1.0);
        let m = d.marks(d.packet(1).unwrap(), 0);
        assert!(m.windows(2).all(|w| w[0].t1 <= w[1].t0));
    }

    #[test]
    fn a_hung_i2c_bus_says_so() {
        let mut p = Pen::new(2, 0b11);
        p.i2c_start();
        p.i2c_byte(0x91, false);
        p.wait(1000).put(1, false).wait(300_000_000);
        let d = p.read(Protocol::I2c { scl: 0, sda: 1 });
        assert_eq!(d.len(), 0);
        let open = d.packet(0).unwrap();
        assert_eq!(d.describe(open, Format::Hex), "read 0x48  no stop for 300 ms");
        assert_eq!(d.severity(open), Severity::Error);
    }

    #[test]
    fn spi_in_every_mode() {
        let (out, back) = (bytes(12, 1), bytes(12, 2));
        for mode in 0..4u8 {
            for cs in [true, false] {
                let mut p = Pen::new(4, 0b1000 | (mode >> 1) as u32);
                p.wait(400_000);
                for block in 0..3 {
                    p.put(3, !cs).wait(500);
                    (0..4).for_each(|i| p.spi(mode, 500, out[block * 4 + i], back[block * 4 + i]));
                    p.wait(500).put(3, true).wait(400_000);
                }
                let d = p.read(Protocol::Spi(Spi { cs: cs.then_some(3), ..SPI }));
                assert_eq!(d.measured(), Some(mode as u32), "cs {cs}");
                let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
                let want: Vec<_> =
                    (0..3).map(|b| b * 4..b * 4 + 4).map(|r| format!("MOSI {}   MISO {}", hex(&out[r.clone()]), hex(&back[r]))).collect();
                assert_eq!(lines(&d, Format::Hex), want, "mode {mode}, cs {cs}");
                assert_eq!(d.problems(), 0);
            }
        }
    }

    #[test]
    fn spi_reports_bits_that_do_not_fit() {
        let mut p = Pen::new(4, 0b1000);
        p.wait(100_000).put(3, false).wait(500);
        [0x9F, 0x12, 0x34].iter().for_each(|b| p.spi(0, 500, *b, 0));
        p.wait(500).put(3, true).wait(100_000);
        let with = |s: Spi| p.read(Protocol::Spi(Spi { mode: Some(0), miso: None, ..s }));
        assert_eq!(lines(&with(SPI), Format::Hex), ["9F 12 34"]);
        assert_eq!(lines(&with(Spi { bits: 16, ..SPI }), Format::Hex), ["9F12 34  8 bits left over"]);
        assert_eq!(lines(&with(Spi { bits: 24, ..SPI }), Format::Hex), ["9F1234"]);
        assert_eq!(lines(&with(Spi { lsb_first: true, ..SPI }), Format::Hex), ["F9 48 2C"]);
        // The data line alone, wired to the other input.
        let d = p.read(Protocol::Spi(Spi { mode: Some(0), mosi: None, miso: Some(1), ..SPI }));
        assert_eq!((d.rows(), lines(&d, Format::Hex)), (1, vec!["9F 12 34".to_owned()]));
        assert_eq!(d.marks(d.packet(0).unwrap(), 0).len(), 3);
    }

    #[test]
    #[allow(clippy::unusual_byte_groupings)] // grouped by field
    fn mdio_registers() {
        let bits = |v: u32, n: usize| (0..n).rev().map(move |i| v >> i & 1 == 1);
        let mut p = Pen::new(2, 0b10);
        p.wait(1000);
        // Read register 1 of PHY 3: turnaround is Z then 0.
        p.mdio(bits(!0, 32).chain(bits(0b0110_00011_00001_10, 16)).chain(bits(0x796D, 16)));
        // Write register 0, without another preamble.
        p.mdio(bits(0b0101_00011_00000_10, 16).chain(bits(0x1200, 16)));
        // Nobody drives the bus.
        p.mdio(bits(!0, 32).chain(bits(0b0110_00111_00010_11, 16)).chain(bits(0xFFFF, 16)));
        // Clause 45: address, then read.
        p.mdio(bits(!0, 32).chain(bits(0b0000_00001_00011_10, 16)).chain(bits(0x0020, 16)));
        p.mdio(bits(!0, 32).chain(bits(0b0011_00001_00011_10, 16)).chain(bits(0x1001, 16)));
        let d = p.read(Protocol::Mdio { mdc: 0, mdio: 1 });
        assert_eq!(
            lines(&d, Format::Hex),
            [
                "read PHY 3 reg 1 Status = 0x796D, link up",
                "write PHY 3 reg 0 Control = 0x1200",
                "read PHY 7 reg 2 ID 1 = 0xFFFF  no PHY answered",
                "address PHY 1 device 3 → 0x0020",
                "read PHY 1 device 3 = 0x1001",
            ]
        );
        assert_eq!(lines(&d, Format::Dec)[1], "write PHY 3 reg 0 Control = 4608");
    }

    #[test]
    fn ethernet_frames_on_mii() {
        // An ARP request; its checksum computed with zlib's crc32.
        let mut f: Vec<u8> = vec![0xFF; 6];
        f.extend([0x02, 0, 0, 0, 0, 0x01, 0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, 1, 0x02, 0, 0, 0, 0, 0x01, 192, 0, 2, 20]);
        f.extend([0, 0, 0, 0, 0, 0, 192, 0, 2, 1]);
        f.resize(60, 0);
        f.extend(ARP_FCS);
        let draw = |f: &[u8]| {
            let mut p = Pen::new(6, 0);
            let nibble = |p: &mut Pen, dv: bool, v: u8| {
                p.put(1, dv);
                (0..4).for_each(|i| _ = p.put(2 + i, v >> i & 1 == 1));
                p.wait(200).put(0, true).wait(200).put(0, false);
            };
            (0..10).for_each(|_| nibble(&mut p, false, 0));
            for b in [0x55; 7].iter().chain(&[0xD5]).chain(f) {
                nibble(&mut p, true, b & 15);
                nibble(&mut p, true, b >> 4);
            }
            (0..30).for_each(|_| nibble(&mut p, false, 0));
            p.read(Protocol::Mii { clk: 0, dv: 1, data: [2, 3, 4, 5] })
        };
        let d = draw(&f);
        let text = "02:00:00:00:00:01 → everyone  ARP who has 192.0.2.1? tell 192.0.2.20, 64 bytes";
        assert_eq!(lines(&d, Format::Hex), [text]);
        assert_eq!(d.problems(), 0);
        assert!(d.marks(d.packet(0).unwrap(), 0).iter().map(|m| m.value as u8).eq(f.iter().copied()));
        f[40] ^= 1;
        assert!(lines(&draw(&f), Format::Hex)[0].ends_with("64 bytes, checksum error"));
        assert!(lines(&draw(&f[..20]), Format::Hex)[0].ends_with("shorter than 64 bytes"));
    }
    const ARP_FCS: [u8; 4] = [0x08, 0x17, 0x7A, 0x0D];

    #[test]
    fn nothing_is_read_across_a_hole() {
        let mut p = Pen::new(2, 0b11);
        p.i2c_start();
        p.i2c_byte(0x90, false);
        p.i2c_byte(0x11, false);
        p.g.mark_lost();
        p.i2c_byte(0x22, false);
        p.i2c_stop();
        p.i2c_start();
        p.i2c_byte(0x90, false);
        p.i2c_byte(0x33, false);
        p.i2c_stop();
        let d = p.read(Protocol::I2c { scl: 0, sda: 1 });
        assert_eq!(lines(&d, Format::Hex), ["write 0x48  11  cut off by lost data", "write 0x48  33"]);

        // A serial line joined in the middle of a character waits for a pause.
        let mut p = Pen::new(1, 1);
        p.wait(1_000_000);
        p.uart(0, 10_000.0, 0x41);
        p.g.mark_lost();
        p.t += 30_000;
        (p.s, _) = (0, p.g.observe(p.t, 0));
        p.wait(15_000).put(0, true).wait(10_000).put(0, false).wait(10_000).put(0, true).wait(2_000_000);
        p.uart(0, 10_000.0, 0x42);
        p.wait(50_000_000);
        let d = p.read(Protocol::Uart(Uart { baud: Some(100_000), ..Uart::new(0) }));
        assert_eq!(lines(&d, Format::Ascii), ["A  cut off by lost data", "B"]);
    }

    #[test]
    fn names_give_buses_away() {
        let s = |n: &[&str]| suggest(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(s(&["nRST", "SCL", "SDA"]), [Protocol::I2c { scl: 1, sda: 2 }]);
        assert_eq!(s(&["I2C1_SDA", "I2C1_SCL", "I2C2_SCL"]), [Protocol::I2c { scl: 1, sda: 0 }]);
        assert_eq!(s(&["SCK", "MOSI", "MISO", "CS"]), [Protocol::Spi(SPI)]);
        assert_eq!(s(&["FLASH_SCLK", "FLASH_MISO", "LCD_CS"]), [Protocol::Spi(Spi { mosi: None, miso: Some(1), cs: None, ..SPI })]);
        assert_eq!(s(&["MDC", "MDIO", "GPS_TX"]), [Protocol::Mdio { mdc: 0, mdio: 1 }, Protocol::Uart(Uart::new(2))]);
        assert_eq!(s(&["RX_CLK", "RX_DV", "RXD0", "RXD1", "RXD2", "RXD3"]), [Protocol::Mii { clk: 0, dv: 1, data: [2, 3, 4, 5] }]);
        assert!(s(&["D0", "D1", "CLK", "LED", "RESET"]).is_empty());
    }

    #[test]
    fn serial_ports_as_a_hex_dump() {
        let mut u = UartStore::new(115_200);
        u.push(0, 1_562_500, b"Hello, bench 01\r\n!", 0);
        u.push(900_000_000, 900_086_805, &[0], 0);
        let mut d = Decoder::new(0, 0, 0, Protocol::Port);
        d.port(&u);
        let l = lines(&d, Format::Hex);
        assert_eq!(l[0], "48 65 6C 6C 6F 2C 20 62 65 6E 63 68 20 30 31 0D   Hello, bench 01·");
        assert_eq!(l[1].split_whitespace().collect::<Vec<_>>(), ["0A", "21", "·!"]);
        assert_eq!(l[2].split_whitespace().next(), Some("00"));
        assert!(lines(&d, Format::Dec)[0].starts_with(" 72 101 108"));
    }
}
