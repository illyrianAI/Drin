//! Read-only Git comparisons in the editor tab strip.

use super::{compare_view, EditorWindow, Page};
use crate::panels::source_control::GitReview;
use crate::{
    actions::{Action, Actions},
    i18n::tr,
    panels::tabs_bar::PageTab,
};
use compare_view::{CompareView, Request, Source};
use egui::Ui;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Tabs {
    pub(super) entries: BTreeMap<u64, Review>,
    next_id: u64,
    return_to: Option<Page>,
    reveal: Option<u64>,
}

pub(super) struct Review {
    key: Option<GitReview>,
    view: CompareView,
    dock: compare_view::Dock,
    bytes: usize,
    pending_refresh: bool,
}

impl EditorWindow {
    pub(super) fn show_git_review(
        &mut self,
        label: String,
        patch: String,
        single_file: bool,
        review: Option<GitReview>,
    ) {
        if !single_file {
            self.open_report(&format!("# {label}\n{patch}"), 0);
            return;
        }
        let mut view = match CompareView::from_git_patch(label, patch, review.clone()) {
            Ok(view) => view,
            Err((label, patch)) => {
                self.open_report(&format!("# {label}\n{patch}"), 0);
                return;
            }
        };
        let existing = self.git_diffs.entries.iter().find_map(|(&id, tab)| {
            let (key, open) = (review.as_ref()?, tab.key.as_ref()?);
            (key.repository == open.repository && key.path == open.path && key.kind == open.kind).then_some(id)
        });
        let bytes = retained_bytes(&view);
        let other_bytes: usize =
            self.git_diffs.entries.iter().filter(|(&id, _)| Some(id) != existing).map(|(_, tab)| tab.bytes).sum();
        if other_bytes + bytes > editor_core::diff::MAX_DIFF_BYTES
            || existing.is_none() && self.git_diffs.entries.len() >= super::files::MAX_LOADED_TABS
        {
            self.toast(tr("scm.diff_tab_limit", "Close a Git diff tab before opening another comparison."));
            return;
        }
        let id = existing.unwrap_or_else(|| {
            self.git_diffs.next_id += 1;
            self.git_diffs.next_id
        });
        let mut dock = compare_view::Dock::new(&view);
        if let Some(prev) = self.git_diffs.entries.get(&id) {
            dock.scroll_id = prev.dock.scroll_id;
            view.inline_mode = prev.view.inline_mode;
        }
        self.git_diffs.entries.insert(id, Review { key: review, view, dock, bytes, pending_refresh: false });
        self.activate_git_diff(id);
    }

    pub(super) fn activate_git_diff(&mut self, id: u64) {
        if self.git_diffs.entries.contains_key(&id) {
            if !matches!(self.page, Some(Page::GitDiff(_))) {
                self.git_diffs.return_to = self.page.clone();
            }
            self.page = Some(Page::GitDiff(id));
            self.git_diffs.reveal = Some(id);
            self.page_seen = (self.active, self.tabs.len());
        }
    }

    pub(super) fn close_git_diff(&mut self, id: u64) {
        let item = self.take_git_diff(id);
        if item.is_none() || self.page != Some(Page::GitDiff(id)) {
            return;
        }
        if let Some((&next, _)) =
            self.git_diffs.entries.range(id..).next().or_else(|| self.git_diffs.entries.last_key_value())
        {
            self.activate_git_diff(next);
            return;
        }
        self.page = self.git_diffs.return_to.take().filter(|page| match page {
            Page::Viewer => self.viewer.is_some(),
            Page::Settings => self.settings_open,
            Page::Welcome => !self.welcome_dismissed && crate::panels::welcome::applies(&self.tabs),
            Page::ExtDetails(id) => self.ext_details.as_ref() == Some(id),
            Page::GitDiff(_) => false,
        });
        if self.page.is_none() && !self.welcome_dismissed && crate::panels::welcome::applies(&self.tabs) {
            self.page = Some(Page::Welcome);
        }
    }

