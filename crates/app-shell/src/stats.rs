//! Developer aid: `DRIN_FRAME_STATS=1` prints average and worst frame time every couple of seconds.

use std::time::{Duration, Instant};

const REPORT_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub struct FrameStats {
    enabled: bool,
    since: Instant,
    frames: u32,
    total: Duration,
    worst: Duration,
    /// Input events seen per kind (`PointerMoved`, `Key`, …) during this window: shows what keeps a window awake.
    events: std::collections::BTreeMap<String, u32>,
}

/// What one reporting window measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub frames: u32,
    pub avg_ms: f64,
    pub worst_ms: f64,
    /// `kind=count` for the most frequent event kinds, e.g. `PointerMoved=880 Key=2`.
    pub events: String,
}

impl FrameStats {
    pub fn from_env(now: Instant) -> Self {
        Self::new(cfg!(feature = "dev-tools") && std::env::var_os("DRIN_FRAME_STATS").is_some(), now)
    }

    pub fn new(enabled: bool, now: Instant) -> Self {
        Self {
            enabled,
            since: now,
            frames: 0,
            total: Duration::ZERO,
            worst: Duration::ZERO,
            events: Default::default(),
        }
    }

    /// Counts the kinds of the input events of one frame (the variant name of each `egui::Event`).
    pub fn note_events(&mut self, events: &[egui::Event]) {
        if !self.enabled {
            return;
        }
        for e in events {
            let text = format!("{e:?}");
            let kind: String = text.chars().take_while(|c| c.is_alphanumeric()).collect();
            *self.events.entry(kind).or_insert(0) += 1;
        }
    }

    /// Records one frame; returns a report when the window is over (and starts a new one).
    pub fn record(&mut self, now: Instant, took: Duration) -> Option<Report> {
        if !self.enabled {
            return None;
        }
        self.frames += 1;
        self.total += took;
        self.worst = self.worst.max(took);
        if now.duration_since(self.since) < REPORT_EVERY {
            return None;
        }
        let report = Report {
            frames: self.frames,
            avg_ms: self.total.as_secs_f64() * 1000.0 / f64::from(self.frames),
            worst_ms: self.worst.as_secs_f64() * 1000.0,
            events: {
                let mut top: Vec<_> = self.events.iter().collect();
                top.sort_by(|a, b| b.1.cmp(a.1));
                top.iter().take(5).map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(" ")
            },
        };
        *self = Self::new(true, now);
        Some(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_never_reports() {
        let t0 = Instant::now();
        let mut s = FrameStats::new(false, t0);
        assert_eq!(s.record(t0 + Duration::from_secs(60), Duration::from_millis(5)), None);
    }

    #[test]
    fn event_kinds_are_tallied_and_reported_most_frequent_first() {
        let t0 = Instant::now();
        let mut s = FrameStats::new(true, t0);
        s.note_events(&[egui::Event::PointerGone, egui::Event::WindowFocused(true), egui::Event::PointerGone]);
        let r = s.record(t0 + Duration::from_secs(3), Duration::from_millis(1)).unwrap();
        assert_eq!(r.events, "PointerGone=2 WindowFocused=1");
        let mut off = FrameStats::new(false, t0);
        off.note_events(&[egui::Event::PointerGone]);
        assert!(off.events.is_empty());
    }

    #[test]
    fn reports_average_and_worst_once_per_window_then_restarts() {
        let t0 = Instant::now();
        let mut s = FrameStats::new(true, t0);
        assert_eq!(s.record(t0 + Duration::from_millis(500), Duration::from_millis(2)), None);
        assert_eq!(s.record(t0 + Duration::from_millis(1000), Duration::from_millis(6)), None);
        let r = s.record(t0 + Duration::from_secs(2), Duration::from_millis(4)).unwrap();
        assert_eq!(r.frames, 3);
        assert!((r.avg_ms - 4.0).abs() < 1e-9 && (r.worst_ms - 6.0).abs() < 1e-9, "{r:?}");
        assert_eq!(s.record(t0 + Duration::from_millis(2100), Duration::from_millis(1)), None, "a new window started");
    }
}
