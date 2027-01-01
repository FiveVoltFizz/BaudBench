//! CAN capture. The controller's receive interrupt pushes every message and every
//! bus error with its time; the core packs them into frames and accounts for loss.
//!
//! A probe listens only: its controller must run in listen-only ("bus monitoring")
//! mode, where it neither acknowledges messages nor sends error flags.
#![cfg_attr(not(test), no_std)]

use bbench_core_proto::{CaptureCore, FrameSink, Full, HostCommand, LossTracker, protocol::*};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use heapless::spsc::{Consumer, Producer, Queue};

/// One message with up to `D` data bytes: 8, or 64 on a controller that does CAN FD.
#[derive(Clone, Copy)]
struct Entry<const D: usize> {
    /// Start of frame.
    ticks: u64,
    lost: u32,
    id: u32,
    flags: u8,
    len: u8,
    data: [u8; D],
}
impl<const D: usize> Entry<D> {
    fn message(&self) -> CanMessage<'_> {
        let empty = self.flags & (can_flags::REMOTE | can_flags::ERROR) != 0;
        let n = if empty { 0 } else { (self.len as usize).min(D) };
        CanMessage { id: self.id, flags: self.flags, len: self.len, data: &self.data[..n] }
    }
}

pub struct CanRing<const D: usize, const N: usize> {
    q: Queue<Entry<D>, N>,
    lost: AtomicU32,
}
impl<const D: usize, const N: usize> Default for CanRing<D, N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const D: usize, const N: usize> CanRing<D, N> {
    pub const fn new() -> Self {
        Self { q: Queue::new(), lost: AtomicU32::new(0) }
    }
    pub fn split(&mut self) -> (CanProducer<'_, D>, CanConsumer<'_, D>) {
        let (p, c) = self.q.split();
        (CanProducer { q: p, lost: &self.lost }, CanConsumer { q: c, lost: &self.lost })
    }
}

pub struct CanProducer<'a, const D: usize> {
    q: Producer<'a, Entry<D>>,
    lost: &'a AtomicU32,
}
impl<const D: usize> CanProducer<'_, D> {
    /// `ticks` is the start of frame. Data beyond `D` bytes is cut off.
    pub fn push(&mut self, ticks: u64, m: CanMessage<'_>) {
        let mut data = [0; D];
        let n = m.data.len().min(D);
        data[..n].copy_from_slice(&m.data[..n]);
        let e = Entry { ticks, lost: self.lost.load(Relaxed), id: m.id, flags: m.flags, len: m.len.min(D as u8), data };
        if self.q.enqueue(e).is_err() {
            self.add_lost(1);
        }
    }
    /// `code` is a `can_error`.
    pub fn error(&mut self, ticks: u64, code: u8) {
        self.push(ticks, CanMessage { id: code as u32, flags: can_flags::ERROR, len: 0, data: &[] });
    }
    /// Account for messages the controller dropped.
    pub fn add_lost(&mut self, n: u32) {
        // Single producer, so load + store cannot race with another writer.
        self.lost.store(self.lost.load(Relaxed).wrapping_add(n), Relaxed);
    }
}
pub struct CanConsumer<'a, const D: usize> {
    q: Consumer<'a, Entry<D>>,
    lost: &'a AtomicU32,
}

pub struct CanCore<'a, const D: usize> {
    id: u8,
    name: &'static str,
    bitrate: u32,
    data_bitrate: u32,
    rx: CanConsumer<'a, D>,
    loss: LossTracker,
    w: CanWriter,
}
impl<'a, const D: usize> CanCore<'a, D> {
    /// `data_bitrate` is 0 on a bus without rate switching.
    pub fn new(id: u8, name: &'static str, bitrate: u32, data_bitrate: u32, rx: CanConsumer<'a, D>) -> Self {
        Self { id, name, bitrate, data_bitrate, rx, loss: LossTracker::default(), w: CanWriter::new() }
    }
    fn flush(&mut self, out: &mut dyn FrameSink) -> Result<(), Full> {
        if self.w.count() > 0 {
            out.emit(FrameType::Can, self.id, 0, self.w.start_ticks(), &[self.w.payload()])?;
            self.loss.last_good = self.w.last_ticks();
            self.w.clear();
        }
        Ok(())
    }
}

