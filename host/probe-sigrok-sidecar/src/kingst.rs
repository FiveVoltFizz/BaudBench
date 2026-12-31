//! The Kingst LA1010: 16 channels, no memory of its own, so every sample has to fit
//! through USB as it is taken.
//!
//! sigrok's driver for it is only in the development version, and says nothing when
//! samples go missing. [`Pace`] notices, by holding the number of samples against the clock.

use crate::{Config, Kind};
use bbench_core_proto::{
    CaptureCore, FrameSink, Full,
    protocol::{Gap, ManifestWriter, gap_reason, host::rate_text},
};
use std::{
    cell::Cell,
    collections::VecDeque,
    path::{Path, PathBuf},
    rc::Rc,
};

pub const DRIVER: &str = "kingst-la2016";
pub const CHANNELS: usize = 16;
/// All divide the 800 MHz that the analyzer derives its sample clock from.
const RATES: [u32; 14] = [
    20_000,
    50_000,
    100_000,
    200_000,
    500_000,
    1_000_000,
    2_000_000,
    5_000_000,
    10_000_000,
    16_000_000,
    20_000_000,
    32_000_000,
    50_000_000,
    100_000_000,
];
/// Bits per second. The vendor allows 100 MHz with 3 channels and 50 MHz with 6.
const USB_LIMIT: u64 = 300_000_000;
/// The thresholds sigrok offers, in volts.
const LEVELS: [&str; 8] = ["0.4", "0.6", "0.9", "1.2", "1.4", "2.0", "2.5", "4.0"];
/// The driver hands samples on in blocks of this many, or after a moment if they trickle in.
const BLOCK: f64 = (4u32 << 20) as f64;
const TRICKLE: f64 = 16e6;

pub fn check_rate(rate: u32, channels: usize) -> Result<(), String> {
    if !RATES.contains(&rate) {
        let near = RATES.into_iter().min_by_key(|r| r.abs_diff(rate)).unwrap();
        return Err(format!("the LA1010 cannot sample at {}. The nearest rate is {}", rate_text(rate), rate_text(near)));
    }
    let fits = |r: u32| r as u64 * channels as u64 <= USB_LIMIT;
    if !fits(rate) {
        let lower = RATES.into_iter().rev().find(|r| fits(*r)).unwrap();
        return Err(format!(
            "{channels} channels at {} are too much for USB. Record at most {} channels at that rate, or choose {} or less",
            rate_text(rate),
            USB_LIMIT / rate as u64,
            rate_text(lower)
        ));
    }
    Ok(())
}

pub fn level(v: &str) -> Result<&'static str, String> {
    let volts = v.trim().trim_end_matches(['V', 'v']).trim().parse::<f64>().ok();
    let known = LEVELS.into_iter().find(|l| volts == l.parse().ok());
    known.ok_or_else(|| format!("threshold={v} is not one of {} V", LEVELS.join(", ")))
}

const FIRMWARE: &str = "kingst-la-01a2.fw";
/// Where sigrok looks without being told.
pub const FIRMWARE_HOME: &str = if cfg!(windows) { r"%LOCALAPPDATA%\sigrok-firmware" } else { "~/.local/share/sigrok-firmware" };

/// A folder with Kingst's files, checked before sigrok-cli starts and fails less clearly.
pub fn firmware_folder(v: &str) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").filter(|_| !cfg!(windows));
    let dir = match (v.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => Path::new(&h).join(rest),
        _ => PathBuf::from(v),
    };
    let files = std::fs::read_dir(&dir).map_err(|e| format!("cannot read the firmware folder {}: {e}", dir.display()))?;
    let names: Vec<_> = files.flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
    let absent = if !names.iter().any(|n| n == FIRMWARE) {
        FIRMWARE
    } else if !names.iter().any(|n| n.starts_with("kingst-la1010") && n.ends_with("-fpga.bitstream")) {
        "kingst-la1010…-fpga.bitstream"
    } else {
        return Ok(dir);
    };
    Err(format!("{absent} is not in {}. docs/setup.md tells how to extract it from Kingst's software", dir.display()))
}

