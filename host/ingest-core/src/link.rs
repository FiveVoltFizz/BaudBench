//! Links: byte pipes to probes, chosen by URI.
//!
//! | URI | what |
//! |---|---|
//! | `serial:///dev/cu.usbmodem1`, `serial://COM5` | BaudBench probe on USB. Behind a UART adapter, `?baud=` sets the speed, which is otherwise found by trying |
//! | `tcp://probe.local:7373`, `udp://192.168.1.9:7373` | BaudBench probe on the network |
//! | `uart:///dev/ttyUSB0?baud=115200&name=console` | any plain USB-UART adapter, host timestamped |
//! | `sim://brownout-bootloop` | virtual board running the real firmware cores. `?wifi` adds a pretend radio |
//! | anything else, such as `sigrok://fx2lafw` | a [`plugin`](crate::plugin) |
//!
//! With `speaks=lines`, the first two take JSON [`lines`](crate::lines) instead of frames.

use crate::{
    lines::Lines,
    sim::{Role, SimProbe},
};
use bbench_protocol::*;
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

pub trait Link: Send {
    /// Wait briefly for data. `Ok(0)` means nothing yet; an error means the link is gone.
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// Long enough to idle cheaply, short enough that queued commands go out promptly.
pub(crate) const POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Debug, PartialEq)]
pub struct Uri {
    pub scheme: String,
    pub target: String,
    pub query: HashMap<String, String>,
}
impl Uri {
    pub fn parse(s: &str) -> io::Result<Self> {
        let bad = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
        let (scheme, rest) =
            s.trim().split_once("://").ok_or_else(|| bad(format!("{s:?} is not a URI like serial:///dev/cu.usbmodem1")))?;
        let (target, q) = rest.split_once('?').unwrap_or((rest, ""));
        let query = q.split('&').filter(|p| !p.is_empty()).map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (k.to_owned(), v.to_owned())
        });
        Ok(Self { scheme: scheme.to_ascii_lowercase(), target: target.to_owned(), query: query.collect() })
    }
    fn number<T: std::str::FromStr>(&self, key: &str, default: T) -> io::Result<T> {
        match self.query.get(key) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("{key}={v} is not a valid number"))),
        }
    }
}

pub fn open(uri: &str, t0: Instant) -> io::Result<Box<dyn Link>> {
    let u = Uri::parse(uri)?;
    let lines = match u.query.get("speaks").map(String::as_str) {
        None | Some("frames") => false,
        Some("lines") => true,
        Some(s) => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("speaks={s} is neither lines nor frames"))),
    };
    Ok(match u.scheme.as_str() {
        "serial" if lines => Box::new(Lines::new(Serial(open_port(&u.target, u.number("baud", 115_200)?)?), t0, true)),
        "tcp" if lines => Box::new(Lines::new(Tcp::open(&u.target)?, t0, true)),
        "udp" if lines => Box::new(Lines::new(Udp::open(&u.target)?, t0, true)),
        "serial" if u.query.contains_key("baud") => Box::new(Serial(open_port(&u.target, u.number("baud", 115_200)?)?)),
        "serial" => Box::new(AnySpeed::new(open_port(&u.target, SPEEDS[0])?)),
        "uart" => Box::new(PlainUart::open(&u, t0)?),
        "tcp" => Box::new(Tcp::open(&u.target)?),
        "udp" => Box::new(Udp::open(&u.target)?),
        "sim" => Box::new(Sim::open(&u, t0)?),
        s => return crate::plugin::open(s, uri, t0),
    })
}

/// Serial ports worth offering, USB first.
pub fn serial_ports() -> Vec<(String, String)> {
    let mut v: Vec<_> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        // macOS lists each port twice; the tty.* twin blocks waiting for carrier.
        .filter(|p| !p.port_name.starts_with("/dev/tty."))
        .map(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(i) => {
                (p.port_name, i.product.unwrap_or_else(|| format!("USB {:04x}:{:04x}", i.vid, i.pid)))
            }
            _ => (p.port_name, String::new()),
        })
        .collect();
    v.sort_by_key(|p| p.1.is_empty());
    v
}

