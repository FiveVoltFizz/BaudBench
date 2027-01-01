//! Typed payloads. All integers are little endian. Decoders borrow from the
//! frame and never panic on hostile input: a short read yields `None`.

use crate::{
    can::CanMessages,
    frame::{Frame, FrameType, MAX_PAYLOAD},
};

/// `FrameHeaderV1::flags` for `Uart` frames.
pub mod uart_flags {
    pub const FRAMING: u8 = 1;
    pub const PARITY: u8 = 2;
    pub const OVERRUN: u8 = 4;
    pub const BREAK: u8 = 8;
    /// Bytes the probe transmitted, as opposed to captured.
    pub const TX: u8 = 16;
}
/// `FrameHeaderV1::flags` for `Sync` frames.
pub mod sync_flags {
    /// `host_token` echoes a request. Without it the frame is only a heartbeat.
    pub const REPLY: u8 = 1;
}
/// Device flags inside HELLO.
pub mod device_flags {
    /// Ticks are already host session nanoseconds; no clock estimation needed.
    pub const HOST_CLOCK: u8 = 1;
    /// The probe can drive a UART TX pin. Off in stock builds.
    pub const CAN_TX: u8 = 2;
    /// The probe can join a network, and takes `NetConfig` on this link.
    pub const CAN_NET: u8 = 4;
}
/// `NetStatus::state`.
pub mod net_state {
    /// No network has been set up.
    pub const OFF: u8 = 0;
    pub const JOINING: u8 = 1;
    pub const ONLINE: u8 = 2;
    /// The last attempt failed. The probe keeps trying.
    pub const FAILED: u8 = 3;
}
/// `CanMessage::flags`.
pub mod can_flags {
    /// 29-bit identifier.
    pub const EXTENDED: u8 = 1;
    /// A request for data: it announces a length and carries nothing.
    pub const REMOTE: u8 = 2;
    /// CAN FD format.
    pub const FD: u8 = 4;
    /// The data went at the second, faster rate.
    pub const RATE_SWITCH: u8 = 8;
    /// Its sender is error passive.
    pub const PASSIVE: u8 = 16;
    /// Not a message but an error on the bus. `id` is a `can_error`.
    pub const ERROR: u8 = 32;
}
/// What went wrong on a CAN bus, numbered like the error codes of Bosch controllers.
pub mod can_error {
    pub const STUFF: u8 = 1;
    pub const FORM: u8 = 2;
    pub const ACK: u8 = 3;
    pub const RECESSIVE: u8 = 4;
    pub const DOMINANT: u8 = 5;
    pub const CRC: u8 = 6;
    /// The controller cannot say.
    pub const OTHER: u8 = 7;
}
/// `Gap::reason`.
pub mod gap_reason {
    /// Capture ring overflowed because the link could not keep up.
    pub const RING_OVERFLOW: u8 = 1;
    /// Hardware FIFO or DMA overran.
    pub const HW_OVERRUN: u8 = 2;
    /// Synthesised by the host when `seq` jumps: frames were lost in transit.
    pub const LINK_LOSS: u8 = 3;
    pub const CAPTURE_STOPPED: u8 = 4;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum StreamKind {
    Uart = 1,
    Gpio = 2,
    Adc = 3,
    Can = 4,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Unit {
    Volt = 0,
    Ampere = 1,
    Celsius = 2,
    Other = 255,
}
impl Unit {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Volt,
            1 => Self::Ampere,
            2 => Self::Celsius,
            _ => Self::Other,
        }
    }
    pub fn symbol(self) -> &'static str {
        ["V", "A", "°C", ""][if self == Self::Other { 3 } else { self as usize }]
    }
}

