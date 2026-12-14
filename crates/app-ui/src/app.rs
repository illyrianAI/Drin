//! The application: owns all windows, the settings, and session persistence, and implements the shell's `Host`.

#[cfg(feature = "dev-tools")]
use crate::{
    debug_script::{Poll as ScriptPoll, Script},
    debug_shot::ScreenshotHook,
};
use crate::{housekeeping::Housekeeping, journal::Journal, shared::Shared, theme, window::EditorWindow};
use app_io::{Session, Settings, WindowState};
use app_shell::{Host, Request, WindowKey, WindowSpec};
use egui::Context;
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

const DEFAULT_SIZE: [f32; 2] = [1100.0, 750.0];
const SESSION_STRUCTURAL_DELAY: Duration = Duration::from_secs(2);
const SESSION_COSMETIC_DELAY: Duration = Duration::from_secs(15);

#[derive(Default)]
struct SessionDebounce {
    saved: Session,
    observed: Session,
    due: Option<Instant>,
    retried: bool,
}

impl SessionDebounce {
    fn new(session: Session) -> Self {
        Self { observed: session.clone(), saved: session, due: None, retried: false }
    }

    fn structural_diff(a: &Session, b: &Session) -> bool {
        a.windows.len() != b.windows.len() || a.windows.iter().zip(&b.windows).any(|(wa, wb)| wa.files != wb.files)
    }

    fn tick(
        &mut self,
        current: Session,
        now: Instant,
        save: impl FnOnce(&Session) -> app_io::IoResult<()>,
    ) -> Option<Duration> {
        if current != self.observed {
            self.observed = current;
            self.retried = false;
            if self.observed == self.saved {
                self.due = None;
            } else {
                let delay = if Self::structural_diff(&self.saved, &self.observed) {
                    SESSION_STRUCTURAL_DELAY
                } else {
                    SESSION_COSMETIC_DELAY
                };
                self.due = Some(now + delay);
            }
        }
        self.persist_if_due(now, save)
    }

    fn persist_if_due(
        &mut self,
        now: Instant,
        save: impl FnOnce(&Session) -> app_io::IoResult<()>,
    ) -> Option<Duration> {
        let due = self.due?;
        if now < due {
            return Some(due - now);
        }
        self.due = None;
        if save(&self.observed).is_ok() {
            self.saved.clone_from(&self.observed);
        } else if !self.retried {
            // Give a transient failure one retry. Persistent failures must not wake an idle editor.
            self.retried = true;
            self.due = Some(now + SESSION_COSMETIC_DELAY);
            return Some(SESSION_COSMETIC_DELAY);
        }
        None
    }

    fn flush(&mut self, current: Session, save: impl FnOnce(&Session) -> app_io::IoResult<()>) {
        self.observed = current;
        self.due = None;
        if self.observed != self.saved && save(&self.observed).is_ok() {
            self.saved.clone_from(&self.observed);
        }
    }
}

#[path = "app/close.rs"]
mod close;
#[path = "app/close_tests.rs"]
#[cfg(test)]
mod close_tests;
#[path = "app/drag.rs"]
mod drag;
#[path = "app/drag_tests.rs"]
#[cfg(test)]
mod drag_tests;
#[path = "app/drops.rs"]
mod drops;
#[path = "app/instance.rs"]
mod instance;
#[path = "app/preferences.rs"]
pub(crate) mod preferences;
#[path = "app/tests.rs"]
#[cfg(test)]
mod tests;
#[path = "app/transfer.rs"]
mod transfer;

pub struct DrinApp {
    drag: Option<drag::Transaction>,
    instance: Option<app_io::instance::Instance>,
    safe_mode: bool,
    last_instance_poll: Option<Instant>,
    focused_window: Option<WindowKey>,
    pending_transfers: HashMap<WindowKey, (WindowKey, u64)>,
    windows: Vec<EditorWindow>,
    settings: Settings,
    preferences: preferences::Preferences,
    locale_generation: (u64, u64),
    applied_language: Option<String>,
    next_window_id: u64,
    quitting: bool,
    exit_requested: bool,
    quit_prompt: bool,
    quit_after_save: bool,
    request_quit: bool,
    pending_focus: Option<WindowKey>,
    quit_dialog_focus: Option<WindowKey>,
    pending_spawn: Vec<Vec<PathBuf>>,
    session_debounce: SessionDebounce,
    applied_style: HashMap<WindowKey, (bool, u32, u32)>,
    /// Fingerprint of the extension theme last applied (0: built-in); a change re-styles every window.
    applied_theme: u64,
    /// Cached `(settings.theme, ext::runtime_key(), fingerprint)` to avoid locking `ext::themes()` every frame.
    theme_fingerprint_cache: Option<(Option<String>, (u64, u64), u64)>,
    #[cfg(feature = "dev-tools")]
    screenshot: Option<ScreenshotHook>,
    housekeeping: Housekeeping,
    #[cfg(feature = "dev-tools")]
    script: Option<Script>,
    journal: Journal,
    journal_warning_shown: bool,
}

