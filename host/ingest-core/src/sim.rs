//! A virtual board wired to virtual probes. The probes run the real firmware
//! cores against a simulated, skewed tick counter, so simulated sessions exercise
//! the same encoder, loss accounting and clock recovery as hardware.
//! Everything derives from a seed: the same call gives the same bytes.

use crate::{Ns, record::Record};
use bbench_core_adc::{AdcChannel, AdcCore, AdcProducer, AdcRing};
use bbench_core_can::{CanCore, CanProducer, CanRing};
use bbench_core_gpio::{EdgeProducer, EdgeRing, GpioCore};
use bbench_core_proto::{Bench, CaptureCore, FrameSink, Full, HostCommand, TxBuffer, protocol::*};
use bbench_core_uart::{UartCore, UartProducer, UartRing};
use bbench_net_tcp::{DEFAULT_PORT, NetCore, NetState};

const TICK_HZ: u32 = 1_000_000;
const BAUD: u32 = 115_200;
const CHAR_S: f64 = 10.0 / BAUD as f64;
const CAN_RATES: (u32, u32) = (500_000, 2_000_000);
const ADC_CH: usize = 4;
const ADC_N: usize = 256;
/// 20 kS/s over four channels.
const CONV_TICKS: u32 = 50;

pub struct ScenarioInfo {
    pub id: &'static str,
    pub title: &'static str,
    pub blurb: &'static str,
}
pub const SCENARIOS: &[ScenarioInfo] = &[
    ScenarioInfo {
        id: "brownout-bootloop",
        title: "Brownout boot loop",
        blurb: "Wi-Fi start-up drags the 3.3 V rail under the reset threshold, over and over.",
    },
    ScenarioInfo { id: "i2c-stuck-bus", title: "Stuck I²C bus", blurb: "A sensor holds SDA low mid-transfer and the driver times out." },
    ScenarioInfo {
        id: "shorted-rail",
        title: "Shorted core rail",
        blurb: "The 1.2 V regulator hiccups into a short, so the CPU never speaks.",
    },
    ScenarioInfo { id: "link-overrun", title: "Overrun link", blurb: "The USB host stalls and frames go missing. Every hole is marked." },
    ScenarioInfo {
        id: "bus-traffic",
        title: "Four buses at once",
        blurb: "A flash chip, a sensor, a debug UART and an Ethernet PHY, decoded as they talk.",
    },
    ScenarioInfo {
        id: "can-dropout",
        title: "CAN node drops out",
        blurb: "A supply dip upsets the bus. The motor controller falls silent, and the gateway notices later.",
    },
    ScenarioInfo { id: "healthy-boot", title: "Healthy boot", blurb: "A known-good reference to compare against." },
];

pub const LINES: [&str; 8] = ["nRST", "PGOOD", "SCL", "SDA", "WIFI_EN", "nINT", "LED", "BOOT0"];
/// The same board with its buses wired to the probe as well.
pub const BUS_LINES: [&str; 15] = [
    "nRST",
    "PGOOD",
    "SCL",
    "SDA",
    "WIFI_EN",
    "nINT",
    "LED",
    "BOOT0",
    "FLASH_SCK",
    "FLASH_MOSI",
    "FLASH_MISO",
    "FLASH_CS",
    "DBG_TX",
    "MDC",
    "MDIO",
];
const LOGIC_LINES: [&str; 4] = ["nRST", "SCL", "SDA", "WIFI_EN"];
const LOGIC_BITS: [u32; 4] = [0, 2, 3, 4];
const RAILS: [AdcChannel; ADC_CH] = [
    AdcChannel::divider("VBUS_5V", 3300, 12, 20_000, 10_000),
    AdcChannel::divider("VDD_3V3", 3300, 12, 10_000, 10_000),
    AdcChannel::divider("VDD_1V8", 3300, 12, 0, 10_000),
    AdcChannel::divider("VCORE_1V2", 3300, 12, 0, 10_000),
];

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn noise(&mut self) -> f64 {
        self.unit() + self.unit() + self.unit() - 1.5
    }
}

/// What happens on the board, in seconds.
#[derive(Default)]
struct Board {
    /// `(t, console, text)`; a busy console delays the next line.
    text: Vec<(f64, usize, String)>,
    edges: Vec<(f64, u8, bool)>,
    /// Piecewise linear voltage per rail.
    rails: [Vec<(f64, f64)>; ADC_CH],
    /// Start, identifier, flags and data of CAN messages, in the order they win the bus.
    can: Vec<(f64, u32, u8, Vec<u8>)>,
    /// The host does not read during these spans.
    stalls: Vec<(f64, f64)>,
    /// Transmissions lost entirely at these times.
    drops: Vec<f64>,
}