/// Bounds-checked little-endian cursor.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    pub fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.arr().map(u16::from_le_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.arr().map(u32::from_le_bytes)
    }
    pub fn i32(&mut self) -> Option<i32> {
        self.arr().map(i32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.arr().map(u64::from_le_bytes)
    }
    /// u8 length then UTF-8. Invalid UTF-8 reads as "?".
    pub fn str8(&mut self) -> Option<&'a str> {
        let n = self.u8()? as usize;
        Some(core::str::from_utf8(self.take(n)?).unwrap_or("?"))
    }
    /// Unsigned LEB128, at most 5 bytes.
    pub fn varint(&mut self) -> Option<u32> {
        let mut v = 0u64;
        for i in 0..5 {
            let b = self.u8()?;
            v |= ((b & 0x7F) as u64) << (7 * i);
            if b & 0x80 == 0 {
                return u32::try_from(v).ok();
            }
        }
        None
    }
}

/// Little-endian writer over a fixed buffer. Overflow is sticky, not a panic.
pub struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
    ok: bool,
}
impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0, ok: true }
    }
    pub fn bytes(&mut self, b: &[u8]) {
        match self.buf.get_mut(self.len..self.len + b.len()) {
            Some(d) if self.ok => {
                d.copy_from_slice(b);
                self.len += b.len();
            }
            _ => self.ok = false,
        }
    }
    pub fn u8(&mut self, v: u8) {
        self.bytes(&[v])
    }
    pub fn str8(&mut self, s: &str) {
        let mut n = s.len().min(255);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.u8(n as u8);
        self.bytes(&s.as_bytes()[..n]);
    }
    pub fn varint(&mut self, mut v: u32) {
        while v >= 0x80 {
            self.u8(v as u8 | 0x80);
            v >>= 7;
        }
        self.u8(v as u8);
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn finish(self) -> Option<usize> {
        self.ok.then_some(self.len)
    }
}

// ---- HELLO ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo<'a> {
    pub flags: u8,
    pub tick_hz: u32,
    /// Changes on every device boot, so the host can tell a reset from a reconnect.
    pub boot_id: u32,
    pub uid: [u8; 8],
    pub name: &'a str,
    pub firmware: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamDesc<'a> {
    Uart {
        baud: u32,
    },
    /// `lines` is a run of `str8` names, LSB first.
    Gpio {
        width: u8,
        lines: &'a [u8],
    },
    /// `volts = raw * scale_nano / 1e9 + offset_micro / 1e6` (for any unit).
    Adc {
        unit: Unit,
        bits: u8,
        scale_nano: i32,
        offset_micro: i32,
        /// What to print after a value, for example `rpm`.
        symbol: &'a str,
    },
    /// `data_bitrate` is 0 on a bus without rate switching.
    Can {
        bitrate: u32,
        data_bitrate: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamInfo<'a> {
    pub id: u8,
    pub name: &'a str,
    pub desc: StreamDesc<'a>,
}

