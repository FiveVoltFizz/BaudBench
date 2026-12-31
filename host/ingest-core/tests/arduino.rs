//! The Arduino library, compiled for this computer, talking to the real engine.
#![cfg(unix)]

use bbench_ingest::{
    Engine,
    clock::Quality,
    session::{Source, StreamData},
    store::{AnalogStore, EdgeStore, UartStore},
};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn arduino() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fw/arduino")
}

fn compile(name: &str, sources: &[&str], flags: &[&str]) -> PathBuf {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let root = arduino();
    let result = Command::new(std::env::var_os("CXX").unwrap_or_else(|| "c++".into()))
        .current_dir(&root)
        .args(["-std=gnu++11", "-Os", "-Wall", "-Wextra", "-Werror", "-ffunction-sections", "-fdata-sections"])
        .args(["-Itest/shim", "-IBaudBench/src", "-pthread"])
        .args(flags)
        .args(sources)
        .arg("-o")
        .arg(&out)
        .output()
        .expect("a C++ compiler");
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    out
}

struct Board(Child, u16);
impl Board {
    fn start(name: &str, mode: &str, flags: &[&str]) -> Self {
        let mut all = vec!["-DBAUDBENCH_DEBUG=1"];
        all.extend(flags);
        let exe = compile(name, &["test/sketch.cpp", "BaudBench/src/BaudBenchCore.cpp"], &all);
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
    let end = Instant::now() + Duration::from_secs(10);
    while !e.session.read().unwrap().sources.get(src).is_some_and(&ok) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn named<'a>(s: &'a Source, name: &str) -> &'a StreamData {
    &s.streams.iter().find(|x| x.name == name).unwrap_or_else(|| panic!("no stream {name}")).data
}
fn edges<'a>(s: &'a Source, name: &str) -> &'a EdgeStore {
    let StreamData::Gpio(e) = named(s, name) else { panic!("{name} is not a state") };
    e
}
fn analog<'a>(s: &'a Source, name: &str) -> &'a AnalogStore {
    let StreamData::Adc(a) = named(s, name) else { panic!("{name} is not a value") };
    a
}
fn text(s: &Source) -> &UartStore {
    let StreamData::Uart(u) = named(s, "log") else { panic!() };
    u
}

/// Everything a sketch can send arrives, with the right names, numbers and times.
fn shows_a_sketch(name: &str, mode: &str, flags: &[&str]) {
    let board = Board::start(name, mode, flags);
    let mut e = Engine::new().unwrap();
    let src = e.connect(&board.uri()).unwrap();
    until(&e, src, "clock sync", |s| matches!(s.clock.quality(), Quality::Synced { .. }));
    until(&e, src, "the late name", |s| s.streams.iter().any(|x| x.name == "late"));
    until(&e, src, "some data", |s| edges(s, "work").t.len() > 300);

    let session = e.session.read().unwrap();
    let s = &session.sources[src];
    assert_eq!((s.name.as_str(), s.reboots, s.lost_frames), ("Bench sketch", 0, 0));
    assert_eq!(s.bad_frames > 0, mode == "cable", "only what the sketch prints itself is unreadable");
    assert_eq!(s.note, "over left its range and is shown clipped");

    let lines: Vec<_> = text(s).lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines[0], "booting, 100%");
    assert!(lines[1].starts_with("reset reason: "), "{lines:?}");
    assert_eq!(lines[2..5], ["step 0", "step 20", "step 40"]);
    // Medians, because the computer running this may be busy with other things.
    let mut every: Vec<_> = text(s).lines[2..].windows(2).map(|w| (w[1].t0 - w[0].t0) / 1_000_000).collect();
    every.sort();
    assert!((195..=205).contains(&every[every.len() / 2]), "{every:?}");

    // The width of a scope is the time the block took.
    for scope in ["work", "inner"] {
        let t: Vec<_> = edges(s, scope).transitions(0, i64::MIN..i64::MAX).collect();
        let mut wide: Vec<_> = t.windows(2).filter(|w| w[0].1).map(|w| (w[1].0 - w[0].0) / 1000).collect();
        wide.sort();
        assert!((2000..2500).contains(&wide[wide.len() / 2]), "{scope} took {wide:?} µs");
        assert!(s.streams.iter().all(|x| x.gaps.is_empty()));
    }

    let near = |name: &str, want: (f64, f64), by: f64| {
        let a = analog(s, name);
        let (lo, hi) = a.min_max_idx(0..a.raw().len()).unwrap();
        assert!((lo - want.0).abs() < by && (hi - want.1).abs() < by, "{name} runs from {lo} to {hi}");
        a.symbol.clone()
    };
    assert_eq!(near("wave", (-5.0, 5.0), 0.02), "V");
    assert_eq!(near("heap", (250.0, 250.0), 0.01), "kB");
    near("early", (1.0, 1.0), 0.001);
    near("over", (10.0, 10.0), 0.001);
    near("maybe", (3.0, 3.0), 0.001);
    near("late", (7.0, 7.0), 0.001);
    // Not a number is a hole. A value that is not repeated still holds.
    let slow: Vec<_> = edges(s, "slow").transitions(0, i64::MIN..i64::MAX).collect();
    for w in slow.windows(2) {
        let mid = (w[0].0 + w[1].0) / 2;
        assert_eq!(analog(s, "maybe").value_at(mid).is_some(), !w[0].1);
        assert!(analog(s, "early").value_at(mid).is_some());
    }
}

