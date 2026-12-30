//! C ABI for in-process probe plugins, version 1. A plugin is a shared library
//! exporting `const PluginApi *bbench_plugin_v1(void)`. It exchanges ordinary wire
//! frames with the host, exactly like a probe on a cable.

use core::ffi::{c_char, c_void};

pub const PLUGIN_ABI: u32 = 1;

/// A handle is used by one thread at a time, not necessarily the one that opened it.
#[repr(C)]
pub struct PluginApi {
    pub abi: u32,
    /// Returns a handle, or null after writing a NUL-terminated message to `err`.
    pub open: unsafe extern "C" fn(uri: *const c_char, err: *mut c_char, err_len: usize) -> *mut c_void,
    /// Wire bytes read, 0 if none within a few ms, negative when the device is gone.
    pub read: unsafe extern "C" fn(h: *mut c_void, buf: *mut u8, len: usize) -> isize,
    /// Bytes consumed, or negative on failure.
    pub write: unsafe extern "C" fn(h: *mut c_void, buf: *const u8, len: usize) -> isize,
    pub close: unsafe extern "C" fn(h: *mut c_void),
}
