//! Keeps the crash-recovery journal in step with the open windows.

mod snapshot;
use crate::window::EditorWindow;
use app_io::recovery::{Entry, Recovery, MAX_ENTRY_BYTES};
use snapshot::{estimated_bytes, Anchor, Snapshot, Status};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Trailing-edge typing pause before journaling a dirty buffer.
const IDLE_DEBOUNCE: Duration = Duration::from_secs(2);
/// Longer trailing-edge pause for large buffers (`> LARGE_CAP_THRESHOLD`) to cut SSD/flash write wear.
const IDLE_DEBOUNCE_LARGE: Duration = Duration::from_secs(8);
/// Hard ceiling while continuously typing in buffers up to `LARGE_CAP_THRESHOLD`.
const MAX_UNFLUSHED_SMALL: Duration = Duration::from_secs(15);
/// Hard ceiling while continuously typing in buffers larger than `LARGE_CAP_THRESHOLD`.
const MAX_UNFLUSHED_LARGE: Duration = Duration::from_secs(30);
const LARGE_CAP_THRESHOLD: usize = 1024 * 1024;
/// Backoff after a failed write or worker spawn to prevent hot retry loops.
const RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_BATCH_BYTES: usize = 128 * 1024 * 1024;
const MAX_BATCH_ENTRIES: usize = 128;
type Key = u64;
type WriteResults = Vec<(Key, u64, Status)>;

pub struct Journal {
    store: Option<Arc<Recovery>>,
    worker: Option<JoinHandle<WriteResults>>,
    anchor: Arc<Anchor>,
    /// Revision last written per entry id, so unchanged buffers are not rewritten.
    written: HashMap<Key, u64>,
    /// Revisions that cannot be encoded within the limits. Retry only after a new edit.
    blocked: HashMap<Key, u64>,
    /// When each unflushed dirty tab first became dirty/unflushed (drives the 15 s / 30 s hard cap).
    first_unflushed: HashMap<Key, Instant>,
    /// Next allowed retry instant after a write or worker-spawn failure.
    retry_after: Option<Instant>,
    /// Entries left by a crashed run. They stay on disk until the tabs restored from them have been journaled again,
    /// so a second crash right after startup does not lose them.
    pending: HashMap<String, Option<Key>>,
    /// Per-run generation strictly above any recovered entry id so a restarted process whose
    /// `NEXT_UID` reset to `1` never collides with a prior process's on-disk recovery filenames.
    run_gen: u64,
    pub recovery_deferred: bool,
}

fn entry_id_for(run_gen: u64, tab_uid: u64) -> String {
    if run_gen == 0 {
        format!("t{tab_uid}")
    } else {
        format!("r{run_gen}t{tab_uid}")
    }
}

fn parse_run_gen(id: &str) -> u64 {
    id.strip_prefix('r').and_then(|rest| rest.split_once('t')).and_then(|(g, _)| g.parse().ok()).unwrap_or(0)
}

fn max_age(len: usize) -> Duration {
    if len > LARGE_CAP_THRESHOLD {
        MAX_UNFLUSHED_LARGE
    } else {
        MAX_UNFLUSHED_SMALL
    }
}

impl Journal {
    pub fn new(store: Option<Recovery>) -> Self {
        Self {
            store: store.map(Arc::new),
            worker: None,
            anchor: Arc::default(),
            written: HashMap::new(),
            blocked: HashMap::new(),
            first_unflushed: HashMap::new(),
            retry_after: None,
            pending: HashMap::new(),
            run_gen: 0,
            recovery_deferred: false,
        }
    }

    fn entry_id(&self, tab_uid: u64) -> String {
        entry_id_for(self.run_gen, tab_uid)
    }

    pub(crate) fn release_anchor(&self) {
        self.anchor.retain(|_| false);
    }

    // A disabled codec or exhausted admission budget is not user consent to discard recovery.
    pub(crate) fn restored(&mut self, id: &str, uid: Key) {
        if let Some(key) = self.pending.get_mut(id) {
            *key = Some(uid);
        }
    }

    pub(crate) fn defer(&mut self, id: &str) {
        self.pending.remove(id);
        self.recovery_deferred = true;
    }

    pub fn from_default_location() -> Self {
        Self::new(Recovery::default_location().ok())
    }

    /// Entries left by a previous run (a crash). They are *not* deleted yet: see `pending`.
    pub fn recovered(&mut self) -> Vec<Entry> {
        let Some(store) = &self.store else { return Vec::new() };
        let (entries, deferred) = store.list_limited();
        self.recovery_deferred = deferred;
        if !entries.is_empty() {
            let max_gen = entries.iter().map(|e| parse_run_gen(&e.id)).max().unwrap_or(0);
            self.run_gen = self.run_gen.max(max_gen.saturating_add(1));
        }
        self.pending = entries.iter().map(|e| (e.id.clone(), None)).collect();
        entries
    }

