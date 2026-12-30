//! Links: byte pipes to probes, chosen by URI.
//!
//! | URI | what |
//! |---|---|
//! | `serial:///dev/cu.usbmodem1`, `serial://COM5` | BaudBench probe on USB-CDC |
//! | `tcp://probe.local:7373`, `udp://192.168.1.9:7373` | BaudBench probe on the network |
//! | `uart:///dev/ttyUSB0?baud=115200&name=console` | any plain USB-UART adapter, host timestamped |
//! | `sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA` | logic analyzer through the sidecar process |
//! | `digilent://0?rate=100000&ch1=VDD&ch2=VIO` | WaveForms device through the optional plugin |
//! | `sim://brownout-bootloop` | virtual board running the real firmware cores |

use crate::sim::{Role, SimProbe};
use bbench_protocol::{
    plugin::{PLUGIN_ABI, PluginApi},
    *,
};
use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_void},
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs, UdpSocket},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    time::{Duration, Instant},
};

pub trait Link: Send {
    /// Wait briefly for data. `Ok(0)` means nothing yet; an error means the link is gone.
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// Long enough to idle cheaply, short enough that queued commands go out promptly.
const POLL: Duration = Duration::from_millis(5);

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
    Ok(match u.scheme.as_str() {
        "serial" => Box::new(Serial(open_port(&u.target, 115_200)?)),
        "uart" => Box::new(PlainUart::open(&u, t0)?),
        "tcp" => Box::new(Tcp::open(&u.target)?),
        "udp" => Box::new(Udp::open(&u.target)?),
        "sim" => Box::new(Sim::open(&u, t0)?),
        "sigrok" => Box::new(Sidecar::spawn(uri)?),
        "digilent" => Box::new(Plugin::load("bbench_probe_digilent", uri)?),
        s => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("unknown scheme {s}://"))),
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
    p.write_data_terminal_ready(true)?;
    Ok(p)
}

fn quiet(r: io::Result<usize>) -> io::Result<usize> {
    match r {
        Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(0),
        r => r,
    }
}
fn closed() -> io::Error {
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
fn chunk_time(now: u64, last: u64, bytes: usize, baud: u32) -> (u64, u64) {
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
        let probe = SimProbe::new(&u.target, role, u.number("seed", 1)?, 3600.0)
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

/// Folders searched for sidecars and plugins: next to the executable, then `BBENCH_PLUGIN_DIR`.
fn helper_path(file: &str) -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let mut dirs: Vec<PathBuf> = std::env::var_os("BBENCH_PLUGIN_DIR").map(PathBuf::from).into_iter().collect();
    dirs.extend(exe.ancestors().skip(1).take(2).map(PathBuf::from));
    dirs.iter().map(|d| d.join(file)).find(|p| p.is_file()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, format!("{file} is not installed next to BaudBench or in BBENCH_PLUGIN_DIR"))
    })
}

/// A probe implemented as a separate process speaking the wire protocol on stdio.
/// A crash or a licence stays on its side of the pipe.
struct Sidecar {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: crossbeam_channel::Receiver<Vec<u8>>,
    held: Vec<u8>,
}
impl Sidecar {
    fn spawn(uri: &str) -> io::Result<Self> {
        let path = helper_path(&format!("bbench-probe-sigrok{}", std::env::consts::EXE_SUFFIX))?;
        let mut child = Command::new(path).arg(uri).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = crossbeam_channel::bounded(1024);
        std::thread::spawn(move || {
            let mut buf = vec![0; 16 * 1024];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        Ok(Self { stdin: child.stdin.take(), child, rx, held: vec![] })
    }
}
impl Link for Sidecar {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.held.is_empty() {
            match self.rx.recv_timeout(POLL) {
                Ok(b) => self.held = b,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => return Ok(0),
                Err(_) => {
                    let status = self.child.wait()?;
                    return Err(io::Error::other(format!("sigrok sidecar stopped ({status}); its message is in the application log")));
                }
            }
        }
        let n = self.held.len().min(buf.len());
        buf[..n].copy_from_slice(&self.held[..n]);
        self.held.drain(..n);
        Ok(n)
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        let s = self.stdin.as_mut().unwrap();
        s.write_all(b)?;
        s.flush()
    }
}
impl Drop for Sidecar {
    fn drop(&mut self) {
        // End of input asks it to release the USB device; insist after a moment.
        self.stdin = None;
        for _ in 0..50 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Plugin {
    api: &'static PluginApi,
    handle: *mut c_void,
}
// SAFETY: the ABI requires handles to be usable from any one thread at a time.
unsafe impl Send for Plugin {}

impl Plugin {
    fn load(stem: &str, uri: &str) -> io::Result<Self> {
        let path = helper_path(&libloading::library_filename(stem).to_string_lossy())?;
        // SAFETY: only files from our own install or an explicit user setting are loaded.
        // The library is leaked, so the returned table lives for the rest of the process.
        let api = unsafe {
            let lib = Box::leak(Box::new(libloading::Library::new(&path).map_err(io::Error::other)?));
            let f: libloading::Symbol<unsafe extern "C" fn() -> *const PluginApi> =
                lib.get(b"bbench_plugin_v1").map_err(io::Error::other)?;
            f().as_ref().filter(|a| a.abi == PLUGIN_ABI)
        }
        .ok_or_else(|| io::Error::other(format!("{} was built for another BaudBench version", path.display())))?;
        let curi = CString::new(uri)?;
        let mut err = [0 as c_char; 256];
        // SAFETY: arguments follow the contract documented on `PluginApi`.
        let handle = unsafe { (api.open)(curi.as_ptr(), err.as_mut_ptr(), err.len()) };
        if handle.is_null() {
            err[255] = 0;
            // SAFETY: the buffer is terminated above.
            let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            return Err(io::Error::other(msg));
        }
        Ok(Self { api, handle })
    }
}
impl Link for Plugin {
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the handle is live until drop; the buffer is ours.
        usize::try_from(unsafe { (self.api.read)(self.handle, buf.as_mut_ptr(), buf.len()) }).map_err(|_| closed())
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        // SAFETY: as above.
        let n = unsafe { (self.api.write)(self.handle, b.as_ptr(), b.len()) };
        if n < 0 { Err(closed()) } else { Ok(()) }
    }
}
impl Drop for Plugin {
    fn drop(&mut self) {
        // SAFETY: called exactly once.
        unsafe { (self.api.close)(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_chunks_stay_in_order() {
        // 10 bytes at 115200 take 868 us.
        assert_eq!(chunk_time(5_000_000, 0, 10, 115_200), (5_000_000 - 868_055, 868_055));
        assert_eq!(chunk_time(5_100_000, 5_000_000, 10, 115_200), (5_000_000, 100_000));
    }
}
