//! The in-memory session: sources, their streams, and what was found in them.

use crate::{
    Ns,
    analyze::{Analyzer, Finding, Kind, Place},
    can::CanStore,
    clock::{ProbeClock, Quality},
    record::{LinkState, Record, parse_frame},
    store::{AnalogStore, EdgeStore, Severity, UartStore},
};
use bbench_protocol::{self as proto, Payload, StreamDesc, StreamKind, gap_reason, sync_flags};

pub enum StreamData {
    Uart(UartStore),
    Gpio(EdgeStore),
    Adc(AnalogStore),
    Can(CanStore),
}

#[derive(Clone, Copy, Debug)]
pub struct GapRecord {
    pub t0: Ns,
    pub t1: Ns,
    pub lost: u32,
    pub reason: u8,
}
impl GapRecord {
    pub fn reason_text(&self) -> &'static str {
        match self.reason {
            gap_reason::RING_OVERFLOW => "probe buffer overflowed",
            gap_reason::HW_OVERRUN => "hardware overrun",
            gap_reason::LINK_LOSS => "frames lost on the link",
            gap_reason::CAPTURE_STOPPED => "capture stopped",
            _ => "unknown reason",
        }
    }
}

pub struct Stream {
    pub id: u8,
    pub name: String,
    pub data: StreamData,
    pub gaps: Vec<GapRecord>,
}

/// Converts ticks of the current boot to probe time.
#[derive(Clone, Copy)]
struct Epoch {
    boot_id: u32,
    tick_hz: u32,
    tick0: u64,
    base: Ns,
}
impl Epoch {
    fn ns(&self, ticks: u64) -> Ns {
        let d = ticks as i128 - self.tick0 as i128;
        self.base + (d * 1_000_000_000 / self.tick_hz as i128) as Ns
    }
    fn span(&self, ticks: u32) -> Ns {
        (ticks as i128 * 1_000_000_000 / self.tick_hz as i128) as Ns
    }
}

pub struct Source {
    pub uri: String,
    pub name: String,
    pub firmware: String,
    pub flags: u8,
    pub state: LinkState,
    pub detail: String,
    pub clock: ProbeClock,
    pub streams: Vec<Stream>,
    pub bytes: u64,
    pub frames: u64,
    pub bad_frames: u64,
    pub lost_frames: u64,
    pub reboots: u32,
    /// Last word from a probe that can join a network.
    pub net: Option<proto::NetStatus>,
    /// What the probe last said about itself.
    pub note: String,
    pub last_rx: Ns,
    epoch: Option<Epoch>,
    last_seq: Option<u16>,
    last_dev: Ns,
    pending: Vec<(Ns, Vec<u8>)>,
}

impl Source {
    fn new(uri: String) -> Self {
        Self {
            name: uri.clone(),
            uri,
            firmware: String::new(),
            flags: 0,
            state: LinkState::Connecting,
            detail: String::new(),
            clock: ProbeClock::default(),
            streams: vec![],
            bytes: 0,
            frames: 0,
            bad_frames: 0,
            lost_frames: 0,
            reboots: 0,
            net: None,
            note: String::new(),
            last_rx: 0,
            epoch: None,
            last_seq: None,
            last_dev: Ns::MIN,
            pending: vec![],
        }
    }
    pub fn can_transmit(&self) -> bool {
        self.flags & proto::device_flags::CAN_TX != 0
    }

    /// This link accepts Wi-Fi settings.
    pub fn takes_network(&self) -> bool {
        self.flags & proto::device_flags::CAN_NET != 0 && ["serial:", "sim:"].iter().any(|s| self.uri.starts_with(s))
    }
    /// Address to connect to over the network, once the probe is on one.
    pub fn network_uri(&self) -> Option<String> {
        let n = self.net.filter(|n| n.state == proto::net_state::ONLINE)?;
        Some(format!("tcp://{}:{}", std::net::Ipv4Addr::from(n.ip), n.port))
    }

