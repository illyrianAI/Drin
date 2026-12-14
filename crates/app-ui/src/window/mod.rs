//! One editor window: its tabs and per-window UI state.

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
mod git_worktree;

#[cfg(all(not(target_os = "android"), feature = "agent"))]
mod agent;
mod apply;
mod close_many;
mod close_state;
#[cfg(test)]
mod command_tests;
mod compare;
mod compare_view;
mod dialogs;
mod disk_poll;
mod export;
#[cfg(test)]
mod export_tests;
#[cfg(feature = "plugins")]
mod ext_complete;
#[cfg(feature = "plugins")]
mod ext_consent;
mod ext_glue;
#[cfg(feature = "plugins")]
mod ext_insight;
#[cfg(feature = "plugins")]
mod ext_jobs;
#[cfg(test)]
mod ext_panel_tests;
#[cfg(feature = "plugins")]
mod ext_spell;
#[cfg(feature = "plugins")]
pub(crate) mod ext_views;
mod files;
#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
mod git_diff_tabs;
#[cfg(test)]
mod large_input_tests;
mod open_jobs;
mod prompts;
#[cfg(test)]
mod qa_tests;
mod recovered;
mod save_jobs;
pub(crate) mod settings;
#[cfg(test)]
mod tab_memory_tests;
mod terminal;
mod transfer;
#[cfg(test)]
mod transfer_tests;
mod transform_jobs;
mod ui_frame;
mod viewer;

pub use prompts::Prompt;

use crate::{
    panels::{find_bar::FindState, palette::PaletteState, side::SideState},
    preview::PreviewRenderer,
    tab::Tab,
};
use app_io::WindowState;
use std::time::{Duration, Instant};

/// How often open files are checked for outside changes: often while focused, rarely in the background
/// (a check also runs the moment the window regains focus).
pub(crate) const POLL_FOCUSED: Duration = Duration::from_secs(2);
const POLL_UNFOCUSED: Duration = Duration::from_secs(10);

/// Non-document pages shown as tabs in the tab strip (never saved, journaled, counted dirty, or restored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Page {
    Viewer,
    Settings,
    Welcome,
    ExtDetails(String),
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitDiff(u64),
}

