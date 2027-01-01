//! ADC capture. DMA fills interleaved buffers; [`AdcCore`] splits them into one
//! uniformly sampled frame per channel, with the scaling published in HELLO.
#![cfg_attr(not(test), no_std)]

use bbench_core_proto::{CaptureCore, FrameSink, Full, LossTracker, protocol::*};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use heapless::spsc::{Consumer, Producer, Queue};

/// `N` interleaved conversions, channel 0 first.
#[derive(Clone, Copy)]
pub struct Block<const N: usize> {
    pub start: u64,
    /// Conversions lost up to this block, since boot.
    pub lost_before: u32,
    pub samples: [u16; N],
}

/// Ring of `Q` DMA blocks.
pub struct AdcRing<const N: usize, const Q: usize> {
    q: Queue<Block<N>, Q>,
    lost: AtomicU32,
}
impl<const N: usize, const Q: usize> Default for AdcRing<N, Q> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize, const Q: usize> AdcRing<N, Q> {
    pub const fn new() -> Self {
        Self { q: Queue::new(), lost: AtomicU32::new(0) }
    }
    pub fn split(&mut self) -> (AdcProducer<'_, N>, AdcConsumer<'_, N>) {
        let (p, c) = self.q.split();
        (AdcProducer { q: p, lost: &self.lost }, AdcConsumer { q: c })
    }
}

pub struct AdcProducer<'a, const N: usize> {
    q: Producer<'a, Block<N>>,
    lost: &'a AtomicU32,
}
impl<const N: usize> AdcProducer<'_, N> {
    /// `start` is the time of the first conversion in the block.
    pub fn push(&mut self, start: u64, samples: [u16; N]) {
        let lost_before = self.lost.load(Relaxed);
        if self.q.enqueue(Block { start, lost_before, samples }).is_err() {
            self.add_lost(N as u32);
        }
    }
    /// Account for conversions the hardware dropped, a multiple of the channel count.
    pub fn add_lost(&mut self, n: u32) {
        // Single producer, so load + store cannot race with another writer.
        self.lost.store(self.lost.load(Relaxed).wrapping_add(n), Relaxed);
    }
}
pub struct AdcConsumer<'a, const N: usize> {
    q: Consumer<'a, Block<N>>,
}

#[derive(Clone, Copy, Debug)]
pub struct AdcChannel {
    pub name: &'static str,
    pub unit: Unit,
    /// Printed after a value when `unit` is `Other`, for example `rpm`.
    pub symbol: &'static str,
    /// Nano-units per count, after the input divider.
    pub scale_nano: i32,
    pub offset_micro: i32,
}
impl AdcChannel {
    /// A rail behind a resistor divider: `r_top` to the rail, `r_bottom` to ground.
    pub const fn divider(name: &'static str, vref_mv: u32, bits: u8, r_top: u32, r_bottom: u32) -> Self {
        let nv = vref_mv as u64 * 1_000_000 * (r_top as u64 + r_bottom as u64) / r_bottom as u64 / (1 << bits);
        assert!(nv <= i32::MAX as u64, "scale does not fit");
        Self { name, unit: Unit::Volt, symbol: "", scale_nano: nv as i32, offset_micro: 0 }
    }
    /// A signal wired straight to the pin, such as a potentiometer. It reads in volts,
    /// but unlike a `divider` it is not watched for sags, because it is meant to move.
    pub const fn input(name: &'static str, vref_mv: u32, bits: u8) -> Self {
        Self { unit: Unit::Other, symbol: "V", ..Self::divider(name, vref_mv, bits, 0, 1) }
    }
    /// Any other sensor: `value = raw * scale_nano / 1e9 + offset_micro / 1e6`.
    pub const fn sensor(name: &'static str, symbol: &'static str, scale_nano: i32, offset_micro: i32) -> Self {
        Self { name, unit: Unit::Other, symbol, scale_nano, offset_micro }
    }
}

/// `CH` channels sharing one converter. Streams take ids `base..base + CH`.
pub struct AdcCore<'a, const CH: usize, const N: usize> {
    base: u8,
    bits: u8,
    channels: [AdcChannel; CH],
    /// Time between consecutive conversions (not per channel), in 1/256 tick.
    conversion_q8: u32,
    rx: AdcConsumer<'a, N>,
    loss: LossTracker,
    next_channel: usize,
    gap_channel: usize,
}

impl<'a, const CH: usize, const N: usize> AdcCore<'a, CH, N> {
    const CHECK: () = assert!(CH > 0 && N.is_multiple_of(CH) && N / CH * 2 + Adc::HEAD <= MAX_PAYLOAD);

    pub fn new(base: u8, bits: u8, channels: [AdcChannel; CH], conversion_q8: u32, rx: AdcConsumer<'a, N>) -> Self {
        let () = Self::CHECK;
        Self { base, bits, channels, conversion_q8, rx, loss: LossTracker::default(), next_channel: 0, gap_channel: 0 }
    }
}

