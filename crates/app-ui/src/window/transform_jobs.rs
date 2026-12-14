//! Revision-bound background format operations. Never modifies the original document on the worker.
use super::{open_jobs::Lease, EditorWindow};
use crate::{
    shared::Shared,
    tab::{build_transform, check_transform, Transform},
};
use editor_core::Buffer;
use formats::{registry::FormatHandle, Diagnostic};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

struct Completed {
    uid: u64,
    revision: u64,
    format: FormatHandle,
    result: Result<Buffer, Diagnostic>,
    _lease: Lease,
}

pub(super) struct TransformJob {
    receive: mpsc::Receiver<Completed>,
    cancel: Arc<AtomicBool>,
}

impl Drop for TransformJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl EditorWindow {
    pub(super) fn start_transform(&mut self, kind: Transform, sh: &Shared) {
        if self.transform_job.is_some() {
            self.toast("A formatting operation is already running");
            return;
        }
        let Some(ctx) = self.open_jobs.context.clone() else { return };
        let tab = self.tab();
        if let Err(error) = check_transform(tab.format.as_ref(), tab.doc.buffer().len(), kind) {
            self.toast(error.message);
            return;
        }
        let tree_reserve = if kind == Transform::SortKeys { 8 * 1024 * 1024 } else { 0 };
        let headroom = self.open_limit(sh).saturating_sub(tree_reserve);
        if headroom == 0 {
            self.toast("Not enough document memory for formatting; close other files and try again");
            return;
        }
        let limit = tab.doc.buffer().len().saturating_add(headroom);
        let Some(lease) = Lease::acquire() else {
            self.toast("Another file or format job is running; try again when it finishes");
            return;
        };
        let (uid, revision, format, buffer) = (tab.uid, tab.revision, tab.format.clone(), tab.doc.buffer().clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (send, receive) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("drin-format".into()).spawn(move || {
            let result = build_transform(&buffer, format.as_ref(), kind, limit, &worker_cancel);
            let _ = send.send(Completed { uid, revision, format, result, _lease: lease });
            ctx.request_repaint();
        }) {
            Ok(_) => {
                self.transform_job = Some(TransformJob { receive, cancel });
                self.toast("Formatting in background…");
            }
            Err(e) => self.toast(format!("Could not start formatter: {e}")),
        }
    }

    pub(super) fn poll_transform(&mut self, sh: &Shared) {
        let Some(job) = &self.transform_job else { return };
        match job.receive.try_recv() {
            Ok(done) => {
                self.transform_job = None;
                let Some(tab) = self.tabs.iter().position(|t| {
                    t.uid == done.uid && t.revision == done.revision && Arc::ptr_eq(&t.format, &done.format)
                }) else {
                    self.toast("Formatting result discarded because the document changed or closed");
                    return;
                };
                match done.result {
                    Ok(buffer)
                        if buffer.len() <= self.tabs[tab].doc.buffer().len().saturating_add(self.open_limit(sh)) =>
                    {
                        self.tabs[tab].apply_transform_buffer(buffer);
                        self.toast("Formatting complete");
                    }
                    Ok(_) => self.toast("Document memory budget changed; formatting result discarded"),
                    Err(diag) => {
                        if let Some(pos) = diag.pos {
                            let at = self.tabs[tab].doc.buffer().offset_of(pos);
                            self.tabs[tab].pending_select = Some(at..at);
                        }
                        let at = diag.pos.map(|p| format!(" (line {}, col {})", p.line, p.col)).unwrap_or_default();
                        self.toast(format!("Cannot format: {}{at}", diag.message));
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.transform_job = None;
                self.toast("Formatter worker stopped");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_documents_never_receive_old_background_format_results() {
        let _serial = perfkit::serial();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.open_jobs.context = Some(egui::Context::default());
        window.tab_mut().replace_text("{\"x\":1}");
        window.tab_mut().format = formats::registry::by_id("json").unwrap();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let shared = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        window.start_transform(Transform::Format, &shared);
        assert!(window.transform_job.is_some());
        window.tab_mut().replace_text("{\"x\":2}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while window.transform_job.is_some() && std::time::Instant::now() < deadline {
            window.poll_transform(&shared);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(window.transform_job.is_none());
        assert_eq!(window.tab().text(), "{\"x\":2}");
    }

    #[test]
    fn background_transform_uses_remaining_headroom_and_jumps_to_errors() {
        let _serial = perfkit::serial();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.open_jobs.context = Some(egui::Context::default());
        let doc = format!("{{\"x\":\"{}\"}}", "a".repeat(2500));
        window.tab_mut().replace_text(&doc);
        window.tab_mut().doc.clear_history();
        window.tab_mut().format = formats::registry::by_id("json").unwrap();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        // Remaining open_limit (~1.6 KiB) is smaller than the document (2.5 KiB), yet formatting still fits.
        let used_elsewhere = super::super::files::DOCUMENT_BUDGET - window.document_bytes() - 2048;
        let shared = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: used_elsewhere,
        };
        assert!(window.open_limit(&shared) > 0 && window.open_limit(&shared) < doc.len());
        window.start_transform(Transform::Format, &shared);
        assert!(window.transform_job.is_some());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while window.transform_job.is_some() && std::time::Instant::now() < deadline {
            window.poll_transform(&shared);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(window.tab().text().contains("\n  \"x\": \""));

        window.tab_mut().replace_text("{\n  \"x\": ,\n}");
        window.tab_mut().doc.clear_history();
        window.start_transform(Transform::Format, &shared);
        while window.transform_job.is_some() && std::time::Instant::now() < deadline {
            window.poll_transform(&shared);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(window.tab().pending_select.is_some());
        assert!(window.debug_status().contains("line 2, col "));
    }
}
