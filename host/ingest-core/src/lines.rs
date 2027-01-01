//! Telemetry as JSON, one object per line, for sources where writing the binary
//! frames is more work than the job deserves: a script around an instrument, or an
//! Arduino sketch. `docs/plugins.md` describes the format.
//!
//! [`Lines`] turns it into ordinary frames, so nothing further on knows the difference.

use crate::link::Link;
use bbench_protocol::*;
use serde::Deserialize;
use std::{collections::HashSet, io, time::Instant};

const MAX_LINE: usize = 4 << 20;
const PER_FRAME: usize = (MAX_PAYLOAD - Adc::HEAD) / 2;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HelloMsg {
    name: String,
    #[serde(default)]
    firmware: String,
    /// Rate of the source's own clock. Without it, arrival times are used.
    clock_hz: Option<u32>,
    t: Option<u64>,
    #[serde(default)]
    writable: bool,
    streams: Vec<StreamMsg>,
}
#[derive(Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
enum StreamMsg {
    Uart {
        name: String,
        #[serde(default = "default_baud")]
        baud: u32,
    },
    Logic {
        name: String,
        lines: Vec<String>,
    },
    Analog {
        name: String,
        unit: String,
        min: f64,
        max: f64,
        #[serde(default)]
        continuous: bool,
    },
    Can {
        name: String,
        #[serde(default = "default_bitrate")]
        bitrate: u32,
        /// Only for CAN FD with rate switching.
        #[serde(default)]
        data_bitrate: u32,
    },
}
fn default_bitrate() -> u32 {
    500_000
}
fn default_baud() -> u32 {
    115_200
}
impl StreamMsg {
    fn name(&self) -> &str {
        match self {
            Self::Uart { name, .. } | Self::Logic { name, .. } | Self::Analog { name, .. } | Self::Can { name, .. } => name,
        }
    }
}

/// Everything after the hello. One struct, because serde explains a wrong field in
/// it far better than in an enum that has to be guessed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Msg {
    hello: Option<HelloMsg>,
    stream: Option<String>,
    t: Option<u64>,
    value: Option<f64>,
    values: Option<Vec<f64>>,
    /// Seconds between `values`.
    period: Option<f64>,
    state: Option<u32>,
    edges: Option<Vec<(u64, u32)>>,
    text: Option<String>,
    hex: Option<String>,
    lost: Option<u32>,
    /// A CAN message: its identifier, with the bytes in `hex`.
    id: Option<u32>,
    #[serde(default)]
    extended: bool,
    #[serde(default)]
    fd: bool,
    #[serde(default)]
    brs: bool,
    /// Bytes that a remote request asks for.
    remote: Option<u8>,
    /// What went wrong on a CAN bus: stuff, form, ack, bit, crc or other.
    error: Option<String>,
    log: Option<String>,
    level: Option<String>,
}

/// A reading that holds until the next one.
#[derive(Clone, Copy)]
struct Held {
    t: u64,
    raw: u16,
    interval: Option<u64>,
}

struct Stream {
    desc: StreamMsg,
    scale_nano: i32,
    offset_micro: i32,
    held: Option<Held>,
    /// End of what has been sent.
    end: u64,
}
impl Stream {
    fn new(desc: StreamMsg) -> Result<Self, String> {
        let mut s = Self { desc, scale_nano: 0, offset_micro: 0, held: None, end: 0 };
        let n = s.desc.name();
        match &s.desc {
            _ if n.is_empty() => return Err("a stream has no name".into()),
            StreamMsg::Can { bitrate: 0, .. } => return Err(format!("{n}: bitrate must not be 0")),
            StreamMsg::Uart { baud: 0, .. } => return Err(format!("{n}: baud must not be 0")),
            StreamMsg::Logic { lines, .. } if !(1..=32).contains(&lines.len()) => {
                return Err(format!("{n}: a logic stream has 1 to 32 lines, not {}", lines.len()));
            }
            StreamMsg::Analog { min, max, unit, .. } => {
                let (scale, offset) = ((max - min) / 65535.0 * 1e9, min * 1e6);
                if max - min < 1e-6 {
                    return Err(format!("{n}: max must be above min. For tiny ranges use a smaller unit"));
                }
                if scale > i32::MAX as f64 || offset.abs() > i32::MAX as f64 {
                    return Err(format!("{n}: {min} to {max} {unit} is too wide. Use a larger unit, such as k{unit}"));
                }
                (s.scale_nano, s.offset_micro) = (scale.ceil().max(1.0) as i32, offset.round() as i32);
            }
            _ => {}
        }
        Ok(s)
    }
}

