//! Drives a [`Bench`] over any `embedded-io-async` reader/writer pair, which is
//! what an `embassy-net` `TcpSocket::split()` returns for Wi-Fi and Ethernet alike.
#![cfg_attr(not(test), no_std)]

use bbench_core_proto::{Bench, CaptureCore, HostCommand, TxBuffer};
use core::cell::RefCell;
use embassy_futures::select::{Either, select};
use embedded_hal_async::delay::DelayNs;
use embedded_io_async::{ErrorType, Read, Write};

mod net;
pub use net::*;

pub const DEFAULT_PORT: u16 = 7373;

/// Serve one connection until either direction fails, then return so the caller
/// can accept again. The capture rings keep filling meanwhile, and anything that
/// does not fit is reported as a GAP to the next host.
pub async fn serve<C: CaptureCore, const N: usize>(
    bench: &RefCell<Bench<C>>,
    tx: &mut TxBuffer<N>,
    mut reader: impl Read,
    mut writer: impl Write,
    mut delay: impl DelayNs,
    clock: impl Fn() -> u64,
    mut hw: impl FnMut(HostCommand<'_>),
) {
    tx.clear();
    bench.borrow_mut().on_connect();
    let receive = async {
        let mut buf = [0u8; 256];
        loop {
            match reader.read(&mut buf).await {
                Ok(n) if n > 0 => bench.borrow_mut().on_rx(&buf[..n], clock(), &mut hw),
                _ => return,
            }
        }
    };
    let transmit = async {
        loop {
            bench.borrow_mut().poll(&clock, tx);
            if tx.is_empty() {
                delay.delay_us(500).await;
                continue;
            }
            if writer.write_all(tx.as_slice()).await.is_err() || writer.flush().await.is_err() {
                return;
            }
            tx.clear();
        }
    };
    match select(receive, transmit).await {
        Either::First(()) | Either::Second(()) => {}
    }
}

/// A reader that reports the end of the stream after `ms` of silence. USB does not
/// say when the program at the other end quits, but a host asks for the time
/// several times a second.
pub struct Impatient<R, D> {
    pub reader: R,
    pub delay: D,
    pub ms: u32,
}
impl<R: ErrorType, D> ErrorType for Impatient<R, D> {
    type Error = R::Error;
}
impl<R: Read, D: DelayNs> Read for Impatient<R, D> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, R::Error> {
        match select(self.reader.read(buf), self.delay.delay_ms(self.ms)).await {
            Either::First(r) => r,
            Either::Second(()) => Ok(0),
        }
    }
}