impl DrinApp {
    /// `options.files` are opened in the first window in addition to the restored session.
    pub fn with_options(session: Session, options: crate::Options) -> Self {
        let cli_files = options.files.clone();
        let mut settings = Settings::load();
        if let Some(root) = settings.workspace_root.as_mut() {
            if let Ok(canonical) = app_io::files::canonicalize_clean(root) {
                *root = canonical;
            }
        }
        let preferences = preferences::Preferences::new(&settings);
        let session_debounce = SessionDebounce::new(session.clone());
        let mut app = Self {
            instance: None,
            safe_mode: options.safe_mode,
            last_instance_poll: None,
            focused_window: None,
            pending_transfers: HashMap::new(),
            drag: None,
            windows: Vec::new(),
            settings,
            preferences,
            locale_generation: (0, 0),
            applied_language: None,
            next_window_id: 0,
            quitting: false,
            exit_requested: false,
            quit_prompt: false,
            quit_after_save: false,
            request_quit: false,
            pending_focus: None,
            quit_dialog_focus: None,
            pending_spawn: Vec::new(),
            session_debounce,
            applied_style: HashMap::new(),
            applied_theme: 0,
            theme_fingerprint_cache: None,
            #[cfg(feature = "dev-tools")]
            screenshot: ScreenshotHook::from_env(),
            housekeeping: Housekeeping::default(),
            #[cfg(feature = "dev-tools")]
            script: Script::from_env(),
            journal: Journal::from_default_location(),
            journal_warning_shown: false,
        };
        crate::builtins::sync_registry(&app.settings);
        #[cfg(feature = "plugins")]
        Self::start_extensions(&options, &app.settings);
        #[cfg(not(feature = "plugins"))]
        let _ = &options;
        app.refresh_locale();
        app.restore(session, cli_files);
        app.restore_recovered();
        app.show_extension_messages();
        memtrim::after_work(1024 * 1024);
        app
    }

    fn restore(&mut self, session: Session, cli_files: Vec<PathBuf>) {
        for state in session.windows {
            #[cfg(target_os = "android")]
            if let Some(window) = self.windows.first_mut() {
                window.append_deferred_files(state.files);
                continue;
            }
            let idx = self.add_window(window_spec(Some(&state)));
            let active = state.files.get(state.active).cloned();
            self.windows[idx].set_deferred_files(state.files);
            if let Some(path) = active {
                self.open_into(idx, &[path]);
            }
        }
        if self.windows.is_empty() {
            self.add_window(window_spec(None));
        }
        self.open_into(0, &cli_files);
    }

    /// Starts the extension runtime: admin policy, installed extensions and `--extension-dev`
    /// packages. Nothing runs until first used.
    #[cfg(feature = "plugins")]
    fn start_extensions(options: &crate::Options, settings: &Settings) {
        let config = app_io::paths::config_dir().ok();
        let policy = extensions::policy::system_path(|k| std::env::var_os(k), app_io::paths::Platform::current())
            .map_or(extensions::PolicyState::Absent, |path| extensions::policy::load(&path));
        let runtime = extensions::Runtime::start(extensions::StartOptions {
            root: config.as_ref().map(|c| c.join("extensions")),
            policy: Some(policy),
            builtin_git: cfg!(any(target_os = "linux", target_os = "windows", target_os = "macos")),
            safe_mode: options.safe_mode,
            developer_mode: settings.developer_mode,
            dev_paths: options.dev_extensions.clone(),
            system_dir: extensions::policy::system_extensions_dir(
                |k| std::env::var_os(k),
                app_io::paths::Platform::current(),
            ),
        });
        crate::ext::set_runtime(Some(runtime));
    }