/// A failed save belongs to the exact document, even after a tab switch or reorder.
pub(super) struct Notice {
    pub text: String,
    pub tone: crate::panels::banner::Tone,
    /// (tab UID, requires a fresh Save As destination)
    pub failed_save: Option<(u64, bool)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SplitAxis {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SplitTarget {
    #[default]
    AutoOther,
    Tab(u64),
    SameTab,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SplitState {
    pub target: SplitTarget,
    pub axis: SplitAxis,
    pub same_tab_scroll: egui::Vec2,
}

type CacheVisibility = (u64, Option<u64>, bool, bool, usize);

pub struct EditorWindow {
    pub(crate) drag_guard: bool,
    pub(crate) drag_window: bool,
    pub(crate) quit_prompt: bool,
    pub(crate) transfer_targets: Vec<(app_shell::WindowKey, String)>,
    pub(crate) transfers: Vec<(u64, Option<app_shell::WindowKey>)>,
    pub(crate) begin_drag: Option<u64>,
    /// Identifier the shell knows this window by.
    pub key: app_shell::WindowKey,
    pub is_root: bool,
    /// How the OS window was created (kept so the session can be written back).
    pub spec: app_shell::WindowSpec,
    pub tabs: Vec<Tab>,
    /// Session files not yet loaded, pinned to their original tab strip slot. These are paths only, never editable
    /// placeholder documents.
    pub(crate) deferred_files: Vec<crate::panels::tabs_bar::DeferredTab>,
    pub active: usize,
    open_jobs: open_jobs::OpenJobs,
    transform_job: Option<transform_jobs::TransformJob>,
    #[cfg(feature = "plugins")]
    ext: ext_jobs::ExtJobs,
    save_job: Option<save_jobs::SaveJob>,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    git_worktree: git_worktree::State,
    viewer: Option<viewer::Viewer>,
    /// Which non-document page tab is active (replacing the editor in the central panel).
    page: Option<Page>,
    /// (active tab, tab count) when a non-document page was last selected; any change returns to the document tab.
    page_seen: (usize, usize),
    /// The Welcome tab was closed by the user for this window.
    welcome_dismissed: bool,
    pub closed: bool,
    /// One-shot consent for exactly the dirty tabs listed in the close prompt.
    discarded_on_close: Vec<(u64, u64)>,
    /// An explicit document close emptied the window; the app decides whether another window can replace it.
    empty_close_pending: bool,
    /// Focus mode: only the text, full screen; Esc leaves.
    focus: bool,
    focus_applied: bool,
    /// Side-by-side split editor pane showing the next tab.
    split_editor: bool,
    find: FindState,
    palette: PaletteState,
    side: SideState,
    prompt: Option<Prompt>,
    /// The Settings tab is open.
    settings_open: bool,
    settings_state: settings::SettingsState,
    shortcuts: crate::keybindings::State,
    /// Open extension details tab id, if any.
    ext_details: Option<String>,
    /// Resizable bottom extension log panel state.
    ext_log: crate::panels::ext_log::ExtLogState,
    /// Active non-SideMode override in the Primary dock (e.g. `"problems"` / `"output"` / `"ext:..."`).
    pub(super) primary_override: Option<std::borrow::Cow<'static, str>>,
    pub(super) secondary_view: std::borrow::Cow<'static, str>,
    pub(super) bottom_view: std::borrow::Cow<'static, str>,
    pub(super) bottom_maximized: bool,
    /// Bounded cursor navigation history `(tab_uid, byte_offset)` for Alt+Left / Alt+Right.
    pub(super) nav_history: Vec<(u64, usize)>,
    pub(super) nav_cursor: usize,
    pub(super) last_nav_caret: Option<(u64, usize)>,
    /// The side-by-side comparison window, while open.
    compare: Option<compare_view::CompareView>,
    compare_job: Option<compare::CompareJob>,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    git_diffs: git_diff_tabs::Tabs,
    /// A window-level notice (for example "Recovered 2 unsaved buffers") shown as a banner until dismissed.
    notice: Option<Notice>,
    /// `(tab_uid, extension_id)` suggestions dismissed for the current session.
    dismissed_tab_suggestions: std::collections::HashSet<(u64, String)>,
    /// uids of tabs closed since the last frame, whose egui widget state must be forgotten.
    closed_uids: Vec<u64>,
    /// Bounded stack (newest last, max 20) of recently closed file paths for Reopen Closed Tab.
    closed_paths: Vec<std::path::PathBuf>,
    /// Most-recently-used tab UIDs (newest last) for Ctrl+Tab switching.
    mru_tabs: Vec<u64>,
    /// Active selection index inside the Ctrl+Tab MRU overlay (`None` when closed).
    mru_picker: Option<usize>,
    /// Flexible 2-pane split state (target tab or same-file split, vertical or horizontal axis).
    pub(super) split: SplitState,
    dialog: Option<dialogs::ActiveDialog>,
    #[cfg(target_os = "android")]
    android_document: Option<(dialogs::Purpose, std::sync::mpsc::Receiver<crate::dialog::android::Selection>)>,
    pending_export: Option<export::ExportRequest>,
    export_job: Option<export::ExportJob>,
    export_preview: Option<(u64, u64, formats::registry::FormatHandle, std::sync::Arc<formats::Preview>)>,
    save_continuation: Option<dialogs::SaveContinuation>,
    pub(crate) save_flow_failed: bool,
    preview: PreviewRenderer,
    toast: Option<(String, Instant)>,
    pub(super) notifications: Vec<crate::panels::statusbar::NotificationItem>,
    pub(super) chord_pending: bool,
    #[cfg(not(target_os = "android"))]
    pub(super) terminals: crate::panels::terminal::TerminalManager,
    #[cfg(all(not(target_os = "android"), feature = "agent"))]
    agent: agent::WindowAgent,
    pub(crate) usage_visible: bool,
    last_poll: Instant,
    disk_sweep: Option<disk_poll::Sweep>,
    cache_visibility: Option<CacheVisibility>,
    was_focused: bool,
    last_title: String,
    geometry: (Option<[f32; 2]>, Option<[f32; 2]>),
    /// (1-based index, total windows) for the multi-window status-bar cue.
    window_pos: (usize, usize),
    /// Accumulated fractional wheel/pinch zoom steps over the editor canvas.
    pub(super) font_wheel_accum: f32,
}

impl EditorWindow {
    pub(crate) fn set_persistence_status(
        &mut self,
        status: crate::app::preferences::Status,
        journal_unavailable: bool,
    ) {
        self.settings_state.save_status = status;
        self.settings_state.journal_unavailable = journal_unavailable;
    }

    pub fn confirming_folder_replace(&self) -> bool {
        self.side.search.confirming_replace()
    }
    pub(crate) fn git_worktree_scope(&self) -> Option<&std::path::Path> {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            self.side.git.worktree_scope()
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        {
            None
        }
    }

    pub(super) fn allow_file_write(&mut self, _path: &std::path::Path) -> bool {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        if self.git_path_blocked(_path) {
            self.toast(crate::i18n::tr("scm.switch_wait", "Wait for the current file or Git operation."));
            return false;
        }
        true
    }

    pub fn new(key: app_shell::WindowKey, is_root: bool, spec: app_shell::WindowSpec) -> Self {
        let mut w = Self {
            drag_guard: false,
            drag_window: false,
            quit_prompt: false,
            transfer_targets: Vec::new(),
            transfers: Vec::new(),
            begin_drag: None,
            key,
            is_root,
            spec,
            tabs: Vec::new(),
            deferred_files: Vec::new(),
            active: 0,
            open_jobs: open_jobs::OpenJobs::default(),
            transform_job: None,
            #[cfg(feature = "plugins")]
            ext: ext_jobs::ExtJobs::default(),
            save_job: None,
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            git_worktree: git_worktree::State::default(),
            viewer: None,
            page: Some(Page::Welcome),
            page_seen: (0, 1),
            welcome_dismissed: false,
            closed: false,
            discarded_on_close: Vec::new(),
            empty_close_pending: false,
            focus: false,
            focus_applied: false,
            split_editor: false,
            find: FindState::default(),
            palette: PaletteState::default(),
            side: SideState::default(),
            prompt: None,
            settings_open: false,
            settings_state: settings::SettingsState::default(),
            shortcuts: Default::default(),
            ext_details: None,
            ext_log: crate::panels::ext_log::ExtLogState::default(),
            primary_override: None,
            secondary_view: std::borrow::Cow::Borrowed("outline"),
            bottom_view: std::borrow::Cow::Borrowed("problems"),
            bottom_maximized: false,
            nav_history: Vec::new(),
            nav_cursor: 0,
            last_nav_caret: None,
            compare: None,
            compare_job: None,
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            git_diffs: git_diff_tabs::Tabs::default(),
            notice: None,
            dismissed_tab_suggestions: std::collections::HashSet::new(),
            closed_uids: Vec::new(),
            closed_paths: Vec::new(),
            mru_tabs: Vec::new(),
            mru_picker: None,
            split: SplitState::default(),
            dialog: None,
            #[cfg(target_os = "android")]
            android_document: None,
            pending_export: None,
            export_job: None,
            export_preview: None,
            save_continuation: None,
            save_flow_failed: false,
            preview: PreviewRenderer::default(),
            toast: None,
            notifications: Vec::new(),
            chord_pending: false,
            #[cfg(not(target_os = "android"))]
            terminals: crate::panels::terminal::TerminalManager::default(),
            #[cfg(all(not(target_os = "android"), feature = "agent"))]
            agent: agent::WindowAgent::default(),
            usage_visible: false,
            last_poll: Instant::now(),
            disk_sweep: None,
            cache_visibility: None,
            was_focused: true,
            last_title: String::new(),
            geometry: (None, None),
            window_pos: (1, 1),
            font_wheel_accum: 0.0,
        };
        w.ensure_tab();
        w
    }

    /// Updates this window's 1-based position and total window count for the multi-window status-bar cue.
    pub fn set_window_position(&mut self, index: usize, total: usize) {
        self.window_pos = (index, total);
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    /// Aggregates format diagnostics across all open tabs for the Problems panel.
    pub(super) fn collect_problems(&self) -> Vec<crate::panels::problems::ProblemItem> {
        let mut out = Vec::new();
        for tab in &self.tabs {
            if let Some(diag) = tab.diagnostic() {
                let (line, col) = diag.pos.map_or((1, 1), |p| (p.line, p.col));
                out.push(crate::panels::problems::ProblemItem {
                    tab_uid: tab.uid,
                    title: tab.title(),
                    line,
                    col,
                    message: diag.message.clone(),
                });
            }
        }
        out
    }

    /// Records the current `(tab_uid, caret_byte)` in the bounded navigation history.
    pub(super) fn record_nav_location(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let loc = (self.tab().uid, self.tab().caret.end);
        self.record_nav_entry(loc);
    }

    fn record_nav_entry(&mut self, loc: (u64, usize)) {
        if self.nav_cursor < self.nav_history.len() {
            self.nav_history.truncate(self.nav_cursor);
        }
        if self.nav_history.last() == Some(&loc) {
            return;
        }
        self.nav_history.push(loc);
        if self.nav_history.len() > 64 {
            let excess = self.nav_history.len() - 64;
            self.nav_history.drain(..excess);
        }
        self.nav_cursor = self.nav_history.len();
    }

    /// Tracks significant caret jumps (>= 2 lines) or tab switches for Back / Forward navigation.
    pub(super) fn track_nav_caret(&mut self) {
        if self.page.is_some() || self.tabs.is_empty() {
            return;
        }
        let cur_uid = self.tab().uid;
        let cur_byte = self.tab().caret.end;
        if let Some((prev_uid, prev_byte)) = self.last_nav_caret {
            if prev_uid != cur_uid {
                if self.tabs.iter().any(|t| t.uid == prev_uid) {
                    self.record_nav_entry((prev_uid, prev_byte));
                }
            } else if prev_byte != cur_byte {
                let buf = self.tab().doc.buffer();
                let prev_line = buf.line_of(prev_byte.min(buf.len()));
                let cur_line = buf.line_of(cur_byte.min(buf.len()));
                if prev_line.abs_diff(cur_line) >= 2 {
                    self.record_nav_entry((prev_uid, prev_byte));
                }
            }
        }
        self.last_nav_caret = Some((cur_uid, cur_byte));
    }

    pub(super) fn can_go_back(&self) -> bool {
        if self.tabs.is_empty() {
            return false;
        }
        let current = (self.tab().uid, self.tab().caret.end);
        self.nav_history[..self.nav_cursor.min(self.nav_history.len())]
            .iter()
            .rev()
            .any(|&(uid, byte)| (uid, byte) != current && self.tabs.iter().any(|t| t.uid == uid))
    }

    pub(super) fn can_go_forward(&self) -> bool {
        if self.tabs.is_empty() || self.nav_cursor + 1 >= self.nav_history.len() {
            return false;
        }
        let current = (self.tab().uid, self.tab().caret.end);
        self.nav_history[self.nav_cursor + 1..]
            .iter()
            .any(|&(uid, byte)| (uid, byte) != current && self.tabs.iter().any(|t| t.uid == uid))
    }

    pub(super) fn jump_nav_location(&mut self, tab_uid: u64, byte: usize) -> bool {
        if let Some(idx) = self.tabs.iter().position(|t| t.uid == tab_uid) {
            self.page = None;
            self.active = idx;
            let clamped = self.tabs[idx].doc.buffer().clamp_range(byte..byte).start;
            self.tabs[idx].caret = clamped..clamped;
            self.tabs[idx].pending_select = Some(clamped..clamped);
            self.last_nav_caret = Some((tab_uid, clamped));
            self.touch_mru();
            true
        } else {
            false
        }
    }

    pub(super) fn go_back(&mut self) {
        if !self.can_go_back() {
            return;
        }
        let current = (self.tab().uid, self.tab().caret.end);
        if self.nav_cursor == self.nav_history.len() && self.nav_history.last() != Some(&current) {
            self.nav_history.push(current);
        }
        while self.nav_cursor > 0 {
            self.nav_cursor -= 1;
            let (uid, byte) = self.nav_history[self.nav_cursor];
            if (uid, byte) != current && self.jump_nav_location(uid, byte) {
                return;
            }
        }
    }

    pub(super) fn go_forward(&mut self) {
        if !self.can_go_forward() {
            return;
        }
        let current = (self.tab().uid, self.tab().caret.end);
        while self.nav_cursor + 1 < self.nav_history.len() {
            self.nav_cursor += 1;
            let (uid, byte) = self.nav_history[self.nav_cursor];
            if (uid, byte) != current && self.jump_nav_location(uid, byte) {
                return;
            }
        }
    }

    pub fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some(Notice { text: msg.into(), tone: crate::panels::banner::Tone::Info, failed_save: None });
    }

    pub(super) fn set_save_failure(&mut self, uid: u64, msg: String, save_as: bool) {
        let Some(tab) = self.tabs.iter().find(|t| t.uid == uid) else { return };
        let text = format!("{} · {msg}", tab.title());
        self.set_error_notice(text, Some((uid, save_as)));
    }

    fn set_error_notice(&mut self, text: String, failed_save: Option<(u64, bool)>) {
        self.record_notification(text.clone(), true);
        self.notice = Some(Notice { text, tone: crate::panels::banner::Tone::Error, failed_save });
    }

    pub(super) fn clear_save_failure(&mut self, uid: u64) {
        if self.notice.as_ref().and_then(|n| n.failed_save).is_some_and(|(id, _)| id == uid) {
            self.notice = None;
        }
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        self.record_notification(text.clone(), false);
        self.toast = Some((text, Instant::now()));
    }

    fn record_notification(&mut self, text: String, is_error: bool) {
        const MAX_NOTIFICATIONS: usize = 20;
        if self.notifications.len() >= MAX_NOTIFICATIONS {
            self.notifications.remove(0);
        }
        self.notifications.push(crate::panels::statusbar::NotificationItem { text, is_error });
    }

    pub fn has_prompt(&self) -> bool {
        self.prompt.is_some() || self.has_dialog()
    }

    pub fn has_dirty(&self) -> bool {
        self.tabs.iter().any(Tab::is_dirty)
    }

    pub fn dirty_titles(&self) -> Vec<String> {
        self.tabs.iter().filter(|t| t.is_dirty()).map(Tab::title).collect()
    }

    /// Windows always keep at least one tab.
    fn ensure_tab(&mut self) {
        if self.tabs.is_empty() {
            let n = self.take_untitled();
            self.tabs.push(Tab::untitled(n));
            self.active = 0;
            self.welcome_dismissed = false;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        if !self.welcome_dismissed && crate::panels::welcome::applies(&self.tabs) {
            self.page = Some(Page::Welcome);
            self.page_seen = (self.active, self.tabs.len());
        }
    }

    fn take_untitled(&self) -> u32 {
        let mut n = 1u32;
        while self.tabs.iter().any(|t| t.path().is_none() && t.untitled_n == n) {
            n = n.saturating_add(1);
        }
        n
    }

    /// Replaces the deferred session list, placing every path at slot 0 before any loaded tabs.
    pub(crate) fn set_deferred_files(&mut self, paths: Vec<std::path::PathBuf>) {
        self.deferred_files =
            paths.into_iter().map(|path| crate::panels::tabs_bar::DeferredTab { path, before_tab: 0 }).collect();
    }

    /// Appends deferred session paths at the end of the current tab strip.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn append_deferred_files(&mut self, paths: Vec<std::path::PathBuf>) {
        let before_tab = self.tabs.len();
        self.deferred_files
            .extend(paths.into_iter().map(|path| crate::panels::tabs_bar::DeferredTab { path, before_tab }));
    }

    /// Keeps deferred tab strip positions valid when loaded tab `index` is removed.
    pub(super) fn shift_deferred_on_remove(&mut self, index: usize) {
        for d in &mut self.deferred_files {
            if d.before_tab > index {
                d.before_tab -= 1;
            }
        }
    }

    // Deferred paths stay interleaved with loaded tabs and queued opens always follow them.
    fn session_paths(&self) -> impl Iterator<Item = &std::path::Path> {
        let mut deferred = self.deferred_files.iter().peekable();
        let mut tabs = self.tabs.iter().enumerate().peekable();
        std::iter::from_fn(move || loop {
            if deferred.peek().is_some_and(|d| tabs.peek().is_none_or(|(i, _)| d.before_tab <= *i)) {
                return deferred.next().map(|d| d.path.as_path());
            }
            if let Some(path) = tabs.next()?.1.path() {
                return Some(path);
            }
        })
        .chain(self.open_jobs.paths().map(|p| p.as_path()))
    }

    /// Compare borrowed paths without building a session on every frame. A duplicate queued path
    /// conservatively takes the rebuild path, where we deduplicate in encounter order.
    pub(crate) fn matches_session<'a>(&self, observed: &mut impl Iterator<Item = &'a WindowState>) -> bool {
        let mut paths = self.session_paths().peekable();
        if paths.peek().is_none() {
            return true;
        }
        let Some(saved) = observed.next() else { return false };
        if self.geometry != (saved.position, saved.size) {
            return false;
        }
        let active = self.tabs.get(self.active).and_then(Tab::path);
        let mut selected = 0;
        let mut count = 0;
        for (i, path) in paths.enumerate() {
            if saved.files.get(i).is_none_or(|p| p.as_os_str() != path.as_os_str()) {
                return false;
            }
            if Some(path) == active {
                selected = i;
            }
            count += 1;
        }
        count == saved.files.len() && selected == saved.active
    }

    pub fn session_state(&self) -> WindowState {
        let mut files = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let active_path = self.tabs.get(self.active).and_then(Tab::path);
        let mut active = 0;
        for path in self.session_paths() {
            if seen.insert(path) {
                if Some(path) == active_path {
                    active = files.len();
                }
                files.push(path.to_path_buf());
            }
        }
        WindowState { files, active, position: self.geometry.0, size: self.geometry.1 }
    }

    pub(crate) fn evict_caches(&mut self) {
        for tab in &mut self.tabs {
            tab.release_caches();
            tab.view.clear_row_cache();
            if let Some(ctx) = &self.open_jobs.context {
                crate::preview::release_cached_state(ctx, tab.uid);
                crate::doc_view::release_cached(ctx, tab.uid);
            }
        }
        self.preview.release();
    }

    /// Returns keyboard focus to the active document's editor widget (small or large view).
    pub(super) fn focus_editor(&self, ctx: &egui::Context) {
        if self.page.is_some() {
            return;
        }
        let tab = self.tab();
        let id =
            if tab.is_large() { crate::large_view::widget_id(tab.uid) } else { crate::editor_view::widget_id(tab.uid) };
        ctx.memory_mut(|m| m.request_focus(id));
    }

    pub(crate) fn welcome_is_only_tab(&self) -> bool {
        !self.welcome_dismissed
            && crate::panels::welcome::applies(&self.tabs)
            && self.deferred_files.is_empty()
            && !self.settings_open
            && self.viewer.is_none()
            && self.ext_details.is_none()
            && !self.has_git_diff_tabs()
    }

    fn has_git_diff_tabs(&self) -> bool {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            !self.git_diffs.entries.is_empty()
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        false
    }

    fn close_welcome(&mut self) {
        if self.welcome_is_only_tab() {
            return;
        }
        self.welcome_dismissed = true;
        if self.page == Some(Page::Welcome) {
            self.page = None;
        }
    }

    /// Records the active tab in MRU order (newest at the end).
    pub(super) fn touch_mru(&mut self) {
        if let Some(uid) = self.tabs.get(self.active).map(|t| t.uid) {
            if self.mru_tabs.last() != Some(&uid) {
                self.mru_tabs.retain(|&u| u != uid);
                self.mru_tabs.push(uid);
            }
        }
    }

    /// Tab indices ordered most-recently-used first (active tab at index 0).
    pub(super) fn mru_ordered_indices(&self) -> Vec<usize> {
        let mut remaining: std::collections::HashMap<_, _> =
            self.tabs.iter().enumerate().map(|(i, t)| (t.uid, i)).collect();
        let mut out = Vec::with_capacity(self.tabs.len());
        if let Some(active) = self.tabs.get(self.active) {
            remaining.remove(&active.uid);
            out.push(self.active);
        }
        out.extend(self.mru_tabs.iter().rev().filter_map(|id| remaining.remove(id)));
        out.extend(self.tabs.iter().enumerate().filter_map(|(i, t)| remaining.contains_key(&t.uid).then_some(i)));
        out
    }

    pub fn document_bytes(&self) -> usize {
        self.tabs.iter().fold(0usize, |total, tab| total.saturating_add(tab.admission_bytes()))
    }

    #[cfg(test)]
    pub(crate) fn run_focus_for_test(&mut self, focus: bool) {
        self.focus = focus;
    }

    #[cfg(test)]
    pub(crate) fn is_focus_for_test(&self) -> bool {
        self.focus
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub(crate) fn seed_source_control_for_idle_test(
        &mut self,
        root: &std::path::Path,
        status: git_companion::Status,
        history: Vec<git_companion::Commit>,
    ) {
        self.side.mode = crate::panels::side::SideMode::SourceControl;
        self.side.tree.set_root(root.to_owned());
        self.side.git.seed_review(status, history);
    }

    #[cfg(test)]
    pub(crate) fn run_cmd_for_test(&mut self, cmd: crate::commands::Command, sh: &mut crate::shared::Shared) {
        self.run(cmd, sh);
    }

    #[cfg(test)]
    pub(crate) fn apply_actions_for_test(
        &mut self,
        actions: Vec<crate::actions::Action>,
        sh: &mut crate::shared::Shared,
    ) {
        self.apply_all(actions, sh);
    }

    #[cfg(test)]
    pub(crate) fn toast_text(&self) -> Option<&str> {
        self.toast.as_ref().map(|(s, _)| s.as_str())
    }

    #[cfg(test)]
    pub(crate) fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.text.as_str())
    }

    #[cfg(test)]
    pub(crate) fn clear_toast_for_test(&mut self) {
        self.toast = None;
    }

    #[cfg(test)]
    pub(crate) fn open_path_for_test(&mut self, path: &std::path::Path, sh: &mut crate::shared::Shared) {
        self.open_path(path, sh);
    }

    #[cfg(test)]
    pub(crate) fn has_open_jobs_for_test(&self) -> bool {
        self.open_jobs.paths().next().is_some()
    }

    #[cfg(test)]
    pub(crate) fn poll_open_jobs_for_test(&mut self, sh: &mut crate::shared::Shared) {
        self.poll_open_jobs(sh);
    }

    #[cfg(test)]
    pub(crate) fn has_save_job_for_test(&self) -> bool {
        self.save_job.is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_transform_job_for_test(&self) -> bool {
        self.transform_job.is_some()
    }

    #[cfg(test)]
    pub(crate) fn poll_transform_for_test(&mut self, sh: &mut crate::shared::Shared) {
        self.poll_transform(sh);
    }

    #[cfg(test)]
    pub(crate) fn has_viewer_for_test(&self) -> bool {
        self.viewer.is_some()
    }

    #[cfg(test)]
    pub(crate) fn open_viewer_for_test(&mut self, path: std::path::PathBuf) {
        self.open_viewer(path);
    }

    #[cfg(test)]
    pub(crate) fn find_mut_for_test(&mut self) -> &mut FindState {
        &mut self.find
    }

    #[cfg(test)]
    pub(crate) fn refresh_find_for_test(&mut self, ctx: &egui::Context) {
        self.find.refresh(&self.tabs[self.active], ctx);
    }

    #[cfg(test)]
    pub(crate) fn open_settings_for_test(&mut self) {
        self.settings_open = true;
        self.page = Some(Page::Settings);
    }

    #[cfg(test)]
    pub(crate) fn show_welcome_for_test(&mut self) {
        self.page = Some(Page::Welcome);
    }

    #[cfg(test)]
    pub(crate) fn request_close_tab_for_test(&mut self, index: usize) {
        self.request_close_tab(index);
    }

    #[cfg(all(test, feature = "plugins"))]
    pub(crate) fn has_ext_jobs_for_test(&self) -> bool {
        self.ext.transfer_blocked()
    }

    #[cfg(all(test, feature = "plugins"))]
    pub(crate) fn poll_ext_jobs_for_test(&mut self, ctx: &egui::Context, sh: &crate::shared::Shared) {
        self.poll_ext_jobs(ctx, sh);
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub(crate) fn terminal_is_empty_for_test(&self) -> bool {
        self.terminals.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn run_terminal_toggle_for_test(&mut self, sh: &mut crate::shared::Shared) {
        self.run_terminal_toggle(sh);
    }

    #[cfg(test)]
    pub(crate) fn run_terminal_new_for_test(&mut self, sh: &mut crate::shared::Shared) {
        self.run_terminal_new(sh);
    }

    #[cfg(test)]
    pub(crate) fn run_terminal_split_for_test(&mut self, sh: &mut crate::shared::Shared) {
        self.run_terminal_split(sh);
    }
}