fn open_port(path: &str, baud: u32) -> io::Result<Box<dyn serialport::SerialPort>> {
    let mut p = serialport::new(path, baud).timeout(POLL).open().map_err(io::Error::from)?;
    if !espressif(path) {
        p.write_data_terminal_ready(true)?;
    }
    Ok(p)
}

/// Espressif's built-in USB port reads DTR without RTS as "start the bootloader
/// next time", so a probe that restarts to join a network would not come back.
/// It needs neither line to talk.
fn espressif(path: &str) -> bool {
    let is = |p: &serialport::SerialPortInfo| matches!(&p.port_type, serialport::SerialPortType::UsbPort(u) if u.vid == 0x303A);
    serialport::available_ports().is_ok_and(|v| v.iter().any(|p| p.port_name == path && is(p)))
}

fn quiet(r: io::Result<usize>) -> io::Result<usize> {
    match r {
        Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(0),
        r => r,
    }
}
pub(crate) fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "closed by the other side")
}

struct Serial(Box<dyn serialport::SerialPort>);
impl Link for Serial {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        quiet(self.0.read(buf))
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        self.0.write_all(b)
    }
}

/// What BaudBench firmware uses behind a UART adapter: 115200 for the Arduino library,
/// 500000 for the Mega, 921600 for the ESP32-S3 and 2000000 for the TC375. A port of the
/// chip's own takes any.
const SPEEDS: [u32; 4] = [115_200, 500_000, 921_600, 2_000_000];
/// Several clock requests go out in this time, and each one should be answered.
const PATIENCE: Duration = Duration::from_millis(1200);

/// A port that tries one speed after the other until a whole frame arrives.
struct AnySpeed<P = Box<dyn serialport::SerialPort>> {
    port: P,
    speed: usize,
    since: Instant,
    found: bool,
    /// Read, but not handed on: the start of what may be the first good frame.
    held: Vec<u8>,
}
impl<P> AnySpeed<P> {
    fn new(port: P) -> Self {
        Self { port, speed: 0, since: Instant::now(), found: false, held: vec![] }
    }
    /// Drop what does not decode from the front of `held`. Noise read at the wrong speed
    /// is not damage worth counting.
    fn search(&mut self) {
        while let Some(end) = self.held.iter().position(|b| *b == 0) {
            Deframer::new().feed(&self.held[..=end], |f| self.found |= f.is_ok());
            if self.found {
                return;
            }
            self.held.drain(..=end);
        }
        if self.held.len() > MAX_WIRE {
            self.held.clear();
        }
    }
}
trait Speed: Read + Write + Send {
    fn set(&mut self, baud: u32) -> io::Result<()>;
}
impl Speed for Box<dyn serialport::SerialPort> {
    fn set(&mut self, baud: u32) -> io::Result<()> {
        self.set_baud_rate(baud)?;
        Ok(self.clear(serialport::ClearBuffer::Input)?)
    }
}
impl<P: Speed> Link for AnySpeed<P> {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.found {
            let n = quiet(self.port.read(buf))?;
            self.held.extend_from_slice(&buf[..n]);
            self.search();
        }
        if self.found && !self.held.is_empty() {
            let n = self.held.len().min(buf.len());
            buf[..n].copy_from_slice(&self.held[..n]);
            self.held.drain(..n);
            return Ok(n);
        }
        if self.found {
            return quiet(self.port.read(buf));
        }
        if self.since.elapsed() > PATIENCE {
            self.speed = (self.speed + 1) % SPEEDS.len();
            self.port.set(SPEEDS[self.speed])?;
            self.held.clear();
            self.since = Instant::now();
        }
        Ok(0)
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        self.port.write_all(b)
    }
}

