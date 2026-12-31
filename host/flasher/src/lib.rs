//! Puts probe firmware on a board: finds it, picks the image, writes it, and says
//! where the probe can be reached afterwards.
//!
//! An RP2040 or RP2350 in its boot mode is a USB drive that takes a UF2 file. An
//! ESP32-S3 speaks a serial protocol with the boot code in its ROM, see [`esp`].

pub mod esp;
mod md5;
pub mod uf2;

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant},
};

/// One firmware image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    Rp2040,
    Rp2350,
    /// Talks over the chip's own USB port, and Wi-Fi.
    Esp32S3,
    /// For boards that are reached through a USB-UART adapter.
    Esp32S3Uart,
}
impl Firmware {
    pub const ALL: [Self; 4] = [Self::Rp2040, Self::Rp2350, Self::Esp32S3, Self::Esp32S3Uart];

    pub fn file_name(self) -> &'static str {
        match self {
            Self::Rp2040 => "bbench-rp2040.uf2",
            Self::Rp2350 => "bbench-rp2350.uf2",
            Self::Esp32S3 => "bbench-esp32s3.bin",
            Self::Esp32S3Uart => "bbench-esp32s3-uart.bin",
        }
    }
    pub fn chip(self) -> &'static str {
        match self {
            Self::Rp2040 => "RP2040",
            Self::Rp2350 => "RP2350",
            _ => "ESP32-S3",
        }
    }
    /// Whether a file can be meant for this chip. A wrong one would not start.
    pub fn check(self, image: &[u8]) -> Result<(), String> {
        match self {
            Self::Rp2040 => uf2::check(image, uf2::RP2040),
            Self::Rp2350 => uf2::check(image, uf2::RP2350),
            _ => esp::check(image),
        }
    }
    /// The image that came with the app.
    pub fn load(self) -> Result<Vec<u8>, String> {
        let file = folders().into_iter().map(|d| d.join(self.file_name())).find(|p| p.is_file());
        let file = file.ok_or("This build of BaudBench comes without firmware images. Run packaging/firmware.sh, or choose a file.")?;
        let image = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        self.check(&image).map(|()| image)
    }
}

