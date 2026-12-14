//! Live process RAM and CPU readout for the status bar (Linux `/proc`; other platforms show nothing).

use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use app_io::proc_units;
#[cfg(all(test, not(target_os = "linux")))]
fn proc_units() -> (u64, u64) {
    (4096, 100)
}
/// How often the readout is refreshed.
#[cfg(target_os = "linux")]
pub const REFRESH: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Usage {
    pub rss_mb: f64,
    pub cpu_percent: f64,
}

/// Resident memory in bytes from the contents of `/proc/self/statm` (second field, in pages).
#[cfg(any(test, target_os = "linux"))]
pub fn parse_statm_rss(statm: &str) -> Option<u64> {
    statm.split_whitespace().nth(1)?.parse::<u64>().ok().and_then(|pages| pages.checked_mul(proc_units().0))
}

/// User + system CPU ticks from `/proc/self/stat`. The command name is in parentheses and may contain spaces,
/// so fields are counted after the last `)`.
#[cfg(any(test, target_os = "linux"))]
pub fn parse_stat_ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    utime.checked_add(stime)
}

#[derive(Debug, Default)]
pub struct Sampler {
    #[cfg(any(test, target_os = "linux"))]
    last: Option<(Instant, u64)>,
    current: Option<Usage>,
    #[cfg(target_os = "linux")]
    last_attempt: Option<Instant>,
}

impl Sampler {
    /// Folds in one reading and returns the updated usage. CPU is the share of one core used since the last reading.
    #[cfg(any(test, target_os = "linux"))]
    pub fn update(&mut self, now: Instant, rss_bytes: u64, ticks: u64) -> Usage {
        let cpu_percent = match self.last {
            Some((then, before)) => {
                let secs = now.duration_since(then).as_secs_f64().max(1e-3);
                (ticks.saturating_sub(before) as f64 / proc_units().1.max(1) as f64 / secs) * 100.0
            }
            None => 0.0,
        };
        self.last = Some((now, ticks));
        let usage = Usage { rss_mb: rss_bytes as f64 / (1024.0 * 1024.0), cpu_percent };
        self.current = Some(usage);
        usage
    }

    /// Reads `/proc` if the refresh interval has passed; returns the latest usage (None where unsupported).
    pub fn poll(&mut self, now: Instant) -> Option<Usage> {
        #[cfg(target_os = "linux")]
        {
            let due = self.last_attempt.is_none_or(|then| now.saturating_duration_since(then) >= REFRESH);
            if due {
                self.last_attempt = Some(now);
                let rss = std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| parse_statm_rss(&s));
                let ticks = std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| parse_stat_ticks(&s));
                if let (Some(rss), Some(ticks)) = (rss, ticks) {
                    return Some(self.update(now, rss, ticks));
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = now;
        self.current
    }
}

// All windows run on the shell thread. Sample the process once, regardless of
// window count. The shell owns the deadline, so an unchanged label needs no UI frame.
thread_local! {
    static PROCESS:std::cell::RefCell<Sampler>=std::cell::RefCell::new(Sampler::default());
}
pub fn readout(now: Instant) -> Option<Usage> {
    PROCESS.with_borrow_mut(|s| if s.current.is_none() { s.poll(now) } else { s.current })
}
pub fn refresh(now: Instant) -> Option<(Duration, bool)> {
    #[cfg(target_os = "linux")]
    return PROCESS.with_borrow_mut(|s| {
        let elapsed = s.last_attempt.map_or(REFRESH, |then| now.saturating_duration_since(then));
        if elapsed < REFRESH {
            return Some((REFRESH - elapsed, false));
        }
        let old = s.current;
        let next = s.poll(now);
        Some((REFRESH, old.map(label) != next.map(label)))
    });
    #[cfg(not(target_os = "linux"))]
    {
        let _ = now;
        None
    }
}

pub fn label(u: Usage) -> String {
    format!("{:.0} MiB · {:.1}% CPU", u.rss_mb, u.cpu_percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statm_rss_is_the_second_field_in_pages() {
        assert_eq!(parse_statm_rss("12345 2560 800 4 0 900 0"), Some(2560 * proc_units().0));
        assert_eq!(parse_statm_rss("1"), None);
        assert_eq!(parse_statm_rss("a b c"), None);
        assert_eq!(parse_statm_rss(""), None);
    }

    #[test]
    fn stat_ticks_survive_spaces_and_parentheses_in_the_command_name() {
        let stat = "123 (my (weird) app) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0 20 0 3 0 100 1000 200";
        assert_eq!(parse_stat_ticks(stat), Some(300));
        assert_eq!(parse_stat_ticks("1 (a) S"), None);
        assert_eq!(parse_stat_ticks("no parens here"), None);
    }

    #[test]
    fn cpu_percent_is_ticks_per_elapsed_time_and_memory_converts_to_mb() {
        let mut s = Sampler::default();
        let t0 = Instant::now();
        assert_eq!(s.update(t0, 50 * 1024 * 1024, 1000).cpu_percent, 0.0, "no baseline yet");
        let u = s.update(t0 + Duration::from_secs(2), 64 * 1024 * 1024, 1000 + proc_units().1 / 2);
        assert!((u.cpu_percent - 25.0).abs() < 1e-6, "50 ticks at 100 Hz in 2 s = 0.5 s of 2 s: {u:?}");
        assert_eq!(u.rss_mb, 64.0);
        let idle = s.update(t0 + Duration::from_secs(3), 64 * 1024 * 1024, 1000 + proc_units().1 / 2);
        assert_eq!(idle.cpu_percent, 0.0);
        // a counter that went backwards (restart) never yields a negative or huge value
        assert_eq!(s.update(t0 + Duration::from_secs(4), 1, 5).cpu_percent, 0.0);
    }

    #[test]
    fn label_formats_memory_and_cpu() {
        assert_eq!(label(Usage { rss_mb: 45.4, cpu_percent: 0.34 }), "45 MiB · 0.3% CPU");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn polling_the_real_process_reports_plausible_values_and_respects_the_refresh_interval() {
        let mut s = Sampler::default();
        let t0 = Instant::now();
        let first = s.poll(t0).expect("/proc is readable on Linux");
        assert!(first.rss_mb > 1.0 && first.rss_mb < 100_000.0, "{first:?}");
        let again = s.poll(t0 + Duration::from_millis(10)).unwrap();
        assert_eq!(again, first, "within the interval the cached value is returned");
    }
}
