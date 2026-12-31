//! The serial protocol of the boot code in an ESP32-S3's ROM.
//! <https://docs.espressif.com/projects/esptool/en/latest/esp32s3/advanced-topics/serial-protocol.html>
//!
//! Only the ROM's own commands are used, without loading a helper into the chip first.
//! That is slower than Espressif's tool, but there is less that can go wrong.

use crate::{Step, md5};
use std::{
    io::{self, Read, Write},
    thread::sleep,
    time::{Duration, Instant},
};

const FLASH_BEGIN: u8 = 0x02;
const FLASH_DATA: u8 = 0x03;
const SYNC: u8 = 0x08;
const WRITE_REG: u8 = 0x09;
const READ_REG: u8 = 0x0A;
const SPI_SET_PARAMS: u8 = 0x0B;
const SPI_ATTACH: u8 = 0x0D;
const CHANGE_BAUD: u8 = 0x0F;
const FLASH_MD5: u8 = 0x13;
const SECURITY_INFO: u8 = 0x14;

/// Holds another value on each family of chips.
const WHICH_CHIP: u32 = 0x4000_1000;
const ESP32_S3: u32 = 9;
const RTC_WDT_CONFIG: u32 = 0x6000_8098;
const RTC_WDT_PROTECT: u32 = 0x6000_80B0;
const SUPER_WDT_CONFIG: u32 = 0x6000_80B4;
const SUPER_WDT_PROTECT: u32 = 0x6000_80B8;
const RTC_OPTION1: u32 = 0x6000_812C;

const BLOCK: usize = 1024;
const SECTOR: usize = 4096;
const FLASH_SIZE: u32 = 4 << 20;
const START_BAUD: u32 = 115_200;
const FAST_BAUD: u32 = 460_800;
const SOON: Duration = Duration::from_secs(3);
const BY_HAND: &str = "Hold BOOT, tap RESET, release BOOT, and try again.";

/// A serial port with its two control lines, which boards use for BOOT and RESET.
pub trait Wire {
    /// Waits briefly. 0 means nothing came.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
    fn dtr(&mut self, on: bool) -> io::Result<()>;
    fn rts(&mut self, on: bool) -> io::Result<()>;
    fn baud(&mut self, baud: u32) -> io::Result<()>;
    fn pause(&mut self, ms: u64) {
        sleep(Duration::from_millis(ms));
    }
}

pub struct Serial(Box<dyn serialport::SerialPort>, bool);
impl Serial {
    pub fn open(path: &str) -> io::Result<Self> {
        let p = serialport::new(path, START_BAUD).timeout(Duration::from_millis(20)).open().map_err(io::Error::from)?;
        Ok(Self(p, false))
    }
}
impl Wire for Serial {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(0),
            r => r,
        }
    }
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        // One block takes 0.1 s at the lowest speed, longer than the port's timeout.
        let end = Instant::now() + SOON;
        let mut at = 0;
        while at < data.len() {
            match self.0.write(&data[at..]) {
                Ok(n) => at += n,
                Err(e) if e.kind() == io::ErrorKind::TimedOut && Instant::now() < end => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    fn dtr(&mut self, on: bool) -> io::Result<()> {
        self.1 = on;
        Ok(self.0.write_data_terminal_ready(on)?)
    }
    fn rts(&mut self, on: bool) -> io::Result<()> {
        self.0.write_request_to_send(on)?;
        // Windows passes RTS on only together with DTR.
        Ok(self.0.write_data_terminal_ready(self.1)?)
    }
    fn baud(&mut self, baud: u32) -> io::Result<()> {
        Ok(self.0.set_baud_rate(baud)?)
    }
}

/// The whole flash from address 0: boot loader, partition table and program.
pub fn check(image: &[u8]) -> Result<(), String> {
    if image.len() < 0x1_0000 || image[0] != 0xE9 || image[0x8000..0x8002] != [0xAA, 0x50] {
        return Err("This is not a complete ESP32-S3 image. Make one with espflash save-image --merge.".into());
    }
    if u16::from_le_bytes([image[12], image[13]]) as u32 != ESP32_S3 {
        return Err("This file is for another chip.".into());
    }
    if image.len() > FLASH_SIZE as usize {
        return Err("This image is larger than 4 MB.".into());
    }
    Ok(())
}

/// Sector runs that hold something. What lies between them stays as it is on the chip,
/// such as the probe's network settings.
fn runs(image: &[u8]) -> Vec<(usize, Vec<u8>)> {
    let mut v: Vec<(usize, Vec<u8>)> = vec![];
    for (i, s) in image.chunks(SECTOR).enumerate().filter(|(_, s)| s.iter().any(|&b| b != 0xFF)) {
        let at = i * SECTOR;
        let mut s = s.to_vec();
        s.resize(SECTOR, 0xFF);
        match v.last_mut() {
            Some((start, data)) if *start + data.len() == at => data.extend(s),
            _ => v.push((at, s)),
        }
    }
    v
}

struct Loader<'a> {
    wire: &'a mut dyn Wire,
    /// Received and not yet looked at.
    rx: Vec<u8>,
}

