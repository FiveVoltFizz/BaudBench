use crate::{cobs, crc};

/// High nibble 0xC marks a BaudBench frame, low nibble is the header version.
pub const MAGIC_V1: u8 = 0xC1;
pub const HEADER_LEN: usize = 16;
pub const MAX_PAYLOAD: usize = 1024;
const MAX_RAW: usize = HEADER_LEN + MAX_PAYLOAD + 2;
/// Largest encoded frame, delimiter included.
pub const MAX_WIRE: usize = MAX_RAW + MAX_RAW / 254 + 2;

macro_rules! frame_types {
    ($($(#[$doc:meta])* $name:ident = $val:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum FrameType { $($(#[$doc])* $name = $val),* }
        impl FrameType {
            pub const ALL: &'static [(FrameType, &'static str)] = &[$((FrameType::$name, stringify!($name))),*];
            pub fn from_u8(v: u8) -> Option<Self> {
                match v { $($val => Some(Self::$name),)* _ => None }
            }
            pub fn name(self) -> &'static str {
                match self { $(Self::$name => stringify!($name)),* }
            }
        }
    };
}

frame_types! {
    /// Device manifest. Sent on connect, on request, and every 2 s.
    Hello = 0x01,
    /// Clock exchange reply or unsolicited heartbeat.
    Sync = 0x02,
    /// Data was lost here. A probe never drops silently.
    Gap = 0x03,
    /// Bytes captured on one UART RX pin.
    Uart = 0x10,
    /// State changes on one GPIO port.
    Edges = 0x11,
    /// Uniformly sampled block from one analog channel.
    Adc = 0x12,
    /// Diagnostic text from the probe itself.
    Log = 0x13,
    /// Whether the probe is on the network, and where.
    NetStatus = 0x14,
    /// Messages seen on one CAN bus.
    Can = 0x15,
    /// Host to device: send HELLO now.
    HelloReq = 0x20,
    /// Host to device: clock exchange request.
    SyncReq = 0x21,
    /// Host to device: start (1) or stop (0) capture.
    Capture = 0x22,
    /// Host to device: change the baud rate of a UART, or the nominal bit rate of a CAN bus.
    UartConfig = 0x23,
    /// Host to device: transmit bytes. Only honoured when HELLO advertises CAN_TX.
    UartWrite = 0x24,
    /// Host to device: join this network and remember it. Refused unless it comes over a cable.
    NetConfig = 0x25,
}

/// The fixed little-endian header, exactly 16 bytes on the wire.
///
/// | offset | field   | type |
/// |-------:|---------|------|
/// | 0      | magic   | u8   |
/// | 1      | type    | u8   |
/// | 2      | channel | u8   |
/// | 3      | flags   | u8   |
/// | 4      | seq     | u16  |
/// | 6      | len     | u16  |
/// | 8      | ticks   | u64  |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeaderV1 {
    /// Raw type byte: unknown types are carried, not rejected.
    pub ty: u8,
    pub channel: u8,
    pub flags: u8,
    pub seq: u16,
    pub len: u16,
    /// Device ticks. The rate is `tick_hz` in HELLO; the counter never wraps in practice.
    pub ticks: u64,
}

impl FrameHeaderV1 {
    pub fn new(ty: FrameType, channel: u8, flags: u8, seq: u16, ticks: u64) -> Self {
        Self { ty: ty as u8, channel, flags, seq, len: 0, ticks }
    }

    pub fn frame_type(&self) -> Option<FrameType> {
        FrameType::from_u8(self.ty)
    }

    pub fn to_bytes(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0] = MAGIC_V1;
        b[1] = self.ty;
        b[2] = self.channel;
        b[3] = self.flags;
        b[4..6].copy_from_slice(&self.seq.to_le_bytes());
        b[6..8].copy_from_slice(&self.len.to_le_bytes());
        b[8..16].copy_from_slice(&self.ticks.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self, DecodeError> {
        if b.len() < HEADER_LEN {
            return Err(DecodeError::Truncated);
        }
        if b[0] != MAGIC_V1 {
            return Err(DecodeError::BadMagic(b[0]));
        }
        Ok(Self {
            ty: b[1],
            channel: b[2],
            flags: b[3],
            seq: u16::from_le_bytes([b[4], b[5]]),
            len: u16::from_le_bytes([b[6], b[7]]),
            ticks: u64::from_le_bytes(b[8..16].try_into().unwrap()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub header: FrameHeaderV1,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    PayloadTooLong,
    BufferTooSmall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Cobs,
    Truncated,
    BadCrc {
        expected: u16,
        got: u16,
    },
    BadMagic(u8),
    LengthMismatch,
    /// More than `MAX_WIRE` bytes without a delimiter.
    Oversize,
}

/// Encode one frame, delimiter included. `header.len` is filled in from `parts`.
pub fn encode_frame(mut header: FrameHeaderV1, parts: &[&[u8]], out: &mut [u8]) -> Result<usize, EncodeError> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    if len > MAX_PAYLOAD {
        return Err(EncodeError::PayloadTooLong);
    }
    header.len = len as u16;
    let head = header.to_bytes();
    let mut sum = crc::update(0xFFFF, &head);
    let mut enc = cobs::Encoder::new(out);
    enc.push(&head);
    for p in parts {
        sum = crc::update(sum, p);
        enc.push(p);
    }
    enc.push(&sum.to_le_bytes());
    enc.finish().ok_or(EncodeError::BufferTooSmall)
}

/// Incremental frame decoder. Survives garbage, boot ROM chatter and mid-frame joins.
pub struct Deframer {
    buf: [u8; MAX_WIRE],
    len: usize,
    skipping: bool,
}

impl Default for Deframer {
    fn default() -> Self {
        Self::new()
    }
}

impl Deframer {
    pub const fn new() -> Self {
        Self { buf: [0; MAX_WIRE], len: 0, skipping: false }
    }

    pub fn reset(&mut self) {
        self.len = 0;
        self.skipping = false;
    }

    /// Consume bytes and call `f` once per delimited frame, good or bad.
    pub fn feed(&mut self, bytes: &[u8], mut f: impl FnMut(Result<Frame<'_>, DecodeError>)) {
        for &b in bytes {
            if b != 0 {
                if self.len < self.buf.len() {
                    self.buf[self.len] = b;
                    self.len += 1;
                } else {
                    self.skipping = true;
                }
                continue;
            }
            let (n, skipping) = (self.len, self.skipping);
            self.reset();
            if skipping {
                f(Err(DecodeError::Oversize));
            } else if n > 0 {
                f(Self::parse(&mut self.buf[..n]));
            }
        }
    }

    fn parse(buf: &mut [u8]) -> Result<Frame<'_>, DecodeError> {
        let n = cobs::decode_in_place(buf).ok_or(DecodeError::Cobs)?;
        if n < HEADER_LEN + 2 {
            return Err(DecodeError::Truncated);
        }
        let (body, tail) = buf[..n].split_at(n - 2);
        let (expected, got) = (u16::from_le_bytes([tail[0], tail[1]]), crc::crc16(body));
        if expected != got {
            return Err(DecodeError::BadCrc { expected, got });
        }
        let header = FrameHeaderV1::from_bytes(body)?;
        let payload = &body[HEADER_LEN..];
        if header.len as usize != payload.len() {
            return Err(DecodeError::LengthMismatch);
        }
        Ok(Frame { header, payload })
    }
}