    fn hello(&mut self, h: &proto::Hello<'_>, ticks: u64, rx: Ns) {
        self.name = h.device.name.to_owned();
        self.firmware = h.device.firmware.to_owned();
        self.flags = h.device.flags;
        let boot_id = h.device.boot_id;
        if self.epoch.is_none_or(|e| e.boot_id != boot_id) {
            let base = if self.flags & proto::device_flags::HOST_CLOCK != 0 {
                self.clock.set_host_clock();
                ticks as Ns
            } else if self.epoch.is_some() {
                self.reboots += 1;
                self.net = None;
                let b = self.clock.to_device(rx).max(self.last_dev + 1);
                self.clock.restart(b);
                b
            } else {
                rx
            };
            self.epoch = Some(Epoch { boot_id, tick_hz: h.device.tick_hz, tick0: ticks, base });
        }
        for s in h.streams() {
            let kind = match s.desc {
                StreamDesc::Uart { .. } => StreamKind::Uart,
                StreamDesc::Gpio { .. } => StreamKind::Gpio,
                StreamDesc::Adc { .. } => StreamKind::Adc,
                StreamDesc::Can { .. } => StreamKind::Can,
            };
            if let Some(old) = self.streams.iter_mut().find(|x| x.id == s.id && x.kind() == kind) {
                match (&mut old.data, s.desc) {
                    (StreamData::Uart(u), StreamDesc::Uart { baud }) => u.baud = baud,
                    (StreamData::Can(c), StreamDesc::Can { bitrate, data_bitrate }) => {
                        (c.bitrate, c.data_bitrate) = (bitrate, data_bitrate);
                    }
                    _ => {}
                }
                continue;
            }
            let data = match s.desc {
                StreamDesc::Uart { baud } => StreamData::Uart(UartStore::new(baud)),
                StreamDesc::Can { bitrate, data_bitrate } => StreamData::Can(CanStore::new(bitrate, data_bitrate)),
                StreamDesc::Gpio { width, lines } => {
                    let mut r = proto::Reader(lines);
                    let names =
                        (0..width).map(|i| r.str8().filter(|n| !n.is_empty()).map_or_else(|| format!("D{i}"), str::to_owned)).collect();
                    StreamData::Gpio(EdgeStore::new(names))
                }
                StreamDesc::Adc { unit, scale_nano, offset_micro, symbol, .. } => {
                    StreamData::Adc(AnalogStore::new(unit, symbol, scale_nano as f64 * 1e-9, offset_micro as f64 * 1e-6))
                }
            };
            self.streams.push(Stream { id: s.id, name: s.name.to_owned(), data, gaps: vec![] });
        }
    }
}

impl Stream {
    pub fn kind(&self) -> StreamKind {
        match self.data {
            StreamData::Uart(_) => StreamKind::Uart,
            StreamData::Gpio(_) => StreamKind::Gpio,
            StreamData::Adc(_) => StreamKind::Adc,
            StreamData::Can(_) => StreamKind::Can,
        }
    }
    fn mark_gap(&mut self, g: GapRecord) {
        match &mut self.data {
            StreamData::Gpio(e) => e.mark_lost(),
            StreamData::Uart(u) => u.close_line(),
            StreamData::Can(c) => c.resumed = g.t1,
            StreamData::Adc(_) => {}
        }
        self.gaps.push(g);
    }
}

#[derive(Clone, Debug)]
pub struct Marker {
    pub t: Ns,
    pub text: String,
}

/// Findings that belong to one event, root cause first.
#[derive(Clone, Debug)]
pub struct Incident {
    pub members: Vec<usize>,
    pub severity: Severity,
}

#[derive(Default)]
pub struct Session {
    /// Everything refers to a source by its position here, so this never changes order.
    pub sources: Vec<Source>,
    /// The sources to show, in the order the user gave them.
    pub order: Vec<usize>,
    pub markers: Vec<Marker>,
    pub analyzer: Analyzer,
    /// Latest session time seen on any source.
    pub end: Ns,
    /// Bumped whenever anything changes, so views know when to redraw.
    pub revision: u64,
}

