use bbench_probe_digilent::bbench_plugin_v1;
use bbench_protocol::{Deframer, FrameHeaderV1, FrameType, Payload, StreamDesc, encode_frame, plugin::PluginApi};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    time::{Duration, Instant},
};

fn open(api: &PluginApi, uri: &str) -> Result<*mut c_void, String> {
    let (uri, mut err) = (CString::new(uri).unwrap(), [0 as c_char; 160]);
    // SAFETY: follows the ABI contract.
    let h = unsafe { (api.open)(uri.as_ptr(), err.as_mut_ptr(), err.len()) };
    if h.is_null() { Err(unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned()) } else { Ok(h) }
}

/// Host, plugin ABI, plugin and a stand-in for libdwf with a Digital Discovery.
#[test]
fn records_edges_of_both_input_groups() {
    let exe = std::env::current_exe().unwrap();
    let file = libloading::library_filename("mock_dwf");
    let mock = exe.ancestors().map(|d| d.join("examples").join(&file)).find(|p| p.is_file());
    // SAFETY: set before any other thread exists in this single-test binary.
    unsafe { std::env::set_var("BBENCH_DWF", mock.expect("cargo builds examples before tests")) };
    // SAFETY: follows the ABI contract.
    let api = unsafe { &*bbench_plugin_v1() };

    assert_eq!(open(api, "digital-discovery://").unwrap_err(), "No Digital Discovery is connected");
    // SAFETY: as above.
    unsafe { std::env::set_var("BBENCH_MOCK_DD", "1") };
    assert_eq!(open(api, "digital-discovery://0").unwrap_err(), "Device 0 is not a Digital Discovery");
    assert!(open(api, "digital-discovery://?rate=900MHz").unwrap_err().contains("cannot sample at 900 MHz"));

    let h = open(api, "digital-discovery://?channels=DIN3=CLK,DIO38=R%26W&level=1.8V&rate=20MHz").unwrap();
    // It must not answer: nobody knows how long samples wait in USB buffers.
    let mut request = [0; 64];
    let n = encode_frame(FrameHeaderV1::new(FrameType::SyncReq, 0, 0, 0, 0), &[&[0; 8]], &mut request).unwrap();
    assert_eq!(unsafe { (api.write)(h, request.as_ptr(), n) }, n as isize);

    let (mut rx, mut buf) = (Deframer::new(), vec![0u8; 4096]);
    let (mut seen, mut gaps, mut frames, mut seq) = (vec![], vec![], 0, 0);
    let mut why = String::new();
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end, "it never stopped");
        let n = unsafe { (api.read)(h, buf.as_mut_ptr(), buf.len()) };
        let Ok(n) = usize::try_from(n) else { break };
        rx.feed(&buf[..n], |f| {
            let f = f.unwrap();
            assert_eq!(f.header.seq, seq);
            seq += 1;
            let t = f.header.ticks;
            match f.decode().unwrap() {
                Payload::Hello(hello) => {
                    assert_eq!((hello.device.name, hello.device.tick_hz, hello.device.flags), ("Digital Discovery", 20_000_000, 0));
                    let s = hello.streams().next().unwrap();
                    let StreamDesc::Gpio { width: 2, lines } = s.desc else { panic!() };
                    assert_eq!(lines, b"\x03CLK\x03R&W");
                }
                Payload::Edges(e) => {
                    frames += 1;
                    seen.push((t, e.initial));
                    seen.extend(e.iter().map(|(d, s)| (t + d, s)));
                }
                Payload::Gap(g) => gaps.push((g.lost, g.start_ticks, t)),
                Payload::Log { text, .. } => why = text.to_owned(),
                _ => panic!("unexpected frame"),
            }
        });
    }
    unsafe { (api.close)(h) };
    assert_eq!(why, "Recording ended: the instrument stopped recording");
    assert_eq!(gaps, [(500, 2000, 2500), (100, 4500, 4600)]);
    // Whatever was told about a moment has to be true, and every change has to be told.
    let truth = |t: u64| (t / 700 % 2) as u32 | ((t / 300 % 2) as u32) << 1;
    for &(t, s) in &seen {
        assert_eq!(s, truth(t), "at sample {t}");
    }
    let hidden = |t: u64| (2000..2500).contains(&t) || (4500..4600).contains(&t);
    for t in (1..8500).filter(|t| truth(*t) != truth(*t - 1) && !hidden(*t)) {
        assert!(seen.iter().any(|x| x.0 == t), "the change at sample {t} is missing");
    }
    assert!(frames <= 10, "quiet polls send nothing: {frames}");
}
