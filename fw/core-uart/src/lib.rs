//! UART capture. The interrupt or DMA handler pushes timestamped chunks into a
//! lock-free ring; [`UartCore`] merges them into frames in thread context.
#![cfg_attr(not(test), no_std)]

use bbench_core_proto::{CaptureCore, FrameSink, Full, HostCommand, LossTracker, protocol::*};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use heapless::spsc::{Consumer, Producer, Queue};

/// Two RP2040-sized hardware FIFOs.
pub const CHUNK: usize = 32;
const MERGE: usize = 256;

#[derive(Clone, Copy)]
pub struct Chunk {
    /// Start bit of the first byte.
    pub start: u64,
    /// Stop bit of the last byte.
    pub end: u64,
    pub flags: u8,
    /// Bytes lost up to this chunk, since boot.
    pub lost_before: u32,
    pub len: u8,
    pub data: [u8; CHUNK],
}

/// Statically allocated ring of `N` chunks (`N - 1` usable).
pub struct UartRing<const N: usize> {
    q: Queue<Chunk, N>,
    lost: AtomicU32,
}
impl<const N: usize> Default for UartRing<N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize> UartRing<N> {
    pub const fn new() -> Self {
        Self { q: Queue::new(), lost: AtomicU32::new(0) }
    }
    pub fn split(&mut self) -> (UartProducer<'_>, UartConsumer<'_>) {
        let (p, c) = self.q.split();
        (UartProducer { q: p, lost: &self.lost }, UartConsumer { q: c, lost: &self.lost })
    }
}

/// ISR side. Wait-free and safe on cores without compare-and-swap.
pub struct UartProducer<'a> {
    q: Producer<'a, Chunk>,
    lost: &'a AtomicU32,
}
impl UartProducer<'_> {
    /// `end` is the time the last byte finished; `char_ticks` is ten bit times at
    /// 8N1. The start of each chunk is derived from its length.
    pub fn push(&mut self, bytes: &[u8], end: u64, char_ticks: u32, flags: u8) {
        let mut left = bytes.len() as u64;
        for part in bytes.chunks(CHUNK) {
            let start = end.saturating_sub(left * char_ticks as u64);
            left -= part.len() as u64;
            let mut data = [0; CHUNK];
            data[..part.len()].copy_from_slice(part);
            let end = end.saturating_sub(left * char_ticks as u64);
            let lost_before = self.lost.load(Relaxed);
            if self.q.enqueue(Chunk { start, end, flags, lost_before, len: part.len() as u8, data }).is_err() {
                self.add_lost(part.len() as u32);
            }
        }
    }
    /// Account for bytes the hardware dropped before they reached us.
    pub fn add_lost(&mut self, n: u32) {
        // Single producer, so load + store cannot race with another writer.
        self.lost.store(self.lost.load(Relaxed).wrapping_add(n), Relaxed);
    }
}

pub struct UartConsumer<'a> {
    q: Consumer<'a, Chunk>,
    lost: &'a AtomicU32,
}

pub struct UartCore<'a> {
    id: u8,
    name: &'static str,
    tick_hz: u32,
    baud: u32,
    rx: UartConsumer<'a>,
    loss: LossTracker,
    acc: [u8; MERGE],
    len: usize,
    start: u64,
    end: u64,
    flags: u8,
}

impl<'a> UartCore<'a> {
    pub fn new(id: u8, name: &'static str, baud: u32, tick_hz: u32, rx: UartConsumer<'a>) -> Self {
        Self { id, name, tick_hz, baud, rx, loss: LossTracker::default(), acc: [0; MERGE], len: 0, start: 0, end: 0, flags: 0 }
    }
    pub fn id(&self) -> u8 {
        self.id
    }
    pub fn set_baud(&mut self, baud: u32) {
        self.baud = baud;
    }
    fn char_ticks(&self) -> u64 {
        (10 * self.tick_hz as u64 / self.baud.max(1) as u64).max(1)
    }
    fn flush(&mut self, out: &mut dyn FrameSink) -> Result<(), Full> {
        if self.len > 0 {
            let span = (self.end - self.start) as u32;
            out.emit(FrameType::Uart, self.id, self.flags, self.start, &[&span.to_le_bytes(), &self.acc[..self.len]])?;
            self.loss.last_good = self.end;
            self.len = 0;
        }
        Ok(())
    }
}

