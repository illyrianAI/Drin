//! The `drin.*` host imports, compiled only for `wasm32`. This is the SDK's only `unsafe`: calling an imported
//! function is unsafe in Rust even though the host validates every pointer and length it is given.
#![allow(unsafe_code)]

use crate::host::{Host, Level};

#[link(wasm_import_module = "drin")]
extern "C" {
    #[link_name = "log"]
    fn host_log(level: i32, ptr: i32, len: i32);
    #[link_name = "is_cancelled"]
    fn host_is_cancelled() -> i32;
    #[link_name = "report_progress"]
    fn host_report_progress(pct: i32, ptr: i32, len: i32) -> i32;
}

// Storage imports exist only with the `storage` feature, so a module never imports what its manifest did not ask
// for (Drin refuses such a module).
#[cfg(feature = "storage")]
#[link(wasm_import_module = "drin")]
extern "C" {
    #[link_name = "storage_get"]
    fn host_storage_get(kptr: i32, klen: i32, vptr: i32, vcap: i32) -> i32;
    #[link_name = "storage_set"]
    fn host_storage_set(kptr: i32, klen: i32, vptr: i32, vlen: i32) -> i32;
    #[link_name = "storage_remove"]
    fn host_storage_remove(kptr: i32, klen: i32) -> i32;
}

fn ptr(bytes: &[u8]) -> i32 {
    bytes.as_ptr() as usize as i32
}

pub(crate) fn is_cancelled() -> bool {
    // SAFETY: host import takes no pointers and returns 0 or 1.
    unsafe { host_is_cancelled() != 0 }
}

pub(crate) fn report_progress(pct: u8, msg: &str) {
    let clamped = i32::from(pct.min(100));
    let mut end = msg.len().min(128);
    while end > 0 && !msg.is_char_boundary(end) {
        end -= 1;
    }
    let bytes = &msg.as_bytes()[..end];
    // SAFETY: the host only reads `bytes.len()` bytes at `ptr(bytes)` for the duration of the call.
    unsafe {
        host_report_progress(clamped, ptr(bytes), bytes.len() as i32);
    }
}

/// Drin itself, through the imports.
pub struct WasmHost;

impl Host for WasmHost {
    fn log(&mut self, level: Level, message: &str) {
        // SAFETY: the host only reads `len` bytes at `ptr`, which is a live slice for the whole call.
        unsafe { host_log(level as i32, ptr(message.as_bytes()), message.len() as i32) }
    }

    fn is_cancelled(&mut self) -> bool {
        is_cancelled()
    }

    fn report_progress(&mut self, pct: u8, message: &str) {
        report_progress(pct, message);
    }

    #[cfg(not(feature = "storage"))]
    fn storage_get(&mut self, _key: &str) -> Option<String> {
        None
    }

    #[cfg(not(feature = "storage"))]
    fn storage_set(&mut self, _key: &str, _value: &str) -> bool {
        false
    }

    #[cfg(not(feature = "storage"))]
    fn storage_remove(&mut self, _key: &str) {}

    #[cfg(feature = "storage")]
    fn storage_get(&mut self, key: &str) -> Option<String> {
        let mut buf = vec![0u8; 256];
        loop {
            // SAFETY: the host writes at most `buf.len()` bytes into `buf`, which outlives the call.
            let n = unsafe {
                host_storage_get(
                    ptr(key.as_bytes()),
                    key.len() as i32,
                    buf.as_mut_ptr() as usize as i32,
                    buf.len() as i32,
                )
            };
            let n = usize::try_from(n).ok()?;
            if n <= buf.len() {
                buf.truncate(n);
                return String::from_utf8(buf).ok();
            }
            buf = vec![0u8; n];
        }
    }

    #[cfg(feature = "storage")]
    fn storage_set(&mut self, key: &str, value: &str) -> bool {
        // SAFETY: both slices are live for the call; the host only reads them.
        unsafe {
            host_storage_set(ptr(key.as_bytes()), key.len() as i32, ptr(value.as_bytes()), value.len() as i32) == 0
        }
    }

    #[cfg(feature = "storage")]
    fn storage_remove(&mut self, key: &str) {
        // SAFETY: the slice is live for the call; the host only reads it.
        unsafe {
            host_storage_remove(ptr(key.as_bytes()), key.len() as i32);
        }
    }
}