struct Reply {
    value: u32,
    data: Vec<u8>,
}

enum Failure {
    Silent,
    Refused(u8),
    Io(io::Error),
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl Failure {
    fn during(self, what: &str) -> String {
        match self {
            Self::Silent => format!("The board stopped answering while {what}. {BY_HAND}"),
            Self::Refused(code) => format!("The board reported error {code:#04x} while {what}. {BY_HAND}"),
            Self::Io(e) => format!("The connection broke while {what}: {e}"),
        }
    }
}

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl Loader<'_> {
    /// The next packet between two 0xC0, unescaped.
    fn packet(&mut self, end: Instant) -> Result<Vec<u8>, Failure> {
        loop {
            // Boot messages may come before the first one.
            if let Some(a) = self.rx.iter().position(|&b| b == 0xC0)
                && let Some(n) = self.rx[a + 1..].iter().position(|&b| b == 0xC0)
            {
                let raw: Vec<u8> = self.rx[a + 1..a + 1 + n].to_vec();
                if n == 0 {
                    // The end of one and the start of the next.
                    self.rx.drain(..=a);
                    continue;
                }
                self.rx.drain(..a + 2 + n);
                let mut out = vec![];
                let mut it = raw.into_iter();
                while let Some(b) = it.next() {
                    out.push(match b {
                        0xDB => match it.next() {
                            Some(0xDC) => 0xC0,
                            Some(0xDD) => 0xDB,
                            _ => break,
                        },
                        b => b,
                    });
                }
                return Ok(out);
            }
            let mut buf = [0; 512];
            let n = self.wire.read(&mut buf)?;
            self.rx.extend(&buf[..n]);
            if n == 0 && Instant::now() >= end {
                return Err(Failure::Silent);
            }
        }
    }

    fn reply(&mut self, op: u8, patience: Duration) -> Result<Reply, Failure> {
        let end = Instant::now() + patience;
        loop {
            let p = self.packet(end)?;
            // Direction, command, length, value. Late answers to SYNC are skipped.
            if p.len() >= 9 && p[0] == 1 && p[1] == op {
                return Ok(Reply { value: u32::from_le_bytes(p[4..8].try_into().unwrap()), data: p[8..].to_vec() });
            }
            if Instant::now() >= end {
                return Err(Failure::Silent);
            }
        }
    }

    fn ask(&mut self, op: u8, body: &[u8], checksum: u32, patience: Duration) -> Result<Reply, Failure> {
        let mut p = vec![0, op];
        p.extend((body.len() as u16).to_le_bytes());
        p.extend(checksum.to_le_bytes());
        p.extend(body);
        let mut out = vec![0xC0];
        for b in p {
            match b {
                0xC0 => out.extend([0xDB, 0xDC]),
                0xDB => out.extend([0xDB, 0xDD]),
                b => out.push(b),
            }
        }
        out.push(0xC0);
        self.wire.write(&out)?;
        self.reply(op, patience)
    }

