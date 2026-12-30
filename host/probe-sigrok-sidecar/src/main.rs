//! Turns any libsigrok logic analyzer into a BaudBench probe on stdin/stdout.
//!
//! libsigrok is GPL and loads vendor firmware, so it runs in `sigrok-cli`, two
//! processes away from the desktop app. This worker reads its raw sample stream,
//! finds edges and frames them with the same cores that run on microcontrollers.
//!
//! `bbench-probe-sigrok 'sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA'`
//!
//! `fx2://` is the same for the common 24 MHz 8-channel analyzers, whose limits are known.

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
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

/// What the FX2's sample clock can be divided down to.
const FX2_RATES: [u32; 16] = [
    20_000, 25_000, 50_000, 100_000, 200_000, 250_000, 500_000, 1_000_000, 2_000_000, 3_000_000, 4_000_000, 6_000_000, 8_000_000,
    12_000_000, 16_000_000, 24_000_000,
];

#[derive(Debug, PartialEq)]
struct Config {
    driver: String,
    title: String,
    rate: u32,
    /// Channel number and net name, in channel order.
    channels: Vec<(usize, String)>,
}

fn parse(uri: &str) -> Result<Config, String> {
    let a = Address::parse(uri)?;
    let (scheme, target) = (a.scheme.as_str(), a.target.as_str());
    let fx2 = scheme == "fx2";
    let (driver, title) = match (scheme, target) {
        ("fx2", "") => ("fx2lafw".into(), "Logic analyzer".into()),
        ("fx2", at) if at.split_once('.').is_some_and(|(b, a)| b.parse::<u8>().is_ok() && a.parse::<u8>().is_ok()) => {
            (format!("fx2lafw:conn={at}"), format!("Logic analyzer {at}"))
        }
        ("fx2", at) => return Err(format!("{at} is not a USB address such as 1.5. Leave it empty to use the first analyzer")),
        ("sigrok", d) if d.is_empty() || d.starts_with('-') => return Err("name a driver, for example sigrok://fx2lafw".into()),
        ("sigrok", d) => (d.into(), format!("{d} logic analyzer")),
        _ => return Err(format!("{scheme}:// is not one of sigrok:// and fx2://")),
    };
    let mut c = Config { driver, title, rate: if fx2 { 4_000_000 } else { 1_000_000 }, channels: vec![] };
    let mut spec = "D0,D1,D2,D3,D4,D5,D6,D7".to_owned();
    for (k, v) in a.options {
        match k.as_str() {
            "rate" => c.rate = hertz(&v).ok_or(format!("rate={v} is not a sample rate, such as 4MHz"))?,
            "channels" => spec = v,
            _ => return Err(format!("unknown option {k}")),
        }
    }
    if fx2 && !FX2_RATES.contains(&c.rate) {
        let near = FX2_RATES.into_iter().min_by_key(|r| r.abs_diff(c.rate)).unwrap();
        return Err(format!("the analyzer cannot sample at {}. The nearest rate is {}", rate_text(c.rate), rate_text(near)));
    }
    let count = if fx2 { 8 } else { 16 };
    c.channels = channels(&spec, |ch| {
        let n = ch.strip_prefix(['D', 'd']).and_then(|n| n.parse().ok()).filter(|n| *n < count);
        n.ok_or(format!("{ch} is not a channel from D0 to D{}", count - 1))
    })?;
    Ok(c)
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let r = match args.last().map_or("", String::as_str) {
        "--scan" => scan(args[0] == "--fx2").map_err(|e| e.to_string()),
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
fn missing(exe: &str, e: io::Error) -> io::Error {
    let how = if cfg!(target_os = "macos") { "Run: brew install sigrok-cli" } else { "Install sigrok-cli" };
    io::Error::new(e.kind(), format!("could not start {exe}: {e}. {how}, or set SIGROK_CLI to where it is"))
}

/// Each device is a line such as `fx2lafw:conn=1.5 - Saleae Logic with 8 channels: D0 D1`.
fn scan(fx2: bool) -> io::Result<()> {
    let exe = sigrok_cli();
    let list = || -> io::Result<Vec<(String, String)>> {
        let mut c = Command::new(&exe);
        if fx2 {
            c.args(["-d", "fx2lafw"]); // leaves serial ports and other instruments alone
        }
        let out = c.arg("--scan").stdin(Stdio::null()).stderr(Stdio::inherit()).output().map_err(|e| missing(&exe, e))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let devices = text.lines().filter_map(|l| l.split_once(" - "));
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
    found.retain(|d| d.0 != "demo");
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let single = found.len() == 1;
    for (mut target, label) in found {
        if fx2 {
            // The address changes with every plugging in, so only use it to tell several apart.
            target = target.strip_prefix("fx2lafw:conn=").filter(|_| !single).unwrap_or_default().into();
        }
        println!("{{\"target\":{},\"label\":{}}}", quote(&target), quote(&label));
    }
    Ok(())
}

/// Why sigrok-cli ended, from what it printed.
fn reason(said: &[String], seconds: f64, rate: u32) -> String {
    let has = |s: &str| said.iter().any(|l| l.contains(s));
    if seconds > 0.0 {
        return format!(
            "no more samples after {seconds:.1} s at {}. Either the analyzer was unplugged, or USB could not keep up: try a lower rate or a port without a hub",
            rate_text(rate)
        );
    }
    let access = if cfg!(windows) {
        "Give it the WinUSB driver with Zadig"
    } else if cfg!(target_os = "linux") {
        "Install sigrok's udev rules and plug it in again"
    } else {
        "Close other programs that use it and plug it in again"
    };
    if has("Another program") || has("LIBUSB_ERROR_BUSY") {
        "another program is using the analyzer, such as PulseView or Saleae Logic".into()
    } else if has("LIBUSB_ERROR_ACCESS") || has("LIBUSB_ERROR_NOT_SUPPORTED") {
        format!("the system did not allow access to the analyzer. {access}")
    } else if has("Failed to open resource") {
        "sigrok has no firmware for the analyzer. Install the sigrok-firmware-fx2lafw package".into()
    } else if has("Firmware upload failed") || has("renumerate") {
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

fn run(c: Config) -> io::Result<()> {
    let exe = sigrok_cli();
    let list = c.channels.iter().map(|(n, _)| format!("D{n}")).collect::<Vec<_>>().join(",");
    let mut child = Command::new(&exe)
        .args(["-d", &c.driver, "-c", &format!("samplerate={}", c.rate), "-C", &list, "--continuous", "-O", "binary"])
        // Held open: the end of its input counts as a key press, and stops it.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| missing(&exe, e))?;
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

    let names: &'static [&'static str] = c.channels.iter().map(|(_, s)| &*s.clone().leak()).collect::<Vec<_>>().leak();
    let ring = Box::leak(Box::new(EdgeRing::<{ 1 << 16 }>::new()));
    let (mut ring, rx) = ring.split();
    // Ticks are sample numbers, so spacing is as exact as the analyzer's crystal.
    let info = DeviceInfo {
        flags: 0,
        tick_hz: c.rate,
        boot_id: std::process::id(),
        uid: *b"SIGROK\0\0",
        name: c.title.leak(),
        firmware: "libsigrok",
    };
    let mut bench = Bench::new(info, (GpioCore::new(0, "logic", names, c.rate, 0, rx),));
    let mut out = Box::new(TxBuffer::<{ 1 << 18 }>::new());
    let mut stdout = io::stdout().lock();

    let mut host = Deframer::new();
    // sigrok sends two bytes as soon as one of D8 to D15 is on.
    let unit = c.channels.last().map_or(1, |c| c.0 / 8 + 1);
    let mut edges = SampleEdges::new(unit, c.channels.iter().map(|c| c.0));
    let mut buf = vec![0u8; 1 << 15];
    let mut have = 0;
    loop {
        let n = samples.read(&mut buf[have..])?;
        if n == 0 {
            break;
        }
        have += n;
        let used = edges.feed(&buf[..have], |t, v| ring.push(t, v));
        buf.copy_within(used..have, 0);
        have -= used;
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
    let mut child = child.lock().unwrap();
    if child.stdin.is_none() {
        return Ok(()); // the app asked for it
    }
    child.wait()?;
    Err(io::Error::other(reason(&said.join().unwrap_or_default(), edges.index() as f64 / c.rate as f64, c.rate)))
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
        for (uri, want) in [
            ("fx2://?rate=5MHz", "cannot sample at 5 MHz. The nearest rate is 4 MHz"),
            ("fx2://?rate=48M", "nearest rate is 24 MHz"),
            ("fx2://?rate=fast", "not a sample rate"),
            ("fx2://?channels=D8", "from D0 to D7"),
            ("fx2://?channels=D1,D1", "listed twice"),
            ("fx2://?channels=,", "at least one"),
            ("fx2://--help", "not a USB address"),
            ("sigrok://", "name a driver"),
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
        let r = |l: &str, s| reason(&[l.into()], s, 24_000_000);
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
