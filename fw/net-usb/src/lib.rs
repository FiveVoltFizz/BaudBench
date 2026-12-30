//! Drives a [`Bench`] over a USB-CDC ACM interface from `embassy-usb`.
#![no_std]

use bbench_core_proto::{Bench, CaptureCore, HostCommand, TxBuffer};
use core::cell::RefCell;
use embassy_futures::select::select;
use embassy_usb::class::cdc_acm::{Receiver, Sender};
use embassy_usb::driver::{Driver, EndpointError};
use embedded_hal_async::delay::DelayNs;

/// Write a buffer as full packets, then close the transfer. A transfer that ends
/// on a full-size packet needs an empty one, or the host keeps waiting for more.
async fn write_transfer<'d, D: Driver<'d>>(tx: &mut Sender<'d, D>, data: &[u8]) -> Result<(), EndpointError> {
    let max = tx.max_packet_size() as usize;
    for p in data.chunks(max) {
        tx.write_packet(p).await?;
    }
    if data.len().is_multiple_of(max) {
        tx.write_packet(&[]).await?;
    }
    Ok(())
}

/// Serve hosts forever: wait for a terminal to open the port, stream, repeat.
pub async fn serve<'d, D: Driver<'d>, C: CaptureCore, const N: usize>(
    bench: &RefCell<Bench<C>>,
    tx: &mut TxBuffer<N>,
    mut sender: Sender<'d, D>,
    mut receiver: Receiver<'d, D>,
    mut delay: impl DelayNs,
    clock: impl Fn() -> u64,
    mut hw: impl FnMut(HostCommand<'_>),
) -> ! {
    loop {
        sender.wait_connection().await;
        tx.clear();
        bench.borrow_mut().on_connect();
        let receive = async {
            let mut buf = [0u8; 64];
            while let Ok(n) = receiver.read_packet(&mut buf).await {
                bench.borrow_mut().on_rx(&buf[..n], clock(), &mut hw);
            }
        };
        let transmit = async {
            loop {
                // Without DTR nobody is reading: do not fill the host driver's queue.
                if !sender.dtr() {
                    delay.delay_ms(20).await;
                    continue;
                }
                bench.borrow_mut().poll(&clock, tx);
                if tx.is_empty() {
                    delay.delay_us(500).await;
                } else {
                    if write_transfer(&mut sender, tx.as_slice()).await.is_err() {
                        return;
                    }
                    tx.clear();
                }
            }
        };
        select(receive, transmit).await;
    }
}