impl Board {
    fn say(&mut self, t: f64, ch: usize, s: &str) {
        self.text.push((t, ch, format!("{s}\r\n")));
    }
    fn set(&mut self, t: f64, line: &str, level: bool) {
        let bit = BUS_LINES.iter().position(|l| *l == line).unwrap() as u8;
        self.edges.push((t, bit, level));
    }
    /// Exponential approach to `to`, starting at the rail's current level.
    fn ramp(&mut self, rail: usize, t: f64, to: f64, tau: f64) {
        let from = self.rails[rail].last().map_or(0.0, |p| p.1);
        for i in 0..=16 {
            let x = i as f64 / 16.0 * 5.0;
            self.rails[rail].push((t + x * tau, to + (from - to) * (-x).exp()));
        }
        self.rails[rail].push((t + 5.5 * tau, to));
    }
    fn power_up(&mut self, t: f64) {
        for (rail, dt, v) in [(0, 0.0, 5.02), (1, 0.0042, 3.31), (2, 0.0071, 1.80), (3, 0.0098, 1.20)] {
            self.ramp(rail, t + dt, v, 0.0006);
        }
        self.set(t + 0.0150, "PGOOD", true);
        self.set(t + 0.0550, "nRST", true);
    }
    /// One 100 kHz transfer. `hang_after` stops with SDA low after that many bits.
    fn i2c(&mut self, t: f64, bytes: &[u8], hang_after: Option<usize>) -> f64 {
        let q = 2.5e-6;
        self.set(t, "SDA", false);
        let mut c = t + 2.0 * q;
        self.set(c, "SCL", false);
        let (mut level, mut bits) = (false, 0);
        for byte in bytes {
            for i in 0..9 {
                let b = i < 8 && byte >> (7 - i) & 1 == 1; // ninth bit: ACK, pulled low
                if b != level {
                    self.set(c + q, "SDA", b);
                    level = b;
                }
                self.set(c + 2.0 * q, "SCL", true);
                c += 4.0 * q;
                bits += 1;
                if hang_after == Some(bits) {
                    if level {
                        self.set(c + q, "SDA", false);
                    }
                    return c;
                }
                self.set(c, "SCL", false);
            }
        }
        if level {
            self.set(c + q, "SDA", false);
        }
        self.set(c + 2.0 * q, "SCL", true);
        self.set(c + 3.0 * q, "SDA", true);
        c + 4.0 * q
    }
    /// One selected SPI transfer in mode 0 at 50 kHz.
    fn spi(&mut self, t: f64, bytes: &[(u8, u8)]) {
        let h = 10e-6;
        self.set(t, "FLASH_CS", false);
        let (mut c, mut was) = (t + h, [None; 2]);
        for &(out, back) in bytes {
            for i in (0..8).rev() {
                for (w, (line, v)) in was.iter_mut().zip([("FLASH_MOSI", out), ("FLASH_MISO", back)]) {
                    let b = v >> i & 1 == 1;
                    if w.replace(b) != Some(b) {
                        self.set(c, line, b);
                    }
                }
                self.set(c + h, "FLASH_SCK", true);
                self.set(c + 2.0 * h, "FLASH_SCK", false);
                c += 2.0 * h;
            }
        }
        self.set(c + h, "FLASH_CS", true);
    }
    /// Text on a logic line at 19200 baud.
    fn wire(&mut self, mut t: f64, text: &str) {
        let bit = 1.0 / 19_200.0;
        for b in text.bytes() {
            let mut was = true;
            for (i, v) in [false].into_iter().chain((0..8).map(|i| b >> i & 1 == 1)).chain([true]).enumerate() {
                if v != was {
                    self.set(t + i as f64 * bit, "DBG_TX", v);
                    was = v;
                }
            }
            t += 10.0 * bit;
        }
    }
    /// Read a PHY register at 50 kHz. The PHY pulls the line low before it answers.
    fn mdio_read(&mut self, t: f64, phy: u32, reg: u32, value: Option<u16>) {
        let h = 10e-6;
        let head = 0b0110 << 12 | phy << 7 | reg << 2 | if value.is_some() { 0b10 } else { 0b11 };
        let word = (head as u64) << 16 | value.unwrap_or(0xFFFF) as u64;
        let mut was = true;
        for i in 0..64 {
            let (c, b) = (t + i as f64 * 2.0 * h, i < 32 || word >> (63 - i) & 1 == 1);
            if b != was {
                self.set(c, "MDIO", b);
                was = b;
            }
            self.set(c + h, "MDC", true);
            self.set(c + 2.0 * h, "MDC", false);
        }
        if !was {
            self.set(t + 128.0 * h, "MDIO", true);
        }
    }
    /// Traffic of a small vehicle network. `down` are the times without the motor controller.
    fn vehicle(&mut self, from: f64, to: f64, down: &[(f64, f64)]) {
        const BRS: u8 = can_flags::FD | can_flags::RATE_SWITCH;
        let up = |t: f64| !down.iter().any(|d| d.0 <= t && t < d.1);
        let mut every = |ms: f64, phase: f64, node: bool, id: u32, flags: u8, data: &dyn Fn(u32) -> Vec<u8>| {
            for n in 0.. {
                let t = from + (phase + n as f64 * ms) * 1e-3;
                if t >= to {
                    break;
                }
                if !node || up(t) {
                    self.can.push((t, id, flags, data(n)));
                }
            }
        };
        let rpm = |n: u32| 4 * (2200 + (n as f64 * 0.02).sin().mul_add(650.0, 0.0) as u32) as u16;
        every(10.0, 0.0, true, 0x0C0, 0, &|n| {
            let r = rpm(n).to_be_bytes();
            vec![r[0], r[1], 0x64, 0x3A, 0, 0, (n % 16) as u8, (r[1] ^ n as u8) | 1]
        });
        every(10.0, 1.3, true, 0x0C8, 0, &|n| vec![0x12, (80 + n % 9) as u8, 0xFF, (n % 16) as u8]);
        every(20.0, 2.1, false, 0x1A0, 0, &|n| {
            let v = 5400 + (n % 40) as u16;
            [v, v + 3, v - 2, v + 1].iter().flat_map(|w| w.to_be_bytes()).collect()
        });
        every(50.0, 3.7, false, 0x3A0, BRS, &|n| (0..24).map(|i| (i * 11 + n) as u8).collect());
        every(100.0, 5.5, false, 0x2F0, 0, &|n| vec![0x80, (n / 10) as u8, 0x4D]);
        every(1000.0, 7.0, false, 0x18FE_EE00, can_flags::EXTENDED, &|n| vec![(0x7B + n) as u8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        every(500.0, 8.2, false, 0x7DF, 0, &|_| vec![2, 1, 0x0C, 0, 0, 0, 0, 0]);
        every(500.0, 12.9, true, 0x7E8, 0, &|n| {
            let r = rpm(n * 50).to_be_bytes();
            vec![4, 0x41, 0x0C, r[0], r[1], 0, 0, 0]
        });
    }
    fn rom_banner(&mut self, t: f64, reason: &str) {
        self.say(t, 0, "ESP-ROM:esp32s3-20210327");
        self.say(t, 0, "Build:Mar 27 2021");
        self.say(t, 0, &format!("rst:{reason},boot:0x8 (SPI_FAST_FLASH_BOOT)"));
        self.say(t, 0, "SPIWP:0xee");
        self.say(t, 0, "mode:DIO, clock div:1");
        self.say(t, 0, "entry 0x403c98d0");
    }
    fn app_start(&mut self, t: f64) {
        self.say(t + 0.060, 0, "\x1b[0;32mI (74) boot: ESP-IDF v5.4 2nd stage bootloader\x1b[0m");
        self.say(t + 0.090, 0, "\x1b[0;32mI (91) boot: Loaded app from partition at offset 0x10000\x1b[0m");
        self.say(t + 0.180, 0, "I (182) app_main: board rev C, 8 MB PSRAM");
        self.say(t + 0.240, 1, "$BOOT,mcu=esp32s3,rev=C*3A");
        self.say(t + 0.260, 0, "I (263) i2c: bus 0 ready at 100 kHz");
        self.set(t + 0.200, "LED", true);
    }
    fn sensor_poll(&mut self, from: f64, to: f64, seed: u64) {
        let (mut t, mut n) = (from, 0u64);
        while t < to {
            let v = (n * 37 + seed) as u8;
            let e = self.i2c(t, &[0x90, 0x00], None);
            self.i2c(e + 20e-6, &[0x91, 0x19, v], None);
            if n % 5 == 0 {
                self.say(t + 0.002, 1, &format!("$TEMP,{}.{:02}*{:02X}", 24 + n % 3, v % 100, v));
            }
            self.set(t - 0.0004, "nINT", false);
            self.set(t + 0.0011, "nINT", true);
            t += 0.050;
            n += 1;
        }
    }

    fn build(scenario: &str, len: f64) -> Option<Self> {
        let mut b = Self::default();
        for (l, v) in [("SCL", true), ("SDA", true), ("nINT", true), ("BOOT0", true)] {
            b.set(0.0, l, v);
        }
        const POWER_ON: &str = "0x1 (POWERON)";
        let t0 = 0.12;
        match scenario {
            "healthy-boot" => {
                b.power_up(t0);
                b.rom_banner(t0 + 0.060, POWER_ON);
                b.app_start(t0 + 0.060);
                b.sensor_poll(t0 + 0.40, len, 11);
                b.say(t0 + 0.52, 0, "I (520) wifi: mode : sta (7c:df:a1:00:00:01)");
                b.set(t0 + 0.50, "WIFI_EN", true);
                b.say(t0 + 1.31, 0, "I (1310) wifi: connected, channel 6, rssi -52");
                b.say(t0 + 1.62, 0, "I (1620) app_main: online");
                let mut t = t0 + 3.0;
                while t < len {
                    b.say(t, 0, &format!("I ({:.0}) heartbeat: heap 214332 free", (t - t0) * 1000.0));
                    t += 1.0;
                }
            }
            "bus-traffic" => {
                for l in ["FLASH_CS", "DBG_TX", "MDIO"] {
                    b.set(0.0, l, true);
                }
                b.power_up(t0);
                b.rom_banner(t0 + 0.060, POWER_ON);
                b.app_start(t0 + 0.060);
                b.sensor_poll(t0 + 0.40, len, 11);
                b.wire(t0 + 0.30, "flash: probing\r\n");
                b.spi(t0 + 0.32, &[(0x9F, 0xFF), (0, 0xEF), (0, 0x40), (0, 0x18)]);
                b.wire(t0 + 0.33, "flash: W25Q128, 16 MB\r\n");
                b.say(t0 + 0.50, 0, "I (500) eth: waiting for link");
                let (mut t, mut n) = (t0 + 0.42, 0u32);
                while t < len {
                    // Address 1 answers. The driver also asks 0, where nothing is fitted.
                    let up = t > t0 + 2.4;
                    b.mdio_read(t, 1, 1, Some(if up { 0x796D } else { 0x7949 }));
                    if n % 8 == 3 {
                        b.mdio_read(t + 0.004, 0, 2, None);
                    }
                    let page = n * 16;
                    let mut read = vec![(0x03, 0xFF), ((page >> 16) as u8, 0xFF), ((page >> 8) as u8, 0xFF), (page as u8, 0xFF)];
                    read.extend((0..8).map(|i| (0, b"BaudBnch"[i] ^ if n % 2 == 1 { 0x20 } else { 0 })));
                    b.spi(t + 0.012, &read);
                    b.wire(t + 0.018, &format!("rpm={}\r\n", 1180 + n * 7 % 40));
                    t += 0.100;
                    n += 1;
                }
                b.say(t0 + 2.41, 0, "I (2410) eth: link up, 100 Mbit/s full duplex");
            }
            "can-dropout" => {
                b.power_up(t0);
                b.rom_banner(t0 + 0.060, POWER_ON);
                b.app_start(t0 + 0.060);
                b.sensor_poll(t0 + 0.40, len, 11);
                b.say(t0 + 0.47, 0, "I (470) can: bus up, 500 kbit/s, data 2 Mbit/s");
                let (from, mut dips, mut t) = (t0 + 0.48, vec![], 2.6043);
                while t < len {
                    // A load switches on; the supply of the transceivers gives way.
                    b.ramp(0, t, 4.02, 0.0004);
                    b.ramp(0, t + 0.012, 5.02, 0.0009);
                    for (i, code) in [can_error::STUFF, can_error::FORM, can_error::CRC, can_error::ACK].iter().cycle().take(14).enumerate()
                    {
                        b.can.push((t + 0.0011 + i as f64 * 0.0007, *code as u32, can_flags::ERROR, vec![]));
                    }
                    dips.push((t, t + 0.84));
                    b.say(
                        t + 0.25,
                        0,
                        &format!("\x1b[0;31mE ({:.0}) gateway: 0x0C0 timeout, torque request dropped\x1b[0m", (t + 0.25 - t0) * 1e3),
                    );
                    b.say(t + 0.86, 0, &format!("I ({:.0}) gateway: motor controller is back", (t + 0.86 - t0) * 1e3));
                    t += 3.7;
                }
                b.vehicle(from, len, &dips);
            }
            "brownout-bootloop" => {
                b.power_up(t0);
                let (mut t, mut reason) = (t0 + 0.060, POWER_ON);
                while t < len {
                    b.rom_banner(t, reason);
                    b.app_start(t);
                    b.sensor_poll(t + 0.40, t + 1.28, 11);
                    b.say(t + 1.20, 0, "I (1202) wifi: starting radio calibration");
                    let s = t + 1.310;
                    b.set(s, "WIFI_EN", true);
                    // The inrush sags the input a little and the 3.3 V rail a lot.
                    b.ramp(0, s, 4.78, 0.00015);
                    b.ramp(1, s, 2.52, 0.00022);
                    b.set(s + 0.00041, "nRST", false);
                    b.set(s + 0.00046, "WIFI_EN", false);
                    b.set(s + 0.00047, "LED", false);
                    b.ramp(1, s + 0.0016, 3.31, 0.0009);
                    b.ramp(0, s + 0.0016, 5.02, 0.0006);
                    b.set(s + 0.0450, "nRST", true);
                    t = s + 0.050;
                    reason = "0xf (BROWNOUT_RST)";
                }
            }
            "i2c-stuck-bus" => {
                b.power_up(t0);
                b.rom_banner(t0 + 0.060, POWER_ON);
                b.app_start(t0 + 0.060);
                let hang = 2.60;
                b.sensor_poll(t0 + 0.40, hang - 0.03, 11);
                b.i2c(hang, &[0x91, 0x19, 0x40], Some(22));
                let mut t = hang + 0.1;
                let mut n = 0;
                while t < len {
                    b.say(t, 0, &format!("\x1b[0;31mE ({:.0}) i2c: transaction timeout on bus 0, addr 0x48\x1b[0m", (t - t0) * 1000.0));
                    if n % 4 == 3 {
                        b.say(t + 0.01, 0, "W (0) sensor: retrying in 400 ms");
                    }
                    t += 0.4;
                    n += 1;
                }
            }
            "shorted-rail" => {
                for (rail, dt, v) in [(0, 0.0, 5.02), (1, 0.0042, 3.31), (2, 0.0071, 1.80)] {
                    b.ramp(rail, t0 + dt, v, 0.0006);
                }
                let mut t = t0 + 0.0098;
                while t < len {
                    b.ramp(3, t, 0.46, 0.0005);
                    b.ramp(3, t + 0.0040, 0.0, 0.0008);
                    b.ramp(0, t, 4.90, 0.0003);
                    b.ramp(0, t + 0.0040, 5.02, 0.0003);
                    t += 0.110;
                }
            }
            "link-overrun" => {
                b.power_up(t0);
                b.rom_banner(t0 + 0.060, POWER_ON);
                b.app_start(t0 + 0.060);
                b.sensor_poll(t0 + 0.40, len, 11);
                let mut t = t0 + 0.6;
                let mut n = 0;
                while t < len {
                    b.say(t, 0, &format!("I ({:.0}) log: block {n:05} written, 4096 bytes, crc ok", (t - t0) * 1000.0));
                    t += 0.012;
                    n += 1;
                }
                b.stalls = vec![(2.0, 2.6), (4.4, 4.75)];
                b.drops = vec![3.3, 5.6];
            }
            _ => return None,
        }
        b.text.sort_by(|a, b| a.0.total_cmp(&b.0));
        b.edges.sort_by(|a, b| a.0.total_cmp(&b.0));
        b.can.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut free = 0.0;
        for (t, id, flags, data) in &mut b.can {
            // One at a time, with three idle bits between them.
            *t = t.max(free);
            let (slow, fast) = CanMessage { id: *id, flags: *flags, len: data.len() as u8, data }.wire_bits();
            free = *t + (slow + 3) as f64 / CAN_RATES.0 as f64 + fast as f64 / CAN_RATES.1 as f64;
        }
        Some(b)
    }

    fn volts(&self, rail: usize, t: f64) -> f64 {
        let k = &self.rails[rail];
        // Later ramps override the tail of earlier ones.
        let i = k.partition_point(|p| p.0 <= t);
        match (i.checked_sub(1).map(|j| k[j]), k.get(i)) {
            (Some(a), Some(b)) if b.0 > a.0 => a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0),
            (Some(a), _) => a.1,
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Consoles, sideband GPIO and rails: an ESP32-S3 probe.
    Board,
    /// A second, independent logic probe on some of the same nets.
    Logic,
}

struct Cores(Vec<Box<dyn CaptureCore + Send>>);
impl CaptureCore for Cores {
    fn describe(&self, m: &mut ManifestWriter<'_>) {
        self.0.iter().for_each(|c| c.describe(m));
    }
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        // No early exit, or a blocked core would starve the ones after it.
        let mut r = Ok(());
        for c in &mut self.0 {
            r = r.and(c.poll(now, out));
        }
        r
    }
}

pub struct SimProbe {
    board: Board,
    role: Role,
    bench: Bench<Cores>,
    tx: Box<TxBuffer<8192>>,
    uart: Vec<UartProducer<'static>>,
    gpio: EdgeProducer<'static>,
    adc: Option<AdcProducer<'static, ADC_N>>,
    can: Option<CanProducer<'static, 64>>,
    /// `(end, console, bytes)` as the UART hardware would deliver them.
    chunks: Vec<(f64, usize, Vec<u8>)>,
    at: (usize, usize, u64, usize),
    state: u32,
    now: Ns,
    rate: f64,
    ticks0: f64,
    rng: Rng,
    net: Option<Network>,
}

/// A pretend radio. The addresses are reserved for documentation.
struct Network {
    state: &'static NetState,
    /// When the current attempt ends, and how.
    settles: Option<(Ns, u8)>,
}

fn leak<T>(v: T) -> &'static mut T {
    Box::leak(Box::new(v))
}

impl SimProbe {
    /// `len` bounds how much board activity is scripted, in seconds.
    pub fn new(scenario: &str, role: Role, seed: u64, len: f64) -> Option<Self> {
        Self::build(scenario, role, seed, len, false)
    }