struct Device {
    name: String,
    firmware: String,
    clock_hz: Option<u32>,
    writable: bool,
    /// Position in `Lines::streams` of each stream it announced.
    announced: Vec<usize>,
    boot_id: u32,
}
impl Device {
    fn tick_hz(&self) -> u32 {
        self.clock_hz.unwrap_or(1_000_000_000)
    }
}

/// Turns lines into frames, and frames from the host into lines.
pub struct Decoder {
    t0: Instant,
    line: Vec<u8>,
    device: Option<Device>,
    /// Every stream ever announced. The position is its id, so a stream that is
    /// announced differently later on does not inherit the old one's scale.
    streams: Vec<Stream>,
    last_raw: u64,
    wraps: u64,
    pub out: Vec<u8>,
    seq: u16,
    rx: Deframer,
    told: HashSet<String>,
    /// Listening may have started in the middle of a line.
    partial: bool,
}

impl Decoder {
    pub fn new(t0: Instant, partial: bool) -> Self {
        Self {
            t0,
            line: vec![],
            device: None,
            streams: vec![],
            last_raw: 0,
            wraps: 0,
            out: vec![],
            seq: 0,
            rx: Deframer::new(),
            told: HashSet::new(),
            partial,
        }
    }
    fn now(&self) -> u64 {
        self.t0.elapsed().as_nanos() as u64
    }

    fn emit(&mut self, ty: FrameType, channel: usize, ticks: u64, parts: &[&[u8]]) {
        let mut wire = [0; MAX_WIRE];
        if let Ok(n) = encode_frame(FrameHeaderV1::new(ty, channel as u8, 0, self.seq, ticks), parts, &mut wire) {
            self.seq = self.seq.wrapping_add(1);
            self.out.extend_from_slice(&wire[..n]);
        }
    }

