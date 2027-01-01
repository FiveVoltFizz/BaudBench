#[path = "gen/mod.rs"]
mod generate;
use bbench_protocol::*;
use generate::{hex, vectors};

fn root(p: &str) -> String {
    std::fs::read_to_string(format!("{}/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap().replace("\r\n", "\n")
}
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn crc_check_value() {
    assert_eq!(crc16(b"123456789"), 0x29B1);
}

#[test]
fn checked_in_artefacts_are_current() {
    assert_eq!(root("vectors/v1.json"), generate::vectors_json(), "run bbench-protogen");
    assert_eq!(root("c/bbench_protocol.h"), generate::c_header(), "run bbench-protogen");
}

#[test]
fn golden_vectors_decode_from_disk() {
    let json: serde_json::Value = serde_json::from_str(&root("vectors/v1.json")).unwrap();
    let mut stream = Vec::new();
    let all = json.as_array().unwrap();
    all.iter().for_each(|v| stream.extend(unhex(v["wire"].as_str().unwrap())));
    // One byte at a time: chunk boundaries must not matter.
    let (mut d, mut i) = (Deframer::new(), 0);
    for b in stream {
        d.feed(&[b], |f| {
            let (f, v) = (f.unwrap(), &all[i]);
            assert_eq!(f.header.ty as u64, v["type"].as_u64().unwrap());
            assert_eq!(f.header.ticks.to_string(), v["ticks"].as_str().unwrap());
            assert_eq!(hex(f.payload), v["payload"].as_str().unwrap());
            assert!(f.decode().is_some(), "{}", v["name"]);
            i += 1;
        });
    }
    assert_eq!(i, vectors().len());
}

#[test]
fn typed_payloads_round_trip() {
    let vs = vectors();
    let frame = |i: usize| Frame { header: vs[i].header, payload: &vs[i].payload };
    let Some(Payload::Hello(h)) = frame(0).decode() else { panic!() };
    assert_eq!((h.device.name, h.device.tick_hz, h.stream_count), ("bench-probe", 1_000_000, 3));
    let s: Vec<_> = h.streams().collect();
    assert_eq!(s[0].desc, StreamDesc::Uart { baud: 115_200 });
    let StreamDesc::Gpio { width: 4, lines } = s[1].desc else { panic!() };
    let mut r = Reader(lines);
    assert_eq!([r.str8(), r.str8()], [Some("nRST"), Some("PGOOD")]);
    assert_eq!(s[2].name, "VDD_3V3");
    let Some(Payload::Edges(e)) = frame(4).decode() else { panic!() };
    assert_eq!(e.iter().collect::<Vec<_>>(), [(10, 0b1110), (300, 0b1111), (20_300, 0b0111)]);
    let Some(Payload::Adc(a)) = frame(5).decode() else { panic!() };
    assert_eq!(a.samples().collect::<Vec<_>>(), [0, 1, 2047, 2048, 4095]);
}

#[test]
fn can_messages_round_trip() {
    let vs = vectors();
    let find = |n: &str| vs.iter().find(|v| v.name == n).map(|v| Frame { header: v.header, payload: &v.payload }.decode().unwrap());
    let Some(Payload::Hello(h)) = find("hello_can") else { panic!() };
    assert_eq!(h.streams().next().unwrap().desc, StreamDesc::Can { bitrate: 500_000, data_bitrate: 2_000_000 });
    let Some(Payload::Can(c)) = find("can_five") else { panic!() };
    let m: Vec<_> = c.iter().collect();
    assert_eq!(m.iter().map(|x| x.0).collect::<Vec<_>>(), [0, 300, 300, 1_000, 1_500]);
    assert_eq!((m[0].1.id, m[0].1.data), (0x0C0, &[0x1A, 0xF8, 0x00, 0x7D][..]));
    assert_eq!((m[2].1.len, m[2].1.data.len()), (8, 0), "a request carries nothing");
    assert!(m[3].1.is(can_flags::ERROR) && m[3].1.id == can_error::ACK as u32);
    assert_eq!(m[4].1.data, b"twelve bytes");

    let mut w = CanWriter::new();
    let full = CanMessage { id: 1, flags: can_flags::FD, len: 64, data: &[7; 64] };
    let n = (0..).take_while(|i| w.push(*i, &full)).count();
    assert_eq!((n, w.count() as usize), (14, 14));
    w.clear();
    assert!(w.push(5, &full) && w.start_ticks() == 5);
}

#[test]
fn network_settings_are_checked_and_stay_out_of_logs() {
    let vs = vectors();
    let find = |n: &str| vs.iter().find(|v| v.name == n).map(|v| Frame { header: v.header, payload: &v.payload }.decode().unwrap());
    let Some(Payload::NetStatus(s)) = find("net_status_online") else { panic!() };
    assert_eq!((s.state, s.ip, s.port), (net_state::ONLINE, [192, 168, 1, 50], 7373));
    let Some(Payload::NetConfig(c)) = find("net_config") else { panic!() };
    assert_eq!((c.ssid, c.password), ("bench", "not-a-secret"));
    assert!(!format!("{c:?}").contains("secret"));

    let ok = |ssid: &str, password: &str| NetConfig { ssid, password }.write(&mut [0; NetConfig::MAX_LEN]).is_some();
    assert!(ok("", "") && ok("open network", "") && ok(&"n".repeat(32), &"p".repeat(63)));
    assert!(!ok("bench", "short") && !ok("bench", &"p".repeat(64)) && !ok(&"n".repeat(33), "") && !ok("", "password"));
}

#[test]
fn resynchronises_after_corruption() {
    let v = &vectors()[3];
    let mut wire = [0u8; MAX_WIRE];
    let n = encode_frame(v.header, &[&v.payload], &mut wire).unwrap();
    let mut stream = b"ESP-ROM:esp32s3 boot noise\0".to_vec();
    let mut bad = wire[..n].to_vec();
    bad[9] ^= 0x40;
    if bad[9] == 0 {
        bad[9] = 1;
    }
    stream.extend(bad);
    stream.extend(vec![7u8; 5000]); // runaway garbage longer than any frame
    stream.push(0);
    stream.extend(&wire[..n]);
    let (mut good, mut errs) = (0, 0);
    Deframer::new().feed(&stream, |f| if f.is_ok() { good += 1 } else { errs += 1 });
    assert_eq!((good, errs), (1, 3));
}

/// Pseudo-random fuzz: decoding arbitrary bytes must never panic.
#[test]
fn hostile_input_never_panics() {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..50_000 {
        let n = rnd() as usize % 64;
        let payload: Vec<u8> = (0..n).map(|_| rnd() as u8).collect();
        let ty = FrameType::ALL[rnd() as usize % FrameType::ALL.len()].0;
        let f = Frame { header: FrameHeaderV1::new(ty, 0, 0, 0, 0), payload: &payload };
        match f.decode() {
            Some(Payload::Hello(h)) => {
                h.streams().count();
            }
            Some(Payload::Edges(e)) => {
                e.iter().count();
            }
            Some(Payload::Adc(a)) => {
                a.samples().count();
            }
            Some(Payload::Can(c)) => c.iter().for_each(|(_, m)| _ = m.wire_bits()),
            _ => {}
        }
        Deframer::new().feed(&payload, |_| {});
    }
}

/// The generated C encoder must produce byte-identical frames.
#[test]
#[cfg(unix)]
fn c_encoder_matches_vectors() {
    use std::process::Command;
    let dir = std::env::temp_dir().join(format!("bbench-c-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut src =
        String::from("#include <stdio.h>\n#include \"bbench_protocol.h\"\nint main(void){static uint8_t o[BB_MAX_WIRE];size_t n;\n");
    for (i, v) in vectors().iter().enumerate() {
        let p = v.payload.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(",");
        let h = &v.header;
        src += &format!(
            "{{static const uint8_t p{i}[]={{{}}};bb_frame_header_v1_t h={{0,{},{},{},{},0,{}ull}};n=bb_encode_frame(h,p{i},{},o);for(size_t k=0;k<n;k++)printf(\"%02x\",o[k]);puts(\"\");}}\n",
            if p.is_empty() { "0" } else { &p },
            h.ty,
            h.channel,
            h.flags,
            h.seq,
            h.ticks,
            v.payload.len()
        );
    }
    src += "return 0;}\n";
    std::fs::write(dir.join("t.c"), src).unwrap();
    let Ok(st) = Command::new("cc")
        .args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(format!("{}/c", env!("CARGO_MANIFEST_DIR")))
        .arg("-o")
        .arg(dir.join("t"))
        .arg(dir.join("t.c"))
        .status()
    else {
        eprintln!("no C compiler, skipping");
        return;
    };
    assert!(st.success());
    let out = Command::new(dir.join("t")).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(&root("vectors/v1.json")).unwrap();
    for (line, v) in text.lines().zip(json.as_array().unwrap()) {
        assert_eq!(line, v["wire"].as_str().unwrap(), "{}", v["name"]);
    }
    assert_eq!(text.lines().count(), vectors().len());
    let _ = std::fs::remove_dir_all(dir);
}
