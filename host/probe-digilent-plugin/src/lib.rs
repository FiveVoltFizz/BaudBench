//! `digilent://<device index>?rate=100000&ch1=VDD_CORE&ch2=VIO&range=5`
//!
//! Streams the analog inputs of an Analog Discovery or compatible instrument.
//! Loaded by the desktop app at run time and only when such a URI is opened.

mod dwf;

use bbench_protocol::{
    plugin::{PLUGIN_ABI, PluginApi},
    *,
};
use dwf::{ACQ_RECORD, Dwf, Hdwf};
use std::{
    ffi::{CStr, c_char, c_void},
    time::Duration,
};

const PER_FRAME: usize = (MAX_PAYLOAD - Adc::HEAD) / 2;

struct Channel {
    index: i32,
    name: String,
    scale_nano: i32,
    offset_micro: i32,
}

struct Device {
    dwf: Dwf,
    h: Hdwf,
    name: String,
    rate: u32,
    channels: Vec<Channel>,
    boot_id: u32,
    /// Samples since start, lost ones included. This is the probe's tick counter.
    index: u64,
    seq: u16,
    rx: Deframer,
    out: Vec<u8>,
}

impl Device {
    fn open(uri: &str) -> Result<Self, String> {
        let rest = uri.strip_prefix("digilent://").ok_or("the URI must start with digilent://")?;
        let (target, query) = rest.split_once('?').unwrap_or((rest, ""));
        let device: i32 = if target.is_empty() { 0 } else { target.parse().map_err(|_| format!("{target:?} is not a device number"))? };
        let (mut rate, mut range, mut wanted) = (100_000u32, 5.0f64, vec![]);
        for (k, v) in query.split('&').filter_map(|p| p.split_once('=')) {
            let bad = || format!("{k}={v} is not valid");
            match k {
                "rate" => rate = v.parse().ok().filter(|r| *r > 0).ok_or_else(bad)?,
                "range" => range = v.parse().map_err(|_| bad())?,
                _ => match k.strip_prefix("ch").and_then(|n| n.parse::<i32>().ok()) {
                    Some(n @ 1..) => wanted.push((n - 1, v.to_owned())),
                    _ => return Err(format!("unknown option {k}")),
                },
            }
        }
        let dwf = Dwf::load()?;
        let (mut count, mut h, mut name) = (0, 0, [0 as c_char; 33]);
        // SAFETY: out-pointers are valid and sized as dwf.h documents.
        unsafe {
            dwf.check((dwf.FDwfEnum)(0, &mut count))?;
            if device >= count {
                return Err(match count {
                    0 => "No Digilent instrument is connected".into(),
                    n => format!("Device {device} was requested but only {n} connected"),
                });
            }
            (dwf.FDwfEnumDeviceName)(device, name.as_mut_ptr());
            dwf.check((dwf.FDwfDeviceOpen)(device, &mut h)).map_err(|e| format!("{e}. Close WaveForms if it is using the instrument"))?;
        }
        let mut d = Self {
            // SAFETY: zero-initialised, one byte longer than the SDK writes.
            name: unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned(),
            dwf,
            h,
            rate,
            channels: vec![],
            boot_id: std::time::UNIX_EPOCH.elapsed().map_or(1, |t| t.as_millis() as u32),
            index: 0,
            seq: 0,
            rx: Deframer::new(),
            out: vec![],
        };
        d.start(rate, range, wanted)?; // Drop closes the device if this fails
        d.hello();
        Ok(d)
    }

    fn start(&mut self, rate: u32, range: f64, mut wanted: Vec<(i32, String)>) -> Result<(), String> {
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
                self.channels.push(Channel {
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
        Ok(())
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
        for (i, c) in self.channels.iter().enumerate() {
            m.adc(i as u8, &c.name, Unit::Volt, 16, c.scale_nano, c.offset_micro);
        }
        if let Some(n) = m.finish() {
            self.emit(FrameType::Hello, 0, self.index, &[&buf[..n]]);
        }
    }

    fn poll(&mut self) -> Result<(), String> {
        let (mut state, mut ready, mut lost, mut corrupt) = (0, 0, 0, 0);
        // SAFETY: as in `start`.
        unsafe {
            self.dwf.check((self.dwf.FDwfAnalogInStatus)(self.h, 1, &mut state))?;
            self.dwf.check((self.dwf.FDwfAnalogInStatusRecord)(self.h, &mut ready, &mut lost, &mut corrupt))?;
        }
        if lost + corrupt > 0 {
            let start = self.index;
            self.index += lost as u64;
            let gap = Gap { reason: gap_reason::HW_OVERRUN, lost: (lost + corrupt) as u32, start_ticks: start };
            for i in 0..self.channels.len() {
                self.emit(FrameType::Gap, i as u8, self.index, &[&gap.to_bytes()]);
            }
        }
        if ready <= 0 {
            return Ok(());
        }
        let mut raw = vec![0i16; ready as usize];
        for i in 0..self.channels.len() {
            // SAFETY: `raw` holds exactly `ready` samples.
            unsafe { self.dwf.check((self.dwf.FDwfAnalogInStatusData16)(self.h, self.channels[i].index, raw.as_mut_ptr(), 0, ready))? };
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
    if d.out.is_empty() {
        if let Err(e) = d.poll() {
            eprintln!("bbench-probe-digilent: {e}");
            return -1;
        }
        if d.out.is_empty() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let n = d.out.len().min(len);
    // SAFETY: the host provides `len` writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(d.out.as_ptr(), buf, n) };
    d.out.drain(..n);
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