    /// Writes changed dirty buffers and removes entries for buffers that are saved or gone.
    /// Uses trailing-edge debounce (`2 s` after `tab.last_edit()`) with a hard max-unflushed cap
    /// (`15 s` for `<= 1 MiB`, `30 s` for `> 1 MiB`), returning the exact next deadline so idle CPU stays 0%.
    pub fn tick(&mut self, now: Instant, windows: &[EditorWindow]) -> Option<Duration> {
        if self.worker.as_ref().is_some_and(|worker| worker.is_finished()) {
            self.finish_worker(now);
            self.cleanup(windows);
        }
        if self.worker.is_some() {
            return Some(Duration::from_millis(100));
        }
        self.store.as_ref()?;
        if self.retry_after.is_some_and(|until| now >= until) {
            self.retry_after = None;
        }
        if !self.needs_sync(windows) {
            self.retry_after = None;
            self.first_unflushed.clear();
            return None;
        }
        let (due_any, next_deadline) = self.scan_unflushed(now, windows);
        if due_any {
            if let Some(until) = self.retry_after.filter(|&until| until > now) {
                return Some(until.saturating_duration_since(now));
            }
            self.start_worker(now, windows);
            if self.worker.is_some() {
                return Some(Duration::from_millis(100));
            }
            if !self.needs_sync(windows) {
                self.first_unflushed.clear();
                return None;
            }
            let (still_due, next) = self.scan_unflushed(now, windows);
            if still_due {
                return self.retry_after.map(|until| until.saturating_duration_since(now));
            }
            return next.map(|deadline| deadline.saturating_duration_since(now));
        }
        if next_deadline.is_none() {
            // Only stale entries / pending cleanup remain (no unflushed dirty tabs).
            self.cleanup(windows);
            return None;
        }
        next_deadline.map(|deadline| deadline.saturating_duration_since(now))
    }

    fn tab_is_unflushed(&self, tab: &crate::tab::Tab) -> bool {
        tab.is_dirty()
            && self.written.get(&tab.uid) != Some(&tab.revision)
            && self.blocked.get(&tab.uid) != Some(&tab.revision)
    }

    fn tab_deadline(tab: &crate::tab::Tab, first: Instant) -> Instant {
        let bytes = estimated_bytes(tab);
        let debounce = if bytes > LARGE_CAP_THRESHOLD { IDLE_DEBOUNCE_LARGE } else { IDLE_DEBOUNCE };
        let pause = tab.last_edit() + debounce;
        let cap = first + max_age(bytes);
        pause.min(cap)
    }

    /// Updates `first_unflushed` for currently unflushed dirty tabs and returns `(any_due, earliest_future_deadline)`.
    fn scan_unflushed(&mut self, now: Instant, windows: &[EditorWindow]) -> (bool, Option<Instant>) {
        let mut active_unflushed = HashSet::new();
        let mut due_any = false;
        let mut earliest: Option<Instant> = None;
        for w in windows {
            for tab in &w.tabs {
                if !self.tab_is_unflushed(tab) {
                    continue;
                }
                active_unflushed.insert(tab.uid);
                let first = *self.first_unflushed.entry(tab.uid).or_insert_with(|| tab.last_edit().min(now));
                let deadline = Self::tab_deadline(tab, first);
                if now >= deadline {
                    due_any = true;
                } else {
                    earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
                }
            }
        }
        self.first_unflushed.retain(|uid, _| active_unflushed.contains(uid));
        (due_any, earliest)
    }

    fn needs_sync(&self, windows: &[EditorWindow]) -> bool {
        if self.store.is_none() {
            return false;
        }
        // An unchanged blocked tab cannot retire its old entry yet. Do not
        // re-scan or schedule another write for it until its revision changes.
        if self.pending.values().any(|key| key.is_none_or(|uid| !self.blocked.contains_key(&uid))) {
            return true;
        }
        let mut written_hits = 0usize;
        let mut blocked_hits = 0usize;
        for w in windows {
            for tab in w.tabs.iter().filter(|t| t.is_dirty()) {
                if self.written.get(&tab.uid) == Some(&tab.revision) {
                    written_hits += 1;
                } else if self.blocked.get(&tab.uid) == Some(&tab.revision) {
                    written_hits += usize::from(self.written.contains_key(&tab.uid));
                    blocked_hits += 1;
                } else {
                    return true;
                }
            }
        }
        written_hits != self.written.len() || blocked_hits != self.blocked.len()
    }

    pub fn unavailable(&self) -> bool {
        self.store.is_none() || !self.blocked.is_empty() || self.retry_after.is_some()
    }

    fn record_status(&mut self, key: Key, revision: u64, status: Status, now: Instant) {
        match status {
            Status::Saved => {
                self.written.insert(key, revision);
                self.blocked.remove(&key);
            }
            Status::Blocked => {
                // Keep an earlier good record until the user saves or closes the tab.
                self.blocked.insert(key, revision);
            }
            Status::Retry => {
                self.retry_after = Some(now + RETRY_DELAY);
                return;
            }
        }
        self.first_unflushed.remove(&key);
    }

    fn admitted_size(&mut self, tab: &crate::tab::Tab, now: Instant) -> Option<usize> {
        let len = estimated_bytes(tab);
        if len > MAX_BATCH_BYTES || (tab.native_doc.is_none() && len > MAX_ENTRY_BYTES) {
            self.record_status(tab.uid, tab.revision, Status::Blocked, now);
            return None;
        }
        self.blocked.remove(&tab.uid);
        Some(len)
    }

