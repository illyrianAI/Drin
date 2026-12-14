use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

#[cfg(feature = "peak")]
#[global_allocator]
static ALLOC: peak_alloc::PeakAlloc = peak_alloc::PeakAlloc;

/// Heap counters; all zero when the `peak` feature (and with it the tracking allocator) is off.
#[cfg(feature = "peak")]
mod counters {
    pub fn current() -> usize {
        super::ALLOC.current_usage()
    }
    pub fn peak() -> usize {
        super::ALLOC.peak_usage()
    }
    pub fn reset_peak() {
        super::ALLOC.reset_peak_usage();
    }
}

#[cfg(not(feature = "peak"))]
mod counters {
    pub fn current() -> usize {
        0
    }
    pub fn peak() -> usize {
        0
    }
    pub fn reset_peak() {}
}

/// Allocator counters are process-wide, so concurrent tests would pollute each other's numbers.
static LOCK: Mutex<()> = Mutex::new(());

/// Hold this for the whole body of every memory test (setup included): `let _serial = perfkit::serial();`.
pub fn serial() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub const MB: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct Stats {
    /// Highest live heap above the starting level while the closure ran.
    pub peak_extra: usize,
    /// Heap still held when it returned (includes the returned value).
    pub retained: usize,
    pub elapsed: Duration,
}

impl Stats {
    pub fn peak_mb(&self) -> f64 {
        self.peak_extra as f64 / MB as f64
    }

    pub fn ms(&self) -> f64 {
        self.elapsed.as_secs_f64() * 1000.0
    }
}

/// Runs `f`, returning its result plus peak/retained heap and wall time.
pub fn measure<R>(f: impl FnOnce() -> R) -> (R, Stats) {
    let base = counters::current();
    counters::reset_peak();
    let start = Instant::now();
    let result = f();
    let elapsed = start.elapsed();
    let peak = counters::peak();
    let now = counters::current();
    (result, Stats { peak_extra: peak.saturating_sub(base), retained: now.saturating_sub(base), elapsed })
}

/// Parses `VmRSS:` (in KiB, page-size independent) from Linux/Android `/proc/self/status`.
#[cfg_attr(not(any(target_os = "linux", target_os = "android")), allow(dead_code))]
fn parse_vm_rss_kib(status: &str) -> Option<usize> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kib: usize = rest.split_whitespace().next()?.parse().ok()?;
            return kib.checked_mul(1024);
        }
    }
    None
}

/// Resident set size of this process (Linux/Android via `/proc/self/status`; `None` elsewhere).
pub fn rss_bytes() -> Option<usize> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        parse_vm_rss_kib(&status)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vm_rss_independent_of_page_size() {
        let sample = "Name:\tdrin\nVmSize:\t  123456 kB\nVmRSS:\t   20480 kB\nThreads:\t1\n";
        assert_eq!(parse_vm_rss_kib(sample), Some(20480 * 1024));
        assert_eq!(parse_vm_rss_kib("Name:\tdrin\n"), None);
    }
}
