//! Headless companion: generate fixtures, convert, inspect and capture sessions.

use bbench_ingest::{
    Engine, Session,
    analyze::fmt_ns,
    check,
    decode::{Decoders, Format},
    plugin, record,
    session::{Source, StreamData},
    sim::{self, Role},
};
use bbench_protocol::net_state;
use std::{
    path::Path,
    time::{Duration, Instant},
};

const USAGE: &str = "\
bbench report  <file>                 summarise a recording and its incidents
bbench decode  <file> [hex|dec|bin|ascii]
                                      print the traffic on every bus whose lines are named
bbench convert <in> <out>             .bbench <-> .jsonl, chosen by extension
bbench capture <seconds> <out> <uri>… record from one or more sources
bbench fixtures <dir>                 regenerate the checked-in fixtures
bbench wifi    <port> [network]       show or set the network a probe joins; asks for
                                      the password, or reads BBENCH_WIFI_PASSWORD
bbench wifi    <port> --forget        forget it
bbench ports                          list serial ports
bbench plugins                        list plugins and where they go
bbench plugin new  <name>             start a plugin from a working example
bbench plugin scan <scheme>           list the devices a plugin finds
bbench check   <uri> [seconds]        test a plugin or probe against the contract";

/// `(file, scenario, probes, seconds)`
const FIXTURES: &[(&str, &str, &[Role], f64)] = &[
    ("brownout-bootloop.bbench", "brownout-bootloop", &[Role::Board, Role::Logic], 6.0),
    ("i2c-stuck-bus.bbench", "i2c-stuck-bus", &[Role::Board], 5.0),
    ("shorted-rail.bbench", "shorted-rail", &[Role::Board], 2.0),
    ("link-overrun.bbench", "link-overrun", &[Role::Board], 6.5),
    ("can-dropout.bbench", "can-dropout", &[Role::Board], 5.0),
    ("healthy-boot.jsonl", "healthy-boot", &[Role::Board], 2.5),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match a[..] {
        ["report", f] => report(Path::new(f)),
        ["decode", f] => decode(Path::new(f), "hex"),
        ["decode", f, x] => decode(Path::new(f), x),
        ["convert", i, o] => convert(Path::new(i), Path::new(o)),
        ["capture", s, o, ref uris @ ..] if !uris.is_empty() => capture(s, Path::new(o), uris),
        ["fixtures", d] => fixtures(Path::new(d)),
        ["wifi", p] => wifi(p, None),
        ["wifi", p, "--forget"] => wifi(p, Some("")),
        ["wifi", p, n] if !n.is_empty() => wifi(p, Some(n)),
        ["--version"] => {
            println!("bbench {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["plugins"] => plugins(),
        ["plugin", "new", n] => new_plugin(n),
        ["plugin", "scan", s] => scan(s),
        ["check", u] => check(u, "5"),
        ["check", u, s] => check(u, s),
        ["ports"] => {
            bbench_ingest::link::serial_ports().iter().for_each(|(p, d)| println!("{p}  {d}"));
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("bbench: {e}");
        std::process::exit(1);
    }
}

type Res = Result<(), Box<dyn std::error::Error>>;

fn load(p: &Path) -> std::io::Result<Vec<record::Record>> {
    let l = record::read(p)?;
    if let Some(d) = l.damage {
        eprintln!("warning: {}: {d}; showing what could be read", p.display());
    }
    Ok(l.records)
}

fn decode(f: &Path, format: &str) -> Res {
    let format = Format::parse(format).ok_or("the format is hex, dec, bin or ascii")?;
    let s = Session::from_records(&load(f)?);
    let mut d = Decoders::default();
    while !d.update(&s) {}
    let can: Vec<_> = s
        .shown()
        .flat_map(|(_, src)| src.streams.iter().map(move |st| (src, st)))
        .filter_map(|(src, st)| if let StreamData::Can(c) = &st.data { Some((src, c)) } else { None })
        .collect();
    if d.buses.is_empty() && can.is_empty() {
        return Err("there is no CAN bus, and no line is named like part of a bus, such as SCL and SDA".into());
    }
    let mut rows: Vec<(bbench_ingest::Ns, &str, String)> = vec![];
    for b in d.buses.iter().filter(|b| s.is_shown(b.source)) {
        let clock = &s.sources[b.source].clock;
        rows.extend((0..).map_while(|i| b.packet(i)).map(|p| (clock.to_session(p.t0), b.protocol().name(), b.describe(p, format))));
    }
    for (src, c) in can {
        rows.extend((0..c.messages.len()).map(|i| (src.clock.to_session(c.messages[i].t0), "CAN", c.describe(i))));
    }
    rows.sort_by_key(|r| r.0);
    let mut out = std::io::stdout().lock();
    for (t, name, text) in rows {
        use std::io::Write;
        writeln!(out, "{:>12.6}  {name:<5} {text}", t as f64 * 1e-9)?;
    }
    Ok(())
}

fn convert(i: &Path, o: &Path) -> Res {
    let records = load(i)?;
    let mut w = record::Writer::create(o)?;
    for r in &records {
        w.write(r)?;
    }
    Ok(w.flush()?)
}

fn capture(seconds: &str, out: &Path, uris: &[&str]) -> Res {
    let seconds: f64 = seconds.parse()?;
    let mut e = Engine::new()?;
    for u in uris {
        e.connect(u)?;
    }
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    e.save(out)?;
    print_report(&e.session.read().unwrap());
    Ok(())
}

fn plugins() -> Res {
    let f = plugin::installed();
    for p in &f.plugins {
        println!(
            "{:<14} {}  [{}]",
            format!("{}://", p.manifest.scheme),
            p.manifest.name,
            p.dir.as_ref().map_or("built in".into(), |d| d.display().to_string())
        );
    }
    for p in &f.problems {
        eprintln!("skipped {}: {}", p.path.display(), p.text);
    }
    if let Some(d) = plugin::user_folder() {
        println!("\nPut plugins in {}", d.display());
    }
    Ok(())
}

fn new_plugin(name: &str) -> Res {
    let dir = plugin::create(name)?;
    let scheme = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    println!("Created {}\nIt runs as it is. Try: bbench check {scheme}://demo", dir.display());
    if name.contains(['/', '\\']) {
        println!("Set BBENCH_PLUGIN_DIR to that folder first, so that BaudBench finds it.");
    }
    Ok(())
}

fn scan(scheme: &str) -> Res {
    let f = plugin::installed();
    let p = f.plugins.iter().find(|p| p.manifest.scheme == scheme).ok_or_else(|| format!("no plugin for {scheme}:// is installed"))?;
    if !p.manifest.scan {
        return Err(format!("{} cannot search for devices", p.manifest.name).into());
    }
    let found = p.scan()?;
    if found.is_empty() {
        println!("nothing found");
    }
    found.iter().for_each(|d| println!("{}  {}", p.manifest.uri(&d.target, []), d.label));
    Ok(())
}

fn check(uri: &str, seconds: &str) -> Res {
    let r = check::check(uri, seconds.parse()?)?;
    r.facts.iter().for_each(|t| println!("        {t}"));
    r.warnings.iter().for_each(|t| println!("warning {t}"));
    r.errors.iter().for_each(|t| println!("error   {t}"));
    match r.errors.len() {
        0 => println!("\nPassed"),
        n => return Err(format!("{n} thing{} to fix", if n == 1 { "" } else { "s" }).into()),
    }
    Ok(())
}

/// Wait until `f` finds what it wants in the first source.
fn wait<T>(e: &Engine, seconds: u64, mut f: impl FnMut(&Source) -> Option<T>) -> Option<T> {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if let Some(v) = e.session.read().unwrap().sources.first().and_then(&mut f) {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn wifi(port: &str, network: Option<&str>) -> Res {
    let mut e = Engine::new()?;
    let uri = if port.contains("://") { port.to_owned() } else { format!("serial://{port}") };
    let src = e.connect(&uri)?;
    let Some((takes, before)) = wait(&e, 6, |s| (!s.firmware.is_empty()).then(|| (s.takes_network(), s.reboots))) else {
        let why = e.session.read().unwrap().sources.first().map(|s| s.detail.clone()).unwrap_or_default();
        return Err(format!("no BaudBench probe answered on {port}{}{why}", if why.is_empty() { "" } else { ": " }).into());
    };
    if !takes {
        return Err("this probe has no Wi-Fi, or is not connected by cable".into());
    }
    if let Some(ssid) = network {
        let password = match std::env::var("BBENCH_WIFI_PASSWORD") {
            _ if ssid.is_empty() => String::new(),
            Ok(p) => p,
            Err(_) => rpassword::prompt_password(format!("Password for {ssid} (empty if open): "))?,
        };
        e.set_network(src, ssid, &password)?;
        // It stores the settings and restarts. The simulated one just changes its mind.
        let changed = |s: &Source| s.reboots > before || s.net.is_some_and(|n| n.state == net_state::JOINING);
        let took = |s: &Source| if ssid.is_empty() { s.net.is_some_and(|n| n.state == net_state::OFF) } else { changed(s) };
        wait(&e, 12, |s| took(s).then_some(())).ok_or("the probe did not confirm the new settings")?;
    }
    let settled = wait(&e, if network.is_some() { 30 } else { 5 }, |s| {
        s.net.filter(|n| n.state != net_state::JOINING).map(|n| (n.state, s.network_uri()))
    });
    match settled {
        Some((_, Some(uri))) => println!("online at {uri}"),
        Some((net_state::OFF, _)) => println!("no network set up"),
        Some(_) => return Err("the probe cannot join: check the name and password, and that the network is 2.4 GHz".into()),
        None => println!("still joining; run the command again without a network to check"),
    }
    Ok(())
}

fn fixtures(dir: &Path) -> Res {
    for (file, scenario, roles, seconds) in FIXTURES {
        let mut w = record::Writer::create(&dir.join(file))?;
        for r in sim::generate(scenario, roles, 1, *seconds).unwrap() {
            w.write(&r)?;
        }
        w.flush()?;
        println!("{file}");
    }
    Ok(())
}

fn report(p: &Path) -> Res {
    print_report(&Session::from_records(&load(p)?));
    Ok(())
}

fn print_report(s: &Session) {
    println!("{} of data\n", fmt_ns(s.end));
    for (_, src) in s.shown() {
        println!("{}  [{}]  {:?}  {:?}", src.name, src.uri, src.state, src.clock.quality());
        if !src.detail.is_empty() {
            println!("  {}", src.detail);
        }
        println!("  {} frames, {} lost, {} undecodable, {} probe reboots", src.frames, src.lost_frames, src.bad_frames, src.reboots);
        for st in &src.streams {
            let what = match &st.data {
                StreamData::Uart(u) => format!("{} lines at {} baud", u.lines.len(), u.baud),
                StreamData::Gpio(g) => format!("{} changes on {}", g.t.len(), g.names.join(" ")),
                StreamData::Adc(a) => format!("{} samples", a.raw().len()),
                StreamData::Can(c) => {
                    let n = c.messages.len() - c.errors.len();
                    format!("{n} messages with {} ids at {} bit/s, {} errors", c.ids.len(), c.bitrate, c.errors.len())
                }
            };
            println!("  {:<12} {what}, {} gaps", st.name, st.gaps.len());
        }
    }
    println!();
    for inc in s.incidents() {
        let mut prev = None;
        for &i in &inc.members {
            let f = &s.analyzer.findings[i];
            let t = s.finding_span(f).0;
            let when = prev.map_or_else(|| format!("{:.6} s", t as f64 * 1e-9), |p| format!("  +{}", fmt_ns(t - p)));
            let times = if f.count > 1 { format!(" ×{}", f.count) } else { String::new() };
            println!("{when:<14} {:<9} {}{times}  {}", format!("{:?}", f.severity), f.title, f.detail);
            prev.get_or_insert(t);
        }
    }
}
