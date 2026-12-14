//! Executes commands and actions against the window.

use super::{EditorWindow, Prompt};
use crate::{
    actions::{Action, Actions},
    commands::Command,
    shared::Shared,
    tab::{comment_prefix, LineOp, Tab, Transform},
};
use app_io::ExternalChange;
use formats::registry;

impl EditorWindow {
    fn line_op(&mut self, op: LineOp, settings: &app_io::Settings) {
        let tab = self.tab_mut();
        let prefix = comment_prefix(tab.path().and_then(|p| p.extension()).and_then(|e| e.to_str()), tab.format.id());
        if !tab.line_op(op, &prefix, tab.editor_settings(settings)) {
            self.toast("No change, or line selection exceeds the operation budget.");
        }
    }

    pub(super) fn apply_all(&mut self, actions: Actions, sh: &mut Shared) {
        for action in actions {
            self.apply(action, sh);
        }
    }

    fn apply(&mut self, action: Action, sh: &mut Shared) {
        if self.drag_guard {
            return;
        }
        let limit = self.open_limit(sh);
        self.tab_mut().set_edit_budget(limit);
        match action {
            Action::Run(cmd) => self.run(cmd, sh),
            Action::RetrySave { uid, save_as } => {
                if let Some(index) = self.tabs.iter().position(|t| t.uid == uid) {
                    self.save_tab(index, save_as, sh);
                }
            }
            Action::TransferTab { uid, target } => self.transfers.push((uid, target)),
            Action::BeginTabDrag(uid) => {
                if self.can_begin_drag() {
                    if let Some(index) = self.tabs.iter().position(|t| t.uid == uid) {
                        self.activate_document(index);
                    }
                    self.begin_drag = Some(uid);
                }
            }
            Action::OpenPath(path) => {
                self.record_nav_location();
                self.open_path(&path, sh);
            }
            Action::OpenPathPreview(path) => {
                self.record_nav_location();
                self.open_path_preview(&path, sh);
            }
            Action::PromotePreviewTab(i) => {
                if let Some(tab) = self.tabs.get_mut(i) {
                    tab.preview_tab = false;
                }
            }
            Action::ForgetDeferred(path) => self.deferred_files.retain(|d| d.path != path),
            Action::OpenPathInNewWindow(path) if cfg!(target_os = "android") => self.open_path(&path, sh),
            Action::OpenPathInNewWindow(path) => sh.spawn.push(vec![path]),
            Action::OpenAt(path, range) => {
                self.record_nav_location();
                self.open_at(&path, Some(range), sh);
            }
            Action::SetFormat(id) => {
                if let Some(format) = registry::by_id(&id) {
                    let tab = self.tab_mut();
                    tab.format = format;
                    if !crate::preview::available(tab) {
                        tab.view_mode = app_io::editor_settings::ViewMode::Edit;
                    }
                    tab.invalidate_preview();
                }
            }
            Action::SetViewMode(mode) => {
                let tab = self.tab_mut();
                tab.view_mode =
                    if crate::preview::available(tab) { mode } else { app_io::editor_settings::ViewMode::Edit };
            }
            Action::PatchPreviewSource { uid, revision, range, replacement } => {
                let limit = self.open_limit(sh);
                let tab = self.tab_mut();
                if tab.uid == uid && tab.revision == revision {
                    tab.set_edit_budget(limit);
                    if !tab.replace_byte_range(range, &replacement) {
                        self.toast("Edit exceeds the document memory or 32 MiB input limit.");
                    }
                }
            }
            Action::Activate(i) => {
                let next = i.min(self.tabs.len().saturating_sub(1));
                let switched = next != self.active;
                if switched {
                    self.record_nav_location();
                }
                self.active = next;
                self.page = None;
                self.touch_mru();
                if switched {
                    self.poll_tab_external(self.active);
                }
            }
            Action::ActivateViewer => {
                if self.viewer.is_some() {
                    self.page = Some(super::Page::Viewer);
                }
            }
            Action::CloseViewer => {
                self.viewer = None;
                if self.page == Some(super::Page::Viewer) {
                    self.page = None;
                }
            }
            Action::ActivateSettings => {
                if self.settings_open {
                    self.page = Some(super::Page::Settings);
                }
            }
            Action::CloseSettings => {
                self.settings_open = false;
                if self.page == Some(super::Page::Settings) {
                    self.page = None;
                }
            }
            Action::ActivateWelcome => {
                if !self.welcome_dismissed && crate::panels::welcome::applies(&self.tabs) {
                    self.page = Some(super::Page::Welcome);
                }
            }
            Action::CloseWelcome => self.close_welcome(),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::ActivateGitDiff(id) => self.activate_git_diff(id),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::CloseGitDiff(id) => self.close_git_diff(id),
            Action::OpenExtDetails(id) => {
                self.side.ext.expanded = Some(id.clone());
                self.ext_details = Some(id.clone());
                self.page = Some(super::Page::ExtDetails(id));
            }
            Action::CloseExtDetails => {
                self.ext_details = None;
                self.side.ext.expanded = None;
                if matches!(self.page, Some(super::Page::ExtDetails(_))) {
                    self.page = None;
                }
            }
            Action::ToggleExtLog(ext_id) => {
                if let Some(id) = ext_id {
                    self.ext_log.open = true;
                    self.ext_log.filter_ext = Some(id.clone());
                    self.side.ext.log_for = Some(id);
                } else {
                    self.ext_log.open = false;
                    self.side.ext.log_for = None;
                }
            }
            Action::ToggleExtLogPanel => {
                if self.ext_log.open {
                    self.ext_log.open = false;
                    self.side.ext.log_for = None;
                } else {
                    self.ext_log.open = true;
                    #[cfg(feature = "plugins")]
                    let runtime_id = self.side.ext.expanded.as_deref().and_then(|id| {
                        crate::ext::runtime().and_then(|rt| rt.views().into_iter().find(|v| v.id == id).map(|v| v.id))
                    });
                    #[cfg(not(feature = "plugins"))]
                    let runtime_id: Option<String> = None;
                    self.ext_log.filter_ext = runtime_id.clone();
                    self.side.ext.log_for = runtime_id;
                }
            }
            Action::CloseTab(i) => self.request_close_tab(i),
            Action::CloseOtherTabs(i) => self.close_other_tabs(i),
            Action::CloseTabsToTheRight(i) => self.close_tabs_to_the_right(i),
            Action::CloseSavedTabs => self.close_saved_tabs(),
            Action::TogglePinTab(i) => self.toggle_pin_tab(i),
            Action::CompareTabWith(i) => self.compare_with_tab(i),
            Action::MoveTab { index, delta } => self.move_tab(index, delta),
            Action::FocusEditor => {
                if let Some(ctx) = self.open_jobs.context.clone() {
                    self.focus_editor(&ctx);
                }
            }
            Action::ReloadActive => self.reload_active(sh),
            Action::KeepMineActive => self.tab_mut().keep_mine(),
            Action::SetEncoding(e) => {
                let tab = self.tab_mut();
                if tab.native_doc.is_none() && tab.doc.encoding != e {
                    tab.doc.set_encoding(e);
                    tab.touch();
                }
            }
            Action::SetLineEnding(l) => {
                let tab = self.tab_mut();
                if tab.native_doc.is_none() && tab.doc.line_ending != l {
                    tab.doc.set_line_ending(l);
                    tab.touch();
                }
            }
            Action::SetIndentation(ind) => {
                sh.settings.indentation = ind;
            }
            Action::SetTabWidth(w) => {
                sh.settings.tab_width = w.clamp(1, app_io::editor_settings::MAX_TAB_WIDTH);
            }
            Action::ConvertIndentation { to_spaces } => {
                let width = self
                    .tab()
                    .editor_settings(sh.settings)
                    .tab_width
                    .unwrap_or(app_io::editor_settings::DEFAULT_TAB_WIDTH);
                let changed = self.tab_mut().convert_indentation(to_spaces, width);
                sh.settings.indentation = if to_spaces {
                    app_io::editor_settings::Indentation::Spaces
                } else {
                    app_io::editor_settings::Indentation::Tabs
                };
                self.toast(if changed {
                    if to_spaces {
                        "Converted indentation to spaces."
                    } else {
                        "Converted indentation to tabs."
                    }
                } else {
                    "No indentation changed, or document exceeds the line operation budget."
                });
            }
            Action::OpenScratchTab { text } => {
                if let Err(msg) = self.open_scratch(&text, limit) {
                    self.toast(msg);
                }
            }
            Action::InsertDocImage { uid, insert_at } => {
                self.start_insert_doc_image(uid, insert_at, sh);
            }
            Action::EditShortcut(cmd) => {
                self.settings_open = true;
                self.page = Some(super::Page::Settings);
                self.settings_state.focus_shortcut(cmd);
            }
            Action::CancelLoading => self.open_jobs.cancel(),
            Action::CancelFormatting => self.transform_job = None,
            Action::CancelExtCommand => self.cancel_ext_command(),
            Action::FindStep { forward } => self.find_step(forward),
            Action::ReplaceCurrent => {
                let replacement = self.find.replacement.clone();
                let scoped = self.find.selection_scope_for(&self.tabs[self.active]);
                if self.find.in_selection && scoped.is_none() {
                    self.toast("Selection changed; select text again to search in selection.");
                    return;
                }
                match self.find.searcher() {
                    Some(searcher) => {
                        let result = match scoped {
                            Some(scope) => {
                                self.tabs[self.active].replace_current_in_range(searcher, &replacement, scope)
                            }
                            None => self.tabs[self.active].replace_current(searcher, &replacement),
                        };
                        if let Err(error) = result {
                            self.toast(error.to_string());
                        }
                    }
                    None => self.report_search_problem(),
                }
            }
            Action::ReplaceAll => {
                let replacement = self.find.replacement.clone();
                let scope = self.find.selection_scope_for(&self.tabs[self.active]);
                if self.find.in_selection && scope.is_none() {
                    self.toast("Selection changed; select text again to search in selection.");
                    return;
                }
                match self.find.searcher() {
                    Some(searcher) => {
                        let res = match scope {
                            Some(range) => self.tabs[self.active].replace_all_in_range(searcher, &replacement, range),
                            None => self.tabs[self.active].replace_all(searcher, &replacement),
                        };
                        match res {
                            Ok(n) => self.toast(format!("Replaced {n} occurrence{}", if n == 1 { "" } else { "s" })),
                            Err(error) => self.toast(error.to_string()),
                        }
                    }
                    None => self.report_search_problem(),
                }
            }
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitCommitted => self.toast(crate::i18n::tr("scm.committed", "Commit created.")),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitReferenceCreated => self.toast(crate::i18n::tr("scm.ref_created", "Git reference created.")),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitReferenceDeleted => self.toast(crate::i18n::tr("scm.ref_deleted", "Git reference deleted.")),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitPickWorktreeFolder { root, repository, branch, id } => {
                let dir = self.side.tree.root.clone().or_else(|| sh.settings.workspace_root.clone());
                let title = crate::i18n::tr("scm.create_worktree", "Create linked worktree");
                self.start_dialog(
                    super::dialogs::Purpose::GitWorktree { root, repository, branch, id },
                    crate::dialog::Mode::Folder,
                    &title,
                    dir.as_deref(),
                    "",
                );
            }
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitWorktreeFinished { scope, result } => {
                use crate::actions::WorktreeOutcome;
                self.git_worktree.finished = Some(scope);
                match result {
                    Ok(WorktreeOutcome::BranchSwitched) => {
                        self.toast(crate::i18n::tr("scm.branch_switched", "Switched Git branch."));
                    }
                    Ok(WorktreeOutcome::StashCreated) => {
                        self.toast(crate::i18n::tr("scm.stash_created", "Stash created."));
                    }
                    Ok(WorktreeOutcome::StashApplied { conflicted: true }) => self.toast(crate::i18n::tr(
                        "scm.stash_apply_conflict",
                        "Stash applied with conflicts. Review the Changes pane.",
                    )),
                    Ok(WorktreeOutcome::StashApplied { conflicted: false }) => {
                        self.toast(crate::i18n::tr("scm.stash_applied", "Stash applied."));
                    }
                    Ok(WorktreeOutcome::Merge { outcome: git_companion::MergeOutcome::Ready }) => {
                        self.toast(crate::i18n::tr("scm.merge_ready", "Merge ready. Review the changes and commit."));
                    }
                    Ok(WorktreeOutcome::Merge { outcome: git_companion::MergeOutcome::Conflicted }) => {
                        self.toast(crate::i18n::tr(
                            "scm.merge_conflicted",
                            "Merge started with conflicts. Review the Changes pane.",
                        ));
                    }
                    Ok(WorktreeOutcome::Merge { outcome: git_companion::MergeOutcome::AlreadyUpToDate }) => {
                        self.toast(crate::i18n::tr("scm.merge_up_to_date", "Already up to date."));
                    }
                    Ok(WorktreeOutcome::WorktreeRemoved { archive }) => self.toast(format!(
                        "{} {}",
                        crate::i18n::tr("scm.worktree_removed", "Linked worktree removed. Files saved in"),
                        archive.display()
                    )),
                    Err(error) => self.toast(error),
                }
            }
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitSelectionFinished(result) => match result {
                Ok(()) => self.toast(crate::i18n::tr("scm.selection_applied", "Updated the index.")),
                Err(error) => self.toast(error),
            },
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Action::GitReviewReport { label, patch, single_file, review, generation } => {
                if crate::ext::runtime_key() == generation {
                    self.show_git_review(label, patch, single_file, review);
                }
            }
            Action::OpenSourceControl => {
                self.side.mode = crate::panels::side::SideMode::SourceControl;
                sh.settings.show_sidebar = true;
            }
            Action::Ext(action) => self.apply_ext_action(action, sh),
            Action::GoToLine(line) => {
                self.record_nav_location();
                self.go_to_line(line);
            }
            Action::GoToLineCol { line, col } => {
                self.record_nav_location();
                self.go_to_line_col(line, col);
            }
            Action::OpenAtLineCol { path, line, col } => {
                self.record_nav_location();
                self.open_file_at_line(&path, line, col, sh);
            }
            Action::FocusDockView(view_id) => {
                use app_io::settings::DockSlot;
                let default_slot = if view_id.starts_with("ext:") {
                    #[cfg(feature = "plugins")]
                    {
                        crate::ext::views()
                            .iter()
                            .find(|v| super::ext_views::dock_id(v) == view_id.as_ref())
                            .map(|v| match v.default_slot {
                                extensions::manifest::ViewSlot::Primary => DockSlot::Primary,
                                extensions::manifest::ViewSlot::Secondary => DockSlot::Secondary,
                                extensions::manifest::ViewSlot::Bottom => DockSlot::Bottom,
                            })
                            .unwrap_or(DockSlot::Primary)
                    }
                    #[cfg(not(feature = "plugins"))]
                    {
                        DockSlot::Primary
                    }
                } else {
                    sh.settings.dock_slot_for(view_id.as_ref())
                };
                let slot = sh.settings.dock_slot_for_with_default(view_id.as_ref(), default_slot);
                match slot {
                    DockSlot::Primary => {
                        sh.settings.show_sidebar = true;
                        if let Some(mode) = crate::panels::side::SideMode::from_id(view_id.as_ref()) {
                            self.side.mode = mode;
                            self.primary_override = None;
                        } else {
                            self.primary_override = Some(view_id);
                        }
                    }
                    DockSlot::Secondary => {
                        sh.settings.show_secondary_sidebar = true;
                        self.secondary_view = view_id;
                    }
                    DockSlot::Bottom => {
                        sh.settings.show_bottom_panel = true;
                        self.bottom_view = view_id;
                    }
                }
            }
            Action::FindInFolder(dir) => {
                if self.side.tree.root.as_deref() != Some(dir.as_path()) {
                    if let Some(root) = self.side.tree.root.as_deref() {
                        if let Ok(rel) = dir.strip_prefix(root) {
                            let rel_str = rel.to_string_lossy().replace('\\', "/");
                            self.side.search.include =
                                if rel_str.is_empty() { String::new() } else { format!("{rel_str}/**") };
                        } else {
                            self.side.tree.set_root(dir);
                            self.side.search.include.clear();
                        }
                    } else {
                        self.side.tree.set_root(dir);
                        self.side.search.include.clear();
                    }
                } else {
                    self.side.search.include.clear();
                }
                self.side.show_search();
                sh.settings.show_sidebar = true;
                self.primary_override = None;
            }
            Action::OpenTerminalAt(dir) => {
                #[cfg(not(target_os = "android"))]
                {
                    if !crate::builtins::terminal_enabled(sh.settings) {
                        self.toast("Enable the built-in Terminal extension in Extensions to use the terminal.");
                    } else {
                        self.reveal_terminal_dock(sh);
                        if let Some(ctx) = self.open_jobs.context.clone() {
                            if let Err(e) =
                                self.terminals.new_terminal(&ctx, sh.settings, None, Some(dir.as_path()), None)
                            {
                                self.toast(e.to_string());
                            }
                        }
                    }
                }
                #[cfg(target_os = "android")]
                {
                    let _ = dir;
                    self.toast("Integrated terminal is not available on Android.");
                }
            }
            Action::CompareWithPath(path) => self.compare_with_path(&path),
            Action::JumpToTabLine { tab_uid, line } => {
                self.record_nav_location();
                if let Some(idx) = self.tabs.iter().position(|t| t.uid == tab_uid) {
                    self.page = None;
                    self.active = idx;
                    self.touch_mru();
                    self.go_to_line(line);
                }
            }
            Action::MoveView { view, slot } => {
                use app_io::settings::DockSlot;
                if sh.settings.dock_slot_for(view.as_ref()) != slot {
                    let all_ids: Vec<&str> = crate::panels::side::ALL_DOCK_VIEWS.iter().map(|(id, _)| *id).collect();
                    sh.settings.move_view_to_slot(view.as_ref(), slot, None, &all_ids);
                } else {
                    sh.settings.view_locations.insert(view.as_ref().to_owned(), slot);
                }
                // Ensure the source dock never keeps rendering a view that moved away.
                if slot != DockSlot::Primary {
                    if self.primary_override.as_deref() == Some(view.as_ref()) {
                        self.primary_override = None;
                    }
                    if self.side.mode.id() == view.as_ref() {
                        if let Some((next_id, _)) = crate::panels::side::ALL_DOCK_VIEWS
                            .iter()
                            .find(|(id, _)| sh.settings.dock_slot_for(id) == DockSlot::Primary)
                        {
                            if let Some(m) = crate::panels::side::SideMode::from_id(next_id) {
                                self.side.mode = m;
                            } else {
                                self.primary_override = Some(std::borrow::Cow::Borrowed(next_id));
                            }
                        }
                    }
                }
                if slot != DockSlot::Secondary && self.secondary_view.as_ref() == view.as_ref() {
                    if let Some((next_id, _)) = crate::panels::side::ALL_DOCK_VIEWS
                        .iter()
                        .find(|(id, _)| sh.settings.dock_slot_for(id) == DockSlot::Secondary)
                    {
                        self.secondary_view = std::borrow::Cow::Borrowed(next_id);
                    } else {
                        sh.settings.show_secondary_sidebar = false;
                    }
                }
                if slot != DockSlot::Bottom && self.bottom_view.as_ref() == view.as_ref() {
                    if let Some((next_id, _)) = crate::panels::side::ALL_DOCK_VIEWS
                        .iter()
                        .find(|(id, _)| sh.settings.dock_slot_for(id) == DockSlot::Bottom)
                    {
                        self.bottom_view = std::borrow::Cow::Borrowed(next_id);
                    } else {
                        sh.settings.show_bottom_panel = false;
                        self.ext_log.open = false;
                    }
                }
                match slot {
                    DockSlot::Primary => {
                        if let Some(m) = crate::panels::side::SideMode::from_id(view.as_ref()) {
                            self.side.mode = m;
                            self.primary_override = None;
                        } else {
                            self.primary_override = Some(view);
                        }
                        sh.settings.show_sidebar = true;
                    }
                    DockSlot::Secondary => {
                        self.secondary_view = view;
                        sh.settings.show_secondary_sidebar = true;
                    }
                    DockSlot::Bottom => {
                        let is_output = view.as_ref() == "output";
                        self.bottom_view = view;
                        sh.settings.show_bottom_panel = true;
                        if is_output {
                            self.ext_log.open = true;
                        }
                    }
                }
            }
            Action::SelectDockView { slot, view } => match slot {
                app_io::settings::DockSlot::Primary => {
                    if let Some(m) = crate::panels::side::SideMode::from_id(view.as_ref()) {
                        self.side.mode = m;
                        self.primary_override = None;
                    } else {
                        self.primary_override = Some(view);
                    }
                    sh.settings.show_sidebar = true;
                }
                app_io::settings::DockSlot::Secondary => {
                    self.secondary_view = view;
                    sh.settings.show_secondary_sidebar = true;
                }
                app_io::settings::DockSlot::Bottom => {
                    let is_output = view.as_ref() == "output";
                    self.bottom_view = view;
                    sh.settings.show_bottom_panel = true;
                    if is_output {
                        self.ext_log.open = true;
                    }
                }
            },
            Action::ResetPanelLocations => {
                sh.settings.view_locations.clear();
                sh.settings.dock_order.clear();
                self.primary_override = None;
                self.secondary_view = std::borrow::Cow::Borrowed("outline");
                self.bottom_view = std::borrow::Cow::Borrowed("problems");
                self.bottom_maximized = false;
                self.toast("Panel locations reset to defaults.");
            }
            Action::RevealInExplorer(path) => {
                self.side.mode = crate::panels::side::SideMode::Files;
                self.primary_override = None;
                sh.settings.show_sidebar = true;
                self.side.tree.reveal_path(&path);
            }
            Action::CopyRelativePath(path) => {
                let text = sh
                    .settings
                    .workspace_root
                    .as_deref()
                    .and_then(|root| path.strip_prefix(root).ok())
                    .map_or_else(|| path.display().to_string(), |rel| rel.display().to_string());
                if let Some(ctx) = &self.open_jobs.context {
                    ctx.copy_text(text);
                    self.toast("Copied relative path.");
                }
            }
            Action::CloseAllTabs => {
                let indices: Vec<usize> = (0..self.tabs.len()).rev().collect();
                for i in indices {
                    if !self.tabs[i].is_dirty() && !self.tabs[i].pinned {
                        self.request_close_tab(i);
                    }
                }
                if self.tabs.iter().any(|t| t.is_dirty()) {
                    self.toast("Closed saved tabs; save or close modified tabs individually.");
                }
            }
            Action::SetTheme(key, dark) => {
                sh.settings.theme = key;
                sh.settings.dark_mode = dark;
            }
            Action::SetLanguage(key) => {
                sh.settings.language = key;
            }
            Action::SetBuiltinEnabled(id, on) => {
                let locked = app_io::Settings::is_builtin_locked_disabled(&id);
                let on = on && !locked;
                sh.settings.set_builtin_enabled(&id, on);
                crate::builtins::sync_registry(sh.settings);
                if id == "drin.terminal" && !on {
                    #[cfg(not(target_os = "android"))]
                    self.terminals.kill_all();
                    if self.bottom_view == "terminal" {
                        self.bottom_view = std::borrow::Cow::Borrowed("problems");
                    }
                }
                if id == "drin.agent" && !on {
                    #[cfg(all(not(target_os = "android"), feature = "agent"))]
                    self.agent.shutdown();
                    if self.secondary_view == "agent" {
                        sh.settings.show_secondary_sidebar = false;
                    }
                }
                if locked {
                    self.toast("This built-in extension is disabled and locked.");
                } else if on {
                    let exts = crate::builtins::by_id(&id).map_or(&[][..], |b| b.file_extensions);
                    let is_codec = matches!(id.as_str(), "drin.office" | "drin.pdf");
                    let mut reload_indices = Vec::new();
                    for (idx, tab) in self.tabs.iter_mut().enumerate() {
                        let matches = tab
                            .path()
                            .and_then(|p| p.extension())
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| exts.contains(&e.to_ascii_lowercase().as_str()));
                        if matches {
                            if is_codec && !tab.is_dirty() && tab.path().is_some() {
                                reload_indices.push(idx);
                            } else {
                                let head = tab.doc.buffer().slice_string(0..4096.min(tab.doc.buffer().len()));
                                tab.format = registry::detect(tab.path(), &head);
                                tab.invalidate_preview();
                                tab.apply_default_view_mode(sh.settings);
                            }
                        }
                    }
                    for idx in reload_indices {
                        if self.open_jobs.context.is_some() {
                            self.queue_reload(idx);
                        } else if self.tabs[idx].reload_limited(limit).is_ok() {
                            self.tabs[idx].apply_default_view_mode(sh.settings);
                        }
                    }
                    if let Some(b) = crate::builtins::by_id(&id) {
                        self.toast(format!("{} enabled", b.name));
                    }
                } else {
                    if id == "drin.split-compare" {
                        self.split_editor = false;
                        self.compare_job = None;
                        self.compare = None;
                    }
                    if id == "drin.bookmarks" {
                        for tab in &mut self.tabs {
                            tab.bookmarks.clear();
                        }
                    }
                    for tab in &mut self.tabs {
                        if registry::is_disabled(tab.format.id()) {
                            let head = tab.doc.buffer().slice_string(0..4096.min(tab.doc.buffer().len()));
                            tab.format = registry::detect(tab.path(), &head);
                            if !crate::preview::available(tab) {
                                tab.view_mode = app_io::editor_settings::ViewMode::Edit;
                            }
                            tab.invalidate_preview();
                        }
                    }
                }
            }
            Action::SetBuiltinSetting(id, key, value) => {
                if !app_io::Settings::is_builtin_locked_disabled(&id) {
                    sh.settings.set_builtin_setting(&id, &key, value);
                }
            }
            Action::SetFileTypeViewMode(file_type, mode) => {
                use app_io::editor_settings::EditorScope;
                let mut entry = sh.settings.editor_at(EditorScope::FileType, None, Some(&file_type));
                entry.view_mode = mode;
                sh.settings.set_editor_at(EditorScope::FileType, None, Some(&file_type), entry);
            }
            Action::DismissSuggestion(id) => sh.settings.dismiss_suggestion(&id),
            Action::JumpToDiagnostic => {
                let tab = self.tab_mut();
                if let Some(pos) = tab.diagnostic().and_then(|d| d.pos) {
                    let at = tab.doc.buffer().offset_of(pos);
                    tab.pending_select = Some(at..at);
                }
            }
            Action::SelectPreviewSource { uid, revision, range } => {
                let tab = self.tab();
                if self.page.is_none() && (tab.uid, tab.revision) == (uid, revision) {
                    let tab = self.tab_mut();
                    if tab.view_mode == app_io::editor_settings::ViewMode::Preview {
                        tab.view_mode = if cfg!(target_os = "android") {
                            app_io::editor_settings::ViewMode::Edit
                        } else {
                            app_io::editor_settings::ViewMode::Split
                        };
                    }
                    tab.pending_select = Some(range);
                    if let Some(ctx) = &self.open_jobs.context {
                        ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().clear_selection();
                        self.focus_editor(ctx);
                        ctx.request_repaint();
                    }
                }
            }
        }
    }

    /// Explains why a find/replace could not run (invalid pattern); an empty pattern does nothing.
    fn report_search_problem(&mut self) {
        if let Some(error) = self.find.error.clone() {
            self.toast(error);
        }
    }

    fn find_step(&mut self, forward: bool) {
        self.find.visible = true;
        let scoped = self.find.selection_scope_for(&self.tabs[self.active]);
        if self.find.in_selection && scoped.is_none() {
            self.toast("Selection changed; select text again to search in selection.");
            return;
        }
        match self.find.searcher() {
            Some(searcher) => {
                let found = match scoped {
                    Some(scope) => self.tabs[self.active].find_step_in_range(searcher, forward, scope),
                    None => self.tabs[self.active].find_step(searcher, forward),
                };
                if found {
                    self.record_nav_location();
                } else {
                    self.toast("No matches");
                }
            }
            None => self.report_search_problem(),
        }
    }

    fn reload_active(&mut self, sh: &Shared) {
        if self.has_save_pending() {
            self.toast("Wait for the current save before reloading.");
            return;
        }
        if self.open_jobs.context.is_some() {
            self.queue_reload(self.active);
            return;
        }
        let limit = self.open_limit(sh);
        if let Err(e) = self.tab_mut().reload_limited(limit) {
            self.toast(format!("Reload failed: {e}"));
        }
    }

    fn transform(&mut self, kind: Transform, sh: &Shared) {
        let tab = self.tab_mut();
        if kind == Transform::Minify && !tab.format.can_minify() {
            let message = format!("{} has no minify", tab.format.name());
            self.toast(message);
            return;
        }
        if self.open_jobs.context.is_some() {
            self.start_transform(kind, sh);
            return;
        }
        if let Err(diag) = self.tab_mut().transform(kind) {
            let at = diag.pos.map(|p| format!(" (line {}, col {})", p.line, p.col)).unwrap_or_default();
            self.toast(format!("Cannot format: {}{at}", diag.message));
        }
    }

    /// One-line state summary for the `DRIN_SCRIPT` developer hook.
    #[cfg(any(test, feature = "dev-tools"))]
    pub fn debug_status(&self) -> String {
        let toast = self.toast.as_ref().map_or(String::new(), |(m, _)| format!(" toast={m:?}"));
        format!(
            "tabs={} active={:?} dirty={} prompt={}{toast}",
            self.tabs.len(),
            self.tab().title(),
            self.tab().is_dirty(),
            self.has_prompt()
        )
    }

    /// Runs a command on behalf of the `DRIN_SCRIPT` developer hook.
    #[cfg(any(test, feature = "dev-tools"))]
    pub fn debug_run(&mut self, cmd: Command, sh: &mut Shared) {
        let context = self.open_jobs.context.take();
        self.run(cmd, sh);
        self.open_jobs.context = context;
    }

    pub(crate) fn run(&mut self, cmd: Command, sh: &mut Shared) {
        if !crate::builtins::command_enabled(cmd, sh.settings) {
            return;
        }
        let source_only = cmd.requires_source_text();
        if self.page_showing()
            && (source_only
                || matches!(
                    cmd,
                    Command::Undo
                        | Command::Redo
                        | Command::ClearUndo
                        | Command::Cut
                        | Command::Copy
                        | Command::Paste
                        | Command::SelectAll
                ))
        {
            return;
        }
        if source_only && self.tab().native_doc.is_some() {
            self.toast("This command requires a source text tab.");
            return;
        }
        match cmd {
            Command::CompareDisk => self.compare_with_disk(),
            Command::CompareTab => self.compare_with_next_tab(),
            Command::ToggleSmartTyping => {
                sh.settings.smart_typing = !sh.settings.smart_typing;
                self.toast(if sh.settings.smart_typing { "Smart typing enabled" } else { "Smart typing disabled" });
            }
            Command::DuplicateLine => self.line_op(LineOp::Duplicate, sh.settings),
            Command::MoveLineUp => self.line_op(LineOp::MoveUp, sh.settings),
            Command::MoveLineDown => self.line_op(LineOp::MoveDown, sh.settings),
            Command::DeleteLine => self.line_op(LineOp::Delete, sh.settings),
            Command::InsertLineBelow => self.line_op(LineOp::InsertBelow, sh.settings),
            Command::InsertLineAbove => self.line_op(LineOp::InsertAbove, sh.settings),
            Command::JoinLines => self.line_op(LineOp::Join, sh.settings),
            Command::ToggleComment => self.line_op(LineOp::ToggleComment, sh.settings),
            Command::Indent => self.line_op(LineOp::Indent, sh.settings),
            Command::Unindent => self.line_op(LineOp::Unindent, sh.settings),
            Command::NewTab => {
                self.record_nav_location();
                if !self.welcome_dismissed && crate::panels::welcome::applies(&self.tabs) {
                    self.welcome_dismissed = true;
                    self.page = None;
                    if let Some(ctx) = &self.open_jobs.context {
                        self.focus_editor(ctx);
                    }
                    return;
                }
                if self.tabs.len() >= super::files::MAX_LOADED_TABS {
                    self.toast("Too many open tabs; close one first.");
                    return;
                }
                let n = self.take_untitled();
                self.welcome_dismissed = true;
                self.tabs.push(Tab::untitled(n));
                self.active = self.tabs.len() - 1;
            }
            Command::NewWindow => {
                if cfg!(target_os = "android") {
                    self.run(Command::NewTab, sh);
                } else {
                    sh.spawn.push(Vec::new());
                }
            }
            Command::Open => self.open_dialog(sh),
            Command::OpenReadOnly => self.open_viewer_dialog(sh),
            Command::Save => {
                self.save_tab(self.active, false, sh);
            }
            Command::SaveAs => {
                self.save_tab(self.active, true, sh);
            }
            Command::SaveAll => {
                self.save_all(sh);
            }
            Command::ReloadFile => {
                if self.tab().path().is_none() {
                    return;
                }
                if self.tab().is_dirty() {
                    self.tab_mut().external = Some(ExternalChange::Modified);
                } else {
                    self.reload_active(sh);
                }
            }
            Command::CloseTab => match self.page {
                Some(super::Page::Viewer) => {
                    self.viewer = None;
                    self.page = None;
                }
                Some(super::Page::Settings) => {
                    self.settings_open = false;
                    self.page = None;
                }
                Some(super::Page::Welcome) => self.close_welcome(),
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                Some(super::Page::GitDiff(id)) => self.close_git_diff(id),
                Some(super::Page::ExtDetails(_)) => {
                    self.ext_details = None;
                    self.side.ext.expanded = None;
                    self.page = None;
                }
                None => self.request_close_tab(self.active),
            },
            Command::CloseFolder => {
                sh.settings.workspace_root = None;
                self.side.tree.root = None;
                self.side.tree.collapse_all();
                self.side.tree.refresh();
            }
            Command::CloseWindow => self.request_close_window(),
            Command::Quit => sh.request_quit = true,
            Command::ReopenClosedTab => {
                if let Some(path) = self.closed_paths.pop() {
                    self.open_path(&path, sh);
                } else {
                    self.toast("No recently closed files.");
                }
            }
            Command::TogglePinTab => self.toggle_pin_tab(self.active),
            Command::NextTab => {
                let prev = self.active;
                let next = (self.active + 1) % self.tabs.len().max(1);
                if next != prev {
                    self.record_nav_location();
                }
                self.page = None;
                self.active = next;
                self.touch_mru();
                if self.active != prev {
                    self.poll_tab_external(self.active);
                }
            }
            Command::PrevTab => {
                let prev = self.active;
                let next = (self.active + self.tabs.len().max(1) - 1) % self.tabs.len().max(1);
                if next != prev {
                    self.record_nav_location();
                }
                self.page = None;
                self.active = next;
                self.touch_mru();
                if self.active != prev {
                    self.poll_tab_external(self.active);
                }
            }
            Command::MoveTabLeft => self.move_tab(self.active, -1),
            Command::MoveTabRight => self.move_tab(self.active, 1),
            Command::QuickOpen => {
                if let Some(root) = sh.settings.workspace_root.as_deref() {
                    self.palette.open_files(root, self.side.tree.show_hidden, self.open_jobs.context.as_ref());
                } else {
                    let msg = crate::keybindings::with_shortcut_opt(
                        self.open_jobs.context.as_ref(),
                        &crate::i18n::tr("toast.quick_open_no_folder", "Open a folder first to use Quick Open"),
                        Command::QuickOpen,
                    );
                    self.toast(format!("{msg}."));
                }
            }
            Command::Undo => self.tab_mut().undo(),
            Command::Redo => self.tab_mut().redo(),
            Command::Cut => self.clipboard_copy(true),
            Command::Copy => self.clipboard_copy(false),
            Command::Paste => {
                if let Some(ctx) = &self.open_jobs.context {
                    self.focus_editor(ctx);
                }
                let key = if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" };
                self.toast(format!("Press {key} to paste."));
            }
            Command::SelectAll => {
                let len = self.tab().doc.buffer().len();
                self.tab_mut().pending_select = Some(0..len);
                if let Some(ctx) = &self.open_jobs.context {
                    self.focus_editor(ctx);
                }
            }
            Command::ClearUndo => {
                if let Some(native) = &mut self.tab_mut().native_doc {
                    native.clear_undo();
                    self.toast("Undo history cleared");
                } else {
                    let freed = self.tab_mut().doc.clear_history();
                    memtrim::after_work(freed);
                    self.toast(format!("Undo history cleared ({} MB released)", freed / (1024 * 1024)));
                }
            }
            Command::Find => {
                if self.page == Some(super::Page::Settings) {
                    self.settings_state.focus_search = true;
                } else {
                    self.leave_page_for_document();
                    self.open_find(false);
                }
            }
            Command::Replace => {
                self.leave_page_for_document();
                self.open_find(true);
            }
            Command::FindNext => {
                self.leave_page_for_document();
                self.find_step(true);
            }
            Command::FindPrev => {
                self.leave_page_for_document();
                self.find_step(false);
            }
            Command::GotoLine => {
                self.set_prompt(Prompt::GotoLine { uid: self.tab().uid, text: String::new(), just_opened: true });
            }
            Command::GotoBracket => {
                let tab = self.tab();
                if let Some((_, partner)) = editor_core::smart::match_bracket(tab.doc.buffer(), tab.caret.end) {
                    self.record_nav_location();
                    self.tab_mut().pending_select = Some(partner..partner);
                } else {
                    self.toast(crate::i18n::tr(
                        "toast.no_matching_bracket",
                        "No matching bracket nearby (scan is limited to 256 KiB).",
                    ));
                }
            }
            Command::FormatDoc => self.transform(Transform::Format, sh),
            Command::MinifyDoc => self.transform(Transform::Minify, sh),
            Command::SortJsonKeys => self.transform(Transform::SortKeys, sh),
            Command::TogglePreview => {
                use app_io::editor_settings::ViewMode;
                if !crate::preview::available(self.tab()) {
                    self.tab_mut().view_mode = ViewMode::Edit;
                    self.toast("Preview is not available for plain text.");
                } else {
                    let tab = self.tab_mut();
                    tab.view_mode = match tab.view_mode {
                        ViewMode::Edit => ViewMode::Split,
                        ViewMode::Split => ViewMode::Preview,
                        ViewMode::Preview => ViewMode::Edit,
                    };
                }
            }
            Command::ExportHtml => self.export_preview_html(),
            Command::ExportPdf => self.start_export_converted("pdf"),
            Command::ExportDocx => self.start_export_converted("docx"),
            Command::ExportMarkdown => self.start_export_converted("md"),
            Command::ConvertToMarkdownTab => self.convert_to_markdown_tab(sh),
            Command::ToggleSplitEditor => {
                if self.split_editor {
                    self.split_editor = false;
                } else if !self.tabs.is_empty() {
                    self.split_editor = true;
                    if self.tabs.len() >= 2 {
                        let other = (self.active + 1) % self.tabs.len();
                        self.split.target = super::SplitTarget::Tab(self.tabs[other].uid);
                        self.poll_tab_external(other);
                    } else {
                        self.split.target = super::SplitTarget::SameTab;
                    }
                }
            }
            Command::SelectNextOccurrence => self.select_next_occurrence(),
            Command::ToggleWrap => sh.settings.word_wrap ^= true,
            Command::ToggleLineNumbers => sh.settings.line_numbers ^= true,
            Command::ToggleWhitespace => sh.settings.show_whitespace ^= true,
            Command::ToggleBookmark => {
                let line = self.tab().caret_pos().line;
                let bm = &mut self.tab_mut().bookmarks;
                if !bm.remove(&line) {
                    bm.insert(line);
                }
            }
            Command::NextBookmark => {
                let line = self.tab().caret_pos().line;
                let target = self
                    .tab()
                    .bookmarks
                    .range((std::ops::Bound::Excluded(line), std::ops::Bound::Unbounded))
                    .next()
                    .or_else(|| self.tab().bookmarks.iter().next())
                    .copied();
                if let Some(l) = target {
                    self.record_nav_location();
                    self.go_to_line(l);
                } else {
                    self.no_bookmarks_toast();
                }
            }
            Command::PrevBookmark => {
                let line = self.tab().caret_pos().line;
                let target = self
                    .tab()
                    .bookmarks
                    .range(..line)
                    .next_back()
                    .or_else(|| self.tab().bookmarks.iter().next_back())
                    .copied();
                if let Some(l) = target {
                    self.record_nav_location();
                    self.go_to_line(l);
                } else {
                    self.no_bookmarks_toast();
                }
            }
            Command::ToggleTheme => {
                sh.settings.dark_mode ^= true;
                sh.settings.theme = None;
            }
            Command::ZoomIn => self.step_zoom(sh, 0.10),
            Command::ZoomOut => self.step_zoom(sh, -0.10),
            Command::ZoomReset => {
                let font_changed = (sh.settings.font_size - app_io::settings::DEFAULT_FONT_SIZE).abs() > 0.05;
                sh.settings.ui_zoom = app_io::settings::DEFAULT_UI_ZOOM;
                sh.settings.font_size = app_io::settings::DEFAULT_FONT_SIZE;
                self.font_wheel_accum = 0.0;
                if font_changed {
                    self.toast(format!("Zoom 100% · Font {} px", app_io::settings::DEFAULT_FONT_SIZE as u32));
                } else {
                    self.toast("Zoom 100%");
                }
            }
            Command::Palette => self.palette.open(),
            Command::ShowExplorer => {
                self.side.mode = crate::panels::side::SideMode::Files;
                self.primary_override = None;
                sh.settings.show_sidebar = true;
            }
            Command::ShowOutline => match sh.settings.dock_slot_for("outline") {
                app_io::settings::DockSlot::Primary => {
                    self.side.mode = crate::panels::side::SideMode::Outline;
                    self.primary_override = None;
                    sh.settings.show_sidebar = true;
                }
                app_io::settings::DockSlot::Secondary => {
                    self.secondary_view = std::borrow::Cow::Borrowed("outline");
                    sh.settings.show_secondary_sidebar = true;
                }
                app_io::settings::DockSlot::Bottom => {
                    self.bottom_view = std::borrow::Cow::Borrowed("outline");
                    sh.settings.show_bottom_panel = true;
                }
            },
            Command::ToggleSecondarySidebar => sh.settings.show_secondary_sidebar ^= true,
            Command::ToggleBottomPanel => {
                let open = !(sh.settings.show_bottom_panel || self.ext_log.open);
                sh.settings.show_bottom_panel = open;
                if !open {
                    self.ext_log.open = false;
                    self.bottom_maximized = false;
                    sh.settings.bottom_panel_maximized = false;
                }
            }
            Command::ToggleBottomPanelMaximize => {
                if sh.settings.show_bottom_panel || self.ext_log.open {
                    self.bottom_maximized = !self.bottom_maximized;
                    sh.settings.bottom_panel_maximized = self.bottom_maximized;
                }
            }
            Command::ToggleTerminal => self.run_terminal_toggle(sh),
            Command::ToggleAgent => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_toggle(sh);
            }
            Command::AgentInlineEdit => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_inline_edit(sh);
            }
            Command::AgentNewThread => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_new_thread(sh);
            }
            Command::AgentSummarize => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_quick_prompt("/summarize", true, sh);
            }
            Command::AgentRewriteSelection => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_quick_prompt("/rewrite", true, sh);
            }
            Command::AgentExplainSelection => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_quick_prompt("/explain", true, sh);
            }
            Command::AgentDraft => {
                #[cfg(all(not(target_os = "android"), feature = "agent"))]
                self.run_agent_quick_prompt("/draft", false, sh);
            }
            Command::NewTerminal => {
                #[cfg(not(target_os = "android"))]
                let prev = (sh.settings.show_bottom_panel, self.bottom_view.clone());
                self.run_terminal_new(sh);
                #[cfg(not(target_os = "android"))]
                if crate::builtins::terminal_enabled(sh.settings)
                    && sh.settings.dock_slot_for("terminal") != app_io::settings::DockSlot::Bottom
                {
                    sh.settings.show_bottom_panel = prev.0;
                    self.bottom_view = prev.1;
                    self.reveal_terminal_dock(sh);
                }
            }
            Command::SplitTerminal => {
                #[cfg(not(target_os = "android"))]
                let prev = (sh.settings.show_bottom_panel, self.bottom_view.clone());
                self.run_terminal_split(sh);
                #[cfg(not(target_os = "android"))]
                if crate::builtins::terminal_enabled(sh.settings)
                    && sh.settings.dock_slot_for("terminal") != app_io::settings::DockSlot::Bottom
                {
                    sh.settings.show_bottom_panel = prev.0;
                    self.bottom_view = prev.1;
                    self.reveal_terminal_dock(sh);
                }
            }
            Command::KillTerminal => self.run_terminal_kill(sh),
            Command::ClearTerminal => {
                #[cfg(not(target_os = "android"))]
                self.terminals.clear_active();
            }
            Command::NextTerminal =>
            {
                #[cfg(not(target_os = "android"))]
                if crate::builtins::terminal_enabled(sh.settings) {
                    self.reveal_terminal_dock(sh);
                    self.terminals.focus_next();
                }
            }
            Command::PrevTerminal =>
            {
                #[cfg(not(target_os = "android"))]
                if crate::builtins::terminal_enabled(sh.settings) {
                    self.reveal_terminal_dock(sh);
                    self.terminals.focus_prev();
                }
            }
            Command::FocusTerminal =>
            {
                #[cfg(not(target_os = "android"))]
                if crate::builtins::terminal_enabled(sh.settings) {
                    self.reveal_terminal_dock(sh);
                    self.terminals.request_focus();
                }
            }
            Command::ToggleSidebarSide => {
                sh.settings.sidebar_side = match sh.settings.sidebar_side {
                    app_io::settings::SidebarSide::Left => app_io::settings::SidebarSide::Right,
                    app_io::settings::SidebarSide::Right => app_io::settings::SidebarSide::Left,
                };
            }
            Command::ToggleBreadcrumbs => sh.settings.show_breadcrumbs ^= true,
            Command::ToggleActivityBar => sh.settings.show_activity_bar ^= true,
            Command::ToggleStatusBar => sh.settings.show_status_bar ^= true,
            Command::ShowProblems => match sh.settings.dock_slot_for("problems") {
                app_io::settings::DockSlot::Primary => {
                    self.primary_override = Some(std::borrow::Cow::Borrowed("problems"));
                    sh.settings.show_sidebar = true;
                }
                app_io::settings::DockSlot::Secondary => {
                    self.secondary_view = std::borrow::Cow::Borrowed("problems");
                    sh.settings.show_secondary_sidebar = true;
                }
                app_io::settings::DockSlot::Bottom => {
                    self.bottom_view = std::borrow::Cow::Borrowed("problems");
                    sh.settings.show_bottom_panel = true;
                }
            },
            Command::ResetWorkbenchLayout => {
                sh.settings.sidebar_side = app_io::settings::SidebarSide::Left;
                sh.settings.primary_sidebar_width = app_io::settings::DEFAULT_SIDEBAR_WIDTH;
                sh.settings.secondary_sidebar_width = app_io::settings::DEFAULT_SIDEBAR_WIDTH;
                sh.settings.show_secondary_sidebar = false;
                sh.settings.show_bottom_panel = false;
                sh.settings.show_breadcrumbs = true;
                sh.settings.show_activity_bar = true;
                sh.settings.show_status_bar = true;
                sh.settings.view_locations.clear();
                sh.settings.dock_order.clear();
                self.primary_override = None;
                self.secondary_view = std::borrow::Cow::Borrowed("outline");
                self.bottom_view = std::borrow::Cow::Borrowed("problems");
                self.bottom_maximized = false;
                self.ext_log.open = false;
                self.toast("Workbench layout reset to defaults.");
            }
            Command::GoBack => self.go_back(),
            Command::GoForward => self.go_forward(),
            Command::GoToSymbol => self.palette.open_symbols(),
            Command::Settings => {
                if self.settings_open && self.page == Some(super::Page::Settings) {
                    self.settings_open = false;
                    self.page = None;
                } else {
                    self.settings_open = true;
                    self.page = Some(super::Page::Settings);
                }
            }
            Command::OpenFolder => self.open_folder_dialog(sh),
            Command::ToggleFocus => self.focus ^= true,
            Command::ToggleCenteredLayout => {
                sh.settings.centered_layout ^= true;
                self.toast(if sh.settings.centered_layout { "Centered layout on" } else { "Centered layout off" });
            }
            Command::ExpandSelection => {
                self.tab_mut().expand_selection();
            }
            Command::ShrinkSelection => {
                self.tab_mut().shrink_selection();
            }
            Command::ToggleFold => {
                if !self.tab().is_large() {
                    let text = self.tab().doc.buffer().to_string();
                    let line = self.tab().caret_pos().line.saturating_sub(1);
                    if let Some(range) = crate::editor_decor::fold_range_at(&text, line) {
                        self.tab_mut().toggle_fold(range.start_line);
                    }
                }
            }
            Command::FoldAll => {
                if !self.tab().is_large() {
                    let text = self.tab().doc.buffer().to_string();
                    let ranges = crate::editor_decor::foldable_ranges(&text);
                    self.tab_mut().fold_all(&ranges);
                }
            }
            Command::UnfoldAll => {
                self.tab_mut().unfold_all();
            }
            Command::ToggleSidebar => sh.settings.show_sidebar ^= true,
            Command::FindInFiles => {
                sh.settings.show_sidebar = true;
                self.side.show_search();
            }
            Command::InstallExtension
            | Command::ShowExtensions
            | Command::ShowExtensionLog
            | Command::LoadDevExtension
            | Command::ReloadDevExtensions
            | Command::Complete
            | Command::SpellSuggest
            | Command::Extension(_) => self.run_extension_command(cmd, sh),
            Command::ToggleSpellCheck => {
                sh.settings.spell_check ^= true;
                self.toast(if sh.settings.spell_check { "Spell check on" } else { "Spell check off" });
            }
            Command::InsertSnippet => self.palette.open_with("snippet: "),
            Command::Snippet(handle) => self.insert_snippet(handle, sh),
            Command::GitNextHunk => self.step_hunk(true),
            Command::GitPrevHunk => self.step_hunk(false),
            Command::GitShowChanges => self.git_show_changes(sh),
            Command::GitRefresh => self.git_refresh(sh),
            Command::GitStageFile => self.git_index_active_file(true),
            Command::GitUnstageFile => self.git_index_active_file(false),
            Command::GitBlameLine => self.git_blame_active_line(),
        }
    }

    fn step_hunk(&mut self, forward: bool) {
        let hunks = self.tab_mut().hunk_lines();
        if hunks.is_empty() {
            self.toast("No changes in this file.");
            return;
        }
        let line = self.tab().caret_pos().line;
        let target = if forward {
            hunks.iter().find(|&&l| l > line).or_else(|| hunks.first()).copied()
        } else {
            hunks.iter().rfind(|&&l| l < line).or_else(|| hunks.last()).copied()
        };
        if let Some(target) = target {
            self.go_to_line(target);
        }
    }

    fn git_show_changes(&mut self, sh: &mut Shared) {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            if crate::ext::runtime().is_some_and(|r| r.has_git_provider()) {
                sh.settings.show_sidebar = true;
                self.side.mode = crate::panels::side::SideMode::SourceControl;
                return;
            }
        }
        let _ = sh;
        self.toast("Git source control is not enabled.");
    }

    fn git_refresh(&mut self, sh: &mut Shared) {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            if crate::ext::runtime().is_some_and(|r| r.has_git_provider()) {
                sh.settings.show_sidebar = true;
                self.side.mode = crate::panels::side::SideMode::SourceControl;
                self.side.git.request_refresh();
                return;
            }
        }
        let _ = sh;
        self.toast("Git source control is not enabled.");
    }

    fn git_index_active_file(&mut self, stage: bool) {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            let Some(file) = self.tab().path().map(ToOwned::to_owned) else {
                self.toast("Save this file before staging it in Git.");
                return;
            };
            let Some(ctx) = self.open_jobs.context.clone() else {
                self.toast("Git source control is not enabled.");
                return;
            };
            let action = if stage { git_companion::IndexAction::Stage } else { git_companion::IndexAction::Unstage };
            match self.side.git.request_index_file(&ctx, file, action) {
                Ok(()) => self.toast(if stage { "Staging file…" } else { "Unstaging file…" }),
                Err(err) => self.toast(err),
            }
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        {
            let _ = stage;
            self.toast("Git source control is not available on this platform.");
        }
    }

    fn git_blame_active_line(&mut self) {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            let Some(file) = self.tab().path().map(ToOwned::to_owned) else {
                self.toast("Save this file before checking Git blame.");
                return;
            };
            let line = self.tab().caret_pos().line;
            let Some(ctx) = self.open_jobs.context.clone() else {
                self.toast("Git source control is not enabled.");
                return;
            };
            if let Err(err) = self.side.git.request_blame_line(&ctx, file, line) {
                self.toast(err);
            }
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        self.toast("Git source control is not available on this platform.");
    }

    fn no_bookmarks_toast(&mut self) {
        let base = crate::i18n::tr("toast.no_bookmarks", "No bookmarks in this file");
        let msg = match crate::keybindings::command_label_opt(self.open_jobs.context.as_ref(), Command::ToggleBookmark)
        {
            Some(sc) => format!("{base} ({sc})."),
            None => format!("{base}."),
        };
        self.toast(msg);
    }

    fn leave_page_for_document(&mut self) {
        if self.page == Some(super::Page::Welcome) {
            self.welcome_dismissed = true;
        }
        self.page = None;
    }

    fn open_find(&mut self, with_replace: bool) {
        if self.tab().view_mode == app_io::editor_settings::ViewMode::Preview {
            self.tab_mut().view_mode = if cfg!(target_os = "android") {
                app_io::editor_settings::ViewMode::Edit
            } else {
                app_io::editor_settings::ViewMode::Split
            };
        }
        let tab = self.tab();
        let selection = (tab.caret.len() < 1000).then(|| tab.doc.buffer().slice_string(tab.caret.clone()));
        self.find.open(with_replace, selection.as_deref());
    }

    fn export_preview_html(&mut self) {
        self.start_export_html();
    }

    fn select_next_occurrence(&mut self) {
        let tab = self.tab_mut();
        let buf = tab.doc.buffer();
        if tab.caret.is_empty() {
            // Scan only a bounded window around the caret so Ctrl+D stays O(1) even on a 50 MB single line,
            // and never panics on multibyte UTF-8 boundaries.
            let at = buf.clamp_range(tab.caret.end..tab.caret.end).start;
            let win_start = buf.clamp_range(at.saturating_sub(256)..at).start;
            let win_end = buf.clamp_range(at..at.saturating_add(256)).end;
            let before = buf.slice_string(win_start..at);
            let after = buf.slice_string(at..win_end);
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let left_len: usize = before.chars().rev().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
            let right_len: usize = after.chars().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
            if left_len > 0 || right_len > 0 {
                tab.pending_select = Some(at.saturating_sub(left_len)..(at + right_len).min(buf.len()));
            }
            return;
        }
        if tab.caret.len() > 256 {
            return;
        }
        let needle = buf.slice_string(tab.caret.clone());
        let query = editor_core::SearchQuery { pattern: needle, case_sensitive: true, ..Default::default() };
        if let Ok(searcher) = query.searcher() {
            let last_end =
                tab.extra_carets.iter().map(|s| s.range().end).max().unwrap_or(tab.caret.end).max(tab.caret.end);
            let mut found = searcher.find_next(buf, last_end);
            if found.is_none() {
                found = searcher.find_next(buf, 0);
            }
            if let Some(m) = found {
                let already = (m.start < tab.caret.end && tab.caret.start < m.end)
                    || tab.extra_carets.iter().any(|s| {
                        let r = s.range();
                        m.start < r.end && r.start < m.end
                    });
                if !already && 1 + tab.extra_carets.len() < editor_core::multi_cursor::MAX_CURSORS {
                    tab.view.sel = editor_core::Selection { anchor: tab.caret.start, head: tab.caret.end };
                    tab.extra_carets.push(editor_core::Selection { anchor: m.start, head: m.end });
                    tab.request_scroll();
                } else {
                    self.toast("No other occurrence.");
                }
            } else {
                self.toast("No other occurrence.");
            }
        }
    }

    fn clipboard_copy(&mut self, cut: bool) {
        let mut range = {
            let tab = self.tab();
            tab.doc.buffer().clamp_range(tab.caret.clone())
        };
        if range.is_empty() {
            let buf = self.tab().doc.buffer();
            if buf.is_empty() {
                return;
            }
            let line = buf.line_of(range.start);
            let start = buf.line_start(line);
            let end = buf.line_start(line + 1);
            range = start..end;
            if range.is_empty() {
                return;
            }
        }
        if range.len() > crate::large_view::MAX_CLIPBOARD_BYTES {
            self.toast("Selection exceeds the 32 MiB clipboard limit.");
            return;
        }
        let text = self.tab().doc.buffer().slice_string(range.clone());
        if let Some(ctx) = &self.open_jobs.context {
            ctx.copy_text(text);
            self.focus_editor(ctx);
        }
        if cut && !self.tab_mut().replace_byte_range(range, "") {
            self.toast("Edit exceeds the document memory or 32 MiB input limit.");
        }
    }

    fn step_zoom(&mut self, sh: &mut Shared, delta: f32) {
        let next = ((sh.settings.ui_zoom + delta) * 100.0).round() / 100.0;
        sh.settings.ui_zoom = next.clamp(app_io::settings::MIN_UI_ZOOM, app_io::settings::MAX_UI_ZOOM);
        let pct = (sh.settings.ui_zoom * 100.0).round() as u32;
        self.toast(format!("Zoom {pct}%"));
    }

    #[cfg(not(target_os = "android"))]
    pub(super) fn reveal_terminal_dock(&mut self, sh: &mut Shared) {
        match sh.settings.dock_slot_for("terminal") {
            app_io::settings::DockSlot::Primary => {
                self.primary_override = Some(std::borrow::Cow::Borrowed("terminal"));
                sh.settings.show_sidebar = true;
            }
            app_io::settings::DockSlot::Secondary => {
                self.secondary_view = std::borrow::Cow::Borrowed("terminal");
                sh.settings.show_secondary_sidebar = true;
            }
            app_io::settings::DockSlot::Bottom => {
                self.bottom_view = std::borrow::Cow::Borrowed("terminal");
                self.ext_log.open = false;
                sh.settings.show_bottom_panel = true;
            }
        }
    }
}

