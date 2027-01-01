//! CAN messages: what a probe reports about a bus it listens to.

use crate::{
    frame::MAX_PAYLOAD,
    payload::{Reader, Writer, can_flags},
};

/// One message, or with `can_flags::ERROR` one error the controller saw, its
/// `can_error` code in `id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanMessage<'a> {
    pub id: u32,
    pub flags: u8,
    /// Bytes announced. A remote request announces bytes and carries none.
    pub len: u8,
    pub data: &'a [u8],
}

/// Lengths CAN FD can express beyond 8 bytes.
const FD_LENGTHS: [u8; 7] = [12, 16, 20, 24, 32, 48, 64];

/// Bytes meant by a DLC, as controllers report it.
pub const fn can_length(dlc: u8, fd: bool) -> u8 {
    match dlc {
        0..=8 => dlc,
        9..=15 if fd => FD_LENGTHS[dlc as usize - 9],
        _ => 8,
    }
}
fn dlc(len: u8) -> u32 {
    if len <= 8 { len as u32 } else { 9 + FD_LENGTHS.iter().take(6).filter(|l| len > **l).count() as u32 }
}

/// Counts bits as they go on the wire, with the stuff bits CAN adds after five equal ones.
struct Wire {
    bits: u32,
    run: u32,
    last: bool,
    crc: u16,
}
impl Wire {
    fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            let b = v >> i & 1 == 1;
            let feed = b != (self.crc & 0x4000 != 0);
            self.crc = (self.crc << 1 & 0x7FFF) ^ if feed { 0x4599 } else { 0 };
            self.raw(b);
        }
    }
    fn raw(&mut self, b: bool) {
        self.run = if b == self.last && self.bits > 0 { self.run + 1 } else { 1 };
        (self.last, self.bits) = (b, self.bits + 1);
        if self.run == 5 {
            (self.run, self.last, self.bits) = (1, !b, self.bits + 1);
        }
    }
}

impl CanMessage<'_> {
    pub fn is(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// Length on the wire as `(bits at the nominal rate, bits at the data rate)`,
    /// from the start of frame to the end of EOF.
    pub fn wire_bits(&self) -> (u32, u32) {
        if self.is(can_flags::ERROR) {
            return (14, 0); // error flag and delimiter
        }
        let (ext, fd, rtr) = (self.is(can_flags::EXTENDED), self.is(can_flags::FD), self.is(can_flags::REMOTE));
        let mut w = Wire { bits: 0, run: 0, last: true, crc: 0 };
        w.put(0, 1);
        if ext {
            w.put(self.id >> 18 & 0x7FF, 11);
            w.put(0b11, 2);
            w.put(self.id & 0x3_FFFF, 18);
            w.put((rtr && !fd) as u32, 1);
        } else {
            w.put(self.id & 0x7FF, 11);
            w.put((rtr && !fd) as u32, 1);
            w.put(0, 1);
        }
        let head = if fd {
            w.put(0b10, 2);
            w.put(self.is(can_flags::RATE_SWITCH) as u32, 1);
            let n = w.bits;
            w.put(self.is(can_flags::PASSIVE) as u32, 1);
            n
        } else {
            w.put(0, if ext { 2 } else { 1 });
            0
        };
        w.put(dlc(self.len), 4);
        self.data.iter().for_each(|b| w.put(*b as u32, 8));
        // CRC delimiter, ACK, ACK delimiter and seven bits of EOF.
        const TAIL: u32 = 10;
        if !fd {
            let crc = w.crc;
            (0..15).rev().for_each(|i| w.raw(crc >> i & 1 == 1));
            return (w.bits + TAIL, 0);
        }
        // Stuff count and CRC, with a stuff bit before every four.
        let fast = w.bits - head + if self.len > 16 { 25 + 7 } else { 21 + 6 };
        if self.is(can_flags::RATE_SWITCH) { (head + TAIL, fast) } else { (head + TAIL + fast, 0) }
    }
}

/// Messages in order of time. The first delta counts from the header's `ticks`.
#[derive(Clone, Copy, Debug)]
pub struct CanMessages<'a>(pub(crate) Reader<'a>);
impl<'a> CanMessages<'a> {
    /// Yields `(ticks since header, message)`. Stops at the first one that does not parse.
    pub fn iter(&self) -> impl Iterator<Item = (u64, CanMessage<'a>)> + use<'a> {
        let (mut r, mut t) = (self.0, 0u64);
        core::iter::from_fn(move || {
            t += r.varint()? as u64;
            let (flags, len, id) = (r.u8()?, r.u8().filter(|l| *l <= 64)?, r.u32()?);
            let empty = flags & (can_flags::REMOTE | can_flags::ERROR) != 0;
            let data = r.take(if empty { 0 } else { len as usize })?;
            Some((t, CanMessage { id, flags, len, data }))
        })
    }
}

/// Incrementally packs messages. `push` refuses one that does not fit.
pub struct CanWriter {
    buf: [u8; MAX_PAYLOAD],
    len: usize,
    count: u16,
    start: u64,
    last: u64,
}
impl Default for CanWriter {
    fn default() -> Self {
        Self::new()
    }
}
impl CanWriter {
    pub const fn new() -> Self {
        Self { buf: [0; MAX_PAYLOAD], len: 0, count: 0, start: 0, last: 0 }
    }
    pub fn clear(&mut self) {
        (self.len, self.count) = (0, 0);
    }
    /// Times that step back are moved up to the previous message.
    pub fn push(&mut self, ticks: u64, m: &CanMessage<'_>) -> bool {
        if self.count == 0 {
            (self.start, self.last) = (ticks, ticks);
        }
        let Ok(dt) = u32::try_from(ticks.saturating_sub(self.last)) else { return false };
        let mut w = Writer::new(&mut self.buf[self.len..]);
        w.varint(dt);
        w.bytes(&[m.flags, m.len]);
        w.bytes(&m.id.to_le_bytes());
        w.bytes(m.data);
        let Some(n) = w.finish() else { return false };
        self.len += n;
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
    pub fn payload(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths() {
        assert_eq!([0, 8, 9, 12, 15].map(|d| can_length(d, true)), [0, 8, 12, 24, 64]);
        assert_eq!([8, 9, 15].map(|d| can_length(d, false)), [8; 3]);
        assert!((0..16).all(|d| dlc(can_length(d, true)) == d as u32));
    }

    #[test]
    fn wire_length() {
        let bits = |id, flags, data: &[u8]| CanMessage { id, flags, len: data.len() as u8, data }.wire_bits();
        // 44 + 8n bits without stuffing, EOF included; 64 + 8n with a long id.
        assert_eq!(bits(0x555, 0, &[0x55; 8]).1, 0);
        assert!((108..=112).contains(&bits(0x555, 0, &[0x55; 8]).0));
        assert!((128..=134).contains(&bits(0x1555_5555, can_flags::EXTENDED, &[0x55; 8]).0));
        // Counted by hand: 98 bits, 16 stuffed, 10 to end the frame.
        assert_eq!(bits(0, 0, &[0; 8]).0, 124);
        let fd = can_flags::FD | can_flags::RATE_SWITCH;
        let (slow, fast) = bits(0x123, fd, &[0xA5; 64]);
        assert!((27..=30).contains(&slow) && (549..=552).contains(&fast), "{slow} {fast}");
        let (all, none) = bits(0x123, can_flags::FD, &[0xA5; 64]);
        assert_eq!((all, none), (slow + fast, 0));
    }
}
