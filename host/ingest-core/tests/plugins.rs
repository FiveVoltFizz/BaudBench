//! The plugins in `plugins/`, run as real processes through the same path as in the app.

use bbench_ingest::{Engine, check::check, plugin, session::Source, session::StreamData};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    process::Command,
    sync::Once,
    time::{Duration, Instant},
};

/// Points the search at the repository's plugins. False without Python, where there is nothing to run.
fn ready() -> bool {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        // SAFETY: every test goes through here before it starts a thread or reads the environment.
        unsafe { std::env::set_var("BBENCH_PLUGIN_DIR", dir) };
    });
    let found = ["python3", "py"].iter().any(|p| Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()));
    if !found {
        eprintln!("skipped: Python is not installed");
    }
    found
}

fn until(e: &Engine, what: &str, ok: impl Fn(&Source) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !e.session.read().unwrap().sources.first().is_some_and(&ok) {
        let detail = e.session.read().unwrap().sources.first().map(|s| (s.detail.clone(), s.note.clone()));
        assert!(Instant::now() < end, "timed out waiting for {what}: {detail:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_template_keeps_the_contract() {
    if !ready() {
        return;
    }
    assert!(plugin::installed().problems.is_empty(), "{:?}", plugin::installed().problems);
    let r = check("template://demo?rate=50", 1.0).unwrap();
    assert!(r.errors.is_empty() && r.warnings.is_empty(), "{:?} {:?}", r.errors, r.warnings);
    assert!(r.facts.iter().any(|f| f.starts_with("FAN: ")), "{:?}", r.facts);
}

#[test]
fn a_plugin_that_fails_says_why() {
    if !ready() {
        return;
    }
    let mut e = Engine::new().unwrap();
    e.connect("template://demo?rate=-1").unwrap();
    until(&e, "the reason", |s| s.detail.ends_with("My instrument stopped: rate must be above 0"));
    let r = check("template://demo?rate=0", 1.0).unwrap();
    assert!(r.errors.iter().any(|e| e.contains("rate must be above 0")), "{:?}", r.errors);
    let e = check("nonsense://", 1.0).err().unwrap();
    assert!(e.to_string().contains("no plugin for nonsense://"));
}

/// Answers like a DS1054Z: 1200 bytes per screen, 1 us apart, 40 mV per step.
fn fake_scope() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut reads = 0u8;
            for line in BufReader::new(s.try_clone().unwrap()).lines() {
                let Ok(line) = line else { break };
                let answer = match line.as_str() {
                    "*IDN?" => b"RIGOL TECHNOLOGIES,DS1054Z,SECRETSERIAL,00.04.04\n".to_vec(),
                    ":WAV:PRE?" => b"0,0,1200,1,1.000000e-06,-6.0e-04,0,4.000000e-02,0,127\n".to_vec(),
                    ":WAV:DATA?" => {
                        // Two different screens, then a stopped scope.
                        reads = (reads + 1).min(2);
                        let mut b = b"#9000001200".to_vec();
                        b.extend((0..1200).map(|i| if i < 600 { 127 } else { 127 + 50 * reads }));
                        b.push(b'\n');
                        b
                    }
                    _ => continue,
                };
                if s.write_all(&answer).is_err() {
                    break;
                }
            }
        }
    });
    port
}

#[test]
fn an_oscilloscope_over_the_network() {
    if !ready() {
        return;
    }
    let uri = format!("scpi-scope://127.0.0.1:{}?ch1=VDD", fake_scope());
    let mut e = Engine::new().unwrap();
    e.connect(&uri).unwrap();
    let samples = |s: &Source| match s.streams.first().map(|s| &s.data) {
        Some(StreamData::Adc(a)) => a.raw().len(),
        _ => 0,
    };
    until(&e, "two captures", |s| samples(s) >= 2400);
    std::thread::sleep(Duration::from_millis(300));
    let s = e.session.read().unwrap();
    let src = &s.sources[0];
    assert_eq!((src.name.as_str(), src.firmware.as_str()), ("Rigol DS1054Z", "00.04.04"), "the serial number stays out of recordings");
    let StreamData::Adc(a) = &src.streams[0].data else { panic!() };
    assert_eq!(a.raw().len(), 2400, "the same screen again is not a new capture");
    assert!(a.segments.iter().all(|s| (s.dt - 1000.0).abs() < 1e-9));
    for (i, v) in [(0, 0.0), (599, 0.0), (600, 2.0), (1200, 0.0), (1800, 4.0)] {
        assert!((a.volts(a.raw()[i]) - v).abs() < 0.002, "sample {i} is {}", a.volts(a.raw()[i]));
    }
}