    /// The last 4 bytes are the status; returns what comes before them.
    fn command(&mut self, op: u8, body: &[u8], patience: Duration) -> Result<Vec<u8>, Failure> {
        self.checked(op, body, 0, patience)
    }
    fn checked(&mut self, op: u8, body: &[u8], checksum: u32, patience: Duration) -> Result<Vec<u8>, Failure> {
        let mut r = self.ask(op, body, checksum, patience)?;
        let Some(n) = r.data.len().checked_sub(4) else { return Err(Failure::Refused(0)) };
        if r.data[n] != 0 {
            return Err(Failure::Refused(r.data[n + 1]));
        }
        r.data.truncate(n);
        Ok(r.data)
    }

    fn read_reg(&mut self, at: u32) -> Result<u32, Failure> {
        // The length of the status differs between chips, and this is asked before the chip is known.
        let r = self.ask(READ_REG, &words(&[at]), 0, SOON)?;
        if r.data[0] != 0 { Err(Failure::Refused(*r.data.get(1).unwrap_or(&0))) } else { Ok(r.value) }
    }
    fn write_reg(&mut self, at: u32, value: u32, mask: u32) -> Result<(), Failure> {
        self.command(WRITE_REG, &words(&[at, value, mask, 0]), SOON).map(drop)
    }

    /// Restart into the boot code.
    fn enter(&mut self, own_usb: bool) -> io::Result<()> {
        let w = &mut *self.wire;
        if own_usb {
            // The chip watches the order of these itself.
            w.rts(false)?;
            w.dtr(false)?;
            w.pause(100);
            w.dtr(true)?;
            w.rts(false)?;
            w.pause(100);
            w.rts(true)?;
            w.dtr(false)?;
            w.rts(true)?;
            w.pause(100);
            w.dtr(false)?;
            w.rts(false)
        } else {
            // DTR pulls BOOT low and RTS pulls RESET low, through two transistors.
            w.dtr(false)?;
            w.rts(true)?;
            w.pause(100);
            w.dtr(true)?;
            w.rts(false)?;
            w.pause(50);
            w.dtr(false)
        }
    }
    fn restart(&mut self) -> io::Result<()> {
        self.wire.dtr(false)?;
        self.wire.rts(true)?;
        self.wire.pause(200);
        self.wire.rts(false)?;
        self.wire.pause(200);
        Ok(())
    }

    fn connect(&mut self, own_usb: bool) -> Result<(), String> {
        let mut hello = vec![7, 7, 0x12, 0x20];
        hello.resize(36, 0x55);
        for attempt in 0..6 {
            // First as it is: somebody may have used the buttons, and a restart would undo that.
            if attempt > 0 {
                self.enter(own_usb).map_err(|e| Failure::Io(e).during("connecting"))?;
            }
            for _ in 0..if attempt == 0 { 2 } else { 5 } {
                self.rx.clear();
                match self.ask(SYNC, &hello, 0, Duration::from_millis(100)) {
                    Ok(_) => {
                        // It answers eight times.
                        while self.reply(SYNC, Duration::from_millis(100)).is_ok() {}
                        self.rx.clear();
                        return Ok(());
                    }
                    Err(Failure::Io(e)) => return Err(format!("{} {BY_HAND}", Failure::Io(e).during("connecting"))),
                    Err(_) => self.wire.pause(50),
                }
            }
        }
        Err(format!("The board does not answer. {BY_HAND} A board without an ESP32-S3 cannot be used here."))
    }

