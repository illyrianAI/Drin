//! Deferred memory housekeeping: after heavy work, hand freed heap pages back to the OS once things go quiet.

use std::time::{Duration, Instant};

/// How long after the last heavy operation the trim runs (so a burst of work causes one trim, not many).
const QUIET_PERIOD: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    Idle,
    /// Nothing to do yet; check again after this long.
    WaitFor(Duration),
    TrimNow,
}

#[derive(Default)]
pub struct Housekeeping {
    due: Option<Instant>,
}

impl Housekeeping {
    /// Call every frame. `requested` is whether new heavy work was reported since the last call.
    pub fn poll(&mut self, now: Instant, requested: bool) -> Poll {
        if requested {
            self.due = Some(now + QUIET_PERIOD);
        }
        match self.due {
            Some(due) if now >= due => {
                self.due = None;
                Poll::TrimNow
            }
            Some(due) => Poll::WaitFor(due - now),
            None => Poll::Idle,
        }
    }

    /// Per-frame entry point: schedules repaints while waiting and returns `true` when a trim should run.
    pub fn tick(&mut self, ctx: &egui::Context) -> bool {
        match self.poll(Instant::now(), memtrim::take_requested()) {
            Poll::TrimNow => true,
            Poll::WaitFor(wait) => {
                ctx.request_repaint_after(wait);
                false
            }
            Poll::Idle => false,
        }
    }

    /// Hands freed heap pages back to the OS unless `DRIN_NO_TRIM` is set (`dev-tools`).
    pub fn trim_now() {
        // DRIN_NO_TRIM=1 disables the trim so its effect can be measured (developer aid).
        #[cfg(feature = "dev-tools")]
        if std::env::var_os("DRIN_NO_TRIM").is_some() {
            return;
        }
        memtrim::trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_once_after_a_quiet_period() {
        let _serial = perfkit::serial();
        let mut h = Housekeeping::default();
        let t0 = Instant::now();
        assert_eq!(h.poll(t0, false), Poll::Idle);
        assert_eq!(h.poll(t0, true), Poll::WaitFor(QUIET_PERIOD));
        assert_eq!(h.poll(t0 + Duration::from_millis(400), false), Poll::WaitFor(Duration::from_millis(600)));
        assert_eq!(h.poll(t0 + QUIET_PERIOD, false), Poll::TrimNow);
        assert_eq!(h.poll(t0 + QUIET_PERIOD * 2, false), Poll::Idle, "one request, one trim");
    }

    #[test]
    fn more_work_postpones_the_trim_so_bursts_cost_one() {
        let _serial = perfkit::serial();
        let mut h = Housekeeping::default();
        let t0 = Instant::now();
        h.poll(t0, true);
        assert_eq!(
            h.poll(t0 + Duration::from_millis(900), true),
            Poll::WaitFor(QUIET_PERIOD),
            "restarted the quiet period"
        );
        assert!(matches!(h.poll(t0 + Duration::from_millis(1500), false), Poll::WaitFor(_)));
        assert_eq!(h.poll(t0 + Duration::from_millis(1900), false), Poll::TrimNow);
    }
}
