//! The checked-in recordings are the contract between firmware, host and UI.

use bbench_ingest::{Ns, Session, clock::Quality, protocol::gap_reason, record, session::StreamData};
use std::path::PathBuf;

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
}
fn load(name: &str) -> Session {
    let l = record::read(&path(name)).unwrap();
    assert!(l.damage.is_none());
    Session::from_records(&l.records)
}
fn titles(s: &Session, incident: usize) -> Vec<String> {
    s.incidents()[incident].members.iter().map(|&i| s.analyzer.findings[i].title.clone()).collect()
}
fn gpio(s: &Session, src: usize) -> (usize, &bbench_ingest::store::EdgeStore) {
    s.sources[src]
        .streams
        .iter()
        .enumerate()
        .find_map(|(i, st)| if let StreamData::Gpio(g) = &st.data { Some((i, g)) } else { None })
        .unwrap()
}

/// `exp` and `sin` round differently between platforms, so byte equality is only
/// checked where the fixtures were made.
#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn fixtures_are_reproducible() {
    use bbench_ingest::sim::{self, Role};
    let want = record::read(&path("brownout-bootloop.bbench")).unwrap().records;
    assert!(sim::generate("brownout-bootloop", &[Role::Board, Role::Logic], 1, 6.0).unwrap() == want, "run `bbench fixtures fixtures`");
}

#[test]
fn brownout_is_traced_from_rail_to_reset_to_console() {
    let s = load("brownout-bootloop.bbench");
    let chain = s
        .incidents()
        .iter()
        .position(|i| s.analyzer.findings[i.members[0]].title.starts_with("VDD_3V3 sagged"))
        .expect("the sag is the root cause");
    let t = titles(&s, chain);
    assert!(t[1].contains("nRST asserted") && t.iter().any(|x| x.contains("BROWNOUT_RST")), "{t:?}");
    assert!(s.analyzer.findings.iter().any(|f| f.title.starts_with("Boot loop")));
}

/// The headline claim: two probes with unrelated, drifting clocks agree on when
/// a shared net moved, to within the error they report.
#[test]
fn independent_probes_agree_on_shared_edges() {
    let s = load("brownout-bootloop.bbench");
    let resets = |src: usize| -> Vec<Ns> {
        let (_, g) = gpio(&s, src);
        let bit = g.names.iter().position(|n| n == "nRST").unwrap();
        g.transitions(bit, 0..Ns::MAX).map(|(t, _)| s.sources[src].clock.to_session(t)).collect()
    };
    let (a, b) = (resets(0), resets(1));
    assert_eq!(a.len(), b.len());
    assert!(a.len() >= 6);
    let bound = s.mutual_error(0, 1);
    assert!(bound < 500_000, "{bound}");
    for (x, y) in a.iter().zip(&b) {
        assert!((x - y).abs() <= bound, "{x} vs {y}, bound {bound}");
    }
    let Quality::Synced { skew_ppm, .. } = s.sources[0].clock.quality() else { panic!() };
    assert!((skew_ppm + 38.0).abs() < 15.0, "simulated at +38 ppm, corrected by {skew_ppm}");
}

/// Without SYNC a probe is late by its link latency; a shared net fixes that.
#[test]
fn unsynced_probe_aligns_on_a_shared_net() {
    let mut records = record::read(&path("brownout-bootloop.bbench")).unwrap().records;
    let is_sync = |raw: &[u8]| raw[1] == bbench_ingest::protocol::FrameType::Sync as u8;
    records.retain(|r| !matches!(r, record::Record::Frame { src: 1, raw, .. } if is_sync(raw)));
    let mut s = Session::from_records(&records);
    assert_eq!(s.sources[1].clock.quality(), Quality::Unsynced);
    let (net, by) = s.suggest_alignment(1).unwrap();
    assert!(["nRST", "WIFI_EN"].contains(&net.as_str()), "a quiet net is preferred over the busy bus, got {net}");
    s.apply(&record::Record::Align { src: 1, by_ns: by });
    let first = |s: &Session, i: usize| {
        let (_, g) = gpio(s, i);
        s.sources[i].clock.to_session(g.transitions(0, 0..Ns::MAX).nth(1).unwrap().0)
    };
    assert!((first(&s, 0) - first(&s, 1)).abs() < 400_000);
}