#[test]
fn a_sketch_on_the_network() {
    shows_a_sketch("arduino-loop", "tcp", &[]);
}
#[test]
fn a_sketch_with_a_background_task() {
    shows_a_sketch("arduino-task", "tcp", &["-DESP32"]);
}
#[test]
fn a_sketch_on_a_cable_it_also_prints_to() {
    shows_a_sketch("arduino-cable", "cable", &[]);
}

fn checks_out(name: &str, flags: &[&str]) {
    let board = Board::start(name, "tcp", flags);
    // What it recorded before anyone listened must not look like a fast clock.
    std::thread::sleep(Duration::from_secs(1));
    let r = bbench_ingest::check::check(&board.uri(), 3.0).unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert!(r.facts.iter().any(|f| f.starts_with("answers clock requests")), "{:?}", r.facts);
}
#[test]
fn the_contract_is_kept() {
    checks_out("arduino-check-loop", &[]);
    checks_out("arduino-check-task", &["-DESP32"]);
}

/// Too much data costs data, never the truth: holes are marked and the last state is right.
#[test]
fn a_flood_is_reported() {
    for (name, flags) in [("arduino-flood-loop", &[][..]), ("arduino-flood-task", &["-DESP32"][..])] {
        let board = Board::start(name, "flood", flags);
        let mut e = Engine::new().unwrap();
        let src = e.connect(&board.uri()).unwrap();
        until(&e, src, "two floods", |s| {
            s.streams.iter().any(|x| x.name == "burst end") && edges(s, "burst end").transitions(0, i64::MIN..i64::MAX).count() >= 2
        });
        let session = e.session.read().unwrap();
        let s = &session.sources[src];
        assert_eq!((s.lost_frames, s.bad_frames), (0, 0));
        let burst = s.streams.iter().find(|x| x.name == "burst").unwrap();
        assert!(burst.gaps.iter().any(|g| g.lost > 1000), "{:?}", burst.gaps);
        let b = edges(s, "burst");
        assert_eq!(b.state.last(), Some(&1));
        assert!(b.t.is_sorted());
    }
}

#[test]
fn a_second_host_sees_where_the_first_one_left() {
    let board = Board::start("arduino-again", "tcp", &[]);
    for round in 0..2 {
        let mut e = Engine::new().unwrap();
        let src = e.connect(&board.uri()).unwrap();
        until(&e, src, "data", |s| s.streams.iter().any(|x| x.name == "work") && edges(s, "work").t.len() > 50);
        let session = e.session.read().unwrap();
        let work = session.sources[src].streams.iter().find(|x| x.name == "work").unwrap();
        assert_eq!(work.gaps.len(), round);
        drop(session);
        e.disconnect(src);
    }
}

#[test]
fn a_release_build_has_nothing_left() {
    // The library is compiled as well, because the Arduino builder always does.
    let gc = if cfg!(target_os = "macos") { "-Wl,-dead_strip" } else { "-Wl,--gc-sections" };
    let exe = compile("arduino-release", &["test/release.cpp"], &[]);
    assert!(Command::new(&exe).status().unwrap().success(), "an argument was evaluated");
    let bytes = std::fs::read(&exe).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"secret name"));

    let shim = Path::new(env!("CARGO_TARGET_TMPDIR")).join("arduino-esp.cpp");
    std::fs::write(&shim, "#include <Arduino.h>\nEspClass ESP;\n").unwrap();
    let exe = compile("arduino-release-lib", &["test/release.cpp", "BaudBench/src/BaudBenchCore.cpp", shim.to_str().unwrap()], &[gc]);
    let bytes = std::fs::read(&exe).unwrap();
    for left in ["reset reason", "BaudBench Arduino"] {
        assert!(!bytes.windows(left.len()).any(|w| w == left.as_bytes()), "{left:?} is still in the program");
    }
}

#[test]
fn the_library_has_the_current_protocol_header() {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap();
    let original = arduino().join("../../protocol/c/bbench_protocol.h");
    assert_eq!(read(arduino().join("BaudBench/src/bbench_protocol.h")), read(original), "run bbench-protogen");
}
