//! One immutable save snapshot per window. Close/save-all continuations run only after a current revision is saved.
use super::{dialogs::SaveContinuation, EditorWindow};
use crate::{
    shared::Shared,
    tab::{SaveRequest, SaveResult},
};
use std::sync::mpsc;

pub(super) struct SaveJob {
    pub uid: u64,
    save_as: bool,
    receive: mpsc::Receiver<SaveResult>,
}

impl EditorWindow {
    pub fn has_save_pending(&self) -> bool {
        self.save_job.is_some() || matches!(self.prompt, Some(super::Prompt::LossySave { .. }))
    }

    pub(super) fn start_save_path(
        &mut self,
        index: usize,
        destination: Option<(std::path::PathBuf, Option<app_io::FileStamp>)>,
        sh: &mut Shared,
    ) -> bool {
        if self.has_save_pending() {
            return false;
        }
        // Reject conflicts and unconfirmed overwrites before touching a clean
        // buffer. Keep the destination stamp from this check through publication.
        let save_as = destination.is_some();
        let request = if let Some((path, expected)) = destination {
            if !self.allow_file_write(&path) {
                return false;
            }
            let canonical = app_io::files::canonicalize_or_clean(&path);
            let matches = |p: &std::path::Path| p == path || p == canonical;
            if self.tabs.iter().enumerate().any(|(i, t)| i != index && t.path().is_some_and(matches))
                || (!self.tabs[index].path().is_some_and(matches) && sh.dirty_paths.iter().any(|p| matches(p)))
            {
                let msg = crate::i18n::tr(
                    "save.target_open",
                    "That file is open in another tab. Choose a different name or close the other tab first.",
                );
                self.set_save_failure(self.tabs[index].uid, msg.into_owned(), true);
                return false;
            }
            self.tabs[index].prepare_save_as_checked(path, expected)
        } else {
            let Some(path) = self.tabs[index].path().map(ToOwned::to_owned) else { return false };
            if !self.allow_file_write(&path) {
                return false;
            }
            self.tabs[index].prepare_save(false)
        };
        let mut request = match request {
            Ok(request) => request,
            Err(outcome) => return self.finish_save(index, outcome, save_as, sh),
        };
        self.apply_save_hygiene(index, sh);
        request.refresh_text(&self.tabs[index]);
        self.start_save_request(index, request, save_as, sh)
    }

    fn start_save_request(&mut self, index: usize, mut request: SaveRequest, save_as: bool, sh: &mut Shared) -> bool {
        let limit = self.open_limit(sh);
        request.conversion_limit = limit;
        let Some(ctx) = self.open_jobs.context.clone() else {
            let outcome = self.tabs[index].complete_save_limited(request.write(), limit);
            return self.finish_save(index, outcome, save_as, sh);
        };
        let uid = request.uid;
        let (send, receive) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("drin-save".into()).spawn(move || {
            let _ = send.send(request.write());
            ctx.request_repaint();
        }) {
            Ok(_) => self.save_job = Some(SaveJob { uid, save_as, receive }),
            Err(e) => self.set_save_failure(uid, format!("Could not start save: {e}"), save_as),
        }
        false
    }