    /// Shows notices the extension runtime collected (startup problems, development reloads) as a toast.
    fn show_extension_messages(&mut self) {
        #[cfg(feature = "plugins")]
        if let Some(runtime) = crate::ext::runtime() {
            let messages = runtime.take_messages();
            if let (Some(first), Some(window)) = (messages.first(), self.windows.first_mut()) {
                let more = if messages.len() > 1 {
                    format!(" (+{} more in the Extensions panel)", messages.len() - 1)
                } else {
                    String::new()
                };
                window.toast(format!("{first}{more}"));
            }
        }
    }

    /// Extension housekeeping (idle unload, development reload), once per frame of the first window.
    fn extension_tick(&mut self, ctx: &Context) {
        #[cfg(feature = "plugins")]
        if let Some(wait) = crate::ext::runtime().and_then(|r| r.tick()) {
            ctx.request_repaint_after(wait);
        }
        #[cfg(not(feature = "plugins"))]
        let _ = ctx;
        self.show_extension_messages();
    }

    /// Unsaved buffers from a crashed run reappear as dirty tabs in the first window.
    fn restore_recovered(&mut self) {
        let entries = self.journal.recovered();
        let other = self.other_document_bytes(0);
        let window = &mut self.windows[0];
        let mut count = 0;
        for entry in entries {
            let id = entry.id.clone();
            if window.restore_entry(entry, other) {
                self.journal.restored(&id, window.tab().uid);
                count += 1;
            } else {
                self.journal.defer(&id);
            }
        }
        if self.journal.recovery_deferred {
            window.set_notice(format!("Recovered {count} buffer(s). More recovery files remain on disk. Check free memory and enabled document formats before restarting."));
        } else if count != 0 {
            window.set_notice(format!(
                "Recovered {count} unsaved buffer(s) from the last session. Save them to keep them."
            ));
        }
    }

    fn add_window(&mut self, spec: WindowSpec) -> usize {
        let key = self.next_window_id;
        let is_root = self.windows.is_empty();
        self.next_window_id += 1;
        self.windows.push(EditorWindow::new(key, is_root, spec));
        self.windows.len() - 1
    }

    fn index_of(&self, key: WindowKey) -> Option<usize> {
        self.windows.iter().position(|w| w.key == key)
    }

    fn open_into(&mut self, window: usize, files: &[PathBuf]) {
        for f in files {
            self.windows[window].queue_open(f.clone(), None);
        }
    }

    fn other_document_bytes(&self, index: usize) -> usize {
        self.windows
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .fold(0usize, |sum, (_, window)| sum.saturating_add(window.document_bytes()))
    }

    /// Save As must not create a second tab for a peer's file, even when the peer is clean.
    fn protected_paths(&self, index: usize, collect_dirty: bool) -> Vec<PathBuf> {
        let save_as = self.windows.len() > 1 && self.windows[index].save_picker_pending();
        let mut paths = Vec::new();
        if collect_dirty || save_as {
            for (i, window) in self.windows.iter().enumerate() {
                for tab in &window.tabs {
                    if (save_as && i != index) || (collect_dirty && tab.is_dirty()) {
                        if let Some(path) = tab.path() {
                            paths.push(path.to_owned());
                        }
                    }
                }
            }
        }
        paths
    }

    fn session(&self) -> Session {
        Session {
            windows: self.windows.iter().map(EditorWindow::session_state).filter(|w| !w.files.is_empty()).collect(),
        }
    }

    /// Trailing-edge debounced session persistence (2 s structural, 15 s cosmetic); requests a repaint only while due.
    fn tick_session(&mut self, ctx: &Context) {
        let now = Instant::now();
        let mut observed = self.session_debounce.observed.windows.iter();
        let unchanged = self.windows.iter().all(|w| w.matches_session(&mut observed)) && observed.next().is_none();
        let wait = if unchanged {
            self.session_debounce.persist_if_due(now, Session::save)
        } else {
            self.session_debounce.tick(self.session(), now, Session::save)
        };
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
    }

    fn flush_session(&mut self) {
        let session = self.session();
        self.session_debounce.flush(session, Session::save);
    }

    fn theme_fingerprint(&mut self) -> u64 {
        let runtime_key = crate::ext::runtime_key();
        if let Some((cached_theme, cached_key, fp)) = &self.theme_fingerprint_cache {
            if *cached_key == runtime_key && *cached_theme == self.settings.theme {
                return *fp;
            }
        }
        let fp = theme::fingerprint(&self.settings);
        self.theme_fingerprint_cache = Some((self.settings.theme.clone(), runtime_key, fp));
        fp
    }