    /// Like `new`, for a probe that takes Wi-Fi settings. It joins any network
    /// but one called "missing".
    pub fn networked(scenario: &str, role: Role, seed: u64, len: f64) -> Option<Self> {
        Self::build(scenario, role, seed, len, true)
    }

    fn build(scenario: &str, role: Role, seed: u64, len: f64, wifi: bool) -> Option<Self> {
        let mut board = Board::build(scenario, len)?;
        for r in &mut board.rails {
            // Overlapping ramps: keep the most recently added point at any time.
            let mut out: Vec<(f64, f64)> = Vec::with_capacity(r.len());
            for &p in r.iter() {
                while out.last().is_some_and(|l| l.0 >= p.0) {
                    out.pop();
                }
                out.push(p);
            }
            *r = out;
        }
        let mut busy = [0.0f64; 2];
        let mut chunks = vec![];
        for (t, ch, s) in &board.text {
            for c in s.as_bytes().chunks(32) {
                busy[*ch] = busy[*ch].max(*t) + c.len() as f64 * CHAR_S;
                chunks.push((busy[*ch], *ch, c.to_vec()));
            }
        }
        chunks.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut cores: Vec<Box<dyn CaptureCore + Send>> = vec![];
        let (gp, gc) = leak(EdgeRing::<1024>::new()).split();
        let (mut uart, mut adc, mut can) = (vec![], None, None);
        let (name, uid, ppm, ticks0) = match role {
            Role::Board => {
                for (id, name) in [(0, "console"), (1, "telemetry")] {
                    let (p, c) = leak(UartRing::<32>::new()).split();
                    uart.push(p);
                    cores.push(Box::new(UartCore::new(id, name, BAUD, TICK_HZ, c)));
                }
                let lines: &[&str] = if scenario == "bus-traffic" { &BUS_LINES } else { &LINES };
                cores.push(Box::new(GpioCore::new(4, "sideband", lines, TICK_HZ, 0, gc)));
                let (p, c) = leak(AdcRing::<ADC_N, 8>::new()).split();
                adc = Some(p);
                cores.push(Box::new(AdcCore::new(8, 12, RAILS, CONV_TICKS << 8, c)));
                if !board.can.is_empty() {
                    let (p, c) = leak(CanRing::<64, 64>::new()).split();
                    can = Some(p);
                    cores.push(Box::new(CanCore::new(12, "vehicle", CAN_RATES.0, CAN_RATES.1, c)));
                }
                ("Board probe (ESP32-S3)", *b"SIMBOARD", 38.0, 3_217_000.0)
            }
            Role::Logic => {
                cores.push(Box::new(GpioCore::new(4, "logic", &LOGIC_LINES, TICK_HZ, 0, gc)));
                ("Logic probe (RP2040)", *b"SIMLOGIC", -61.0, 911_000.0)
            }
        };
        let net = wifi.then(|| {
            let state: &'static NetState = leak(NetState::new());
            cores.push(Box::new(NetCore::new(state, DEFAULT_PORT, TICK_HZ)));
            Network { state, settles: None }
        });
        let flags = if wifi { device_flags::CAN_NET } else { 0 };
        let info = DeviceInfo { flags, tick_hz: TICK_HZ, boot_id: seed as u32 | 1, uid, name, firmware: "simulated" };
        Some(Self {
            board,
            role,
            bench: Bench::new(info, Cores(cores)),
            tx: Box::new(TxBuffer::new()),
            uart,
            gpio: gp,
            adc,
            can,
            chunks,
            at: (0, 0, 0, 0),
            state: 0,
            now: 0,
            rate: 1.0 + ppm * 1e-6,
            ticks0,
            rng: Rng(seed ^ role as u64),
            net,
        })
    }