#[test]
fn a_removed_probe_leaves_nothing_behind_until_it_returns() {
    use bbench_ingest::{decode::Decoders, record::Record};
    let mut s = load("brownout-bootloop.bbench");
    let arrange = |s: &mut Session, src, at| s.apply(&Record::Arrange { src, at });
    let everything = s.incidents().len();
    let from =
        |s: &Session, i| s.incidents().iter().flat_map(|x| &x.members).filter(|m| s.analyzer.findings[**m].place.source == i).count();
    let mut d = Decoders::default();
    while !d.update(&s) {}
    assert!(d.buses.iter().all(|b| b.source == 0), "the second probe sees the same bus");

    arrange(&mut s, 1, Some(0));
    assert_eq!((s.order.as_slice(), s.incidents().len()), (&[1, 0][..], everything));
    arrange(&mut s, 0, None);
    assert_eq!(s.order, [1]);
    assert!(from(&s, 0) == 0 && from(&s, 1) > 0);
    while !d.update(&s) {}
    assert!(d.buses.iter().any(|b| b.source == 1), "now the second probe has to show the bus");
    // Data that is still on its way changes nothing, and neither does a place that is not there.
    s.apply(&Record::Link { src: 0, rx_ns: 0, state: record::LinkState::Closed, detail: String::new() });
    arrange(&mut s, 9, Some(0));
    assert_eq!(s.order, [1]);
    arrange(&mut s, 0, Some(200));
    assert_eq!((s.order.as_slice(), s.incidents().len()), (&[1, 0][..], everything));
}

#[test]
fn stuck_bus_explains_the_timeouts() {
    let s = load("i2c-stuck-bus.bbench");
    let all: Vec<_> = (0..s.incidents().len()).map(|i| titles(&s, i)).collect();
    assert!(all.iter().any(|t| t[0] == "SDA stuck low" && t.iter().any(|x| x.contains("transaction timeout"))), "{all:?}");
}

#[test]
fn shorted_rail_is_named() {
    let s = load("shorted-rail.bbench");
    assert!(s.analyzer.findings.iter().any(|f| f.title == "VCORE_1V2 never starts"));
}

#[test]
fn healthy_board_raises_no_alarm() {
    let s = load("healthy-boot.jsonl");
    let f = &s.analyzer.findings;
    assert!(f.is_empty(), "{:?}", f.iter().map(|f| &f.title).collect::<Vec<_>>());
    assert!(s.sources[0].streams.iter().all(|s| s.gaps.is_empty()));
}

#[test]
fn every_lost_byte_is_accounted_for() {
    let s = load("link-overrun.bbench");
    let src = &s.sources[0];
    let reasons: Vec<u8> = src.streams.iter().flat_map(|s| &s.gaps).map(|g| g.reason).collect();
    assert!(reasons.contains(&gap_reason::RING_OVERFLOW) && reasons.contains(&gap_reason::LINK_LOSS));
    assert!(src.lost_frames > 0);
    assert!(s.analyzer.findings.is_empty(), "a hole in the data is not a fault on the board");
    // Rails are sampled at a fixed rate, so samples present plus samples lost must
    // cover the whole recording.
    for st in &src.streams {
        let StreamData::Adc(a) = &st.data else { continue };
        let missing: Ns = st.gaps.iter().map(|g| g.t1 - g.t0).sum();
        let present: f64 = a.segments.iter().map(|s| s.len as f64 * s.dt).sum();
        let total = (a.segments.last().unwrap().end() - a.segments[0].t0) as f64;
        assert!(present + missing as f64 >= total * 0.999, "{}: {present} + {missing} < {total}", st.name);
    }
}

