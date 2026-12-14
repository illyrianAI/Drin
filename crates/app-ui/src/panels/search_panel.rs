//! Find / replace across files. Searches run on a worker thread so the UI never blocks.

use crate::actions::{Action, Actions};
use editor_core::SearchQuery;
use egui::{Key, RichText, ScrollArea, TextEdit, TextStyle, Ui};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, TryRecvError},
        Arc,
    },
};
use workspace::{FileHits, ReplaceReport, SearchOptions};

/// A folder search/replace reads many files; treat it as heavy enough to warrant a trim.
const SEARCH_WORK_HINT: usize = 4 * 1024 * 1024;

type SearchResult = Result<Vec<FileHits>, String>;

#[derive(Default)]
struct WorkerCancel(Arc<AtomicBool>);
impl WorkerCancel {
    fn store(&self, value: bool, ordering: Ordering) {
        self.0.store(value, ordering);
    }
    fn handle(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }
}
impl Drop for WorkerCancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// One line of the flattened results list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    File(usize),
    Hit(usize, usize),
}

#[derive(Default)]
pub struct SearchPanel {
    pub query: SearchQuery,
    pub replacement: String,
    /// When true, replacements adapt to the casing of each matched span (`AB`).
    pub preserve_case: bool,
    pub extensions: String,
    pub include: String,
    pub exclude: String,
    pub focus: bool,
    query_history: super::find_bar::InputHistory,
    replace_history: super::find_bar::InputHistory,
    show_filters: bool,
    pub open_editors_only: bool,
    open_editor_paths: HashSet<PathBuf>,
    collapsed_files: HashSet<PathBuf>,
    results: Vec<FileHits>,
    rows: Vec<Row>,
    dismissed: HashSet<(usize, usize)>,
    root: Option<PathBuf>,
    searched_query: Option<SearchQuery>,
    searched_extensions: String,
    searched_include: String,
    searched_exclude: String,
    status: String,
    receiver: Option<Receiver<SearchResult>>,
    cancel: WorkerCancel,
    confirm_replace: Option<String>,
    replacing: Option<Receiver<Result<ReplaceReport, String>>>,
    replace_cancel: WorkerCancel,
    replace_report: Option<ReplaceReport>,
    write_blocked: bool,
    searched_empty: bool,
    pending_open_results: Option<String>,
}

fn plural<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 {
        singular
    } else {
        plural
    }
}

impl SearchPanel {
    pub(crate) fn busy(&self) -> bool {
        self.receiver.is_some() || self.replacing.is_some() || self.confirm_replace.is_some()
    }
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub(crate) fn writing(&self) -> bool {
        self.replacing.is_some()
    }

    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub(crate) fn set_write_blocked(&mut self, blocked: bool) {
        self.write_blocked = blocked;
    }

    pub fn confirming_replace(&self) -> bool {
        self.confirm_replace.is_some()
    }

    /// Takes the formatted search results document queued by the "Open in Editor" button.
    pub fn take_open_results(&mut self) -> Option<String> {
        self.pending_open_results.take()
    }

    /// Formats all active (non-dismissed) search hits into a standalone text report
    /// suitable for opening in an editor tab.
    pub fn format_results_document(&self) -> String {
        use std::fmt::Write as _;

        let (total_hits, total_files) = self.active_counts();
        let pattern = self.searched_query.as_ref().map_or(self.query.pattern.as_str(), |q| q.pattern.as_str());
        let mut out = String::with_capacity(64 + total_hits.min(10_000).saturating_mul(48));
        let _ = writeln!(
            out,
            "# Search: \"{pattern}\" — {total_hits} {} in {total_files} {}",
            plural(total_hits, "result", "results"),
            plural(total_files, "file", "files")
        );
        for (f, file) in self.results.iter().enumerate() {
            let active: Vec<&workspace::Hit> = file
                .hits
                .iter()
                .enumerate()
                .filter_map(|(h, hit)| (!self.dismissed.contains(&(f, h))).then_some(hit))
                .collect();
            if active.is_empty() {
                continue;
            }
            let rel = self
                .root
                .as_deref()
                .and_then(|b| file.path.strip_prefix(b).ok())
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(&file.path);
            let rel_path = rel.to_string_lossy().replace('\\', "/");
            let _ = writeln!(out, "\n{rel_path} ({} {}):", active.len(), plural(active.len(), "match", "matches"));
            for hit in active {
                let _ = writeln!(out, "  {}: {}", hit.pos.line, hit.line_text.trim());
            }
        }
        out
    }
    fn options(&self) -> SearchOptions {
        let extensions = self
            .extensions
            .split([',', ' '])
            .map(|e| e.trim().trim_start_matches('.'))
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
            .collect();
        SearchOptions {
            extensions,
            include: self.include.clone(),
            exclude: self.exclude.clone(),
            preserve_case: self.preserve_case,
            ..SearchOptions::default()
        }
    }

    pub(crate) fn set_open_editors(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let next: HashSet<PathBuf> = paths.into_iter().collect();
        if self.open_editor_paths != next {
            self.open_editor_paths = next;
            if self.open_editors_only && !self.results.is_empty() {
                self.rebuild_rows();
                self.update_results_status();
            }
        }
    }

    fn clear_results(&mut self) {
        let had_capacity = self.results.capacity() > 0 || self.rows.capacity() > 0 || self.dismissed.capacity() > 0;
        self.results.clear();
        self.rows.clear();
        self.dismissed.clear();
        self.collapsed_files.clear();
        self.results.shrink_to_fit();
        self.rows.shrink_to_fit();
        self.dismissed.shrink_to_fit();
        if had_capacity {
            memtrim::after_work(SEARCH_WORK_HINT);
        }
    }

