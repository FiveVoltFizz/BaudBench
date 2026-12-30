//! Turns any libsigrok logic analyzer into a BaudBench probe on stdin/stdout.
//!
//! libsigrok is GPL and loads vendor firmware, so it runs in `sigrok-cli`, two
//! processes away from the desktop app. This worker reads its raw sample stream,
//! finds edges and frames them with the same cores that run on microcontrollers.
//!
//! `bbench-probe-sigrok 'sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA'`

use bbench_core_gpio::{EdgeRing, GpioCore};
use bbench_core_proto::{Bench, TxBuffer, protocol::DeviceInfo};
use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
};

struct Config {
    driver: String,
    rate: u32,
    /// Net name per bit. Unnamed bits below the highest channel keep `Dn`.
    lines: Vec<String>,
    channels: Vec<usize>,
}

fn parse(uri: &str) -> Result<Config, String> {
    let rest = uri.strip_prefix("sigrok://").ok_or("the URI must start with sigrok://")?;
    let (driver, query) = rest.split_once('?').unwrap_or((rest, ""));
    if driver.is_empty() || driver.starts_with('-') {
        return Err("name a driver, for example sigrok://fx2lafw".into());
    }
    let mut c = Config { driver: driver.into(), rate: 1_000_000, lines: vec![], channels: vec![] };
    let mut spec = "D0,D1,D2,D3,D4,D5,D6,D7";
    for (k, v) in query.split('&').filter_map(|p| p.split_once('=')) {
        match k {
            "rate" => c.rate = v.parse().ok().filter(|r| *r > 0).ok_or(format!("rate={v} is not a sample rate in Hz"))?,
            "channels" => spec = v,
            _ => return Err(format!("unknown option {k}")),
        }
    }
    for item in spec.split(',') {
        let (ch, name) = item.split_once('=').unwrap_or((item, item));
        let n: usize =
            ch.strip_prefix('D').and_then(|n| n.parse().ok()).filter(|n| *n < 16).ok_or(format!("{ch} is not a channel D0..D15"))?;
        while c.lines.len() <= n {
            c.lines.push(format!("D{}", c.lines.len()));
        }
        c.lines[n] = name.into();
        c.channels.push(n);
    }
    Ok(c)
}

fn main() {
    let uri = std::env::args().nth(1).unwrap_or_default();
    let r = if uri == "--scan" { scan().map_err(|e| e.to_string()) } else { parse(&uri).and_then(|c| run(c).map_err(|e| e.to_string())) };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn sigrok_cli() -> String {
    std::env::var("SIGROK_CLI").unwrap_or_else(|_| "sigrok-cli".into())
}
fn missing(exe: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("could not start {exe}: {e}. Install sigrok-cli or set SIGROK_CLI"))
}

/// Each device is a line such as `fx2lafw:conn=1.5 - Saleae Logic with 8 channels: D0 D1`.
fn scan() -> io::Result<()> {
    let exe = sigrok_cli();
    let out = Command::new(&exe).arg("--scan").stdin(Stdio::null()).stderr(Stdio::inherit()).output().map_err(|e| missing(&exe, e))?;
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    for l in String::from_utf8_lossy(&out.stdout).lines() {
        // The demo device invents its signals, which has no place in a search for hardware.
        if let Some((target, label)) = l.split_once(" - ").filter(|d| d.0 != "demo") {
            let label = label.split(" with ").next().unwrap_or(label);
            println!("{{\"target\":{},\"label\":{}}}", quote(target.trim()), quote(label.trim()));
        }
    }
    Ok(())
}

fn run(c: Config) -> io::Result<()> {
    let exe = sigrok_cli();
    let list = c.channels.iter().map(|n| format!("D{n}")).collect::<Vec<_>>().join(",");
    let mut child = Command::new(&exe)
        .args(["-d", &c.driver, "-c", &format!("samplerate={}", c.rate), "-C", &list, "--continuous", "-O", "binary"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| missing(&exe, e))?;
    let mut samples = child.stdout.take().unwrap();

    // Commands arrive on stdin; its end means the app is done with us.
    let (tx, commands) = mpsc::channel::<Option<Vec<u8>>>();
    std::thread::spawn(move || {
        let mut b = [0; 512];
        while let Ok(n @ 1..) = io::stdin().read(&mut b) {
            if tx.send(Some(b[..n].to_vec())).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });

    let names: &'static [&'static str] = c.lines.iter().map(|s| &*s.clone().leak()).collect::<Vec<_>>().leak();
    let ring = Box::leak(Box::new(EdgeRing::<{ 1 << 16 }>::new()));
    let (mut edges, rx) = ring.split();
    // Ticks are sample numbers, so spacing is as exact as the analyzer's crystal.
    let info = DeviceInfo {
        flags: 0,
        tick_hz: c.rate,
        boot_id: std::process::id(),
        uid: *b"SIGROK\0\0",
        name: format!("{} logic analyzer", c.driver).leak(),
        firmware: "libsigrok",
    };
    let mut bench = Bench::new(info, (GpioCore::new(0, "logic", names, c.rate, 0, rx),));
    let mut out = Box::new(TxBuffer::<{ 1 << 18 }>::new());
    let mut stdout = io::stdout().lock();

    let unit = c.lines.len().div_ceil(8);
    let mask = c.channels.iter().fold(0u32, |m, n| m | 1 << n);
    let mut buf = vec![0u8; 1 << 15];
    let (mut have, mut index, mut last) = (0, 0u64, None);
    let status = loop {
        let n = samples.read(&mut buf[have..])?;
        if n == 0 {
            break child.wait()?;
        }
        have += n;
        let whole = have / unit * unit;
        for s in buf[..whole].chunks_exact(unit) {
            let v = s.iter().rev().fold(0u32, |v, b| v << 8 | *b as u32) & mask;
            if last != Some(v) {
                edges.push(index, v);
                last = Some(v);
            }
            index += 1;
        }
        buf.copy_within(whole..have, 0);
        have -= whole;
        loop {
            match commands.try_recv() {
                Ok(Some(c)) => bench.on_rx(&c, index, |_| {}),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(());
                }
                Err(_) => break,
            }
        }
        out.clear();
        bench.poll(|| index, &mut *out);
        stdout.write_all(out.as_slice())?;
        stdout.flush()?;
    };
    Err(io::Error::other(format!("sigrok-cli stopped ({status}). At high rates this usually means USB could not keep up")))
}
