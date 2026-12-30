//! The composition layer. A probe is a tuple of [`CaptureCore`]s wrapped in a
//! [`Bench`]; the target crate supplies pins, interrupts and a transport.
//!
//! Loss policy: a core that cannot emit keeps its data, so back-pressure always
//! lands in the capture ring, is counted there, and surfaces as one GAP frame.
#![cfg_attr(not(test), no_std)]

pub use bbench_protocol as protocol;
use bbench_protocol::*;

/// The outgoing side is full. Keep the data and try again on the next poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

pub trait FrameSink {
    fn emit(&mut self, ty: FrameType, channel: u8, flags: u8, ticks: u64, parts: &[&[u8]]) -> Result<(), Full>;

    fn gap(&mut self, channel: u8, ticks: u64, gap: Gap) -> Result<(), Full> {
        self.emit(FrameType::Gap, channel, 0, ticks, &[&gap.to_bytes()])
    }
}

/// One capture module. Implementations own the consumer end of an ISR/DMA ring.
pub trait CaptureCore {
    /// Add this core's streams to HELLO.
    fn describe(&self, manifest: &mut ManifestWriter<'_>);
    /// Move captured data into frames until the ring is empty or the sink is full.
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full>;
    /// React to a host command, before the target's own handler sees it.
    fn command(&mut self, _: &HostCommand<'_>) {}
}

macro_rules! tuple_cores {
    ($($t:ident $i:tt),+) => {
        impl<$($t: CaptureCore),+> CaptureCore for ($($t,)+) {
            fn describe(&self, m: &mut ManifestWriter<'_>) { $(self.$i.describe(m);)+ }
            fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
                // Every core gets a turn even when an earlier one hits back-pressure.
                let mut r = Ok(());
                $(r = r.and(self.$i.poll(now, out));)+
                r
            }
            fn command(&mut self, c: &HostCommand<'_>) { $(self.$i.command(c);)+ }
        }
    };
}
tuple_cores!(A 0);
tuple_cores!(A 0, B 1);
tuple_cores!(A 0, B 1, C 2);
tuple_cores!(A 0, B 1, C 2, D 3);
tuple_cores!(A 0, B 1, C 2, D 3, E 4);
tuple_cores!(A 0, B 1, C 2, D 3, E 4, F 5);

impl<T: CaptureCore, const N: usize> CaptureCore for [T; N] {
    fn describe(&self, m: &mut ManifestWriter<'_>) {
        self.iter().for_each(|c| c.describe(m));
    }
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        // As above: no early exit, or a blocked core would starve the ones after it.
        let mut r = Ok(());
        for c in self {
            r = r.and(c.poll(now, out));
        }
        r
    }
    fn command(&mut self, c: &HostCommand<'_>) {
        self.iter_mut().for_each(|x| x.command(c));
    }
}

/// Loss since the last report. The producer only ever increments its counter,
/// which needs no atomic read-modify-write and so works on Cortex-M0+. It stamps
/// the running total on every item it does enqueue, so the consumer knows between
/// which two items the hole is, even when it reads the ring much later.
#[derive(Default)]
pub struct LossTracker {
    seen: u32,
    /// Capture time of the last item known to be good.
    pub last_good: u64,
}
impl LossTracker {
    /// Total already reported.
    pub fn seen(&self) -> u32 {
        self.seen
    }
    pub fn mark_reported(&mut self, total: u32) {
        self.seen = total;
    }
    /// Report new losses as a GAP ending at `resume`.
    pub fn report(&mut self, total: u32, channel: u8, resume: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        self.report_shared(total, 1, channel, resume, out)?;
        self.seen = total;
        Ok(())
    }
    /// One GAP for one of `sharers` interleaved channels. Call `mark_reported` after the last.
    pub fn report_shared(&self, total: u32, sharers: u32, channel: u8, resume: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        let lost = total.wrapping_sub(self.seen) / sharers;
        if lost > 0 {
            let start_ticks = self.last_good.min(resume);
            out.gap(channel, resume, Gap { reason: gap_reason::RING_OVERFLOW, lost, start_ticks })?;
        }
        Ok(())
    }
}

/// Linear transmit buffer of encoded frames. `N` should be at least 4 KiB.
pub struct TxBuffer<const N: usize> {
    buf: [u8; N],
    len: usize,
}
impl<const N: usize> Default for TxBuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize> TxBuffer<N> {
    pub const fn new() -> Self {
        Self { buf: [0; N], len: 0 }
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

struct Framer<'a, const N: usize> {
    seq: &'a mut u16,
    tx: &'a mut TxBuffer<N>,
}
impl<const N: usize> FrameSink for Framer<'_, N> {
    fn emit(&mut self, ty: FrameType, channel: u8, flags: u8, ticks: u64, parts: &[&[u8]]) -> Result<(), Full> {
        let h = FrameHeaderV1::new(ty, channel, flags, *self.seq, ticks);
        match encode_frame(h, parts, &mut self.tx.buf[self.tx.len..]) {
            Ok(n) => {
                self.tx.len += n;
                *self.seq = self.seq.wrapping_add(1);
                Ok(())
            }
            // An oversize payload is a core bug: drop it instead of wedging the link.
            Err(EncodeError::PayloadTooLong) => Ok(()),
            Err(EncodeError::BufferTooSmall) => Err(Full),
        }
    }
}

/// Commands the target has to carry out, because they touch hardware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostCommand<'a> {
    SetBaud {
        channel: u8,
        baud: u32,
    },
    Write {
        channel: u8,
        data: &'a [u8],
    },
    Capture(bool),
    /// Only targets that advertise CAN_NET see this, and they must ignore it on
    /// a network link: anyone who can reach the port could move the probe.
    JoinNetwork(NetConfig<'a>),
}

/// A complete probe: identity, capture cores and link state.
pub struct Bench<C> {
    pub cores: C,
    info: DeviceInfo<'static>,
    rx: Deframer,
    seq: u16,
    hello_due: Option<u64>,
    sync: Option<Sync>,
    capturing: bool,
}

impl<C: CaptureCore> Bench<C> {
    pub fn new(info: DeviceInfo<'static>, cores: C) -> Self {
        Self { cores, info, rx: Deframer::new(), seq: 0, hello_due: Some(0), sync: None, capturing: true }
    }

    /// Call when a host attaches: forget half-received commands, reintroduce ourselves.
    pub fn on_connect(&mut self) {
        self.rx.reset();
        self.sync = None;
        self.hello_due = Some(0);
    }

    /// Feed bytes from the host. `now` should be read as soon as they arrive.
    pub fn on_rx(&mut self, bytes: &[u8], now: u64, mut hw: impl FnMut(HostCommand<'_>)) {
        let Self { cores, rx, hello_due, sync, capturing, info, .. } = self;
        let mut run = |c: HostCommand<'_>| {
            cores.command(&c);
            hw(c);
        };
        rx.feed(bytes, |f| {
            let Ok(f) = f else { return };
            let channel = f.header.channel;
            match f.decode() {
                Some(Payload::HelloReq) => *hello_due = Some(0),
                Some(Payload::SyncReq { host_token }) => *sync = Some(Sync { host_token, rx_ticks: now }),
                Some(Payload::Capture { on }) => {
                    *capturing = on;
                    run(HostCommand::Capture(on));
                }
                Some(Payload::UartConfig { baud }) if baud > 0 => {
                    run(HostCommand::SetBaud { channel, baud });
                    *hello_due = Some(0);
                }
                Some(Payload::UartWrite(data)) if info.flags & device_flags::CAN_TX != 0 => run(HostCommand::Write { channel, data }),
                Some(Payload::NetConfig(c)) if info.flags & device_flags::CAN_NET != 0 => run(HostCommand::JoinNetwork(c)),
                _ => {}
            }
        });
    }

    /// Fill `tx`. `clock` is sampled again right before a SYNC reply is encoded,
    /// so time spent queueing inside the probe stays out of the exchange.
    pub fn poll<const N: usize>(&mut self, clock: impl Fn() -> u64, tx: &mut TxBuffer<N>) {
        let mut out = Framer { seq: &mut self.seq, tx };
        if let Some(s) = self.sync {
            if out.emit(FrameType::Sync, 0, sync_flags::REPLY, clock(), &[&s.to_bytes()]).is_err() {
                return;
            }
            self.sync = None;
        }
        let now = clock();
        if self.hello_due.is_some_and(|t| now >= t) {
            let mut buf = [0u8; MAX_PAYLOAD];
            let mut m = ManifestWriter::new(&mut buf, &self.info);
            self.cores.describe(&mut m);
            if let Some(n) = m.finish()
                && out.emit(FrameType::Hello, 0, 0, now, &[&buf[..n]]).is_err()
            {
                return;
            }
            self.hello_due = Some(now + 2 * self.info.tick_hz as u64);
        }
        if self.capturing {
            let _ = self.cores.poll(now, &mut out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Chatty(u32);
    impl CaptureCore for Chatty {
        fn describe(&self, m: &mut ManifestWriter<'_>) {
            m.uart(3, "chatty", 9600);
        }
        fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
            while self.0 > 0 {
                out.emit(FrameType::Uart, 3, 0, now, &[&[0; 4], &[0x55; 100]])?;
                self.0 -= 1;
            }
            Ok(())
        }
    }
    const INFO: DeviceInfo<'static> = DeviceInfo { flags: 0, tick_hz: 1000, boot_id: 1, uid: [0; 8], name: "t", firmware: "t" };

    fn types<const N: usize>(tx: &TxBuffer<N>) -> Vec<(u8, u16)> {
        let mut v = vec![];
        Deframer::new().feed(tx.as_slice(), |f| {
            v.push({
                let h = f.unwrap().header;
                (h.ty, h.seq)
            })
        });
        v
    }

    #[test]
    fn hello_first_then_data_and_backpressure_keeps_everything() {
        let mut b = Bench::new(INFO, (Chatty(20),));
        let mut seqs = vec![];
        for _ in 0..50 {
            let mut tx = TxBuffer::<1200>::new();
            b.poll(|| 5, &mut tx);
            seqs.extend(types(&tx));
        }
        assert_eq!(seqs[0], (FrameType::Hello as u8, 0));
        assert_eq!(seqs.iter().filter(|s| s.0 == FrameType::Uart as u8).count(), 20);
        assert!(seqs.windows(2).all(|w| w[1].1 == w[0].1 + 1), "sequence has no holes");
    }

    #[test]
    fn sync_is_answered_and_writes_need_permission() {
        let mut b = Bench::new(INFO, (Chatty(0),));
        let mut wire = [0; MAX_WIRE];
        let h = |t| FrameHeaderV1::new(t, 3, 0, 0, 0);
        let n = encode_frame(h(FrameType::SyncReq), &[&77u64.to_le_bytes()], &mut wire).unwrap();
        b.on_rx(&wire[..n], 40, |_| panic!());
        let n = encode_frame(h(FrameType::UartWrite), &[b"rm -rf"], &mut wire).unwrap();
        b.on_rx(&wire[..n], 41, |_| panic!("probe is passive unless CAN_TX is advertised"));
        let mut tx = TxBuffer::<4096>::new();
        b.poll(|| 45, &mut tx);
        let mut seen = None;
        Deframer::new().feed(tx.as_slice(), |f| {
            let f = f.unwrap();
            if let Some(Payload::Sync(s)) = f.decode() {
                seen = Some((s.host_token, s.rx_ticks, f.header.ticks));
            }
        });
        assert_eq!(seen, Some((77, 40, 45)));
    }
}