    fn active_counts(&self) -> (usize, usize) {
        let mut hits = 0usize;
        let mut files = 0usize;
        for (f, file) in self.results.iter().enumerate() {
            if self.open_editors_only && !self.open_editor_paths.contains(&file.path) {
                continue;
            }
            let visible = (0..file.hits.len()).filter(|&h| !self.dismissed.contains(&(f, h))).count();
            if visible > 0 {
                hits += visible;
                files += 1;
            }
        }
        (hits, files)
    }

    fn update_results_status(&mut self) {
        let (hits, files) = self.active_counts();
        self.status =
            format!("{hits} {} in {files} {}", plural(hits, "match", "matches"), plural(files, "file", "files"));
    }

    fn dismiss_hit(&mut self, file_idx: usize, hit_idx: usize) {
        if self.results.get(file_idx).is_some_and(|f| hit_idx < f.hits.len()) {
            self.dismissed.insert((file_idx, hit_idx));
            self.confirm_replace = None;
            self.rebuild_rows();
            self.update_results_status();
        }
    }

    fn dismiss_file(&mut self, file_idx: usize) {
        if let Some(file) = self.results.get(file_idx) {
            for h in 0..file.hits.len() {
                self.dismissed.insert((file_idx, h));
            }
            self.confirm_replace = None;
            self.rebuild_rows();
            self.update_results_status();
        }
    }

    fn start(&mut self, ctx: &egui::Context, root: &Path) {
        self.query_history.record(&self.query.pattern);
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = WorkerCancel::default();
        self.root = Some(root.to_owned());
        self.searched_query = Some(self.query.clone());
        self.searched_extensions.clone_from(&self.extensions);
        self.searched_include.clone_from(&self.include);
        self.searched_exclude.clone_from(&self.exclude);
        self.clear_results();
        self.confirm_replace = None;
        self.searched_empty = false;
        self.status = crate::i18n::tr("search.searching", "Searching…").into_owned();
        let (tx, rx) = channel();
        self.receiver = Some(rx);
        let (root, query, opts, cancel, ctx) =
            (root.to_owned(), self.query.clone(), self.options(), self.cancel.handle(), ctx.clone());
        if let Err(error) = std::thread::Builder::new().name("drin-workspace-search".into()).spawn(move || {
            let result = workspace::search_folder(&root, &query, &opts, &cancel).map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        }) {
            self.receiver = None;
            self.status = format!("Could not start search: {error}");
        }
    }