/// A symptom this long after a possible cause is treated as unrelated.
const CAUSE_WINDOW: Ns = 500_000_000;

impl Session {
    pub fn from_records<'a>(records: impl IntoIterator<Item = &'a Record>) -> Self {
        let mut s = Self::default();
        records.into_iter().for_each(|r| s.apply(r));
        s
    }

    pub fn apply(&mut self, r: &Record) {
        self.revision += 1;
        let index = match r {
            Record::Source { src, .. }
            | Record::Link { src, .. }
            | Record::Frame { src, .. }
            | Record::BadFrames { src, .. }
            | Record::Align { src, .. }
            | Record::Arrange { src, .. } => *src as usize,
            Record::Marker { t_ns, text } => {
                let i = self.markers.partition_point(|m| m.t <= *t_ns);
                self.markers.insert(i, Marker { t: *t_ns, text: text.clone() });
                return;
            }
        };
        if let Record::Source { uri, .. } = r {
            // Sources are numbered in order; anything else is a damaged file.
            if index == self.sources.len() {
                self.sources.push(Source::new(uri.clone()));
                self.order.push(index);
            }
            return;
        }
        let Some(src) = self.sources.get_mut(index) else { return };
        match r {
            Record::Link { state, detail, .. } => {
                src.state = *state;
                src.detail = detail.clone();
                src.last_seq = None;
            }
            Record::Align { by_ns, .. } => {
                src.clock.nudge(*by_ns);
                self.link_causes();
            }
            Record::Arrange { at, .. } => {
                self.order.retain(|i| *i != index);
                if let Some(at) = at {
                    self.order.insert((*at as usize).min(self.order.len()), index);
                }
            }
            Record::BadFrames { count, .. } => src.bad_frames += *count as u64,
            Record::Frame { rx_ns, raw, .. } => {
                self.frame(index, *rx_ns, raw);
                if self.analyzer.dirty {
                    self.analyzer.dirty = false;
                    self.link_causes();
                }
            }
            _ => {}
        }
    }

    fn frame(&mut self, index: usize, rx: Ns, raw: &[u8]) {
        let src = &mut self.sources[index];
        let Some(f) = parse_frame(raw) else { return };
        src.bytes += raw.len() as u64;
        src.frames += 1;
        src.last_rx = rx;
        let payload = f.decode();
        if let Some(Payload::Hello(h)) = &payload {
            src.hello(h, f.header.ticks, rx);
            let waiting = std::mem::take(&mut src.pending);
            for (rx, raw) in waiting {
                self.data(index, rx, &raw);
            }
        } else if src.epoch.is_none() {
            // Joined mid-stream: hold data until HELLO says what it means.
            if src.pending.len() < 1024 {
                src.pending.push((rx, raw.to_vec()));
            }
            return;
        }
        self.data(index, rx, raw);
    }

    fn data(&mut self, index: usize, rx: Ns, raw: &[u8]) {
        let src = &mut self.sources[index];
        let (Some(f), Some(epoch)) = (parse_frame(raw), src.epoch) else { return };
        let h = f.header;
        let t = epoch.ns(h.ticks);
        let lost = src.last_seq.map_or(0, |s| h.seq.wrapping_sub(s).wrapping_sub(1));
        src.last_seq = Some(h.seq);
        if lost > 0 && lost < 0x8000 {
            src.lost_frames += lost as u64;
            let g = GapRecord { t0: src.last_dev.min(t), t1: t, lost: lost as u32, reason: gap_reason::LINK_LOSS };
            src.streams.iter_mut().for_each(|s| s.mark_gap(g));
        }
        let Some(payload) = f.decode() else { return };
        if let Payload::Sync(s) = payload
            && h.flags & sync_flags::REPLY != 0
        {
            src.clock.on_exchange(s.host_token as Ns, epoch.ns(s.rx_ticks), t, rx);
        }
        src.clock.on_arrival(t, rx);
        match payload {
            Payload::NetStatus(n) => src.net = Some(n),
            Payload::Log { text, .. } => src.note = text.to_owned(),
            _ => {}
        }

        let mut end = t;
        if let Some(i) = src.streams.iter().position(|s| s.id == h.channel) {
            let stream = &mut src.streams[i];
            let place = Place { source: index, stream: i, line: 0 };
            match (&payload, &mut stream.data) {
                (Payload::Gap(g), _) => {
                    stream.mark_gap(GapRecord { t0: epoch.ns(g.start_ticks).min(t), t1: t, lost: g.lost, reason: g.reason })
                }
                (Payload::Uart(u), StreamData::Uart(store)) => {
                    end = t + epoch.span(u.span_ticks);
                    let first = store.push(t, end, u.data, h.flags);
                    self.analyzer.on_lines(place, store, first);
                }
                (Payload::Edges(e), StreamData::Gpio(store)) => {
                    store.observe(t, e.initial);
                    for (d, s) in e.iter() {
                        end = epoch.ns(h.ticks + d);
                        store.observe(end, s);
                    }
                    self.analyzer.on_edges(place, store);
                }
                (Payload::Adc(a), StreamData::Adc(store)) => {
                    let dt = a.period_q8 as f64 / 256.0 * 1e9 / epoch.tick_hz as f64;
                    let first = store.raw().len();
                    store.push(t, dt, a.samples());
                    end = t + (a.len() as f64 * dt) as Ns;
                    self.analyzer.on_analog(place, &stream.name, store, first);
                }
                (Payload::Can(c), StreamData::Can(store)) => {
                    let first = store.messages.len();
                    for (d, m) in c.iter() {
                        end = end.max(store.push(epoch.ns(h.ticks + d), &m));
                    }
                    self.analyzer.on_can(place, &stream.name, store, first);
                }
                _ => {}
            }
        }
        let src = &mut self.sources[index];
        src.last_dev = src.last_dev.max(end);
        self.end = self.end.max(src.clock.to_session(end));
    }

    /// Nothing but plain serial adapters: there is text to read and no other signal
    /// to line it up with.
    pub fn is_console_only(&self) -> bool {
        let plain = |s: &Source| crate::link::Uri::parse(&s.uri).is_ok_and(|u| u.scheme == "uart");
        !self.sources.is_empty() && self.sources.iter().all(plain)
    }

    /// The sources on the list with their numbers, in the user's order.
    pub fn shown(&self) -> impl Iterator<Item = (usize, &Source)> {
        self.order.iter().map(|&i| (i, &self.sources[i]))
    }
    pub fn is_shown(&self, source: usize) -> bool {
        self.order.contains(&source)
    }

    pub fn stream(&self, p: Place) -> &Stream {
        &self.sources[p.source].streams[p.stream]
    }

    pub fn finding_span(&self, f: &Finding) -> (Ns, Ns) {
        let c = &self.sources[f.place.source].clock;
        (c.to_session(f.t0), c.to_session(f.t1))
    }

    /// Clock uncertainty when comparing events on two sources.
    pub fn mutual_error(&self, a: usize, b: usize) -> Ns {
        let e = |i: usize| match self.sources[i].clock.quality() {
            Quality::Synced { error_ns, .. } => error_ns as Ns,
            Quality::HostStamped => 2_000_000,
            Quality::Unsynced => 10_000_000,
        };
        if a == b { 0 } else { e(a) + e(b) }
    }

    /// For a source without clock exchange: find a net that a better-timed source also
    /// watches, and the correction that makes both see its edges at the same time.
    pub fn suggest_alignment(&self, source: usize) -> Option<(String, Ns)> {
        let nets = |i: usize| self.sources[i].streams.iter().filter_map(|s| if let StreamData::Gpio(g) = &s.data { Some(g) } else { None });
        let edges = |i: usize, g: &EdgeStore, bit| -> Vec<(Ns, bool)> {
            g.transitions(bit, 0..Ns::MAX).take(4096).map(|(t, l)| (self.sources[i].clock.to_session(t), l)).collect()
        };
        if matches!(self.sources[source].clock.quality(), Quality::Synced { .. }) {
            return None;
        }
        let mut best: Option<(usize, String, Ns)> = None;
        for other in self.order.iter().copied().filter(|&i| matches!(self.sources[i].clock.quality(), Quality::Synced { .. })) {
            for mine in nets(source) {
                for theirs in nets(other) {
                    for (b, name) in mine.names.iter().enumerate() {
                        let Some(tb) = theirs.names.iter().position(|n| n.eq_ignore_ascii_case(name)) else { continue };
                        let (m, t) = (edges(source, mine, b), edges(other, theirs, tb));
                        // Busy nets match anywhere; a quiet one such as reset is unambiguous.
                        if m.is_empty() || t.is_empty() || best.as_ref().is_some_and(|x| x.0 <= t.len()) {
                            continue;
                        }
                        let mut d: Vec<Ns> = m
                            .iter()
                            .filter_map(|&(tm, l)| t.iter().filter(|e| e.1 == l).map(|e| e.0 - tm).min_by_key(|d| d.abs()))
                            .filter(|d| d.abs() < 100_000_000)
                            .collect();
                        d.sort();
                        if let Some(&mid) = d.get(d.len() / 2) {
                            best = Some((t.len(), name.clone(), mid));
                        }
                    }
                }
            }
        }
        best.map(|(_, n, d)| (n, d)).filter(|x| x.1.abs() > 1_000)
    }

    /// For each recent finding, pick the closest layer below it that broke first.
    fn link_causes(&mut self) {
        let n = self.analyzer.findings.len();
        let from = n.saturating_sub(64);
        let spans: Vec<_> = (from..n).map(|i| self.finding_span(&self.analyzer.findings[i])).collect();
        for i in from..n {
            let f = &self.analyzer.findings[i];
            if matches!(f.kind, Kind::Rail | Kind::Pattern) {
                continue;
            }
            let t = spans[i - from].0;
            let cause = (from..n)
                .filter(|&j| {
                    let c = &self.analyzer.findings[j];
                    let (c0, c1) = spans[j - from];
                    let slack = 20_000 + self.mutual_error(f.place.source, c.place.source);
                    c.kind < f.kind && c0 <= t + slack && t - c1 < CAUSE_WINDOW
                })
                .max_by_key(|&j| (self.analyzer.findings[j].kind, spans[j - from].0));
            self.analyzer.findings[i].cause = cause;
        }
    }

    /// Group findings by root cause, newest incident last.
    pub fn incidents(&self) -> Vec<Incident> {
        let f = &self.analyzer.findings;
        let shown = |i: &usize| self.is_shown(f[*i].place.source);
        let root = |mut i: usize| {
            while let Some(c) = f[i].cause.filter(shown) {
                i = c;
            }
            i
        };
        let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
        (0..f.len()).filter(shown).for_each(|i| groups.entry(root(i)).or_default().push(i));
        let start = |i: usize| self.finding_span(&f[i]).0;
        let mut out: Vec<_> = groups
            .into_values()
            .map(|mut m| {
                m.sort_by_key(|&i| (f[i].kind, start(i)));
                Incident { severity: m.iter().map(|&i| f[i].severity).max().unwrap(), members: m }
            })
            .collect();
        out.sort_by_key(|i| start(i.members[0]));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_only_until_something_else_joins() {
        let mut s = Session::default();
        assert!(!s.is_console_only());
        let add = |s: &mut Session, src, uri: &str| s.apply(&Record::Source { src, uri: uri.into() });
        add(&mut s, 0, "uart:///dev/cu.usbserial-1?baud=9600");
        add(&mut s, 1, "UART://COM5");
        assert!(s.is_console_only());
        add(&mut s, 2, "serial:///dev/cu.usbmodem1");
        assert!(!s.is_console_only());
    }
}