    /// Applies theme and font size to one window's context when they changed (each window has its own context).
    /// Returns `true` when style was updated.
    fn apply_style(&mut self, key: WindowKey, ctx: &Context) -> bool {
        let theme = self.theme_fingerprint();
        if theme != self.applied_theme {
            // A different theme (or its extension went away): restyle every window and drop coloured layouts.
            self.applied_theme = theme;
            self.applied_style.clear();
            for w in &mut self.windows {
                w.tabs.iter_mut().for_each(|t| t.layout_cache = None);
            }
        }
        let wanted = (self.settings.dark_mode, self.settings.font_size.to_bits(), self.settings.ui_zoom.to_bits());
        if self.applied_style.get(&key) != Some(&wanted) {
            theme::apply(ctx, &self.settings);
            if font_size_changed(self.applied_style.get(&key), &wanted) {
                theme::reset_font_atlas(ctx); // keep one size's glyphs, not every size zoomed through
            }
            self.applied_style.insert(key, wanted);
            // Restyling re-lays-out every visible text; return the freed layouts to the OS when things settle.
            memtrim::after_work(self.windows.iter().map(|w| w.tab().doc.buffer().len()).sum::<usize>() * 200);
            true
        } else {
            false
        }
    }

    fn refresh_locale(&mut self) {
        self.locale_generation = crate::ext::runtime_key();
        let font = crate::i18n::font_generation();
        self.applied_language.clone_from(&self.settings.language);
        crate::i18n::apply_preference(self.settings.language.as_deref());
        if font != crate::i18n::font_generation() {
            for window in &mut self.windows {
                for tab in &mut window.tabs {
                    tab.layout_cache = None;
                }
            }
        }
        for window in &self.windows {
            window.request_repaint();
        }
    }

    fn tick_preferences(&mut self, ctx: &Context) {
        let now = Instant::now();
        let before = self.preferences.status;
        if self.preferences.changed(&self.settings, now) {
            for window in &self.windows {
                window.request_repaint();
            }
        }
        if let Some(wait) = self.preferences.tick(now, Settings::save) {
            ctx.request_repaint_after(wait);
        }
        if before != self.preferences.status {
            for window in &self.windows {
                window.request_repaint();
            }
        }
    }

    /// Each save may change the retained document size, even synchronously.
    fn for_each_save_window(
        windows: &mut [EditorWindow],
        sh: &mut Shared,
        mut save: impl FnMut(&mut EditorWindow, &mut Shared),
    ) {
        let previous = sh.other_document_bytes;
        let mut total = windows.iter().fold(0usize, |sum, w| sum.saturating_add(w.document_bytes()));
        for window in windows {
            sh.other_document_bytes = total.saturating_sub(window.document_bytes());
            save(window, sh);
            total = sh.other_document_bytes.saturating_add(window.document_bytes());
        }
        sh.other_document_bytes = previous;
    }