    fn invalidate_stale(&mut self, root: Option<&Path>) {
        if self.searched_query.is_some()
            && (self.root.as_deref() != root
                || self.searched_query.as_ref() != Some(&self.query)
                || self.searched_extensions != self.extensions
                || self.searched_include != self.include
                || self.searched_exclude != self.exclude)
        {
            self.cancel.store(true, Ordering::Relaxed);
            self.receiver = None;
            self.clear_results();
            self.confirm_replace = None;
            self.searched_query = None;
            self.searched_empty = false;
            self.status =
                crate::i18n::tr("search.options_changed", "Search options changed — run a new search.").into_owned();
        }
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.replacing {
            match rx.try_recv() {
                Ok(Ok(report)) => {
                    let count: usize = report.changed.iter().map(|(_, count)| count).sum();
                    let files = report.changed.len();
                    self.status = format!(
                        "Replaced {count} {} in {files} {}; {} skipped{}",
                        plural(count, "match", "matches"),
                        plural(files, "file", "files"),
                        report.skipped.len(),
                        if report.cancelled { " (cancelled)" } else { "" }
                    );
                    self.replace_report = Some(report);
                    self.replacing = None;
                    memtrim::after_work(SEARCH_WORK_HINT);
                }
                Ok(Err(error)) => {
                    self.status = error;
                    self.replacing = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.status = "Replacement worker stopped; previous saves may have completed".into();
                    self.replacing = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let Some(rx) = &self.receiver else { return };
        match rx.try_recv() {
            Ok(Ok(results)) => {
                let hits: usize = results.iter().map(|f| f.hits.len()).sum();
                let files = results.len();
                self.status = format!(
                    "{hits} {} in {files} {}",
                    plural(hits, "match", "matches"),
                    plural(files, "file", "files")
                );
                self.searched_empty = results.is_empty();
                self.results = results;
                self.rebuild_rows();
                memtrim::after_work(SEARCH_WORK_HINT);
                self.receiver = None;
            }
            Ok(Err(e)) => {
                self.status = e;
                self.searched_empty = false;
                self.clear_results();
                self.receiver = None;
            }
            Err(TryRecvError::Disconnected) => self.receiver = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    fn replace_in_files(&mut self, ctx: &egui::Context, dirty_paths: &[PathBuf]) {
        if self.write_blocked {
            return;
        }
        if self.receiver.is_some()
            || self.replacing.is_some()
            || self.searched_query.as_ref() != Some(&self.query)
            || self.searched_extensions != self.extensions
            || self.searched_include != self.include
            || self.searched_exclude != self.exclude
            || self.confirm_replace.as_deref() != Some(self.replacement.as_str())
        {
            self.confirm_replace = None;
            return;
        }
        let dismissed = std::mem::take(&mut self.dismissed);
        let results: Vec<FileHits> = std::mem::take(&mut self.results)
            .into_iter()
            .enumerate()
            .filter_map(|(f, mut file)| {
                let mut idx = 0usize;
                file.hits.retain(|_| {
                    let keep = !dismissed.contains(&(f, idx));
                    idx += 1;
                    keep
                });
                (!file.hits.is_empty()).then_some(file)
            })
            .collect();
        self.rows.clear();
        if results.is_empty() {
            self.confirm_replace = None;
            self.update_results_status();
            return;
        }
        self.query_history.record(&self.query.pattern);
        self.replace_history.record(&self.replacement);
        let (tx, rx) = channel();
        self.replace_cancel = WorkerCancel::default();
        let (query, replacement, opts, dirty, cancel, ctx) = (
            self.query.clone(),
            self.replacement.clone(),
            self.options(),
            dirty_paths.to_vec(),
            self.replace_cancel.handle(),
            ctx.clone(),
        );
        self.replacing = Some(rx);
        self.replace_report = None;
        self.confirm_replace = None;
        self.status = "Replacing confirmed matches…".into();
        if let Err(error) = std::thread::Builder::new().name("drin-workspace-replace".into()).spawn(move || {
            let result = workspace::replace_confirmed(&results, &query, &replacement, &opts, &dirty, &cancel)
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        }) {
            self.replacing = None;
            self.status = format!("Could not start replace: {error}");
        }
    }

    pub fn show(&mut self, ui: &mut Ui, fallback_root: Option<&Path>, dirty_paths: &[PathBuf], actions: &mut Actions) {
        self.poll();
        if self.replacing.is_some() {
            ui.label(&self.status);
            if ui.button(crate::i18n::tr("search.cancel_remaining", "Cancel remaining files")).clicked() {
                self.replace_cancel.store(true, Ordering::Relaxed);
            }
            return;
        }
        let root = fallback_root.map(Path::to_owned);
        let mut run = false;
        let find_id = ui.make_persistent_id("search_panel_query");
        let replace_id = ui.make_persistent_id("search_panel_replace");
        ui.horizontal(|ui| {
            super::find_bar::handle_history_keys(ui, find_id, &mut self.query.pattern, &mut self.query_history);
            let find = ui.add(
                TextEdit::singleline(&mut self.query.pattern)
                    .id(find_id)
                    .hint_text(crate::i18n::tr("search_panel.hint", "Find in files").as_ref())
                    .desired_width(f32::INFINITY),
            );
            if find.changed() {
                self.query_history.reset_cursor();
            }
            if std::mem::take(&mut self.focus) {
                find.request_focus();
            }
            if find.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                actions.push(Action::FocusEditor);
            }
            run |= find.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        });
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(&mut self.query.use_regex, ".*")
                .on_hover_text(crate::i18n::tr("search_panel.regex_tip", "Regular expression"));
            ui.toggle_value(&mut self.query.case_sensitive, "Aa")
                .on_hover_text(crate::i18n::tr("search_panel.case_tip", "Match case"));
            ui.toggle_value(&mut self.query.whole_word, "ab")
                .on_hover_text(crate::i18n::tr("search_panel.whole_word_tip", "Whole word"));
            if ui
                .toggle_value(&mut self.open_editors_only, "Open")
                .on_hover_text("Filter results to currently open editor tabs")
                .changed()
                && !self.results.is_empty()
            {
                self.confirm_replace = None;
                self.rebuild_rows();
                self.update_results_status();
            }
            ui.add(
                TextEdit::singleline(&mut self.extensions)
                    .hint_text(crate::i18n::tr("search_panel.ext_hint", "ext: md, json").as_ref())
                    .desired_width(76.0),
            );
            let filters_active =
                self.show_filters || !self.include.trim().is_empty() || !self.exclude.trim().is_empty();
            if ui.selectable_label(filters_active, "...").on_hover_text("Toggle files to include / exclude").clicked() {
                self.show_filters = !self.show_filters;
            }
            run |= super::modal::primary(ui, &crate::i18n::tr("search_panel.search_btn", "Search"));
        });
        if self.show_filters {
            let filter_w = ui.available_width().max(96.0);
            let inc = ui.add(
                TextEdit::singleline(&mut self.include)
                    .hint_text("files to include (e.g. *.rs, crates/**)")
                    .desired_width(filter_w),
            );
            run |= inc.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let exc = ui.add(
                TextEdit::singleline(&mut self.exclude)
                    .hint_text("files to exclude (e.g. target/**, *.lock)")
                    .desired_width(filter_w),
            );
            run |= exc.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        }
        self.invalidate_stale(root.as_deref());
        let (active_hits, active_files) = self.active_counts();
        let replace_input_w = (ui.available_width() - 124.0).clamp(96.0, 220.0);
        ui.horizontal_wrapped(|ui| {
            if super::find_bar::handle_history_keys(ui, replace_id, &mut self.replacement, &mut self.replace_history) {
                self.confirm_replace = None;
            }
            let rep = ui.add(
                TextEdit::singleline(&mut self.replacement)
                    .id(replace_id)
                    .hint_text(crate::i18n::tr("search_panel.replace_hint", "Replace with").as_ref())
                    .desired_width(replace_input_w),
            );
            if rep.changed() {
                self.replace_history.reset_cursor();
                self.confirm_replace = None;
            }
            if ui.toggle_value(&mut self.preserve_case, "AB").on_hover_text("Preserve Case").changed() {
                self.confirm_replace = None;
            }
            let can_replace = !run && self.receiver.is_none() && active_hits > 0;
            let enter_replace = can_replace && rep.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if self.confirm_replace.is_none() {
                let clicked = ui
                    .add_enabled(
                        can_replace,
                        egui::Button::new(crate::i18n::tr("search_panel.replace_btn", "Replace…")),
                    )
                    .clicked();
                if clicked || enter_replace {
                    self.replace_history.record(&self.replacement);
                    self.confirm_replace = Some(self.replacement.clone());
                }
            }
        });
        if self.confirm_replace.is_some() {
            let p = crate::theme::palette(ui);
            let total_hits = active_hits;
            let total_files = active_files;
            egui::Frame::new()
                .fill(p.warn().gamma_multiply(0.12))
                .stroke(egui::Stroke::new(1.0, p.warn()))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Replace {total_hits} {} across {total_files} {}? (cannot undo)",
                            plural(total_hits, "match", "matches"),
                            plural(total_files, "file", "files"),
                        ))
                        .small()
                        .color(p.fg),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled_ui(!self.write_blocked, |ui| {
                                super::modal::destructive(ui, &format!("Replace {total_hits}"))
                            })
                            .inner
                        {
                            self.replace_in_files(ui.ctx(), dirty_paths);
                        }
                        if super::modal::plain(ui, &crate::i18n::tr("status.cancel", "Cancel")) {
                            self.confirm_replace = None;
                        }
                    });
                });
        }
        if run {
            self.query_history.record(&self.query.pattern);
            match &root {
                Some(r) => self.start(ui.ctx(), r),
                None => {
                    self.status = crate::i18n::tr(
                        "search_panel.open_folder_first",
                        "Open a folder first (Menu, File, Open Folder).",
                    )
                    .into_owned()
                }
            }
        }
        if self.receiver.is_some() {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&self.status).weak());
                if ui.small_button(crate::i18n::tr("status.cancel", "Cancel")).clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.receiver = None;
                    self.status = "Search cancelled.".into();
                }
            });
        } else if self.active_counts().0 > 0 {
            let p = crate::theme::palette(ui);
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(&self.status).weak());
                if ui
                    .add(egui::Button::new(RichText::new("Open in Editor").small().color(p.accent_text)).frame(false))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Open search results in a new tab")
                    .clicked()
                {
                    self.pending_open_results = Some(self.format_results_document());
                }
                let all_collapsed = self.results.iter().all(|f| self.collapsed_files.contains(&f.path));
                let toggle_label = if all_collapsed { "Expand all" } else { "Collapse all" };
                if ui
                    .add(egui::Button::new(RichText::new(toggle_label).small().color(p.dim)).frame(false))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    if all_collapsed {
                        self.collapsed_files.clear();
                    } else {
                        for f in &self.results {
                            self.collapsed_files.insert(f.path.clone());
                        }
                    }
                    self.rebuild_rows();
                }
            });
        } else {
            ui.label(egui::RichText::new(&self.status).weak());
        }
        if let Some(report) = &self.replace_report {
            ui.collapsing(crate::i18n::tr("search_panel.replace_details", "Replacement details"), |ui| {
                for (path, reason) in &report.skipped {
                    ui.label(format!("{}: {reason}", path.display()));
                }
                for (path, count) in &report.changed {
                    ui.label(format!("{}: {count} {}", path.display(), plural(*count, "replacement", "replacements")));
                }
            });
        }
        ui.separator();
        self.results_list(ui, actions);
    }

    /// Draws only the rows that are on screen (results can hold thousands of hits).
    fn results_list(&mut self, ui: &mut Ui, actions: &mut Actions) {
        if self.rows.is_empty() && self.searched_empty {
            let p = crate::theme::palette(ui);
            ui.add_space(8.0);
            ui.label(RichText::new(crate::i18n::tr("search.no_matches", "No matches.")).color(p.dim));
            ui.label(
                RichText::new(crate::i18n::tr(
                    "search.no_matches_hint",
                    "Check the spelling, turn off Aa or whole word, or widen the extension filter.",
                ))
                .small()
                .color(p.faint),
            );
            return;
        }
        enum Dismiss {
            File(usize),
            Hit(usize, usize),
        }
        let mut dismiss: Option<Dismiss> = None;
        let mut toggle_collapse: Option<PathBuf> = None;
        let row_height = (ui.text_style_height(&TextStyle::Body) + 4.0).max(20.0);
        ScrollArea::both().auto_shrink(false).show_rows(ui, row_height, self.rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let row_w = ui.available_width().max(120.0);
            for row in &self.rows[range] {
                match *row {
                    Row::File(f) => {
                        let file = &self.results[f];
                        let visible_hits = (0..file.hits.len()).filter(|&h| !self.dismissed.contains(&(f, h))).count();
                        let rel =
                            self.root.as_deref().and_then(|b| file.path.strip_prefix(b).ok()).unwrap_or(&file.path);
                        let p = crate::theme::palette(ui);
                        let name = rel
                            .file_name()
                            .map_or_else(|| rel.display().to_string(), |n| n.to_string_lossy().into_owned());
                        let dir = rel.parent().filter(|d| !d.as_os_str().is_empty()).map(|d| d.display().to_string());
                        let badge = file
                            .path
                            .extension()
                            .and_then(|e| e.to_str())
                            .and_then(formats::registry::by_extension)
                            .and_then(|f| super::tabs_bar::format_badge(f.id(), p));
                        ui.allocate_ui_with_layout(
                            egui::vec2(row_w, row_height),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("x").monospace().small().color(p.faint))
                                            .frame(false),
                                    )
                                    .on_hover_text("Dismiss file")
                                    .clicked()
                                {
                                    dismiss = Some(Dismiss::File(f));
                                }
                                egui::Frame::new()
                                    .fill(p.row)
                                    .corner_radius(3)
                                    .inner_margin(egui::Margin::symmetric(5, 0))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(visible_hits.to_string()).monospace().size(11.0).color(p.dim),
                                        );
                                    });
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    let collapsed = self.collapsed_files.contains(&file.path);
                                    let chevron = if collapsed { ">" } else { "v" };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(chevron).monospace().size(11.0).color(p.dim),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        toggle_collapse = Some(file.path.clone());
                                    }
                                    if let Some((mark, tint)) = badge {
                                        ui.label(RichText::new(mark).monospace().size(11.0).strong().color(tint));
                                    }
                                    let mut job = egui::text::LayoutJob::default();
                                    let body_font = ui
                                        .style()
                                        .text_styles
                                        .get(&TextStyle::Body)
                                        .cloned()
                                        .unwrap_or_else(|| egui::FontId::proportional(13.0));
                                    job.append(
                                        &name,
                                        0.0,
                                        egui::TextFormat { font_id: body_font, color: p.fg, ..Default::default() },
                                    );
                                    if let Some(dir) = &dir {
                                        let small_font = ui
                                            .style()
                                            .text_styles
                                            .get(&TextStyle::Small)
                                            .cloned()
                                            .unwrap_or_else(|| egui::FontId::proportional(12.0));
                                        job.append(
                                            dir,
                                            6.0,
                                            egui::TextFormat {
                                                font_id: small_font,
                                                color: p.faint,
                                                ..Default::default()
                                            },
                                        );
                                    }
                                    if ui
                                        .add(egui::Label::new(job).truncate().sense(egui::Sense::click()))
                                        .on_hover_text(rel.display().to_string())
                                        .clicked()
                                    {
                                        toggle_collapse = Some(file.path.clone());
                                    }
                                });
                            },
                        );
                    }
                    Row::Hit(f, h) => {
                        let (file, hit) = (&self.results[f], &self.results[f].hits[h]);
                        let faint = crate::theme::palette(ui).faint;
                        let snippet = hit.line_text.trim_start();
                        ui.allocate_ui_with_layout(
                            egui::vec2(row_w, row_height),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("x").monospace().small().color(faint))
                                            .frame(false),
                                    )
                                    .on_hover_text("Dismiss match")
                                    .clicked()
                                {
                                    dismiss = Some(Dismiss::Hit(f, h));
                                }
                                let clicked = ui
                                    .with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(format!("{:>5}", hit.pos.line))
                                                .monospace()
                                                .small()
                                                .color(faint),
                                        );
                                        let p = crate::theme::palette(ui);
                                        let preview_job = if !self.replacement.is_empty() {
                                            replace_preview_job(
                                                snippet,
                                                &self.query,
                                                &self.replacement,
                                                self.preserve_case,
                                                p,
                                            )
                                        } else {
                                            None
                                        };
                                        let btn = match preview_job {
                                            Some(job) => egui::Button::selectable(false, job).truncate(),
                                            None => egui::Button::selectable(
                                                false,
                                                RichText::new(snippet).monospace().small(),
                                            )
                                            .truncate(),
                                        };
                                        ui.add(btn).on_hover_text(snippet).clicked()
                                    })
                                    .inner;
                                if clicked {
                                    actions.push(Action::OpenAt(file.path.clone(), hit.range.clone()));
                                }
                            },
                        );
                    }
                }
            }
        });
        if let Some(path) = toggle_collapse {
            if !self.collapsed_files.remove(&path) {
                self.collapsed_files.insert(path);
            }
            self.rebuild_rows();
        }
        match dismiss {
            Some(Dismiss::File(f)) => self.dismiss_file(f),
            Some(Dismiss::Hit(f, h)) => self.dismiss_hit(f, h),
            None => {}
        }
    }

    /// Rebuilds the flat row list (one header per file followed by its non-dismissed hits) after results change.
    fn rebuild_rows(&mut self) {
        self.rows.clear();
        for (f, file) in self.results.iter().enumerate() {
            if self.open_editors_only && !self.open_editor_paths.contains(&file.path) {
                continue;
            }
            let has_active = (0..file.hits.len()).any(|h| !self.dismissed.contains(&(f, h)));
            if !has_active {
                continue;
            }
            self.rows.push(Row::File(f));
            if self.collapsed_files.contains(&file.path) {
                continue;
            }
            for h in 0..file.hits.len() {
                if !self.dismissed.contains(&(f, h)) {
                    self.rows.push(Row::Hit(f, h));
                }
            }
        }
    }
}

