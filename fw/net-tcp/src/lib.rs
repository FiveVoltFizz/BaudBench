//! Drives a [`Bench`] over any `embedded-io-async` reader/writer pair, which is
//! what an `embassy-net` `TcpSocket::split()` returns for Wi-Fi and Ethernet alike.
#![cfg_attr(not(test), no_std)]

use bbench_core_proto::{Bench, CaptureCore, HostCommand, TxBuffer};
use core::cell::RefCell;
use embassy_futures::select::{Either, select};
use embedded_hal_async::delay::DelayNs;
use embedded_io_async::{Read, Write};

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
