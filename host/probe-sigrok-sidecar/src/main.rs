//! Turns any libsigrok logic analyzer into a BaudBench probe on stdin/stdout.
//!
//! libsigrok is GPL and loads vendor firmware, so it runs in `sigrok-cli`, two
//! processes away from the desktop app. This worker reads its raw sample stream,
//! finds edges and frames them with the same cores that run on microcontrollers.
//!
//! `bbench-probe-sigrok 'sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA'`
//!
//! `fx2://` is the same for the common 24 MHz 8-channel analyzers, whose limits are known,
//! and `la1010://` for the Kingst LA1010.

mod kingst;

use bbench_core_gpio::{EdgeRing, GpioCore};
use bbench_core_proto::{
    Bench, TxBuffer,
    protocol::{
        Deframer, DeviceInfo, Payload,
        host::{Address, SampleEdges, channels, hertz, rate_text},
    },
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    time::{Duration, Instant},
};

/// What the FX2's sample clock can be divided down to.
const FX2_RATES: [u32; 16] = [
    20_000, 25_000, 50_000, 100_000, 200_000, 250_000, 500_000, 1_000_000, 2_000_000, 3_000_000, 4_000_000, 6_000_000, 8_000_000,
    12_000_000, 16_000_000, 24_000_000,
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Any,
    Fx2,
    Kingst,
}
impl Kind {
    /// What the driver calls its channels.
    fn prefix(self) -> &'static str {
        if self == Kind::Kingst { "CH" } else { "D" }
    }
}

#[derive(Debug, PartialEq)]
struct Config {
    kind: Kind,
    driver: String,
    title: String,
    rate: u32,
    /// Channel number and net name, in channel order.
    channels: Vec<(usize, String)>,
    /// Volts, where it can be set.
    threshold: Option<&'static str>,
    /// Where the vendor's firmware files are, if not where sigrok looks.
    firmware: Option<PathBuf>,
}

/// `1.5`: bus and address.
fn usb_address(at: &str) -> bool {
    at.split_once('.').is_some_and(|(b, a)| b.parse::<u8>().is_ok() && a.parse::<u8>().is_ok())
}