#[cfg(test)]
mod clear_undo_tests {
    use super::*;
    use app_shell::WindowSpec;

    #[test]
    fn clearing_history_frees_pinned_text_keeps_the_document_and_reports_it() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, WindowSpec::new("t", "a", [800.0, 600.0]));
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
        w.tab_mut().replace_text(&"line\n".repeat(400_000)); // ~2 MB
        let len = w.tab().doc.buffer().len();
        w.tab_mut().replace_text("");
        assert!(w.tab().doc.history.pinned_bytes() >= len);
        w.run(Command::ClearUndo, &mut sh);
        assert_eq!(w.tab().doc.history.pinned_bytes(), 0);
        assert!(w.tab().is_dirty(), "still modified relative to the last save");
        assert!(!w.tab().doc.history.can_undo());
        assert!(w.debug_status().contains("Undo history cleared"));
    }

    #[test]
    fn choosing_an_encoding_or_line_ending_marks_the_tab_modified_and_changes_what_is_written() {
        use crate::actions::Action;
        use editor_core::{LineEnding, TextEncoding};
        let mut w = EditorWindow::new(1, true, WindowSpec::new("t", "a", [800.0, 600.0]));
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
        w.tab_mut().replace_text("a\nb\n");
        w.tab_mut().doc.mark_saved();
        assert!(!w.tab().is_dirty());
        w.apply_all(vec![Action::SetEncoding(TextEncoding::Utf16Le), Action::SetLineEnding(LineEnding::CrLf)], &mut sh);
        assert!(w.tab().is_dirty());
        let bytes = w.tab().doc.to_bytes();
        assert_eq!(&bytes[..2], &[0xFF, 0xFE], "UTF-16 LE byte order mark");
        assert_eq!(bytes.len(), 2 + "a\r\nb\r\n".len() * 2, "two bytes per character, CRLF line ends");
    }
}

