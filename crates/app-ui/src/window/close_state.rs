//! Window close requests are finalized after queued edits and background completions.
use super::{EditorWindow, Page};

impl EditorWindow {
    /// A running export can be an image insertion. Both the picker and
    /// worker phases must keep the owning document alive.
    pub(crate) fn document_job_pending(&self) -> bool {
        self.has_save_pending()
            || self.has_export_pending()
            || self.transform_job.is_some()
            || self.document_dialog_pending()
    }

    pub(crate) fn window_close_blocked(&self) -> bool {
        self.document_job_pending() || self.git_worktree_scope().is_some()
    }

    fn dirty_revisions(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.tabs.iter().filter(|tab| tab.is_dirty()).map(|tab| (tab.uid, tab.revision))
    }

    pub(crate) fn discard_window_changes(&mut self) {
        self.discarded_on_close = self.dirty_revisions().collect();
        self.closed = true;
    }

    /// Save completion and prompt answers can request closure before the
    /// frame has applied all edits. Recheck immediately before removal.
    pub(crate) fn confirm_window_close(&mut self) -> bool {
        if !self.closed {
            return false;
        }
        let discarded = std::mem::take(&mut self.discarded_on_close);
        if self.window_close_blocked() || (self.has_dirty() && !self.dirty_revisions().eq(discarded)) {
            self.closed = false;
            self.request_close_window();
            self.request_repaint();
            return false;
        }
        true
    }

    pub(crate) fn take_empty_document_close(&mut self) -> bool {
        std::mem::take(&mut self.empty_close_pending)
            && self.page == Some(Page::Welcome)
            && self.welcome_is_only_tab()
            && self.open_jobs.paths().next().is_none()
            && !self.transfer_blocked()
            && !self.side.search.busy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands::Command, shared::Shared, tab::Tab};

    fn window() -> EditorWindow {
        EditorWindow::new(0, true, app_shell::WindowSpec::new("Drin", "drin", [800.0, 600.0]))
    }

    #[test]
    fn pending_image_insert_holds_tab_window_and_git_switch() {
        let _serial = perfkit::serial();
        let mut w = window();
        let uid = w.tab().uid;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.bmp");
        std::fs::write(&path, b"BMdata").unwrap();
        let rich = doc_codecs::rich::RichDoc::from_markdown("Control");
        w.tab_mut().native_doc = Some(crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(rich)));
        w.attach_context(&egui::Context::default());
        w.finish_insert_doc_image(uid, 0, vec![path], 0);
        assert!(w.document_job_pending());
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        assert!(w.git_file_job());
        w.closed = true;
        assert!(!w.confirm_window_close());
        assert!(!w.closed);
        w.request_close_tab(0);
        w.close_saved_tabs();
        assert_eq!(w.tab().uid, uid);
        // As in the UI, a save can mark the window closed just before the
        // completed insert is polled and changes the native revision.
        w.closed = true;
        drain_export(&mut w);
        assert!(w.has_dirty());
        assert!(!w.confirm_window_close());
        assert!(w.has_prompt());
    }

    #[test]
    fn export_worker_keeps_its_window_until_the_write_finishes() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.attach_context(&egui::Context::default());
        w.tab_mut().replace_text("export me");
        w.tab_mut().doc.mark_saved();
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.md");
        w.finish_export_converted(w.tab().uid, "md", vec![destination.clone()], None);
        assert!(w.window_close_blocked());
        w.request_close_window();
        assert!(!w.closed);
        drain_export(&mut w);
        assert_eq!(std::fs::read_to_string(destination).unwrap(), "export me");
        w.request_close_window();
        assert!(w.confirm_window_close());
    }

    fn drain_export(w: &mut EditorWindow) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while w.has_export_pending() && std::time::Instant::now() < deadline {
            w.poll_export(0);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(!w.document_job_pending());
    }

    #[test]
    fn closing_saved_tabs_in_bulk_emits_one_empty_close_event() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.tabs.push(Tab::untitled(2));
        w.close_saved_tabs();
        assert!(w.take_empty_document_close());
        assert!(!w.take_empty_document_close());
    }

    #[test]
    fn pages_and_deferred_or_queued_files_keep_the_window_open() {
        let _serial = perfkit::serial();
        for mode in 0..5 {
            let mut w = window();
            match mode {
                0 => w.settings_open = true,
                1 => w.ext_details = Some("example.extension".into()),
                2 => w.append_deferred_files(vec!["/deferred.txt".into()]),
                3 => w.queue_open("/queued.txt".into(), None),
                _ => w.prompt = Some(super::super::Prompt::CloseWindow),
            }
            w.remove_tab(0);
            assert!(!w.take_empty_document_close());
        }
    }

    #[test]
    fn a_new_tab_after_closing_the_last_document_cancels_empty_window_closure() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.remove_tab(0);
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        w.run(Command::NewTab, &mut sh);
        assert!(!w.take_empty_document_close());
        w.remove_tab(99);
        assert!(!w.take_empty_document_close());
    }
}