    fn start_worker(&mut self, now: Instant, windows: &[EditorWindow]) {
        let Some(store) = self.store.clone() else { return };
        let mut batch = Vec::new();
        let mut remaining = MAX_BATCH_BYTES;
        for window in windows {
            for tab in &window.tabs {
                if !self.tab_is_unflushed(tab) {
                    continue;
                }
                let key = tab.uid;
                let first = *self.first_unflushed.entry(key).or_insert_with(|| tab.last_edit().min(now));
                if now < Self::tab_deadline(tab, first) {
                    continue;
                }
                let Some(len) = self.admitted_size(tab, now) else { continue };
                if len > remaining || batch.len() >= MAX_BATCH_ENTRIES {
                    continue;
                }
                remaining -= len;
                batch.push((key, tab.revision, Snapshot::capture(tab)));
            }
        }
        if batch.is_empty() {
            self.cleanup(windows);
            return;
        }
        let anchor = Arc::clone(&self.anchor);
        let run_gen = self.run_gen;
        match std::thread::Builder::new().name("drin-journal".into()).spawn(move || {
            batch
                .into_iter()
                .map(|(key, revision, doc)| {
                    let id = entry_id_for(run_gen, key);
                    let ok = doc.write(&store, key, &id, &anchor);
                    (key, revision, ok)
                })
                .collect()
        }) {
            Ok(worker) => self.worker = Some(worker),
            Err(_) => {
                self.retry_after = Some(now + RETRY_DELAY);
            }
        }
    }

    fn finish_worker(&mut self, now: Instant) {
        if let Some(worker) = self.worker.take() {
            match worker.join() {
                Ok(results) => {
                    for (key, revision, status) in results {
                        self.record_status(key, revision, status, now);
                    }
                }
                Err(_) => self.retry_after = Some(now + RETRY_DELAY),
            }
        }
    }

    pub fn sync(&mut self, windows: &[EditorWindow]) {
        let now = Instant::now();
        self.finish_worker(now);
        let Some(store) = self.store.clone() else { return };
        self.retry_after = None;
        for w in windows {
            for tab in &w.tabs {
                if !self.tab_is_unflushed(tab) || self.admitted_size(tab, now).is_none() {
                    continue;
                }
                let id = self.entry_id(tab.uid);
                let status = Snapshot::capture(tab).write(&store, tab.uid, &id, &self.anchor);
                self.record_status(tab.uid, tab.revision, status, now);
            }
        }
        self.cleanup(windows);
    }

    fn cleanup(&mut self, windows: &[EditorWindow]) {
        let Some(store) = &self.store else { return };
        let mut live_revs = HashMap::new();
        let mut all_writable_journaled = true;
        for window in windows {
            for tab in window.tabs.iter().filter(|tab| tab.is_dirty()) {
                let key = tab.uid;
                live_revs.insert(key, tab.revision);
                all_writable_journaled &= self.written.get(&key) == Some(&tab.revision);
            }
        }
        self.anchor.retain(|key| live_revs.contains_key(&key));
        self.blocked.retain(|&tab, &mut rev| live_revs.get(&tab) == Some(&rev));
        self.first_unflushed.retain(|&tab, _| live_revs.contains_key(&tab));
        if all_writable_journaled {
            self.retry_after = None;
        }
        let run_gen = self.run_gen;
        let written = &self.written;
        self.pending.retain(|id, key| {
            let safe = match *key {
                Some(uid) => live_revs.get(&uid).is_none_or(|rev| written.get(&uid) == Some(rev)),
                None => all_writable_journaled,
            };
            if safe && !written.keys().any(|&tab| entry_id_for(run_gen, tab) == *id) {
                store.discard(id);
            }
            !safe
        });
        self.written.retain(|&tab, _| {
            let id = entry_id_for(run_gen, tab);
            if live_revs.contains_key(&tab) || self.pending.contains_key(&id) {
                true
            } else {
                store.discard(&id);
                false
            }
        });
    }

    /// A clean exit leaves nothing to recover.
    pub fn clear(&mut self) {
        self.finish_worker(Instant::now());
        if let Some(store) = &self.store {
            let run_gen = self.run_gen;
            for &tab in self.written.keys() {
                let id = entry_id_for(run_gen, tab);
                if !self.pending.contains_key(&id) {
                    store.discard(&id);
                }
            }
            for (id, _) in self.pending.drain() {
                store.discard(&id);
            }
        }
        self.release_anchor();
        self.written.clear();
        self.blocked.clear();
        self.first_unflushed.clear();
        self.retry_after = None;
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_shell::WindowSpec;
    use editor_core::{LineEnding, TextEncoding};

    fn window_with(text: &str) -> EditorWindow {
        let mut w = EditorWindow::new(1, true, WindowSpec::new("t", "a", [800.0, 600.0]));
        w.tabs[0].replace_text(text);
        w
    }

    fn journal() -> (tempfile::TempDir, Journal) {
        let d = tempfile::tempdir().unwrap();
        let j = Journal::new(Some(Recovery::at(d.path().join("rec"))));
        (d, j)
    }

    #[test]
    fn dirty_buffers_are_written_recovered_and_dropped_once_nothing_needs_them() {
        let _serial = perfkit::serial();
        let (_d, mut j) = journal();
        let w = [window_with("unsaved words")];
        j.sync(&w);
        let mut after_crash = Journal::new(Some(Recovery::at(_d.path().join("rec"))));
        let got = after_crash.recovered();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bytes, b"unsaved words");
        assert_eq!(after_crash.recovered().len(), 1, "reading them does not consume them");
        after_crash.sync(&[]); // nothing dirty to re-journal: the entries are no longer needed
        assert!(Recovery::at(_d.path().join("rec")).list().is_empty());
    }