/// Builds an inline diff `LayoutJob` for a search hit showing the matched text struck through in
/// `p.danger()` followed by the replacement preview in `p.ok()`.
fn replace_preview_job(
    snippet: &str,
    query: &SearchQuery,
    replacement: &str,
    preserve_case: bool,
    p: crate::theme::Palette,
) -> Option<egui::text::LayoutJob> {
    if query.pattern.is_empty() || query.use_regex {
        return None;
    }
    let (start, end) = if query.case_sensitive {
        let s = snippet.find(&query.pattern)?;
        (s, s + query.pattern.len())
    } else {
        let lower_snip = snippet.to_lowercase();
        let lower_pat = query.pattern.to_lowercase();
        let s = lower_snip.find(&lower_pat)?;
        let e = s + lower_pat.len();
        if !snippet.is_char_boundary(s) || !snippet.is_char_boundary(e) {
            return None;
        }
        (s, e)
    };
    let matched = &snippet[start..end];
    let rep = if preserve_case {
        editor_core::search::apply_preserve_case(matched, replacement)
    } else {
        replacement.to_owned()
    };
    let font = egui::FontId::monospace(12.0);
    let mut job = egui::text::LayoutJob::default();
    if start > 0 {
        job.append(&snippet[..start], 0.0, egui::TextFormat::simple(font.clone(), p.fg));
    }
    let mut del_fmt = egui::TextFormat::simple(font.clone(), p.danger());
    del_fmt.strikethrough = egui::Stroke::new(1.0, p.danger());
    job.append(matched, 0.0, del_fmt);
    job.append(&rep, 0.0, egui::TextFormat::simple(font.clone(), p.ok()));
    if end < snippet.len() {
        job.append(&snippet[end..], 0.0, egui::TextFormat::simple(font, p.fg));
    }
    Some(job)
}

