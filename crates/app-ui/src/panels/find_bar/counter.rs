//! Latest-request live counts. Obsolete jobs keep their slot until they finish.

use super::{Count, Tab, COUNT_CAP};
use editor_core::{MatchCount, Searcher};
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::Duration,
};

const RECOUNT_DEBOUNCE: Duration = Duration::from_millis(200);
const WORKER_POLL: Duration = Duration::from_millis(250);

pub(super) type Key = (u64, u64, u64, Option<Range<usize>>);

struct Job {
    key: Key,
    result: Receiver<MatchCount>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Counter {
    finished: Option<(Key, Count)>,
    running: Option<Job>,
}

impl Counter {
    pub(super) fn invalidate(&mut self, key: Option<&Key>) {
        if let Some(job) = &self.running {
            if Some(&job.key) != key {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self.finished.as_ref().is_some_and(|(finished, _)| Some(finished) != key) {
            self.finished = None;
        }
        self.receive();
    }

    fn receive(&mut self) {
        let Some(job) = &self.running else { return };
        match job.result.try_recv() {
            Ok(result) => {
                if !job.cancel.load(Ordering::Relaxed) {
                    self.finished = Some((job.key.clone(), Count::Known(result)));
                }
            }
            Err(TryRecvError::Disconnected) => {
                if !job.cancel.load(Ordering::Relaxed) {
                    self.finished = Some((job.key.clone(), Count::Idle));
                }
            }
            Err(TryRecvError::Empty) => return,
        }
        self.running = None;
    }

    pub(super) fn refresh(&mut self, key: Key, tab: &Tab, searcher: &Searcher, ctx: &egui::Context) -> Count {
        if let Some((_, finished)) = self.finished {
            return finished;
        }
        let scope = key.3.clone().unwrap_or_else(|| 0..tab.doc.buffer().len());
        if !tab.is_large() {
            let count =
                Count::Known(searcher.count_in_range(tab.doc.buffer(), scope, COUNT_CAP, &AtomicBool::new(false)));
            self.finished = Some((key, count));
            return count;
        }
        let wait = RECOUNT_DEBOUNCE.saturating_sub(tab.idle_for());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return Count::Counting;
        }
        if self.running.is_none() && !self.start(key, scope, tab, searcher, ctx) {
            self.finished = Some(((0, 0, 0, None), Count::Idle));
            return Count::Idle;
        }
        ctx.request_repaint_after(WORKER_POLL);
        Count::Counting
    }

    fn start(&mut self, key: Key, scope: Range<usize>, tab: &Tab, searcher: &Searcher, ctx: &egui::Context) -> bool {
        let (send, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let (snapshot, searcher, flag, ctx) = (tab.doc.buffer().clone(), searcher.clone(), cancel.clone(), ctx.clone());
        let result_thread = std::thread::Builder::new().name("drin-find-count".into()).spawn(move || {
            let count = searcher.count_in_range(&snapshot, scope, COUNT_CAP, &flag);
            drop(snapshot);
            drop(searcher);
            let _ = send.send(count);
            ctx.request_repaint();
        });
        if result_thread.is_err() {
            return false;
        }
        self.running = Some(Job { key, result, cancel });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn superseded_jobs_keep_the_slot_until_they_return_and_cannot_publish_counts() {
        let (send, result) = mpsc::sync_channel(1);
        let key = (1, 1, 1, None);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut counter = Counter { finished: None, running: Some(Job { key, result, cancel: cancel.clone() }) };
        counter.invalidate(Some(&(1, 1, 2, None)));
        assert!(cancel.load(Ordering::Relaxed));
        assert!(counter.running.is_some());
        send.send(MatchCount { count: 17, capped: false }).unwrap();
        counter.invalidate(Some(&(1, 1, 2, None)));
        assert!(counter.running.is_none());
        assert!(counter.finished.is_none());
    }

    #[test]
    fn dropping_the_counter_cancels_a_worker_with_an_active_snapshot() {
        let (_send, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let counter =
            Counter { finished: None, running: Some(Job { key: (1, 1, 1, None), result, cancel: cancel.clone() }) };
        drop(counter);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