    fn log(&mut self, level: u8, text: &str) {
        let t = match self.device.as_ref().map(|d| d.clock_hz) {
            Some(Some(_)) => self.wraps + self.last_raw,
            _ => self.now(),
        };
        let mut n = text.len().min(MAX_PAYLOAD - 1);
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        self.emit(FrameType::Log, 0, t, &[&[level], &text.as_bytes()[..n]]);
    }
    /// Reaches the author through the app and `bbench check`. Each is told once.
    fn complain(&mut self, text: String) {
        if self.told.len() < 32 && self.told.insert(text.clone()) {
            self.log(2, &text);
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                let r = self.one(line.trim_ascii());
                if let (Err(e), false) = (r, self.partial) {
                    self.complain(e);
                }
                self.partial = false;
            } else if self.line.len() > MAX_LINE {
                self.line.clear();
                self.partial = true;
                self.complain("a line is longer than 4 MB".into());
            }
        }
    }

    fn one(&mut self, line: &[u8]) -> Result<(), String> {
        if line.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(line);
        let short: String = text.chars().take(60).collect();
        if line[0] != b'{' {
            return Err(format!("this line is not JSON: {short}"));
        }
        let m: Msg = serde_json::from_slice(line).map_err(|e| format!("{e} in {short}"))?;
        if let Some(h) = m.hello {
            return self.hello(h);
        }
        if let Some(text) = &m.log {
            let level = match m.level.as_deref() {
                Some("error") => 1,
                Some("warning") => 2,
                None | Some("info") => 3,
                Some(l) => return Err(format!("level {l:?} is not error, warning or info")),
            };
            self.log(level, text);
            return Ok(());
        }
        let Some(d) = &self.device else { return Err("data arrived before a hello".into()) };
        let clock = d.clock_hz;
        let name = m.stream.as_deref().ok_or("a line has neither hello, log nor stream")?;
        let id =
            *d.announced.iter().find(|&&i| self.streams[i].desc.name() == name).ok_or_else(|| format!("{name} is not in the hello"))?;
        let t = match (clock, m.t, &m.edges) {
            (None, None, _) => self.now(),
            (None, Some(_), _) => return Err("t needs a clock_hz in the hello".into()),
            (Some(_), Some(t), _) => self.tick(t),
            (Some(_), None, Some(e)) if !e.is_empty() => self.tick(e[0].0),
            (Some(_), None, _) => return Err(format!("{name}: t is missing, but the hello has a clock_hz")),
        };
        if let Some(lost) = m.lost {
            let g = Gap { reason: gap_reason::HW_OVERRUN, lost, start_ticks: self.streams[id].end.min(t) };
            self.emit(FrameType::Gap, id, t, &[&g.to_bytes()]);
            self.streams[id].held = None;
        }
        if matches!(self.streams[id].desc, StreamMsg::Can { .. }) {
            return self.can(id, t, &m);
        }
        if m.id.is_some() || m.error.is_some() {
            return Err(format!("{name}: only a can stream takes id or error"));
        }
        let wrong = |what: &str| Err(format!("{name}: this stream does not take {what}"));
        match (&self.streams[id].desc, m.value, m.values, m.state, m.edges, m.text, m.hex) {
            (_, None, None, None, None, None, None) if m.lost.is_some() => Ok(()),
            (_, None, None, None, None, None, None) => Err(format!("{name}: a line carries no data")),
            (StreamMsg::Analog { .. }, Some(v), None, None, None, None, None) => {
                self.reading(id, t, v);
                Ok(())
            }
            (StreamMsg::Analog { .. }, None, Some(v), None, None, None, None) => {
                let p = m.period.filter(|p| *p > 0.0).ok_or_else(|| format!("{name}: values need a period in seconds"))?;
                self.block(id, t, &v, p)
            }
            (StreamMsg::Logic { .. }, None, None, Some(s), None, None, None) => self.edges(id, &[(t, s)]),
            (StreamMsg::Logic { .. }, None, None, None, Some(e), None, None) => {
                if clock.is_none() {
                    return Err(format!("{name}: edges need a clock_hz in the hello. Send state instead"));
                }
                let e: Vec<_> = e.into_iter().map(|(t, s)| (self.tick(t), s)).collect();
                self.edges(id, &e)
            }
            (StreamMsg::Uart { baud, .. }, None, None, None, None, Some(s), None) => {
                let baud = *baud;
                self.bytes(id, m.t.map(|_| t), s.as_bytes(), baud);
                Ok(())
            }
            (StreamMsg::Uart { baud, .. }, None, None, None, None, None, Some(h)) => {
                let baud = *baud;
                let b = unhex(&h).ok_or_else(|| format!("{name}: {h:?} is not hexadecimal"))?;
                self.bytes(id, m.t.map(|_| t), &b, baud);
                Ok(())
            }
            (StreamMsg::Can { .. }, ..) => Ok(()),
            (StreamMsg::Analog { .. }, ..) => wrong("anything but one value or values"),
            (StreamMsg::Logic { .. }, ..) => wrong("anything but one state or edges"),
            (StreamMsg::Uart { .. }, ..) => wrong("anything but one text or hex"),
        }
    }

    fn hello(&mut self, h: HelloMsg) -> Result<(), String> {
        match (h.clock_hz, h.t) {
            (Some(0), _) => return Err("clock_hz must not be 0".into()),
            (Some(_), None) => return Err("a hello with clock_hz also needs t, the clock's value now".into()),
            (None, Some(_)) => return Err("t needs a clock_hz in the hello".into()),
            _ => {}
        }
        let mut names = HashSet::new();
        if let Some(d) = h.streams.iter().find(|s| !names.insert(s.name())) {
            return Err(format!("two streams are called {}", d.name()));
        }
        // Sources repeat their hello for hosts that connect late.
        let same = self.device.as_ref().is_some_and(|d| {
            (&d.name, &d.firmware, d.clock_hz, d.writable) == (&h.name, &h.firmware, h.clock_hz, h.writable)
                && d.announced.iter().map(|&i| &self.streams[i].desc).eq(h.streams.iter())
        });
        if same {
            h.t.map(|t| self.tick(t));
            return Ok(());
        }
        let mut announced = vec![];
        for desc in h.streams {
            let i = match self.streams.iter().position(|s| s.desc == desc) {
                Some(i) => i,
                None if self.streams.len() == 256 => return Err("more than 256 streams".into()),
                None => {
                    self.streams.push(Stream::new(desc)?);
                    self.streams.len() - 1
                }
            };
            announced.push(i);
        }
        (self.last_raw, self.wraps) = (h.t.unwrap_or(0), 0);
        self.device =
            Some(Device { name: h.name, firmware: h.firmware, clock_hz: h.clock_hz, writable: h.writable, announced, boot_id: 0 });
        self.announce()
    }

    /// Introduce the device to the host, as freshly started.
    fn announce(&mut self) -> Result<(), String> {
        let (now, boot_id) = (self.now(), self.t0.elapsed().as_nanos() as u32 | 1);
        let Some(d) = &mut self.device else { return Ok(()) };
        d.boot_id = boot_id;
        let mut flags = if d.clock_hz.is_none() { device_flags::HOST_CLOCK } else { 0 };
        if d.writable {
            flags |= device_flags::CAN_TX;
        }
        let info = DeviceInfo { flags, tick_hz: d.tick_hz(), boot_id, uid: [0; 8], name: &d.name, firmware: &d.firmware };
        let mut buf = [0; MAX_PAYLOAD];
        let mut m = ManifestWriter::new(&mut buf, &info);
        for &i in &d.announced {
            let s = &mut self.streams[i];
            (s.held, s.end) = (None, 0);
            match &s.desc {
                StreamMsg::Uart { name, baud } => m.uart(i as u8, name, *baud),
                StreamMsg::Can { name, bitrate, data_bitrate } => m.can(i as u8, name, *bitrate, *data_bitrate),
                StreamMsg::Logic { name, lines } => m.gpio(i as u8, name, &lines.iter().map(|l| &**l).collect::<Vec<_>>()),
                StreamMsg::Analog { name, unit, .. } => match unit.as_str() {
                    // The host looks for sags and overshoots on volts only.
                    "V" => m.adc(i as u8, name, Unit::Volt, 16, s.scale_nano, s.offset_micro),
                    "A" => m.adc(i as u8, name, Unit::Ampere, 16, s.scale_nano, s.offset_micro),
                    "°C" => m.adc(i as u8, name, Unit::Celsius, 16, s.scale_nano, s.offset_micro),
                    u => m.adc_in(i as u8, name, u, 16, s.scale_nano, s.offset_micro),
                },
            }
        }
        let ticks = if d.clock_hz.is_some() { self.last_raw } else { now };
        let Some(n) = m.finish() else {
            self.device = None;
            return Err("the hello does not fit in 1024 bytes. Use fewer streams or shorter names".into());
        };
        self.emit(FrameType::Hello, 0, ticks, &[&buf[..n]]);
        Ok(())
    }

    /// Extend the source's clock. A 32-bit one may wrap, which `micros()` does every
    /// 72 minutes; any other large step back means that the source restarted.
    fn tick(&mut self, raw: u64) -> u64 {
        const TOP: u64 = 1 << 32;
        const NEAR: u64 = 1 << 28;
        let last = self.last_raw;
        if raw >= last {
            if self.wraps > 0 && last < NEAR && (TOP - NEAR..TOP).contains(&raw) {
                return self.wraps - TOP + raw; // from just before the wrap
            }
            self.last_raw = raw;
        } else if raw < NEAR && (TOP - NEAR..TOP).contains(&last) {
            self.wraps += TOP;
            self.last_raw = raw;
        } else if last - raw > self.device.as_ref().map_or(0, |d| d.tick_hz()) as u64 {
            (self.last_raw, self.wraps) = (raw, 0);
            let _ = self.announce();
        }
        self.wraps + raw
    }

    fn quantize(&mut self, id: usize, v: f64) -> u16 {
        let s = &self.streams[id];
        let raw = ((v - s.offset_micro as f64 * 1e-6) / (s.scale_nano as f64 * 1e-9)).round();
        if !(0.0..=65535.0).contains(&raw)
            && let StreamMsg::Analog { name, unit, min, max, .. } = &s.desc
        {
            let text = format!("{name} left its range of {min} to {max} {unit} and is shown clipped");
            self.complain(text);
        }
        raw as u16 // saturates
    }

    /// Single readings come whenever they come. Each holds until the next one, or for
    /// as long as is usual if that one is late: then something stalled.
    fn reading(&mut self, id: usize, t: u64, v: f64) {
        let raw = self.quantize(id, v);
        let mut interval = None;
        if let Some(h) = self.streams[id].held {
            let d = t.saturating_sub(h.t);
            if d == 0 {
                self.streams[id].held = Some(Held { raw, ..h });
                return;
            }
            let shown = match h.interval {
                Some(usual) if d > usual * 4 => usual,
                _ => d,
            };
            interval = Some(shown);
            // A sample period has 24 bits of ticks.
            let n = shown.div_ceil((1 << 24) - 1);
            let q8 = (shown * 256 / n) as u32;
            let body = [h.raw.to_le_bytes(); PER_FRAME];
            for k in (0..n).step_by(PER_FRAME) {
                let count = (n - k).min(PER_FRAME as u64) as usize;
                self.emit(FrameType::Adc, id, h.t + k * shown / n, &[&q8.to_le_bytes(), body[..count].as_flattened()]);
            }
        }
        let s = &mut self.streams[id];
        (s.held, s.end) = (Some(Held { t, raw, interval }), t);
    }

    /// Evenly spaced samples. `t` is the first one's time, or when they arrived.
    fn block(&mut self, id: usize, t: u64, v: &[f64], period: f64) -> Result<(), String> {
        let d = self.device.as_ref().unwrap();
        let (step, own_clock) = (period * d.tick_hz() as f64, d.clock_hz.is_some());
        let s = &self.streams[id];
        let StreamMsg::Analog { name, continuous, .. } = &s.desc else { return Ok(()) };
        let q8 = (step * 256.0).round();
        if !(1.0..=u32::MAX as f64).contains(&q8) {
            return Err(format!("{name}: a period of {period} s does not fit this clock. Send slow readings one value at a time"));
        }
        let length = (v.len() as f64 * step) as u64;
        let start = if own_clock {
            t
        } else {
            let start = t.saturating_sub(length);
            // Arrival times jitter. Only the source knows whether it paused in between.
            let slack = length.max(50_000_000);
            if s.end > 0 && (start < s.end || (*continuous && start - s.end < slack)) {
                if s.end > start + slack {
                    let text = format!("{name} sends samples faster than its period says");
                    self.complain(text);
                }
                self.streams[id].end
            } else {
                start
            }
        };
        for (k, part) in v.chunks(PER_FRAME).enumerate() {
            let raw: Vec<u8> = part.iter().flat_map(|v| self.quantize(id, *v).to_le_bytes()).collect();
            let at = start + ((k * PER_FRAME) as f64 * step) as u64;
            self.emit(FrameType::Adc, id, at, &[&(q8 as u32).to_le_bytes(), &raw]);
        }
        let s = &mut self.streams[id];
        (s.end, s.held) = (start + length, None);
        Ok(())
    }

    fn edges(&mut self, id: usize, e: &[(u64, u32)]) -> Result<(), String> {
        let StreamMsg::Logic { name, lines } = &self.streams[id].desc else { return Ok(()) };
        if !e.is_sorted_by_key(|e| e.0) {
            return Err(format!("{name}: edges are not in order of time"));
        }
        let unused = u32::MAX.checked_shl(lines.len() as u32).unwrap_or(0);
        if e.iter().any(|e| e.1 & unused != 0) {
            return Err(format!("{name}: a state has bits beyond its {} lines", lines.len()));
        }
        let mut w = EdgesWriter::new(lines.len().div_ceil(8) as u8);
        let mut open = false;
        for &(t, s) in e {
            if open && w.push(t, s) {
                continue;
            }
            if open {
                self.emit(FrameType::Edges, id, w.start_ticks(), &[w.payload()]);
            }
            w.begin(t, s);
            open = true;
        }
        if open {
            self.emit(FrameType::Edges, id, w.start_ticks(), &[w.payload()]);
            self.streams[id].end = w.last_ticks();
        }
        Ok(())
    }

    fn can(&mut self, id: usize, t: u64, m: &Msg) -> Result<(), String> {
        let name = self.streams[id].desc.name().to_owned();
        if m.value.is_some() || m.values.is_some() || m.state.is_some() || m.edges.is_some() || m.text.is_some() {
            return Err(format!("{name}: a can stream takes id and hex, or error"));
        }
        let flag = |on: bool, f: u8| if on { f } else { 0 };
        let (number, flags, data, len);
        if let Some(e) = &m.error {
            let code = ["stuff", "form", "ack", "bit", "crc", "other"].iter().position(|x| x == e);
            let code = code.ok_or_else(|| format!("{name}: error {e:?} is not stuff, form, ack, bit, crc or other"))?;
            number =
                [can_error::STUFF, can_error::FORM, can_error::ACK, can_error::RECESSIVE, can_error::CRC, can_error::OTHER][code] as u32;
            (flags, data, len) = (can_flags::ERROR, vec![], 0);
        } else {
            let Some(n) = m.id else {
                return if m.lost.is_some() { Ok(()) } else { Err(format!("{name}: a message needs an id")) };
            };
            let fd = m.fd || m.brs;
            // A number this large can only be a long identifier.
            let extended = m.extended || n > 0x7FF;
            if n >= 1 << 29 {
                return Err(format!("{name}: id {n} has more than 29 bits"));
            }
            data = match &m.hex {
                Some(h) => unhex(h).ok_or_else(|| format!("{name}: {h:?} is not hexadecimal"))?,
                None => vec![],
            };
            if m.remote.is_some() && (fd || !data.is_empty()) {
                return Err(format!("{name}: a remote request carries no data, and is not part of CAN FD"));
            }
            let announced = m.remote.unwrap_or(data.len().min(255) as u8);
            if !(0..16).any(|d| can_length(d, fd) as usize == (announced as usize).max(data.len())) {
                let allowed = if fd { "0 to 8, 12, 16, 20, 24, 32, 48 or 64" } else { "0 to 8" };
                return Err(format!("{name}: a message has {allowed} bytes, not {}", data.len().max(announced as usize)));
            }
            (number, len) = (n, announced);
            flags = flag(extended, can_flags::EXTENDED)
                | flag(m.remote.is_some(), can_flags::REMOTE)
                | flag(fd, can_flags::FD)
                | flag(m.brs, can_flags::RATE_SWITCH);
        }
        let mut w = CanWriter::new();
        w.push(t, &CanMessage { id: number, flags, len, data: &data });
        self.emit(FrameType::Can, id, t, &[w.payload()]);
        self.streams[id].end = t;
        Ok(())
    }

    /// `t` is the start of the text, or `None` if it just arrived.
    fn bytes(&mut self, id: usize, t: Option<u64>, b: &[u8], baud: u32) {
        let hz = self.device.as_ref().unwrap().tick_hz() as u64;
        let wire = |n: usize| n as u64 * 10 * hz / baud as u64;
        let now = self.now();
        let (start, span) = match t {
            Some(t) => (t, wire(b.len())),
            None => crate::link::chunk_time(now, self.streams[id].end, b.len(), baud),
        };
        const PART: usize = MAX_PAYLOAD - 4;
        for (k, part) in b.chunks(PART).enumerate() {
            let at = |n: usize| span * n as u64 / b.len() as u64;
            let ticks = at(part.len()).min(u32::MAX as u64) as u32;
            self.emit(FrameType::Uart, id, start + at(k * PART), &[&ticks.to_le_bytes(), part]);
        }
        self.streams[id].end = start + span;
    }

    /// Commands from the host, as lines for the source.
    pub fn commands(&mut self, frames: &[u8]) -> Vec<u8> {
        let mut out = String::new();
        let (d, streams) = (self.device.as_ref().filter(|d| d.writable), &self.streams);
        self.rx.feed(frames, |f| {
            let Ok(f) = f else { return };
            let name = |d: &Device| d.announced.iter().find(|i| **i == f.header.channel as usize).map(|&i| streams[i].desc.name());
            let line = match (f.decode(), d) {
                (Some(Payload::HelloReq), _) => serde_json::json!({"do": "hello"}),
                (Some(Payload::UartWrite(b)), Some(d)) => match std::str::from_utf8(b) {
                    Ok(s) => serde_json::json!({"do": "write", "stream": name(d), "text": s}),
                    Err(_) => {
                        let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
                        serde_json::json!({"do": "write", "stream": name(d), "hex": hex})
                    }
                },
                (Some(Payload::UartConfig { baud }), Some(d)) => serde_json::json!({"do": "baud", "stream": name(d), "baud": baud}),
                _ => return,
            };
            out += &format!("{line}\n");
        });
        out.into_bytes()
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let d: Vec<u8> = s.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let (pairs, rest) = d.as_chunks::<2>();
    rest.is_empty().then(|| pairs.iter().map(|p| p[0] << 4 | p[1]).collect())
}