    fn quit_dialog(&mut self, ctx: &Context) {
        if self.quit_after_save || self.quit_blocked() {
            return;
        }
        let titles: Vec<String> = self.windows.iter().flat_map(EditorWindow::dirty_titles).collect();
        if titles.is_empty() {
            self.begin_quit();
            return;
        }
        let mut choice = None;
        let dirty_windows = self.windows.iter().filter(|w| w.has_dirty()).count();
        let response = egui::Modal::new(egui::Id::unique("quit-dialog")).show(ctx, |ui| {
            let p = theme::palette(ui);
            ui.set_width((ctx.content_rect().width() - 32.0).clamp(280.0, 440.0));
            if crate::panels::modal::title_bar(ui, &crate::i18n::tr("app.quit_title", "Quit Drin?")) {
                self.quit_prompt = false;
                self.quit_dialog_focus = None;
            }
            ui.label(format!(
                "{} {} ({dirty_windows})",
                crate::i18n::tr("app.unsaved_tabs_across_windows", "Unsaved tabs:"),
                titles.len(),
            ));
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0, p.line))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical().id_salt("quit-dirty-titles").max_height(200.0).show(ui, |ui| {
                        for title in &titles {
                            ui.label(title);
                        }
                    });
                });
            ui.label(
                egui::RichText::new(crate::i18n::tr(
                    "app.quit_journal_note",
                    "Quitting without saving discards these changes and their recovery copies.",
                ))
                .small()
                .color(p.faint),
            );
            crate::panels::modal::footer(ui, &crate::i18n::tr("app.esc_cancels", "Esc cancels"), |ui| {
                if crate::panels::modal::primary(ui, &crate::i18n::tr("app.save_all_quit", "Save all & quit")) {
                    choice = Some(true);
                }
                if crate::panels::modal::plain(ui, &crate::i18n::tr("status.cancel", "Cancel")) {
                    self.quit_prompt = false;
                    self.quit_dialog_focus = None;
                }
                if crate::panels::modal::destructive(
                    ui,
                    &crate::i18n::tr("app.quit_without_saving", "Quit without saving"),
                ) {
                    choice = Some(false);
                }
            });
        });
        if response.should_close() {
            self.quit_prompt = false;
            self.quit_dialog_focus = None;
        }
        match choice {
            Some(true) => {
                let mut spawn = Vec::new();
                let mut sh = Shared {
                    settings: &mut self.settings,
                    spawn: &mut spawn,
                    quitting: false,
                    request_quit: false,
                    dirty_paths: &[],
                    other_document_bytes: 0,
                };
                let mut all_saved = true;
                Self::for_each_save_window(&mut self.windows, &mut sh, |w, shared| {
                    all_saved &= w.save_all(shared);
                });
                if all_saved {
                    self.begin_quit();
                } else if self.windows.iter().any(|w| w.has_dialog() || w.document_job_pending())
                    && !self.windows.iter().any(|w| w.save_flow_failed)
                {
                    self.quit_after_save = true;
                    if let Some(dialog_win) = self.windows.iter().find(|w| w.has_dialog()) {
                        self.quit_dialog_focus = Some(dialog_win.key);
                        self.pending_focus = Some(dialog_win.key);
                        dialog_win.request_repaint();
                    }
                } else if self.windows.iter().any(|w| w.save_flow_failed) {
                    self.quit_prompt = false;
                    self.quit_dialog_focus = None;
                }
            }
            Some(false) => self.begin_quit(),
            None => {}
        }
    }

    fn quit_blocked(&self) -> bool {
        self.windows.iter().any(EditorWindow::window_close_blocked)
    }

    fn begin_quit(&mut self) {
        if self.quit_blocked() {
            return;
        }
        self.flush_session();
        self.quitting = true;
        self.exit_requested = true;
    }
}

impl Host for DrinApp {
    fn drag_preview_rect(&self, key: WindowKey) -> Option<egui::Rect> {
        let window = &self.windows[self.index_of(key)?];
        window.begin_drag?;
        window.drag_preview_rect()
    }
    fn files_dropped(&mut self, key: WindowKey, paths: Vec<PathBuf>) -> Vec<Request> {
        self.accept_drop(key, paths)
    }
    fn drop_error(&mut self, key: WindowKey, error: &str) {
        if let Some(i) = self.index_of(key) {
            self.windows[i].toast(error);
            self.windows[i].request_repaint();
        }
    }
    fn tab_drag_begin(&mut self, source: WindowKey, uid: u64) {
        self.begin_drag(source, uid);
    }
    fn tab_drag_motion(&mut self, target: Option<(WindowKey, egui::Pos2)>, live: bool) -> Vec<Request> {
        self.drag_motion(target, live)
    }
    fn tab_drag_end(&mut self, cancelled: bool, target: Option<(WindowKey, egui::Pos2)>) -> Vec<Request> {
        self.end_drag(cancelled, target)
    }
    fn poll(&mut self) -> (Vec<Request>, Option<Duration>) {
        let (requests, mut next) = self.poll_instance();
        if self.windows.iter().any(|w| w.usage_visible) {
            if let Some((delay, changed)) = crate::usage::refresh(Instant::now()) {
                next = Some(next.map_or(delay, |d| d.min(delay)));
                if changed {
                    for w in self.windows.iter().filter(|w| w.usage_visible) {
                        w.request_repaint();
                    }
                }
            }
        }
        (requests, next)
    }

    fn focused(&mut self, key: WindowKey) {
        self.focused_window = Some(key);
    }

    fn window_opened(&mut self, key: WindowKey, ctx: &Context) -> Vec<Request> {
        if let Some(index) = self.index_of(key) {
            self.windows[index].attach_context(ctx);
            self.apply_style(key, ctx);
        }
        self.finish_transfer_window(key)
    }

    fn window_open_failed(&mut self, key: WindowKey, error: &str) -> bool {
        self.cancel_transfer_window(key, error)
    }