/// Builds a HELLO payload: device block, then one length-prefixed record per stream.
pub struct ManifestWriter<'a> {
    w: Writer<'a>,
}
impl<'a> ManifestWriter<'a> {
    pub fn new(buf: &'a mut [u8], d: &DeviceInfo) -> Self {
        let mut w = Writer::new(buf);
        w.bytes(&[0, d.flags, 0, 0]); // minor version, flags, stream count, reserved
        w.bytes(&d.tick_hz.to_le_bytes());
        w.bytes(&d.boot_id.to_le_bytes());
        w.bytes(&d.uid);
        w.str8(d.name);
        w.str8(d.firmware);
        Self { w }
    }
    fn record(&mut self, id: u8, kind: StreamKind, name: &str, f: impl FnOnce(&mut Writer<'a>)) {
        let at = self.w.len;
        self.w.bytes(&[0, 0, id, kind as u8]);
        self.w.str8(name);
        f(&mut self.w);
        if self.w.ok {
            let n = (self.w.len - at - 2) as u16;
            self.w.buf[at..at + 2].copy_from_slice(&n.to_le_bytes());
            self.w.buf[2] += 1;
        }
    }
    pub fn uart(&mut self, id: u8, name: &str, baud: u32) {
        self.record(id, StreamKind::Uart, name, |w| w.bytes(&baud.to_le_bytes()));
    }
    pub fn gpio(&mut self, id: u8, name: &str, lines: &[&str]) {
        self.record(id, StreamKind::Gpio, name, |w| {
            w.u8(lines.len() as u8);
            lines.iter().for_each(|l| w.str8(l));
        });
    }
    pub fn adc(&mut self, id: u8, name: &str, unit: Unit, bits: u8, scale_nano: i32, offset_micro: i32) {
        self.record(id, StreamKind::Adc, name, |w| {
            w.bytes(&[unit as u8, bits]);
            w.bytes(&scale_nano.to_le_bytes());
            w.bytes(&offset_micro.to_le_bytes());
        });
    }
    /// A quantity `Unit` does not name, such as `rpm` or `hPa`.
    pub fn adc_in(&mut self, id: u8, name: &str, symbol: &str, bits: u8, scale_nano: i32, offset_micro: i32) {
        self.record(id, StreamKind::Adc, name, |w| {
            w.bytes(&[Unit::Other as u8, bits]);
            w.bytes(&scale_nano.to_le_bytes());
            w.bytes(&offset_micro.to_le_bytes());
            w.str8(symbol);
        });
    }
    pub fn can(&mut self, id: u8, name: &str, bitrate: u32, data_bitrate: u32) {
        self.record(id, StreamKind::Can, name, |w| {
            w.bytes(&bitrate.to_le_bytes());
            w.bytes(&data_bitrate.to_le_bytes());
        });
    }
    pub fn finish(self) -> Option<usize> {
        self.w.finish()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Hello<'a> {
    pub device: DeviceInfo<'a>,
    pub stream_count: u8,
    records: Reader<'a>,
}
impl<'a> Hello<'a> {
    pub fn parse(p: &'a [u8]) -> Option<Self> {
        let mut r = Reader(p);
        let _minor = r.u8()?;
        let flags = r.u8()?;
        let stream_count = r.u8()?;
        r.u8()?;
        let device = DeviceInfo {
            flags,
            tick_hz: r.u32().filter(|&h| h > 0)?,
            boot_id: r.u32()?,
            uid: r.arr()?,
            name: r.str8()?,
            firmware: r.str8()?,
        };
        Some(Self { device, stream_count, records: r })
    }
    /// Streams of a kind this build does not know are skipped, so newer probes still work.
    pub fn streams(&self) -> impl Iterator<Item = StreamInfo<'a>> + use<'a> {
        let mut r = self.records;
        core::iter::from_fn(move || {
            loop {
                let n = r.u16()? as usize;
                let mut rec = Reader(r.take(n)?);
                if let Some(s) = Self::stream(&mut rec) {
                    return Some(s);
                }
            }
        })
    }
    fn stream(r: &mut Reader<'a>) -> Option<StreamInfo<'a>> {
        let id = r.u8()?;
        let kind = r.u8()?;
        let name = r.str8()?;
        let desc = match kind {
            1 => StreamDesc::Uart { baud: r.u32()? },
            2 => StreamDesc::Gpio { width: r.u8().filter(|w| (1..=32).contains(w))?, lines: r.0 },
            3 => {
                let unit = Unit::from_u8(r.u8()?);
                let (bits, scale_nano, offset_micro) = (r.u8()?, r.i32()?, r.i32()?);
                let symbol = r.str8().filter(|s| !s.is_empty()).unwrap_or(unit.symbol());
                StreamDesc::Adc { unit, bits, scale_nano, offset_micro, symbol }
            }
            4 => StreamDesc::Can { bitrate: r.u32()?, data_bitrate: r.u32()? },
            _ => return None,
        };
        Some(StreamInfo { id, name, desc })
    }
}

// ---- Data payloads -------------------------------------------------------

/// Clock exchange. Header `ticks` is the device transmit time (t3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sync {
    /// Opaque host value, echoed. The host puts its transmit time (t1) here.
    pub host_token: u64,
    /// Device receive time (t2).
    pub rx_ticks: u64,
}
impl Sync {
    pub fn to_bytes(self) -> [u8; 16] {
        let mut b = [0; 16];
        b[..8].copy_from_slice(&self.host_token.to_le_bytes());
        b[8..].copy_from_slice(&self.rx_ticks.to_le_bytes());
        b
    }
}

/// Lost data on `header.channel`, from `start_ticks` to `header.ticks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub reason: u8,
    /// Bytes, edges, samples or messages lost. 0 when unknown.
    pub lost: u32,
    pub start_ticks: u64,
}
impl Gap {
    pub fn to_bytes(self) -> [u8; 16] {
        let mut b = [0; 16];
        b[0] = self.reason;
        b[4..8].copy_from_slice(&self.lost.to_le_bytes());
        b[8..].copy_from_slice(&self.start_ticks.to_le_bytes());
        b
    }
}

/// `span_ticks` runs from the start of the first byte (header `ticks`) to the end of the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UartData<'a> {
    pub span_ticks: u32,
    pub data: &'a [u8],
}

