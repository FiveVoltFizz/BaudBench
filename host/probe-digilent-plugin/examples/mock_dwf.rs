//! Behaves like libdwf with one instrument attached: channel 1 is a ramp, channel 2
//! sits at its offset. Losing 10 samples on the third poll exercises GAP reporting.
//!
//! With `BBENCH_MOCK_DD` set, a Digital Discovery is attached as well, as device 1.
//! It refuses to record unless it was made safe for the board first.
#![allow(clippy::missing_safety_doc)]
#![allow(non_snake_case)]
use std::{
    ffi::{c_char, c_double, c_int, c_uchar, c_uint, c_void},
    sync::{
        Mutex,
        atomic::{AtomicI32, Ordering::SeqCst},
    },
};
static POLLS: AtomicI32 = AtomicI32::new(0);

macro_rules! ok { ($($f:ident($($t:ty),*);)*) => { $(#[unsafe(no_mangle)] pub extern "C" fn $f($(_: $t),*) -> c_int { 1 })* } }
ok! {
    FDwfDeviceAutoConfigureSet(c_int, c_int);
    FDwfDigitalInTriggerSourceSet(c_int, c_uchar);
    FDwfDigitalInTriggerPositionSet(c_int, c_uint);
    FDwfDeviceClose(c_int);
    FDwfAnalogInChannelEnableSet(c_int, c_int, c_int);
    FDwfAnalogInChannelRangeSet(c_int, c_int, c_double);
    FDwfAnalogInAcquisitionModeSet(c_int, c_int);
    FDwfAnalogInFrequencySet(c_int, c_double);
    FDwfAnalogInRecordLengthSet(c_int, c_double);
    FDwfAnalogInConfigure(c_int, c_int, c_int);
}
macro_rules! put { ($($f:ident($($n:ident: $t:ty),*) $p:ident: $pt:ty = $v:expr;)*) => { $(
    #[unsafe(no_mangle)] pub unsafe extern "C" fn $f($($n: $t,)* $p: *mut $pt) -> c_int { $(let _ = $n;)* unsafe { *$p = $v }; 1 }
)* } }
put! {
    FDwfDigitalInInternalClockInfo(_a: c_int) p: c_double = 800e6;
    FDwfDigitalInDividerInfo(_a: c_int) p: c_uint = 0x7FFF_FFFF;
    FDwfEnum(_a: c_int) p: c_int = if std::env::var_os("BBENCH_MOCK_DD").is_some() { 2 } else { 1 };
    FDwfDeviceOpen(_a: c_int) p: c_int = 7;
    FDwfAnalogInChannelCount(_a: c_int) p: c_int = 2;
    FDwfAnalogInChannelRangeGet(_a: c_int, _b: c_int) p: c_double = 5.0;
    FDwfAnalogInChannelOffsetGet(_a: c_int, _b: c_int) p: c_double = 1.0;
    FDwfAnalogInFrequencyGet(_a: c_int) p: c_double = 100_000.0;
    FDwfAnalogInStatus(_a: c_int, _b: c_int) p: c_uchar = 3;
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfAnalogInStatusRecord(_: c_int, ready: *mut c_int, lost: *mut c_int, corrupt: *mut c_int) -> c_int {
    let n = POLLS.fetch_add(1, SeqCst);
    unsafe { (*ready, *lost, *corrupt) = (600, if n == 2 { 10 } else { 0 }, 0) };
    1
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfAnalogInStatusData16(_: c_int, ch: c_int, out: *mut i16, _first: c_int, n: c_int) -> c_int {
    for i in 0..n {
        unsafe { *out.add(i as usize) = if ch == 0 { i as i16 } else { 0 } };
    }
    1
}

fn text(to: *mut c_char, s: &str) -> c_int {
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr(), to.cast(), s.len());
        *to.add(s.len()) = 0;
    }
    1
}
#[unsafe(no_mangle)]
pub extern "C" fn FDwfGetLastErrorMsg(to: *mut c_char) -> c_int {
    text(to, DD.lock().unwrap().complaint)
}
#[unsafe(no_mangle)]
pub extern "C" fn FDwfEnumDeviceName(device: c_int, to: *mut c_char) -> c_int {
    text(to, if device == 1 { "Digital Discovery" } else { "Mock Discovery" })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfEnumDeviceType(device: c_int, id: *mut c_int, revision: *mut c_int) -> c_int {
    unsafe { (*id, *revision) = (if device == 1 { 4 } else { 3 }, 1) };
    1
}

struct Dd {
    complaint: &'static str,
    out_reset: bool,
    io_reset: bool,
    vio_off: bool,
    level: f64,
    applied_level: f64,
    mode: c_int,
    divider: c_uint,
    bits: c_int,
    dio_first: bool,
    running: bool,
    polls: u32,
    /// Of the samples that the last status call made ready.
    first: u64,
    next: u64,
}
static DD: Mutex<Dd> = Mutex::new(Dd {
    complaint: "",
    out_reset: false,
    io_reset: false,
    vio_off: false,
    level: 0.0,
    applied_level: 0.0,
    mode: 0,
    divider: 1,
    bits: 0,
    dio_first: false,
    running: false,
    polls: 0,
    first: 0,
    next: 0,
});
macro_rules! set { ($($f:ident($d:ident $(, $n:ident: $t:ty)*) $e:expr;)*) => { $(
    #[unsafe(no_mangle)] pub extern "C" fn $f(_h: c_int $(, $n: $t)*) -> c_int { let mut $d = DD.lock().unwrap(); $e; 1 }
)* } }
set! {
    FDwfDigitalOutReset(d) d.out_reset = true;
    FDwfDigitalIOReset(d) d.io_reset = true;
    FDwfAnalogIOEnableSet(d, on: c_int) d.vio_off = on == 0;
    FDwfAnalogIOChannelNodeSet(d, ch: c_int, node: c_int, v: c_double) if (ch, node) == (0, 0) { d.level = v };
    FDwfAnalogIOConfigure(d) d.applied_level = d.level;
    FDwfDigitalInAcquisitionModeSet(d, m: c_int) d.mode = m;
    FDwfDigitalInDividerSet(d, n: c_uint) d.divider = n;
    FDwfDigitalInSampleFormatSet(d, n: c_int) d.bits = n;
    FDwfDigitalInInputOrderSet(d, first: bool) d.dio_first = first;
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfDigitalInDividerGet(_: c_int, n: *mut c_uint) -> c_int {
    unsafe { *n = DD.lock().unwrap().divider };
    1
}
#[unsafe(no_mangle)]
pub extern "C" fn FDwfDigitalInConfigure(_: c_int, _: c_int, start: c_int) -> c_int {
    let mut d = DD.lock().unwrap();
    d.complaint = match () {
        _ if !(d.out_reset && d.io_reset) => "outputs may still drive the board",
        _ if !d.vio_off => "VIO is on",
        _ if d.applied_level != 1.8 => "the logic level was not applied",
        _ if d.mode != 3 => "not in record mode",
        _ => "",
    };
    d.running = start == 1 && d.complaint.is_empty();
    (d.polls, d.next) = (0, 0);
    d.running as c_int
}
/// Ready with 1000 samples at a time. The third time, 500 were lost before them. The
/// fifth time, the first 100 are doubtful. After eight it stops.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfDigitalInStatus(_: c_int, _: c_int, state: *mut c_uchar) -> c_int {
    let mut d = DD.lock().unwrap();
    d.polls += 1;
    if d.polls == 3 {
        d.next += 500;
    }
    d.first = d.next;
    d.next += if d.polls <= 8 { 1000 } else { 0 };
    unsafe { *state = if d.polls <= 8 { 3 } else { 2 } };
    d.running as c_int
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfDigitalInStatusRecord(_: c_int, ready: *mut c_int, lost: *mut c_int, corrupt: *mut c_int) -> c_int {
    let d = DD.lock().unwrap();
    unsafe {
        (*ready, *lost, *corrupt) = ((d.next - d.first) as i32, if d.polls == 3 { 500 } else { 0 }, if d.polls == 5 { 100 } else { 0 })
    };
    1
}
/// DIN3 changes every 700 samples and DIO38 every 300.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfDigitalInStatusData(_: c_int, to: *mut c_void, bytes: c_int) -> c_int {
    let d = DD.lock().unwrap();
    let unit = d.bits as usize / 8;
    for i in 0..bytes as usize / unit {
        let t = d.first + i as u64;
        let pins = (t / 700 % 2) << 3 | (t / 300 % 2) << 38;
        let v = if d.dio_first { pins >> 24 | pins << 16 } else { pins };
        unsafe { std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), to.cast::<u8>().add(i * unit), unit) };
    }
    1
}