/// What sigrok-cli's messages mean for this analyzer, where they need words of their own.
pub fn reason(said: &[String], seconds: f64) -> Option<String> {
    let has = |s: &str| said.iter().any(|l| l.contains(s));
    if has("Driver kingst-la2016 not found") {
        let how = if cfg!(target_os = "macos") {
            "Run: brew uninstall sigrok-cli libsigrok; brew install --HEAD libsigrok sigrok-cli"
        } else {
            "Install a nightly build from sigrok.org"
        };
        return Some(format!("this sigrok-cli is too old for the LA1010, as every release up to now is. {how}"));
    }
    if let Some(l) = said.iter().find(|l| l.contains("Failed to open resource")) {
        let file = l.split('\'').nth(1).unwrap_or("its firmware");
        return Some(format!(
            "the file {file} is missing. Extract it from Kingst's software as docs/setup.md describes, and put it in {FIRMWARE_HOME} or fill in the firmware folder"
        ));
    }
    if has("Cannot identify as one of the supported") || has("Cannot find consistent device type") {
        return Some("sigrok does not know this Kingst model".into());
    }
    if has("FPGA bitstream") {
        return Some("the analyzer did not accept its firmware. Extract the files again, and plug it in again".into());
    }
    if has("Lost communication") {
        return Some(format!("the analyzer was unplugged after {seconds:.1} s"));
    }
    None
}

/// How long samples may wait before the driver hands them on.
fn block_seconds(c: &Config) -> f64 {
    let bits = c.rate as f64 * c.channels.len() as f64;
    if bits < TRICKLE { 0.75 } else { BLOCK / c.rate as f64 }
}

/// Silence that means the stream has died, at the start and later on.
pub fn patience(c: &Config) -> Option<(f64, f64)> {
    (c.kind == Kind::Kingst).then(|| (15.0 + block_seconds(c), 3.0 + block_seconds(c)))
}

/// Notices missing samples. A sample cannot arrive before it was taken, so the smallest
/// delay in a while stays the same, until some never arrive and all later ones seem late.
///
/// Losses shorter than `tolerance` cannot be told from USB having been busy.
pub struct Pace {
    rate: f64,
    tolerance: f64,
    span: f64,
    began: f64,
    /// Smallest delay of the current span, and the sample it was seen at.
    best: (f64, u64),
    /// The same for the spans before. Only a few, because the two clocks drift apart.
    past: VecDeque<(f64, u64)>,
}
impl Pace {
    pub fn new(c: &Config) -> Option<Self> {
        let block = block_seconds(c);
        // One USB transfer holds 512 KiB, and is cut short after half a second.
        let transfer = (4_194_304.0 / (c.rate as f64 * c.channels.len() as f64)).min(0.5);
        (c.kind == Kind::Kingst).then(|| Self {
            rate: c.rate as f64,
            tolerance: 0.05 + transfer,
            span: (1.5 * block).max(2.0),
            began: 0.0,
            best: (f64::INFINITY, 0),
            past: VecDeque::new(),
        })
    }
    /// At `now` seconds, `index` samples had arrived. Returns the samples that are missing,
    /// and the last one that was certainly on time.
    pub fn check(&mut self, now: f64, index: u64) -> Option<(u32, u64)> {
        let delay = now - index as f64 / self.rate;
        if delay < self.best.0 {
            self.best = (delay, index);
        }
        if now - self.began < self.span {
            return None;
        }
        let now_best = std::mem::replace(&mut self.best, (f64::INFINITY, 0));
        self.began = now;
        let good = self.past.iter().copied().min_by(|a, b| a.0.total_cmp(&b.0));
        if self.past.len() == 8 {
            self.past.pop_front();
        }
        self.past.push_back(now_best);
        let (delay, at) = good?;
        let late = now_best.0 - delay;
        (late > self.tolerance).then_some(((late * self.rate) as u32, at))
    }
}