    fn ticks(&self, t: f64) -> u64 {
        (self.ticks0 + t * TICK_HZ as f64 * self.rate) as u64
    }

    /// Bytes from the host that reach the probe at `at`.
    pub fn receive(&mut self, bytes: &[u8], at: Ns) {
        let now = self.ticks(at as f64 * 1e-9);
        let net = &mut self.net;
        self.bench.on_rx(bytes, now, |c| {
            if let (HostCommand::JoinNetwork(c), Some(n)) = (c, net.as_mut()) {
                let first = if c.ssid.is_empty() { net_state::OFF } else { net_state::JOINING };
                n.state.set(first, [0; 4]);
                let end = if c.ssid == "missing" { net_state::FAILED } else { net_state::ONLINE };
                n.settles = (first == net_state::JOINING).then_some((at + 1_500_000_000, end));
            }
        });
    }

    /// Run the board and probe up to `to`; returns what the probe transmitted.
    pub fn advance(&mut self, to: Ns) -> Vec<u8> {
        let end = to as f64 * 1e-9;
        self.now = to;
        if let Some(n) = &mut self.net
            && let Some((_, end)) = n.settles.take_if(|s| s.0 <= to)
        {
            n.state.set(end, if end == net_state::ONLINE { [192, 0, 2, 10] } else { [0; 4] });
        }
        while let Some((t, ch, b)) = self.chunks.get(self.at.0).filter(|c| c.0 <= end) {
            let ticks = self.ticks(*t);
            if let Some(p) = self.uart.get_mut(*ch) {
                p.push(b, ticks, (CHAR_S * TICK_HZ as f64).round() as u32, 0);
            }
            self.at.0 += 1;
        }
        while let Some(&(t, bit, level)) = self.board.edges.get(self.at.1).filter(|e| e.0 <= end) {
            let before = self.pins();
            self.state = self.state & !(1 << bit) | (level as u32) << bit;
            // The initial levels at t = 0 are one observation, not a burst of edges.
            let more = self.board.edges.get(self.at.1 + 1).is_some_and(|n| n.0 == t);
            if (self.pins() != before || self.at.1 == 0 || t == 0.0) && !(more && t == 0.0) {
                let ticks = self.ticks(t);
                let pins = self.pins();
                self.gpio.push(ticks, pins);
            }
            self.at.1 += 1;
        }
        while let Some((t, id, flags, data)) = self.board.can.get(self.at.3).filter(|m| m.0 + 0.0003 <= end) {
            let ticks = self.ticks(*t);
            if let Some(p) = &mut self.can {
                p.push(ticks, CanMessage { id: *id, flags: *flags, len: data.len() as u8, data });
            }
            self.at.3 += 1;
        }
        if self.adc.is_some() {
            let block_s = ADC_N as f64 * CONV_TICKS as f64 / TICK_HZ as f64 / self.rate;
            while (self.at.2 + 1) as f64 * block_s <= end {
                let t0 = self.at.2 as f64 * block_s;
                let mut s = [0u16; ADC_N];
                for (i, v) in s.iter_mut().enumerate() {
                    let ch = i % ADC_CH;
                    let t = t0 + i as f64 * block_s / ADC_N as f64;
                    let volts = self.board.volts(ch, t);
                    let ripple = (t * 1170.0 * std::f64::consts::TAU).sin() * 0.0025 * volts;
                    let v_in = (volts + ripple + self.rng.noise() * 0.006).max(0.0);
                    *v = (v_in / (RAILS[ch].scale_nano as f64 * 1e-9)).round().min(4095.0) as u16;
                }
                let ticks = self.ticks(t0);
                if let Some(adc) = &mut self.adc {
                    adc.push(ticks, s);
                }
                self.at.2 += 1;
            }
        }
        let stalled = self.board.stalls.iter().any(|s| self.role == Role::Board && s.0 <= end && end < s.1);
        if stalled {
            return vec![];
        }
        let now = self.ticks(end);
        self.tx.clear();
        self.bench.poll(|| now, &mut *self.tx);
        self.tx.as_slice().to_vec()
    }

