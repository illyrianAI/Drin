//! Worktree changes coordinate with saves and clean-tab reloads across all Drin windows.

use super::EditorWindow;
use crate::{i18n::tr, panels::modal, shared::Shared};
use app_io::ExternalChange;
use egui::Context;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct State {
    scopes: Vec<PathBuf>,
    file_jobs: bool,
    saving: Option<PathBuf>,
    pub(super) save_request: Option<PathBuf>,
    pub(super) finished: Option<PathBuf>,
    #[cfg(test)]
    pub(super) force_confirming_for_test: bool,
}

pub(super) fn affects(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        || path.canonicalize().is_ok_and(|path| path.starts_with(root))
        || path.parent().is_some_and(|path| path.canonicalize().is_ok_and(|path| path.starts_with(root)))
}

impl EditorWindow {
    pub(crate) fn resolving_git_conflict(&self) -> bool {
        self.side.mode == crate::panels::side::SideMode::SourceControl && self.side.git.resolving_conflict()
    }

    pub(crate) fn confirming_git_worktree_change(&self) -> bool {
        #[cfg(test)]
        if self.git_worktree.force_confirming_for_test {
            return true;
        }
        self.side.git.pending_worktree_change.is_some()
    }

    pub(crate) fn prepare_git_frame(&mut self, scopes: Vec<PathBuf>, file_jobs: bool) {
        self.side.search.set_write_blocked(!scopes.is_empty());
        self.git_worktree.scopes = scopes;
        self.git_worktree.file_jobs = file_jobs;
    }

    pub(crate) fn git_file_job(&self) -> bool {
        self.document_job_pending() || self.git_worktree.saving.is_some() || self.side.search.writing()
    }

    pub(crate) fn take_git_save_request(&mut self) -> Option<PathBuf> {
        self.git_worktree.save_request.take()
    }

    pub(crate) fn take_git_worktree_change(&mut self) -> Option<PathBuf> {
        self.git_worktree.finished.take()
    }

    pub(crate) fn save_git_tabs(&mut self, root: &Path, sh: &mut Shared) {
        self.git_worktree.saving = Some(root.to_owned());
        self.advance_git_save(sh);
    }

    pub(super) fn advance_git_save(&mut self, sh: &mut Shared) {
        if self.has_save_pending() {
            return;
        }
        let Some(root) = self.git_worktree.saving.take() else { return };
        if self.save_flow_failed || self.dialog.is_some() {
            return;
        }
        while let Some(index) =
            self.tabs.iter().position(|tab| tab.is_dirty() && tab.path().is_some_and(|path| affects(&root, path)))
        {
            if self.save_tab(index, false, sh) {
                continue;
            }
            if self.has_save_pending() {
                self.git_worktree.saving = Some(root);
            }
            return;
        }
    }

    pub(crate) fn refresh_git_worktree(&mut self, root: &Path) {
        for index in 0..self.tabs.len() {
            let tab = &mut self.tabs[index];
            if tab.path().is_some_and(|path| affects(root, path))
                && tab.check_external() == Some(ExternalChange::Modified)
                && !tab.is_dirty()
            {
                self.queue_reload(index);
            }
        }
        self.request_repaint();
    }

    pub(super) fn show_git_worktree_change(&mut self, ctx: &Context, sh: &Shared) {
        if let Some(checkout) = self.side.git.pending_worktree_change.as_mut().filter(|checkout| !checkout.armed) {
            // The next application frame collects dirty paths from all windows.
            checkout.armed = true;
            ctx.request_repaint();
            return;
        }
        let Some(checkout) = self.side.git.pending_worktree_change.as_ref() else { return };
        let root = &checkout.scope;
        let unsaved = sh.dirty_paths.iter().any(|path| affects(root, path))
            || self.tabs.iter().any(|tab| tab.is_dirty() && tab.path().is_some_and(|path| affects(root, path)));
        let writing = self.git_worktree.file_jobs || self.git_file_job();
        let updating = self.git_worktree.scopes.iter().any(|scope| root.starts_with(scope) || scope.starts_with(root));
        let ready = self.side.git.worktree_available() && !writing && !updating;
        let mut save = false;
        let mut cancel = false;
        let mut confirm = false;
        use crate::panels::source_control::WorktreeChange;
        let (title, button, save_first) = match checkout.kind {
            WorktreeChange::SwitchBranch => (
                tr("scm.switch_branch", "Switch Git branch"),
                tr("scm.switch", "Switch"),
                tr("scm.switch_unsaved", "Save affected tabs across all windows before switching."),
            ),
            WorktreeChange::CreateStash => (
                tr("scm.stash_create", "Stash tracked changes"),
                tr("scm.stash_confirm", "Stash"),
                tr("scm.stash_unsaved", "Save affected tabs across all windows before stashing."),
            ),
            WorktreeChange::ApplyStash => (
                tr("scm.stash_apply_title", "Apply stash"),
                tr("scm.stash_apply", "Apply"),
                tr("scm.stash_apply_unsaved", "Save affected tabs across all windows before applying the stash."),
            ),
            WorktreeChange::Merge => (
                tr("scm.merge_title", "Merge Git ref"),
                tr("scm.merge_confirm", "Merge"),
                tr("scm.merge_unsaved", "Save affected tabs across all windows before merging."),
            ),
            WorktreeChange::Remove => (
                tr("scm.remove_worktree_title", "Remove linked worktree"),
                tr("scm.remove_worktree", "Remove"),
                tr(
                    "scm.remove_worktree_unsaved",
                    "Save affected tabs across all windows before removing this worktree.",
                ),
            ),
        };
        let response = egui::Modal::new(egui::Id::unique("drin-git-checkout")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 32.0).clamp(280.0, 460.0));
            if modal::title_bar(ui, &title) {
                cancel = true;
            }
            ui.label(egui::RichText::new(&checkout.detail).monospace().size(12.5).strong());
            ui.label(root.display().to_string());
            if matches!(checkout.kind, WorktreeChange::Remove) {
                ui.label(tr(
                    "scm.remove_worktree_recovery",
                    "The checkout files will be moved to a sibling recovery folder. Git metadata will be removed.",
                ));
            }
            if unsaved {
                ui.label(save_first);
                save = ui
                    .add_enabled(ready, egui::Button::new(tr("scm.switch_save_tabs", "Save affected tabs")))
                    .clicked();
            } else if !ready {
                ui.label(tr("scm.switch_wait", "Wait for the current file or Git operation."));
            }
            modal::footer(ui, &tr("app.esc_cancels", "Esc cancels"), |ui| {
                if matches!(checkout.kind, WorktreeChange::Remove) {
                    cancel |= modal::plain(ui, &tr("status.cancel", "Cancel"));
                    confirm = ui.add_enabled_ui(ready && !unsaved, |ui| modal::destructive(ui, &button)).inner;
                } else {
                    confirm = ui.add_enabled_ui(ready && !unsaved, |ui| modal::primary(ui, &button)).inner;
                    cancel |= modal::plain(ui, &tr("status.cancel", "Cancel"));
                }
            });
        });
        if response.should_close() {
            cancel = true;
        }
        if save {
            self.git_worktree.save_request = Some(root.clone());
        }
        if confirm {
            self.side.git.confirm_worktree_change(ctx);
        } else if cancel {
            self.side.git.pending_worktree_change = None;
        }
        if writing || updating || save {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    pub(super) fn git_path_blocked(&self, path: &Path) -> bool {
        self.git_worktree
            .scopes
            .iter()
            .map(PathBuf::as_path)
            .chain(self.git_worktree_scope())
            .any(|root| affects(root, path))
    }
}
