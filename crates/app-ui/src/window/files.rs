//! Opening and saving, including the native file dialogs.

use super::EditorWindow;
use crate::{
    shared::Shared,
    tab::{SaveOutcome, Tab},
};
use std::path::Path;

/// Admission budget for loaded documents, not a measurement of total process RSS.
pub(super) const DOCUMENT_BUDGET: usize = 512 * 1024 * 1024;
pub(super) const MAX_LOADED_TABS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenMode {
    Preview,
    Normal,
    Drop,
}

impl EditorWindow {
    /// A lone untouched untitled tab is replaced when opening a file.
    pub(super) fn is_pristine_untitled(tab: &Tab) -> bool {
        tab.path().is_none() && !tab.is_dirty() && tab.doc.buffer().is_empty()
    }

    pub fn open_path(&mut self, path: &Path, sh: &mut Shared) {
        self.open_at(path, None, sh);
    }

    /// Opens a file as a reusable italic preview tab (single-click in Explorer).
    pub fn open_path_preview(&mut self, path: &Path, sh: &mut Shared) {
        self.open_with_mode(path, None, OpenMode::Preview, sh);
    }

    pub(super) fn open_at(&mut self, path: &Path, selection: Option<std::ops::Range<usize>>, sh: &mut Shared) {
        self.open_with_mode(path, selection, OpenMode::Normal, sh);
    }

    pub(super) fn activate_open_tab(
        &mut self,
        index: usize,
        mode: OpenMode,
        selection: Option<std::ops::Range<usize>>,
    ) {
        self.active = index;
        self.page = None;
        if mode != OpenMode::Preview {
            self.tabs[index].preview_tab = false;
        }
        if selection.is_some() {
            self.tabs[index].pending_select = selection;
        }
    }

    pub(super) fn reusable_preview(&self, mode: OpenMode) -> Option<usize> {
        if mode != OpenMode::Preview || self.has_prompt() {
            return None;
        }
        self.tabs.iter().position(|tab| {
            tab.preview_tab
                && !tab.pinned
                && !tab.is_dirty()
                && self.save_job.as_ref().is_none_or(|job| job.uid != tab.uid)
        })
    }

    fn open_with_mode(
        &mut self,
        path: &Path,
        selection: Option<std::ops::Range<usize>>,
        mode: OpenMode,
        sh: &mut Shared,
    ) {
        if self.open_jobs.context.is_some() {
            self.queue_open_mode(path.to_owned(), selection, mode);
            return;
        }
        let canonical = app_io::files::canonicalize_or_clean(path);
        if let Some(i) = self.tabs.iter().position(|t| t.path() == Some(canonical.as_path())) {
            self.activate_open_tab(i, mode, selection);
            self.deferred_files.retain(|d| d.path != path && d.path != canonical);
            return;
        }
        if self.tabs.len() >= MAX_LOADED_TABS && self.reusable_preview(mode).is_none() {
            self.toast("Too many open tabs; close one before opening another file.");
            return;
        }
        let limit = self.open_limit(sh);
        if limit == 0 {
            self.toast("Document memory budget reached; close some files before opening more.");
            return;
        }
        match Tab::open_limited(&canonical, 0, limit) {
            Ok(tab) => self.accept_open(tab, path, &canonical, selection, mode, sh),
            Err(e) => self.toast(format!("Could not open: {e}")),
        }
    }

    pub(super) fn open_limit(&self, sh: &Shared) -> usize {
        self.open_limit_with(sh.other_document_bytes)
    }

    pub(super) fn open_limit_with(&self, other_document_bytes: usize) -> usize {
        let used = self.document_bytes().saturating_add(other_document_bytes);
        (DOCUMENT_BUDGET.saturating_sub(used) / 5 * 4).min(crate::tab::MAX_DOCUMENT_FILE_BYTES)
    }