    fn take_git_diff(&mut self, id: u64) -> Option<Review> {
        let item = self.git_diffs.entries.remove(&id)?;
        if let Some((ctx, scroll)) = self.open_jobs.context.as_ref().zip(item.dock.scroll_id) {
            ctx.data_mut(|data| data.remove::<egui::scroll_area::State>(scroll));
        }
        memtrim::after_work(item.bytes.max(256 * 1024));
        Some(item)
    }

    pub(super) fn git_diff_title(&self, id: u64) -> Option<String> {
        self.git_diffs.entries.get(&id).map(|item| item.view.label.clone())
    }

    pub(super) fn add_git_diff_pages(&mut self, pages: &mut Vec<PageTab>) {
        let reveal = self.git_diffs.reveal.take();
        for (&id, item) in &self.git_diffs.entries {
            let label = item
                .key
                .as_ref()
                .map_or(item.view.label.as_str(), |_| item.view.label.rsplit('/').next().unwrap_or(&item.view.label));
            pages.push(PageTab {
                badge: Some(if item.key.as_ref().is_some_and(|key| key.kind == git_companion::DiffKind::Staged) {
                    "INDEX"
                } else {
                    "DIFF"
                }),
                title: label.to_owned(),
                tooltip: item.view.label.clone().into(),
                selected: self.page == Some(Page::GitDiff(id)),
                reveal: reveal == Some(id),
                activate: Action::ActivateGitDiff(id),
                close: Some(Action::CloseGitDiff(id)),
            });
        }
    }

    pub(super) fn draw_git_diff(&mut self, ui: &mut Ui, id: u64, actions: &mut Actions) {
        // Trigger in-place diff refresh after ApplyPartial finishes.
        let refresh_req = self.git_diffs.entries.get(&id).and_then(|item| {
            if item.pending_refresh && self.side.git.worktree_available() {
                item.key.clone().map(|key| (key, item.view.label.clone()))
            } else {
                None
            }
        });
        if let Some((key, label)) = refresh_req {
            if let Some(item) = self.git_diffs.entries.get_mut(&id) {
                item.pending_refresh = false;
            }
            self.side.git.refresh_diff(ui.ctx(), &key, label);
        }

        // If the refreshed diff came back empty (all hunks applied), clear the view in place.
        if let Some(item) = self.git_diffs.entries.get_mut(&id) {
            if item.key.as_ref().is_some_and(|key| self.side.git.take_empty_diff(key)) {
                item.view.rows.clear();
                item.view.hunk_rows.clear();
                item.view.inline_rows.clear();
                item.view.changes = 0;
                item.view.staging = None;
            }
        }

        let Some(item) = self.git_diffs.entries.get_mut(&id) else { return };
        let request = ui.push_id(id, |ui| compare_view::show_docked(ui, &mut item.view, &mut item.dock)).inner;
        if item.dock.open_file_requested {
            if let Some(path) = item.view.file_path.clone() {
                actions.push(Action::OpenPath(path));
            }
        }
        match request {
            Request::Unified => {
                if self.tabs.len() >= super::files::MAX_LOADED_TABS {
                    self.toast("Close a tab before opening a comparison");
                    return;
                }
                if let Some(item) = self.take_git_diff(id) {
                    if let Source::GitPatch(patch) = item.view.source {
                        self.open_report(&format!("# {}\n{patch}", item.view.label), 0);
                        self.page = None;
                    }
                }
            }
            Request::ApplyGitSelection(selection) => {
                let applied = if let Some(staging) = &item.view.staging {
                    self.side.git.apply_partial(ui.ctx(), &staging.review, staging.digest.clone(), selection)
                } else {
                    false
                };
                if applied {
                    // Keep the diff tab open and auto-refresh in place once ApplyPartial finishes.
                    item.pending_refresh = true;
                } else {
                    self.toast(tr("scm.selection_unavailable", "Wait for Git or reopen the current diff."));
                }
            }
            Request::Close | Request::None => {}
        }
    }
}

fn retained_bytes(view: &CompareView) -> usize {
    let source = match &view.source {
        Source::GitPatch(patch) => patch.capacity(),
        Source::Buffers { .. } => 0,
    };
    source
        + view.rows.capacity() * std::mem::size_of::<compare_view::Row>()
        + view.rows.iter().map(|row| row.old.capacity() + row.new.capacity()).sum::<usize>()
}