    #[test]
    fn saved_or_closed_buffers_are_removed_from_the_journal() {
        let _serial = perfkit::serial();
        let (d, mut j) = journal();
        let mut w = [window_with("x")];
        j.sync(&w);
        assert_eq!(Recovery::at(d.path().join("rec")).list().len(), 1);
        w[0].tabs[0].doc.mark_saved();
        j.sync(&w);
        assert!(Recovery::at(d.path().join("rec")).list().is_empty());
    }

    #[test]
    fn unchanged_buffers_are_not_rewritten_and_changed_ones_are() {
        let _serial = perfkit::serial();
        let (d, mut j) = journal();
        let mut w = [window_with("one")];
        j.sync(&w);
        let file = std::fs::read_dir(d.path().join("rec")).unwrap().next().unwrap().unwrap().path();
        std::fs::write(&file, b"tampered").unwrap();
        j.sync(&w); // same revision: not rewritten
        assert_eq!(std::fs::read(&file).unwrap(), b"tampered");
        w[0].tabs[0].replace_text("two");
        j.sync(&w);
        assert_eq!(Recovery::at(d.path().join("rec")).list()[0].bytes, b"two");
    }

    #[test]
    fn ticks_are_rate_limited_and_clear_empties_the_journal() {
        let _serial = perfkit::serial();
        let (d, mut j) = journal();
        let mut w = [window_with("t")];
        let now = Instant::now();
        w[0].tabs[0].set_last_edit_for_test(now);
        assert_eq!(j.tick(now, &w), Some(IDLE_DEBOUNCE));
        assert!(Recovery::at(d.path().join("rec")).list().is_empty(), "too soon after edit");
        assert!(j.tick(now + IDLE_DEBOUNCE, &w).is_some());
        j.finish_worker(now + IDLE_DEBOUNCE);
        assert!(j.tick(now + IDLE_DEBOUNCE, &w).is_none(), "a current journal needs no extra wakeup");
        assert_eq!(Recovery::at(d.path().join("rec")).list().len(), 1);
        j.clear();
        assert!(Recovery::at(d.path().join("rec")).list().is_empty());
    }