/// A link whose far end speaks lines.
pub struct Lines<L> {
    inner: L,
    d: Decoder,
}
impl<L: Link> Lines<L> {
    /// `partial`: listening may start in the middle of a line, as on a serial port.
    pub fn new(inner: L, t0: Instant, partial: bool) -> Self {
        Self { inner, d: Decoder::new(t0, partial) }
    }
}
impl<L: Link> Link for Lines<L> {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.d.out.is_empty() {
            let n = self.inner.recv(buf)?;
            self.d.feed(&buf[..n]);
        }
        let n = self.d.out.len().min(buf.len());
        buf[..n].copy_from_slice(&self.d.out[..n]);
        self.d.out.drain(..n);
        Ok(n)
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        let c = self.d.commands(b);
        if c.is_empty() { Ok(()) } else { self.inner.send(&c) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        record::{LinkState, Record},
        session::{Session, StreamData},
    };

    fn play(d: &mut Decoder, lines: &str) -> Vec<(FrameHeaderV1, Vec<u8>)> {
        d.feed(lines.as_bytes());
        let mut v = vec![];
        Deframer::new().feed(&std::mem::take(&mut d.out), |f| {
            let f = f.unwrap();
            v.push((f.header, f.payload.to_vec()));
        });
        v
    }
    fn session(lines: &str) -> Session {
        let mut s = Session::default();
        s.apply(&Record::Source { src: 0, uri: "x://".into() });
        s.apply(&Record::Link { src: 0, rx_ns: 0, state: LinkState::Up, detail: String::new() });
        for (h, p) in play(&mut Decoder::new(Instant::now(), false), lines) {
            let raw = [&h.to_bytes()[..], &p].concat();
            s.apply(&Record::Frame { src: 0, rx_ns: 5_000_000_000, raw, note: None });
        }
        s
    }
    const HELLO: &str = r#"{"hello":{"name":"Rig","clock_hz":1000000,"t":1000,"writable":true,"streams":[
        {"kind":"analog","name":"SPEED","unit":"rpm","min":0,"max":6000},
        {"kind":"logic","name":"bus","lines":["SCL","SDA"]},
        {"kind":"uart","name":"log","baud":9600}]}}"#;
    fn hello() -> String {
        HELLO.replace('\n', " ") + "\n"
    }

    #[test]
    fn a_text_source_fills_a_session() {
        let s = session(
            &(hello()
                + r#"{"stream":"SPEED","t":1000,"value":1500}
{"stream":"SPEED","t":101000,"value":3000}
{"stream":"SPEED","t":201000,"value":3000.5}
{"stream":"SPEED","t":300000,"values":[10,20,30,40],"period":0.001}
{"stream":"bus","edges":[[1000,3],[1010,1],[1025,3]]}
{"stream":"log","t":5000,"text":"boot ok\n"}
"#),
        );
        let src = &s.sources[0];
        assert_eq!((src.name.as_str(), src.streams.len(), src.note.as_str(), src.lost_frames), ("Rig", 3, "", 0));
        let base = 5_000_000_000 - 1_000_000; // t = 1000 us is when the hello arrived
        let at = |us: i64| base + us * 1000;
        let StreamData::Adc(a) = &src.streams[0].data else { panic!() };
        assert_eq!(a.symbol, "rpm");
        for (us, v) in [(1_500, 1500.0), (100_900, 1500.0), (101_100, 3000.0), (301_500, 20.0)] {
            assert!(a.value_at(at(us)).is_some_and(|x| (x - v).abs() < 0.1), "{us}: {:?}", a.value_at(at(us)));
        }
        assert_eq!(a.value_at(at(250_000)), None, "the last reading before a block ended with it");
        let StreamData::Gpio(g) = &src.streams[1].data else { panic!() };
        assert_eq!(g.transitions(1, 0..i64::MAX).map(|(t, l)| ((t - base) / 1000, l)).collect::<Vec<_>>(), [(1010, false), (1025, true)]);
        let StreamData::Uart(u) = &src.streams[2].data else { panic!() };
        assert_eq!((u.lines[0].text.as_str(), u.lines[0].t0), ("boot ok", at(5_000)));
    }

    #[test]
    fn mistakes_are_explained_once_and_do_not_stop_the_stream() {
        let mut d = Decoder::new(Instant::now(), false);
        let bad = [
            ("{\"stream\":\"SPEED\",\"t\":1,\"value\":1}", "before a hello"),
            (&hello(), ""),
            ("Traceback, or a stray print", "not JSON"),
            ("{\"stream\":\"SPEED\",\"t\":2000,\"valeu\":1}", "unknown field `valeu`"),
            ("{\"stream\":\"TORQUE\",\"t\":2000,\"value\":1}", "TORQUE is not in the hello"),
            ("{\"stream\":\"SPEED\",\"value\":1}", "t is missing"),
            ("{\"stream\":\"SPEED\",\"t\":2000,\"values\":[1]}", "period"),
            ("{\"stream\":\"SPEED\",\"t\":2000,\"value\":9000}", "0 to 6000 rpm"),
            ("{\"stream\":\"bus\",\"t\":2000,\"state\":4}", "beyond its 2 lines"),
            ("{\"stream\":\"bus\",\"edges\":[[2005,1],[2001,2]]}", "not in order"),
            ("{\"stream\":\"log\",\"t\":2000,\"hex\":\"0g\"}", "not hexadecimal"),
        ];
        for (line, want) in bad {
            for repeat in [false, true] {
                let got = play(&mut d, &format!("{}\n", line.trim()));
                let log = got.iter().find(|f| f.0.frame_type() == Some(FrameType::Log)).map(|f| String::from_utf8_lossy(&f.1[1..]));
                if want.is_empty() || repeat {
                    assert!(log.is_none(), "{line}: {log:?}");
                } else {
                    assert!(log.as_ref().is_some_and(|l| l.contains(want)), "{line}: {log:?}");
                }
            }
        }
        let wide = r#"{"hello":{"name":"x","streams":[{"kind":"analog","name":"P","unit":"Pa","min":0,"max":1e9}]}}"#;
        assert!(String::from_utf8_lossy(&play(&mut d, &format!("{wide}\n"))[0].1).contains("kPa"));
    }

    #[test]
    fn clocks_wrap_and_devices_restart() {
        let mut d = Decoder::new(Instant::now(), false);
        let line = |t: u64| format!("{{\"stream\":\"bus\",\"t\":{t},\"state\":1}}\n");
        let mut at = |s: String| play(&mut d, &s).iter().map(|f| (f.0.frame_type().unwrap(), f.0.ticks)).collect::<Vec<_>>();
        use FrameType::{Edges, Hello};
        assert_eq!(at(hello()), [(Hello, 1000)]);
        assert_eq!(at(hello()), [], "a repeated hello is not a restart");
        assert_eq!(at(line(0xFFFF_FFF0)), [(Edges, 0xFFFF_FFF0)]);
        assert_eq!(at(line(16)), [(Edges, 0x1_0000_0010)], "micros() wrapped");
        assert_eq!(at(line(0xFFFF_FFF8)), [(Edges, 0xFFFF_FFF8)], "a straggler from before the wrap");
        assert_eq!(at(line(90_000_000)), [(Edges, 0x1_0000_0000 + 90_000_000)]);
        assert_eq!(at(line(89_999_000)), [(Edges, 0x1_0000_0000 + 89_999_000)], "streams may be slightly out of step");
        assert_eq!(at(line(500)), [(Hello, 500), (Edges, 500)], "the board was reset");
    }

    #[test]
    fn commands_reach_only_sources_that_take_them() {
        let frame = |ty, ch, body: &[u8]| {
            let mut wire = [0; MAX_WIRE];
            let n = encode_frame(FrameHeaderV1::new(ty, ch, 0, 0, 0), &[body], &mut wire).unwrap();
            wire[..n].to_vec()
        };
        let mut d = Decoder::new(Instant::now(), false);
        let send = |d: &mut Decoder, f: Vec<u8>| String::from_utf8(d.commands(&f)).unwrap();
        assert_eq!(send(&mut d, frame(FrameType::HelloReq, 0, &[])), "{\"do\":\"hello\"}\n");
        assert_eq!(send(&mut d, frame(FrameType::UartWrite, 2, b"help\r")), "", "nobody there yet");
        play(&mut d, &hello());
        assert_eq!(send(&mut d, frame(FrameType::UartWrite, 2, b"help\r")), "{\"do\":\"write\",\"stream\":\"log\",\"text\":\"help\\r\"}\n");
        assert_eq!(send(&mut d, frame(FrameType::UartWrite, 2, &[0xFF, 0])), "{\"do\":\"write\",\"hex\":\"ff00\",\"stream\":\"log\"}\n");
        assert_eq!(send(&mut d, frame(FrameType::SyncReq, 0, &[0; 8])), "");
    }

    #[test]
    fn a_line_cut_by_connecting_late_is_no_mistake() {
        let mut d = Decoder::new(Instant::now(), true);
        assert!(play(&mut d, "\"t\":12,\"value\":3}\n").is_empty());
        assert_eq!(play(&mut d, "oops\n").len(), 1);
    }

    #[test]
    fn can_messages() {
        let hello =
            r#"{"hello":{"name":"Adapter","clock_hz":1000000,"t":0,"streams":[{"kind":"can","name":"bus","data_bitrate":2000000}]}}"#;
        let lines = [
            hello,
            r#"{"stream":"bus","t":100,"id":291,"hex":"DE AD 01"}"#,
            r#"{"stream":"bus","t":400,"id":291,"extended":true,"remote":4}"#,
            r#"{"stream":"bus","t":900,"id":419360512,"brs":true,"hex":"000102030405060708090A0B"}"#,
            r#"{"stream":"bus","t":1500,"error":"ack"}"#,
            r#"{"stream":"bus","t":1600,"id":1,"hex":"000102030405060708"}"#,
            r#"{"stream":"bus","t":1700,"text":"no"}"#,
        ];
        let s = session(&(lines.join("\n") + "\n"));
        let StreamData::Can(c) = &s.sources[0].streams[0].data else { panic!() };
        let got: Vec<_> = (0..c.messages.len()).map(|i| (c.messages[i].kind(), c.describe(i))).collect();
        let want = [
            ("Data", "123  [3]  DE AD 01"),
            ("Remote", "00000123  [4]  requested"),
            ("FD fast", "18FEEF00  [12]  00 01 02 03 04 05 06 07 08 09 0A 0B"),
            ("Error", "No acknowledge: nobody else received it"),
        ];
        assert_eq!(got, want.map(|(a, b)| (a, b.to_owned())));
        assert!(s.sources[0].note.contains("takes id and hex"), "{}", s.sources[0].note);
    }
}
