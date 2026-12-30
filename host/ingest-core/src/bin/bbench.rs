//! Headless companion: generate fixtures, convert, inspect and capture sessions.

use bbench_ingest::{
    Engine, Session,
    analyze::fmt_ns,
    record,
    session::StreamData,
    sim::{self, Role},
};
use std::path::Path;

const USAGE: &str = "\
bbench report  <file>                 summarise a recording and its incidents
bbench convert <in> <out>             .bbench <-> .jsonl, chosen by extension
bbench capture <seconds> <out> <uri>… record from one or more sources
bbench fixtures <dir>                 regenerate the checked-in fixtures
bbench ports                          list serial ports";

/// `(file, scenario, probes, seconds)`
const FIXTURES: &[(&str, &str, &[Role], f64)] = &[
    ("brownout-bootloop.bbench", "brownout-bootloop", &[Role::Board, Role::Logic], 6.0),
    ("i2c-stuck-bus.bbench", "i2c-stuck-bus", &[Role::Board], 5.0),
    ("shorted-rail.bbench", "shorted-rail", &[Role::Board], 2.0),
    ("link-overrun.bbench", "link-overrun", &[Role::Board], 6.5),
    ("healthy-boot.jsonl", "healthy-boot", &[Role::Board], 2.5),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = match a[..] {
        ["report", f] => report(Path::new(f)),
        ["convert", i, o] => convert(Path::new(i), Path::new(o)),
        ["capture", s, o, ref uris @ ..] if !uris.is_empty() => capture(s, Path::new(o), uris),
        ["fixtures", d] => fixtures(Path::new(d)),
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
    for src in &s.sources {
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
