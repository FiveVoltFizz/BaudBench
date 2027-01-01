//! Tells the author of a source, be it a plugin or firmware, what is wrong with it.
//! `bbench check <address>` prints the result.

use crate::link;
use bbench_protocol::*;
use std::{
    collections::BTreeMap,
    io,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Report {
    /// Breaks the contract: data is lost or shown wrongly.
    pub errors: Vec<String>,
    /// Allowed, but probably not meant.
    pub warnings: Vec<String>,
    pub facts: Vec<String>,
}

struct Seen {
    name: String,
    kind: StreamKind,
    frames: u64,
    items: u64,
    /// End of the latest data, in ticks.
    end: u64,
    backwards: u64,
    /// Last state of a logic stream.
    state: Option<u32>,
}

struct Checker {
    r: Report,
    tick_hz: Option<u32>,
    host_clock: bool,
    streams: BTreeMap<u8, Seen>,
    seq: Option<u16>,
    lost: u64,
    bad: u64,
    boots: Vec<u32>,
    synced: bool,
    /// Arrival and ticks of the first and the latest data.
    span: Option<[(Duration, u64); 2]>,
    /// Ticks of the first HELLO of this boot. A probe also sends what it kept from before,
    /// and that says nothing about the pace of its clock.
    since: u64,
    worst_lead: i128,
}

impl Checker {
    fn error(&mut self, s: String) {
        if !self.r.errors.contains(&s) {
            self.r.errors.push(s);
        }
    }
    fn warn(&mut self, s: String) {
        if !self.r.warnings.contains(&s) {
            self.r.warnings.push(s);
        }
    }

    fn frame(&mut self, f: &Frame<'_>, at: Duration) {
        let h = f.header;
        if let Some(s) = self.seq {
            self.lost += h.seq.wrapping_sub(s).wrapping_sub(1) as u64;
        }
        self.seq = Some(h.seq);
        let Some(p) = f.decode() else {
            return self.error(match h.frame_type() {
                Some(t) => format!("a {t:?} frame has a payload that does not parse"),
                None => "a frame has a type this version does not know".into(),
            });
        };
        let (kind, items, end) = match p {
            Payload::Hello(hello) => return self.hello(&hello, h.ticks),
            Payload::Sync(_) => {
                self.synced |= h.flags & sync_flags::REPLY != 0;
                return;
            }
            Payload::Log { level, text } => {
                match level {
                    1 => self.error(format!("it reports: {text}")),
                    2 => self.warn(format!("it reports: {text}")),
                    _ => self.r.facts.push(format!("says: {text}")),
                }
                return;
            }
            Payload::Gap(g) => (None, 0, g.start_ticks.max(h.ticks)),
            Payload::Uart(u) => (Some(StreamKind::Uart), u.data.len(), h.ticks + u.span_ticks as u64),
            Payload::Edges(e) => (Some(StreamKind::Gpio), e.iter().count(), h.ticks + e.iter().last().map_or(0, |e| e.0)),
            Payload::Adc(a) => (Some(StreamKind::Adc), a.len(), h.ticks + ((a.len() as u64 * a.period_q8 as u64) >> 8)),
            Payload::Can(c) => {
                let n = c.iter().count();
                if c.iter().last().is_none() {
                    self.error("a Can frame has no message that can be read".into());
                }
                (Some(StreamKind::Can), n, h.ticks + c.iter().last().map_or(0, |m| m.0))
            }
            _ => return,
        };
        let Some(hz) = self.tick_hz else {
            return self.error("data arrives before the first HELLO, so nobody knows what it is".into());
        };
        if self.host_clock {
            self.worst_lead = self.worst_lead.max(end as i128 - at.as_nanos() as i128);
        }
        if end >= self.since {
            let first = self.span.map_or((at, end), |s| s[0]);
            self.span = Some([first, (at, end)]);
        }
        let Some(s) = self.streams.get_mut(&h.channel) else {
            return self.error(format!("data on channel {}, which the HELLO does not list", h.channel));
        };
        if let Some(k) = kind.filter(|k| *k != s.kind) {
            let text = format!("{} is announced as {:?} but sends {k:?} data", s.name, s.kind);
            return self.error(text);
        }
        s.frames += 1;
        s.items += items as u64;
        if let Payload::Edges(e) = p {
            // A changed state in a frame of its own is a change as well.
            s.items += s.state.is_some_and(|old| old != e.initial) as u64;
            s.state = Some(e.iter().last().map_or(e.initial, |x| x.1));
        }
        // One period of rounding is fine; a real step back scrambles the display.
        s.backwards += (h.ticks + hz as u64 / 10_000 < s.end) as u64;
        s.end = s.end.max(end);
    }

    fn hello(&mut self, h: &Hello<'_>, ticks: u64) {
        let d = h.device;
        let list: Vec<_> = h.streams().collect();
        if self.boots.last() != Some(&d.boot_id) {
            self.boots.push(d.boot_id);
            // Another boot starts another clock.
            self.span = None;
            self.since = ticks;
            self.streams.values_mut().for_each(|s| s.end = 0);
        }
        if self.tick_hz.is_none() {
            self.r.facts.push(format!("{} {}", d.name, d.firmware).trim().to_owned());
        }
        if list.len() != h.stream_count as usize {
            self.error(format!("the HELLO promises {} streams, but {} can be read", h.stream_count, list.len()));
        }
        if d.name.is_empty() {
            self.warn("the device has no name".into());
        }
        (self.tick_hz, self.host_clock) = (Some(d.tick_hz), d.flags & device_flags::HOST_CLOCK != 0);
        for (i, s) in list.iter().enumerate() {
            if list[..i].iter().any(|o| o.id == s.id) {
                self.error(format!("two streams share channel {}", s.id));
            }
            let kind = match s.desc {
                StreamDesc::Uart { .. } => StreamKind::Uart,
                StreamDesc::Gpio { .. } => StreamKind::Gpio,
                StreamDesc::Adc { scale_nano: 0, .. } => {
                    self.error(format!("{} has a scale of 0, so every value reads the same", s.name));
                    StreamKind::Adc
                }
                StreamDesc::Adc { .. } => StreamKind::Adc,
                StreamDesc::Can { bitrate, .. } => {
                    if bitrate == 0 {
                        self.error(format!("{} has a bit rate of 0", s.name));
                    }
                    StreamKind::Can
                }
            };
            self.streams.entry(s.id).or_insert(Seen { name: s.name.into(), kind, frames: 0, items: 0, end: 0, backwards: 0, state: None });
        }
    }

    fn finish(mut self, seconds: f64) -> Report {
        if self.bad > 0 {
            self.error(format!("{} frames are damaged. On standard output, print nothing but frames", self.bad));
        }
        if self.lost > 0 {
            self.error(format!("{} frames are missing: seq must count every frame by one", self.lost));
        }
        if self.boots.len() > 1 {
            self.warn(format!("it restarted {} times", self.boots.len() - 1));
        }
        let Some(hz) = self.tick_hz else {
            if self.r.errors.is_empty() {
                self.error("no HELLO arrived, so nothing can be shown".into());
            }
            return self.r;
        };
        if self.host_clock {
            self.r.facts.push("times are when data reached this computer, good to a few ms".into());
            if self.worst_lead > 100_000_000 {
                self.error(format!("data is stamped {:.1} s in the future", self.worst_lead as f64 * 1e-9));
            }
        } else {
            self.r.facts.push(if self.synced {
                "answers clock requests, so its events line up to microseconds".into()
            } else {
                "has its own clock but does not answer clock requests, so its events may appear late by the link delay".into()
            });
            if let Some([a, b]) = self.span {
                let (real, claimed) = ((b.0 - a.0).as_secs_f64(), b.1 as f64 - a.1 as f64);
                // Arrival times wobble, so short runs prove little.
                let ratio = claimed / hz as f64 / real;
                if real > 1.5 && (ratio - 1.0).abs() > 0.05 + 0.2 / real {
                    self.error(format!("the clock is announced as {hz} Hz but runs at about {:.0} Hz", claimed / real));
                }
            }
        }
        for s in std::mem::take(&mut self.streams).into_values() {
            let what = match s.kind {
                StreamKind::Uart => "bytes",
                StreamKind::Gpio => "changes",
                StreamKind::Adc => "samples",
                StreamKind::Can => "messages",
            };
            self.r.facts.push(format!("{}: {:.0} {what}/s", s.name, s.items as f64 / seconds));
            if s.frames == 0 && !matches!(s.kind, StreamKind::Uart | StreamKind::Can) {
                self.warn(format!("{} sent nothing", s.name));
            }
            if s.backwards > 0 {
                self.error(format!("{} jumps back in time, {} times", s.name, s.backwards));
            }
        }
        self.r
    }
}

/// Connect like the app does, listen for a while and judge what comes.
pub fn check(uri: &str, seconds: f64) -> io::Result<Report> {
    let t0 = Instant::now();
    let mut l = link::open(uri, t0)?;
    let mut c = Checker {
        r: Report::default(),
        tick_hz: None,
        host_clock: false,
        streams: BTreeMap::new(),
        seq: None,
        lost: 0,
        bad: 0,
        boots: vec![],
        synced: false,
        span: None,
        since: 0,
        worst_lead: 0,
    };
    let (mut rx, mut buf, mut wire) = (Deframer::new(), vec![0; 16 * 1024], [0; MAX_WIRE]);
    let mut send = |l: &mut dyn link::Link, ty, body: &[u8]| {
        let n = encode_frame(FrameHeaderV1::new(ty, 0, 0, 0, 0), &[body], &mut wire).unwrap();
        l.send(&wire[..n])
    };
    send(&mut *l, FrameType::HelloReq, &[])?;
    let (mut next, mut heard) = (Duration::ZERO, None);
    loop {
        let now = t0.elapsed();
        // The time counts from the first sign of life; slow instruments take a while.
        if now.as_secs_f64() > heard.map_or(10.0, |h: Duration| h.as_secs_f64() + seconds) {
            break;
        }
        if now >= next {
            send(&mut *l, FrameType::SyncReq, &(now.as_nanos() as u64).to_le_bytes())?;
            next = now + Duration::from_millis(250);
        }
        match l.recv(&mut buf) {
            Ok(n) => rx.feed(&buf[..n], |f| match f {
                Ok(f) => {
                    heard.get_or_insert(t0.elapsed());
                    c.frame(&f, t0.elapsed());
                }
                // A serial line may have been joined in the middle of a frame.
                Err(_) => c.bad += heard.is_some() as u64,
            }),
            Err(e) => {
                c.error(e.to_string());
                break;
            }
        }
    }
    let listened = heard.map_or(seconds, |h| (t0.elapsed() - h).as_secs_f64().max(0.001));
    Ok(c.finish(listened))
}
