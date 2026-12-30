//! The slice of the WaveForms SDK we use, resolved at run time. Digilent's library
//! is proprietary, so nothing here links against it or ships with it.
#![allow(non_snake_case)]

use std::ffi::{CStr, c_char, c_double, c_int, c_uchar, c_uint, c_void};

pub type Hdwf = c_int;
/// `ACQMODE acqmodeRecord`: stream continuously.
pub const ACQ_RECORD: c_int = 3;
/// `DwfState DwfStateDone`.
pub const STATE_DONE: c_uchar = 2;
/// `DEVID devidDDiscovery`.
pub const DIGITAL_DISCOVERY: c_int = 4;

macro_rules! dwf {
    ($($name:ident($($arg:ty),*);)*) => {
        pub struct Dwf { $(pub $name: unsafe extern "C" fn($($arg),*) -> c_int,)* _lib: libloading::Library }
        impl Dwf {
            fn bind(lib: libloading::Library) -> Result<Self, libloading::Error> {
                // SAFETY: signatures are transcribed from dwf.h.
                unsafe { Ok(Self { $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)* _lib: lib }) }
            }
        }
    };
}
dwf! {
    FDwfGetLastErrorMsg(*mut c_char);
    FDwfEnum(c_int, *mut c_int);
    FDwfEnumDeviceName(c_int, *mut c_char);
    FDwfEnumDeviceType(c_int, *mut c_int, *mut c_int);
    FDwfDeviceOpen(c_int, *mut Hdwf);
    FDwfDeviceClose(Hdwf);
    FDwfAnalogInChannelCount(Hdwf, *mut c_int);
    FDwfAnalogInChannelEnableSet(Hdwf, c_int, c_int);
    FDwfAnalogInChannelRangeSet(Hdwf, c_int, c_double);
    FDwfAnalogInChannelRangeGet(Hdwf, c_int, *mut c_double);
    FDwfAnalogInChannelOffsetGet(Hdwf, c_int, *mut c_double);
    FDwfAnalogInAcquisitionModeSet(Hdwf, c_int);
    FDwfAnalogInFrequencySet(Hdwf, c_double);
    FDwfAnalogInFrequencyGet(Hdwf, *mut c_double);
    FDwfAnalogInRecordLengthSet(Hdwf, c_double);
    FDwfAnalogInConfigure(Hdwf, c_int, c_int);
    FDwfAnalogInStatus(Hdwf, c_int, *mut c_uchar);
    FDwfAnalogInStatusRecord(Hdwf, *mut c_int, *mut c_int, *mut c_int);
    FDwfAnalogInStatusData16(Hdwf, c_int, *mut i16, c_int, c_int);
    FDwfDeviceAutoConfigureSet(Hdwf, c_int);
    FDwfAnalogIOEnableSet(Hdwf, c_int);
    FDwfAnalogIOChannelNodeSet(Hdwf, c_int, c_int, c_double);
    FDwfAnalogIOConfigure(Hdwf);
    FDwfDigitalOutReset(Hdwf);
    FDwfDigitalIOReset(Hdwf);
    FDwfDigitalInInternalClockInfo(Hdwf, *mut c_double);
    FDwfDigitalInDividerInfo(Hdwf, *mut c_uint);
    FDwfDigitalInDividerSet(Hdwf, c_uint);
    FDwfDigitalInDividerGet(Hdwf, *mut c_uint);
    FDwfDigitalInAcquisitionModeSet(Hdwf, c_int);
    FDwfDigitalInSampleFormatSet(Hdwf, c_int);
    FDwfDigitalInInputOrderSet(Hdwf, bool);
    FDwfDigitalInTriggerSourceSet(Hdwf, c_uchar);
    FDwfDigitalInTriggerPositionSet(Hdwf, c_uint);
    FDwfDigitalInConfigure(Hdwf, c_int, c_int);
    FDwfDigitalInStatus(Hdwf, c_int, *mut c_uchar);
    FDwfDigitalInStatusRecord(Hdwf, *mut c_int, *mut c_int, *mut c_int);
    FDwfDigitalInStatusData(Hdwf, *mut c_void, c_int);
}

impl Dwf {
    pub fn load() -> Result<Self, String> {
        let path = std::env::var("BBENCH_DWF").unwrap_or_else(|_| {
            if cfg!(windows) {
                "dwf.dll"
            } else if cfg!(target_os = "macos") {
                "/Library/Frameworks/dwf.framework/dwf"
            } else {
                "libdwf.so"
            }
            .into()
        });
        // SAFETY: loads the vendor library the user installed.
        let lib = unsafe { libloading::Library::new(&path) }
            .map_err(|_| format!("The WaveForms SDK was not found at {path}. Install Digilent WaveForms, or set BBENCH_DWF"))?;
        Self::bind(lib).map_err(|e| format!("This WaveForms version lacks a needed function: {e}"))
    }

    /// SDK calls return 0 on failure and keep the reason aside.
    pub fn check(&self, r: c_int) -> Result<(), String> {
        if r != 0 {
            return Ok(());
        }
        let mut m = [0 as c_char; 513];
        // SAFETY: the SDK writes at most 512 bytes including the terminator.
        unsafe {
            (self.FDwfGetLastErrorMsg)(m.as_mut_ptr());
            Err(CStr::from_ptr(m.as_ptr()).to_string_lossy().trim().to_owned())
        }
    }
}
