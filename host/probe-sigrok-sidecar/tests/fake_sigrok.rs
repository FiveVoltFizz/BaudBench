//! Runs the real worker against a stand-in for sigrok-cli.
#![cfg(unix)]
use bbench_core_proto::protocol::{Deframer, Payload};
use std::{os::unix::fs::PermissionsExt, process::Command};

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