/// Puts one gap on the logic stream, over samples whose times are in doubt.
#[derive(Clone, Default)]
pub struct Doubt(Rc<Cell<Option<Gap>>>);
impl Doubt {
    pub fn since(&self, start_ticks: u64, lost: u32) {
        self.0.set(Some(Gap { reason: gap_reason::HW_OVERRUN, lost, start_ticks }));
    }
}
impl CaptureCore for Doubt {
    fn describe(&self, _: &mut ManifestWriter<'_>) {}
    fn poll(&mut self, now: u64, out: &mut dyn FrameSink) -> Result<(), Full> {
        if let Some(g) = self.0.get() {
            out.gap(0, now, g)?;
            self.0.set(None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    #[test]
    fn rates_and_channels_that_fit_through_usb() {
        // The vendor's own table, where the rates exist.
        for (rate, channels) in [(100_000_000, 3), (50_000_000, 6), (32_000_000, 9), (16_000_000, 16)] {
            assert_eq!(check_rate(rate, channels), Ok(()));
        }
        assert!(RATES.iter().all(|r| 800_000_000 % r == 0));
        let e = check_rate(100_000_000, 16).unwrap_err();
        assert!(e.contains("at most 3 channels at that rate, or choose 16 MHz"), "{e}");
        assert!(check_rate(24_000_000, 1).unwrap_err().contains("nearest rate is 20 MHz"));
    }

    #[test]
    fn missing_samples_show_as_growing_delay() {
        let c = parse("la1010://?rate=16MHz").unwrap();
        // Blocks arrive every 262 ms, a varying few ms late. The analyzer's clock is 100 ppm slow.
        let run = |lost_from: f64, lost_rate: f64, lost_once: f64| {
            let mut p = Pace::new(&c).unwrap();
            for block in 1..2000u64 {
                let index = block * (4 << 20);
                let t = index as f64 / 16e6;
                let gone = if t > lost_from { lost_once + (t - lost_from) * lost_rate } else { 0.0 };
                let now = 1.0 + t * 1.0001 + gone + (block * 7 % 11) as f64 * 1e-3;
                if let Some(found) = p.check(now, index) {
                    return Some((t, found));
                }
            }
            None
        };
        assert_eq!(run(f64::MAX, 0.0, 0.0), None, "neither jitter nor drift is a loss");
        let (t, (lost, since)) = run(60.0, 0.0, 0.3).unwrap();
        assert!(t < 65.0 && since as f64 / 16e6 <= 60.0, "{t} {since}");
        assert!((4_500_000..5_100_000).contains(&lost), "{lost}");
        assert!(run(60.0, 0.02, 0.0).unwrap().0 < 75.0, "a steady trickle of losses adds up");
        assert!(Pace::new(&parse("fx2://").unwrap()).is_none());
    }

    #[test]
    fn a_short_hold_up_is_forgiven() {
        let c = parse("la1010://?rate=16MHz").unwrap();
        let mut p = Pace::new(&c).unwrap();
        for block in 1..200u64 {
            let index = block * (4 << 20);
            let late = if block % 40 == 20 { 0.4 } else { 0.0 };
            assert_eq!(p.check(index as f64 / 16e6 + late, index), None);
        }
    }

    #[test]
    fn failures_name_what_to_do() {
        let r = |l: &str| crate::reason(&[l.into()], 0.0, &parse("la1010://").unwrap());
        for (said, want) in [
            ("Driver kingst-la2016 not found.", "too old for the LA1010"),
            (
                "sr: resource: Failed to open resource 'kingst-la1010a2-fpga.bitstream' (use loglevel 5/spew for details).",
                "kingst-la1010a2-fpga.bitstream is missing",
            ),
            ("sr: kingst-la2016: Cannot claim USB interface. Another program or driver using it?", "KingstVIS"),
            ("sr: ezusb: failed to open device: LIBUSB_ERROR_ACCESS.", "did not allow access"),
            ("sr: kingst-la2016: Cannot open device: LIBUSB_ERROR_NOT_SUPPORTED.", "did not allow access"),
            ("sr: kingst-la2016: Device failed to re-enumerate.", "did not start its firmware"),
            ("sr: kingst-la2016: Cannot identify as one of the supported models.", "does not know this Kingst model"),
            ("No devices found.", "no analyzer found"),
        ] {
            let e = r(said);
            assert!(e.contains(want), "{said}: {e}");
            assert!(e.chars().count() < 300, "the app cuts it off: {e}");
        }
    }

    #[test]
    fn the_app_offers_only_what_works() {
        let json = include_str!("../la1010.json");
        let lists: Vec<Vec<&str>> = json
            .split("\"choices\": [")
            .skip(1)
            .map(|l| l.split(']').next().unwrap().split(',').map(|r| r.trim().trim_matches('"')).collect())
            .collect();
        assert_eq!(lists[0].len(), RATES.len());
        assert!(lists[0].iter().all(|r| check_rate(crate::hertz(r).unwrap(), 1).is_ok()));
        assert_eq!(lists[1].len(), LEVELS.len());
        assert!(lists[1].iter().all(|l| level(l).is_ok()));
    }
}
