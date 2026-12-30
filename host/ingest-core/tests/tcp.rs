//! The firmware's TCP pump and the desktop's TCP link, over a real socket.

use bbench_core_proto::{Bench, HostCommand, TxBuffer, protocol::DeviceInfo};
use bbench_core_uart::{UartCore, UartRing};
use bbench_ingest::{Engine, clock::Quality, session::StreamData};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use std::cell::RefCell;
use std::io::{self, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A nonblocking socket dressed up as the async one firmware has.
struct Socket(TcpStream);
impl ErrorType for Socket {
    type Error = ErrorKind;
}
impl Read for Socket {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
        loop {
            match self.0.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => futures_lite::future::yield_now().await,
                r => return r.map_err(|_| ErrorKind::Other),
            }
        }
    }
}
impl Write for Socket {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        loop {
            match self.0.write(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => futures_lite::future::yield_now().await,
                r => return r.map_err(|_| ErrorKind::Other),
            }
        }
    }
    async fn flush(&mut self) -> Result<(), ErrorKind> {
        Ok(())
    }
}
struct Delay;
impl embedded_hal_async::delay::DelayNs for Delay {
    async fn delay_ns(&mut self, ns: u32) {
        std::thread::sleep(Duration::from_nanos(ns as u64));
        futures_lite::future::yield_now().await;
    }
}

fn probe(listener: TcpListener, asked: mpsc::Sender<(u8, u32)>) {
    let boot = Instant::now();
    let clock = || boot.elapsed().as_micros() as u64 + 5_000_000;
    let mut ring = UartRing::<8>::new();
    let (mut tx, rx) = ring.split();
    tx.push(b"hello from the board\r\n", clock(), 87, 0);
    let info = DeviceInfo { flags: 0, tick_hz: 1_000_000, boot_id: 7, uid: [1; 8], name: "tcp probe", firmware: "test" };
    let core = UartCore::new(0, "console", 115_200, 1_000_000, rx);
    let bench = RefCell::new(Bench::new(info, (core,)));
    let (stream, _) = listener.accept().unwrap();
    stream.set_nonblocking(true).unwrap();
    let writer = Socket(stream.try_clone().unwrap());
    let hw = |c: HostCommand<'_>| {
        if let HostCommand::SetBaud { channel, baud } = c {
            let _ = asked.send((channel, baud));
        }
    };
    futures_lite::future::block_on(bbench_net_tcp::serve(&bench, &mut TxBuffer::<8192>::new(), Socket(stream), writer, Delay, clock, hw));
}

#[test]
fn a_network_probe_introduces_itself_syncs_and_takes_commands() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (asked, answers) = mpsc::channel();
    let device = std::thread::spawn(move || probe(listener, asked));

    let mut e = Engine::new().unwrap();
    let src = e.connect(&format!("tcp://127.0.0.1:{port}")).unwrap();
    let until = |what: &str, ok: &dyn Fn(&bbench_ingest::Session) -> bool| {
        let end = Instant::now() + Duration::from_secs(10);
        while !ok(&e.session.read().unwrap()) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let baud = |s: &bbench_ingest::Session| {
        s.sources[src].streams.first().and_then(|x| if let StreamData::Uart(u) = &x.data { Some(u.baud) } else { None })
    };
    until("HELLO", &|s| s.sources.get(src).is_some_and(|x| x.name == "tcp probe"));
    until("clock sync", &|s| matches!(s.sources[src].clock.quality(), Quality::Synced { .. }));
    until("the console line", &|s| matches!(&s.sources[src].streams[0].data, StreamData::Uart(u) if u.lines.len() == 1));

    e.set_baud(src, 0, 921_600);
    assert_eq!(answers.recv_timeout(Duration::from_secs(5)), Ok((0, 921_600)));
    until("the new baud rate in HELLO", &|s| baud(s) == Some(921_600));

    // Hanging up ends the pump, so the probe can accept the next host.
    e.disconnect(src);
    drop(e);
    let end = Instant::now() + Duration::from_secs(5);
    while !device.is_finished() {
        assert!(Instant::now() < end, "the probe still thinks it is connected");
        std::thread::sleep(Duration::from_millis(10));
    }
    device.join().unwrap();
}