#[cfg(test)]
mod scoped_search_action_tests {
    use super::*;
    use app_shell::WindowSpec;

    fn window(count: usize) -> EditorWindow {
        let mut w = EditorWindow::new(1, true, WindowSpec::new("search", "search", [800.0, 600.0]));
        for i in 1..count {
            w.tabs.push(Tab::untitled(i as u32 + 1));
        }
        w
    }

    fn shared<'a>(settings: &'a mut app_io::Settings, spawn: &'a mut Vec<Vec<std::path::PathBuf>>) -> Shared<'a> {
        Shared { settings, spawn, quitting: false, request_quit: false, dirty_paths: &[], other_document_bytes: 0 }
    }

    fn bind_scope(w: &mut EditorWindow, range: std::ops::Range<usize>) {
        w.find.visible = true;
        w.find.in_selection = true;
        w.find.query.pattern = "a".into();
        w.tab_mut().caret = range;
        let active = w.active;
        let (find, tabs) = (&mut w.find, &w.tabs);
        find.refresh(&tabs[active], &egui::Context::default());
    }

    #[test]
    fn replace_all_twice_never_escapes_original_selection() {
        let _serial = perfkit::serial();
        let mut w = window(1);
        w.tab_mut().replace_text("a a a");
        bind_scope(&mut w, 0..3);
        w.find.replacement.clear();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = shared(&mut settings, &mut spawn);
        w.apply_all(vec![Action::ReplaceAll, Action::ReplaceAll], &mut sh);
        assert_eq!(w.tab().text(), "  a", "the second action must not use stale offsets");
    }