impl<const D: usize> CaptureCore for CanCore<'_, D> {
    fn describe(&self, m: &mut ManifestWriter<'_>) {
        m.can(self.id, self.name, self.bitrate, self.data_bitrate);
    }
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        while let Some(e) = self.rx.q.peek() {
            if e.lost != self.loss.seen() {
                let (lost, ticks) = (e.lost, e.ticks);
                self.flush(out)?;
                self.loss.report(lost, self.id, ticks, out)?;
                continue;
            }
            if self.w.push(e.ticks, &e.message()) {
                self.rx.q.dequeue();
            } else {
                self.flush(out)?;
            }
        }
        self.flush(out)?;
        // On a bus that fell silent no later message would bring the news.
        let lost = self.rx.lost.load(Relaxed);
        if lost != self.loss.seen() && self.rx.q.peek().is_none() {
            self.loss.report(lost, self.id, now, out)?;
            self.loss.last_good = now;
        }
        Ok(())
    }
    fn command(&mut self, c: &HostCommand<'_>) {
        if let HostCommand::SetBaud { channel, baud } = c
            && *channel == self.id
        {
            self.bitrate = *baud;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes `left` frames, then is full.
    struct Sink {
        left: usize,
        seen: Vec<(u64, u32, Vec<u8>)>,
        gaps: Vec<(u32, u64, u64)>,
    }
    impl FrameSink for Sink {
        fn emit(&mut self, ty: FrameType, channel: u8, flags: u8, ticks: u64, parts: &[&[u8]]) -> Result<(), Full> {
            self.left = self.left.checked_sub(1).ok_or(Full)?;
            let p = parts.concat();
            match (Frame { header: FrameHeaderV1::new(ty, channel, flags, 0, ticks), payload: &p }).decode() {
                Some(Payload::Can(c)) => self.seen.extend(c.iter().map(|(d, m)| (ticks + d, m.id, m.data.to_vec()))),
                Some(Payload::Gap(g)) => self.gaps.push((g.lost, g.start_ticks, ticks)),
                p => panic!("{p:?}"),
            }
            Ok(())
        }
    }

    #[test]
    fn nothing_is_lost_to_back_pressure_and_overflow_is_a_gap() {
        let mut ring = CanRing::<8, 64>::new();
        let (mut p, c) = ring.split();
        let mut core = CanCore::new(12, "bus", 500_000, 0, c);
        let put = |p: &mut CanProducer<8>, r: std::ops::Range<u32>| {
            r.for_each(|i| p.push(i as u64 * 100, CanMessage { id: i, flags: 0, len: 8, data: &[i as u8; 8] }))
        };
        let mut s = Sink { left: 0, seen: vec![], gaps: vec![] };
        put(&mut p, 1..41);
        assert!(core.poll(5_000, &mut s).is_err());
        assert!(core.poll(5_000, &mut s).is_err());
        s.left = 99;
        core.poll(5_000, &mut s).unwrap();
        assert_eq!(s.seen.len(), 40);

        // The ring takes 63; 17 are lost and the next one shows where.
        put(&mut p, 41..121);
        core.poll(12_100, &mut s).unwrap();
        assert_eq!((s.seen.len(), s.gaps.as_slice()), (103, &[(17, 10_300, 12_100)][..]), "also when the bus falls silent");
        put(&mut p, 130..131);
        p.error(13_100, can_error::CRC);
        core.poll(13_200, &mut s).unwrap();
        assert!(s.seen.windows(2).all(|w| w[1].0 > w[0].0) && s.gaps.len() == 1);
        assert_eq!(s.seen.last().unwrap().1, can_error::CRC as u32);
    }
}