impl<const CH: usize, const N: usize> CaptureCore for AdcCore<'_, CH, N> {
    fn describe(&self, m: &mut ManifestWriter<'_>) {
        for (i, c) in self.channels.iter().enumerate() {
            let id = self.base + i as u8;
            if c.unit == Unit::Other {
                m.adc_in(id, c.name, c.symbol, self.bits, c.scale_nano, c.offset_micro);
            } else {
                m.adc(id, c.name, c.unit, self.bits, c.scale_nano, c.offset_micro);
            }
        }
    }

    fn poll(&mut self, _now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        let period = (self.conversion_q8 * CH as u32).to_le_bytes();
        while let Some(b) = self.rx.q.peek() {
            // Every channel shares the loss, so every channel gets a GAP. Progress is
            // kept across back-pressure so none is reported twice.
            if b.lost_before != self.loss.seen() {
                while self.gap_channel < CH {
                    let id = self.base + self.gap_channel as u8;
                    self.loss.report_shared(b.lost_before, CH as u32, id, b.start, out)?;
                    self.gap_channel += 1;
                }
                self.loss.mark_reported(b.lost_before);
                self.gap_channel = 0;
            }
            while self.next_channel < CH {
                let i = self.next_channel;
                let mut raw = [0u8; MAX_PAYLOAD];
                for (d, s) in raw.as_chunks_mut::<2>().0.iter_mut().zip(b.samples.iter().skip(i).step_by(CH)) {
                    d.copy_from_slice(&s.to_le_bytes());
                }
                let t = b.start + ((i as u64 * self.conversion_q8 as u64) >> 8);
                out.emit(FrameType::Adc, self.base + i as u8, 0, t, &[&period, &raw[..N / CH * 2]])?;
                self.next_channel += 1;
            }
            self.next_channel = 0;
            self.loss.last_good = b.start + ((N as u64 * self.conversion_q8 as u64) >> 8);
            self.rx.q.dequeue();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Log(Vec<(u8, u64, Vec<u16>)>, Vec<(u8, u32)>, u32);
    impl FrameSink for Log {
        fn emit(&mut self, ty: FrameType, ch: u8, _: u8, t: u64, p: &[&[u8]]) -> Result<(), Full> {
            self.2 += 1;
            if self.2.is_multiple_of(3) {
                return Err(Full); // refuse every third frame
            }
            let body = p.concat();
            match (Frame { header: FrameHeaderV1::new(ty, ch, 0, 0, t), payload: &body }).decode().unwrap() {
                Payload::Adc(a) => self.0.push((ch, t, a.samples().collect())),
                Payload::Gap(g) => self.1.push((ch, g.lost)),
                _ => panic!(),
            }
            Ok(())
        }
    }

    #[test]
    fn an_input_reads_in_volts_but_is_not_a_rail() {
        let mut ring = AdcRing::<2, 2>::new();
        let core =
            AdcCore::new(3, 12, [AdcChannel::divider("RAIL0", 4096, 12, 1, 1), AdcChannel::input("D0", 4096, 12)], 256, ring.split().1);
        let info = DeviceInfo { flags: 0, tick_hz: 1_000_000, boot_id: 0, uid: [0; 8], name: "", firmware: "" };
        let mut buf = [0; 256];
        let mut m = ManifestWriter::new(&mut buf, &info);
        core.describe(&mut m);
        let n = m.finish().unwrap();
        let seen: Vec<_> = Hello::parse(&buf[..n])
            .unwrap()
            .streams()
            .map(|s| match s.desc {
                StreamDesc::Adc { unit, symbol, scale_nano, .. } => (s.id, s.name, unit, symbol, scale_nano),
                _ => panic!(),
            })
            .collect();
        assert_eq!(seen, [(3, "RAIL0", Unit::Volt, "V", 2_000_000), (4, "D0", Unit::Other, "V", 1_000_000)]);
    }

    #[test]
    fn deinterleaves_and_survives_backpressure() {
        let ch = [AdcChannel::divider("5V", 3300, 12, 10_000, 10_000), AdcChannel::divider("3V3", 3300, 12, 10_000, 10_000)];
        assert_eq!(ch[0].scale_nano, 1_611_328);
        let mut ring = AdcRing::<4, 3>::new();
        let (mut p, c) = ring.split();
        let mut core = AdcCore::new(8, 12, ch, 256 * 10, c);
        let mut out = Log(vec![], vec![], 0);
        for i in 0..4u16 {
            p.push(i as u64 * 40, [i * 4, i * 4 + 1, i * 4 + 2, i * 4 + 3]); // two fit
        }
        while core.poll(0, &mut out).is_err() {}
        assert_eq!(out.0, [(8, 0, vec![0, 2]), (9, 10, vec![1, 3]), (8, 40, vec![4, 6]), (9, 50, vec![5, 7])]);
        p.push(160, [0; 4]);
        while core.poll(0, &mut out).is_err() {}
        out.1.sort();
        assert_eq!(out.1, [(8, 4), (9, 4)]);
    }
}