    #[test]
    fn collapsed_selection_replace_all_is_a_no_op() {
        let _serial = perfkit::serial();
        let mut w = window(1);
        w.tab_mut().replace_text("a a a");
        bind_scope(&mut w, 2..2);
        w.find.replacement.clear();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = shared(&mut settings, &mut spawn);
        w.apply_all(vec![Action::ReplaceAll], &mut sh);
        assert_eq!(w.tab().text(), "a a a");
    }

    #[test]
    fn switching_tabs_invalidates_the_bound_selection_scope() {
        let _serial = perfkit::serial();
        let mut w = window(2);
        w.tabs[0].replace_text("a a a");
        w.tabs[1].replace_text("a a a");
        bind_scope(&mut w, 0..3);
        w.active = 1;
        w.tabs[1].caret = 0..3;
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = shared(&mut settings, &mut spawn);
        w.apply_all(vec![Action::ReplaceAll], &mut sh);
        assert_eq!(w.tabs[0].text(), "a a a");
        assert_eq!(w.tabs[1].text(), "a a a");
    }

    #[test]
    fn normal_edit_invalidates_old_scope_before_replace_current() {
        let _serial = perfkit::serial();
        let mut w = window(1);
        w.tab_mut().replace_text("a a a");
        bind_scope(&mut w, 0..3);
        w.tab_mut().replace_text("a a");
        w.tab_mut().caret = 0..1;
        w.find.replacement.clear();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = shared(&mut settings, &mut spawn);
        w.apply_all(vec![Action::ReplaceCurrent], &mut sh);
        assert_eq!(w.tab().text(), "a a");
    }

