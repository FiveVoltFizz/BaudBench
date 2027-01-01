//! Incremental fault detectors. They run as data arrives and look for what a
//! bench engineer looks for first: sagging rails, resets, stuck buses, boot loops
//! and alarming console lines. [`crate::Session::incidents`] then ties findings on
//! different streams together by time.

use crate::{
    Ns,
    can::{CanId, CanStore, error_text},
    store::{AnalogStore, EdgeStore, Severity, UartStore},
};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Place {
    pub source: usize,
    pub stream: usize,
    /// GPIO line within the port.
    pub line: usize,
}

/// Ordered from cause to symptom: power, then logic, then software.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Rail,
    Logic,
    Console,
    /// Spans several boots; not part of a single incident.
    Pattern,
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub place: Place,
    pub kind: Kind,
    pub severity: Severity,
    /// Probe time. Use `Session::finding_span` for session time.
    pub t0: Ns,
    pub t1: Ns,
    pub title: String,
    pub detail: String,
    pub count: u32,
    /// Index of the finding that most plausibly led to this one.
    pub cause: Option<usize>,
}

const CRITICAL: &[&str] = &[
    "kernel panic",
    "guru meditation",
    "brownout",
    "hardfault",
    "hard fault",
    "stack overflow",
    "watchdog reset",
    "wdt_rst",
    "rtcwdt",
    "assert failed",
    "segmentation fault",
    "unable to mount root",
];
const ERROR: &[&str] = &["error", "failed", "failure", "timeout", "timed out", "abort", "corrupt", "no ack", "nack", "oops", "fatal"];
const WARNING: &[&str] = &["warn", "retry", "retrying", "deprecated", "not found"];
const BOOT_BANNERS: &[&str] = &["esp-rom:", "u-boot ", "u-boot spl", "booting linux", "rp2040 boot", "*** booting"];

pub fn classify(text: &str) -> Severity {
    let t = text.to_ascii_lowercase();
    let has = |set: &[&str]| set.iter().any(|p| t.contains(p));
    let level = |c: char| t.strip_prefix(c).is_some_and(|r| r.starts_with(" ("));
    if has(CRITICAL) {
        Severity::Critical
    } else if level('e') || (has(ERROR) && !t.contains("0 error") && !t.contains("no error")) {
        Severity::Error
    } else if level('w') || has(WARNING) {
        Severity::Warning
    } else {
        Severity::Info
    }
}

pub fn fmt_ns(ns: Ns) -> String {
    let a = ns.unsigned_abs() as f64;
    let (v, u) = match a {
        a if a < 1e3 => (a, "ns"),
        a if a < 1e6 => (a / 1e3, "µs"),
        a if a < 1e9 => (a / 1e6, "ms"),
        a => (a / 1e9, "s"),
    };
    let digits = if u == "ns" || v >= 100.0 {
        0
    } else if v >= 10.0 {
        1
    } else {
        2
    };
    format!("{}{v:.digits$} {u}", if ns < 0 { "−" } else { "" })
}

struct RailMonitor {
    nominal: Option<f64>,
    window: (Ns, f64, f64, f64, u32),
    settled: (f64, Ns),
    run: u32,
    open: Option<(usize, f64, bool)>,
    first_bad: Ns,
    low_since: Option<Ns>,
    peak: f64,
    hiccups: Vec<Ns>,
    hiccup_finding: Option<usize>,
}

#[derive(Default)]
struct LineMonitor {
    low_since: Option<Ns>,
    open: Option<usize>,
}

#[derive(Default)]
struct ConsoleMonitor {
    seen: HashMap<String, usize>,
    banners: HashMap<String, Vec<Ns>>,
    boot_loop: Option<usize>,
}

#[derive(Default)]
struct BusMonitor {
    /// The finding that collects errors, and when the last one was.
    errors: Option<(usize, Ns)>,
    /// Good messages since the last error.
    good: u32,
    ever: bool,
    silent: HashMap<CanId, usize>,
    swept: Ns,
}

