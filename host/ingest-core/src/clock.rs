//! Maps each probe's own clock onto session time.
//!
//! Every SYNC reply gives the four NTP timestamps. Queueing delay only ever adds
//! to the round trip, so the fastest exchanges in a sliding window are the honest
//! ones: those are fitted with a line (offset + skew). The true offset of an
//! exchange cannot be further from the estimate than half its round trip.
//!
//! Data is stored in the probe's time and mapped when read. A better estimate
//! therefore improves what is already on screen, and nothing is ever reordered.

use crate::Ns;
use std::collections::VecDeque;

const WINDOW: usize = 64;
/// Freeze the map this often, so later drift does not disturb old data.
const KNOT_EVERY: Ns = 10_000_000_000;
/// Crystals stay within 100 ppm, but the ceramic resonator of an Arduino may be off by 5000.
const MAX_SKEW: f64 = 1e-2;
/// Arrival times are too noisy to believe in such a clock.
const MAX_ARRIVAL_SKEW: f64 = 1e-3;

#[derive(Clone, Copy)]
struct Exchange {
    dev: Ns,
    offset: f64,
    rtt: f64,
}

#[derive(Clone, Copy, Debug)]
struct Line {
    dev: Ns,
    host: f64,
    rate: f64,
}
impl Line {
    fn at(&self, d: Ns) -> f64 {
        self.host + (d - self.dev) as f64 * self.rate
    }
}

/// How far a mapped timestamp can be trusted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quality {
    /// Host timestamps: accurate to the OS and USB latency only.
    HostStamped,
    /// Arrival times only; events may appear late by the link latency.
    Unsynced,
    Synced {
        error_ns: f64,
        skew_ppm: f64,
    },
}

pub struct ProbeClock {
    host_clock: bool,
    window: VecDeque<Exchange>,
    knots: Vec<(Ns, f64)>,
    tail: Line,
    synced: Option<(f64, f64)>,
    /// Smallest `host - dev` per second of plain arrivals, for probes that never answer SYNC.
    arrivals: VecDeque<(Ns, f64)>,
    /// Correction from aligning a shared edge.
    shift: Ns,
}

impl Default for ProbeClock {
    fn default() -> Self {
        Self {
            host_clock: false,
            window: VecDeque::new(),
            knots: Vec::new(),
            tail: Line { dev: 0, host: 0.0, rate: 1.0 },
            synced: None,
            arrivals: VecDeque::new(),
            shift: 0,
        }
    }
}

impl ProbeClock {
    pub fn set_host_clock(&mut self) {
        self.host_clock = true;
    }

    pub fn quality(&self) -> Quality {
        match self.synced {
            _ if self.host_clock => Quality::HostStamped,
            None => Quality::Unsynced,
            Some((error_ns, skew)) => Quality::Synced { error_ns, skew_ppm: skew * 1e6 },
        }
    }

    /// Move everything from this probe by `by`, on top of the estimate.
    pub fn nudge(&mut self, by: Ns) {
        self.shift += by;
    }
    pub fn to_session(&self, dev: Ns) -> Ns {
        self.estimate(dev) + self.shift
    }
    fn estimate(&self, dev: Ns) -> Ns {
        let i = self.knots.partition_point(|k| k.0 <= dev);
        match (i.checked_sub(1).map(|j| self.knots[j]), self.knots.get(i)) {
            (Some((d0, h0)), Some(&(d1, h1))) => (h0 + (dev - d0) as f64 * (h1 - h0) / (d1 - d0) as f64) as Ns,
            // Before the first knot, continue the first segment backwards.
            (None, Some(&(d0, h0))) => match self.knots.get(1) {
                Some(&(d1, h1)) => (h0 - (d0 - dev) as f64 * (h1 - h0) / (d1 - d0) as f64) as Ns,
                None => self.tail.at(dev) as Ns,
            },
            _ => self.tail.at(dev) as Ns,
        }
    }