    #[test]
    fn find_and_replace_handle_non_document_pages_and_full_preview_cleanly() {
        let _serial = perfkit::serial();
        let mut w = window(1);
        w.tab_mut().replace_text("# Title\nbody\n");
        w.tab_mut().format = formats::registry::by_id("markdown").unwrap();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = shared(&mut settings, &mut spawn);

        // On Settings: Find focuses Settings search without leaving Settings; Replace switches to document.
        w.settings_open = true;
        w.page = Some(super::super::Page::Settings);
        w.run(Command::Find, &mut sh);
        assert_eq!(w.page, Some(super::super::Page::Settings));
        assert!(w.settings_state.focus_search);
        w.run(Command::Replace, &mut sh);
        assert_eq!(w.page, None);
        assert!(w.find.visible && w.find.show_replace);

        // On Welcome: Find dismisses Welcome and switches to document.
        w.find.visible = false;
        w.page = Some(super::super::Page::Welcome);
        w.welcome_dismissed = false;
        w.run(Command::Find, &mut sh);
        assert_eq!(w.page, None);
        assert!(w.welcome_dismissed);
        assert!(w.find.visible);

        // In full Preview: Find switches out of Preview so the floating find bar is visible.
        w.find.visible = false;
        w.tab_mut().view_mode = app_io::editor_settings::ViewMode::Preview;
        w.run(Command::Find, &mut sh);
        assert_ne!(w.tab().view_mode, app_io::editor_settings::ViewMode::Preview);
        assert!(w.find.visible);
    }
}
