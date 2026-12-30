//! The logic analyzer of a Digital Discovery, recording without a pause.
//!
//! The 256 MB in the instrument hold bursts at up to 800 MS/s, but a timeline that
//! never stops has to fit through USB, at about 20 MB/s. What does not fit is
//! reported as a gap.

use crate::{
    Device,
    dwf::{ACQ_RECORD, STATE_DONE},
};
use bbench_protocol::{
    host::{SampleEdges, channels, hertz, rate_text},
    *,
};

const DIN: usize = 24;
const PINS: usize = 40;

#[derive(Debug, PartialEq)]
pub struct Config {
    rate: u32,
    level: f64,
    layout: Layout,
    /// Bit in a sample, and net name.
    lines: Vec<(usize, String)>,
}

/// The instrument sends the lowest 8, 16 or 32 of its inputs, starting with either group:
/// DIN0 to DIN23 then DIO24 to DIO31, or DIO24 to DIO39 then DIN0 to DIN15.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    bytes: usize,
    dio_first: bool,
}
impl Layout {
    fn bit(self, pin: usize) -> Option<usize> {
        let bit = match (self.dio_first, pin) {
            (false, p) => p,
            (true, p @ DIN..) => p - DIN,
            (true, p) => p + PINS - DIN,
        };
        (bit < 8 * self.bytes).then_some(bit)
    }
    /// The narrowest that has every pin, as each byte costs USB bandwidth.
    fn for_pins(pins: &[(usize, String)]) -> Option<Self> {
        let all = [1, 2, 4].into_iter().flat_map(|bytes| [false, true].map(|dio_first| Self { bytes, dio_first }));
        all.into_iter().find(|l| pins.iter().all(|p| l.bit(p.0).is_some()))
    }
}

fn pin(name: &str) -> Result<usize, String> {
    let upper = name.to_ascii_uppercase();
    let number = |prefix: &str| upper.strip_prefix(prefix).and_then(|n| n.parse::<usize>().ok());
    match (number("DIN"), number("DIO")) {
        (Some(n), _) if n < DIN => Ok(n),
        (_, Some(n)) if (DIN..PINS).contains(&n) => Ok(n),
        _ => Err(format!("{name} is not an input. There are DIN0 to DIN23 and DIO24 to DIO39")),
    }
}

impl Config {
    pub fn parse(options: &[(String, String)]) -> Result<Self, String> {
        let (mut rate, mut level) = (5_000_000, 3.3);
        let mut spec = "DIN0,DIN1,DIN2,DIN3,DIN4,DIN5,DIN6,DIN7";
        for (k, v) in options {
            match k.as_str() {
                "rate" => rate = hertz(v).ok_or(format!("rate={v} is not a sample rate, such as 5MHz"))?,
                "level" => {
                    let volts = v.trim().trim_end_matches(['V', 'v']).trim_end().parse().ok();
                    level = volts.filter(|l| (1.2..=3.3).contains(l)).ok_or(format!("level={v} is not a voltage from 1.2 V to 3.3 V"))?;
                }
                "channels" => spec = v,
                _ => return Err(format!("unknown option {k}")),
            }
        }
        let pins = channels(spec, pin)?;
        let layout = Layout::for_pins(&pins).ok_or("the instrument cannot record DIN16 to DIN23 together with DIO32 to DIO39")?;
        let lines = pins.into_iter().map(|(p, name)| (layout.bit(p).unwrap(), name)).collect();
        Ok(Self { rate, level, layout, lines })
    }
}

pub struct Input {
    names: Vec<String>,
    bytes: usize,
    edges: SampleEdges,
    /// Times are in samples, which is what the instrument counts.
    w: EdgesWriter,
    /// Set once the state of the lines is known.
    state: Option<u32>,
    /// `w` holds something the host does not know.
    news: bool,
    /// When the host last heard about the lines.
    told: u64,
    raw: Vec<u8>,
}

impl Input {
    pub fn describe(&self, m: &mut ManifestWriter<'_>) {
        let names: Vec<_> = self.names.iter().map(String::as_str).collect();
        m.gpio(0, "logic", &names);
    }
}

impl Device {
    pub fn start_digital(&mut self, c: Config) -> Result<Input, String> {
        let (w, h) = (&self.dwf, self.h);
        // SAFETY: `h` is open and all out-pointers are live locals.
        unsafe {
            // Listen only: WaveForms may have left a pattern or the VIO supply running.
            w.check((w.FDwfDigitalOutReset)(h))?;
            w.check((w.FDwfDigitalIOReset)(h))?;
            // From here on, settings take effect with the next Configure.
            w.check((w.FDwfDeviceAutoConfigureSet)(h, 0))?;
            w.check((w.FDwfAnalogIOEnableSet)(h, 0))?;
            // The digital voltage also decides what the inputs take for high.
            w.check((w.FDwfAnalogIOChannelNodeSet)(h, 0, 0, c.level))?;
            w.check((w.FDwfAnalogIOConfigure)(h))?;

            let (mut clock, mut max) = (0.0, 0);
            w.check((w.FDwfDigitalInInternalClockInfo)(h, &mut clock))?;
            w.check((w.FDwfDigitalInDividerInfo)(h, &mut max))?;
            let divider = clock / c.rate as f64;
            if divider < 1.0 || divider > max as f64 {
                return Err(format!("the instrument cannot sample at {}", rate_text(c.rate)));
            }
            w.check((w.FDwfDigitalInAcquisitionModeSet)(h, ACQ_RECORD))?;
            w.check((w.FDwfDigitalInDividerSet)(h, divider.round() as u32))?;
            let mut actual = 0;
            w.check((w.FDwfDigitalInDividerGet)(h, &mut actual))?;
            w.check((w.FDwfDigitalInSampleFormatSet)(h, 8 * c.layout.bytes as i32))?;
            w.check((w.FDwfDigitalInInputOrderSet)(h, c.layout.dio_first))?;
            w.check((w.FDwfDigitalInTriggerSourceSet)(h, 0))?; // at once
            w.check((w.FDwfDigitalInTriggerPositionSet)(h, 0))?; // until stopped
            w.check((w.FDwfDigitalInConfigure)(h, 1, 1))?;
            self.rate = (clock / actual.max(1) as f64).round() as u32;
        }
        Ok(Input {
            bytes: c.layout.bytes,
            edges: SampleEdges::new(c.layout.bytes, c.lines.iter().map(|l| l.0)),
            w: EdgesWriter::new(c.lines.len().div_ceil(8) as u8),
            names: c.lines.into_iter().map(|l| l.1).collect(),
            state: None,
            news: false,
            told: 0,
            raw: vec![],
        })
    }