    /// Shared admission and activation for scratch buffers, conversions and generated documents.
    pub(super) fn open_scratch(&mut self, text: &str, limit: usize) -> Result<&mut Tab, &'static str> {
        if self.tabs.len() >= MAX_LOADED_TABS {
            return Err("Too many open tabs; close one first.");
        }
        const FULL: &str = "Document memory budget reached; close some files before opening more.";
        if text.len() > limit {
            return Err(FULL);
        }
        let tab = Tab::scratch(text, self.take_untitled());
        if tab.admission_bytes() > limit {
            return Err(FULL);
        }
        self.welcome_dismissed = true;
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.page = None;
        self.touch_mru();
        Ok(self.tab_mut())
    }

    pub(super) fn accept_open(
        &mut self,
        mut tab: Tab,
        requested: &Path,
        canonical: &Path,
        selection: Option<std::ops::Range<usize>>,
        mode: OpenMode,
        sh: &mut Shared,
    ) {
        let deferred_match = self.deferred_files.iter().position(|d| d.path == requested || d.path == canonical);
        if let Some(index) = self.tabs.iter().position(|t| t.path() == Some(canonical)) {
            self.activate_open_tab(index, mode, selection);
        } else {
            // Recheck at completion. The former preview can be edited, pinned, promoted
            // or saved while the new file is loading. A failed open must never close it.
            let replace = self.reusable_preview(mode);
            if (self.tabs.len() >= MAX_LOADED_TABS && replace.is_none()) || tab.admission_bytes() > self.open_limit(sh)
            {
                self.toast("Document budget changed while loading; close some files and try again.");
                return;
            }
            let welcome = self.tabs.len() == 1
                && (mode != OpenMode::Drop || !self.welcome_dismissed)
                && !self.has_prompt()
                && !self.has_save_pending()
                && !self.tabs[0].pinned
                && Self::is_pristine_untitled(&self.tabs[0]);
            if let Some(index) = replace.or(welcome.then_some(0)) {
                let previous = self.tabs.remove(index);
                self.closed_uids.push(previous.uid);
                self.mru_tabs.retain(|&uid| uid != previous.uid);
                self.preview.release_for_tab(previous.uid);
                self.shift_deferred_on_remove(index);
            }
            tab.preview_tab = mode == OpenMode::Preview;
            memtrim::after_work(tab.doc.buffer().len());
            if selection.is_none() {
                tab.apply_default_view_mode(sh.settings);
            }
            tab.pending_select = selection;
            if let Some(def_idx) = deferred_match {
                let entry = self.deferred_files.remove(def_idx);
                let pinned = self.tabs.iter().take_while(|t| t.pinned).count();
                let insert_at = entry.before_tab.clamp(pinned, self.tabs.len());
                self.tabs.insert(insert_at, tab);
                self.active = insert_at;
                for d in &mut self.deferred_files[def_idx..] {
                    if d.before_tab >= insert_at {
                        d.before_tab += 1;
                    }
                }
            } else {
                self.tabs.push(tab);
                self.active = self.tabs.len() - 1;
            }
        }
        self.page = None;
        self.deferred_files.retain(|d| d.path != requested && d.path != canonical);
        sh.settings.add_recent(canonical);
    }

    /// Applies explicit-save hygiene (format on save, trim trailing whitespace, insert final newline)
    /// when configured for the tab's effective scope. Never runs for recovery journals or binary codecs.
    pub(super) fn apply_save_hygiene(&mut self, index: usize, sh: &Shared) {
        let remaining = self.open_limit(sh);
        let Some(tab) = self.tabs.get_mut(index) else { return };
        if tab.codec.is_some() {
            return;
        }
        tab.set_edit_budget(remaining);
        let eff = sh.settings.effective_editor(tab.path(), &tab.settings_type());
        if eff.format_on_save == Some(true) && !tab.is_large() && tab.format.can_format() {
            let current = tab.text();
            if let Ok(formatted) = tab.format.format(&current) {
                if formatted != current {
                    tab.replace_text(&formatted);
                }
            }
        }
        if eff.trim_trailing_whitespace_on_save == Some(true) && !tab.is_large() {
            tab.trim_trailing();
        }
        if eff.insert_final_newline == Some(true) {
            let len = tab.doc.buffer().len();
            if len > 0 && tab.doc.buffer().slice_string(len - 1..len) != "\n" {
                let _ = tab.replace_byte_range(len..len, "\n");
            }
        }
    }

    /// Saves tab `index`; returns true when it ended up saved. With the in-house dialog, "Save as" answers later:
    /// this returns false and the save completes when the dialog is accepted.
    pub fn save_tab(&mut self, index: usize, save_as: bool, sh: &mut Shared) -> bool {
        if self.has_dialog() || self.has_save_pending() {
            return false;
        }
        if !save_as && self.tabs[index].path().is_some() {
            self.start_save_path(index, None, sh)
        } else {
            self.ask_save_path(index, sh);
            false
        }
    }

    /// Reports the result of a save to the user; true when the tab is now saved.
    pub(super) fn finish_save(&mut self, index: usize, outcome: SaveOutcome, save_as: bool, sh: &mut Shared) -> bool {
        match outcome {
            SaveOutcome::Saved => {
                self.clear_save_failure(self.tabs[index].uid);
                if let Some(p) = self.tabs[index].path().map(ToOwned::to_owned) {
                    sh.settings.add_recent(&p);
                }
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                self.side.git.request_refresh();
                true
            }
            SaveOutcome::NeedsPath => false,
            SaveOutcome::SavedOlderRevision => {
                self.toast("Saved an earlier version. The current tab was kept open.");
                false
            }
            SaveOutcome::Conflict => {
                self.active = index;
                self.toast("File changed on disk — choose Reload or Keep mine, then save again.");
                false
            }
            SaveOutcome::LossyUnconfirmed | SaveOutcome::CodecLossyUnconfirmed => {
                self.active = index;
                let tab = &self.tabs[index];
                let summary = if let Some(codec) = &tab.codec {
                    codec.banner_summary()
                } else {
                    String::from("This file contains invalid text bytes. Overwriting it replaces those bytes with �.")
                };
                self.prompt = Some(super::Prompt::LossySave {
                    uid: tab.uid,
                    revision: tab.revision,
                    path: tab.path().map(ToOwned::to_owned),
                    title: tab.title(),
                    summary,
                });
                false
            }
            SaveOutcome::Failed(e) => {
                let message = crate::i18n::tr("banner.save_failed", "Save failed: {error}").replace("{error}", &e);
                self.set_save_failure(self.tabs[index].uid, message, save_as);
                false
            }
        }
    }

    /// Saves every dirty tab; returns true if none are left dirty.
    pub fn save_all(&mut self, sh: &mut Shared) -> bool {
        self.save_all_then(false, sh)
    }

    pub(super) fn save_all_then(&mut self, close_window: bool, sh: &mut Shared) -> bool {
        if self.has_dialog() || self.has_save_pending() {
            return false;
        }
        self.save_flow_failed = false;
        for i in 0..self.tabs.len() {
            if self.tabs[i].is_dirty() && !self.save_tab(i, false, sh) {
                self.wait_for_save(i, Some(super::dialogs::SaveContinuation::SaveAll { close_window }));
                return false;
            }
        }
        if close_window {
            self.closed = true;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_session_paths_are_preserved_until_successful_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "important notes").unwrap();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.set_deferred_files(vec![path.clone()]);
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut shared = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: DOCUMENT_BUDGET,
        };
        window.open_path(&path, &mut shared);
        assert!(window.tab().path().is_none());
        assert_eq!(window.session_state().files, vec![path.clone()]);
        assert_eq!(window.deferred_files.iter().map(|d| d.path.clone()).collect::<Vec<_>>(), vec![path.clone()]);
        shared.other_document_bytes = 0;
        window.open_path(&path, &mut shared);
        assert_eq!(window.tab().text(), "important notes");
        assert!(window.deferred_files.is_empty());
        assert_eq!(window.session_state().files.len(), 1);
    }

    #[test]
    fn activating_deferred_tabs_preserves_exact_tab_order_and_session_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let root = app_io::files::canonicalize_clean(dir.path()).unwrap();
        let paths: Vec<_> = ["a.txt", "b.txt", "c.txt", "d.txt"]
            .into_iter()
            .map(|name| {
                let p = root.join(name);
                std::fs::write(&p, name).unwrap();
                p
            })
            .collect();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.set_deferred_files(paths.clone());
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

        // Simulate restoring a session where tab 2 (c.txt) was active.
        window.open_path(&paths[2], &mut shared);
        assert_eq!(window.session_state().files, paths);
        assert_eq!(window.tabs.iter().filter_map(|t| t.path()).collect::<Vec<_>>(), vec![paths[2].as_path()]);

        // Activate deferred tabs in arbitrary order (d, a, b) and verify strip & session order never shift.
        window.open_path(&paths[3], &mut shared);
        assert_eq!(window.session_state().files, paths);
        assert_eq!(
            window.tabs.iter().filter_map(|t| t.path()).collect::<Vec<_>>(),
            vec![paths[2].as_path(), paths[3].as_path()]
        );

        window.open_path(&paths[0], &mut shared);
        assert_eq!(window.session_state().files, paths);
        assert_eq!(
            window.tabs.iter().filter_map(|t| t.path()).collect::<Vec<_>>(),
            vec![paths[0].as_path(), paths[2].as_path(), paths[3].as_path()]
        );

        window.open_path(&paths[1], &mut shared);
        assert!(window.deferred_files.is_empty());
        assert_eq!(window.session_state().files, paths);
        assert_eq!(window.tabs.iter().filter_map(|t| t.path().map(ToOwned::to_owned)).collect::<Vec<_>>(), paths);
        assert_eq!(window.active, 1);
    }

    #[test]
    fn a_failed_save_becomes_a_banner_with_retry_and_save_as() {
        use crate::tab::SaveOutcome;
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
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
        assert!(!w.finish_save(0, SaveOutcome::Failed("permission denied".into()), false, &mut sh));
        let notice = w.notice.as_ref().expect("a banner, not just a toast");
        assert_eq!(notice.failed_save, Some((w.tab().uid, false)));
        assert!(notice.text.contains("Save failed: permission denied"));
        assert!(w.finish_save(0, SaveOutcome::Saved, false, &mut sh));
        assert!(w.notice.is_none());
    }
}
