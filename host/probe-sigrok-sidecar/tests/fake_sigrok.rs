//! Runs the real worker against a stand-in for sigrok-cli.
#![cfg(unix)]
use bbench_core_proto::protocol::{Deframer, FrameHeaderV1, FrameType, Payload, encode_frame};
use std::{
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// An executable script in a folder of its own.
fn fake(name: &str, script: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("bbench-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("sigrok-cli");
    std::fs::write(&exe, format!("#!/bin/sh\ncd '{}'\n{script}\n", dir.display())).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, exe)
}
fn worker(exe: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_bbench-probe-sigrok"));
    c.env("SIGROK_CLI", exe).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

#[test]
fn raw_samples_become_timed_edges() {
    let dir = std::env::temp_dir().join(format!("bbench-sigrok-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("sigrok-cli");
    // 100 samples low, 50 high on D1 (D2 toggles but is not selected), then low.
    let script = format!(
        "#!/bin/sh\necho \"$@\" > '{}/args'\nhead -c 100 /dev/zero\nhead -c 50 /dev/zero | tr '\\0' '\\006'\nhead -c 100 /dev/zero\n",
        dir.display()
    );
    std::fs::write(&fake, script).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_bbench-probe-sigrok"))
        .arg("sigrok://fx2lafw?rate=1000000&channels=D0=SCL,D1=SDA")
        .env("SIGROK_CLI", &fake)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Closing stdin tells the worker to quit, so hold it open until it is done.
    let stdin = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    assert_eq!(args.trim(), "-d fx2lafw -c samplerate=1000000 -C D0,D1 --continuous -O binary");
    let (mut edges, mut hello) = (vec![], false);
    Deframer::new().feed(&out.stdout, |f| {
        let f = f.unwrap();
        match f.decode() {
            Some(Payload::Hello(h)) => hello = h.device.tick_hz == 1_000_000,
            Some(Payload::Edges(e)) => edges.extend(e.iter().map(|(d, s)| (f.header.ticks + d, s))),
            _ => {}
        }
    });
    std::fs::remove_dir_all(dir).unwrap();
    assert!(hello);
    assert_eq!(edges, [(100, 0b10), (150, 0)]);
    assert!(!out.status.success(), "a finished stream is reported, not mistaken for silence");
}

#[test]
fn scanning_lists_real_devices() {
    let fake = std::env::temp_dir().join(format!("bbench-sigrok-scan-{}", std::process::id()));
    let answer = "The following devices were found:\ndemo - Demo device with 13 channels: D0\nfx2lafw:conn=1.5 - sigrok FX2 \"8ch\" with 8 channels: D0 D1";
    std::fs::write(&fake, format!("#!/bin/sh\ncat <<'END'\n{answer}\nEND\n")).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bbench-probe-sigrok")).arg("--scan").env("SIGROK_CLI", &fake).output().unwrap();
    std::fs::remove_file(fake).unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "{\"target\":\"fx2lafw:conn=1.5\",\"label\":\"sigrok FX2 \\\"8ch\\\"\"}\n");
}

/// sigrok-cli takes the end of its input for a key press and stops, so its input
/// has to stay open while it runs and get a key press at the end.
#[test]
fn capture_runs_until_the_app_lets_go() {
    let (dir, exe) = fake(
        "keys",
        "echo \"$@\" > args\n(while :; do head -c 1000 /dev/zero; sleep 0.02; done) &\nhead -c 1 > key\nkill $!\necho stopped > stopped",
    );
    let mut child = worker(&exe).args(["--fx2", "fx2://?rate=24MHz&channels=D2=CLK"]).spawn().unwrap();
    let mut out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut all = vec![];
        out.read_to_end(&mut all).map(|_| all)
    });
    let mut request = [0; 64];
    let n = encode_frame(FrameHeaderV1::new(FrameType::SyncReq, 0, 0, 0, 0), &[&[0; 8]], &mut request).unwrap();
    child.stdin.as_mut().unwrap().write_all(&request[..n]).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(child.try_wait().unwrap().is_none(), "still capturing");
    assert!(!dir.join("stopped").exists());
    let t = Instant::now();
    drop(child.stdin.take());
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if t.elapsed() > Duration::from_millis(450) {
            child.kill().unwrap();
            panic!("the app gives it only half a second");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(status.success());
    let (mut hello, mut sync) = (0, 0);
    Deframer::new().feed(&reader.join().unwrap().unwrap(), |f| match f.unwrap().decode() {
        Some(Payload::Hello(_)) => hello += 1,
        Some(Payload::Sync(_)) => sync += 1,
        _ => {}
    });
    assert!(hello > 0);
    assert_eq!(sync, 0, "samples are late by an unknown time, so it must not pose as synchronised");
    assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap().trim(), "-d fx2lafw -c samplerate=24000000 -C D2 --continuous -O binary");
    assert!(dir.join("stopped").exists(), "it was asked to stop, not killed");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_reason_comes_last() {
    let (dir, exe) = fake("none", "echo 'cli: No devices found.' >&2; exit 1");
    let mut child = worker(&exe).arg("fx2://").spawn().unwrap();
    let stdin = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    std::fs::remove_dir_all(dir).unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.lines().last().unwrap().starts_with("no analyzer found. Check that it is plugged in"), "{err}");
}

/// The first search loads the firmware, after which the analyzer has a new address.
#[test]
fn a_freshly_plugged_in_analyzer_is_searched_for_again() {
    let line = |a: &str| format!("fx2lafw:conn={a} - Saleae Logic with 8 channels: D0 D1 D2 D3 D4 D5 D6 D7");
    let (dir, exe) = fake(
        "fresh",
        &format!("echo \"$@\" >> args\nif [ -f seen ]; then echo '{}'; else touch seen; echo '{}'; fi", line("1.7"), line("1.255")),
    );
    let one = worker(&exe).args(["--fx2", "--scan"]).output().unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap(), "-d fx2lafw --scan\n-d fx2lafw --scan\n");
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(String::from_utf8(one.stdout).unwrap(), "{\"target\":\"\",\"label\":\"Saleae Logic\"}\n");

    let (dir, exe) = fake("two", &format!("echo '{}'; echo '{}'", line("1.7"), line("2.3")));
    let two = worker(&exe).args(["--fx2", "--scan"]).output().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let two = String::from_utf8(two.stdout).unwrap();
    assert!(two.contains("\"target\":\"1.7\"") && two.contains("\"target\":\"2.3\""), "{two}");
}

