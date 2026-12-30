//! `digilent://0?rate=100000&ch1=VDD_CORE&ch2=VIO&range=5` streams the analog inputs
//! of an Analog Discovery or compatible instrument.
//!
//! `digital-discovery://?rate=5MHz&channels=DIN0=SCL,DIN1=SDA&level=3.3V` streams the
//! logic inputs of a Digital Discovery.
//!
//! Loaded by the desktop app at run time and only when such a URI is opened.

mod digital;
mod dwf;

use bbench_protocol::{
    host::{Address, hertz},
    plugin::{PLUGIN_ABI, PluginApi},
    *,
};
use dwf::{ACQ_RECORD, DIGITAL_DISCOVERY, Dwf, Hdwf};
use std::{
    ffi::{CStr, c_char, c_void},
    time::Duration,
};

/// Level of a LOG frame.
const ERROR: u8 = 1;
const PER_FRAME: usize = (MAX_PAYLOAD - Adc::HEAD) / 2;

struct Channel {
    index: i32,
    name: String,
    scale_nano: i32,
    offset_micro: i32,
}

/// What to record on the analog inputs.
struct Analog {
    rate: u32,
    range: f64,
    channels: Vec<(i32, String)>,
}
impl Analog {
    fn parse(options: &[(String, String)]) -> Result<Self, String> {
        let mut a = Self { rate: 100_000, range: 5.0, channels: vec![] };
        for (k, v) in options {
            let bad = || format!("{k}={v} is not valid");
            match k.as_str() {
                "rate" => a.rate = hertz(v).ok_or_else(bad)?,
                "range" => a.range = v.parse().map_err(|_| bad())?,
                _ => match k.strip_prefix("ch").and_then(|n| n.parse::<i32>().ok()) {
                    Some(n @ 1..) => a.channels.push((n - 1, v.clone())),
                    _ => return Err(format!("unknown option {k}")),
                },
            }
        }
        Ok(a)
    }
}

enum Input {
    Analog(Vec<Channel>),
    Digital(Box<digital::Input>),
}

struct Device {
    dwf: Dwf,
    h: Hdwf,
    name: String,
    rate: u32,
    /// `None` until it runs, and while it is being polled.
    input: Option<Input>,
    boot_id: u32,
    /// Samples since start, lost ones included. This is the probe's tick counter.
    index: u64,
    seq: u16,
    rx: Deframer,
    out: Vec<u8>,
    /// How much of `out` the host has.
    sent: usize,
    failed: bool,
}

impl Device {
    fn open(uri: &str) -> Result<Self, String> {
        let a = Address::parse(uri)?;
        let wanted: Option<i32> = match a.target.trim() {
            "" => None,
            n => Some(n.parse().ok().filter(|n| *n >= 0).ok_or(format!("{n:?} is not a device number"))?),
        };
        // Mistakes in the address come first; they need no hardware to find.
        enum Plan {
            Analog(Analog),
            Digital(digital::Config),
        }
        let plan = match a.scheme.as_str() {
            "digilent" => Plan::Analog(Analog::parse(&a.options)?),
            "digital-discovery" => Plan::Digital(digital::Config::parse(&a.options)?),
            s => return Err(format!("{s}:// is not one of digilent:// and digital-discovery://")),
        };
        let dwf = Dwf::load()?;
        let (mut count, mut h, mut name) = (0, 0, [0 as c_char; 33]);
        // SAFETY: out-pointers are valid and sized as dwf.h documents.
        unsafe {
            dwf.check((dwf.FDwfEnum)(0, &mut count))?;
            let is_dd = |i| {
                let (mut id, mut revision) = (0, 0);
                (dwf.FDwfEnumDeviceType)(i, &mut id, &mut revision) != 0 && id == DIGITAL_DISCOVERY
            };
            let digital = matches!(plan, Plan::Digital(_));
            let device = match wanted {
                None if digital => (0..count).find(|i| is_dd(*i)).ok_or("No Digital Discovery is connected")?,
                None if count == 0 => return Err("No Digilent instrument is connected".into()),
                None => 0,
                Some(n) if n >= count => return Err(format!("Device {n} was requested but only {count} connected")),
                Some(n) if digital && !is_dd(n) => return Err(format!("Device {n} is not a Digital Discovery")),
                Some(n) => n,
            };
            (dwf.FDwfEnumDeviceName)(device, name.as_mut_ptr());
            dwf.check((dwf.FDwfDeviceOpen)(device, &mut h)).map_err(|e| format!("{e}. Close WaveForms if it is using the instrument"))?;
        }
        let mut d = Self {
            // SAFETY: zero-initialised, one byte longer than the SDK writes.
            name: unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned(),
            dwf,
            h,
            rate: 0,
            input: None,
            boot_id: std::time::UNIX_EPOCH.elapsed().map_or(1, |t| t.as_millis() as u32),
            index: 0,
            seq: 0,
            rx: Deframer::new(),
            out: vec![],
            sent: 0,
            failed: false,
        };
        // Drop closes the device if this fails.
        d.input = Some(match plan {
            Plan::Analog(a) => Input::Analog(d.start_analog(a)?),
            Plan::Digital(c) => Input::Digital(Box::new(d.start_digital(c)?)),
        });
        d.hello();
        Ok(d)
    }