    pub fn to_device(&self, host: Ns) -> Ns {
        let h = (host - self.shift) as f64;
        let i = self.knots.partition_point(|k| k.1 <= h);
        let seg = |a: (Ns, f64), b: (Ns, f64)| a.0 + ((h - a.1) * (b.0 - a.0) as f64 / (b.1 - a.1)) as Ns;
        let tail = || self.tail.dev + ((h - self.tail.host) / self.tail.rate) as Ns;
        match i {
            0 if self.knots.len() > 1 => seg(self.knots[0], self.knots[1]),
            0 => tail(),
            _ if i == self.knots.len() => tail(),
            _ => seg(self.knots[i - 1], self.knots[i]),
        }
    }

    /// Any frame: `dev` cannot have happened after it was received at `host`.
    pub fn on_arrival(&mut self, dev: Ns, host: Ns) {
        if self.host_clock || self.synced.is_some() {
            return;
        }
        let o = (host - dev) as f64;
        match self.arrivals.back_mut() {
            Some(b) if dev - b.0 < 1_000_000_000 => {
                if o >= b.1 {
                    return;
                }
                b.1 = o;
            }
            _ => {
                if self.arrivals.len() == 32 {
                    self.arrivals.pop_front();
                }
                self.arrivals.push_back((dev, o));
            }
        }
        // Delay only adds, so the clock line touches the arrivals from below.
        let a = &self.arrivals;
        let n = a.len() as f64;
        let mx = a.iter().map(|p| (p.0 - dev) as f64).sum::<f64>() / n;
        let my = a.iter().map(|p| p.1).sum::<f64>() / n;
        let sxx: f64 = a.iter().map(|p| ((p.0 - dev) as f64 - mx).powi(2)).sum();
        let sxy: f64 = a.iter().map(|p| ((p.0 - dev) as f64 - mx) * (p.1 - my)).sum();
        let skew = if a.len() >= 8 { (sxy / sxx).clamp(-MAX_ARRIVAL_SKEW, MAX_ARRIVAL_SKEW) } else { 0.0 };
        let base = a.iter().map(|p| p.1 - skew * (p.0 - dev) as f64).fold(f64::MAX, f64::min);
        self.retarget(Line { dev, host: dev as f64 + base, rate: 1.0 + skew }, dev);
    }

    /// One exchange: host send `t1`, probe receive `t2`, probe send `t3`, host receive `t4`.
    pub fn on_exchange(&mut self, t1: Ns, t2: Ns, t3: Ns, t4: Ns) {
        let rtt = ((t4 - t1) - (t3 - t2)) as f64;
        if self.host_clock || rtt < 0.0 || t3 < t2 {
            return;
        }
        let dev = t2 + (t3 - t2) / 2;
        let offset = ((t1 - t2) as f64 + (t4 - t3) as f64) / 2.0;
        if self.window.len() == WINDOW {
            self.window.pop_front();
        }
        self.window.push_back(Exchange { dev, offset, rtt });

        let best = self.window.iter().map(|e| e.rtt).fold(f64::MAX, f64::min);
        let good: Vec<_> = self.window.iter().filter(|e| e.rtt <= best * 1.5 + 20_000.0).collect();
        let weight = |e: &Exchange| 1.0 / (e.rtt + 1_000.0).powi(2);
        let sw: f64 = good.iter().map(|e| weight(e)).sum();
        let mx = good.iter().map(|e| weight(e) * (e.dev - dev) as f64).sum::<f64>() / sw;
        let my = good.iter().map(|e| weight(e) * e.offset).sum::<f64>() / sw;
        let (mut sxx, mut sxy) = (0.0, 0.0);
        for e in &good {
            let x = (e.dev - dev) as f64 - mx;
            sxx += weight(e) * x * x;
            sxy += weight(e) * x * (e.offset - my);
        }
        let span = good.last().unwrap().dev - good[0].dev;
        // Skew is meaningless until jitter is small compared to the baseline.
        let skew = if span > 1_000_000_000 && sxx > 0.0 { (sxy / sxx).clamp(-MAX_SKEW, MAX_SKEW) } else { 0.0 };
        self.synced = Some((best / 2.0, skew));
        self.retarget(Line { dev, host: dev as f64 + my - skew * mx, rate: 1.0 + skew }, dev);
    }