    fn initial_windows(&mut self) -> Vec<(WindowKey, WindowSpec)> {
        self.windows.iter().map(|w| (w.key, w.spec.clone())).collect()
    }

    fn ui(&mut self, key: WindowKey, ui: &mut egui::Ui) {
        let Some(index) = self.index_of(key) else { return };
        let ctx = ui.ctx().clone();
        if self.locale_generation != crate::ext::runtime_key() {
            self.refresh_locale();
        }
        if self.apply_style(key, &ctx) {
            ui.set_style(ctx.style_of(ctx.theme()));
        }
        self.windows[index].set_persistence_status(self.preferences.status, self.journal.unavailable());
        let is_root = index == 0;
        #[cfg(feature = "dev-tools")]
        // With a script running, the screenshot waits until the script's last step (it shows the result).
        if is_root && self.script.is_none() && self.screenshot.as_mut().is_some_and(|h| h.update(&ctx)) {
            self.begin_quit();
        }
        let collect_dirty = self.windows[index].confirming_folder_replace();
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        let collect_dirty = {
            let collect_dirty = collect_dirty
                || self.windows[index].confirming_git_worktree_change()
                || self.windows[index].resolving_git_conflict();
            let scopes =
                self.windows.iter().filter_map(EditorWindow::git_worktree_scope).map(ToOwned::to_owned).collect();
            let file_jobs = collect_dirty && self.windows.iter().any(EditorWindow::git_file_job);
            self.windows[index].prepare_git_frame(scopes, file_jobs);
            collect_dirty
        };
        let dirty_paths = self.protected_paths(index, collect_dirty);
        let other_document_bytes = self.other_document_bytes(index);
        let targets = self
            .windows
            .iter()
            .enumerate()
            .filter(|(_, w)| w.key != key && !w.closed)
            .map(|(i, w)| {
                (w.key, format!("{} {} — {}", crate::i18n::tr("tabs.window", "Window"), i + 1, w.tab().title()))
            })
            .collect();
        let mut sh = Shared {
            settings: &mut self.settings,
            spawn: &mut self.pending_spawn,
            quitting: self.quitting,
            request_quit: false,
            dirty_paths: &dirty_paths,
            other_document_bytes,
        };
        let total_windows = self.windows.len();
        self.windows[index].transfer_targets = targets;
        self.windows[index].set_window_position(index + 1, total_windows);
        self.windows[index].drag_guard = self.drag.is_some();
        self.windows[index].quit_prompt = self.quit_prompt && !self.quit_after_save;
        self.windows[index].ui(ui, &mut sh);
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            if let Some(scope) = self.windows[index].take_git_save_request() {
                let scopes: Vec<_> =
                    self.windows.iter().filter_map(EditorWindow::git_worktree_scope).map(ToOwned::to_owned).collect();
                Self::for_each_save_window(&mut self.windows, &mut sh, |window, shared| {
                    window.prepare_git_frame(scopes.clone(), true);
                    window.save_flow_failed = false;
                    window.save_git_tabs(&scope, shared);
                });
            }
            if let Some(scope) = self.windows[index].take_git_worktree_change() {
                for window in &mut self.windows {
                    window.refresh_git_worktree(&scope);
                }
            }
        }
        self.request_quit |= sh.request_quit;
        if self.apply_style(key, &ctx) {
            ctx.request_repaint();
        }
        if self.applied_language != self.settings.language {
            self.refresh_locale();
        }
        self.tick_preferences(&ctx);
        if self.request_quit {
            self.process_quit_request();
        }
        if is_root {
            self.root_frame(&ctx);
        }
    }

    fn after_frame(&mut self, key: WindowKey, ctx: &Context) -> Vec<Request> {
        let mut requests = self.process_transfers(key);
        if let Some(i) = self.index_of(key) {
            if let Some(uid) = self.windows[i].begin_drag.take() {
                requests.push(Request::BeginTabDrag(key, uid));
            }
        }
        requests.extend(self.close_finished_documents(key));
        requests.extend(self.finish_window_close(key));
        if self.windows.is_empty() {
            self.exit_requested = true;
        }
        for files in std::mem::take(&mut self.pending_spawn) {
            if self.windows.len() >= app_io::session::MAX_WINDOWS {
                if let Some(window) = self.windows.first_mut() {
                    window.toast(crate::i18n::tr("app.window_limit", "Window limit reached; close a window first."));
                }
                break;
            }
            let idx = self.add_window(window_spec(None));
            self.open_into(idx, &files);
            requests.push(Request::Open(self.windows[idx].key, self.windows[idx].spec.clone()));
        }
        self.tick_session(ctx);
        if let Some(wait) = self.journal.tick(Instant::now(), &self.windows) {
            ctx.request_repaint_after(wait);
        }
        let warn = self.journal.unavailable() && self.windows.iter().any(EditorWindow::has_dirty);
        if warn && !self.journal_warning_shown {
            if let Some(window) = self.windows.first_mut() {
                window.toast(crate::i18n::tr(
                    "app.journal_unavailable",
                    "Some unsaved work cannot be journaled. Save your documents to keep them safe.",
                ));
            }
        }
        self.journal_warning_shown = warn;
        if self.housekeeping.tick(ctx) {
            requests.push(Request::TrimMemory);
        }
        if self.windows.first().is_some_and(|w| w.key == key) {
            self.extension_tick(ctx);
        }
        if self.quit_after_save {
            if self.windows.iter().any(|w| w.save_flow_failed) {
                self.quit_after_save = false;
                self.quit_prompt = false;
                self.quit_dialog_focus = None;
            } else if !self.quit_blocked() && !self.windows.iter().any(EditorWindow::has_dirty) {
                self.quit_after_save = false;
                self.quit_dialog_focus = None;
                self.begin_quit();
            } else if !self.quit_blocked() && !self.windows.iter().any(EditorWindow::has_dialog) {
                self.quit_after_save = false;
                self.quit_dialog_focus = None;
                if let Some(root) = self.windows.first() {
                    root.request_repaint();
                }
            } else if let Some(dialog_win) = self.windows.iter().find(|w| w.has_dialog()) {
                if self.quit_dialog_focus != Some(dialog_win.key) {
                    self.quit_dialog_focus = Some(dialog_win.key);
                    self.pending_focus = Some(dialog_win.key);
                    dialog_win.request_repaint();
                }
            }
        }
        if let Some(target) = self.pending_focus.take() {
            if self.index_of(target).is_some() && !requests.contains(&Request::Focus(target)) {
                requests.push(Request::Focus(target));
            }
        }
        if self.exit_requested {
            requests.push(Request::Exit);
        }
        requests
    }

    fn on_panic(&mut self) {
        self.journal.sync(&self.windows);
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn on_suspend(&mut self) {
        self.preferences.flush(&self.settings);
        self.flush_session();
        self.journal.sync(&self.windows);
        self.evict_rebuildable_caches();
    }

    fn on_memory_warning(&mut self) {
        self.evict_rebuildable_caches();
    }

    fn on_clipboard_error(&mut self, key: WindowKey) {
        if let Some(index) = self.index_of(key) {
            self.windows[index].toast(crate::i18n::tr(
                "clipboard.write-failed",
                "System clipboard unavailable. Paste in this window will use Drin's internal fallback; external apps cannot paste this text.",
            ));
        }
    }

    fn on_trim_memory(&mut self) {
        Housekeeping::trim_now();
    }

    fn on_exit(&mut self) {
        self.preferences.flush(&self.settings);
        self.flush_session();
        // A normal return from the OS event loop need not follow a user-confirmed quit.
        if self.exit_requested {
            self.journal.clear();
        } else {
            self.journal.sync(&self.windows);
            #[cfg(any(target_os = "android", target_os = "ios"))]
            self.evict_rebuildable_caches();
        }
    }
}