struct Tcp(TcpStream);
impl Tcp {
    fn open(target: &str) -> io::Result<Self> {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "address did not resolve");
        for a in target.to_socket_addrs()? {
            match TcpStream::connect_timeout(&a, Duration::from_secs(3)) {
                Ok(s) => {
                    s.set_nodelay(true)?;
                    s.set_read_timeout(Some(POLL))?;
                    return Ok(Self(s));
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}
impl Link for Tcp {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            Ok(0) => Err(closed()),
            r => quiet(r),
        }
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        self.0.write_all(b)
    }
}

/// Whole frames per datagram; a lost datagram shows up as a sequence gap.
struct Udp(UdpSocket);
impl Udp {
    fn open(target: &str) -> io::Result<Self> {
        let peer = target.to_socket_addrs()?.next().ok_or(io::ErrorKind::NotFound)?;
        let s = UdpSocket::bind(if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        s.connect(peer)?;
        s.set_read_timeout(Some(POLL))?;
        Ok(Self(s))
    }
}
impl Link for Udp {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        quiet(self.0.recv(buf))
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        self.0.send(b).map(drop)
    }
}

/// Wraps a dumb serial adapter as a one-stream probe that uses the host clock.
struct PlainUart {
    port: Box<dyn serialport::SerialPort>,
    /// Last part of the port's path.
    device: String,
    name: String,
    baud: u32,
    t0: Instant,
    boot_id: u32,
    seq: u16,
    /// End of the previous chunk.
    last: u64,
    out: Vec<u8>,
    rx: Deframer,
}
/// When a chunk that arrived at `now` started, and how long it took. Buffered text
/// comes in faster than the wire carried it, and must not reach back past the chunk
/// before it, or lines would sort out of order.
pub(crate) fn chunk_time(now: u64, last: u64, bytes: usize, baud: u32) -> (u64, u64) {
    let span = bytes as u64 * 10_000_000_000 / baud.max(1) as u64;
    let start = now.saturating_sub(span).max(last).min(now);
    (start, now - start)
}
impl PlainUart {
    fn open(u: &Uri, t0: Instant) -> io::Result<Self> {
        let baud = u.number("baud", 115_200)?;
        let mut s = Self {
            port: open_port(&u.target, baud)?,
            device: u.target.rsplit('/').next().unwrap_or(&u.target).to_owned(),
            name: u.query.get("name").cloned().unwrap_or_else(|| "console".into()),
            baud,
            t0,
            boot_id: t0.elapsed().subsec_nanos(),
            seq: 0,
            last: 0,
            out: vec![],
            rx: Deframer::new(),
        };
        s.hello();
        Ok(s)
    }
    fn emit(&mut self, ty: FrameType, ticks: u64, parts: &[&[u8]]) {
        let mut wire = [0; MAX_WIRE];
        if let Ok(n) = encode_frame(FrameHeaderV1::new(ty, 0, 0, self.seq, ticks), parts, &mut wire) {
            self.seq = self.seq.wrapping_add(1);
            self.out.extend_from_slice(&wire[..n]);
        }
    }
    fn hello(&mut self) {
        let info = DeviceInfo {
            flags: device_flags::HOST_CLOCK | device_flags::CAN_TX,
            tick_hz: 1_000_000_000,
            boot_id: self.boot_id,
            uid: [0; 8],
            name: &self.device,
            firmware: "host timestamps",
        };
        let mut buf = [0; MAX_PAYLOAD];
        let mut m = ManifestWriter::new(&mut buf, &info);
        m.uart(0, &self.name, self.baud);
        if let Some(n) = m.finish() {
            let now = self.t0.elapsed().as_nanos() as u64;
            self.emit(FrameType::Hello, now, &[&buf[..n]]);
        }
    }
}
impl Link for PlainUart {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.out.is_empty() {
            let mut raw = [0; 512];
            let n = quiet(self.port.read(&mut raw))?;
            if n > 0 {
                let now = self.t0.elapsed().as_nanos() as u64;
                let (start, span) = chunk_time(now, self.last, n, self.baud);
                self.last = now;
                self.emit(FrameType::Uart, start, &[&(span as u32).to_le_bytes(), &raw[..n]]);
            }
        }
        let n = self.out.len().min(buf.len());
        buf[..n].copy_from_slice(&self.out[..n]);
        self.out.drain(..n);
        Ok(n)
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        let Self { rx, port, baud, .. } = self;
        let (mut r, before) = (Ok(()), *baud);
        rx.feed(b, |f| match f.ok().and_then(|f| f.decode()) {
            Some(Payload::UartWrite(d)) => r = port.write_all(d),
            Some(Payload::UartConfig { baud: b }) => {
                r = port.set_baud_rate(b).map_err(Into::into);
                *baud = b;
            }
            _ => {}
        });
        if *baud != before && r.is_ok() {
            // Announce the new speed, so the session shows what the port runs at.
            self.hello();
        }
        r
    }
}