#[derive(Default)]
pub struct Analyzer {
    pub findings: Vec<Finding>,
    pub(crate) dirty: bool,
    rails: HashMap<Place, RailMonitor>,
    lines: HashMap<Place, LineMonitor>,
    consoles: HashMap<Place, ConsoleMonitor>,
    next_edge: HashMap<Place, usize>,
    buses: HashMap<Place, BusMonitor>,
}

/// Beyond this the list is noise and only costs memory.
const MAX_FINDINGS: usize = 5_000;
const STUCK_LOW: Ns = 25_000_000; // SMBus tTIMEOUT minimum

fn is_reset(n: &str) -> bool {
    n.contains("RST") || n.contains("RESET")
}
fn is_power_good(n: &str) -> bool {
    n.contains("PGOOD") || n.contains("PG_") || n.contains("_PG") || n.contains("PWROK")
}
fn is_i2c(n: &str) -> bool {
    n.contains("SDA") || n.contains("SCL")
}

impl Analyzer {
    fn add(&mut self, place: Place, kind: Kind, severity: Severity, t0: Ns, title: String, detail: String) -> usize {
        self.dirty = true;
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(Finding { place, kind, severity, t0, t1: t0, title, detail, count: 1, cause: None });
        }
        self.findings.len() - 1
    }

    pub fn on_analog(&mut self, place: Place, name: &str, store: &AnalogStore, first: usize) {
        let Some(seg) = store.segments.last().copied().filter(|_| store.unit == bbench_protocol::Unit::Volt) else { return };
        for i in first..store.raw().len() {
            let t = seg.time_of(i);
            self.rail_sample(place, name, t, store.volts(store.raw()[i]));
        }
    }

    fn rail_sample(&mut self, place: Place, name: &str, t: Ns, v: f64) {
        let mut m = self.rails.remove(&place).unwrap_or(RailMonitor {
            nominal: None,
            window: (t, 0.0, f64::MAX, f64::MIN, 0),
            settled: (0.0, t),
            run: 0,
            open: None,
            first_bad: t,
            low_since: None,
            peak: 0.0,
            hiccups: vec![],
            hiccup_finding: None,
        });

        // Learn the nominal level: 40 ms flat within a few percent.
        let w = &mut m.window;
        *w = (w.0, w.1 + v, w.2.min(v), w.3.max(v), w.4 + 1);
        if t - w.0 >= 5_000_000 {
            let mean = w.1 / w.4 as f64;
            if mean < 0.3 || w.3 - w.2 > 0.06 * mean || (mean - m.settled.0).abs() > 0.03 * mean {
                m.settled = (mean, t);
            } else if t - m.settled.1 >= 40_000_000 && m.open.is_none() {
                m.nominal = Some(m.nominal.map_or(mean, |n| n * 0.9 + mean * 0.1));
                m.hiccups.clear();
            }
            m.window = (t, 0.0, f64::MAX, f64::MIN, 0);
        }

        let Some(n) = m.nominal else {
            // Started, then collapsed before ever settling: overcurrent hiccup.
            m.peak = m.peak.max(v);
            if m.peak > 0.25 && v < m.peak * 0.25 {
                m.peak = 0.0;
                m.hiccups.push(t);
                if m.hiccups.len() >= 3 {
                    let k = m.hiccups.len();
                    let period = (m.hiccups[k - 1] - m.hiccups[0]) / (k as Ns - 1);
                    let i = *m.hiccup_finding.get_or_insert_with(|| {
                        self.add(place, Kind::Rail, Severity::Critical, m.hiccups[0], format!("{name} never starts"), String::new())
                    });
                    let f = &mut self.findings[i];
                    (f.t1, f.count) = (t, k as u32);
                    f.detail = format!(
                        "{k} start attempts, one every {}. Typical of a regulator in overcurrent hiccup: check this rail for a short to ground.",
                        fmt_ns(period)
                    );
                }
            }
            self.rails.insert(place, m);
            return;
        };

        match m.open {
            None => {
                let bad = v < 0.92 * n || v > 1.10 * n;
                if !bad {
                    m.run = 0;
                } else {
                    if m.run == 0 {
                        m.first_bad = t;
                    }
                    m.run += 1;
                    if m.run >= 2 {
                        let low = v < n;
                        let title = format!("{name} {}", if low { "sagging" } else { "overshooting" });
                        let i = self.add(place, Kind::Rail, Severity::Warning, m.first_bad, title, String::new());
                        (m.open, m.run, m.low_since) = (Some((i, v, low)), 0, None);
                    }
                }
            }
            Some((i, worst, low)) => {
                let worst = if low { worst.min(v) } else { worst.max(v) };
                m.open = Some((i, worst, low));
                let f = &mut self.findings[i];
                f.t1 = t;
                let pct = (worst / n - 1.0) * 100.0;
                f.title = format!("{name} {} to {worst:.2} V", if low { "sagged" } else { "overshot" });
                f.detail = format!("{pct:+.0} % against {n:.2} V nominal, for {}", fmt_ns(f.t1 - f.t0)).replace('-', "−");
                f.severity = if pct.abs() > 15.0 { Severity::Error } else { Severity::Warning };
                m.run = if (v / n - 1.0).abs() < 0.05 { m.run + 1 } else { 0 };
                if v < 0.2 * n {
                    let since = *m.low_since.get_or_insert(t);
                    if t - since > 20_000_000 {
                        f.title = format!("{name} went off");
                        f.detail = format!("Fell from {n:.2} V and stayed down");
                        (m.nominal, m.open, m.peak) = (None, None, 0.0);
                    }
                } else {
                    m.low_since = None;
                }
                if m.run >= 2 {
                    (m.open, m.run) = (None, 0);
                }
                self.dirty = true;
            }
        }
        self.rails.insert(place, m);
    }

    pub fn on_edges(&mut self, place: Place, store: &EdgeStore) {
        let from = self.next_edge.insert(place, store.t.len()).unwrap_or(0);
        let Some(region) = store.known.last().cloned() else { return };
        let now = region.end;
        // First change recorded after the most recent hole, if it is new to us.
        let resumed =
            (from..store.t.len()).rev().find(|&i| store.known.len() > 1 && store.t[i] == region.start && store.toggled(i..i + 1) == 0);
        for (bit, raw) in store.names.iter().enumerate() {
            let name = raw.to_ascii_uppercase();
            let (reset, pg, i2c) = (is_reset(&name), is_power_good(&name), is_i2c(&name));
            if !(reset || pg || i2c) {
                continue;
            }
            let place = Place { line: bit, ..place };
            let mut m = self.lines.remove(&place).unwrap_or_default();
            for i in from..store.t.len() {
                let (t, high) = (store.t[i], store.state[i] >> bit & 1 == 1);
                if Some(i) == resumed {
                    // The line may have moved unseen, so anything measured across the hole is void.
                    m.low_since = (!high).then_some(t);
                    if let Some(i) = m.open.take() {
                        self.findings[i].detail = "Data was lost before the end".into();
                    }
                }
                if store.toggled(i..i + 1) >> bit & 1 == 0 {
                    continue;
                }
                if high {
                    m.low_since = None;
                    if let Some(i) = m.open.take() {
                        let f = &mut self.findings[i];
                        f.t1 = t;
                        f.detail = format!("Low for {}", fmt_ns(t - f.t0));
                        self.dirty = true;
                    }
                } else {
                    m.low_since = Some(t);
                    if reset || pg {
                        let (title, sev) = if reset {
                            (format!("{raw} asserted"), Severity::Warning)
                        } else {
                            (format!("{raw} dropped"), Severity::Error)
                        };
                        m.open = Some(self.add(place, Kind::Logic, sev, t, title, "Still low".into()));
                    }
                }
            }
            if let (true, None, Some(t)) = (i2c, m.open, m.low_since)
                && now - t > STUCK_LOW
            {
                m.open = Some(self.add(place, Kind::Logic, Severity::Error, t, format!("{raw} stuck low"), "Still low".into()));
            }
            if let Some(i) = m.open {
                let f = &mut self.findings[i];
                f.t1 = f.t1.max(now);
                f.detail = format!("Low for {} so far", fmt_ns(f.t1 - f.t0));
            }
            self.lines.insert(place, m);
        }
    }

    /// Errors on a CAN bus, and nodes that stop sending.
    pub fn on_can(&mut self, place: Place, name: &str, store: &CanStore, first: usize) {
        let mut m = self.buses.remove(&place).unwrap_or_default();
        for k in &store.messages[first..] {
            let Some(id) = k.key() else {
                // Errors less than half a second apart are one episode.
                let i = match m.errors.filter(|e| k.t0 - e.1 < 500_000_000) {
                    Some((i, _)) => i,
                    None => self.add(place, Kind::Logic, Severity::Error, k.t0, format!("Errors on {name}"), String::new()),
                };
                let (new, f) = (m.errors.is_none_or(|e| e.0 != i), &mut self.findings[i]);
                if !new {
                    f.count += 1;
                }
                f.t1 = k.t1;
                f.detail = if !m.ever && f.count > 10 {
                    format!("No message got through yet. Check that the bus runs at {} bit/s, and its termination.", store.bitrate)
                } else if f.detail.is_empty() {
                    error_text(k.id).into()
                } else {
                    std::mem::take(&mut f.detail)
                };
                (m.errors, m.good) = (Some((i, k.t0)), 0);
                self.dirty = true;
                continue;
            };
            (m.good, m.ever) = (m.good + 1, true);
            if let Some(i) = m.silent.remove(&id) {
                let f = &mut self.findings[i];
                f.t1 = k.t0;
                f.detail = format!("Silent for {}", fmt_ns(f.t1 - f.t0));
                self.dirty = true;
            }
        }
        // Periodic messages that stay away while the rest of the bus goes on.
        let now = store.messages.last().map_or(0, |l| l.t0);
        if now - m.swept > 20_000_000 {
            m.swept = now;
            for (&id, s) in store.ids.iter().filter(|x| x.1.is_periodic()) {
                let (Some(cycle), false) = (s.cycle(), m.silent.contains_key(&id)) else { continue };
                // The first one that failed to come, which is what a cause has to precede.
                let due = store.messages[s.last].t0.max(store.resumed) + cycle;
                if now - due > (cycle * 4).max(50_000_000) {
                    let title = format!("{name}: {id} stopped");
                    let detail = format!("It came every {} until then", fmt_ns(cycle));
                    m.silent.insert(id, self.add(place, Kind::Logic, Severity::Error, due, title, detail));
                }
            }
        }
        self.buses.insert(place, m);
    }

    pub fn on_lines(&mut self, place: Place, store: &UartStore, first: usize) {
        let mut m = self.consoles.remove(&place).unwrap_or_default();
        for l in &store.lines[first..] {
            // Digits vary between repeats of the same complaint.
            let key: String = l.text.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).take(120).collect();
            let low = l.text.to_ascii_lowercase();
            if BOOT_BANNERS.iter().any(|b| low.contains(b)) {
                let seen = m.banners.entry(key.clone()).or_default();
                seen.push(l.t0);
                if seen.len() >= 3 {
                    let (first, n) = (seen[0], seen.len());
                    let i = *m
                        .boot_loop
                        .get_or_insert_with(|| self.add(place, Kind::Pattern, Severity::Critical, first, String::new(), String::new()));
                    let f = &mut self.findings[i];
                    (f.t1, f.count, f.title) = (l.t1, n as u32, format!("Boot loop, {n} boots"));
                    f.detail = format!("The banner repeats every {}", fmt_ns((l.t0 - first) / (n as Ns - 1)));
                    self.dirty = true;
                }
            }
            if l.severity >= Severity::Error {
                // Critical lines stay separate, so each belongs to its own incident.
                if let Some(&i) = m.seen.get(&key).filter(|_| l.severity < Severity::Critical) {
                    self.findings[i].count += 1;
                    self.dirty = true;
                } else {
                    let title = l.text.trim().chars().take(140).collect();
                    let i = self.add(place, Kind::Console, l.severity, l.t0, title, String::new());
                    self.findings[i].t1 = l.t1;
                    m.seen.insert(key, i);
                }
            }
        }
        self.consoles.insert(place, m);
    }
}