    fn pins(&self) -> u32 {
        match self.role {
            Role::Board => self.state,
            Role::Logic => LOGIC_BITS.iter().enumerate().fold(0, |a, (i, b)| a | (self.state >> b & 1) << i),
        }
    }

    pub fn now(&self) -> Ns {
        self.now
    }
}

pub fn uri(scenario: &str, role: Role) -> String {
    format!("sim://{scenario}{}", if role == Role::Logic { "?probe=logic" } else { "" })
}

/// Produce a complete recording as if a host had been attached to the probes.
pub fn generate(scenario: &str, roles: &[Role], seed: u64, seconds: f64) -> Option<Vec<Record>> {
    let mut out: Vec<Record> = vec![];
    for (i, &role) in roles.iter().enumerate() {
        let src = i as u8;
        out.push(Record::Source { src, uri: uri(scenario, role) });
        out.push(Record::Link { src, rx_ns: 0, state: crate::record::LinkState::Up, detail: "simulated".into() });
        let mut p = SimProbe::new(scenario, role, seed, seconds)?;
        let mut rng = Rng(seed.wrapping_mul(31) + src as u64 + 5);
        let mut rx = Deframer::new();
        let (mut t, mut next_sync): (Ns, Ns) = (0, 60_000_000);
        let mut drops = p.board.drops.clone();
        let mut last_rx = 0;
        while (t as f64) < seconds * 1e9 {
            let mut step = t + 4_000_000;
            if step >= next_sync {
                let mut wire = [0; MAX_WIRE];
                let h = FrameHeaderV1::new(FrameType::SyncReq, 0, 0, 0, 0);
                let n = encode_frame(h, &[&(next_sync as u64).to_le_bytes()], &mut wire).unwrap();
                // One way about 0.15 ms, with the odd scheduling hiccup.
                let slow = if rng.unit() < 0.15 { 3e6 * rng.unit() } else { 0.0 };
                step = next_sync + (120e3 + 60e3 * rng.unit() + slow) as Ns;
                p.receive(&wire[..n], step);
                next_sync += 250_000_000;
            }
            t = step;
            let bytes = p.advance(t);
            if !bytes.is_empty() && drops.first().is_some_and(|d| role == Role::Board && *d * 1e9 <= t as f64) {
                drops.remove(0);
                continue;
            }
            last_rx = (t + (120e3 + 60e3 * rng.unit()) as Ns).max(last_rx);
            rx.feed(&bytes, |f| {
                let f = f.expect("simulated link is error free");
                let mut raw = f.header.to_bytes().to_vec();
                raw.extend_from_slice(f.payload);
                out.push(Record::Frame { src, rx_ns: last_rx, raw, note: None });
            });
        }
        out.push(Record::Link { src, rx_ns: t, state: crate::record::LinkState::Closed, detail: "end of recording".into() });
    }
    // Declarations first, then everything in arrival order.
    out.sort_by_key(|r| match r {
        Record::Source { src, .. } | Record::Align { src, .. } | Record::Arrange { src, .. } => (0, *src as Ns),
        Record::Link { rx_ns, .. } | Record::Frame { rx_ns, .. } | Record::BadFrames { rx_ns, .. } => (1, *rx_ns),
        Record::Marker { t_ns, .. } => (1, *t_ns),
    });
    Some(out)
}