    /// Before anything is written: is this the right chip, and will it take the image?
    fn examine(&mut self) -> Result<(), String> {
        let id = self.read_reg(WHICH_CHIP).map_err(|e| e.during("reading the chip type"))?;
        if id != ESP32_S3 {
            let name = match id {
                0x00F0_1D83 => "an ESP32",
                0x0000_07C6 => "an ESP32-S2",
                0xFFF0_C101 => "an ESP8266",
                _ => "another chip",
            };
            return Err(format!("This is {name}, not an ESP32-S3. There is no probe firmware for it. Nothing was changed."));
        }
        match self.command(SECURITY_INFO, &[], SOON) {
            // Flags, then a counter with an odd number of bits set while encryption is on.
            Ok(d) if d.len() >= 5 && (d[0] & 1 != 0 || d[4].count_ones() % 2 == 1) => {
                Err("This chip only accepts signed or encrypted firmware. Nothing was changed.".into())
            }
            Ok(_) => Ok(()),
            Err(e) => Err(e.during("reading the security settings")),
        }
    }

    /// Over its own USB port the chip keeps the timers of the program that ran before,
    /// and they would restart it halfway.
    fn stop_watchdogs(&mut self) -> Result<(), Failure> {
        self.write_reg(RTC_WDT_PROTECT, 0x50D8_3AA1, !0)?;
        self.write_reg(RTC_WDT_CONFIG, 0, !0)?;
        self.write_reg(RTC_WDT_PROTECT, 0, !0)?;
        self.write_reg(SUPER_WDT_PROTECT, 0x8F1D_312A, !0)?;
        let v = self.read_reg(SUPER_WDT_CONFIG)?;
        self.write_reg(SUPER_WDT_CONFIG, v | 1 << 31, !0)?;
        self.write_reg(SUPER_WDT_PROTECT, 0, !0)
    }

    fn write_run(&mut self, at: usize, data: &[u8], step: &mut dyn FnMut(usize)) -> Result<(), String> {
        let blocks = data.len().div_ceil(BLOCK);
        // The last word turns encryption off. The erasing happens right here.
        let begin = words(&[data.len() as u32, blocks as u32, BLOCK as u32, at as u32, 0]);
        let patience = SOON + Duration::from_secs_f64(data.len() as f64 / 1e6 * 40.0);
        self.command(FLASH_BEGIN, &begin, patience).map_err(|e| e.during("erasing"))?;
        for (i, block) in data.chunks(BLOCK).enumerate() {
            let mut body = words(&[block.len() as u32, i as u32, 0, 0]);
            body.extend(block);
            let sum = block.iter().fold(0xEF, |a, b| a ^ b) as u32;
            let mut tries = 0;
            while let Err(e) = self.checked(FLASH_DATA, &body, sum, SOON) {
                tries += 1;
                if tries == 3 || matches!(e, Failure::Io(_)) {
                    return Err(e.during("writing"));
                }
            }
            step(block.len());
        }
        Ok(())
    }

    fn verify(&mut self, at: usize, data: &[u8]) -> Result<(), String> {
        let r = self
            .command(FLASH_MD5, &words(&[at as u32, data.len() as u32, 0, 0]), SOON + Duration::from_secs(8))
            .map_err(|e| e.during("checking"))?;
        if r.eq_ignore_ascii_case(md5::hex(data).as_bytes()) {
            Ok(())
        } else {
            Err("What is on the board differs from the firmware. Try again, with a shorter cable or without a hub.".into())
        }
    }
}

