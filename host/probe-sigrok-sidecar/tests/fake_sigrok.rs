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