    fn start_analog(&mut self, a: Analog) -> Result<Vec<Channel>, String> {
        let (rate, range, mut wanted) = (a.rate, a.range, a.channels);
        let mut channels = vec![];
        let (w, h) = (&self.dwf, self.h);
        // SAFETY: `h` is open and all out-pointers are live locals.
        unsafe {
            let mut n = 0;
            w.check((w.FDwfAnalogInChannelCount)(h, &mut n))?;
            if wanted.is_empty() {
                wanted = (0..n.min(2)).map(|i| (i, format!("CH{}", i + 1))).collect();
            }
            for i in 0..n {
                w.check((w.FDwfAnalogInChannelEnableSet)(h, i, wanted.iter().any(|c| c.0 == i) as i32))?;
            }
            for (index, name) in wanted {
                if index >= n {
                    return Err(format!("This instrument has {n} analog inputs; ch{} does not exist", index + 1));
                }
                let (mut r, mut o) = (0.0, 0.0);
                w.check((w.FDwfAnalogInChannelRangeSet)(h, index, range))?;
                w.check((w.FDwfAnalogInChannelRangeGet)(h, index, &mut r))?;
                w.check((w.FDwfAnalogInChannelOffsetGet)(h, index, &mut o))?;
                // volts = i16 * range / 65536 + offset, shifted to the unsigned wire format.
                channels.push(Channel {
                    index,
                    name,
                    scale_nano: (r / 65536.0 * 1e9).round() as i32,
                    offset_micro: ((o - r / 2.0) * 1e6).round() as i32,
                });
            }
            w.check((w.FDwfAnalogInAcquisitionModeSet)(h, ACQ_RECORD))?;
            w.check((w.FDwfAnalogInFrequencySet)(h, rate as f64))?;
            let mut actual = rate as f64;
            w.check((w.FDwfAnalogInFrequencyGet)(h, &mut actual))?;
            w.check((w.FDwfAnalogInRecordLengthSet)(h, -1.0))?; // until stopped
            w.check((w.FDwfAnalogInConfigure)(h, 0, 1))?;
            self.rate = actual.round().max(1.0) as u32;
        }
        Ok(channels)
    }

    fn emit(&mut self, ty: FrameType, channel: u8, ticks: u64, parts: &[&[u8]]) {
        let mut wire = [0; MAX_WIRE];
        if let Ok(n) = encode_frame(FrameHeaderV1::new(ty, channel, 0, self.seq, ticks), parts, &mut wire) {
            self.seq = self.seq.wrapping_add(1);
            self.out.extend_from_slice(&wire[..n]);
        }
    }

    fn hello(&mut self) {
        let mut buf = [0; MAX_PAYLOAD];
        let info = DeviceInfo {
            flags: 0,
            tick_hz: self.rate,
            boot_id: self.boot_id,
            uid: *b"DIGILENT",
            name: &self.name,
            firmware: "WaveForms SDK",
        };
        let mut m = ManifestWriter::new(&mut buf, &info);
        match &self.input {
            Some(Input::Analog(channels)) => {
                for (i, c) in channels.iter().enumerate() {
                    m.adc(i as u8, &c.name, Unit::Volt, 16, c.scale_nano, c.offset_micro);
                }
            }
            Some(Input::Digital(d)) => d.describe(&mut m),
            None => {}
        }
        if let Some(n) = m.finish() {
            self.emit(FrameType::Hello, 0, self.index, &[&buf[..n]]);
        }
    }

    fn poll(&mut self) -> Result<(), String> {
        let mut input = self.input.take();
        let r = match &mut input {
            Some(Input::Analog(c)) => self.poll_analog(c),
            Some(Input::Digital(d)) => self.poll_digital(d),
            None => Ok(()),
        };
        self.input = input;
        r
    }