impl DrinApp {
    fn evict_rebuildable_caches(&mut self) {
        self.journal.release_anchor();
        for window in &mut self.windows {
            window.evict_caches();
        }
        #[cfg(feature = "plugins")]
        if let Some(rt) = crate::ext::runtime() {
            rt.unload_all_idle();
        }
        Housekeeping::trim_now();
    }

    fn process_quit_request(&mut self) {
        if !std::mem::take(&mut self.request_quit) {
            return;
        }
        if self.quit_blocked() {
            let message = if self.windows.iter().any(EditorWindow::has_save_pending) {
                crate::i18n::tr("app.wait_save_quit", "Wait for the current save before quitting.")
            } else {
                crate::i18n::tr("scm.switch_wait", "Wait for the current file or Git operation.")
            };
            if let Some(window) = self.windows.first_mut() {
                window.toast(message);
                window.request_repaint();
            }
        } else if self.windows.iter().any(EditorWindow::has_dirty) {
            self.quit_prompt = true;
            if let Some(root) = self.windows.first() {
                self.pending_focus = Some(root.key);
            }
            for window in &self.windows {
                window.request_repaint();
            }
        } else {
            self.begin_quit();
        }
    }

    /// Work that belongs to the application as a whole and is done while the first window draws: quit flow and the
    /// developer script.
    fn root_frame(&mut self, ctx: &Context) {
        self.process_quit_request();
        if self.quit_prompt && !self.quitting {
            self.quit_dialog(ctx);
        }
        #[cfg(feature = "dev-tools")]
        self.run_script(ctx);
    }

