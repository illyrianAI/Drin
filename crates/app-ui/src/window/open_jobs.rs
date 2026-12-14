//! One bounded file-open worker per process. Queued paths are never editable placeholders.

use super::{
    files::{OpenMode, MAX_LOADED_TABS},
    EditorWindow,
};
use crate::{shared::Shared, tab::Tab};
use std::{
    collections::VecDeque,
    ops::Range,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

static BUSY: AtomicBool = AtomicBool::new(false);

pub(super) struct Lease;
impl Lease {
    pub(super) fn acquire() -> Option<Self> {
        BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Self)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

struct OpenRequest {
    mode: OpenMode,
    path: PathBuf,
    selection: Option<Range<usize>>,
    reload: Option<ReloadTarget>,
}

#[derive(Clone, Copy)]
struct ReloadTarget {
    uid: u64,
    revision: u64,
    stamp: Option<app_io::FileStamp>,
    external: Option<app_io::ExternalChange>,
}

impl ReloadTarget {
    fn matches(self, tab: &Tab, path: &std::path::Path) -> bool {
        tab.uid == self.uid
            && tab.revision == self.revision
            && tab.stamp == self.stamp
            && tab.external == self.external
            && tab.path() == Some(path)
    }
}
struct OpenResult {
    request: OpenRequest,
    canonical: PathBuf,
    result: app_io::IoResult<(Tab, Option<crate::ext::CodecKey>)>,
    _lease: Lease,
}
struct Running {
    receive: mpsc::Receiver<OpenResult>,
    cancel: Arc<AtomicBool>,
    path: PathBuf,
    reload: Option<ReloadTarget>,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct OpenJobs {
    pub context: Option<egui::Context>,
    queued: VecDeque<OpenRequest>,
    running: Option<Running>,
    batch_total: usize,
    batch_done: usize,
}

impl OpenJobs {
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.running.iter().map(|r| &r.path).chain(self.queued.iter().map(|r| &r.path))
    }

    /// `(done, total)` when loading a multi-file batch.
    pub fn progress(&self) -> Option<(usize, usize)> {
        (self.batch_total > 1).then_some((self.batch_done, self.batch_total))
    }

    pub fn cancel(&mut self) {
        self.queued.clear();
        self.running = None;
        self.batch_total = 0;
        self.batch_done = 0;
    }
}

impl EditorWindow {
    pub(crate) fn queue_open(&mut self, path: PathBuf, selection: Option<Range<usize>>) {
        self.queue_open_mode(path, selection, OpenMode::Normal);
    }

    pub(crate) fn queue_drop(&mut self, path: PathBuf) {
        self.queue_open_mode(path, None, OpenMode::Drop);
    }

    pub(super) fn queue_open_mode(&mut self, path: PathBuf, selection: Option<Range<usize>>, mode: OpenMode) {
        if let Some(request) = self.open_jobs.queued.iter_mut().find(|r| r.path == path && r.reload.is_none()) {
            // A single click must not demote a queued explicit open or erase a search target.
            if mode != OpenMode::Preview {
                request.selection = selection;
                if request.mode != OpenMode::Drop {
                    request.mode = mode;
                }
            }
        } else if self.open_jobs.queued.len() >= MAX_LOADED_TABS {
            self.toast("Open queue is full; wait for files to load.");
            return;
        } else {
            self.open_jobs.queued.push_back(OpenRequest { path, selection, reload: None, mode });
            self.open_jobs.batch_total = self.open_jobs.batch_total.saturating_add(1);
        }
        if let Some(ctx) = &self.open_jobs.context {
            ctx.request_repaint();
        }
    }

    pub(super) fn queue_reload(&mut self, index: usize) {
        self.tabs[index].check_external();
        let tab = &self.tabs[index];
        let Some(path) = tab.path().map(ToOwned::to_owned) else { return };
        let target = ReloadTarget { uid: tab.uid, revision: tab.revision, stamp: tab.stamp, external: tab.external };
        if self.open_jobs.running.as_ref().and_then(|r| r.reload).is_some_and(|r| r.uid == tab.uid)
            || self.open_jobs.queued.iter().any(|r| r.reload.is_some_and(|r| r.uid == tab.uid))
        {
            return;
        }
        if self.open_jobs.queued.len() >= MAX_LOADED_TABS {
            self.toast("File queue is full; retry reload when loading finishes.");
            return;
        }
        self.open_jobs.queued.push_back(OpenRequest {
            path,
            selection: None,
            reload: Some(target),
            mode: OpenMode::Normal,
        });
        if let Some(ctx) = &self.open_jobs.context {
            ctx.request_repaint();
        }
    }

    fn report_open_error(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        if self.open_jobs.queued.is_empty() {
            self.toast(msg);
        } else {
            self.set_error_notice(msg, None);
        }
    }

    fn reload_index(&self, target: ReloadTarget, path: &std::path::Path) -> Option<usize> {
        if self.save_job.as_ref().is_some_and(|job| job.uid == target.uid) {
            return None;
        }
        self.tabs.iter().position(|tab| target.matches(tab, path))
    }

    pub(super) fn poll_open_jobs(&mut self, sh: &mut Shared) {
        if let Some(job) = &self.open_jobs.running {
            match job.receive.try_recv() {
                Ok(done) => {
                    self.open_jobs.running = None;
                    if done.request.reload.is_none() {
                        self.open_jobs.batch_done = self.open_jobs.batch_done.saturating_add(1);
                    }
                    let result = done.result.and_then(|opened| Tab::finish_open(&done.canonical, opened));
                    if let Some(target) = done.request.reload {
                        if let Some(index) = self.reload_index(target, &done.request.path) {
                            match result {
                                Ok(tab) if tab.admission_bytes() <= self.open_limit(sh) => {
                                    self.tabs[index].apply_reload(tab);
                                    self.tabs[index].apply_default_view_mode(sh.settings);
                                    self.toast("Reloaded from disk");
                                }
                                Ok(_) => self.report_open_error(
                                    "Not enough document memory to reload; close other files and retry.",
                                ),
                                Err(e) => self.report_open_error(format!("Reload failed: {e}")),
                            }
                        } else {
                            self.toast("Reload discarded because the document changed or closed");
                        }
                    } else {
                        match result {
                            Ok(tab) => self.accept_open(
                                tab,
                                &done.request.path,
                                &done.canonical,
                                done.request.selection,
                                done.request.mode,
                                sh,
                            ),
                            Err(e) => self.report_open_error(format!("Could not open for editing: {e}")),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.open_jobs.running = None;
                    self.open_jobs.batch_done = self.open_jobs.batch_done.saturating_add(1);
                    self.report_open_error("File loading worker stopped");
                }
            }
        }
        if self.open_jobs.running.is_none() && self.open_jobs.queued.is_empty() {
            self.open_jobs.batch_total = 0;
            self.open_jobs.batch_done = 0;
        }
        if sh.quitting || self.closed || self.open_jobs.queued.is_empty() {
            return;
        }
        let Some(ctx) = self.open_jobs.context.clone() else { return };
        let Some(lease) = Lease::acquire() else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        let Some(request) = self.open_jobs.queued.pop_front() else { return };
        if let Some(target) = request.reload {
            if self.reload_index(target, &request.path).is_none() {
                self.toast("Reload discarded because the document changed, closed or is being saved.");
                ctx.request_repaint();
                return;
            }
        } else if let Some(index) = self.tabs.iter().position(|t| t.path() == Some(request.path.as_path())) {
            self.open_jobs.batch_done = self.open_jobs.batch_done.saturating_add(1);
            self.activate_open_tab(index, request.mode, request.selection);
            self.deferred_files.retain(|d| d.path != request.path);
            ctx.request_repaint();
            return;
        }
        let limit = self.open_limit(sh);
        if limit == 0
            || (request.reload.is_none()
                && self.tabs.len() >= MAX_LOADED_TABS
                && self.reusable_preview(request.mode).is_none())
        {
            if request.reload.is_some() {
                self.report_open_error("Not enough document memory to reload; close other files and retry.");
            } else {
                self.open_jobs.batch_done = self.open_jobs.batch_done.saturating_add(1);
                self.report_open_error(
                    "Could not open for editing: document or tab budget reached; close some files and retry.",
                );
            }
            ctx.request_repaint();
            return;
        }
        let (send, receive) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let path = request.path.clone();
        let reload = request.reload;
        let result = std::thread::Builder::new().name("drin-open".into()).spawn(move || {
            let canonical = app_io::files::canonicalize_or_clean(&request.path);
            let result = Tab::open_cancellable(&canonical, limit, &worker_cancel);
            let _ = send.send(OpenResult { request, canonical, result, _lease: lease });
            ctx.request_repaint();
        });
        match result {
            Ok(_) => {
                self.toast(format!("Opening {}…", path.display()));
                self.open_jobs.running = Some(Running { receive, cancel, path, reload });
            }
            Err(e) => {
                if reload.is_none() {
                    self.open_jobs.batch_done = self.open_jobs.batch_done.saturating_add(1);
                }
                self.report_open_error(format!("Could not start file loading: {e}"));
                if let Some(ctx) = &self.open_jobs.context {
                    ctx.request_repaint();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared<'a>(settings: &'a mut app_io::Settings, spawn: &'a mut Vec<Vec<PathBuf>>) -> Shared<'a> {
        Shared { settings, spawn, quitting: false, request_quit: false, dirty_paths: &[], other_document_bytes: 0 }
    }

    #[test]
    fn queued_preview_replaces_only_after_success_and_respects_promotion() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        let missing = dir.path().join("missing.txt");
        std::fs::write(&a, "one").unwrap();
        std::fs::write(&b, "two").unwrap();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.open_jobs.context = Some(egui::Context::default());
        let (mut settings, mut spawn) = (app_io::Settings::default(), Vec::new());
        let mut sh = shared(&mut settings, &mut spawn);

        window.open_path_preview(&a, &mut sh);
        drain(&mut window, &mut sh);
        let old_uid = window.tab().uid;
        assert!(window.tab().preview_tab);
        window.open_path_preview(&missing, &mut sh);
        drain(&mut window, &mut sh);
        assert_eq!(window.tab().uid, old_uid);
        assert!(window.tab().preview_tab);
        window.open_path_preview(&b, &mut sh);
        assert_eq!(window.tab().uid, old_uid);
        drain(&mut window, &mut sh);
        assert_eq!(window.tabs.len(), 1);
        assert_eq!(window.tab().text(), "two");
        assert!(window.tab().preview_tab);
        assert!(window.closed_uids.contains(&old_uid));
        let new_uid = window.tab().uid;
        window.open_path_preview(&b, &mut sh);
        drain(&mut window, &mut sh);
        assert!(window.tab().preview_tab);
        window.open_path(&b, &mut sh);
        drain(&mut window, &mut sh);
        assert_eq!(window.tab().uid, new_uid);
        assert!(!window.tab().preview_tab);

        // A queued search result must keep its range and permanent status.
        window.open_at(&a, Some(1..3), &mut sh);
        window.open_path_preview(&a, &mut sh);
        drain(&mut window, &mut sh);
        assert_eq!(window.tabs.len(), 2);
        assert!(!window.tab().preview_tab);
        assert_eq!(window.tab().pending_select, Some(1..3));
    }

    #[test]
    fn queued_preview_retains_a_tab_edited_or_pinned_while_loading() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, "first").unwrap();
        std::fs::write(&b, "second").unwrap();
        let (mut settings, mut spawn) = (app_io::Settings::default(), Vec::new());
        let mut sh = shared(&mut settings, &mut spawn);
        for pin in [false, true] {
            let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
            window.open_jobs.context = Some(egui::Context::default());
            window.open_path_preview(&a, &mut sh);
            drain(&mut window, &mut sh);
            window.open_path_preview(&b, &mut sh);
            window.poll_open_jobs(&mut sh);
            if pin {
                window.tab_mut().set_pinned(true);
            } else {
                window.tab_mut().replace_text("unsaved changes");
            }
            drain(&mut window, &mut sh);
            assert_eq!(window.tabs.len(), 2);
            assert_eq!(window.tabs[0].text(), if pin { "first" } else { "unsaved changes" });
            assert_eq!(window.tabs[0].pinned, pin);
            assert_eq!(window.tab().text(), "second");
            assert!(window.tab().preview_tab);
        }
    }

    #[test]
    fn open_does_not_discard_an_untitled_tab_waiting_for_save_as() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("open.txt");
        let saved = dir.path().join("saved.txt");
        std::fs::write(&path, "contents").unwrap();
        let (mut settings, mut spawn) = (app_io::Settings::default(), Vec::new());
        let mut sh = shared(&mut settings, &mut spawn);
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.open_jobs.context = Some(egui::Context::default());
        let uid = window.tab().uid;
        window.start_save_path(0, Some((saved.clone(), None)), &mut sh);
        assert!(window.has_save_pending());
        window.open_path(&path, &mut sh);
        drain(&mut window, &mut sh);
        assert_eq!(window.tabs.len(), 2);
        assert_eq!(window.tabs[0].uid, uid);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while window.has_save_pending() && std::time::Instant::now() < deadline {
            window.poll_save(&mut sh);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!window.has_save_pending());
        assert_eq!(window.tabs[0].path(), Some(app_io::files::canonicalize_or_clean(&saved).as_path()));
        assert_eq!(window.tab().text(), "contents");
    }

    #[test]
    fn file_drop_reuses_welcome_but_keeps_a_user_created_empty_tab() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dokument ë.txt");
        std::fs::write(&path, "from disk").unwrap();
        let (mut settings, mut spawn) = (app_io::Settings::default(), Vec::new());
        let mut sh = shared(&mut settings, &mut spawn);
        for user_created in [false, true] {
            let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
            window.open_jobs.context = Some(egui::Context::default());
            let empty_uid = window.tabs[0].uid;
            if user_created {
                window.page = None;
                window.welcome_dismissed = true;
            }
            window.queue_drop(path.clone());
            drain(&mut window, &mut sh);
            assert_eq!(window.tabs.len(), if user_created { 2 } else { 1 });
            assert_eq!(window.tabs.iter().any(|t| t.uid == empty_uid), user_created);
            assert_eq!(window.tab().text(), "from disk");
            let uid = window.tab().uid;
            window.tab_mut().replace_text("unsaved");
            window.queue_drop(path.clone());
            drain(&mut window, &mut sh);
            assert_eq!(window.tab().uid, uid);
            assert_eq!(window.tab().text(), "unsaved");
        }
    }
    #[test]
    fn background_reload_rejects_new_edits_and_checks_the_memory_budget() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "old").unwrap();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        let (mut settings, mut spawn) = (app_io::Settings::default(), Vec::new());
        let mut sh = shared(&mut settings, &mut spawn);
        window.open_path(&path, &mut sh);
        let uid = window.tab().uid;
        window.open_jobs.context = Some(egui::Context::default());
        std::fs::write(&path, "on disk").unwrap();
        window.queue_reload(0);
        window.poll_open_jobs(&mut sh);
        window.tab_mut().replace_text("user edit");
        drain(&mut window, &mut sh);
        assert_eq!(window.tab().text(), "user edit");
        assert!(window.tab().is_dirty());
        sh.other_document_bytes = super::super::files::DOCUMENT_BUDGET;
        window.queue_reload(0);
        drain(&mut window, &mut sh);
        assert_eq!(window.tab().text(), "user edit");
        assert!(window.tab().is_dirty());
        sh.other_document_bytes = 0;
        window.queue_reload(0);
        drain(&mut window, &mut sh);
        assert_eq!(window.tab().uid, uid);
        assert_eq!(window.tab().text(), "on disk");
        assert!(!window.tab().is_dirty());
    }

    fn drain(window: &mut EditorWindow, sh: &mut Shared) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while window.open_jobs.paths().next().is_some() && std::time::Instant::now() < deadline {
            window.poll_open_jobs(sh);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(window.open_jobs.paths().next().is_none());
    }
    #[test]
    fn queued_open_preserves_existing_edits_and_applies_selection_to_loaded_tab() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "hello world").unwrap();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.open_jobs.context = Some(egui::Context::default());
        let (mut settings, mut spawn) = (app_io::Settings::default(), Vec::new());
        let mut sh = shared(&mut settings, &mut spawn);
        window.queue_open(path.clone(), Some(6..11));
        assert_eq!(window.session_state().files, std::slice::from_ref(&path));
        assert!(window.tab().path().is_none());
        window.poll_open_jobs(&mut sh);
        window.tab_mut().replace_text("unsaved work");
        drain(&mut window, &mut sh);
        assert_eq!(window.tabs.len(), 2);
        assert_eq!(window.tabs[0].text(), "unsaved work");
        assert_eq!(window.tab().text(), "hello world");
        assert_eq!(window.tab().pending_select, Some(6..11));
    }
}