    pub(super) fn poll_save(&mut self, sh: &mut Shared) {
        let Some(job) = &self.save_job else { return };
        let save_as = job.save_as;
        let done = match job.receive.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                let uid = job.uid;
                self.save_job = None;
                self.cancel_save_flow();
                self.set_save_failure(
                    uid,
                    "Save worker stopped before reporting success. Check the file and save again.".to_owned(),
                    save_as,
                );
                return;
            }
        };
        self.save_job = None;
        let continuation = self.save_continuation.take();
        let Some(index) = self.tabs.iter().position(|t| t.uid == done.uid) else {
            self.save_flow_failed = true;
            return;
        };
        let limit = self.open_limit(sh);
        let outcome = self.tabs[index].complete_save_limited(done, limit);
        if self.finish_save(index, outcome, save_as, sh) {
            self.advance_save(index, true, continuation, sh);
        } else {
            // The worker is finished. An unrelated dialog is never a
            // continuation of a failed write or a stale revision.
            self.cancel_save_flow();
        }
    }

    pub(super) fn cancel_save_flow(&mut self) {
        self.save_continuation = None;
        self.save_flow_failed = true;
    }

    pub(super) fn wait_for_save(&mut self, index: usize, continuation: Option<SaveContinuation>) {
        let uid = self.tabs[index].uid;
        if self.awaiting_save_answer(uid) || self.save_job.as_ref().is_some_and(|job| job.uid == uid) {
            self.save_continuation = continuation;
        } else {
            self.cancel_save_flow();
        }
    }

    /// Only a successful write of the current revision can close a tab or
    /// resume the batch. Dialogs, confirmation and worker completion all use this.
    pub(super) fn advance_save(
        &mut self,
        index: usize,
        saved: bool,
        continuation: Option<SaveContinuation>,
        sh: &mut Shared,
    ) {
        if !saved {
            self.wait_for_save(index, continuation);
            return;
        }
        match continuation {
            Some(SaveContinuation::CloseTab) if self.document_job_pending() => {
                self.cancel_save_flow();
                self.toast("Wait for the current file operation before closing a tab.");
            }
            Some(SaveContinuation::CloseTab) => self.remove_tab(index),
            Some(SaveContinuation::SaveAll { close_window }) => {
                self.save_all_then(close_window, sh);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_window(check: impl FnOnce(&mut EditorWindow, &mut Shared, &std::path::Path)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "old").unwrap();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut shared = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        window.open_path(&path, &mut shared);
        window.open_jobs.context = Some(egui::Context::default());
        check(&mut window, &mut shared, &path);
    }

    fn drain(window: &mut EditorWindow, sh: &mut Shared) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while window.has_save_pending() && std::time::Instant::now() < deadline {
            window.poll_save(sh);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!window.has_save_pending());
    }

    #[test]
    fn a_conflict_refuses_save_before_hygiene_can_dirty_a_clean_tab() {
        with_window(|window, sh, path| {
            sh.settings.insert_final_newline = true;
            let revision = window.tab().revision;
            std::fs::write(path, "external changes").unwrap();
            assert!(!window.save_tab(0, false, sh));
            assert!(!window.has_save_pending());
            assert_eq!(window.tab().revision, revision);
            assert_eq!(window.tab().text(), "old");
            assert!(!window.tab().is_dirty());
            assert_eq!(std::fs::read_to_string(path).unwrap(), "external changes");
        });
    }

    #[test]
    fn save_as_applies_hygiene_only_after_a_destination_is_approved() {
        with_window(|window, sh, path| {
            sh.settings.insert_final_newline = true;
            sh.settings.trim_trailing_whitespace_on_save = true;
            window.tab_mut().replace_text("keep   ");
            let revision = window.tab().revision;
            assert!(!window.save_tab(0, true, sh));
            assert!(window.has_dialog());
            assert_eq!(window.tab().text(), "keep   ");
            assert_eq!(window.tab().revision, revision);
            window.dialog = None;
            window.cancel_save_flow();
            assert_eq!(window.tab().text(), "keep   ");
            assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
            let copy = path.with_file_name("copy.txt");
            assert!(!window.start_save_path(0, Some((copy.clone(), None)), sh));
            drain(window, sh);
            assert_eq!(std::fs::read_to_string(copy).unwrap().replace("\r\n", "\n"), "keep\n");
            assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
        });
    }

    #[test]
    fn asynchronous_save_all_closes_only_after_the_last_write() {
        with_window(|window, sh, path| {
            let second = path.with_file_name("second.txt");
            std::fs::write(&second, "second old").unwrap();
            window.open_jobs.context = None;
            window.tab_mut().replace_text("first new");
            window.open_path(&second, sh);
            window.tab_mut().replace_text("second new");
            window.open_jobs.context = Some(egui::Context::default());
            assert!(!window.save_all_then(true, sh));
            assert!(!window.closed);
            drain(window, sh);
            assert!(window.closed);
            assert!(!window.has_dirty());
            assert_eq!(std::fs::read_to_string(path).unwrap(), "first new");
            assert_eq!(std::fs::read_to_string(second).unwrap(), "second new");
        });
    }

    #[test]
    fn asynchronous_close_is_aborted_if_saved_tab_has_new_edits() {
        with_window(|window, sh, path| {
            window.tab_mut().replace_text("requested");
            assert!(!window.save_all_then(true, sh));
            window.tab_mut().replace_text("newer");
            drain(window, sh);
            assert!(!window.closed);
            assert!(window.has_dirty());
            assert!(window.save_flow_failed);
            assert_eq!(std::fs::read_to_string(path).unwrap(), "requested");
            assert_eq!(window.tab().text(), "newer");
        });
    }

    #[test]
    fn final_document_close_waits_for_a_successful_current_revision_save() {
        let _serial = perfkit::serial();
        for later_edit in [false, true] {
            with_window(|window, sh, path| {
                window.tab_mut().replace_text("requested");
                window.save_continuation = Some(SaveContinuation::CloseTab);
                let request = window.tabs[0].prepare_save_as(path.to_owned());
                assert!(!window.start_save_request(0, request.unwrap(), true, sh));
                assert!(!window.take_empty_document_close());
                if later_edit {
                    window.tab_mut().replace_text("newer");
                }
                drain(window, sh);
                assert_eq!(window.take_empty_document_close(), !later_edit);
                assert_eq!(std::fs::read_to_string(path).unwrap(), "requested");
                if later_edit {
                    assert_eq!(window.tab().text(), "newer");
                }
            });
        }
    }

    #[test]
    fn asynchronous_save_failure_does_not_run_close_continuation_or_drop_text() {
        with_window(|window, sh, path| {
            window.tab_mut().replace_text("must survive");
            let directory = path.parent().expect("fixture has a parent").to_owned();
            let request = window.tabs[0].prepare_save_as(directory);
            window.save_continuation = Some(SaveContinuation::CloseTab);
            assert!(!window.start_save_request(0, request.unwrap(), true, sh));
            window.open_dialog(sh);
            drain(window, sh);
            assert!(window.save_continuation.is_none());
            assert!(window.has_dialog());
            window.dialog = None;
            assert!(!window.closed);
            assert!(window.save_flow_failed);
            assert_eq!(window.tabs.len(), 1);
            assert!(window.has_dirty());
            assert_eq!(window.tab().text(), "must survive");
            assert_eq!(window.notice.as_ref().and_then(|n| n.failed_save), Some((window.tab().uid, true)));
            assert!(!window.take_empty_document_close());
        });
    }
}
