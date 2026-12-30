//! Behaves like libdwf with one instrument attached: channel 1 is a ramp, channel 2
//! sits at its offset. Losing 10 samples on the third poll exercises GAP reporting.
#![allow(clippy::missing_safety_doc)]
#![allow(non_snake_case)]
use std::{
    ffi::{c_char, c_double, c_int, c_uchar},
    sync::atomic::{AtomicI32, Ordering::SeqCst},
};
static POLLS: AtomicI32 = AtomicI32::new(0);

macro_rules! ok { ($($f:ident($($t:ty),*);)*) => { $(#[unsafe(no_mangle)] pub extern "C" fn $f($(_: $t),*) -> c_int { 1 })* } }
ok! {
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
    FDwfGetLastErrorMsg() p: c_char = 0;
    FDwfEnum(_a: c_int) p: c_int = 1;
    FDwfDeviceOpen(_a: c_int) p: c_int = 7;
    FDwfAnalogInChannelCount(_a: c_int) p: c_int = 2;
    FDwfAnalogInChannelRangeGet(_a: c_int, _b: c_int) p: c_double = 5.0;
    FDwfAnalogInChannelOffsetGet(_a: c_int, _b: c_int) p: c_double = 1.0;
    FDwfAnalogInFrequencyGet(_a: c_int) p: c_double = 100_000.0;
    FDwfAnalogInStatus(_a: c_int, _b: c_int) p: c_uchar = 3;
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDwfEnumDeviceName(_: c_int, s: *mut c_char) -> c_int {
    unsafe { std::ptr::copy_nonoverlapping(c"Mock Discovery".as_ptr(), s, 15) };
    1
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