    /// Point the open end of the map at a new estimate without a step at the last knot.
    fn retarget(&mut self, est: Line, now: Ns) {
        match self.knots.last() {
            None => {
                self.tail = est;
                let first = self.window.front().map(|e| e.dev).or(self.arrivals.front().map(|a| a.0)).unwrap_or(now);
                if now - first > KNOT_EVERY {
                    self.knots.push((first, est.at(first)));
                    self.knots.push((now, est.at(now)));
                }
            }
            Some(&(d, h)) => {
                if now - d > KNOT_EVERY {
                    let here = self.tail.at(now);
                    self.knots.push((now, here));
                    return self.retarget(est, now);
                }
                let aim = now + KNOT_EVERY / 2;
                let rate = (est.at(aim) - h) / (aim - d) as f64;
                self.tail = Line { dev: d, host: h, rate: rate.clamp(0.5, 2.0) };
            }
        }
    }

    /// The probe rebooted: old exchanges say nothing about the new tick origin.
    pub fn restart(&mut self, dev: Ns) {
        let h = self.tail.at(dev);
        if self.synced.is_some() || !self.arrivals.is_empty() {
            if self.knots.is_empty() {
                let d = dev - 1_000_000_000;
                self.knots.push((d, self.tail.at(d)));
            }
            if self.knots.last().is_some_and(|k| k.0 < dev) {
                self.knots.push((dev, h));
            }
        }
        self.window.clear();
        self.synced = None;
        self.arrivals.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 60 s with heavy one-sided jitter.
    #[test]
    fn converges_despite_asymmetric_jitter() {
        converges(80.0);
    }
    #[test]
    fn a_ceramic_resonator_is_followed_too() {
        converges(5000.0);
        converges(-5000.0);
    }
    fn converges(ppm: f64) {
        let mut c = ProbeClock::default();
        let dev = |h: f64| (h * (1.0 + ppm * 1e-6) + 5e6) as Ns;
        let mut x = 7u64;
        let mut rnd = || {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (x >> 33) as f64 / (1u64 << 31) as f64
        };
        for i in 0..240 {
            let t1 = i as f64 * 250e6;
            let up = 100e3 + rnd() * 100e3 + if i % 3 == 0 { 4e6 * rnd() } else { 0.0 };
            let down = 100e3 + rnd() * 100e3;
            c.on_exchange(t1 as Ns, dev(t1 + up), dev(t1 + up + 5e3), (t1 + up + 5e3 + down) as Ns);
        }
        let Quality::Synced { error_ns, skew_ppm } = c.quality() else { panic!() };
        let want = (1.0 / (1.0 + ppm * 1e-6) - 1.0) * 1e6;
        assert!((skew_ppm - want).abs() < 3.0, "{skew_ppm}");
        assert!(error_ns < 200e3);
        let mut last = Ns::MIN;
        for i in 0..6000 {
            let h = i as f64 * 1e7;
            let got = c.to_session(dev(h));
            assert!((got as f64 - h).abs() < error_ns, "at {h}: {}", got as f64 - h);
            assert!(got > last, "monotonic");
            assert!((c.to_device(got) - dev(h)).abs() <= 4, "invertible");
            last = got;
        }
    }

    /// A logic analyzer has no SYNC: only arrival times, delayed 1 to 9 ms.
    #[test]
    fn arrivals_alone_track_drift() {
        let mut c = ProbeClock::default();
        let dev = |h: f64| (h * (1.0 - 100e-6)) as Ns;
        for i in 0..6000 {
            let h = i as f64 * 1e7;
            c.on_arrival(dev(h), (h + 1e6 + ((i * 7919) % 801) as f64 * 1e4) as Ns);
        }
        assert_eq!(c.quality(), Quality::Unsynced);
        let late = c.to_session(dev(59e9)) as f64 - 59e9;
        assert!((0.5e6..2.5e6).contains(&late), "late by the minimum latency only, got {late}");
        c.nudge(-late as Ns);
        assert!((c.to_session(dev(59e9)) - 59_000_000_000).abs() < 2);
    }
}