    fn poll_analog(&mut self, channels: &[Channel]) -> Result<(), String> {
        let (mut state, mut ready, mut lost, mut corrupt) = (0, 0, 0, 0);
        // SAFETY: as in `start_analog`.
        unsafe {
            self.dwf.check((self.dwf.FDwfAnalogInStatus)(self.h, 1, &mut state))?;
            self.dwf.check((self.dwf.FDwfAnalogInStatusRecord)(self.h, &mut ready, &mut lost, &mut corrupt))?;
        }
        if lost + corrupt > 0 {
            let start = self.index;
            self.index += lost as u64;
            let gap = Gap { reason: gap_reason::HW_OVERRUN, lost: (lost + corrupt) as u32, start_ticks: start };
            for i in 0..channels.len() {
                self.emit(FrameType::Gap, i as u8, self.index, &[&gap.to_bytes()]);
            }
        }
        if ready <= 0 {
            return Ok(());
        }
        let mut raw = vec![0i16; ready as usize];
        for (i, c) in channels.iter().enumerate() {
            // SAFETY: `raw` holds exactly `ready` samples.
            unsafe { self.dwf.check((self.dwf.FDwfAnalogInStatusData16)(self.h, c.index, raw.as_mut_ptr(), 0, ready))? };
            for (k, part) in raw.chunks(PER_FRAME).enumerate() {
                let bytes: Vec<u8> = part.iter().flat_map(|s| ((*s as i32 + 32768) as u16).to_le_bytes()).collect();
                self.emit(FrameType::Adc, i as u8, self.index + (k * PER_FRAME) as u64, &[&256u32.to_le_bytes(), &bytes]);
            }
        }
        self.index += ready as u64;
        Ok(())
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by us and is closed once.
        unsafe { (self.dwf.FDwfDeviceClose)(self.h) };
    }
}

unsafe extern "C" fn open(uri: *const c_char, err: *mut c_char, err_len: usize) -> *mut c_void {
    // SAFETY: the host passes a NUL-terminated string.
    let uri = unsafe { CStr::from_ptr(uri) }.to_string_lossy();
    match Device::open(&uri) {
        Ok(d) => Box::into_raw(Box::new(d)).cast(),
        Err(e) => {
            let n = e.len().min(err_len.saturating_sub(1));
            if err_len > 0 {
                // SAFETY: n + 1 <= err_len.
                unsafe {
                    std::ptr::copy_nonoverlapping(e.as_ptr(), err.cast(), n);
                    *err.add(n) = 0;
                }
            }
            std::ptr::null_mut()
        }
    }
}
unsafe extern "C" fn read(h: *mut c_void, buf: *mut u8, len: usize) -> isize {
    // SAFETY: `h` came from `open` and is not used concurrently.
    let d = unsafe { &mut *h.cast::<Device>() };
    if d.sent == d.out.len() {
        d.out.clear();
        d.sent = 0;
        if d.failed {
            return -1;
        }
        if let Err(e) = d.poll() {
            // The reason goes ahead, as the end itself carries none.
            d.failed = true;
            let e = format!("Recording ended: {e}");
            d.emit(FrameType::Log, 0, d.index, &[&[ERROR], e.as_bytes()]);
        }
        if d.out.is_empty() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let rest = &d.out[d.sent..];
    let n = rest.len().min(len);
    // SAFETY: the host provides `len` writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(rest.as_ptr(), buf, n) };
    d.sent += n;
    n as isize
}
unsafe extern "C" fn write(h: *mut c_void, buf: *const u8, len: usize) -> isize {
    // SAFETY: as in `read`.
    let (d, b) = unsafe { (&mut *h.cast::<Device>(), std::slice::from_raw_parts(buf, len)) };
    let mut hello = false;
    d.rx.feed(b, |f| hello |= f.is_ok_and(|f| f.header.frame_type() == Some(FrameType::HelloReq)));
    if hello {
        d.hello();
    }
    len as isize
}
unsafe extern "C" fn close(h: *mut c_void) {
    // SAFETY: reclaims the box from `open`, once.
    drop(unsafe { Box::from_raw(h.cast::<Device>()) });
}

static API: PluginApi = PluginApi { abi: PLUGIN_ABI, open, read, write, close };

#[unsafe(no_mangle)]
pub extern "C" fn bbench_plugin_v1() -> *const PluginApi {
    &API
}