/// Header `ticks` is the reference time and `initial` the port state there.
/// Zero edges means "still in this state": it extends the known region.
#[derive(Clone, Copy, Debug)]
pub struct Edges<'a> {
    pub width_bytes: u8,
    pub count: u16,
    pub initial: u32,
    body: Reader<'a>,
}
impl<'a> Edges<'a> {
    /// Yields `(ticks since header, new state)`.
    pub fn iter(&self) -> impl Iterator<Item = (u64, u32)> + use<'a> {
        let (mut r, mut left, w) = (self.body, self.count, self.width_bytes as usize);
        let mut t = 0u64;
        core::iter::from_fn(move || {
            left = left.checked_sub(1)?;
            t += r.varint()? as u64;
            let s = r.take(w)?;
            let mut b = [0; 4];
            b[..w].copy_from_slice(s);
            Some((t, u32::from_le_bytes(b)))
        })
    }
}

/// Incrementally packs edges. `push` refuses an edge that does not fit.
pub struct EdgesWriter {
    buf: [u8; MAX_PAYLOAD],
    len: usize,
    count: u16,
    width: u8,
    start: u64,
    last: u64,
}
impl EdgesWriter {
    pub const fn new(width_bytes: u8) -> Self {
        Self { buf: [0; MAX_PAYLOAD], len: 0, count: 0, width: width_bytes, start: 0, last: 0 }
    }
    pub fn begin(&mut self, ticks: u64, initial: u32) {
        self.buf[0] = self.width;
        self.buf[1] = 0;
        self.buf[4..8].copy_from_slice(&initial.to_le_bytes());
        (self.len, self.count, self.start, self.last) = (8, 0, ticks, ticks);
    }
    pub fn push(&mut self, ticks: u64, state: u32) -> bool {
        let Ok(dt) = u32::try_from(ticks.saturating_sub(self.last)) else { return false };
        if self.len + 5 + self.width as usize > MAX_PAYLOAD {
            return false;
        }
        let mut w = Writer::new(&mut self.buf[self.len..]);
        w.varint(dt);
        w.bytes(&state.to_le_bytes()[..self.width as usize]);
        self.len += w.len();
        self.last = self.last.max(ticks);
        self.count += 1;
        true
    }
    pub fn count(&self) -> u16 {
        self.count
    }
    pub fn start_ticks(&self) -> u64 {
        self.start
    }
    pub fn last_ticks(&self) -> u64 {
        self.last
    }
    pub fn payload(&mut self) -> &[u8] {
        self.buf[2..4].copy_from_slice(&self.count.to_le_bytes());
        &self.buf[..self.len]
    }
}

/// Uniform samples. Sample `i` was taken at `header.ticks + i * period_q8 / 256`.
#[derive(Clone, Copy, Debug)]
pub struct Adc<'a> {
    pub period_q8: u32,
    raw: &'a [u8],
}
impl<'a> Adc<'a> {
    pub const HEAD: usize = 4;
    pub fn len(&self) -> usize {
        self.raw.len() / 2
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn samples(&self) -> impl Iterator<Item = u16> + use<'a> {
        self.raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]]))
    }
}

/// Where a probe can be reached. The network's name is left out on purpose:
/// recordings get shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetStatus {
    pub state: u8,
    pub port: u16,
    /// IPv4, in reading order.
    pub ip: [u8; 4],
}
impl NetStatus {
    pub fn to_bytes(self) -> [u8; 8] {
        let ([a, b, c, d], p) = (self.ip, self.port.to_le_bytes());
        [self.state, 0, p[0], p[1], a, b, c, d]
    }
}

