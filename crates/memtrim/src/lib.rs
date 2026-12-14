//! Gives freed heap memory back to the operating system.
//!
//! glibc keeps freed pages on its free lists, so after a big operation (formatting a large file, building a
//! preview tree with millions of small allocations) the process's resident size stays high even though the memory is
//! unused. `malloc_trim` returns those pages. Other platforms' allocators release memory themselves, so `trim` does
//! nothing there.

#![allow(unsafe_code)]

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod imp {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }

    pub fn trim() {
        // SAFETY: `malloc_trim` takes a plain integer and may be called at any time from any thread; it only
        // releases memory that the allocator already considers free.
        unsafe {
            malloc_trim(0);
        }
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
mod imp {
    pub fn trim() {}
}

use std::sync::atomic::{AtomicBool, Ordering};

/// Work that freed less memory than this is not worth a trim.
const WORTHWHILE_BYTES: usize = 256 * 1024;

static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Notes that an operation just freed (or is about to free) roughly `bytes` of heap. Cheap and callable from any
/// thread; the app trims once things have been quiet for a moment (see `take_requested`).
pub fn after_work(bytes: usize) {
    if bytes >= WORTHWHILE_BYTES {
        REQUESTED.store(true, Ordering::Relaxed);
    }
}

/// True once if any `after_work` call happened since the last time (requests coalesce into one).
pub fn take_requested() -> bool {
    REQUESTED.swap(false, Ordering::Relaxed)
}

/// Returns free heap pages to the OS (no-op where unsupported). Costs a few milliseconds on a large heap, so call
/// it after heavy operations, not per frame.
pub fn trim() {
    imp::trim();
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_work_is_ignored_and_requests_coalesce() {
        // Tests share the global flag, so drain it first.
        super::take_requested();
        super::after_work(1000);
        assert!(!super::take_requested(), "tiny operations do not ask for a trim");
        super::after_work(10 * 1024 * 1024);
        super::after_work(20 * 1024 * 1024);
        assert!(super::take_requested());
        assert!(!super::take_requested(), "many requests are one trim");
    }

    #[test]
    fn trim_is_callable_repeatedly_and_keeps_live_data_intact() {
        let live: Vec<String> = (0..1000).map(|i| format!("value {i}")).collect();
        super::trim();
        super::trim();
        assert_eq!(live[999], "value 999");
    }
}
