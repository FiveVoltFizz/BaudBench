use bbench_probe_digilent::bbench_plugin_v1;
use bbench_protocol::{Deframer, Payload, StreamDesc, plugin::PLUGIN_ABI};
use std::ffi::{CStr, CString, c_char};

/// Host, plugin ABI, plugin and a stand-in for libdwf, end to end.
#[test]
fn streams_scaled_samples_and_marks_losses() {
    let exe = std::env::current_exe().unwrap();
    // How deep below the target folder tests are built depends on the version of cargo.
    let file = libloading::library_filename("mock_dwf");
    let mock = exe.ancestors().map(|d| d.join("examples").join(&file)).find(|p| p.is_file());
    let mock = mock.unwrap_or_else(|| panic!("cargo builds examples before tests, but none is above {}", exe.display()));
    // SAFETY: set before any other thread exists in this single-test binary.
    unsafe { std::env::set_var("BBENCH_DWF", &mock) };
    // SAFETY: follows the ABI contract.
    let api = unsafe { &*bbench_plugin_v1() };
    assert_eq!(api.abi, PLUGIN_ABI);
    let open = |uri: &str| {
        let (uri, mut err) = (CString::new(uri).unwrap(), [0 as c_char; 128]);
        let h = unsafe { (api.open)(uri.as_ptr(), err.as_mut_ptr(), err.len()) };
        (h, unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned())
    };
    let (h, e) = open("digilent://3");
    assert!(h.is_null() && e.contains("only 1 connected"), "{e}");
    let (h, e) = open("digilent://0?ch1=VDD&ch2=VIO");
    assert!(!h.is_null(), "{e}");
    let (mut rx, mut buf) = (Deframer::new(), vec![0u8; 4096]);
    let (mut volts, mut gaps, mut names) = (vec![], vec![], vec![]);
    let (mut scale, mut offset) = (0.0, 0.0);
    for _ in 0..12 {
        let n = unsafe { (api.read)(h, buf.as_mut_ptr(), buf.len()) };
        rx.feed(&buf[..n as usize], |f| {
            let f = f.unwrap();
            match f.decode().unwrap() {
                Payload::Hello(hello) => {
                    for s in hello.streams() {
                        names.push(s.name.to_owned());
                        let StreamDesc::Adc { scale_nano, offset_micro, .. } = s.desc else { panic!() };
                        (scale, offset) = (scale_nano as f64 * 1e-9, offset_micro as f64 * 1e-6);
                    }
                }
                Payload::Adc(a) if f.header.channel == 1 => volts.extend(a.samples().map(|s| s as f64 * scale + offset)),
                Payload::Gap(g) => gaps.push((f.header.channel, g.lost, g.start_ticks, f.header.ticks)),
                _ => {}
            }
        });
    }
    unsafe { (api.close)(h) };
    assert_eq!(names, ["VDD", "VIO"]);
    assert!(volts.len() >= 600 && volts.iter().all(|v| (v - 1.0).abs() < 1e-3), "raw 0 is the channel offset");
    assert_eq!(gaps[..2], [(0, 10, 1200, 1210), (1, 10, 1200, 1210)]);
}