fn folders() -> Vec<PathBuf> {
    let mut v: Vec<_> = std::env::var_os("BBENCH_FIRMWARE_DIR").map(PathBuf::from).into_iter().collect();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_owned)) {
        // Next to the program, in a macOS app, and in Cargo's target folder.
        v.extend(["firmware", "../Resources/firmware", "../firmware"].map(|f| d.join(f)));
    }
    v
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Drive(PathBuf),
    /// `own_usb`: the port is part of the chip, not an adapter in front of it.
    Port {
        path: String,
        own_usb: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Board {
    pub firmware: Firmware,
    pub place: Place,
    /// What the system calls it.
    pub label: String,
    /// The chip has said what it is. Otherwise it is asked before anything is written.
    pub certain: bool,
}

const ESPRESSIF: u16 = 0x303A;
const PROBE: (u16, u16) = (0x1209, 0x0001);

/// Boards that could be flashed right now, the certain ones first.
pub fn find() -> Vec<Board> {
    let mut v: Vec<_> = drives().iter().filter_map(|d| drive(d)).collect();
    for p in serialport::available_ports().unwrap_or_default() {
        if let serialport::SerialPortType::UsbPort(u) = &p.port_type
            && !p.port_name.starts_with("/dev/tty.")
            && (u.vid, u.pid) != PROBE
        {
            v.push(port(&p.port_name, u.vid, u.pid, u.product.as_deref()));
        }
    }
    v.sort_by_key(|b| !b.certain);
    v
}

fn port(path: &str, vid: u16, pid: u16, product: Option<&str>) -> Board {
    let own_usb = vid == ESPRESSIF;
    Board {
        firmware: if own_usb { Firmware::Esp32S3 } else { Firmware::Esp32S3Uart },
        place: Place::Port { path: path.to_owned(), own_usb },
        label: product.filter(|p| !p.is_empty()).map_or_else(|| format!("USB {vid:04x}:{pid:04x}"), str::to_owned),
        certain: false,
    }
}

fn drive(root: &Path) -> Option<Board> {
    // Boards of other makers use the same kind of drive, so go by what it says it is.
    let info = std::fs::read_to_string(root.join("INFO_UF2.TXT")).ok()?;
    let id = info.lines().find_map(|l| l.strip_prefix("Board-ID:"))?.trim();
    let firmware = match id {
        "RPI-RP2" => Firmware::Rp2040,
        "RP2350" => Firmware::Rp2350,
        _ => return None,
    };
    let label = format!(
        "{} in boot mode",
        if firmware == Firmware::Rp2040 { "Raspberry Pi Pico or other RP2040" } else { "Raspberry Pi Pico 2 or other RP2350" }
    );
    Some(Board { firmware, place: Place::Drive(root.to_owned()), label, certain: true })
}

fn drives() -> Vec<PathBuf> {
    let inside = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    if cfg!(windows) {
        ('D'..='Z').map(|c| PathBuf::from(format!("{c}:\\"))).collect()
    } else if cfg!(target_os = "macos") {
        inside(Path::new("/Volumes"))
    } else {
        // Directly in the folder, or one level down in a folder per user.
        let mut v = vec![];
        for d in ["/media", "/run/media", "/mnt"].iter().flat_map(|d| inside(Path::new(d))) {
            v.extend(inside(&d));
            v.push(d);
        }
        v
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Connecting,
    Erasing,
    /// 0 to 1
    Writing(f32),
    Checking,
    Restarting,
}

/// Replace the program on the board. Returns the address of the new probe, if it
/// showed up in time.
pub fn flash(board: &Board, image: &[u8], mut step: impl FnMut(Step)) -> Result<Option<String>, String> {
    board.firmware.check(image)?;
    match &board.place {
        Place::Drive(root) => {
            let before = probes();
            copy(root, image, Duration::from_secs(30), &mut step)?;
            step(Step::Restarting);
            Ok(wait(10, || probes().into_iter().find(|p| !before.contains(p))).map(|p| format!("serial://{p}")))
        }
        Place::Port { path, own_usb } => {
            step(Step::Connecting);
            // The app may have been connected to it until a moment ago.
            let mut failed = String::new();
            let wire = wait(3, || esp::Serial::open(path).map_err(|e| failed = e.to_string()).ok());
            let mut wire = wire.ok_or_else(|| format!("Cannot open {path}: {failed}. Close other programs that use it."))?;
            esp::flash(&mut wire, image, *own_usb, &mut step)?;
            drop(wire);
            // Its own port goes away for a moment while it starts.
            sleep(Duration::from_millis(1500));
            let there = || serialport::available_ports().unwrap_or_default().into_iter().any(|p| p.port_name == *path).then_some(());
            let baud = if *own_usb { "" } else { "?baud=921600" };
            Ok(wait(10, there).map(|()| format!("serial://{path}{baud}")))
        }
    }
}

fn probes() -> Vec<String> {
    let ours = |p: &serialport::SerialPortInfo| matches!(&p.port_type, serialport::SerialPortType::UsbPort(u) if (u.vid, u.pid) == PROBE);
    let ports = serialport::available_ports().unwrap_or_default();
    ports.into_iter().filter(|p| ours(p) && !p.port_name.starts_with("/dev/tty.")).map(|p| p.port_name).collect()
}

fn wait<T>(seconds: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        match f() {
            None if Instant::now() < end => sleep(Duration::from_millis(200)),
            r => return r,
        }
    }
}

/// The board restarts as soon as it has the last block, and its drive disappears. So
/// an error near the end is normal, and a drive that stays is not.
fn copy(root: &Path, image: &[u8], patience: Duration, step: &mut dyn FnMut(Step)) -> Result<(), String> {
    step(Step::Writing(0.0));
    let mut sent = 0;
    let written = (|| -> io::Result<()> {
        let mut f = std::fs::File::create(root.join("firmware.uf2"))?;
        for (i, part) in image.chunks(16 * 1024).enumerate() {
            f.write_all(part)?;
            sent += part.len();
            step(Step::Writing(((i + 1) * 16 * 1024).min(image.len()) as f32 / image.len() as f32));
        }
        f.sync_all()
    })();
    // It only restarts by itself once it has everything but the end of the last part.
    if let Err(e) = &written
        && sent + 16 * 1024 < image.len()
    {
        return Err(format!("The connection broke while writing: {e}. Hold BOOTSEL while plugging the board in, and try again."));
    }
    let end = Instant::now() + patience;
    while root.join("INFO_UF2.TXT").exists() {
        if let Err(e) = &written
            && e.kind() != io::ErrorKind::Unsupported
        {
            return Err(format!("Cannot write to {}: {e}", root.display()));
        }
        if Instant::now() > end {
            return Err("The board took the file but did not restart. Unplug it, hold BOOTSEL while plugging it in, and try again.".into());
        }
        sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, info: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bbench-flash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("INFO_UF2.TXT"), info).unwrap();
        d
    }

    #[test]
    fn drives_are_told_apart_by_what_they_say() {
        let id = |name: &str, info: &str| {
            let d = folder(name, info);
            let b = drive(&d).map(|b| b.firmware);
            std::fs::remove_dir_all(d).unwrap();
            b
        };
        assert_eq!(id("a", "UF2 Bootloader v3.0\r\nModel: Raspberry Pi RP2\r\nBoard-ID: RPI-RP2\r\n"), Some(Firmware::Rp2040));
        assert_eq!(id("b", "UF2 Bootloader v1.0\r\nModel: Raspberry Pi RP2350\r\nBoard-ID: RP2350\r\n"), Some(Firmware::Rp2350));
        assert_eq!(id("c", "UF2 Bootloader v3.0\r\nModel: Feather M4\r\nBoard-ID: SAMD51J19A-Feather-v0\r\n"), None);
    }

    #[test]
    fn a_copy_is_done_when_the_drive_goes_away() {
        let d = folder("copy", "Board-ID: RPI-RP2");
        let image = vec![7; 100_000];
        let board = {
            let d = d.clone();
            std::thread::spawn(move || {
                let file = d.join("firmware.uf2");
                wait(10, || std::fs::metadata(&file).ok().filter(|m| m.len() == 100_000)).unwrap();
                let got = std::fs::read(&file).unwrap();
                std::fs::remove_dir_all(d).unwrap();
                got
            })
        };
        let mut steps = vec![];
        copy(&d, &image, Duration::from_secs(10), &mut |s| steps.push(s)).unwrap();
        assert_eq!(board.join().unwrap(), image);
        assert_eq!(steps.last(), Some(&Step::Writing(1.0)));

        let gone = std::env::temp_dir().join("bbench-flash-unplugged");
        assert!(copy(&gone, &image, Duration::ZERO, &mut |_| ()).unwrap_err().contains("broke while writing"));

        let d = folder("stays", "Board-ID: RPI-RP2");
        assert!(copy(&d, &image, Duration::from_millis(300), &mut |_| ()).unwrap_err().contains("did not restart"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_cable_decides_which_esp_image_is_used() {
        assert_eq!(port("/dev/cu.usbmodem1", 0x303A, 0x1001, Some("USB JTAG/serial debug unit")).firmware, Firmware::Esp32S3);
        let bridge = port("COM5", 0x10C4, 0xEA60, None);
        assert_eq!((bridge.firmware, bridge.label.as_str()), (Firmware::Esp32S3Uart, "USB 10c4:ea60"));
    }

    #[test]
    fn nothing_is_written_for_the_wrong_chip() {
        let d = folder("wrong", "Board-ID: RPI-RP2");
        let board = drive(&d).unwrap();
        let other = uf2::make(&[(0x1000_0000, vec![1; 300])], uf2::RP2350);
        assert!(flash(&board, &other, |_| panic!("started")).unwrap_err().contains("another chip"));
        assert!(!d.join("firmware.uf2").exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
