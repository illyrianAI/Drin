//! Move document ownership between windows. Closing a tab is deliberately a different operation.
use super::EditorWindow;
use crate::tab::Tab;

impl EditorWindow {
    pub(crate) fn drag_preview_rect(&self) -> Option<egui::Rect> {
        crate::panels::tab_drop::tab_rect(self.open_jobs.context.as_ref()?, self.begin_drag?)
    }
    pub(crate) fn can_begin_drag(&self) -> bool {
        !cfg!(target_os = "android") && !self.transfer_blocked() && self.open_jobs.paths().next().is_none()
    }
    pub(crate) fn can_drag_window(&self) -> bool {
        self.tabs.len() == 1
            && !self.settings_open
            && self.viewer.is_none()
            && self.ext_details.is_none()
            && !self.has_git_diff_tabs()
            && self.deferred_files.is_empty()
            && self.open_jobs.paths().next().is_none()
    }
    pub(crate) fn request_repaint(&self) {
        if let Some(ctx) = &self.open_jobs.context {
            ctx.request_repaint();
        }
    }
    pub(crate) fn attach_context(&mut self, ctx: &egui::Context) {
        self.open_jobs.context = Some(ctx.clone());
    }
    pub(crate) fn drop_before(&self, pos: egui::Pos2) -> Option<Option<u64>> {
        crate::panels::tab_drop::before(self.open_jobs.context.as_ref()?, pos)
    }

    pub(crate) fn reorder_dropped(&mut self, uid: u64, before: Option<u64>) {
        if before == Some(uid) {
            return;
        }
        let Some(from) = self.tabs.iter().position(|t| t.uid == uid) else { return };
        let active = self.tabs.get(self.active).map(|t| t.uid);
        let tab = self.tabs.remove(from);
        let pinned = self.tabs.iter().take_while(|t| t.pinned).count();
        let index = before.and_then(|id| self.tabs.iter().position(|t| t.uid == id)).unwrap_or(self.tabs.len());
        let index = if tab.pinned { index.min(pinned) } else { index.max(pinned) };
        self.tabs.insert(index, tab);
        if let Some(index) = self.tabs.iter().position(|t| Some(t.uid) == active) {
            self.active = index;
        }
    }

    pub(crate) fn accepts_external(&self, count: usize) -> bool {
        !self.transfer_blocked()
            && self.open_jobs.paths().count().saturating_add(count) <= super::files::MAX_LOADED_TABS
    }

    pub(crate) fn opening_path(&self, path: &std::path::Path) -> bool {
        self.open_jobs.paths().any(|p| p == path)
    }

    pub(crate) fn activate_document(&mut self, index: usize) {
        self.active = index.min(self.tabs.len().saturating_sub(1));
        self.page = None;
        self.touch_mru();
        if let Some(ctx) = &self.open_jobs.context {
            self.focus_editor(ctx);
            ctx.request_repaint();
        }
    }

    pub(crate) fn transfer_blocked(&self) -> bool {
        self.closed
            || self.window_close_blocked()
            || self.has_dialog()
            || self.prompt.is_some()
            || self.save_continuation.is_some()
            || self.extension_transfer_blocked()
    }

    #[cfg(feature = "plugins")]
    fn extension_transfer_blocked(&self) -> bool {
        self.ext.transfer_blocked()
    }
    #[cfg(not(feature = "plugins"))]
    fn extension_transfer_blocked(&self) -> bool {
        false
    }

    pub(crate) fn can_receive_tab(&self) -> bool {
        !self.transfer_blocked() && self.tabs.len() < super::files::MAX_LOADED_TABS
    }

    pub(crate) fn take_transferred(&mut self, uid: u64, destination: &mut EditorWindow) -> bool {
        if self.transfer_blocked() || !destination.can_receive_tab() {
            return false;
        }
        let Some(index) = self.tabs.iter().position(|t| t.uid == uid) else { return false };
        let tab = self.tabs.remove(index);
        self.shift_deferred_on_remove(index);
        // Egui stores the small editor's selection and scroll inside the context, not the document.
        if let (Some(from), Some(to)) = (&self.open_jobs.context, &destination.open_jobs.context) {
            let id = crate::editor_view::widget_id(uid);
            if let Some(state) = egui::text_edit::TextEditState::load(from, id) {
                state.store(to, id);
            }
            crate::editor_view::forget_widget_state(from, uid);
        }
        if let Some(ctx) = &self.open_jobs.context {
            crate::preview::forget_tab(ctx, uid);
            crate::doc_view::forget_tab(ctx, uid);
        }
        self.mru_tabs.retain(|&id| id != uid);
        self.dismissed_tab_suggestions.retain(|(id, _)| *id != uid);
        self.clear_save_failure(uid);
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.split_editor &= self.tabs.len() > 1;
        self.closed = self.tabs.is_empty()
            && self.deferred_files.is_empty()
            && self.open_jobs.paths().next().is_none()
            && !self.settings_open
            && self.viewer.is_none()
            && self.ext_details.is_none()
            && !self.has_git_diff_tabs();
        if !self.tabs.is_empty() {
            self.welcome_dismissed = true;
            if self.page == Some(super::Page::Welcome) {
                self.page = None;
            }
        }
        self.ensure_tab();
        destination.insert_transferred(tab);
        true
    }

    fn insert_transferred(&mut self, mut tab: Tab) {
        if self.tabs.len() == 1 && self.page == Some(super::Page::Welcome) && Self::is_pristine_untitled(&self.tabs[0])
        {
            self.closed_uids.push(self.tabs[0].uid);
            self.tabs.clear();
        }
        // Context-specific font/layout caches cannot be reused by the destination renderer.
        tab.layout_cache = None;
        // The old workers wake the source egui context. Rebuild in the new one.
        tab.release_preview();
        tab.cancel_sandboxed_check();
        tab.caret_rect = None;
        if tab.path().is_none() && self.tabs.iter().any(|t| t.path().is_none() && t.untitled_n == tab.untitled_n) {
            tab.untitled_n = self.take_untitled();
        }
        let is_pinned = tab.pinned;
        let pinned = self.tabs.iter().take_while(|t| t.pinned).count();
        let index = if is_pinned { pinned } else { self.tabs.len() };
        self.tabs.insert(index, tab);
        if is_pinned {
            for d in &mut self.deferred_files {
                if d.before_tab >= index {
                    d.before_tab += 1;
                }
            }
        }
        self.activate_document(index);
    }
}