/// Any board that prints lines works over a plain link, without a plugin.
#[test]
fn json_lines_over_tcp() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut asked = String::new();
        BufReader::new(s.try_clone().unwrap()).read_line(&mut asked).unwrap();
        assert_eq!(asked, "{\"do\":\"hello\"}\n");
        s.write_all(
            b"half a line}\n{\"hello\":{\"name\":\"ESP\",\"streams\":[{\"kind\":\"logic\",\"name\":\"io\",\"lines\":[\"nRST\"]}]}}\n",
        )
        .unwrap();
        for i in 0..400 {
            s.write_all(format!("{{\"stream\":\"io\",\"state\":{}}}\n", i / 20 % 2).as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let mut e = Engine::new().unwrap();
    e.connect(&format!("tcp://127.0.0.1:{port}?speaks=lines")).unwrap();
    until(&e, "edges", |s| matches!(s.streams.first().map(|s| &s.data), Some(StreamData::Gpio(g)) if g.t.len() > 3));
    let s = e.session.read().unwrap();
    assert_eq!((s.sources[0].name.as_str(), s.sources[0].note.as_str()), ("ESP", ""));
}

/// Binary frames with the mistakes that are easy to make when writing them by hand.
#[test]
fn the_check_finds_broken_frames() {
    use bbench_protocol::*;
    ready();
    let run = |hz: u32, seq_step: u16, channel: u8| {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let (t0, mut seq) = (Instant::now(), 0u16);
            let mut send = |ty, ch, body: &[u8]| {
                let mut wire = [0; MAX_WIRE];
                let us = t0.elapsed().as_micros() as u64;
                let n = encode_frame(FrameHeaderV1::new(ty, ch, 0, seq, us), &[body], &mut wire).unwrap();
                seq = seq.wrapping_add(seq_step);
                s.write_all(&wire[..n]).is_ok()
            };
            let info = DeviceInfo { flags: 0, tick_hz: hz, boot_id: 7, uid: [0; 8], name: "Mine", firmware: "" };
            let mut b = [0; MAX_PAYLOAD];
            let mut m = ManifestWriter::new(&mut b, &info);
            m.adc_in(1, "TORQUE", "Nm", 12, 1_000_000, 0);
            let n = m.finish().unwrap();
            send(FrameType::Hello, 0, &b[..n]);
            // One sample lasting 10 ms.
            while send(FrameType::Adc, channel, &[&(10_000u32 << 8).to_le_bytes()[..], &[1, 0]].concat()) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        check(&format!("tcp://127.0.0.1:{port}"), 2.0).unwrap().errors
    };
    let [good, clock, seq, channel] = std::thread::scope(|s| {
        [(1_000_000, 1, 1), (2_000_000, 1, 1), (1_000_000, 2, 1), (1_000_000, 1, 9)]
            .map(|(a, b, c)| s.spawn(move || run(a, b, c)))
            .map(|t| t.join().unwrap())
    });
    assert!(good.is_empty(), "{good:?}");
    let measured = clock.first().and_then(|e| e.strip_prefix("the clock is announced as 2000000 Hz but runs at about ")?.split(' ').next());
    let hz: f64 = measured.and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{clock:?}"));
    assert!(clock.len() == 1 && (hz / 1e6 - 1.0).abs() < 0.15, "{clock:?}");
    assert!(seq.len() == 1 && seq[0].contains("seq must count"), "{seq:?}");
    assert!(channel.len() == 1 && channel[0].contains("channel 9"), "{channel:?}");
}