    #[cfg(feature = "dev-tools")]
    fn run_script(&mut self, ctx: &Context) {
        let Some(script) = self.script.as_mut() else { return };
        match script.poll(Instant::now()) {
            ScriptPoll::Run(command) => {
                let mut spawn = Vec::new();
                let mut sh = Shared {
                    settings: &mut self.settings,
                    spawn: &mut spawn,
                    quitting: false,
                    request_quit: false,
                    dirty_paths: &[],
                    other_document_bytes: 0,
                };
                self.windows[0].debug_run(command, &mut sh);
                eprintln!("  after step -> {}", self.windows[0].debug_status());
            }
            ScriptPoll::Quit if self.screenshot.is_some() => {
                self.script = None;
                ctx.request_repaint();
            }
            ScriptPoll::Quit => self.begin_quit(),
            // Keep frames flowing: a window the compositor considers hidden gets no frame callbacks otherwise.
            ScriptPoll::Wait => ctx.request_repaint(),
        }
    }
}

/// True when the editor font size or UI zoom differs from the one last applied (a first application or a theme switch is not a zoom).
pub(crate) fn font_size_changed(previous: Option<&(bool, u32, u32)>, wanted: &(bool, u32, u32)) -> bool {
    previous.is_some_and(|p| p.1 != wanted.1 || p.2 != wanted.2)
}

/// Window description from remembered geometry (position is only honoured where the platform exposes it).
pub fn window_spec(state: Option<&WindowState>) -> WindowSpec {
    WindowSpec::new("Drin", "drin", state.and_then(|s| s.size).unwrap_or(DEFAULT_SIZE))
        .with_position(state.and_then(|s| s.position))
}

#[cfg(test)]
impl DrinApp {
    pub(crate) fn test_app() -> Self {
        tests::app()
    }

    pub(crate) fn windows(&self) -> &[EditorWindow] {
        &self.windows
    }

    pub(crate) fn windows_mut(&mut self) -> &mut Vec<EditorWindow> {
        &mut self.windows
    }

    pub(crate) fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    pub(crate) fn add_window_for_test(&mut self, spec: WindowSpec) -> usize {
        self.add_window(spec)
    }

    pub(crate) fn set_journal_for_test(&mut self, journal: Journal) {
        self.journal = journal;
    }

    pub(crate) fn journal_mut(&mut self) -> &mut Journal {
        &mut self.journal
    }

    pub(crate) fn restore_recovered_for_test(&mut self) {
        self.restore_recovered();
    }

    pub(crate) fn set_quit_state_for_test(&mut self, quitting: bool, quit_prompt: bool) {
        self.quitting = quitting;
        self.quit_prompt = quit_prompt;
    }

    pub(crate) fn is_exiting_for_test(&self) -> bool {
        self.exit_requested || self.quitting
    }

    pub(crate) fn reset_instance_poll_for_test(&mut self) {
        self.last_instance_poll = None;
    }

    pub(crate) fn run_in_window_for_test(&mut self, index: usize, cmd: crate::commands::Command) {
        let other_document_bytes = self.other_document_bytes(index);
        let mut sh = Shared {
            settings: &mut self.settings,
            spawn: &mut self.pending_spawn,
            quitting: self.quitting,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes,
        };
        self.windows[index].run_cmd_for_test(cmd, &mut sh);
        self.request_quit |= sh.request_quit;
    }

    pub(crate) fn apply_in_window_for_test(&mut self, index: usize, actions: Vec<crate::actions::Action>) {
        let other_document_bytes = self.other_document_bytes(index);
        let mut sh = Shared {
            settings: &mut self.settings,
            spawn: &mut self.pending_spawn,
            quitting: self.quitting,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes,
        };
        self.windows[index].apply_actions_for_test(actions, &mut sh);
        self.request_quit |= sh.request_quit;
    }
}