    #[test]
    fn trailing_edge_debounce_deduplicates_burst_after_idle_and_flushes_after_pause() {
        let _serial = perfkit::serial();
        let (d, mut j) = journal();
        let mut w = [window_with("")];
        w[0].tabs[0].doc.mark_saved();
        // Idle for 20 s before typing a burst: first keystroke must NOT trigger a leading-edge write.
        let t0 = Instant::now() + Duration::from_secs(20);
        assert_eq!(j.tick(t0, &w), None);

        w[0].tabs[0].replace_text("h");
        w[0].tabs[0].set_last_edit_for_test(t0);
        assert_eq!(j.tick(t0, &w), Some(IDLE_DEBOUNCE));
        assert!(Recovery::at(d.path().join("rec")).list().is_empty(), "no leading-edge write on first keystroke");

        // Typing every 1 s keeps pushing the 2 s trailing deadline out without writing yet.
        for (i, text) in ["he", "hel", "hell", "hello"].into_iter().enumerate() {
            let t = t0 + Duration::from_secs(i as u64 + 1);
            w[0].tabs[0].replace_text(text);
            w[0].tabs[0].set_last_edit_for_test(t);
            assert_eq!(j.tick(t, &w), Some(IDLE_DEBOUNCE));
            assert!(Recovery::at(d.path().join("rec")).list().is_empty(), "burst edit {i} must not flush early");
        }

        // 1 s after the last edit: still waiting 1 s more.
        let last_edit = t0 + Duration::from_secs(4);
        assert_eq!(j.tick(last_edit + Duration::from_secs(1), &w), Some(Duration::from_secs(1)));
        assert!(Recovery::at(d.path().join("rec")).list().is_empty());

        // 2 s after the last edit: single flush writes the settled burst and settles back to idle.
        let flush_at = last_edit + IDLE_DEBOUNCE;
        assert!(j.tick(flush_at, &w).is_some());
        j.finish_worker(flush_at);
        assert_eq!(j.tick(flush_at, &w), None, "must settle to idle after flush");
        let entries = Recovery::at(d.path().join("rec")).list();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].bytes, b"hello");
    }

    #[test]
    fn continuous_typing_hits_15s_cap_for_small_and_30s_cap_for_large_buffers() {
        let _serial = perfkit::serial();
        // Small buffer (<= 1 MiB): hard cap at 15 s.
        let (d_small, mut j_small) = journal();
        let mut w_small = [window_with("a")];
        let t0 = Instant::now();
        w_small[0].tabs[0].set_last_edit_for_test(t0);
        assert_eq!(j_small.tick(t0, &w_small), Some(IDLE_DEBOUNCE));
        for sec in 1..15u64 {
            let t = t0 + Duration::from_secs(sec);
            w_small[0].tabs[0].replace_text(&format!("s{sec}"));
            w_small[0].tabs[0].set_last_edit_for_test(t);
            let wait = j_small.tick(t, &w_small).unwrap();
            let expected = IDLE_DEBOUNCE.min(MAX_UNFLUSHED_SMALL - Duration::from_secs(sec));
            assert_eq!(wait, expected, "exact next deadline at t={sec}s");
            assert!(Recovery::at(d_small.path().join("rec")).list().is_empty());
        }
        let t15 = t0 + MAX_UNFLUSHED_SMALL;
        w_small[0].tabs[0].replace_text("s15");
        w_small[0].tabs[0].set_last_edit_for_test(t15);
        assert!(j_small.tick(t15, &w_small).is_some());
        j_small.finish_worker(t15);
        assert_eq!(Recovery::at(d_small.path().join("rec")).list()[0].bytes, b"s15");
        assert_eq!(j_small.tick(t15, &w_small), None);

        // Large buffer (> 1 MiB): hard cap at 30 s.
        let (d_large, mut j_large) = journal();
        let mut w_large = [window_with("")];
        w_large[0].tabs[0].doc.edit(0..0, &"x".repeat(LARGE_CAP_THRESHOLD + 64), false);
        w_large[0].tabs[0].touch();
        w_large[0].tabs[0].set_last_edit_for_test(t0);
        assert_eq!(j_large.tick(t0, &w_large), Some(IDLE_DEBOUNCE_LARGE));
        for sec in 1..30u64 {
            let t = t0 + Duration::from_secs(sec);
            w_large[0].tabs[0].doc.edit(0..1, "y", false);
            w_large[0].tabs[0].touch();
            w_large[0].tabs[0].set_last_edit_for_test(t);
            let wait = j_large.tick(t, &w_large).unwrap();
            let expected = IDLE_DEBOUNCE_LARGE.min(MAX_UNFLUSHED_LARGE - Duration::from_secs(sec));
            assert_eq!(wait, expected, "large buffer exact deadline at t={sec}s");
            assert!(Recovery::at(d_large.path().join("rec")).list().is_empty());
        }
        let t30 = t0 + MAX_UNFLUSHED_LARGE;
        w_large[0].tabs[0].doc.edit(0..1, "z", false);
        w_large[0].tabs[0].touch();
        w_large[0].tabs[0].set_last_edit_for_test(t30);
        assert!(j_large.tick(t30, &w_large).is_some());
        j_large.finish_worker(t30);
        let entries = Recovery::at(d_large.path().join("rec")).list();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].bytes.starts_with(b"z"));
        assert_eq!(j_large.tick(t30, &w_large), None);
    }

    #[test]
    fn background_snapshot_never_acknowledges_later_edits() {
        let _serial = perfkit::serial();
        let (d, mut journal) = journal();
        let mut windows = [window_with("first")];
        let now = Instant::now();
        windows[0].tabs[0].set_last_edit_for_test(now);
        journal.start_worker(now + IDLE_DEBOUNCE, &windows);
        windows[0].tabs[0].replace_text("second");
        journal.finish_worker(now + IDLE_DEBOUNCE);
        assert!(journal.needs_sync(&windows));
        assert_eq!(Recovery::at(d.path().join("rec")).list()[0].bytes, b"first");
        journal.sync(&windows);
        assert!(!journal.needs_sync(&windows));
        assert_eq!(Recovery::at(d.path().join("rec")).list()[0].bytes, b"second");
    }

    #[test]
    fn cleanup_preserves_untracked_records() {
        let _serial = perfkit::serial();
        let (d, mut j) = journal();
        let store = Recovery::at(d.path().join("rec"));
        store.save("untracked", None, b"keep this").unwrap();
        j.sync(&[window_with("mine")]);
        j.clear();
        assert_eq!(store.list()[0].id, "untracked");
    }

    #[test]
    fn a_journal_without_a_store_does_nothing() {
        let _serial = perfkit::serial();
        let mut j = Journal::new(None);
        assert!(j.unavailable());
        j.sync(&[window_with("x")]);
        assert!(j.recovered().is_empty());
        j.clear();
    }

    #[test]
    fn a_failed_journal_write_is_visible_and_retries_when_storage_recovers() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("rec");
        std::fs::write(&path, "not a directory").unwrap();
        let mut j = Journal::new(Some(Recovery::at(path.clone())));
        let w = [window_with("unsaved notes")];
        j.sync(&w);
        assert!(j.unavailable());
        assert!(w[0].has_dirty());
        std::fs::remove_file(&path).unwrap();
        j.sync(&w);
        assert!(!j.unavailable());
        assert_eq!(Recovery::at(path).list()[0].bytes, b"unsaved notes");
    }

    #[test]
    fn a_utf16_crlf_buffer_comes_back_with_its_text_encoding_and_line_endings() {
        let _serial = perfkit::serial();
        let (d, mut j) = journal();
        let image = TextEncoding::Utf16Le.encode("héllo\r\n日本\r\n").to_vec();
        let mut w = window_with("");
        w.tabs[0] = crate::tab::Tab::recovered(&image, 1);
        assert_eq!(w.tabs[0].text(), "héllo\n日本\n");
        assert_eq!(w.tabs[0].doc.encoding, TextEncoding::Utf16Le);
        assert_eq!(w.tabs[0].doc.line_ending, LineEnding::CrLf);
        assert!(w.tabs[0].is_dirty(), "recovered text exists nowhere on disk");
        j.sync(&[w]);
        let entry = Recovery::at(d.path().join("rec")).list().remove(0);
        let back = crate::tab::Tab::recovered(&entry.bytes, 2);
        assert_eq!(back.doc.to_bytes(), image, "the journal round-trips the exact file image");
    }

    #[cfg(unix)]
    #[test]
    fn recovered_entries_survive_until_the_restored_tabs_are_journaled_again() {
        use std::os::unix::fs::PermissionsExt;
        let _serial = perfkit::serial();
        let (d, mut first_run) = journal();
        first_run.sync(&[window_with("precious unsaved text")]);
        let dir = d.path().join("rec");
        let mut restarted = Journal::new(Some(Recovery::at(dir.clone())));
        let entries = restarted.recovered();
        let mut w = window_with("");
        w.tabs[0] = crate::tab::Tab::recovered(&entries[0].bytes, 1);

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap(); // writes now fail
        let can_write = std::fs::File::create(dir.join("probe")).is_ok(); // true when running as root
        restarted.sync(std::slice::from_ref(&w));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if !can_write {
            assert_eq!(Recovery::at(dir.clone()).list().len(), 1, "the old entry is still there after a failed write");
        }
        let _ = std::fs::remove_file(dir.join("probe"));
        restarted.sync(std::slice::from_ref(&w));
        let now = Recovery::at(dir).list();
        assert_eq!(now.len(), 1, "one entry: the new one replaced the old");
        assert_eq!(now[0].bytes, b"precious unsaved text");
    }

    #[test]
    fn an_unrelated_blocked_tab_does_not_resurrect_saved_recovery_entries() {
        let _serial = perfkit::serial();
        let (d, mut first) = journal();
        first.sync(&[window_with("restored"), window_with("blocked")]);
        let store = || Recovery::at(d.path().join("rec"));
        let mut restarted = Journal::new(Some(store()));
        let mut w = window_with("");
        for entry in restarted.recovered() {
            let id = entry.id.clone();
            let blocked = entry.bytes == b"blocked";
            assert!(w.restore_entry(entry, 0));
            restarted.restored(&id, w.tab().uid);
            if blocked {
                restarted.blocked.insert(w.tab().uid, w.tab().revision);
            } else {
                w.tab_mut().doc.mark_saved();
            }
        }
        assert!(restarted.tick(Instant::now(), std::slice::from_ref(&w)).is_none());
        let left = store().list();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].bytes, b"blocked");
        assert!(!restarted.needs_sync(&[w]));
    }

    #[test]
    fn oversized_dirty_tabs_flag_unavailable_once_and_settle_to_idle() {
        let _serial = perfkit::serial();
        let (_d, mut j) = journal();
        let mut w = [window_with("")];
        w[0].tabs[0].doc.edit(0..0, &"a".repeat(MAX_ENTRY_BYTES + 1), false);
        w[0].tabs[0].touch();
        let now = Instant::now();
        w[0].tabs[0].set_last_edit_for_test(now);
        assert_eq!(j.tick(now, &w), Some(IDLE_DEBOUNCE_LARGE));
        assert!(j.tick(now + IDLE_DEBOUNCE_LARGE, &w).is_none(), "acknowledged oversized tab must not keep waking");
        assert!(j.unavailable());

        let t1 = now + IDLE_DEBOUNCE_LARGE;
        w[0].tabs[0].doc.edit(0..1, "b", false);
        w[0].tabs[0].touch();
        w[0].tabs[0].set_last_edit_for_test(t1);
        assert_eq!(j.tick(t1, &w), Some(IDLE_DEBOUNCE_LARGE), "a new revision re-checks once");
        assert!(j.tick(t1 + IDLE_DEBOUNCE_LARGE, &w).is_none());
        assert!(j.unavailable());

        let t2 = t1 + IDLE_DEBOUNCE_LARGE * 2;
        w[0].tabs[0].doc.mark_saved();
        assert!(j.tick(t2, &w).is_none());
        assert!(!j.unavailable(), "saving a blocked tab clears its warning immediately");
        w[0].tabs[0].doc.replace_all_text("small");
        w[0].tabs[0].touch();
        w[0].tabs[0].set_last_edit_for_test(t2);
        assert_eq!(j.tick(t2, &w), Some(IDLE_DEBOUNCE));
        assert!(j.tick(t2 + IDLE_DEBOUNCE, &w).is_some());
        j.finish_worker(t2 + IDLE_DEBOUNCE);
        assert!(!j.unavailable());
        assert!(j.tick(t2 + IDLE_DEBOUNCE, &w).is_none());
    }

    #[test]
    fn encoded_overflow_blocks_the_revision_and_keeps_the_previous_record() {
        let _serial = perfkit::serial();
        let (dir, mut j) = journal();
        let mut w = [window_with("last good")];
        j.sync(&w);
        let tab = &mut w[0].tabs[0];
        // Each line encodes to exactly 2048 bytes in UTF-16 with CRLF.
        // The two-byte BOM pushes the encoded image just over the limit.
        let line = format!("{}\n", "a".repeat(1022));
        tab.doc.replace_all_text(&line.repeat(MAX_ENTRY_BYTES / 2048));
        tab.doc.set_encoding(TextEncoding::Utf16Le);
        tab.doc.set_line_ending(LineEnding::CrLf);
        tab.touch();
        j.sync(&w);
        assert!(j.unavailable());
        assert!(j.retry_after.is_none());
        assert_eq!(j.tick(Instant::now() + MAX_UNFLUSHED_LARGE, &w), None);
        assert!(j.worker.is_none());
        assert_eq!(Recovery::at(dir.path().join("rec")).list()[0].bytes, b"last good");
        assert_eq!(j.tick(Instant::now(), &[]), None);
        assert!(!j.unavailable());
    }

    #[test]
    fn closing_the_last_failed_tab_clears_the_retry_warning() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-a-directory");
        std::fs::write(&path, b"closed").unwrap();
        let mut j = Journal::new(Some(Recovery::at(path)));
        j.sync(&[window_with("unsaved")]);
        assert!(j.unavailable());
        assert_eq!(j.tick(Instant::now(), &[]), None);
        assert!(!j.unavailable());
    }

    #[test]
    fn clean_exit_clear_discards_pending_recovered_entries_but_keeps_untracked() {
        let _serial = perfkit::serial();
        let (d, mut first_run) = journal();
        first_run.sync(&[window_with("discard me on quit")]);
        let store = Recovery::at(d.path().join("rec"));

        let mut restarted = Journal::new(Some(Recovery::at(d.path().join("rec"))));
        let entries = restarted.recovered();
        assert_eq!(entries.len(), 1);
        store.save("untracked", None, b"keep this").unwrap();
        restarted.clear();
        let remaining = store.list();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "untracked");
    }

    #[test]
    fn native_recovery_survives_sync_worker_restart_and_missing_original() {
        use doc_codecs::{rich::RichDoc, NativeDocument};
        let _serial = perfkit::serial();
        let (d, mut journal) = journal();
        doc_codecs::set_enabled(true, false);
        let path = d.path().join("draft.docx");
        let rich = RichDoc::from_markdown("Original");
        std::fs::write(&path, doc_codecs::docx_rich::encode_rich_fresh(&rich).unwrap()).unwrap();
        let mut w = window_with("");
        w.tabs[0] = crate::tab::Tab::open(&path, 1).unwrap();
        std::fs::remove_file(&path).unwrap();
        for (i, text) in ["Last chance", "Periodic edits"].iter().enumerate() {
            let tab = &mut w.tabs[0];
            let state = tab.native_doc.as_mut().unwrap();
            state.doc = NativeDocument::Office(RichDoc::from_markdown(text));
            state.mark_edited();
            tab.sync_native_revision();
            if i == 0 {
                journal.sync(std::slice::from_ref(&w));
            } else {
                let now = Instant::now() + MAX_UNFLUSHED_LARGE;
                journal.tick(now, std::slice::from_ref(&w));
                journal.finish_worker(now);
            }
            assert!(!journal.unavailable());
            let mut restart = Journal::new(Some(Recovery::at(d.path().join("rec"))));
            let entry = restart.recovered().pop().unwrap();
            assert_eq!(entry.native_codec.as_deref(), Some("docx"));
            let mut restored = window_with("");
            assert!(restored.restore_entry(entry, 0));
            assert!(restored.tab().is_dirty() && restored.tab().path().is_none());
            assert!(restored.tab().native_export_markdown().contains(text));
        }
        doc_codecs::set_enabled(false, false);
        let mut restart = Journal::new(Some(Recovery::at(d.path().join("rec"))));
        let entry = restart.recovered().pop().unwrap();
        restart.defer(&entry.id);
        assert!(!w.restore_entry(entry, 0));
        restart.clear();
        assert_eq!(restart.recovered().len(), 1);
    }

    #[test]
    fn sparse_text_edits_replace_only_one_bounded_patch_and_replay_exactly() {
        let _serial = perfkit::serial();
        let (dir, mut j) = journal();
        let mut w = window_with(&"🌱abc\n".repeat(200_000));
        w.tab_mut().doc.line_ending = editor_core::LineEnding::Lf;
        let record = dir.path().join("rec").join(format!("{}.rnr", entry_id_for(0, w.tab().uid)));
        for insert in ["é", "testing", ""] {
            w.tab_mut().replace_byte_range(4..4, insert);
            j.sync(std::slice::from_ref(&w));
            assert!(!j.unavailable());
            assert!(record.metadata().unwrap().len() < 1024);
            let current = Recovery::at(dir.path().join("rec")).list();
            assert_eq!(current[0].bytes, w.tab().doc.to_bytes());
        }
        w.tab_mut().doc.set_line_ending(editor_core::LineEnding::CrLf);
        w.tab_mut().touch();
        j.sync(std::slice::from_ref(&w));
        assert_eq!(Recovery::at(dir.path().join("rec")).list()[0].bytes, w.tab().doc.to_bytes());
        assert!(!record.with_extension("base").exists());
    }

    #[test]
    fn pdf_journal_replays_edits_and_preserves_the_last_good_revision_on_failure() {
        use doc_codecs::{pdf_doc::PdfOverlay, NativeDocument};
        let _serial = perfkit::serial();
        let (d, mut journal) = journal();
        doc_codecs::set_enabled(false, true);
        let path = d.path().join("base.pdf");
        let base = doc_codecs::pdf_writer::encode("Original").unwrap();
        std::fs::write(&path, &base).unwrap();
        let mut w = window_with("");
        w.tabs[0] = crate::tab::Tab::open(&path, 1).unwrap();
        std::fs::remove_file(&path).unwrap();
        let t = &mut w.tabs[0];
        let n = t.native_doc.as_mut().unwrap();
        if let NativeDocument::Pdf(pdf) = &mut n.doc {
            pdf.pages[0].overlays.push(PdfOverlay::TextNote {
                x: 0.,
                y: 0.,
                font_size: 12.,
                color: [0, 0, 0],
                text: "Tiranë 東京".into(),
            });
        }
        n.mark_edited();
        t.sync_native_revision();
        journal.sync(std::slice::from_ref(&w));
        assert!(!journal.unavailable());
        let t = &mut w.tabs[0];
        t.codec.as_mut().unwrap().original_bytes = None;
        t.native_doc.as_mut().unwrap().mark_edited();
        t.sync_native_revision();
        let now = Instant::now() + MAX_UNFLUSHED_LARGE;
        journal.tick(now, std::slice::from_ref(&w));
        journal.finish_worker(now);
        assert!(journal.unavailable());
        assert!(journal.tick(now + RETRY_DELAY, std::slice::from_ref(&w)).is_none());
        let entry = Recovery::at(d.path().join("rec")).list().pop().unwrap();
        let mut restored = window_with("");
        assert!(restored.restore_entry(entry, 0));
        assert_eq!(restored.tab().codec.as_ref().unwrap().original_bytes.as_deref(), Some(&base));
        assert!(restored.tab().native_export_markdown().contains("Tiranë 東京"));
        doc_codecs::set_enabled(false, false);
    }

    #[test]
    fn cross_process_t1_collision_never_overwrites_or_resurrects_recovered_entry() {
        let _serial = perfkit::serial();
        // Part A: Prior crashed process left `t<uid_of_tab0>` (> 1 MiB). Editing tab 0 (< 1 MiB, 2 s debounce)
        // in the restarted process must NOT overwrite the recovered tab's on-disk crash copy.
        let d1 = tempfile::tempdir().unwrap();
        let store1 = || Recovery::at(d1.path().join("rec"));
        let mut w1 = window_with("");
        let tab0_uid = w1.tabs[0].uid;
        let prior_id = entry_id_for(0, tab0_uid);
        let big_recovered = "RECOVERED_WORK_".repeat(100_000);
        store1().save(&prior_id, None, big_recovered.as_bytes()).unwrap();

        let mut j1 = Journal::new(Some(store1()));
        let entries = j1.recovered();
        assert_eq!(entries.len(), 1);
        let eid = entries[0].id.clone();
        assert!(w1.restore_entry(entries.into_iter().next().unwrap(), 0));
        let recovered_uid = w1.tab().uid;
        j1.restored(&eid, recovered_uid);

        let now = Instant::now();
        w1.tabs[0].doc.edit(0..0, "tiny edit on tab 0", false);
        w1.tabs[0].touch();
        w1.tabs[0].set_last_edit_for_test(now);
        let rec_idx = w1.tabs.iter().position(|t| t.uid == recovered_uid).unwrap();
        w1.tabs[rec_idx].set_last_edit_for_test(now);

        let _ = j1.tick(now + IDLE_DEBOUNCE, std::slice::from_ref(&w1));
        j1.finish_worker(now + IDLE_DEBOUNCE);

        let on_disk = store1().list();
        assert_eq!(on_disk.len(), 2, "tab 0 must write to a distinct per-run id, preserving recovered copy");
        assert!(on_disk.iter().any(|e| e.id == prior_id && e.bytes == big_recovered.as_bytes()));

        // Part B: Unrelated dirty blocked tab 0 whose old-run id equals `prior_id` must NOT prevent
        // discarding `prior_id` once the recovered tab is saved.
        let d2 = tempfile::tempdir().unwrap();
        let store2 = || Recovery::at(d2.path().join("rec"));
        let mut w2 = window_with("");
        let uid0 = w2.tabs[0].uid;
        let id0 = entry_id_for(0, uid0);
        store2().save(&id0, None, b"SAVED_RECOVERED_CONTENT").unwrap();

        let mut j2 = Journal::new(Some(store2()));
        let entries2 = j2.recovered();
        let eid2 = entries2[0].id.clone();
        assert!(w2.restore_entry(entries2.into_iter().next().unwrap(), 0));
        let rec_uid2 = w2.tab().uid;
        j2.restored(&eid2, rec_uid2);

        w2.tabs[0].doc.edit(0..0, "x", false);
        w2.tabs[0].touch();
        j2.blocked.insert(uid0, w2.tabs[0].revision);

        let rec_idx2 = w2.tabs.iter().position(|t| t.uid == rec_uid2).unwrap();
        w2.tabs[rec_idx2].doc.mark_saved();

        let _ = j2.tick(Instant::now(), std::slice::from_ref(&w2));
        assert!(j2.pending.is_empty());
        assert!(store2().list().is_empty(), "saved recovered entry must be discarded even when tab 0 is blocked");
    }

    #[test]
    fn large_native_original_bytes_use_large_debounce() {
        let _serial = perfkit::serial();
        let (_d, mut j) = journal();
        let mut w = window_with("");
        let rich = doc_codecs::rich::RichDoc::from_markdown("short");
        w.tabs[0].native_doc = Some(crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(rich)));
        w.tabs[0].codec = Some(crate::tab::CodecOrigin {
            codec_id: "docx".into(),
            extension_id: None,
            codec_name: "Word".into(),
            extension_name: String::new(),
            lossy: false,
            warnings: Vec::new(),
            overwrite_confirmed: false,
            original_bytes: Some(Arc::new(vec![0u8; LARGE_CAP_THRESHOLD + 64])),
        });
        w.tabs[0].native_doc.as_mut().unwrap().mark_edited();
        w.tabs[0].sync_native_revision();
        let now = Instant::now();
        w.tabs[0].set_last_edit_for_test(now);
        assert_eq!(j.tick(now, std::slice::from_ref(&w)), Some(IDLE_DEBOUNCE_LARGE));
    }
}
