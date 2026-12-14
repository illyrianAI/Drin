//! The window's extension entry points, so command dispatch needs no feature switches: builds without the
//! extension system answer with a message instead.

use super::EditorWindow;
use crate::{actions::ExtAction, commands::Command, shared::Shared};

impl EditorWindow {
    /// A document can replace the Welcome placeholder before the next UI frame.
    pub(super) fn page_showing(&self) -> bool {
        match self.page {
            Some(super::Page::Welcome) => crate::panels::welcome::applies(&self.tabs),
            Some(_) => true,
            None => false,
        }
    }

    pub(super) fn run_extension_command(&mut self, cmd: Command, sh: &mut Shared) {
        #[cfg(feature = "plugins")]
        self.ext_command(cmd, sh);
        #[cfg(not(feature = "plugins"))]
        {
            let _ = (cmd, sh);
            self.toast("This build of Drin does not include extensions.");
        }
    }

    pub(super) fn apply_ext_action(&mut self, action: ExtAction, sh: &mut Shared) {
        #[cfg(feature = "plugins")]
        self.ext_action(action, sh);
        #[cfg(not(feature = "plugins"))]
        let _ = (action, sh);
    }

    /// Per frame: collect finished extension work and draw the install dialog.
    pub(super) fn ext_frame(&mut self, ctx: &egui::Context, sh: &Shared) {
        #[cfg(feature = "plugins")]
        {
            self.sync_ext_lifecycle();
            self.poll_ext_jobs(ctx, sh);
            self.poll_completion();
            self.poll_insight(ctx);
            self.poll_spell(ctx, sh.settings);
            self.show_ext_consent(ctx);
            self.show_completion(ctx, sh);
        }
        #[cfg(not(feature = "plugins"))]
        let _ = (ctx, sh);
    }

    #[cfg(not(feature = "plugins"))]
    pub(crate) fn ext_file_chosen(&mut self, _development: bool, _path: std::path::PathBuf) {}

    /// Inserts snippet `handle` at the caret (replacing the selection) as one undo step.
    pub(super) fn insert_snippet(&mut self, handle: u32, sh: &Shared) {
        #[cfg(feature = "plugins")]
        {
            if self.page_showing() || self.tab().native_doc.is_some() {
                self.toast("Snippets require a text document.");
                return;
            }
            let Some(snippet) = crate::ext::snippets().iter().find(|s| s.handle == handle).cloned() else {
                self.toast("This snippet is no longer available.");
                return;
            };
            let limit = self.open_limit(sh);
            self.tab_mut().set_edit_budget(limit);
            if !self.tab_mut().insert_snippet(&snippet.body) {
                self.toast("The snippet does not fit the document memory budget.");
            }
        }
        #[cfg(not(feature = "plugins"))]
        let _ = (handle, sh);
    }

    /// Moves the caret to the start of 1-based `line` (clamped) and scrolls there; used by the Outline panel.
    pub(super) fn go_to_line(&mut self, line: usize) {
        let tab = self.tab_mut();
        let line = line.saturating_sub(1).min(tab.doc.buffer().len_lines().saturating_sub(1));
        let at = tab.doc.buffer().line_start(line);
        tab.caret = at..at;
        tab.pending_select = Some(at..at);
        tab.request_scroll();
    }

    /// Status-bar items from status providers.
    pub(super) fn ext_status(&self) -> &[crate::panels::statusbar::ExtStatusItem] {
        #[cfg(feature = "plugins")]
        return &self.ext.insight.status;
        #[cfg(not(feature = "plugins"))]
        &[]
    }

    /// Cloning the pointer keeps the provider rows available through the frame.
    pub(super) fn ext_outline_snapshot(&self) -> Option<std::sync::Arc<Vec<crate::panels::outline::OutlineRow>>> {
        #[cfg(feature = "plugins")]
        return (!self.ext.insight.outline.is_empty()).then(|| self.ext.insight.outline.clone());
        #[cfg(not(feature = "plugins"))]
        None
    }

    #[cfg(all(test, feature = "plugins"))]
    pub(super) fn ext_outline(&self) -> &[crate::panels::outline::OutlineRow] {
        &self.ext.insight.outline
    }

    /// While the completion popup is open it takes Up/Down/Enter/Tab/Escape.
    pub(super) fn ext_keys(&mut self, ctx: &egui::Context, sh: &Shared) {
        #[cfg(feature = "plugins")]
        self.completion_keys(ctx, sh);
        #[cfg(not(feature = "plugins"))]
        let _ = (ctx, sh);
    }

    /// Whether an extension dialog currently owns the keyboard.
    pub(super) fn ext_dialog_open(&self) -> bool {
        #[cfg(feature = "plugins")]
        return self.ext.consent.is_some();
        #[cfg(not(feature = "plugins"))]
        false
    }
}