type Edges = Vec<(u64, u32)>;
/// Runs a capture until the worker ends by itself: edges, gaps (start, end, lost) and its last words.
fn capture(exe: &Path, uri: &str) -> (Edges, Vec<(u64, u64, u32)>, String) {
    let mut child = worker(exe).args(["--la1010", uri]).spawn().unwrap();
    let stdin = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    assert!(!out.status.success());
    let (mut edges, mut gaps) = (vec![], vec![]);
    Deframer::new().feed(&out.stdout, |f| {
        let f = f.unwrap();
        match f.decode() {
            Some(Payload::Edges(e)) => edges.extend(e.iter().map(|(d, s)| (f.header.ticks + d, s))),
            Some(Payload::Gap(g)) => gaps.push((g.start_ticks, f.header.ticks, g.lost)),
            _ => {}
        }
    });
    let said = String::from_utf8(out.stderr).unwrap();
    (edges, gaps, said.lines().last().unwrap_or_default().to_owned())
}

/// The driver sends two bytes per sample whichever channels are on.
#[test]
fn la1010_samples_become_edges_on_sixteen_channels() {
    // 100 samples low, then CH0, then CH15 and CH8, then all, for 50 samples each, then low.
    let level = |bytes: &str| format!("i=0; while [ $i -lt 50 ]; do printf '{bytes}'; i=$((i+1)); done\n");
    let samples =
        format!("head -c 200 /dev/zero\n{}{}{}head -c 200 /dev/zero", level("\\001\\000"), level("\\000\\201"), level("\\377\\377"));
    let (dir, exe) = fake("la-edges", &format!("echo \"$@\" > args\n{samples}"));
    let (edges, gaps, _) = capture(&exe, "la1010://?rate=16MHz&threshold=2.5V");
    assert_eq!(edges, [(100, 0x0001), (150, 0x8100), (200, 0xFFFF), (250, 0)]);
    assert_eq!(gaps, []);
    let all = (0..16).map(|n| format!("CH{n}")).collect::<Vec<_>>().join(",");
    assert_eq!(
        std::fs::read_to_string(dir.join("args")).unwrap().trim(),
        format!("-d kingst-la2016 -c samplerate=16000000:voltage_threshold=2.5-2.5 -C {all} --continuous -O binary")
    );
    // One low channel still comes in two bytes, and a selection is numbered from its first line.
    let (one, ..) = capture(&exe, "la1010://?channels=CH0=CLK");
    assert_eq!(one, [(100, 1), (150, 0), (200, 1), (250, 0)]);
    let (two, ..) = capture(&exe, "la1010://?channels=CH15=B,CH0=A");
    assert_eq!(two, [(100, 0b01), (150, 0b10), (200, 0b11), (250, 0)]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn la1010_losses_are_marked_and_end_the_capture() {
    // Half of the samples never come: 100 ms worth of them, every 200 ms or more.
    let (dir, exe) = fake("la-lost", "echo $$ > pid\nwhile :; do head -c 200000 /dev/zero || exit; sleep 0.2; done");
    let (_, gaps, said) = capture(&exe, "la1010://?rate=1MHz&channels=CH0");
    std::fs::remove_dir_all(dir).unwrap();
    assert!(said.starts_with("samples were lost at 1 MHz"), "{said}");
    let [(start, end, lost)] = gaps[..] else { panic!("{gaps:?}") };
    assert!(start < end && lost > 550_000, "{start} to {end}, {lost} lost");
}

#[test]
fn la1010_silence_is_an_error() {
    let (dir, exe) = fake("la-quiet", "head -c 20000 /dev/zero\nexec sleep 30");
    let t = Instant::now();
    let (.., said) = capture(&exe, "la1010://?rate=1MHz&channels=CH0");
    std::fs::remove_dir_all(dir).unwrap();
    assert!(said.contains("stopped sending after 0.0 s"), "{said}");
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[test]
fn la1010_firmware_comes_from_the_folder_that_was_named() {
    let (dir, exe) = fake("la-fw", "echo \"$SIGROK_FIRMWARE_DIR\" > fw\nhead -c 200 /dev/zero");
    let uri = format!("la1010://?channels=CH0&firmware={}", dir.display());
    assert!(capture(&exe, &uri).2.starts_with("kingst-la-01a2.fw is not in"));
    std::fs::write(dir.join("kingst-la-01a2.fw"), "").unwrap();
    assert!(capture(&exe, &uri).2.starts_with("kingst-la1010…-fpga.bitstream is not in"));
    std::fs::write(dir.join("kingst-la1010a2-fpga.bitstream"), "").unwrap();
    assert!(!dir.join("fw").exists(), "nothing starts while a file is missing");
    capture(&exe, &uri);
    assert_eq!(std::fs::read_to_string(dir.join("fw")).unwrap().trim(), dir.to_str().unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

/// sigrok-cli reports a search that failed as one that found nothing.
#[test]
fn la1010_search_says_why_it_failed() {
    let search = |name: &str, script: &str| {
        let (dir, exe) = fake(name, script);
        let out = worker(&exe).args(["--la1010", "--scan"]).output().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let text = |b| String::from_utf8(b).unwrap();
        (out.status.success(), text(out.stdout), text(out.stderr).lines().last().unwrap_or_default().to_owned())
    };
    let (ok, _, said) = search("la-old", "echo 'Driver kingst-la2016 not found.' >&2; exit 1");
    assert!(!ok && said.contains("too old for the LA1010"), "{said}");
    let (ok, _, said) = search("la-nofw", "echo \"sr: resource: Failed to open resource 'kingst-la-01a2.fw' (use loglevel 5)\" >&2");
    assert!(!ok && said.starts_with("the file kingst-la-01a2.fw is missing"), "{said}");
    assert_eq!(search("la-none", "exit 0"), (true, String::new(), String::new()));
    let (ok, found, _) = search("la-one", "echo 'kingst-la2016:conn=1.9 - Kingst LA1010 with 18 channels: CH0 CH1 PWM1'");
    assert!(ok);
    assert_eq!(found, "{\"target\":\"\",\"label\":\"Kingst LA1010\"}\n");
    let (_, found, _) = search("la-other", "echo 'kingst-la2016:conn=1.9 - Kingst LA2016 with 18 channels: CH0'");
    assert_eq!(found, "", "models that capture into their own memory never stream");
}