fn parse(uri: &str) -> Result<Config, String> {
    let a = Address::parse(uri)?;
    let (scheme, target) = (a.scheme.as_str(), a.target.as_str());
    let kind = match scheme {
        "fx2" => Kind::Fx2,
        "la1010" => Kind::Kingst,
        _ => Kind::Any,
    };
    let (driver, title) = match (scheme, target) {
        ("fx2", "") => ("fx2lafw".into(), "Logic analyzer".into()),
        ("fx2", at) if usb_address(at) => (format!("fx2lafw:conn={at}"), format!("Logic analyzer {at}")),
        ("la1010", "") => (kingst::DRIVER.into(), "LA1010".into()),
        ("la1010", at) if usb_address(at) => (format!("{}:conn={at}", kingst::DRIVER), format!("LA1010 {at}")),
        ("fx2" | "la1010", at) => return Err(format!("{at} is not a USB address such as 1.5. Leave it empty to use the first analyzer")),
        ("sigrok", d) if d.is_empty() || d.starts_with('-') => return Err("name a driver, for example sigrok://fx2lafw".into()),
        // Its samples and channel names differ from what this worker expects of other drivers.
        ("sigrok", d) if d.starts_with(kingst::DRIVER) => return Err("use la1010:// for the Kingst LA1010".into()),
        ("sigrok", d) => (d.into(), format!("{d} logic analyzer")),
        _ => return Err(format!("{scheme}:// is not one of sigrok://, fx2:// and la1010://")),
    };
    let (rate, usual, count) = match kind {
        Kind::Any => (1_000_000, 8, 16),
        Kind::Fx2 => (4_000_000, 8, 8),
        Kind::Kingst => (10_000_000, kingst::CHANNELS, kingst::CHANNELS),
    };
    let threshold = (kind == Kind::Kingst).then_some("1.4");
    let mut c = Config { kind, driver, title, rate, channels: vec![], threshold, firmware: None };
    let prefix = kind.prefix();
    let mut spec = (0..usual).map(|n| format!("{prefix}{n}")).collect::<Vec<_>>().join(",");
    for (k, v) in a.options {
        match k.as_str() {
            "rate" => c.rate = hertz(&v).ok_or(format!("rate={v} is not a sample rate, such as 4MHz"))?,
            "channels" => spec = v,
            "threshold" if kind == Kind::Kingst => c.threshold = Some(kingst::level(&v)?),
            "firmware" if kind == Kind::Kingst => c.firmware = Some(kingst::firmware_folder(&v)?),
            _ => return Err(format!("unknown option {k}")),
        }
    }
    if kind == Kind::Fx2 && !FX2_RATES.contains(&c.rate) {
        let near = FX2_RATES.into_iter().min_by_key(|r| r.abs_diff(c.rate)).unwrap();
        return Err(format!("the analyzer cannot sample at {}. The nearest rate is {}", rate_text(c.rate), rate_text(near)));
    }
    c.channels = channels(&spec, |ch| {
        let digits = ch.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|p| &ch[p.len()..]);
        let n = digits.and_then(|n| n.parse().ok()).filter(|n| *n < count);
        n.ok_or(format!("{ch} is not a channel from {prefix}0 to {prefix}{}", count - 1))
    })?;
    if kind == Kind::Kingst {
        kingst::check_rate(c.rate, c.channels.len())?;
    }
    Ok(c)
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let r = match args.last().map_or("", String::as_str) {
        "--scan" => {
            let kind = match args[0].as_str() {
                "--fx2" => Kind::Fx2,
                "--la1010" => Kind::Kingst,
                _ => Kind::Any,
            };
            scan(kind).map_err(|e| e.to_string())
        }
        uri => parse(uri).and_then(|c| run(c).map_err(|e| e.to_string())),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn sigrok_cli() -> String {
    std::env::var("SIGROK_CLI").unwrap_or_else(|_| {
        // Where installers put it without telling programs started from the desktop.
        let usual: &[&str] = if cfg!(windows) {
            &[r"C:\Program Files\sigrok\sigrok-cli\sigrok-cli.exe", r"C:\Program Files (x86)\sigrok\sigrok-cli\sigrok-cli.exe"]
        } else {
            &["/opt/homebrew/bin/sigrok-cli", "/usr/local/bin/sigrok-cli"]
        };
        usual.iter().find(|p| std::path::Path::new(p).is_file()).unwrap_or(&"sigrok-cli").to_string()
    })
}
fn missing(exe: &str, kind: Kind, e: io::Error) -> io::Error {
    let how = match (kind, cfg!(target_os = "macos")) {
        (Kind::Kingst, true) => "Run: brew install --HEAD libsigrok sigrok-cli",
        (Kind::Kingst, false) => "Install a nightly build of sigrok-cli from sigrok.org",
        (_, true) => "Run: brew install sigrok-cli",
        (_, false) => "Install sigrok-cli",
    };
    io::Error::new(e.kind(), format!("could not start {exe}: {e}. {how}, or set SIGROK_CLI to where it is"))
}

/// Each device is a line such as `fx2lafw:conn=1.5 - Saleae Logic with 8 channels: D0 D1`.
fn scan(kind: Kind) -> io::Result<()> {
    let exe = sigrok_cli();
    // Naming the driver leaves serial ports and other instruments alone.
    let driver = match kind {
        Kind::Any => None,
        Kind::Fx2 => Some("fx2lafw"),
        Kind::Kingst => Some(kingst::DRIVER),
    };
    let list = || -> io::Result<Vec<(String, String)>> {
        let mut c = Command::new(&exe);
        if let Some(d) = driver {
            c.args(["-d", d]);
        }
        let out = c.arg("--scan").stdin(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| missing(&exe, kind, e))?;
        io::stderr().write_all(&out.stderr)?;
        let text = String::from_utf8_lossy(&out.stdout);
        let devices = text.lines().filter_map(|l| l.split_once(" - "));
        if kind == Kind::Kingst && devices.clone().next().is_none() {
            // sigrok-cli finds nothing if it could not start the analyzer, and does not call that a failure.
            let said: Vec<_> = String::from_utf8_lossy(&out.stderr).lines().map(str::to_owned).collect();
            if !said.is_empty() {
                return Err(io::Error::other(failure(&said, 0.0, kind)));
            }
        }
        Ok(devices.map(|(t, l)| (t.trim().into(), l.split(" with ").next().unwrap_or(l).trim().into())).collect())
    };
    let mut found = list()?;
    // An analyzer that was just plugged in got its firmware from this search. It
    // comes back under an address of its own, and until then is listed as 255.
    if found.iter().any(|d| d.0.starts_with("fx2lafw") && d.0.ends_with(".255")) {
        std::thread::sleep(Duration::from_millis(2500));
        found = list()?;
    }
    // The demo device invents its signals, which has no place in a search for hardware.
    found.retain(|d| d.0 != "demo" && (kind != Kind::Kingst || d.1.contains("LA1010")));
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let single = found.len() == 1;
    for (mut target, label) in found {
        if let Some(d) = driver {
            // The address changes with every plugging in, so only use it to tell several apart.
            target = target.strip_prefix(d).and_then(|t| t.strip_prefix(":conn=")).filter(|_| !single).unwrap_or_default().into();
        }
        println!("{{\"target\":{},\"label\":{}}}", quote(&target), quote(&label));
    }
    Ok(())
}

/// Why sigrok-cli ended, from what it printed.
fn reason(said: &[String], seconds: f64, c: &Config) -> String {
    if seconds > 0.0 && !(c.kind == Kind::Kingst && said.iter().any(|l| l.contains("Lost communication"))) {
        return format!(
            "no more samples after {seconds:.1} s at {}. Either the analyzer was unplugged, or USB could not keep up: try a lower rate or a port without a hub",
            rate_text(c.rate)
        );
    }
    failure(said, seconds, c.kind)
}
fn failure(said: &[String], seconds: f64, kind: Kind) -> String {
    if let Some(r) = (kind == Kind::Kingst).then(|| kingst::reason(said, seconds)).flatten() {
        return r;
    }
    let has = |s: &str| said.iter().any(|l| l.contains(s));
    let access = if cfg!(windows) {
        "Give it the WinUSB driver with Zadig"
    } else if cfg!(target_os = "linux") {
        if kind == Kind::Kingst {
            "Add the udev rule from docs/setup.md and plug it in again"
        } else {
            "Install sigrok's udev rules and plug it in again"
        }
    } else {
        "Close other programs that use it and plug it in again"
    };
    if has("Another program") || has("LIBUSB_ERROR_BUSY") {
        let vendor = if kind == Kind::Kingst { "KingstVIS" } else { "Saleae Logic" };
        format!("another program is using the analyzer, such as PulseView or {vendor}")
    } else if has("LIBUSB_ERROR_ACCESS") || has("LIBUSB_ERROR_NOT_SUPPORTED") {
        format!("the system did not allow access to the analyzer. {access}")
    } else if has("Failed to open resource") {
        "sigrok has no firmware for the analyzer. Install the sigrok-firmware-fx2lafw package".into()
    } else if has("Firmware upload failed") || has("renumerate") || has("re-enumerate") {
        format!("the analyzer did not start its firmware. {access}")
    } else if has("No devices found") {
        let driver = if cfg!(target_os = "macos") { String::new() } else { format!(". {access}") };
        format!("no analyzer found. Check that it is plugged in, with a cable that carries data{driver}")
    } else {
        said.last().map_or("sigrok-cli stopped without a sample".into(), |l| format!("sigrok-cli stopped: {l}"))
    }
}

/// `--continuous` ends with a key press, which lets it leave the analyzer idle.
fn stop(child: &Mutex<Child>) {
    // On a line of its own, or the lock would last as long as the block.
    let keys = child.lock().unwrap().stdin.take();
    if let Some(mut keys) = keys {
        let _ = keys.write_all(b"\n");
        for _ in 0..30 {
            if matches!(child.lock().unwrap().try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let _ = child.lock().unwrap().kill();
}

/// Marks a wait for the very first sample, for which the analyzer first loads its firmware.
const FIRST: u64 = 1 << 62;
const NOT_WAITING: u64 = u64::MAX;

fn run(c: Config) -> io::Result<()> {
    let exe = sigrok_cli();
    let list = c.channels.iter().map(|(n, _)| format!("{}{n}", c.kind.prefix())).collect::<Vec<_>>().join(",");
    let mut settings = format!("samplerate={}", c.rate);
    if let Some(v) = c.threshold {
        settings += &format!(":voltage_threshold={v}-{v}"); // the driver wants a range
    }
    let mut command = Command::new(&exe);
    if let Some(dir) = &c.firmware {
        command.env("SIGROK_FIRMWARE_DIR", dir);
    }
    let mut child = command
        .args(["-d", &c.driver, "-c", &settings, "-C", &list, "--continuous", "-O", "binary"])
        // Held open: the end of its input counts as a key press, and stops it.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| missing(&exe, c.kind, e))?;
    let mut samples = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let said = std::thread::spawn(move || {
        let mut said = vec![];
        for l in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
            let l = String::from_utf8_lossy(&l).trim().to_owned();
            if !l.is_empty() && !l.contains("Press any key") {
                eprintln!("{l}");
                said.push(l);
            }
        }
        said
    });

    // Commands arrive on stdin; its end means the app is done with us, whether or
    // not samples still come.
    let child = Arc::new(Mutex::new(child));
    let (tx, commands) = mpsc::channel::<Vec<u8>>();
    let running = child.clone();
    std::thread::spawn(move || {
        let mut b = [0; 512];
        while let Ok(n @ 1..) = io::stdin().read(&mut b) {
            let _ = tx.send(b[..n].to_vec());
        }
        stop(&running);
        std::process::exit(0);
    });

    // A driver that waits forever for a stream that died would leave a quiet, wrong timeline.
    let t0 = Instant::now();
    let millis = move || t0.elapsed().as_millis() as u64;
    let (waiting, silent) = (Arc::new(AtomicU64::new(NOT_WAITING)), Arc::new(AtomicBool::new(false)));
    let mut pace = kingst::Pace::new(&c);
    let patience = kingst::patience(&c);
    if let Some((first, later)) = patience {
        let (waiting, silent, child) = (waiting.clone(), silent.clone(), child.clone());
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let since = waiting.load(Relaxed);
                let limit = if since & FIRST != 0 { first } else { later };
                if since != NOT_WAITING && millis().saturating_sub(since & !FIRST) as f64 > limit * 1e3 {
                    silent.store(true, Relaxed);
                    return stop(&child);
                }
            }
        });
    }

    let names: &'static [&'static str] = c.channels.iter().map(|(_, s)| &*s.clone().leak()).collect::<Vec<_>>().leak();
    let ring = Box::leak(Box::new(EdgeRing::<{ 1 << 16 }>::new()));
    let (mut ring, rx) = ring.split();
    // Ticks are sample numbers, so spacing is as exact as the analyzer's crystal.
    let info = DeviceInfo {
        flags: 0,
        tick_hz: c.rate,
        boot_id: std::process::id(),
        uid: *b"SIGROK\0\0",
        name: c.title.clone().leak(),
        firmware: "libsigrok",
    };
    let doubt = kingst::Doubt::default();
    let mut bench = Bench::new(info, (GpioCore::new(0, "logic", names, c.rate, 0, rx), doubt.clone()));
    let mut out = Box::new(TxBuffer::<{ 1 << 18 }>::new());
    let mut stdout = io::stdout().lock();

    let mut host = Deframer::new();
    // sigrok sends two bytes as soon as one of D8 to D15 is on. For the Kingst it always does.
    let unit = if c.kind == Kind::Kingst { 2 } else { c.channels.last().map_or(1, |c| c.0 / 8 + 1) };
    let mut edges = SampleEdges::new(unit, c.channels.iter().map(|c| c.0));
    let mut buf = vec![0u8; 1 << 15];
    let mut have = 0;
    let mut lost = None;
    while lost.is_none() {
        waiting.store(millis() | if edges.index() == 0 { FIRST } else { 0 }, Relaxed);
        let n = samples.read(&mut buf[have..])?;
        waiting.store(NOT_WAITING, Relaxed);
        if n == 0 {
            break;
        }
        have += n;
        let used = edges.feed(&buf[..have], |t, v| ring.push(t, v));
        buf.copy_within(used..have, 0);
        have -= used;
        lost = pace.as_mut().and_then(|p| p.check(t0.elapsed().as_secs_f64(), edges.index()));
        if let Some((samples, since)) = lost {
            doubt.since(since, samples);
        }
        for c in commands.try_iter() {
            // Clock requests go unanswered. Samples wait in USB buffers for longer than
            // the exchange takes, so an answer would claim an accuracy that is not there.
            host.feed(&c, |f| {
                if matches!(f.ok().and_then(|f| f.decode()), Some(Payload::HelloReq)) {
                    bench.on_connect();
                }
            });
        }
        out.clear();
        bench.poll(|| edges.index(), &mut *out);
        stdout.write_all(out.as_slice())?;
        stdout.flush()?;
    }
    let seconds = edges.index() as f64 / c.rate as f64;
    if lost.is_some() {
        // What comes after a loss may even be on the wrong channels, so start afresh.
        drop(samples);
        stop(&child);
        return Err(io::Error::other(format!(
            "samples were lost at {}, because USB or this computer could not keep up. Try a lower rate, fewer channels or a port without a hub",
            rate_text(c.rate)
        )));
    }
    if silent.load(Relaxed) {
        let when = if seconds > 0.0 { format!("stopped sending after {seconds:.1} s") } else { "sent no samples".into() };
        return Err(io::Error::other(format!("the analyzer {when}. Plug it in again, on a port without a hub")));
    }
    let mut child = child.lock().unwrap();
    if child.stdin.is_none() {
        return Ok(()); // the app asked for it
    }
    child.wait()?;
    Err(io::Error::other(reason(&said.join().unwrap_or_default(), seconds, &c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let c = parse("fx2://?rate=24MHz&channels=D7=CS,D0=R%26D, D1").unwrap();
        assert_eq!((c.driver.as_str(), c.rate), ("fx2lafw", 24_000_000));
        assert_eq!(c.channels, [(0, "R&D".into()), (1, "D1".into()), (7, "CS".into())]);
        let all = parse("fx2://1.5").unwrap();
        assert_eq!((all.driver.as_str(), all.channels.len()), ("fx2lafw:conn=1.5", 8));
        assert_eq!(parse("sigrok://dreamsourcelab-dslogic?channels=D15=X&rate=1000000").unwrap().channels, [(15, "X".into())]);
        let k = parse("la1010://1.5?rate=100MHz&channels=CH15=CLK,ch0=MOSI&threshold=0.9V").unwrap();
        assert_eq!((k.driver.as_str(), k.rate, k.threshold), ("kingst-la2016:conn=1.5", 100_000_000, Some("0.9")));
        assert_eq!(k.channels, [(0, "MOSI".into()), (15, "CLK".into())]);
        assert_eq!(parse("la1010://").unwrap().channels.len(), 16);
        for (uri, want) in [
            ("fx2://?rate=5MHz", "cannot sample at 5 MHz. The nearest rate is 4 MHz"),
            ("fx2://?rate=48M", "nearest rate is 24 MHz"),
            ("fx2://?rate=fast", "not a sample rate"),
            ("fx2://?channels=D8", "from D0 to D7"),
            ("fx2://?channels=D1,D1", "listed twice"),
            ("fx2://?channels=,", "at least one"),
            ("fx2://--help", "not a USB address"),
            ("sigrok://", "name a driver"),
            ("sigrok://kingst-la2016", "use la1010://"),
            ("fx2://?threshold=1.4V", "unknown option threshold"),
            ("la1010://?rate=24MHz", "nearest rate is 20 MHz"),
            ("la1010://?rate=100MHz", "at most 3 channels"),
            ("la1010://?channels=CH16", "from CH0 to CH15"),
            ("la1010://?channels=D0", "from CH0 to CH15"),
            ("la1010://?threshold=3.3V", "not one of 0.4"),
            ("la1010://?firmware=/no/such/folder", "cannot read the firmware folder"),
            ("la1010://LA", "not a USB address"),
        ] {
            let e = parse(uri).unwrap_err();
            assert!(e.contains(want), "{uri}: {e}");
        }
    }

    #[test]
    fn the_app_offers_only_rates_and_channels_that_work() {
        let json = include_str!("../fx2.json");
        let list = json.split("\"choices\": [").nth(1).unwrap().split(']').next().unwrap();
        let rates: Vec<_> = list.split(',').map(|r| hertz(r.trim().trim_matches('"')).unwrap()).collect();
        assert_eq!(rates.len(), 13);
        assert!(rates.iter().all(|r| FX2_RATES.contains(r)), "{rates:?}");
    }

    #[test]
    fn failures_name_what_to_do() {
        let c = parse("fx2://?rate=24MHz").unwrap();
        let r = |l: &str, s| reason(&[l.into()], s, &c);
        assert!(r("cli: No devices found.", 0.0).contains("no analyzer found"));
        assert!(
            r("sr: fx2lafw: Unable to claim USB interface. Another program or driver has already claimed it.", 0.0).contains("PulseView")
        );
        assert!(
            r("sr: resource: Failed to open resource 'fx2lafw-saleae-logic.fw' (use loglevel 5/spew for details).", 0.0)
                .contains("sigrok-firmware-fx2lafw")
        );
        assert!(r("", 2.0).contains("after 2.0 s at 24 MHz"));
        assert!(r("something new", 0.0).ends_with("something new"));
    }
}