pub fn flash(wire: &mut dyn Wire, image: &[u8], own_usb: bool, step: &mut dyn FnMut(Step)) -> Result<(), String> {
    check(image)?;
    let mut l = Loader { wire, rx: vec![] };
    step(Step::Connecting);
    l.connect(own_usb)?;
    if let Err(e) = l.examine() {
        // Give the board back as it was found.
        let _ = l.restart();
        return Err(e);
    }
    let io = |e: io::Error| Failure::Io(e).during("changing the speed");
    if own_usb {
        l.stop_watchdogs().map_err(|e| e.during("stopping its timers"))?;
    } else {
        l.ask(CHANGE_BAUD, &words(&[FAST_BAUD, 0]), 0, SOON).map_err(|e| e.during("changing the speed"))?;
        l.wire.baud(FAST_BAUD).map_err(io)?;
        l.wire.pause(50);
        l.rx.clear();
    }
    let prepare = "preparing its flash";
    l.command(SPI_ATTACH, &words(&[0, 0]), SOON).map_err(|e| e.during(prepare))?;
    l.command(SPI_SET_PARAMS, &words(&[0, FLASH_SIZE, 0x1_0000, SECTOR as u32, 256, 0xFFFF]), SOON).map_err(|e| e.during(prepare))?;

    let runs = runs(image);
    let total: usize = runs.iter().map(|r| r.1.len()).sum();
    let mut done = 0;
    for (at, data) in &runs {
        step(Step::Erasing);
        l.write_run(*at, data, &mut |n| {
            done += n;
            step(Step::Writing(done as f32 / total as f32));
        })?;
    }
    step(Step::Checking);
    for (at, data) in &runs {
        l.verify(*at, data)?;
    }
    step(Step::Restarting);
    // Otherwise a board that was told to stay in boot mode over USB would do so.
    let _ = l.write_reg(RTC_OPTION1, 0, 1);
    // The firmware is in place and checked, so a port that vanishes now is no failure.
    let _ = l.restart();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// The boot code as its documentation describes it.
    struct Rom {
        chip: u32,
        security: [u8; 20],
        flash: Vec<u8>,
        regs: HashMap<u32, u32>,
        /// Port speed and the speed the chip listens at.
        speed: (u32, u32),
        lines: (bool, bool),
        /// Whether it runs the boot code, and whether the lines can make it.
        booting: bool,
        wired: bool,
        ran: u32,
        attached: bool,
        at: usize,
        next: u32,
        input: Vec<u8>,
        out: Vec<u8>,
        /// Fail this many blocks, or damage the flash behind its back.
        refuse: u32,
        damage: bool,
        ops: Vec<u8>,
    }
    impl Rom {
        fn new() -> Self {
            Self {
                chip: ESP32_S3,
                security: [0; 20],
                flash: vec![0x11; FLASH_SIZE as usize],
                regs: HashMap::new(),
                speed: (START_BAUD, START_BAUD),
                lines: (false, false),
                booting: false,
                wired: true,
                ran: 0,
                attached: false,
                at: 0,
                next: 0,
                input: vec![],
                out: vec![],
                refuse: 0,
                damage: false,
                ops: vec![],
            }
        }
        fn answer(&mut self, op: u8, value: u32, data: &[u8], error: u8) {
            let mut p = vec![1, op];
            p.extend((data.len() as u16 + 4).to_le_bytes());
            p.extend(value.to_le_bytes());
            p.extend(data);
            p.extend([(error != 0) as u8, error, 0, 0]);
            self.out.push(0xC0);
            for b in p {
                match b {
                    0xC0 => self.out.extend([0xDB, 0xDC]),
                    0xDB => self.out.extend([0xDB, 0xDD]),
                    b => self.out.push(b),
                }
            }
            self.out.push(0xC0);
        }
        fn run(&mut self, p: &[u8]) {
            let (op, body) = (p[1], &p[8..]);
            assert_eq!((p[0], u16::from_le_bytes([p[2], p[3]]) as usize), (0, body.len()));
            let w = |i: usize| u32::from_le_bytes(body[i * 4..i * 4 + 4].try_into().unwrap());
            self.ops.push(op);
            let mut error = 0;
            match op {
                SYNC => {
                    assert_eq!((body.len(), &body[..4]), (36, &[7, 7, 0x12, 0x20][..]));
                    (0..7).for_each(|_| self.answer(op, 0x2012_0707, &[], 0));
                }
                READ_REG => {
                    let v = if w(0) == WHICH_CHIP { self.chip } else { *self.regs.get(&w(0)).unwrap_or(&0x40) };
                    return self.answer(op, v, &[], 0);
                }
                WRITE_REG => {
                    self.regs.insert(w(0), w(1));
                }
                SECURITY_INFO => {
                    let s = self.security;
                    return self.answer(op, 0, &s, 0);
                }
                CHANGE_BAUD => {
                    assert_eq!(w(1), 0);
                    self.speed.1 = w(0);
                }
                SPI_ATTACH => {
                    assert_eq!(body.len(), 8);
                    self.attached = true;
                }
                SPI_SET_PARAMS => assert_eq!((body.len(), w(1)), (24, FLASH_SIZE)),
                FLASH_BEGIN => {
                    assert!(self.attached && body.len() == 20, "an S3 wants a fifth word");
                    let (size, at) = (w(0) as usize, w(3) as usize);
                    assert_eq!((at % SECTOR, size % SECTOR, w(1) * w(2), w(4)), (0, 0, w(0), 0));
                    self.flash[at..at + size].fill(0xFF);
                    (self.at, self.next) = (at, 0);
                }
                FLASH_DATA if self.refuse > 0 => {
                    self.refuse -= 1;
                    error = 7;
                }
                FLASH_DATA => {
                    let data = &body[16..];
                    assert_eq!((w(0) as usize, w(1), data.len()), (data.len(), self.next, BLOCK));
                    assert_eq!(u32::from_le_bytes(p[4..8].try_into().unwrap()), data.iter().fold(0xEF, |a, b| a ^ b) as u32);
                    self.flash[self.at..self.at + BLOCK].copy_from_slice(data);
                    self.at += BLOCK;
                    self.next += 1;
                }
                FLASH_MD5 => {
                    if self.damage {
                        self.flash[w(0) as usize] ^= 1;
                    }
                    let sum = md5::hex(&self.flash[w(0) as usize..(w(0) + w(1)) as usize]);
                    return self.answer(op, 0, sum.as_bytes(), 0);
                }
                _ => error = 5,
            }
            self.answer(op, 0, &[], error);
        }
        fn moved(&mut self, now: (bool, bool)) {
            let before = std::mem::replace(&mut self.lines, now);
            // RESET is low while RTS is on and DTR is off. BOOT is sampled when it rises:
            // low if DTR has been turned on first.
            if self.wired && before == (true, true) && now == (true, false) {
                self.booting = true;
                self.speed.1 = START_BAUD;
                self.out = b"ESP-ROM:esp32s3-20210327\r\nboot:0x0 (DOWNLOAD(USB/UART0))\r\nwaiting for download\r\n".to_vec();
            } else if self.wired && before == (false, true) && now == (false, false) {
                self.booting = false;
                self.ran += 1;
            }
        }
    }
    impl Wire for Rom {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.out.is_empty() {
                sleep(Duration::from_millis(2));
            }
            // In small pieces, as over USB.
            let n = self.out.len().min(buf.len()).min(64);
            buf[..n].copy_from_slice(&self.out[..n]);
            self.out.drain(..n);
            Ok(n)
        }
        fn write(&mut self, data: &[u8]) -> io::Result<()> {
            if !self.booting || self.speed.0 != self.speed.1 {
                return Ok(());
            }
            self.input.extend(data);
            while let Some(a) = self.input.iter().position(|&b| b == 0xC0) {
                let Some(n) = self.input[a + 1..].iter().position(|&b| b == 0xC0) else { break };
                let raw: Vec<u8> = self.input.drain(..a + 2 + n).skip(a + 1).take(n).collect();
                let (mut p, mut it) = (vec![], raw.into_iter());
                while let Some(b) = it.next() {
                    p.push(if b == 0xDB { if it.next() == Some(0xDC) { 0xC0 } else { 0xDB } } else { b });
                }
                self.run(&p);
            }
            Ok(())
        }
        fn dtr(&mut self, on: bool) -> io::Result<()> {
            self.moved((on, self.lines.1));
            Ok(())
        }
        fn rts(&mut self, on: bool) -> io::Result<()> {
            self.moved((self.lines.0, on));
            Ok(())
        }
        fn baud(&mut self, baud: u32) -> io::Result<()> {
            self.speed.0 = baud;
            Ok(())
        }
        fn pause(&mut self, _: u64) {}
    }

    fn image() -> Vec<u8> {
        let mut v = vec![0xFF; 0x1_0000 + 5000];
        // Every byte value, so that escaping matters.
        (0..0x5000).for_each(|i| v[i] = (i * 7) as u8);
        v[0] = 0xE9;
        v[12..14].copy_from_slice(&[9, 0]);
        v[0x8000..0x8002].copy_from_slice(&[0xAA, 0x50]);
        (0x1_0000..v.len()).for_each(|i| v[i] = (i / 3) as u8);
        v
    }

    #[test]
    fn a_blank_run_leaves_the_settings_alone() {
        let r: Vec<_> = runs(&image()).iter().map(|r| (r.0, r.1.len())).collect();
        assert_eq!(r, [(0, 0x5000), (0x8000, 0x1000), (0x1_0000, 0x2000)]);
    }

    #[test]
    fn an_adapter_board_is_flashed_checked_and_started() {
        let (mut rom, image) = (Rom::new(), image());
        rom.refuse = 2;
        let mut steps = vec![];
        flash(&mut rom, &image, false, &mut |s| steps.push(s)).unwrap();
        for (at, data) in runs(&image) {
            assert!(rom.flash[at..at + data.len()] == data);
        }
        assert!(rom.flash[0x9000..0x1_0000].iter().all(|&b| b == 0x11), "the network settings were touched");
        assert_eq!((rom.speed, rom.booting), ((FAST_BAUD, FAST_BAUD), false));
        assert!(rom.ran > 0);
        assert!(steps.contains(&Step::Writing(1.0)) && steps.last() == Some(&Step::Restarting));
    }

    #[test]
    fn buttons_work_where_the_lines_do_not() {
        let (mut rom, image) = (Rom::new(), image());
        (rom.wired, rom.booting) = (false, true);
        flash(&mut rom, &image, true, &mut |_| ()).unwrap();
        assert_eq!(rom.speed, (START_BAUD, START_BAUD), "the chip's own port has no speed to change");
        assert_eq!(rom.regs[&RTC_WDT_CONFIG], 0);
        assert_eq!(rom.regs[&SUPER_WDT_CONFIG], 0x8000_0040);
        assert_eq!((rom.regs[&RTC_WDT_PROTECT], rom.regs[&SUPER_WDT_PROTECT]), (0, 0));
    }

    #[test]
    fn a_wrong_chip_or_a_locked_one_is_left_alone() {
        for (chip, security, says) in [(0x00F0_1D83, 0, "an ESP32,"), (ESP32_S3, 1, "signed or encrypted")] {
            let mut rom = Rom::new();
            (rom.chip, rom.security[4]) = (chip, security);
            assert!(flash(&mut rom, &image(), false, &mut |_| ()).unwrap_err().contains(says));
            assert!(rom.flash.iter().all(|&b| b == 0x11) && !rom.ops.contains(&FLASH_BEGIN));
            assert!(!rom.booting, "it runs its old program again");
        }
    }

    #[test]
    fn failures_are_noticed() {
        let mut rom = Rom::new();
        rom.damage = true;
        assert!(flash(&mut rom, &image(), false, &mut |_| ()).unwrap_err().contains("differs"));
        let mut rom = Rom::new();
        rom.refuse = 3;
        assert!(flash(&mut rom, &image(), false, &mut |_| ()).unwrap_err().contains("0x07 while writing"));
        let mut rom = Rom::new();
        rom.wired = false;
        assert!(flash(&mut rom, &image(), false, &mut |_| ()).unwrap_err().contains("Hold BOOT"));
    }

    #[test]
    fn only_complete_images_for_this_chip_are_accepted() {
        let mut i = image();
        check(&i).unwrap();
        i[12] = 5;
        assert!(check(&i).unwrap_err().contains("another chip"));
        assert!(check(&image()[..0x9000]).is_err() && check(b"text").is_err());
    }
}
