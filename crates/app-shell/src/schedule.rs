//! Repaint scheduling: turns egui's "repaint after" requests into one wake-up time per window.

use std::time::{Duration, Instant};

/// A repaint delay this long means "never" (egui uses `Duration::MAX`).
const NEVER: Duration = Duration::from_secs(3600 * 24);

/// Earliest time a window must be painted again; `None` when nothing is pending.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Wake(Option<Instant>);

impl Wake {
    /// Registers a request to repaint `delay` from `now`, keeping the earliest.
    pub fn request(&mut self, now: Instant, delay: Duration) {
        if delay >= NEVER {
            return;
        }
        let at = now + delay;
        self.0 = Some(self.0.map_or(at, |old| old.min(at)));
    }

    /// True (and cleared) when the wake time has arrived.
    pub fn take_due(&mut self, now: Instant) -> bool {
        match self.0 {
            Some(at) if at <= now => {
                self.0 = None;
                true
            }
            _ => false,
        }
    }

    pub fn at(&self) -> Option<Instant> {
        self.0
    }
}

/// The earliest wake across several windows.
pub fn earliest(wakes: impl IntoIterator<Item = Wake>) -> Option<Instant> {
    wakes.into_iter().filter_map(|w| w.at()).min()
}

/// Shortest time between two frames caused by input (about 60 Hz): a mouse that reports at 1000 Hz must not
/// re-render the whole window a thousand times a second.
pub const MIN_FRAME: Duration = Duration::from_millis(16);

/// How long to hold back an input-triggered repaint so frames are at least `MIN_FRAME` apart.
pub fn pace(now: Instant, last_frame: Option<Instant>) -> Duration {
    last_frame.map_or(Duration::ZERO, |last| MIN_FRAME.saturating_sub(now.saturating_duration_since(last)))
}

/// A repaint delay no shorter than one frame spacing since the last frame: egui's own "repaint now" requests (hover
/// effects, tooltips, pointer animations) must not make a window render hundreds of frames per second while the
/// mouse moves. Longer delays are unchanged.
pub fn paced_delay(delay: Duration, now: Instant, last_frame: Option<Instant>) -> Duration {
    delay.max(pace(now, last_frame))
}

/// Frames with no input at all before an immediate-repaint request is considered a runaway loop.
const FREE_FRAMES: u32 = 30;
/// Minimum spacing between frames once a window is throttled (10 fps).
pub const THROTTLE: Duration = Duration::from_millis(100);

/// Safety net against repaint loops: after `FREE_FRAMES` consecutive frames without any input, requests for
/// an immediate repaint are delayed to `THROTTLE` until the next real input. Animations (short) and input
/// handling (resets it) are unaffected; a runaway loop costs a few percent of a core instead of a whole one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Governor {
    streak: u32,
    throttled: bool,
}

impl Governor {
    /// Real input (mouse, keyboard, resize, ...) arrived.
    pub fn input(&mut self) {
        *self = Self::default();
    }

    /// A frame finished; `had_input` says whether it processed any input events.
    pub fn frame_done(&mut self, had_input: bool) {
        if had_input {
            self.input();
        } else {
            self.streak += 1;
            self.throttled = self.streak > FREE_FRAMES;
        }
    }

    pub fn is_throttled(&self) -> bool {
        self.throttled
    }

    /// The repaint delay to actually use.
    pub fn adjust(&self, delay: Duration) -> Duration {
        if self.throttled && delay < THROTTLE {
            THROTTLE
        } else {
            delay
        }
    }
}

/// Quiet period after shrinking before dropping and recreating an oversized framebuffer surface.
#[allow(dead_code)]
pub const SURFACE_SHRINK_SETTLE: Duration = Duration::from_millis(350);
#[allow(dead_code)]
const MIN_SHRINK_SAVINGS: usize = 1024 * 1024;

/// Rounded SHM pool byte size `softbuffer` allocates per framebuffer (`w * h * 4` next power of two).
#[allow(dead_code)]
pub fn surface_pool_bytes(w: u32, h: u32) -> usize {
    (w as usize).saturating_mul(h as usize).saturating_mul(4).checked_next_power_of_two().unwrap_or(usize::MAX)
}