/// A Wi-Fi network to join. An empty name forgets the stored one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NetConfig<'a> {
    pub ssid: &'a str,
    pub password: &'a str,
}
impl NetConfig<'_> {
    pub const MAX_LEN: usize = 2 + 32 + 63;

    pub fn check(&self) -> Result<(), &'static str> {
        match (self.ssid.len(), self.password.len()) {
            (33.., _) => Err("a network name has at most 32 bytes"),
            (0, 1..) => Err("the network name is empty"),
            (_, 0 | 8..=63) => Ok(()),
            _ => Err("a Wi-Fi password has 8 to 63 characters"),
        }
    }
    /// Payload bytes, or `None` if `check` would complain.
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        self.check().ok()?;
        let mut w = Writer::new(out);
        w.str8(self.ssid);
        w.str8(self.password);
        w.finish()
    }
    pub fn parse(b: &[u8]) -> Option<NetConfig<'_>> {
        let mut r = Reader(b);
        let c = NetConfig { ssid: r.str8()?, password: r.str8()? };
        c.check().ok().map(|()| c)
    }
}
/// Keeps the password out of logs and panics.
impl core::fmt::Debug for NetConfig<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NetConfig").field("ssid", &self.ssid).finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Payload<'a> {
    Hello(Hello<'a>),
    Sync(Sync),
    Gap(Gap),
    Uart(UartData<'a>),
    Edges(Edges<'a>),
    Adc(Adc<'a>),
    Can(CanMessages<'a>),
    Log { level: u8, text: &'a str },
    HelloReq,
    SyncReq { host_token: u64 },
    Capture { on: bool },
    UartConfig { baud: u32 },
    UartWrite(&'a [u8]),
    NetStatus(NetStatus),
    NetConfig(NetConfig<'a>),
}

impl<'a> Frame<'a> {
    /// `None` for unknown types and malformed payloads. Trailing bytes are ignored
    /// so that fields can be appended in minor revisions.
    pub fn decode(&self) -> Option<Payload<'a>> {
        let mut r = Reader(self.payload);
        Some(match self.header.frame_type()? {
            FrameType::Hello => Payload::Hello(Hello::parse(self.payload)?),
            FrameType::Sync => Payload::Sync(Sync { host_token: r.u64()?, rx_ticks: r.u64()? }),
            FrameType::Gap => {
                let reason = r.u8()?;
                r.take(3)?;
                Payload::Gap(Gap { reason, lost: r.u32()?, start_ticks: r.u64()? })
            }
            FrameType::Uart => Payload::Uart(UartData { span_ticks: r.u32()?, data: r.0 }),
            FrameType::Edges => {
                let width_bytes = r.u8().filter(|w| (1..=4).contains(w))?;
                r.u8()?;
                Payload::Edges(Edges { width_bytes, count: r.u16()?, initial: r.u32()?, body: r })
            }
            FrameType::Adc => Payload::Adc(Adc { period_q8: r.u32().filter(|&p| p > 0)?, raw: r.0 }),
            FrameType::Can => Payload::Can(CanMessages(r)),
            FrameType::Log => {
                let level = r.u8()?;
                Payload::Log { level, text: core::str::from_utf8(r.0).unwrap_or("?") }
            }
            FrameType::HelloReq => Payload::HelloReq,
            FrameType::SyncReq => Payload::SyncReq { host_token: r.u64()? },
            FrameType::Capture => Payload::Capture { on: r.u8()? != 0 },
            FrameType::UartConfig => Payload::UartConfig { baud: r.u32().filter(|&b| b > 0)? },
            FrameType::UartWrite => Payload::UartWrite(r.0),
            FrameType::NetStatus => {
                let state = r.u8()?;
                r.u8()?;
                Payload::NetStatus(NetStatus { state, port: r.u16()?, ip: r.arr()? })
            }
            FrameType::NetConfig => Payload::NetConfig(NetConfig::parse(self.payload)?),
        })
    }
}
