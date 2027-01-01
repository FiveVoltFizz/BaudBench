//! The ShieldBuddy TC375 firmware, compiled for this computer, talking to the real engine.
//! Only what touches the chip itself (`capture.cpp`) is left out.
#![cfg(unix)]

use bbench_ingest::{
    Engine, check,
    clock::Quality,
    session::{Source, StreamData},
};
use bbench_protocol::{CanMessage, can_error, can_flags};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const LOGIC: usize = 3;
const CAN: usize = 4;
const ANALOG: usize = 5;

fn build(name: &str) -> PathBuf {
    let exe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let built = Command::new(std::env::var_os("CXX").unwrap_or_else(|| "c++".into()))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fw/targets/tc375"))
        .args(["-std=gnu++14", "-Os", "-Wall", "-Wextra", "-Werror", "-fsanitize=undefined", "-fno-sanitize-recover"])
        .args(["-I../../arduino/test/shim", "-pthread", "test/tc375.cpp", "probe.cpp", "-o"])
        .arg(&exe)
        .output()
        .expect("a C++ compiler");
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    exe
}

struct Board(Child, String);
impl Board {
    fn start(mode: &str) -> Self {
        let mut child = Command::new(build(&format!("tc375-{mode}"))).arg(mode).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        Self(child, format!("tcp://127.0.0.1:{}", line.trim()))
    }
}
impl Drop for Board {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until(e: &Engine, src: usize, what: &str, ok: impl Fn(&Source) -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !e.session.read().unwrap().sources.get(src).is_some_and(&ok) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn messages(s: &Source) -> usize {
    if let Some(StreamData::Can(c)) = s.streams.get(CAN).map(|x| &x.data) { c.messages.len() } else { 0 }
}

#[test]
fn it_shows_everything() {
    let board = Board::start("plain");
    let mut e = Engine::new().unwrap();
    let src = e.connect(&board.1).unwrap();
    // Long enough for the 32-bit timer to wrap on the way, and for the error after three seconds.
    until(&e, src, "clock sync", |s| matches!(s.clock.quality(), Quality::Synced { skew_ppm, .. } if (skew_ppm + 100.0).abs() < 50.0));
    until(&e, src, "data", |s| messages(s) > 1600);

    let session = e.session.read().unwrap();
    let s = &session.sources[src];
    assert_eq!((s.name.as_str(), s.reboots, s.lost_frames, s.bad_frames), ("ShieldBuddy TC375", 0, 0, 0));
    assert_eq!(s.streams.len(), ANALOG + 12);
    assert!(s.streams.iter().all(|x| x.gaps.is_empty()));

    let StreamData::Uart(u) = &s.streams[0].data else { panic!() };
    assert!(u.lines.len() > 20);
    assert!(u.lines.iter().skip(1).rev().skip(1).all(|l| l.text == "Hello from the board"));

    let StreamData::Gpio(g) = &s.streams[LOGIC].data else { panic!() };
    assert!(g.t.is_sorted() && g.state.iter().all(|s| s & 0x80 != 0 && (s & 1 != 0) != (s & 2 != 0)));
    let t: Vec<_> = g.transitions(0, i64::MIN..i64::MAX).collect();
    assert!(t.windows(2).all(|w| (w[1].0 - w[0].0 - 10_000_000).abs() < 50_000), "every 10 ms");

    let StreamData::Can(c) = &s.streams[CAN].data else { panic!() };
    assert_eq!((c.bitrate, c.data_bitrate, c.errors.len()), (500_000, 2_000_000, 1));
    assert_eq!(c.messages[c.errors[0]].id, can_error::CRC as u32);
    let good: Vec<_> = (0..c.messages.len()).filter(|i| !c.errors.contains(i)).collect();
    let first = good.iter().position(|i| c.messages[*i].id == 0x123).unwrap();
    for (k, w) in good[first..].as_chunks::<4>().0.iter().enumerate() {
        let [a, b, fd, remote] = [0, 1, 2, 3].map(|n| &c.messages[w[n]]);
        assert_eq!([a.id, b.id, fd.id, remote.id], [0x123, 0x18FE_EE00, 0x456, 0x7FF], "{k}");
        assert!(b.is(can_flags::EXTENDED) && fd.is(can_flags::RATE_SWITCH) && remote.is(can_flags::REMOTE));
        assert_eq!((c.data(w[0]).len(), c.data(w[1]), c.data(w[2]).len(), remote.len), (8, &[0, 1, 2, 3][..], 24, 2));
        // Each one starts when it was sent, whatever its length.
        let after = [b, fd, remote].map(|m| (m.t0 - a.t0) / 1000);
        assert!(after.iter().zip([1000, 2000, 4000]).all(|(got, want)| (got - want).abs() <= 5), "{after:?}");
    }

    for (k, x) in s.streams[ANALOG..].iter().enumerate() {
        let StreamData::Adc(a) = &x.data else { panic!() };
        let (lo, hi) = a.min_max_idx(0..a.raw().len()).unwrap();
        let want = k as f64 * 5.0 / 16.0;
        if k < 11 {
            assert!((lo - want).abs() < 0.001 && (hi - want).abs() < 0.001, "{} reads {lo} to {hi}, not {want}", x.name);
        } else {
            assert!(lo < 0.1 && hi > 4.9, "{lo} to {hi}");
        }
    }
    let titles: Vec<_> = session.analyzer.findings.iter().map(|f| f.title.as_str()).collect();
    assert_eq!(titles, ["Errors on can"]);
}

#[test]
fn the_contract_is_kept() {
    let board = Board::start("check");
    std::thread::sleep(Duration::from_secs(1));
    let r = check::check(&board.1, 3.0).unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert!(r.facts.iter().any(|f| f.starts_with("answers clock requests")), "{:?}", r.facts);
}

/// When core 0 is held up, every kind of stream says what it lost.
#[test]
fn holes_are_marked() {
    let board = Board::start("flood");
    let mut e = Engine::new().unwrap();
    let src = e.connect(&board.1).unwrap();
    until(&e, src, "gaps", |s| s.streams.len() == ANALOG + 12 && s.streams[LOGIC].gaps.len() >= 2);
    let session = e.session.read().unwrap();
    let s = &session.sources[src];
    assert_eq!((s.lost_frames, s.bad_frames), (0, 0));
    // 100,000 changes per second for half a second, less what the ring holds.
    assert!(s.streams[LOGIC].gaps.iter().any(|g| g.lost > 30_000), "{:?}", s.streams[LOGIC].gaps);
}

#[test]
fn a_second_host_and_new_speeds() {
    let board = Board::start("again");
    for round in 0..2 {
        let mut e = Engine::new().unwrap();
        let src = e.connect(&board.1).unwrap();
        until(&e, src, "data", |s| messages(s) > 50);
        {
            let session = e.session.read().unwrap();
            let gaps: Vec<_> = session.sources[src].streams[LOGIC..].iter().map(|x| x.gaps.len()).collect();
            assert!(gaps.iter().all(|g| *g <= round), "{gaps:?}");
            assert_eq!(gaps[CAN - LOGIC], round);
        }
        e.set_baud(src, 1, 9600);
        until(&e, src, "the new speed", |s| matches!(&s.streams[1].data, StreamData::Uart(u) if u.baud == 9600));
        e.set_baud(src, CAN as u8, 250_000);
        until(&e, src, "the new bit rate", |s| matches!(&s.streams[CAN].data, StreamData::Can(c) if c.bitrate == 250_000));
        e.disconnect(src);
        // The probe takes a silent app for gone after three seconds.
        std::thread::sleep(Duration::from_millis(3500));
    }
}

/// What one core writes and another one reads arrives in order, and nothing goes missing unsaid.
#[test]
fn two_cores_share_a_ring() {
    let out = Command::new(build("tc375-ring")).arg("ring").output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn message_lengths_agree() {
    let out = Command::new(build("tc375-bits")).arg("bits").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 3000);
    for l in text.lines() {
        let (what, bits) = l.split_once("- ").unwrap();
        let f: Vec<_> = what.splitn(4, ' ').collect();
        let data: Vec<u8> = (0..f[3].len() / 2).map(|i| u8::from_str_radix(&f[3][2 * i..2 * i + 2], 16).unwrap()).collect();
        let m = CanMessage { id: f[0].parse().unwrap(), flags: f[1].parse().unwrap(), len: f[2].parse().unwrap(), data: &data };
        let (nominal, fast) = m.wire_bits();
        assert_eq!(bits, format!("{nominal} {fast}"), "{l}");
    }
}

#[test]
fn it_has_the_current_protocol_header() {
    let read = |p: &str| std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(p)).unwrap();
    assert_eq!(read("fw/targets/tc375/bbench_protocol.h"), read("protocol/c/bbench_protocol.h"), "run bbench-protogen");
}