#[cfg(test)]
mod tests {
    #[test]
    fn active_search_replace_and_confirmation_keep_the_window_busy() {
        let mut panel = super::SearchPanel::default();
        assert!(!panel.busy());
        panel.receiver = Some(std::sync::mpsc::channel().1);
        assert!(panel.busy());
        panel.receiver = None;
        panel.replacing = Some(std::sync::mpsc::channel().1);
        assert!(panel.busy());
        panel.replacing = None;
        panel.confirm_replace = Some("confirm".into());
        assert!(panel.busy());
        panel.confirm_replace = None;
        assert!(!panel.busy());
    }
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn background_search_delivers_results() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "needle here\nno\nneedle again").unwrap();
        std::fs::write(dir.path().join("b.txt"), "nothing").unwrap();
        let mut panel = SearchPanel::default();
        panel.query.pattern = "needle".into();
        panel.start(&egui::Context::default(), dir.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.receiver.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(panel.status, "2 matches in 1 file");
        assert_eq!(panel.results[0].hits[1].pos.line, 3);
        panel.confirm_replace = Some(panel.replacement.clone());
        panel.query.pattern = "different".into();
        panel.invalidate_stale(Some(dir.path()));
        assert!(panel.results.is_empty());
        assert!(panel.rows.is_empty());
        assert!(panel.confirm_replace.is_none());
    }

    #[test]
    fn results_are_flattened_into_one_header_plus_hits_per_file() {
        let _serial = perfkit::serial();
        use editor_core::LineCol;
        let hit = |line| workspace::Hit { pos: LineCol { line, col: 1 }, range: 0..1, line_text: "x".into() };
        let mut panel = SearchPanel {
            results: vec![
                FileHits { stamp: None, path: "a".into(), hits: vec![hit(1), hit(2)] },
                FileHits { stamp: None, path: "b".into(), hits: vec![hit(3)] },
            ],
            ..Default::default()
        };
        panel.rebuild_rows();
        assert_eq!(panel.rows, [Row::File(0), Row::Hit(0, 0), Row::Hit(0, 1), Row::File(1), Row::Hit(1, 0)]);
    }

    #[test]
    fn extension_filter_parsing() {
        let _serial = perfkit::serial();
        let panel = SearchPanel { extensions: ".md, json  txt".into(), ..Default::default() };
        assert_eq!(panel.options().extensions, ["md", "json", "txt"]);
    }

    #[test]
    fn replacement_worker_applies_the_confirmed_snapshot() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("notes.txt");
        std::fs::write(&file, "one two one").unwrap();
        let ctx = egui::Context::default();
        let mut panel = SearchPanel::default();
        panel.query.pattern = "one".into();
        panel.replacement = "first".into();
        panel.start(&ctx, d.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.receiver.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one two one");
        panel.confirm_replace = Some(panel.replacement.clone());
        panel.replace_in_files(&ctx, &[]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.replacing.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_to_string(file).unwrap(), "first two first");
        assert!(panel.replace_report.as_ref().is_some_and(|r| r.skipped.is_empty() && r.changed.len() == 1));
    }

    #[test]
    fn only_the_visible_rows_are_drawn_however_many_results_exist() {
        use editor_core::LineCol;
        let hit = |n| workspace::Hit {
            pos: LineCol { line: n, col: 1 },
            range: 0..1,
            line_text: format!("line {n} of the match"),
        };
        // 200 files x 500 hits = 100 000 hits.
        let results: Vec<FileHits> = (0..200)
            .map(|f| FileHits {
                stamp: None,
                path: format!("dir/file{f}.txt").into(),
                hits: (1..=500).map(hit).collect(),
            })
            .collect();
        let mut panel = SearchPanel { results, ..Default::default() };
        panel.rebuild_rows();
        assert!(panel.rows.len() > 100_000);

        let ctx = egui::Context::default();
        let mut shapes = 0;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(400.0, 500.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let mut actions = Vec::new();
                panel.results_list(ui, &mut actions);
            });
            out.textures_delta.clear();
            shapes = out.shapes.len();
        }
        assert!(shapes > 0, "something was drawn");
        assert!(shapes < 600, "{shapes} shapes for 100 000 rows: rows outside the viewport must not be built");
    }

    fn drawn_texts(add: impl FnMut(&mut egui::Ui)) -> Vec<String> {
        use egui::{epaint::Shape, RawInput};
        fn collect(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut add = add;
        let mut out = ctx.run_ui(RawInput::default(), |ui| add(ui));
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut found));
        found
    }

    #[test]
    fn a_search_without_hits_explains_what_to_try() {
        let mut panel =
            SearchPanel { status: "0 matches in 0 files".into(), searched_empty: true, ..Default::default() };
        let mut actions = Actions::new();
        let shown = drawn_texts(|ui| panel.results_list(ui, &mut actions));
        assert!(shown.iter().any(|t| t == "No matches."), "{shown:?}");
        panel.status = String::new();
        panel.searched_empty = false;
        let shown = drawn_texts(|ui| panel.results_list(ui, &mut actions));
        assert!(!shown.iter().any(|t| t == "No matches."), "no message before a search ran");
    }

    #[test]
    fn include_and_exclude_globs_pass_through_options_and_invalidate_stale_results() {
        let _serial = perfkit::serial();
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::create_dir_all(d.path().join("docs")).unwrap();
        std::fs::write(d.path().join("src/a.rs"), "needle\n").unwrap();
        std::fs::write(d.path().join("docs/b.md"), "needle\n").unwrap();
        let mut panel = SearchPanel { include: "src/**".into(), exclude: "*.md".into(), ..Default::default() };
        assert_eq!(panel.options().include, "src/**");
        assert_eq!(panel.options().exclude, "*.md");
        panel.query.pattern = "needle".into();
        panel.start(&egui::Context::default(), d.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.receiver.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(panel.results.len(), 1);
        assert!(panel.results[0].path.ends_with("a.rs"));
        panel.exclude = "src/**".into();
        panel.invalidate_stale(Some(d.path()));
        assert!(panel.results.is_empty());
    }

    #[test]
    fn dismissing_hits_and_files_hides_rows_excludes_from_replace_and_resets_on_new_search() {
        let _serial = perfkit::serial();
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        std::fs::write(&a, "foo\nfoo\n").unwrap();
        std::fs::write(&b, "foo\n").unwrap();
        let ctx = egui::Context::default();
        let mut panel = SearchPanel::default();
        panel.query.pattern = "foo".into();
        panel.replacement = "bar".into();
        panel.start(&ctx, d.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.receiver.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(panel.active_counts(), (3, 2));
        // Dismiss the first hit in a.txt and the entire b.txt file.
        panel.dismiss_hit(0, 0);
        assert_eq!(panel.active_counts(), (2, 2));
        assert_eq!(panel.rows, [Row::File(0), Row::Hit(0, 1), Row::File(1), Row::Hit(1, 0)]);
        panel.dismiss_file(1);
        assert_eq!(panel.active_counts(), (1, 1));
        assert_eq!(panel.rows, [Row::File(0), Row::Hit(0, 1)]);

        // Confirmed replace must only replace the remaining non-dismissed hit.
        panel.confirm_replace = Some(panel.replacement.clone());
        panel.replace_in_files(&ctx, &[]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.replacing.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "foo\nbar\n");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "foo\n");

        // Starting a new search clears dismissed state.
        panel.dismissed.insert((0, 0));
        panel.start(&ctx, d.path());
        assert!(panel.dismissed.is_empty());
    }

    #[test]
    fn preserve_case_propagates_to_options_renders_toggle_and_preserves_casing_on_replace() {
        let _serial = perfkit::serial();
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("case.txt");
        std::fs::write(&file, "Foo FOO foo\n").unwrap();

        let mut panel = SearchPanel::default();
        assert!(!panel.preserve_case);
        assert!(!panel.options().preserve_case);

        let mut actions = Actions::new();
        let shown = drawn_texts(|ui| panel.show(ui, Some(d.path()), &[], &mut actions));
        assert!(shown.iter().any(|t| t == "AB"), "expected AB preserve-case toggle: {shown:?}");

        panel.preserve_case = true;
        assert!(panel.options().preserve_case);

        let ctx = egui::Context::default();
        panel.query.pattern = "foo".into();
        panel.replacement = "bar".into();
        panel.start(&ctx, d.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.receiver.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        panel.confirm_replace = Some(panel.replacement.clone());
        panel.replace_in_files(&ctx, &[]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.replacing.is_some() && Instant::now() < deadline {
            panel.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Bar BAR bar\n");
    }

    #[test]
    fn search_and_replace_inputs_record_and_cycle_history() {
        use egui::Modifiers;
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 600.0));
        let key = |key: Key, modifiers: Modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut panel = SearchPanel { focus: true, ..Default::default() };
        let mut actions = Actions::new();
        let mut find_id = egui::Id::NULL;
        let mut replace_id = egui::Id::NULL;
        let run = |ctx: &egui::Context,
                   panel: &mut SearchPanel,
                   actions: &mut Actions,
                   find_id: &mut egui::Id,
                   replace_id: &mut egui::Id,
                   events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(area), focused: true, events, ..Default::default() },
                |ui| {
                    *find_id = ui.make_persistent_id("search_panel_query");
                    *replace_id = ui.make_persistent_id("search_panel_replace");
                    panel.show(ui, None, &[], actions);
                },
            );
            out.textures_delta.clear();
        };

        // Frame 1 focuses the query input.
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![]);
        assert!(ctx.memory(|m| m.has_focus(find_id)));

        // Submit two queries via Enter, re-focusing after Enter surrenders focus.
        panel.query.pattern = "first_q".into();
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::Enter, Modifiers::NONE)]);
        ctx.memory_mut(|m| m.request_focus(find_id));
        panel.query.pattern = "second_q".into();
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(panel.query_history.entries(), ["second_q", "first_q"]);

        // Re-focus query input and cycle Up -> older -> oldest, Down -> newer -> draft.
        ctx.memory_mut(|m| m.request_focus(find_id));
        panel.query.pattern = "draft_q".into();
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(panel.query.pattern, "second_q");
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::ALT)]);
        assert_eq!(panel.query.pattern, "first_q");
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(panel.query.pattern, "second_q");
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::ALT)]);
        assert_eq!(panel.query.pattern, "draft_q");

        // Record replace entries and cycle while the Replace input has focus.
        panel.replace_history.record("rep_1");
        panel.replace_history.record("rep_2");
        panel.confirm_replace = Some("rep_draft".into());
        panel.replacement = "rep_draft".into();
        ctx.memory_mut(|m| m.request_focus(replace_id));
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![]);
        assert!(ctx.memory(|m| m.has_focus(replace_id)));

        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(panel.replacement, "rep_2");
        assert!(panel.confirm_replace.is_none(), "stepping replace history clears stale confirmation");
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(panel.replacement, "rep_1");
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(panel.replacement, "rep_2");
        run(&ctx, &mut panel, &mut actions, &mut find_id, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(panel.replacement, "rep_draft");
    }

    #[test]
    fn format_results_document_normalizes_paths_and_excludes_dismissed_entries() {
        use editor_core::LineCol;
        let hit =
            |line, text: &str| workspace::Hit { pos: LineCol { line, col: 1 }, range: 0..1, line_text: text.into() };
        let root = PathBuf::from("/ws");
        let mut panel = SearchPanel {
            query: SearchQuery { pattern: "needle".into(), ..Default::default() },
            root: Some(root.clone()),
            results: vec![
                FileHits {
                    stamp: None,
                    path: root.join("src").join("alpha.rs"),
                    hits: vec![hit(12, "    let needle = 1;  \r"), hit(34, "\tneedle()")],
                },
                FileHits { stamp: None, path: root.join("docs").join("beta.md"), hits: vec![hit(5, "  needle here ")] },
            ],
            ..Default::default()
        };
        panel.rebuild_rows();

        assert_eq!(
            panel.format_results_document(),
            "# Search: \"needle\" — 3 results in 2 files\n\nsrc/alpha.rs (2 matches):\n  12: let needle = 1;\n  34: needle()\n\ndocs/beta.md (1 match):\n  5: needle here\n"
        );

        panel.dismiss_hit(0, 0);
        panel.dismiss_file(1);
        assert_eq!(
            panel.format_results_document(),
            "# Search: \"needle\" — 1 result in 1 file\n\nsrc/alpha.rs (1 match):\n  34: needle()\n"
        );

        let slash_panel = SearchPanel {
            query: SearchQuery { pattern: "foo".into(), ..Default::default() },
            results: vec![FileHits {
                stamp: None,
                path: PathBuf::from(r"crates\app-ui\src\file.rs"),
                hits: vec![hit(7, "  foo  ")],
            }],
            ..Default::default()
        };
        assert_eq!(
            slash_panel.format_results_document(),
            "# Search: \"foo\" — 1 result in 1 file\n\ncrates/app-ui/src/file.rs (1 match):\n  7: foo\n"
        );
    }

    #[test]
    fn open_in_editor_button_queues_formatted_results_and_take_open_results_drains_it() {
        use editor_core::LineCol;
        use egui::{epaint::Shape, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

        fn find_text_center(shape: &Shape, needle: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == needle => Some(t.pos + t.galley.size() * 0.5),
                Shape::Vec(v) => v.iter().find_map(|s| find_text_center(s, needle)),
                _ => None,
            }
        }

        let mut empty_panel = SearchPanel::default();
        assert!(empty_panel.take_open_results().is_none());
        let mut actions = Actions::new();
        let shown = drawn_texts(|ui| empty_panel.show(ui, None, &[], &mut actions));
        assert!(!shown.iter().any(|t| t == "Open in Editor"), "button hidden without active hits: {shown:?}");

        let root = PathBuf::from("/ws");
        let mut panel = SearchPanel {
            query: SearchQuery { pattern: "needle".into(), ..Default::default() },
            root: Some(root.clone()),
            status: "1 match in 1 file".into(),
            results: vec![FileHits {
                stamp: None,
                path: root.join("src").join("lib.rs"),
                hits: vec![workspace::Hit {
                    pos: LineCol { line: 9, col: 1 },
                    range: 0..6,
                    line_text: "  needle();".into(),
                }],
            }],
            ..Default::default()
        };
        panel.rebuild_rows();

        let ctx = egui::Context::default();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 500.0));
        let mut out1 = ctx.run_ui(RawInput { screen_rect: Some(area), focused: true, ..Default::default() }, |ui| {
            panel.show(ui, Some(&root), &[], &mut actions);
        });
        out1.textures_delta.clear();
        let btn_pos = out1
            .shapes
            .iter()
            .find_map(|s| find_text_center(&s.shape, "Open in Editor"))
            .expect("Open in Editor button should be painted when active hits > 0");
        assert!(panel.take_open_results().is_none());

        let click = |pressed| Event::PointerButton {
            pos: btn_pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut out2 = ctx.run_ui(
            RawInput {
                screen_rect: Some(area),
                focused: true,
                events: vec![Event::PointerMoved(btn_pos), click(true), click(false)],
                ..Default::default()
            },
            |ui| panel.show(ui, Some(&root), &[], &mut actions),
        );
        out2.textures_delta.clear();

        let expected = panel.format_results_document();
        assert_eq!(panel.take_open_results(), Some(expected));
        assert_eq!(panel.take_open_results(), None, "take_open_results must drain the queued document");

        panel.dismiss_hit(0, 0);
        let shown_after_dismiss = drawn_texts(|ui| panel.show(ui, Some(&root), &[], &mut actions));
        assert!(
            !shown_after_dismiss.iter().any(|t| t == "Open in Editor"),
            "button hidden once all hits are dismissed: {shown_after_dismiss:?}"
        );
    }

    #[test]
    fn collapse_open_editors_and_replace_preview_work() {
        let mut panel = super::SearchPanel::default();
        let a = std::path::PathBuf::from("a.rs");
        let b = std::path::PathBuf::from("b.rs");
        panel.results = vec![
            workspace::FileHits {
                path: a.clone(),
                stamp: None,
                hits: vec![workspace::Hit {
                    range: 0..3,
                    pos: editor_core::LineCol { line: 1, col: 1 },
                    line_text: "foo bar".into(),
                }],
            },
            workspace::FileHits {
                path: b.clone(),
                stamp: None,
                hits: vec![workspace::Hit {
                    range: 0..3,
                    pos: editor_core::LineCol { line: 2, col: 1 },
                    line_text: "Foo baz".into(),
                }],
            },
        ];
        panel.rebuild_rows();
        assert_eq!(panel.rows.len(), 4);

        panel.collapsed_files.insert(a.clone());
        panel.rebuild_rows();
        assert_eq!(panel.rows.len(), 3, "collapsing a.rs hides its hit row");

        panel.set_open_editors(vec![a.clone()]);
        panel.open_editors_only = true;
        panel.rebuild_rows();
        assert_eq!(panel.active_counts(), (1, 1));
        assert_eq!(panel.rows.len(), 1, "only collapsed header for open editor a.rs");

        let q = editor_core::SearchQuery { pattern: "foo".into(), ..Default::default() };
        let pal = crate::theme::DARK;
        let job = super::replace_preview_job("Foo baz", &q, "qux", true, pal).expect("preview job");
        assert_eq!(job.text, "FooQux baz");
    }
}