/// Serves one host at a time on a cable or a network, and never returns.
///
/// The cable wins: that is where a network is set up, and whoever plugs it in is
/// at the bench. A host speaks at once and repeats itself, so its first bytes may
/// be spent on noticing it. `network` serves network hosts for as long as it is
/// polled; dropping it hangs up. `hw` handles commands from the cable.
#[allow(clippy::too_many_arguments)]
pub async fn serve_cable_first<C: CaptureCore, const N: usize>(
    bench: &RefCell<Bench<C>>,
    tx: &mut TxBuffer<N>,
    mut reader: impl Read,
    mut writer: impl Write,
    mut delay: impl DelayNs + Clone,
    clock: impl Fn() -> u64,
    mut hw: impl FnMut(HostCommand<'_>),
    mut network: impl AsyncFnMut(&mut TxBuffer<N>),
) -> ! {
    loop {
        let mut first = [0; 64];
        if !matches!(select(reader.read(&mut first), network(tx)).await, Either::First(Ok(1..))) {
            // Line noise, or a network that gave up. Do not spin on it.
            delay.delay_ms(10).await;
            continue;
        }
        let reader = Impatient { reader: &mut reader, delay: delay.clone(), ms: SILENCE_MS };
        serve(bench, tx, reader, &mut writer, delay.clone(), &clock, &mut hw).await;
    }
}
/// Without a word from the host for this long, the cable counts as free again.
pub const SILENCE_MS: u32 = 3_000;

#[cfg(test)]
mod tests {
    use super::*;
    use bbench_core_proto::{FrameSink, Full, protocol::*};
    use embedded_io_async::{ErrorKind, ErrorType};

    struct Nothing;
    impl CaptureCore for Nothing {
        fn describe(&self, _: &mut ManifestWriter<'_>) {}
        fn poll(&mut self, _: u64, _: &mut dyn FrameSink) -> Result<(), Full> {
            Ok(())
        }
    }
    struct Rx(Vec<u8>);
    struct Tx<'a>(&'a RefCell<Vec<u8>>);
    impl ErrorType for Rx {
        type Error = ErrorKind;
    }
    impl ErrorType for Tx<'_> {
        type Error = ErrorKind;
    }
    impl Read for Rx {
        async fn read(&mut self, b: &mut [u8]) -> Result<usize, ErrorKind> {
            if self.0.is_empty() {
                core::future::pending::<()>().await;
            }
            let n = self.0.len().min(b.len());
            b[..n].copy_from_slice(&self.0[..n]);
            self.0.drain(..n);
            Ok(n)
        }
    }
    impl Write for Tx<'_> {
        async fn write(&mut self, b: &[u8]) -> Result<usize, ErrorKind> {
            self.0.borrow_mut().extend_from_slice(b);
            Ok(b.len())
        }
        async fn flush(&mut self) -> Result<(), ErrorKind> {
            Err(ErrorKind::ConnectionReset) // peer goes away after the first batch
        }
    }
    struct Now;
    impl DelayNs for Now {
        async fn delay_ns(&mut self, _: u32) {
            futures_lite::future::yield_now().await;
        }
    }

    #[test]
    fn a_silent_host_counts_as_gone() {
        let mut r = Impatient { reader: Rx(vec![7]), delay: Now, ms: 1 };
        let mut b = [0; 4];
        assert_eq!(futures_lite::future::block_on(r.read(&mut b)), Ok(1));
        assert_eq!(futures_lite::future::block_on(r.read(&mut b)), Ok(0));
    }

    /// Reads whatever has been put on the line, and waits otherwise.
    struct Line<'a>(&'a RefCell<Vec<u8>>);
    impl ErrorType for Line<'_> {
        type Error = ErrorKind;
    }
    impl Read for Line<'_> {
        async fn read(&mut self, b: &mut [u8]) -> Result<usize, ErrorKind> {
            while self.0.borrow().is_empty() {
                futures_lite::future::yield_now().await;
            }
            let mut v = self.0.borrow_mut();
            let n = v.len().min(b.len());
            b[..n].copy_from_slice(&v[..n]);
            v.drain(..n);
            Ok(n)
        }
    }
    impl Write for Line<'_> {
        async fn write(&mut self, b: &[u8]) -> Result<usize, ErrorKind> {
            self.0.borrow_mut().extend_from_slice(b);
            Ok(b.len())
        }
        async fn flush(&mut self) -> Result<(), ErrorKind> {
            Ok(())
        }
    }
    /// Virtual time: every wait ends after as many turns as it has 500 µs steps.
    #[derive(Clone)]
    struct Turns;
    impl DelayNs for Turns {
        async fn delay_ns(&mut self, ns: u32) {
            for _ in 0..(ns / 500_000).max(1) {
                futures_lite::future::yield_now().await;
            }
        }
    }

    #[test]
    fn the_cable_takes_over_from_the_network_and_gives_it_back() {
        use futures_lite::future::{block_on, or, yield_now};
        let info = DeviceInfo { flags: device_flags::CAN_NET, tick_hz: 1000, boot_id: 1, uid: [0; 8], name: "t", firmware: "t" };
        let bench = RefCell::new(Bench::new(info, Nothing));
        let (to, from) = (RefCell::new(vec![]), RefCell::new(vec![]));
        let (net_busy, asked) = (core::cell::Cell::new(0u32), RefCell::new(vec![]));
        struct Hung<'a>(&'a core::cell::Cell<u32>);
        impl Drop for Hung<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        let network = async |_: &mut TxBuffer<4096>| {
            net_busy.set(net_busy.get() + 1);
            let _hang_up = Hung(&net_busy);
            core::future::pending::<()>().await
        };
        let hw = |c: HostCommand<'_>| {
            if let HostCommand::JoinNetwork(n) = c {
                asked.borrow_mut().push(n.ssid.to_owned());
            }
        };
        let frame = |ty, body: &[u8]| {
            let mut wire = [0; MAX_WIRE];
            let n = encode_frame(FrameHeaderV1::new(ty, 0, 0, 0, 0), &[body], &mut wire).unwrap();
            wire[..n].to_vec()
        };
        let hello = || {
            let mut seen = false;
            Deframer::new().feed(&from.borrow(), |f| seen |= f.is_ok_and(|f| f.header.frame_type() == Some(FrameType::Hello)));
            seen
        };
        let mut tx = TxBuffer::<4096>::new();
        let probe = async { serve_cable_first(&bench, &mut tx, Line(&to), Line(&from), Turns, || 9, hw, network).await };
        let host = async {
            let turns = async |n: u32| {
                for _ in 0..n {
                    yield_now().await;
                }
            };
            turns(50).await;
            assert_eq!((net_busy.get(), hello()), (1, false), "the network is served while the cable is quiet");

            let mut body = [0; NetConfig::MAX_LEN];
            let n = NetConfig { ssid: "bench", password: "" }.write(&mut body).unwrap();
            to.borrow_mut().extend(frame(FrameType::HelloReq, &[]));
            turns(50).await;
            assert_eq!((net_busy.get(), hello()), (0, true), "the cable takes over and gets a HELLO");
            to.borrow_mut().extend(frame(FrameType::NetConfig, &body[..n]));
            turns(50).await;
            assert_eq!(*asked.borrow(), ["bench"]);

            turns(2 * SILENCE_MS + 200).await;
            assert_eq!(net_busy.get(), 1, "a silent cable gives the network back");
        };
        block_on(or(host, probe));
    }

    #[test]
    fn greets_replies_and_returns_on_disconnect() {
        let info = DeviceInfo { flags: 0, tick_hz: 1000, boot_id: 1, uid: [0; 8], name: "t", firmware: "t" };
        let bench = RefCell::new(Bench::new(info, Nothing));
        let mut wire = [0; MAX_WIRE];
        let n = encode_frame(FrameHeaderV1::new(FrameType::SyncReq, 0, 0, 0, 0), &[&5u64.to_le_bytes()], &mut wire).unwrap();
        let sent = RefCell::new(vec![]);
        let mut tx = TxBuffer::<4096>::new();
        futures_lite::future::block_on(serve(&bench, &mut tx, Rx(wire[..n].to_vec()), Tx(&sent), Now, || 9, |_| {}));
        let mut types = vec![];
        Deframer::new().feed(&sent.borrow(), |f| types.push(f.unwrap().header.frame_type().unwrap()));
        assert_eq!(types, [FrameType::Sync, FrameType::Hello]);
    }
}