impl CaptureCore for UartCore<'_> {
    fn describe(&self, m: &mut ManifestWriter<'_>) {
        m.uart(self.id, self.name, self.baud);
    }

    fn command(&mut self, c: &HostCommand<'_>) {
        if let HostCommand::SetBaud { channel, baud } = *c
            && channel == self.id
        {
            self.set_baud(baud);
        }
    }

    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        // Merging across a pause would smear byte times, so only join chunks that
        // are within three characters of each other.
        let join = 3 * self.char_ticks();
        while let Some(&Chunk { start, end, flags, lost_before: lost, len, data }) = self.rx.q.peek() {
            let n = len as usize;
            let contiguous = start <= self.end + join && flags == self.flags && lost == self.loss.seen();
            if self.len > 0 && (!contiguous || self.len + n > MERGE) {
                self.flush(out)?;
            }
            if self.len == 0 {
                self.loss.report(lost, self.id, start, out)?;
                // Chunk times are estimates and may overlap slightly; never go backwards.
                self.start = start.max(self.loss.last_good);
                self.flags = flags;
            }
            self.acc[self.len..self.len + n].copy_from_slice(&data[..n]);
            self.len += n;
            self.end = end.max(self.start);
            self.rx.q.dequeue();
        }
        // Read before re-checking the ring, so a chunk racing in keeps its own stamp.
        let lost = self.rx.lost.load(Relaxed);
        if lost != self.loss.seen() && self.rx.q.peek().is_none() {
            self.flush(out)?;
            self.loss.report(lost, self.id, now, out)?;
        }
        if self.len > 0 && now > self.end + join {
            self.flush(out)?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_baud_rate_is_advertised() {
        use bbench_core_proto::{Bench, TxBuffer};
        let (mut a, mut b) = (UartRing::<4>::new(), UartRing::<4>::new());
        let info = DeviceInfo { flags: 0, tick_hz: 1_000_000, boot_id: 1, uid: [0; 8], name: "t", firmware: "t" };
        let core = |id, rx| UartCore::new(id, "u", 9600, 1_000_000, rx);
        let mut bench = Bench::new(info, [core(0, a.split().1), core(1, b.split().1)]);
        let mut wire = [0; MAX_WIRE];
        let n = encode_frame(FrameHeaderV1::new(FrameType::UartConfig, 1, 0, 0, 0), &[&921_600u32.to_le_bytes()], &mut wire).unwrap();
        let mut asked = None;
        bench.on_rx(&wire[..n], 0, |c| asked = Some(matches!(c, HostCommand::SetBaud { channel: 1, baud: 921_600 })));
        assert_eq!(asked, Some(true));
        assert_eq!(bench.cores.each_ref().map(|c| c.baud), [9600, 921_600]);
        let mut tx = TxBuffer::<4096>::new();
        bench.poll(|| 1, &mut tx);
        assert!(!tx.is_empty());
    }

    #[derive(Default)]
    pub struct Log(Vec<(FrameType, u64, Vec<u8>)>, usize);
    impl FrameSink for Log {
        fn emit(&mut self, ty: FrameType, _: u8, _: u8, t: u64, p: &[&[u8]]) -> Result<(), Full> {
            if self.1 > 0 {
                self.1 -= 1;
                return Err(Full);
            }
            self.0.push((ty, t, p.concat()));
            Ok(())
        }
    }

    #[test]
    fn merges_contiguous_splits_on_pause() {
        let mut ring = UartRing::<8>::new();
        let (mut p, c) = ring.split();
        let mut core = UartCore::new(0, "c", 100_000, 1_000_000, c); // 100 ticks per char
        p.push(b"hello ", 1_600, 100, 0);
        p.push(b"world", 2_110, 100, 0);
        p.push(b"later", 9_000, 100, 0);
        let mut out = Log(vec![], 1); // first emit is refused
        assert_eq!(core.poll(9_001, &mut out), Err(Full));
        core.poll(20_000, &mut out).unwrap();
        assert_eq!(out.0.len(), 2);
        assert_eq!((out.0[0].1, &out.0[0].2[4..]), (1_000, &b"hello world"[..]));
        assert_eq!((out.0[1].1, &out.0[1].2[4..]), (8_500, &b"later"[..]));
    }

    #[test]
    fn overflow_becomes_exactly_one_gap() {
        let mut ring = UartRing::<4>::new();
        let (mut p, c) = ring.split();
        let mut core = UartCore::new(0, "c", 100_000, 1_000_000, c);
        for i in 1..=5u64 {
            p.push(&[i as u8; 10], i * 1_000, 100, 0); // three fit, two are lost
        }
        let mut out = Log::default();
        core.poll(5_000, &mut out).unwrap();
        p.push(&[9; 10], 9_000, 100, 0);
        core.poll(10_000, &mut out).unwrap();
        let gaps: Vec<_> = out.0.iter().filter(|f| f.0 == FrameType::Gap).collect();
        assert_eq!(gaps.len(), 1);
        assert_eq!(u32::from_le_bytes(gaps[0].2[4..8].try_into().unwrap()), 20);
        assert_eq!(gaps[0].1, 5_000, "the hole is after the buffered chunks, not before");
        let bytes: usize = out.0.iter().filter(|f| f.0 == FrameType::Uart).map(|f| f.2.len() - 4).sum();
        assert_eq!(bytes, 40);
    }
}