    pub fn poll_digital(&mut self, i: &mut Input) -> Result<(), String> {
        let (mut state, mut ready, mut lost, mut corrupt) = (0, 0, 0, 0);
        // SAFETY: as in `start_digital`.
        unsafe {
            self.dwf.check((self.dwf.FDwfDigitalInStatus)(self.h, 1, &mut state))?;
            self.dwf.check((self.dwf.FDwfDigitalInStatusRecord)(self.h, &mut ready, &mut lost, &mut corrupt))?;
        }
        if lost + corrupt > 0 {
            // Samples that may have been overwritten while they were read are no better than lost ones.
            let start = i.edges.index();
            let unsure = corrupt.clamp(0, ready.max(0));
            i.edges.skip((lost + unsure) as u64);
            self.index = i.edges.index();
            let gap = Gap { reason: gap_reason::HW_OVERRUN, lost: (lost + unsure) as u32, start_ticks: start };
            self.emit(FrameType::Gap, 0, self.index, &[&gap.to_bytes()]);
            i.state = None;
            self.read_digital(i, unsure as usize, ready)?;
        } else if ready > 0 {
            self.read_digital(i, 0, ready)?;
        } else if state == STATE_DONE {
            return Err("the instrument stopped recording".into());
        }
        // Quiet lines are a finding too, so tell now and then that nothing changed.
        if let Some(s) = i.state.filter(|_| self.index >= i.told + self.rate as u64 / 20) {
            i.w.begin(self.index, s);
            i.news = true;
            self.tell(i);
        }
        Ok(())
    }

    /// Take over what is ready, except for the first `skip` samples.
    fn read_digital(&mut self, i: &mut Input, skip: usize, ready: i32) -> Result<(), String> {
        if ready.max(0) as usize <= skip {
            return Ok(());
        }
        i.raw.resize(ready as usize * i.bytes, 0);
        // SAFETY: the buffer has the length that is passed.
        unsafe { self.dwf.check((self.dwf.FDwfDigitalInStatusData)(self.h, i.raw.as_mut_ptr().cast(), i.raw.len() as i32))? };
        let raw = std::mem::take(&mut i.raw);
        let mut edges = std::mem::replace(&mut i.edges, SampleEdges::new(1, []));
        edges.feed(&raw[skip * i.bytes..], |t, s| {
            match i.state {
                None => i.w.begin(t, s),
                Some(old) => {
                    if !i.w.push(t, s) {
                        self.tell(i);
                        i.w.begin(t, old);
                        i.w.push(t, s);
                    }
                }
            }
            (i.state, i.news) = (Some(s), true);
        });
        (i.raw, i.edges) = (raw, edges);
        self.index = i.edges.index();
        self.tell(i);
        Ok(())
    }

    /// Send the edges collected so far.
    fn tell(&mut self, i: &mut Input) {
        let Some(s) = i.state else { return };
        if std::mem::take(&mut i.news) {
            i.told = i.w.last_ticks();
            self.emit(FrameType::Edges, 0, i.w.start_ticks(), &[i.w.payload()]);
            i.w.begin(i.told, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(query: &str) -> Result<Config, String> {
        Config::parse(&host::Address::parse(&format!("digital-discovery://?{query}")).unwrap().options)
    }

    #[test]
    fn the_narrowest_layout_is_used() {
        let layout = |spec: &str| {
            let c = config(&format!("channels={spec}")).unwrap();
            (c.layout.bytes, c.layout.dio_first, c.lines.iter().map(|l| l.0).collect::<Vec<_>>())
        };
        assert_eq!(layout("DIN7=CS,DIN0=CLK"), (1, false, vec![0, 7]));
        assert_eq!(layout("DIO24,dio31"), (1, true, vec![0, 7]));
        assert_eq!(layout("DIN8"), (2, false, vec![8]));
        assert_eq!(layout("DIO39"), (2, true, vec![15]));
        assert_eq!(layout("DIN23,DIO24"), (4, false, vec![23, 24]));
        assert_eq!(layout("DIN15,DIO39"), (4, true, vec![31, 15]));
    }

    #[test]
    fn mistakes_are_explained() {
        for (q, want) in [
            ("channels=DIN16,DIO32", "cannot record DIN16 to DIN23 together"),
            ("channels=DIN24", "DIN0 to DIN23 and DIO24 to DIO39"),
            ("channels=DIO3", "not an input"),
            ("channels=DIN1,DIN1", "twice"),
            ("level=5V", "1.2 V to 3.3 V"),
            ("rate=quick", "not a sample rate"),
            ("range=5", "unknown option range"),
        ] {
            let e = config(q).unwrap_err();
            assert!(e.contains(want), "{q}: {e}");
        }
        assert_eq!(config("level=1.8 V&rate=20MHz").map(|c| (c.level, c.rate)), Ok((1.8, 20_000_000)));
    }
}
