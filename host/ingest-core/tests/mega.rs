//! The Arduino Mega firmware, compiled for this computer, talking to the real engine.
#![cfg(unix)]

use bbench_ingest::{
    Engine,
    clock::Quality,
    session::{Source, StreamData},
};
use bbench_protocol::Unit;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Board(Child, u16);
impl Board {
    fn start(name: &str, mode: &str) -> Self {
        let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let built = Command::new(std::env::var_os("CXX").unwrap_or_else(|| "c++".into()))
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fw/arduino"))
            .args(["-std=gnu++11", "-Os", "-Wall", "-Wextra", "-Werror", "-fsanitize=undefined", "-fno-sanitize-recover"])
            .args(["-Itest/shim", "-pthread", "test/mega.cpp", "MegaProbe/probe.cpp", "-o"])
            .arg(&exe)
            .output()
            .expect("a C++ compiler");
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let mut child = Command::new(exe).arg(mode).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        Self(child, line.trim().parse().unwrap())
    }
    fn uri(&self) -> String {
        format!("tcp://127.0.0.1:{}", self.1)
    }
}
impl Drop for Board {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until(e: &Engine, src: usize, what: &str, ok: impl Fn(&Source) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !e.session.read().unwrap().sources.get(src).is_some_and(&ok) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn edges(s: &Source) -> usize {
    s.streams.iter().find_map(|x| if let StreamData::Gpio(g) = &x.data { Some(g.t.len()) } else { None }).unwrap_or(0)
}

fn shows_everything(name: &str, mode: &str) {
    let board = Board::start(name, mode);
    let mut e = Engine::new().unwrap();
    let src = e.connect(&board.uri()).unwrap();
    // Long enough for the probe's 32-bit timer to wrap on the way.
    until(&e, src, "clock sync", |s| matches!(s.clock.quality(), Quality::Synced { skew_ppm, .. } if (skew_ppm + 3984.0).abs() < 100.0));
    until(&e, src, "data", |s| edges(s) > 400);

    let session = e.session.read().unwrap();
    let s = &session.sources[src];
    assert_eq!((s.name.as_str(), s.reboots, s.lost_frames, s.bad_frames), ("Mega probe", 0, 0, 0));
    assert_eq!(s.network_uri().as_deref(), Some("tcp://192.0.2.7:7373"));
    assert!(!s.takes_network(), "there is no Wi-Fi to set up");
    assert_eq!(s.streams.len(), 3 + 1 + 16);
    assert!(s.streams.iter().all(|x| x.gaps.is_empty()));

    let StreamData::Uart(u) = &s.streams[0].data else { panic!() };
    assert!(u.lines.len() > 20);
    assert!(u.lines.iter().skip(1).rev().skip(1).all(|l| l.text == "Hello from the board"));

    let StreamData::Gpio(g) = &s.streams[3].data else { panic!() };
    assert_eq!(g.names[7], "D7");
    let t: Vec<_> = g.transitions(0, i64::MIN..i64::MAX).collect();
    let mut wide: Vec<_> = t.windows(2).map(|w| (w[1].0 - w[0].0) / 1000).collect();
    wide.sort();
    // Half a period by the probe's fast clock is 9960 us of real time.
    assert!((9_800..10_100).contains(&wide[wide.len() / 2]), "{}", wide[wide.len() / 2]);
    assert!(g.state.iter().all(|s| s & 0x80 != 0 && (s & 1 != 0) != (s & 2 != 0)));
    assert!(g.t.is_sorted());

    for (k, x) in s.streams[4..].iter().enumerate() {
        let StreamData::Adc(a) = &x.data else { panic!() };
        assert_eq!((a.unit, a.symbol.as_str()), (if k < 4 { Unit::Volt } else { Unit::Other }, "V"));
        let (lo, hi) = a.min_max_idx(0..a.raw().len()).unwrap();
        if k < 15 {
            let want = k as f64 * 5.0 / 16.0;
            assert!((lo - want).abs() < 0.001 && (hi - want).abs() < 0.001, "{} reads {lo} to {hi}, not {want}", x.name);
        } else {
            assert!(lo < 0.1 && hi > 4.9, "{lo} to {hi}");
        }
    }
    assert!(session.analyzer.findings.is_empty(), "{:?}", session.analyzer.findings[0].title);
}

#[test]
fn over_ethernet() {
    shows_everything("mega-net", "net");
}
#[test]
fn over_the_cable() {
    shows_everything("mega-cable", "cable");
}

#[test]
fn the_contract_is_kept() {
    let board = Board::start("mega-check", "net");
    std::thread::sleep(Duration::from_secs(1));
    let r = bbench_ingest::check::check(&board.uri(), 3.0).unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert!(r.facts.iter().any(|f| f.starts_with("answers clock requests")), "{:?}", r.facts);
}

/// When the main loop is held up, every kind of stream says what it lost.
#[test]
fn holes_are_marked() {
    let board = Board::start("mega-flood", "flood");
    let mut e = Engine::new().unwrap();
    let src = e.connect(&board.uri()).unwrap();
    until(&e, src, "gaps", |s| s.streams.len() == 20 && s.streams[3..].iter().all(|x| x.gaps.len() >= 2));
    let session = e.session.read().unwrap();
    let s = &session.sources[src];
    assert_eq!((s.lost_frames, s.bad_frames), (0, 0));
    assert!(s.streams[3].gaps.iter().any(|g| g.lost > 5000), "{:?}", s.streams[3].gaps);
    // Half a second at 500 readings per second, less what the ring holds.
    assert!(s.streams[10].gaps.iter().any(|g| (150..300).contains(&g.lost)), "{:?}", s.streams[10].gaps);
}

#[test]
fn a_second_host_and_a_new_speed() {
    let board = Board::start("mega-again", "net");
    for round in 0..2 {
        let mut e = Engine::new().unwrap();
        let src = e.connect(&board.uri()).unwrap();
        until(&e, src, "data", |s| edges(s) > 50);
        {
            let session = e.session.read().unwrap();
            let gaps: Vec<_> = session.sources[src].streams[3..].iter().map(|x| x.gaps.len()).collect();
            assert!(gaps.iter().all(|g| *g == round), "{gaps:?}");
        }
        e.set_baud(src, 1, 9600);
        until(&e, src, "the new speed", |s| matches!(&s.streams[1].data, StreamData::Uart(u) if u.baud == 9600));
        e.disconnect(src);
    }
}

#[test]
fn it_has_the_current_protocol_header() {
    let read = |p: &str| std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(p)).unwrap();
    assert_eq!(read("fw/arduino/MegaProbe/bbench_protocol.h"), read("protocol/c/bbench_protocol.h"), "run bbench-protogen");
}