#[test]
fn live_engine_saves_what_it_showed() {
    let mut e = bbench_ingest::Engine::new().unwrap();
    e.connect("sim://healthy-boot").unwrap();
    let lines = |s: &Session| {
        s.sources[0]
            .streams
            .iter()
            .filter_map(|s| if let StreamData::Uart(u) = &s.data { Some(u.lines.len()) } else { None })
            .sum::<usize>()
    };
    let synced = |s: &Session| matches!(s.sources[0].clock.quality(), Quality::Synced { .. });
    // About a second, but a busy computer may need longer.
    let start = std::time::Instant::now();
    loop {
        let s = e.session.read().unwrap();
        if !s.sources.is_empty() && synced(&s) && lines(&s) > 5 {
            break;
        }
        drop(s);
        assert!(start.elapsed().as_secs() < 20, "the simulated probe never got going");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let out = std::env::temp_dir().join(format!("bbench-live-{}.bbench", std::process::id()));
    e.save(&out).unwrap();
    let saved = Session::from_records(&record::read(&out).unwrap().records);
    std::fs::remove_file(&out).unwrap();
    let live = e.session.read().unwrap();
    assert!(synced(&saved));
    assert_eq!(saved.sources[0].streams.len(), live.sources[0].streams.len());
    assert!(lines(&saved) > 5);
}

#[test]
fn a_probe_on_a_cable_joins_a_network() {
    use bbench_protocol::net_state;
    let mut e = bbench_ingest::Engine::new().unwrap();
    let src = e.connect("sim://healthy-boot?wifi").unwrap();
    let until = |what: &str, ok: &dyn Fn(&bbench_ingest::session::Source) -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !e.session.read().unwrap().sources.get(src).is_some_and(ok) {
            assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    until("HELLO", &|s| s.takes_network() && s.net.is_some_and(|n| n.state == net_state::OFF));
    assert!(e.set_network(src, "bench", "short").is_err());
    e.set_network(src, "missing", "").unwrap();
    until("the failure", &|s| s.net.is_some_and(|n| n.state == net_state::FAILED) && s.network_uri().is_none());
    e.set_network(src, "bench", "not-a-secret").unwrap();
    until("the address", &|s| s.network_uri().as_deref() == Some("tcp://192.0.2.10:7373"));

    // Recordings get shared, so neither the name nor the password may end up in one.
    let out = std::env::temp_dir().join(format!("bbench-net-{}.bbench", std::process::id()));
    e.save(&out).unwrap();
    let raw = std::fs::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    assert!(![&b"not-a-secret"[..], b"missing"].iter().any(|s| raw.windows(s.len()).any(|w| w == *s)));
}

/// Each session writes to a file of its own, even if many start at the same moment.
#[test]
fn sessions_never_share_a_file() {
    let start = std::sync::Barrier::new(16);
    for round in 0..20 {
        std::thread::scope(|s| {
            for i in 0..16 {
                let start = &start;
                s.spawn(move || {
                    start.wait();
                    let e = bbench_ingest::Engine::new().unwrap();
                    start.wait();
                    e.marker(i, format!("mine {i}"));
                    let out = std::env::temp_dir().join(format!("bbench-own-{}-{round}-{i}.bbench", std::process::id()));
                    e.save(&out).unwrap();
                    start.wait(); // until all have saved, as dropping deletes the file
                    let saved = record::read(&out).unwrap();
                    std::fs::remove_file(&out).unwrap();
                    assert_eq!(saved.records, [record::Record::Marker { t_ns: i, text: format!("mine {i}") }]);
                });
            }
        });
    }
}

/// Wires, probe firmware, frames and decoders together: what the board sent is read back.
#[test]
fn every_bus_of_the_simulated_board_is_read() {
    use bbench_ingest::decode::{Decoders, Format, Protocol};
    let records = bbench_ingest::sim::generate("bus-traffic", &[bbench_ingest::sim::Role::Board], 7, 4.0).unwrap();
    let mut s = Session::default();
    let mut d = Decoders::default();
    for (i, r) in records.iter().enumerate() {
        s.apply(r);
        if i % 50 == 0 {
            d.update(&s); // as the app does while data arrives
        }
    }
    assert!(d.update(&s));
    let text = |name: &str, f: Format| -> Vec<String> {
        let b = d.buses.iter().find(|b| b.protocol().name() == name).unwrap();
        (0..b.len()).map(|i| b.describe(b.packet(i).unwrap(), f)).collect()
    };
    assert_eq!(d.buses.len(), 4);
    let i2c = text("I²C", Format::Hex);
    assert!(i2c.len() > 100 && i2c.chunks(2).all(|c| c[0] == "write 0x48  00" && c[1].starts_with("read 0x48  19 ")), "{i2c:?}");
    let spi = text("SPI", Format::Hex);
    assert_eq!(spi[0], "MOSI 9F 00 00 00   MISO FF EF 40 18");
    assert!(spi[1].ends_with("42 61 75 64 42 6E 63 68"), "{}", spi[1]);
    let uart = text("UART", Format::Ascii);
    assert_eq!(uart[..3], ["flash: probing\\r\\n", "flash: W25Q128, 16 MB\\r\\n", "rpm=1180\\r\\n"]);
    let mdio = text("MDIO", Format::Hex);
    assert_eq!(mdio[0], "read PHY 1 reg 1 Status = 0x7949, link down");
    assert!(mdio.iter().any(|l| l.ends_with("no PHY answered")));
    assert!(mdio.last().unwrap().ends_with("link up"));
    let found = |name| d.buses.iter().find(|b| b.protocol().name() == name).unwrap().measured();
    assert_eq!((found("UART"), found("SPI")), (Some(19_200), Some(0)));
    let clean = d.buses.iter().filter(|b| !matches!(b.protocol(), Protocol::Mdio { .. }));
    assert!(clean.clone().all(|b| b.problems() == 0));
}

#[test]
fn a_hung_transfer_is_the_last_thing_on_the_bus() {
    use bbench_ingest::decode::{Decoders, Format};
    let s = load("i2c-stuck-bus.bbench");
    let mut d = Decoders::default();
    assert!(d.update(&s));
    let b = &d.buses[0];
    let last = b.describe(b.packet(b.len()).expect("still open"), Format::Hex);
    assert!(last.starts_with("read 0x48  19") && last.contains("no stop for"), "{last}");
}

#[test]
fn the_list_of_a_live_session_is_saved_with_it() {
    let mut e = bbench_ingest::Engine::new().unwrap();
    for uri in ["sim://brownout-bootloop", "sim://brownout-bootloop?probe=logic"] {
        e.connect(uri).unwrap();
    }
    let wait = |what: &dyn Fn(&Session) -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !what(&e.session.read().unwrap()) {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    wait(&|s| s.sources.len() == 2 && s.sources.iter().all(|x| x.frames > 0));
    e.arrange(1, Some(0));
    e.arrange(0, None);
    wait(&|s| s.order == [1] && s.sources[0].state == record::LinkState::Closed);
    assert_eq!(e.session.read().unwrap().sources[1].state, record::LinkState::Up, "the other one goes on");
    let file = std::env::temp_dir().join(format!("bbench-order-{}.bbench", std::process::id()));
    e.save(&file).unwrap();
    let s = Session::from_records(&record::read(&file).unwrap().records);
    std::fs::remove_file(file).unwrap();
    assert_eq!((s.order.as_slice(), s.sources.len()), (&[1][..], 2));
    assert!(s.sources[0].frames > 0, "what it recorded is kept");
}

#[test]
fn a_dropped_can_node_leads_back_to_the_supply() {
    use bbench_ingest::can::CanId;
    let s = Session::from_records(&bbench_ingest::sim::generate("can-dropout", &[bbench_ingest::sim::Role::Board], 3, 8.0).unwrap());
    let (i, c) = s.sources[0]
        .streams
        .iter()
        .enumerate()
        .find_map(|(i, x)| if let StreamData::Can(c) = &x.data { Some((i, c)) } else { None })
        .unwrap();
    assert!(s.sources[0].streams[i].gaps.is_empty() && c.messages.len() > 1500);
    assert!(c.messages.windows(2).all(|w| w[1].t0 >= w[0].t0 && w[1].t0 - w[0].t1 > -2_000), "one message at a time");
    let id = |id| CanId { extended: false, id };
    assert!((9_900_000..10_100_000).contains(&c.ids[&id(0x0C0)].cycle().unwrap()), "the interruption does not count");

    let titles: Vec<_> = s.analyzer.findings.iter().map(|f| f.title.as_str()).collect();
    let n = |t: &str| titles.iter().filter(|x| x.contains(t)).count();
    assert_eq!((n("Errors on vehicle"), n("0C0 stopped"), n("0C8 stopped"), n("7E8 stopped")), (2, 2, 2, 0), "{titles:?}");
    assert_eq!(n(" stopped"), 4, "{titles:?}");
    let inc = s.incidents();
    let first = inc.iter().find(|x| x.members.len() > 3).expect("one incident from rail to console");
    let f: Vec<_> = first.members.iter().map(|&i| &s.analyzer.findings[i]).collect();
    assert!(f[0].title.starts_with("VBUS_5V sagged") && f.iter().any(|f| f.title.contains("0x0C0 timeout")), "{f:#?}");
}