struct Sim {
    probe: SimProbe,
    t0: Instant,
    start: Duration,
    out: Vec<u8>,
}
impl Sim {
    fn open(u: &Uri, t0: Instant) -> io::Result<Self> {
        let role = if u.query.get("probe").is_some_and(|p| p == "logic") { Role::Logic } else { Role::Board };
        let new = if u.query.contains_key("wifi") { SimProbe::networked } else { SimProbe::new };
        let probe = new(&u.target, role, u.number("seed", 1)?, 3600.0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no simulation called {:?}", u.target)))?;
        // Probes attached within the same few seconds watch the same board.
        let start = Duration::from_secs(t0.elapsed().as_secs() / 4 * 4);
        Ok(Self { probe, t0, start, out: vec![] })
    }
    fn board_time(&self) -> i64 {
        self.t0.elapsed().saturating_sub(self.start).as_nanos() as i64
    }
}
impl Link for Sim {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.out.is_empty() {
            std::thread::sleep(Duration::from_millis(2));
            let t = self.board_time();
            // Catch up in small steps, or the capture rings would overflow.
            while self.probe.now() < t {
                let to = (self.probe.now() + 4_000_000).min(t);
                let b = self.probe.advance(to);
                self.out.extend(b);
            }
        }
        let n = self.out.len().min(buf.len());
        buf[..n].copy_from_slice(&self.out[..n]);
        self.out.drain(..n);
        Ok(n)
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        let t = self.board_time();
        self.probe.receive(b, t);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends a cut-off frame, then whole ones, all readable at one speed only.
    struct Port {
        baud: u32,
        sends: Vec<u8>,
    }
    impl Read for Port {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(Duration::from_millis(1));
            let n = self.sends.len().min(50);
            if self.baud != 500_000 {
                buf[..n].copy_from_slice(&[0x5A; 50][..n]);
                buf[n - 1] = 0;
                return Ok(n);
            }
            buf[..n].copy_from_slice(&self.sends[..n]);
            self.sends.drain(..n);
            Ok(n)
        }
    }
    impl Write for Port {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Speed for Port {
        fn set(&mut self, baud: u32) -> io::Result<()> {
            self.baud = baud;
            Ok(())
        }
    }

    #[test]
    fn the_speed_of_a_port_is_found_and_nothing_bad_gets_through() {
        let mut sends = vec![];
        for i in 0..5u8 {
            let mut wire = [0; MAX_WIRE];
            let n = encode_frame(FrameHeaderV1::new(FrameType::Log, 0, 0, i as u16, 0), &[&[3], &[b'a' + i; 60]], &mut wire).unwrap();
            sends.extend_from_slice(&wire[if i == 0 { 20 } else { 0 }..n]);
        }
        let mut l = AnySpeed::new(Port { baud: 115_200, sends });
        let (mut rx, mut buf, mut seen) = (Deframer::new(), [0; 64], vec![]);
        let start = Instant::now();
        while seen.len() < 4 && start.elapsed() < Duration::from_secs(5) {
            let n = l.recv(&mut buf).unwrap();
            rx.feed(&buf[..n], |f| seen.push(f.expect("only whole frames").header.seq));
        }
        assert_eq!(seen, [1, 2, 3, 4]);
        assert_eq!(l.port.baud, 500_000);
    }

    #[test]
    fn buffered_chunks_stay_in_order() {
        // 10 bytes at 115200 take 868 us.
        assert_eq!(chunk_time(5_000_000, 0, 10, 115_200), (5_000_000 - 868_055, 868_055));
        assert_eq!(chunk_time(5_100_000, 5_000_000, 10, 115_200), (5_000_000, 100_000));
    }
}