/// Debounces framebuffer compaction when a window shrinks from a larger size.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceShrink {
    peak_pool: usize,
    peak_raw: usize,
    due: Option<Instant>,
}

impl SurfaceShrink {
    /// Records the physical surface dimensions and arms compaction if the pool or raw footprint shrank significantly.
    #[allow(dead_code)]
    pub fn observe(&mut self, now: Instant, w: u32, h: u32) {
        let raw = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        let pool = surface_pool_bytes(w, h);
        if self.peak_pool == 0 {
            self.peak_pool = pool;
            self.peak_raw = raw;
            self.due = None;
            return;
        }
        if pool > self.peak_pool || raw > self.peak_raw {
            self.peak_pool = self.peak_pool.max(pool);
            self.peak_raw = self.peak_raw.max(raw);
            self.due = None;
            return;
        }
        let pool_shrank = pool < self.peak_pool;
        let raw_shrank = self.peak_raw.saturating_sub(raw) >= MIN_SHRINK_SAVINGS
            && raw.saturating_mul(4) <= self.peak_raw.saturating_mul(3);
        self.due = (pool_shrank || raw_shrank).then_some(now + SURFACE_SHRINK_SETTLE);
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.due
    }

    /// True (and clears the deadline) once `SURFACE_SHRINK_SETTLE` has elapsed without growing back.
    pub fn take_due(&mut self, now: Instant) -> bool {
        match self.due {
            Some(at) if at <= now => {
                self.due = None;
                true
            }
            _ => false,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_earliest_request_and_ignores_never() {
        let now = Instant::now();
        let mut w = Wake::default();
        assert_eq!(w.at(), None);
        w.request(now, Duration::MAX);
        assert_eq!(w.at(), None, "Duration::MAX means no repaint");
        w.request(now, Duration::from_millis(500));
        w.request(now, Duration::from_millis(100));
        w.request(now, Duration::from_millis(900));
        assert_eq!(w.at(), Some(now + Duration::from_millis(100)));
    }

    #[test]
    fn take_due_fires_once_when_time_has_come() {
        let now = Instant::now();
        let mut w = Wake::default();
        w.request(now, Duration::from_millis(50));
        assert!(!w.take_due(now));
        assert!(w.take_due(now + Duration::from_millis(50)));
        assert!(!w.take_due(now + Duration::from_secs(10)), "cleared after firing");
    }

    #[test]
    fn earliest_across_windows() {
        let now = Instant::now();
        let (mut a, mut b) = (Wake::default(), Wake::default());
        a.request(now, Duration::from_secs(2));
        b.request(now, Duration::from_secs(1));
        assert_eq!(earliest([a, b, Wake::default()]), Some(now + Duration::from_secs(1)));
        assert_eq!(earliest([Wake::default()]), None);
    }

    #[test]
    fn a_runaway_loop_is_throttled_after_thirty_inputless_frames_and_input_releases_it() {
        let mut g = Governor::default();
        for _ in 0..FREE_FRAMES {
            g.frame_done(false);
            assert_eq!(g.adjust(Duration::ZERO), Duration::ZERO, "short animations are not slowed");
        }
        g.frame_done(false);
        assert!(g.is_throttled());
        assert_eq!(g.adjust(Duration::ZERO), THROTTLE);
        assert_eq!(g.adjust(Duration::from_millis(5)), THROTTLE);
        assert_eq!(g.adjust(Duration::from_secs(1)), Duration::from_secs(1), "long delays are left alone");
        g.input();
        assert!(!g.is_throttled() && g.adjust(Duration::ZERO) == Duration::ZERO);
    }

    #[test]
    fn a_frame_with_input_resets_the_streak() {
        let mut g = Governor::default();
        for _ in 0..FREE_FRAMES {
            g.frame_done(false);
        }
        g.frame_done(true);
        for _ in 0..FREE_FRAMES {
            g.frame_done(false);
        }
        assert!(!g.is_throttled(), "the streak restarted at the input frame");
    }

    #[test]
    fn every_repaint_source_is_held_to_the_frame_spacing() {
        let t0 = Instant::now();
        let at = t0 + Duration::from_millis(4);
        assert_eq!(paced_delay(Duration::ZERO, at, Some(t0)), MIN_FRAME - Duration::from_millis(4));
        assert_eq!(paced_delay(Duration::ZERO, at, None), Duration::ZERO, "the first frame is immediate");
        assert_eq!(paced_delay(Duration::from_secs(2), at, Some(t0)), Duration::from_secs(2), "long delays are kept");
        // 1000 immediate requests in 100 ms of simulated time yield at most one wake per frame spacing.
        let (mut wake, mut last, mut frames) = (Wake::default(), Some(t0), 0);
        for ms in 0..100u64 {
            let now = t0 + Duration::from_millis(ms);
            wake.request(now, paced_delay(Duration::ZERO, now, last));
            if wake.take_due(now) {
                frames += 1;
                last = Some(now);
            }
        }
        assert!(frames <= 100 / 16 + 1, "{frames} frames in 100 ms");
    }

    #[test]
    fn input_repaints_are_spaced_at_least_one_frame_apart() {
        let t0 = Instant::now();
        assert_eq!(pace(t0, None), Duration::ZERO, "the first frame is never delayed");
        assert_eq!(pace(t0 + Duration::from_millis(100), Some(t0)), Duration::ZERO);
        assert_eq!(pace(t0 + Duration::from_millis(4), Some(t0)), MIN_FRAME - Duration::from_millis(4));
        assert_eq!(pace(t0, Some(t0)), MIN_FRAME);
        assert_eq!(pace(t0, Some(t0 + Duration::from_secs(1))), MIN_FRAME, "a clock that went backwards still paces");
        let mut wake = Wake::default();
        let now = t0 + Duration::from_millis(10);
        wake.request(now, pace(now, Some(t0)));
        assert!(!wake.take_due(t0 + Duration::from_millis(15)) && wake.take_due(t0 + Duration::from_millis(16)));
    }

    #[test]
    fn surface_shrink_arms_after_large_shrink_debounces_drags_and_cancels_on_regrow() {
        let t0 = Instant::now();
        let mut s = SurfaceShrink::default();
        s.observe(t0, 800, 800);
        assert_eq!(s.deadline(), None);

        // Grow to fullscreen (1920x1080) then shrink back to 800x800: pool drops from 16 MiB to 4 MiB.
        s.observe(t0 + Duration::from_millis(10), 1920, 1080);
        assert_eq!(s.deadline(), None);
        let t1 = t0 + Duration::from_millis(20);
        s.observe(t1, 800, 800);
        assert_eq!(s.deadline(), Some(t1 + SURFACE_SHRINK_SETTLE));
        assert!(!s.take_due(t1 + Duration::from_millis(100)));

        // Re-arms while dragging smaller instead of firing early.
        let t2 = t1 + Duration::from_millis(200);
        s.observe(t2, 700, 700);
        assert_eq!(s.deadline(), Some(t2 + SURFACE_SHRINK_SETTLE));
        assert!(!s.take_due(t1 + SURFACE_SHRINK_SETTLE));
        assert!(s.take_due(t2 + SURFACE_SHRINK_SETTLE));
        assert!(!s.take_due(t2 + SURFACE_SHRINK_SETTLE), "cleared after firing");

        // Growing back up cancels a pending shrink.
        let mut regrow = SurfaceShrink::default();
        regrow.observe(t0, 1920, 1080);
        regrow.observe(t1, 800, 800);
        assert!(regrow.deadline().is_some());
        regrow.observe(t2, 1920, 1080);
        assert_eq!(regrow.deadline(), None);

        // Minor resize within the same pool bucket and <25% raw savings does not trigger compaction.
        let mut minor = SurfaceShrink::default();
        minor.observe(t0, 800, 800);
        minor.observe(t1, 780, 780);
        assert_eq!(minor.deadline(), None);
    }

    #[test]
    fn surface_shrink_handles_rapid_churn_raw_savings_reset_and_pool_bounds() {
        let t0 = Instant::now();
        let mut s = SurfaceShrink::default();
        s.observe(t0, 1920, 1080);

        // Rapid alternating shrink/grow churn below peak resets the settle timer and cancels on regrow.
        for step in 1..=10u64 {
            let now = t0 + Duration::from_millis(step * 50);
            if step % 2 == 1 {
                s.observe(now, 800, 600);
                assert_eq!(s.deadline(), Some(now + SURFACE_SHRINK_SETTLE));
            } else {
                s.observe(now, 2560, 1440);
                assert_eq!(s.deadline(), None, "growing to a new peak must cancel pending compaction");
            }
        }
        // Final shrink from the new 2560x1440 peak settles after SURFACE_SHRINK_SETTLE.
        let settled_at = t0 + Duration::from_millis(600);
        s.observe(settled_at, 900, 700);
        assert!(!s.take_due(settled_at + SURFACE_SHRINK_SETTLE - Duration::from_millis(1)));
        assert!(s.take_due(settled_at + SURFACE_SHRINK_SETTLE));

        // Raw-bytes shrink (>= 1 MiB and <= 75% of peak) arms compaction even within the same pool bucket.
        let mut raw_only = SurfaceShrink::default();
        raw_only.observe(t0, 1400, 1400); // 7.84 MB raw -> 8 MiB pool
        raw_only.observe(t0 + Duration::from_millis(10), 1200, 1200); // 5.76 MB raw -> 8 MiB pool
        assert_eq!(surface_pool_bytes(1400, 1400), surface_pool_bytes(1200, 1200));
        assert!(raw_only.deadline().is_some(), "significant raw savings within same pool bucket must arm");

        // Reset forgets both peak and deadline so the next observe becomes the fresh baseline.
        raw_only.reset();
        assert_eq!(raw_only.deadline(), None);
        raw_only.observe(t0 + Duration::from_millis(20), 600, 600);
        assert_eq!(raw_only.deadline(), None);

        // Zero and overflowing dimensions never panic.
        assert_eq!(surface_pool_bytes(0, 0), 1);
        assert_eq!(surface_pool_bytes(u32::MAX, u32::MAX), usize::MAX);
    }

    #[test]
    fn governor_handles_rapid_focus_resize_zoom_churn_and_resets_cleanly() {
        let mut g = Governor::default();
        // Alternating real input (focus/resize/zoom) and bursts of up to FREE_FRAMES never throttle.
        for _ in 0..10 {
            g.input();
            for _ in 0..FREE_FRAMES {
                g.frame_done(false);
                assert!(!g.is_throttled());
            }
            g.frame_done(true);
            assert!(!g.is_throttled());
        }

        // Sustained runaway loop stays throttled across hundreds of frames.
        for _ in 0..(FREE_FRAMES + 200) {
            g.frame_done(false);
        }
        assert!(g.is_throttled());
        assert_eq!(g.adjust(THROTTLE), THROTTLE);
        assert_eq!(g.adjust(THROTTLE - Duration::from_millis(1)), THROTTLE);
        assert_eq!(g.adjust(THROTTLE + Duration::from_millis(1)), THROTTLE + Duration::from_millis(1));

        // Explicit input resets the streak completely (full FREE_FRAMES grace again).
        g.input();
        assert!(!g.is_throttled());
        for _ in 0..FREE_FRAMES {
            g.frame_done(false);
            assert!(!g.is_throttled());
        }
        g.frame_done(false);
        assert!(g.is_throttled());

        // Wake ignores NEVER and accepts just below NEVER.
        let now = Instant::now();
        let mut w = Wake::default();
        w.request(now, NEVER);
        assert_eq!(w.at(), None);
        w.request(now, NEVER - Duration::from_nanos(1));
        assert_eq!(w.at(), Some(now + NEVER - Duration::from_nanos(1)));
        assert_eq!(earliest(std::iter::empty()), None);
    }
}
