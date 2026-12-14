//! Lazy file-tree view backed by `workspace::list_dir`.

use crate::{
    actions::{Action, Actions},
    i18n::tr,
};
use egui::{ScrollArea, Ui};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
};
use workspace::Entry;

const MAX_CACHED_DIRS: usize = 64;
const MAX_CACHED_ENTRIES: usize = 20_000;
const MAX_TREE_DEPTH: usize = 64;
const MAX_COMPACT_DEPTH: usize = 8;
const MAX_DRAW_ROWS: usize = 5000;
const ROW_HEIGHT: f32 = 22.0;

struct DrawBudget {
    directories: usize,
    rows: usize,
}

struct FilterState {
    needle: String,
    ancestors: HashSet<PathBuf>,
}

impl FilterState {
    fn is_active(&self) -> bool {
        !self.needle.is_empty()
    }
}

struct CachedDir {
    result: Result<Arc<[Entry]>, String>,
    last_use: u64,
}

enum FlatRow {
    Dir { path: PathBuf, name: String, depth: usize, expanded: bool },
    File { path: PathBuf, name: String, depth: usize },
    Note { depth: usize, text: String, is_error: bool },
}

type PendingDir = (u64, Receiver<Result<Vec<Entry>, String>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreateKind {
    File,
    Folder,
}

struct RenameDraft {
    path: PathBuf,
    name: String,
    error: Option<String>,
    focus: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowHighlight {
    None,
    Selected,
    Active,
    Danger,
}

enum RowOp {
    Rename(PathBuf),
    Duplicate(PathBuf),
    Delete { path: PathBuf, is_dir: bool },
    CreateIn { dir: PathBuf, kind: CreateKind },
}

struct DirRowMeta {
    depth: usize,
    expanded: bool,
    has_git: bool,
    allow_mutate: bool,
    highlight: RowHighlight,
}

struct DirRowOutcome {
    toggled: bool,
    selected: bool,
    op: Option<RowOp>,
}

struct FileRowOutcome {
    selected: bool,
    op: Option<RowOp>,
}

struct DuplicateJob {
    selection: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    root: PathBuf,
    result: Receiver<Result<PathBuf, String>>,
}

impl Drop for DuplicateJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct FileTree {
    pub root: Option<PathBuf>,
    pub show_hidden: bool,
    pub filter: String,
    filter_open: bool,
    filter_focus: bool,
    applied_filter: String,
    collapse_gen: u64,
    cache: HashMap<PathBuf, CachedDir>,
    expanded: HashSet<PathBuf>,
    pending: HashMap<PathBuf, PendingDir>,
    duplicate: Option<DuplicateJob>,
    duplicate_error: Option<String>,
    flat_rows: Vec<FlatRow>,
    flat_dirty: bool,
    tree_gen: u64,
    entry_count: usize,
    clock: u64,
    creating: Option<CreateKind>,
    create_target: Option<PathBuf>,
    create_input: String,
    create_error: Option<String>,
    create_focus: bool,
    rename: Option<RenameDraft>,
    confirm_delete: Option<(PathBuf, bool, Option<String>)>,
    selected: Option<PathBuf>,
    scroll_to_path: Option<PathBuf>,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub(crate) git: Option<Arc<super::source_control::decorations::Decorations>>,
}

impl Default for FileTree {
    fn default() -> Self {
        Self {
            root: None,
            show_hidden: true,
            filter: String::new(),
            filter_open: false,
            filter_focus: false,
            applied_filter: String::new(),
            collapse_gen: 0,
            cache: HashMap::new(),
            expanded: HashSet::new(),
            pending: HashMap::new(),
            duplicate: None,
            duplicate_error: None,
            flat_rows: Vec::new(),
            flat_dirty: false,
            tree_gen: 0,
            entry_count: 0,
            clock: 0,
            creating: None,
            create_target: None,
            create_input: String::new(),
            create_error: None,
            create_focus: false,
            rename: None,
            confirm_delete: None,
            selected: None,
            scroll_to_path: None,
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            git: None,
        }
    }
}

impl FileTree {
    pub fn set_root(&mut self, root: PathBuf) {
        self.duplicate_error = None;
        self.root = Some(app_io::files::strip_verbatim(root));
        self.expanded.clear();
        self.filter.clear();
        self.filter_open = false;
        self.applied_filter.clear();
        self.cancel_create();
        self.cancel_rename();
        self.cancel_delete();
        self.selected = None;
        self.scroll_to_path = None;
        self.refresh();
    }

    pub fn refresh(&mut self) {
        // Both switching folders and Close Folder (root = None) refresh the tree.
        if let Some(job) = &self.duplicate {
            if self.root.as_ref() != Some(&job.root) {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        let had_data = self.entry_count > 0 || !self.flat_rows.is_empty() || !self.cache.is_empty();
        self.tree_gen = self.tree_gen.wrapping_add(1);
        self.cache.clear();
        self.cache.shrink_to_fit();
        self.pending.clear();
        self.flat_rows.clear();
        self.flat_rows.shrink_to_fit();
        self.flat_dirty = true;
        self.entry_count = 0;
        if had_data {
            memtrim::after_work(256 * 1024);
        }
    }

    /// Collapses every open directory in the tree.
    pub fn collapse_all(&mut self) {
        self.collapse_gen = self.collapse_gen.wrapping_add(1);
        self.expanded.clear();
        self.flat_dirty = true;
    }

    /// Expands ancestor directories under `self.root` for `path` and queues a one-shot scroll into view.
    pub fn reveal_path(&mut self, path: &Path) {
        let Some(root) = self.root.as_deref() else { return };
        let Ok(rel) = path.strip_prefix(root) else { return };
        let mut cur = root.to_path_buf();
        let mut comps = rel.components().peekable();
        while let Some(comp) = comps.next() {
            cur.push(comp);
            if comps.peek().is_some() {
                self.expanded.insert(cur.clone());
            }
        }
        self.scroll_to_path = Some(path.to_path_buf());
        self.flat_dirty = true;
    }

    fn selected_create_dir(&self, root: &Path) -> PathBuf {
        if let Some(sel) = self.selected.as_deref() {
            if sel.starts_with(root) {
                if sel.is_dir() {
                    return sel.to_path_buf();
                }
                if let Some(parent) = sel.parent().filter(|p| p.starts_with(root)) {
                    return parent.to_path_buf();
                }
            }
        }
        root.to_path_buf()
    }

    fn toggle_create(&mut self, kind: CreateKind, target_dir: Option<PathBuf>) {
        if self.creating == Some(kind) && (target_dir.is_none() || self.create_target == target_dir) {
            self.cancel_create();
        } else {
            self.cancel_rename();
            self.cancel_delete();
            self.creating = Some(kind);
            self.create_target = target_dir;
            self.create_input.clear();
            self.create_error = None;
            self.create_focus = true;
        }
    }

    fn cancel_create(&mut self) {
        self.creating = None;
        self.create_target = None;
        self.create_input.clear();
        self.create_error = None;
        self.create_focus = false;
    }

    fn start_rename(&mut self, path: PathBuf) {
        let Some(root) = self.root.as_deref() else { return };
        if !is_strictly_inside_root(root, &path) {
            return;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        self.cancel_create();
        self.cancel_delete();
        self.rename = Some(RenameDraft { path, name, error: None, focus: true });
    }

    fn cancel_rename(&mut self) {
        self.rename = None;
    }

    fn start_delete(&mut self, path: PathBuf, is_dir: bool) {
        let Some(root) = self.root.as_deref() else { return };
        if !is_strictly_inside_root(root, &path) {
            return;
        }
        self.cancel_create();
        self.cancel_rename();
        self.confirm_delete = Some((path, is_dir, None));
    }

    fn cancel_delete(&mut self) {
        self.confirm_delete = None;
    }

    fn invalidate_cache_for(&mut self, parent: &Path, affected: &Path) {
        let keys: Vec<PathBuf> =
            self.cache.keys().filter(|k| k.as_path() == parent || k.starts_with(affected)).cloned().collect();
        for key in keys {
            if let Some(old) = self.cache.remove(&key) {
                if let Ok(entries) = old.result {
                    self.entry_count = self.entry_count.saturating_sub(entries.len());
                }
            }
        }
        self.pending.retain(|k, _| k.as_path() != parent && !k.starts_with(affected));
        self.flat_dirty = true;
    }

    fn submit_rename(&mut self) -> Option<PathBuf> {
        let (old_path, raw_name) = {
            let draft = self.rename.as_ref()?;
            (draft.path.clone(), draft.name.clone())
        };
        let Some(root) = self.root.clone() else {
            if let Some(d) = &mut self.rename {
                d.error = Some(tr("file_tree.no_folder", "No folder open.").into_owned());
            }
            return None;
        };
        if !is_strictly_inside_root(&root, &old_path) {
            if let Some(d) = &mut self.rename {
                d.error =
                    Some(tr("file_tree.outside_root", "Cannot modify items outside the open folder.").into_owned());
            }
            return None;
        }
        let valid_name = match validate_entry_name(&raw_name) {
            Ok(valid) => valid.to_owned(),
            Err(msg) => {
                if let Some(d) = &mut self.rename {
                    d.error = Some(msg.to_owned());
                    d.focus = true;
                }
                return None;
            }
        };
        let Some(parent) = old_path.parent().map(Path::to_path_buf) else {
            if let Some(d) = &mut self.rename {
                d.error =
                    Some(tr("file_tree.outside_root", "Cannot modify items outside the open folder.").into_owned());
            }
            return None;
        };
        let target = parent.join(&valid_name);
        if !is_strictly_inside_root(&root, &target) {
            if let Some(d) = &mut self.rename {
                d.error =
                    Some(tr("file_tree.outside_root", "Cannot modify items outside the open folder.").into_owned());
                d.focus = true;
            }
            return None;
        }
        if target == old_path {
            self.cancel_rename();
            return None;
        }
        if target.exists() || std::fs::symlink_metadata(&target).is_ok() {
            if let Some(d) = &mut self.rename {
                d.error = Some(tr("file_tree.already_exists", "An item with that name already exists.").into_owned());
                d.focus = true;
            }
            return None;
        }
        match std::fs::rename(&old_path, &target) {
            Ok(()) => {
                self.rename = None;
                let mut updated = HashSet::with_capacity(self.expanded.len());
                for p in self.expanded.drain() {
                    if let Ok(rel) = p.strip_prefix(&old_path) {
                        updated.insert(if rel.as_os_str().is_empty() { target.clone() } else { target.join(rel) });
                    } else {
                        updated.insert(p);
                    }
                }
                self.expanded = updated;
                if let Some(new_sel) = self.selected.as_deref().and_then(|sel| {
                    sel.strip_prefix(&old_path).ok().map(|rel| {
                        if rel.as_os_str().is_empty() {
                            target.clone()
                        } else {
                            target.join(rel)
                        }
                    })
                }) {
                    self.selected = Some(new_sel);
                }
                self.invalidate_cache_for(&parent, &old_path);
                Some(parent)
            }
            Err(err) => {
                if let Some(d) = &mut self.rename {
                    d.error = Some(friendly_fs_error(&err, false));
                    d.focus = true;
                }
                None
            }
        }
    }

    fn submit_delete(&mut self) -> Option<PathBuf> {
        let (path, is_dir) = {
            let (p, d, _) = self.confirm_delete.as_ref()?;
            (p.clone(), *d)
        };
        let Some(root) = self.root.clone() else {
            if let Some((_, _, err)) = &mut self.confirm_delete {
                *err = Some(tr("file_tree.no_folder", "No folder open.").into_owned());
            }
            return None;
        };
        if !is_strictly_inside_root(&root, &path) {
            if let Some((_, _, err)) = &mut self.confirm_delete {
                *err = Some(tr("file_tree.outside_root", "Cannot modify items outside the open folder.").into_owned());
            }
            return None;
        }
        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            if let Some((_, _, err)) = &mut self.confirm_delete {
                *err = Some(tr("file_tree.outside_root", "Cannot modify items outside the open folder.").into_owned());
            }
            return None;
        };
        let remove_as_dir = match std::fs::symlink_metadata(&path) {
            Ok(meta) => !meta.file_type().is_symlink() && meta.is_dir(),
            Err(err) => {
                if let Some((_, _, slot)) = &mut self.confirm_delete {
                    *slot = Some(friendly_fs_error(&err, is_dir));
                }
                return None;
            }
        };
        let result = if remove_as_dir { std::fs::remove_dir(&path) } else { std::fs::remove_file(&path) };
        match result {
            Ok(()) => {
                self.confirm_delete = None;
                self.expanded.retain(|p| !p.starts_with(&path));
                if self.selected.as_ref().is_some_and(|p| p.starts_with(&path)) {
                    self.selected = None;
                }
                self.invalidate_cache_for(&parent, &path);
                Some(parent)
            }
            Err(err) => {
                if let Some((_, _, slot)) = &mut self.confirm_delete {
                    *slot = Some(friendly_fs_error(&err, remove_as_dir));
                }
                None
            }
        }
    }

    fn row_highlight(&self, path: &Path, active: Option<&Path>) -> RowHighlight {
        if self.confirm_delete.as_ref().is_some_and(|(p, _, _)| p.as_path() == path) {
            RowHighlight::Danger
        } else if self.rename.as_ref().is_some_and(|r| r.path.as_path() == path) || active == Some(path) {
            RowHighlight::Active
        } else if self.selected.as_deref() == Some(path) {
            RowHighlight::Selected
        } else {
            RowHighlight::None
        }
    }

    fn submit_create(&mut self, root: &Path, kind: CreateKind, actions: &mut Actions) {
        let name = match validate_entry_name(&self.create_input) {
            Ok(valid) => valid.to_owned(),
            Err(msg) => {
                self.create_error = Some(msg.to_owned());
                return;
            }
        };
        let base = self.create_target.as_deref().filter(|p| p.starts_with(root)).unwrap_or(root);
        let target = base.join(&name);
        match kind {
            CreateKind::File => match app_io::files::write_no_replace_with(&target, |_| Ok(())) {
                Ok(_) => {
                    self.cancel_create();
                    self.refresh();
                    self.reveal_path(&target);
                    actions.push(Action::OpenPath(target));
                }
                Err(err) => {
                    self.create_error = Some(err.to_string());
                }
            },
            CreateKind::Folder => match std::fs::create_dir(&target) {
                Ok(()) => {
                    self.cancel_create();
                    self.refresh();
                    self.reveal_path(&target);
                }
                Err(err) => {
                    self.create_error = Some(err.to_string());
                }
            },
        }
    }

    #[cfg(test)]
    fn is_loading(&self) -> bool {
        !self.pending.is_empty() || self.duplicate.is_some()
    }

    fn poll_jobs(&mut self) {
        self.poll_duplicate();
        let mut finished = Vec::new();
        for (dir, (gen_id, rx)) in &self.pending {
            match rx.try_recv() {
                Ok(res) => finished.push((dir.clone(), *gen_id, Some(res))),
                Err(TryRecvError::Disconnected) => finished.push((dir.clone(), *gen_id, None)),
                Err(TryRecvError::Empty) => {}
            }
        }
        for (dir, gen_id, res) in finished {
            self.pending.remove(&dir);
            if gen_id != self.tree_gen {
                continue;
            }
            if let Some(res) = res {
                let cached = res.map(Arc::from);
                self.insert_cached(dir, cached);
                self.flat_dirty = true;
            }
        }
    }

    fn request_dir(&mut self, dir: &Path, ctx: &egui::Context) {
        if self.pending.contains_key(dir) || self.pending.len() >= 8 {
            return;
        }
        let dir_owned = dir.to_path_buf();
        let show_hidden = self.show_hidden;
        let gen_id = self.tree_gen;
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().name("drin-file-tree".into()).spawn(move || {
            let res = workspace::list_dir_for_explorer(&dir_owned, show_hidden).map_err(|e| e.to_string());
            let _ = tx.send(res);
            ctx.request_repaint();
        }) {
            Ok(_) => {
                self.pending.insert(dir.to_path_buf(), (gen_id, rx));
            }
            Err(error) => {
                self.insert_cached(dir.to_path_buf(), Err(error.to_string()));
                self.flat_dirty = true;
            }
        }
    }

    fn duplicate_file(&mut self, path: &Path, ctx: &egui::Context) {
        if self.duplicate.is_some() {
            self.duplicate_error = Some("Another file is still being copied. Try again when it finishes.".into());
            return;
        }
        let Some(root) = self.root.clone() else { return };
        let (tx, result) = mpsc::channel();
        let job = DuplicateJob { selection: self.selected.clone(), cancel: Arc::default(), root: root.clone(), result };
        let cancel = Arc::clone(&job.cancel);
        let path = path.to_owned();
        let ctx = ctx.clone();
        self.duplicate_error = None;
        match std::thread::Builder::new().name("drin-duplicate".into()).spawn(move || {
            let result = copy_file(&root, &path, &cancel);
            let _ = tx.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => self.duplicate = Some(job),
            Err(_) => self.duplicate_error = Some("Cannot start copying this file.".into()),
        }
    }

    fn poll_duplicate(&mut self) {
        let Some(job) = &self.duplicate else { return };
        let result = match job.result.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Copy interrupted.".into()),
        };
        let current = self.root.as_ref() == Some(&job.root) && !job.cancel.load(Ordering::Relaxed);
        let selection_unchanged = self.selected == job.selection;
        self.duplicate = None;
        if !current {
            return;
        }
        match result {
            Ok(dest) => {
                if let Some(parent) = dest.parent() {
                    self.invalidate_cache_for(parent, &dest);
                }
                if selection_unchanged {
                    self.selected = Some(dest);
                }
            }
            Err(error) => self.duplicate_error = Some(error),
        }
    }

    fn insert_cached(&mut self, dir: PathBuf, result: Result<Arc<[Entry]>, String>) {
        let new_len = result.as_ref().map_or(0, |entries| entries.len());
        if let Some(old) = self.cache.remove(&dir) {
            if let Ok(entries) = old.result {
                self.entry_count = self.entry_count.saturating_sub(entries.len());
            }
        }
        while self.cache.len() >= MAX_CACHED_DIRS || self.entry_count.saturating_add(new_len) > MAX_CACHED_ENTRIES {
            let Some(oldest) = self.cache.iter().min_by_key(|(_, entry)| entry.last_use).map(|(path, _)| path.clone())
            else {
                break;
            };
            if let Some(old) = self.cache.remove(&oldest) {
                if let Ok(entries) = old.result {
                    self.entry_count = self.entry_count.saturating_sub(entries.len());
                }
            }
        }
        self.entry_count += new_len;
        self.clock = self.clock.saturating_add(1);
        self.cache.insert(dir, CachedDir { result, last_use: self.clock });
    }

    pub fn show(&mut self, ui: &mut Ui, active: Option<&Path>, actions: &mut Actions) {
        self.poll_jobs();
        let Some(root) = self.root.clone() else {
            let p = crate::theme::palette(ui);
            ui.add_space(12.0);
            let (ir, _) = ui.allocate_exact_size(egui::vec2(26.0, 22.0), egui::Sense::hover());
            let s = egui::Stroke::new(1.3, p.faint);
            ui.painter().rect_stroke(ir.shrink2(egui::vec2(2.0, 3.0)), 2.0, s, egui::StrokeKind::Inside);
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tr("file_tree.no_folder", "No folder open.")).strong().color(p.fg));
            ui.label(
                egui::RichText::new(tr(
                    "file_tree.no_folder_hint",
                    "Open a folder to browse its files and search across them. Nothing is indexed in the background.",
                ))
                .small()
                .color(p.dim),
            );
            ui.add_space(6.0);
            if super::modal::primary(ui, tr("file_tree.open_folder", "Open Folder…").as_ref()) {
                actions.push(Action::Run(crate::commands::Command::OpenFolder));
            }
            return;
        };
        let p = crate::theme::palette(ui);
        let name = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        let narrow_header = ui.available_width() < 220.0;
        if narrow_header {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(name.to_uppercase()).size(12.0).strong().color(p.dim))
                        .truncate(),
                )
                .on_hover_text(&name);
            });
        }
        ui.horizontal(|ui| {
            let layout = if narrow_header {
                egui::Layout::left_to_right(egui::Align::Center)
            } else {
                egui::Layout::right_to_left(egui::Align::Center)
            };
            ui.with_layout(layout, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, tr("file_tree.collapse_all", "Collapse all").as_ref(), false, paint_collapse)
                    .clicked()
                {
                    self.collapse_all();
                }
                if icon_button(
                    ui,
                    tr("file_tree.show_hidden", "Show hidden files").as_ref(),
                    self.show_hidden,
                    paint_hidden,
                )
                .clicked()
                {
                    self.show_hidden ^= true;
                    self.refresh();
                }
                if icon_button(ui, tr("file_tree.refresh", "Refresh").as_ref(), false, paint_refresh).clicked() {
                    self.refresh();
                }
                let reveal_target = active.filter(|a| a.starts_with(&root)).map(Path::to_path_buf);
                let reveal_clicked = ui
                    .add_enabled_ui(reveal_target.is_some(), |ui| {
                        icon_button(
                            ui,
                            tr("file_tree.reveal_active", "Reveal active file").as_ref(),
                            false,
                            paint_reveal,
                        )
                        .clicked()
                    })
                    .inner;
                if reveal_clicked {
                    if let Some(path) = reveal_target {
                        self.reveal_path(&path);
                    }
                }
                if icon_button(
                    ui,
                    tr("file_tree.filter_hint", "Filter files…").as_ref(),
                    self.filter_open || !self.filter.is_empty(),
                    paint_filter,
                )
                .clicked()
                {
                    if self.filter_open {
                        self.filter_open = false;
                        if !self.filter.is_empty() {
                            self.filter.clear();
                            self.flat_dirty = true;
                        }
                    } else {
                        self.filter_open = true;
                        self.filter_focus = true;
                    }
                }
                if icon_button(
                    ui,
                    tr("file_tree.new_folder", "New Folder").as_ref(),
                    self.creating == Some(CreateKind::Folder),
                    paint_new_folder,
                )
                .clicked()
                {
                    let dir = self.selected_create_dir(&root);
                    self.toggle_create(CreateKind::Folder, Some(dir));
                }
                if icon_button(
                    ui,
                    tr("file_tree.new_file", "New File").as_ref(),
                    self.creating == Some(CreateKind::File),
                    paint_new_file,
                )
                .clicked()
                {
                    let dir = self.selected_create_dir(&root);
                    self.toggle_create(CreateKind::File, Some(dir));
                }
                if !narrow_header {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(name.to_uppercase()).size(12.0).strong().color(p.dim))
                                .truncate(),
                        )
                        .on_hover_text(&name);
                    });
                }
            });
        });
        ui.separator();
        let mut filter_changed = false;
        if self.filter_open || !self.filter.is_empty() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let clear_w = if self.filter.is_empty() { 0.0 } else { 24.0 };
                let edit_w = (ui.available_width() - clear_w).max(60.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text(tr("file_tree.filter_hint", "Filter files…").as_ref())
                        .desired_width(edit_w),
                );
                if self.filter_focus {
                    resp.request_focus();
                    self.filter_focus = false;
                }
                if resp.changed() {
                    filter_changed = true;
                }
                if (resp.has_focus() || resp.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.filter.clear();
                    self.filter_open = false;
                    filter_changed = true;
                }
                if !self.filter.is_empty() {
                    let (rect, clear_resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                    if clear_resp.hovered() {
                        ui.painter().rect_filled(rect, 3.0, p.row);
                    }
                    let color = if clear_resp.hovered() { p.fg } else { p.dim };
                    let c = rect.center();
                    let s = egui::Stroke::new(1.3, color);
                    ui.painter().line_segment([c + egui::vec2(-3.0, -3.0), c + egui::vec2(3.0, 3.0)], s);
                    ui.painter().line_segment([c + egui::vec2(3.0, -3.0), c + egui::vec2(-3.0, 3.0)], s);
                    if clear_resp.on_hover_text(tr("file_tree.clear_filter", "Clear filter").as_ref()).clicked() {
                        self.filter.clear();
                        self.filter_open = false;
                        filter_changed = true;
                    }
                }
            });
        }
        if filter_changed {
            self.flat_dirty = true;
        }
        if self.creating.is_none()
            && self.rename.is_none()
            && self.confirm_delete.is_none()
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| i.key_pressed(egui::Key::F2))
        {
            let target = self
                .selected
                .as_deref()
                .filter(|p| is_strictly_inside_root(&root, p))
                .or_else(|| active.filter(|p| is_strictly_inside_root(&root, p)))
                .map(Path::to_path_buf);
            if let Some(target) = target {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)) {
                    self.start_rename(target);
                }
            }
        }
        if let Some(error) = &self.duplicate_error {
            if ui
                .horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(error).small().color(p.danger()));
                    ui.small_button("×").clicked()
                })
                .inner
            {
                self.duplicate_error = None;
            }
        }
        if let Some(kind) = self.creating {
            if let Some(target_dir) = self.create_target.as_deref().filter(|d| *d != root.as_path()) {
                if let Ok(rel) = target_dir.strip_prefix(&root) {
                    ui.label(
                        egui::RichText::new(format!("in {}/", rel.to_string_lossy().replace('\\', "/")))
                            .small()
                            .color(p.dim),
                    );
                }
            }
            let hint = match kind {
                CreateKind::File => tr("file_tree.new_file_hint", "New file name…"),
                CreateKind::Folder => tr("file_tree.new_folder_hint", "New folder name…"),
            };
            let mut submit = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.create_input)
                        .hint_text(hint.as_ref())
                        .desired_width(ui.available_width().max(80.0)),
                );
                if self.create_focus {
                    resp.request_focus();
                    self.create_focus = false;
                }
                if resp.changed() {
                    self.create_error = None;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
            });
            if let Some(err) = &self.create_error {
                ui.label(egui::RichText::new(err).small().color(p.danger()));
            }
            if cancel {
                self.cancel_create();
            } else if submit {
                self.submit_create(&root, kind, actions);
            }
        }
        if self.rename.is_some() {
            let mut submit = false;
            let mut cancel = false;
            egui::Frame::new()
                .fill(p.raised())
                .stroke(egui::Stroke::new(1.0, p.line))
                .corner_radius(3.0)
                .inner_margin(egui::Margin::symmetric(6, 5))
                .show(ui, |ui| {
                    if let Some(draft) = &mut self.rename {
                        let old_name = draft
                            .path
                            .file_name()
                            .map_or_else(|| draft.path.display().to_string(), |n| n.to_string_lossy().into_owned());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(tr("file_tree.rename_title", "Rename"))
                                    .small()
                                    .strong()
                                    .color(p.dim),
                            );
                            ui.add(egui::Label::new(egui::RichText::new(&old_name).small().color(p.faint)).truncate())
                                .on_hover_text(&old_name);
                        });
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut draft.name)
                                .id(ui.scope_id().with("rename-input"))
                                .hint_text(tr("file_tree.rename_hint", "New name…").as_ref())
                                .desired_width(ui.available_width().max(80.0)),
                        );
                        if draft.focus {
                            resp.request_focus();
                            draft.focus = false;
                        }
                        if resp.changed() {
                            draft.error = None;
                        }
                        if resp.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                        {
                            submit = true;
                        } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                            cancel = true;
                        }
                        if let Some(err) = &draft.error {
                            ui.label(egui::RichText::new(err).small().color(p.danger()));
                        }
                    }
                });
            if cancel {
                self.cancel_rename();
            } else if submit {
                if let Some(parent) = self.submit_rename() {
                    self.request_dir(&parent, ui.ctx());
                }
            }
        }
        if self.confirm_delete.is_some() {
            let mut confirm = false;
            let mut cancel = false;
            egui::Frame::new()
                .fill(p.raised())
                .stroke(egui::Stroke::new(1.0, p.danger()))
                .corner_radius(3.0)
                .inner_margin(egui::Margin::symmetric(6, 5))
                .show(ui, |ui| {
                    if let Some((path, _is_dir, err)) = &self.confirm_delete {
                        let name = path
                            .file_name()
                            .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                        let prompt = format!("{} {name}?", tr("file_tree.delete_confirm_prefix", "Delete"));
                        ui.add(egui::Label::new(egui::RichText::new(&prompt).small().strong().color(p.fg)).truncate())
                            .on_hover_text(path.display().to_string());
                        if let Some(msg) = err {
                            ui.label(egui::RichText::new(msg).small().color(p.danger()));
                        }
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            if super::modal::destructive(ui, tr("file_tree.delete_action", "Delete").as_ref()) {
                                confirm = true;
                            }
                            if super::modal::plain(ui, tr("file_tree.cancel", "Cancel").as_ref()) {
                                cancel = true;
                            }
                        });
                        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                            cancel = true;
                        }
                    }
                });
            if cancel {
                self.cancel_delete();
            } else if confirm {
                if let Some(parent) = self.submit_delete() {
                    self.request_dir(&parent, ui.ctx());
                }
            }
        }
        if self.flat_dirty
            || self.filter != self.applied_filter
            || (self.flat_rows.is_empty() && !self.cache.contains_key(&root))
        {
            self.rebuild_flat(&root, ui.ctx());
        }
        let mut scroll_y: Option<f32> = None;
        if let Some(target) = self.scroll_to_path.as_deref() {
            if let Some(row_idx) = self.flat_rows.iter().position(|row| match row {
                FlatRow::File { path, .. } | FlatRow::Dir { path, .. } => path == target,
                FlatRow::Note { .. } => false,
            }) {
                scroll_y = Some((row_idx as f32 * ROW_HEIGHT - ui.available_height() * 0.35).max(0.0));
                self.scroll_to_path = None;
            } else if self.pending.is_empty() {
                self.scroll_to_path = None;
            }
        }
        let mut toggle_dir: Option<PathBuf> = None;
        let mut clicked_row: Option<PathBuf> = None;
        let mut pending_op: Option<RowOp> = None;
        let mut area = ScrollArea::vertical().auto_shrink(false);
        if let Some(y) = scroll_y {
            area = area.vertical_scroll_offset(y);
        }
        area.show_rows(ui, ROW_HEIGHT, self.flat_rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in &self.flat_rows[range] {
                match row {
                    FlatRow::Dir { path, name, depth, expanded } => {
                        let out = draw_dir_row(
                            ui,
                            &root,
                            path,
                            name,
                            DirRowMeta {
                                depth: *depth,
                                expanded: *expanded,
                                has_git: self.git_dir(path),
                                allow_mutate: path.as_path() != root.as_path(),
                                highlight: self.row_highlight(path, active),
                            },
                            actions,
                        );
                        if out.toggled {
                            toggle_dir = Some(path.clone());
                        }
                        if out.selected {
                            clicked_row = Some(path.clone());
                        }
                        if out.op.is_some() {
                            pending_op = out.op;
                        }
                    }
                    FlatRow::File { path, name, depth } => {
                        let out = draw_file_row(
                            ui,
                            &root,
                            path,
                            name,
                            *depth,
                            self.row_highlight(path, active),
                            self.git_file(path),
                            actions,
                        );
                        if out.selected {
                            clicked_row = Some(path.clone());
                        }
                        if out.op.is_some() {
                            pending_op = out.op;
                        }
                    }
                    FlatRow::Note { depth, text, is_error } => {
                        let indent = *depth as f32 * 14.0 + 4.0;
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), ROW_HEIGHT),
                            crate::i18n::horizontal(egui::Align::Center),
                            |ui| {
                                ui.add_space(indent);
                                let color = if *is_error { p.danger() } else { p.dim };
                                ui.add(egui::Label::new(egui::RichText::new(text).small().color(color)).truncate())
                                    .on_hover_text(text);
                            },
                        );
                    }
                }
            }
        });
        if let Some(sel) = clicked_row {
            self.selected = Some(sel);
        }
        if let Some(dir) = toggle_dir {
            if !self.expanded.remove(&dir) {
                self.expanded.insert(dir);
            }
            self.flat_dirty = true;
        }
        match pending_op {
            Some(RowOp::Rename(path)) => self.start_rename(path),
            Some(RowOp::Duplicate(path)) => self.duplicate_file(&path, ui.ctx()),
            Some(RowOp::Delete { path, is_dir }) => self.start_delete(path, is_dir),
            Some(RowOp::CreateIn { dir, kind }) => {
                self.expanded.insert(dir.clone());
                self.toggle_create(kind, Some(dir));
            }
            None => {}
        }
        // Keyboard navigation when a tree row is selected and no text input is focused.
        if self.creating.is_none()
            && self.rename.is_none()
            && self.confirm_delete.is_none()
            && !ui.ctx().egui_wants_keyboard_input()
            && self.selected.is_some()
        {
            if let Some(sel) = self.selected.clone() {
                if let Some(idx) = self.flat_rows.iter().position(|r| match r {
                    FlatRow::Dir { path, .. } | FlatRow::File { path, .. } => path == &sel,
                    FlatRow::Note { .. } => false,
                }) {
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                        for next in &self.flat_rows[idx + 1..] {
                            if let FlatRow::Dir { path, .. } | FlatRow::File { path, .. } = next {
                                self.selected = Some(path.clone());
                                self.scroll_to_path = Some(path.clone());
                                break;
                            }
                        }
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                        for prev in self.flat_rows[..idx].iter().rev() {
                            if let FlatRow::Dir { path, .. } | FlatRow::File { path, .. } = prev {
                                self.selected = Some(path.clone());
                                self.scroll_to_path = Some(path.clone());
                                break;
                            }
                        }
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                        if let FlatRow::Dir { path, expanded: false, .. } = &self.flat_rows[idx] {
                            self.expanded.insert(path.clone());
                            self.flat_dirty = true;
                        }
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                        match &self.flat_rows[idx] {
                            FlatRow::Dir { path, expanded: true, .. } => {
                                self.expanded.remove(path);
                                self.flat_dirty = true;
                            }
                            _ => {
                                if let Some(parent) =
                                    sel.parent().filter(|p| p.starts_with(&root) && *p != root.as_path())
                                {
                                    self.selected = Some(parent.to_path_buf());
                                    self.scroll_to_path = Some(parent.to_path_buf());
                                }
                            }
                        }
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                        match &self.flat_rows[idx] {
                            FlatRow::Dir { path, .. } => {
                                let p = path.clone();
                                if !self.expanded.remove(&p) {
                                    self.expanded.insert(p);
                                }
                                self.flat_dirty = true;
                            }
                            FlatRow::File { path, .. } => {
                                actions.push(Action::OpenPath(path.clone()));
                            }
                            FlatRow::Note { .. } => {}
                        }
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
                        && is_strictly_inside_root(&root, &sel)
                    {
                        let is_dir = matches!(&self.flat_rows[idx], FlatRow::Dir { .. });
                        self.start_delete(sel, is_dir);
                    }
                }
            }
        }
    }

    fn git_dir(&self, _path: &Path) -> bool {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        return self.git.as_ref().is_some_and(|git| git.directory(_path));
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        false
    }

    fn git_file(&self, _path: &Path) -> Option<u8> {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        return self.git.as_ref().and_then(|git| git.file(_path));
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        None
    }

    /// The listing of `dir`, read once and then shared (cloning is a reference-count bump, not a copy).
    #[cfg(test)]
    pub fn entries_for(&mut self, dir: &Path) -> Arc<[Entry]> {
        self.clock = self.clock.saturating_add(1);
        if let Some(cached) = self.cache.get_mut(dir) {
            cached.last_use = self.clock;
            return cached.result.as_ref().map_or_else(|_| Arc::default(), Arc::clone);
        }
        let result = workspace::list_dir_for_explorer(dir, self.show_hidden).map(Arc::from).map_err(|e| e.to_string());
        let out = result.as_ref().map_or_else(|_| Arc::default(), Arc::clone);
        self.insert_cached(dir.to_owned(), result);
        out
    }

    fn cached_entries(&self, dir: &Path) -> Option<&[Entry]> {
        self.cache.get(dir)?.result.as_deref().ok()
    }

    fn rebuild_flat(&mut self, root: &Path, ctx: &egui::Context) {
        self.flat_rows.clear();
        self.flat_dirty = false;
        self.applied_filter.clone_from(&self.filter);
        let needle = normalize_filter(&self.filter);
        let ancestors = matching_ancestors(root, &needle, &self.cache);
        let filter = FilterState { needle, ancestors };
        let mut budget = DrawBudget { directories: MAX_CACHED_DIRS, rows: MAX_DRAW_ROWS };
        let mut missing = Vec::new();
        self.collect_dir(root, root, 0, &filter, &mut budget, &mut missing);
        if filter.is_active() && self.flat_rows.is_empty() && self.cache.contains_key(root) {
            self.flat_rows.push(FlatRow::Note {
                depth: 0,
                text: tr("file_tree.no_matches", "No matching files.").into_owned(),
                is_error: false,
            });
        }
        for dir in missing {
            self.request_dir(&dir, ctx);
        }
    }

    fn collect_dir(
        &mut self,
        root: &Path,
        dir: &Path,
        depth: usize,
        filter: &FilterState,
        budget: &mut DrawBudget,
        missing: &mut Vec<PathBuf>,
    ) {
        if depth >= MAX_TREE_DEPTH {
            self.flat_rows.push(FlatRow::Note {
                depth,
                text: tr("file_tree.depth_limit", "Directory depth limit reached").into_owned(),
                is_error: false,
            });
            return;
        }
        if budget.directories == 0 || budget.rows == 0 {
            return;
        }
        budget.directories -= 1;
        let result = if let Some(cached) = self.cache.get_mut(dir) {
            self.clock = self.clock.saturating_add(1);
            cached.last_use = self.clock;
            Some(cached.result.clone())
        } else {
            None
        };
        let entries = match result {
            Some(Ok(entries)) => entries,
            Some(Err(err)) => {
                self.flat_rows.push(FlatRow::Note {
                    depth,
                    text: format!("{}: {err}", tr("file_tree.cannot_open", "Cannot open folder")),
                    is_error: true,
                });
                return;
            }
            None => {
                missing.push(dir.to_path_buf());
                self.flat_rows.push(FlatRow::Note {
                    depth,
                    text: tr("file_tree.loading", "Loading…").into_owned(),
                    is_error: false,
                });
                return;
            }
        };
        if entries.is_empty() && depth == 0 {
            self.flat_rows.push(FlatRow::Note {
                depth,
                text: tr("file_tree.empty", "This folder is empty.").into_owned(),
                is_error: false,
            });
            if !self.show_hidden {
                self.flat_rows.push(FlatRow::Note {
                    depth,
                    text: tr("file_tree.hidden_hint", "Hidden files are not shown (the .* button).").into_owned(),
                    is_error: false,
                });
            }
            return;
        }
        let creating_in = self.creating.map(|_| root);
        for entry in entries.iter() {
            if entry.is_dir {
                let (leaf_path, display_name) =
                    compact_chain(&entry.path, &entry.name, creating_in, |p| self.cached_entries(p));
                let has_matching_desc = filter.is_active() && filter.ancestors.contains(&leaf_path);
                if filter.is_active()
                    && !has_matching_desc
                    && !entry_matches_filter(root, &leaf_path, &display_name, &filter.needle)
                {
                    continue;
                }
                if budget.rows == 0 {
                    self.flat_rows.push(FlatRow::Note {
                        depth,
                        text: tr("file_tree.display_limit", "Tree display limit reached; collapse folders to see more")
                            .into_owned(),
                        is_error: false,
                    });
                    break;
                }
                budget.rows -= 1;
                let expanded = self.expanded.contains(&leaf_path) || has_matching_desc;
                self.flat_rows.push(FlatRow::Dir { path: leaf_path.clone(), name: display_name, depth, expanded });
                if expanded {
                    if budget.directories == 0 {
                        self.flat_rows.push(FlatRow::Note {
                            depth: depth + 1,
                            text: tr("file_tree.open_separately", "Open this folder separately to see its contents")
                                .into_owned(),
                            is_error: false,
                        });
                    } else {
                        self.collect_dir(root, &leaf_path, depth + 1, filter, budget, missing);
                    }
                }
            } else {
                if filter.is_active() && !entry_matches_filter(root, &entry.path, &entry.name, &filter.needle) {
                    continue;
                }
                if budget.rows == 0 {
                    self.flat_rows.push(FlatRow::Note {
                        depth,
                        text: tr("file_tree.display_limit", "Tree display limit reached; collapse folders to see more")
                            .into_owned(),
                        is_error: false,
                    });
                    break;
                }
                budget.rows -= 1;
                self.flat_rows.push(FlatRow::File { path: entry.path.clone(), name: entry.name.clone(), depth });
            }
        }
        if entries.len() == workspace::tree::MAX_ENTRIES {
            self.flat_rows.push(FlatRow::Note {
                depth,
                text: format!(
                    "{} {}",
                    tr("file_tree.listing_limited", "Listing limited to entries:"),
                    workspace::tree::MAX_ENTRIES
                ),
                is_error: false,
            });
        }
    }
}

/// Collapses a chain of single-child cached directories into `(leaf_path, "dir1/dir2/dir3")`.
///
/// Stops when a directory is not cached, has != 1 child, its sole child is not a directory,
/// `stop_at` matches a directory in the chain (e.g. active create/rename target), or the chain
/// reaches `MAX_COMPACT_DEPTH` segments.
fn compact_chain<'a>(
    entry_path: &Path,
    entry_name: &str,
    stop_at: Option<&Path>,
    mut children_of: impl FnMut(&Path) -> Option<&'a [Entry]>,
) -> (PathBuf, String) {
    let mut cur_path = entry_path.to_path_buf();
    let mut label = entry_name.to_owned();
    let mut segments = 1usize;
    while segments < MAX_COMPACT_DEPTH {
        if stop_at == Some(cur_path.as_path()) {
            break;
        }
        let Some(children) = children_of(&cur_path) else {
            break;
        };
        let [only] = children else {
            break;
        };
        if !only.is_dir || stop_at == Some(only.path.as_path()) {
            break;
        }
        label.push('/');
        label.push_str(&only.name);
        cur_path = only.path.clone();
        segments += 1;
    }
    (cur_path, label)
}

fn normalize_filter(raw: &str) -> String {
    raw.trim().replace('\\', "/").to_lowercase()
}

fn entry_matches_filter(root: &Path, entry_path: &Path, entry_name: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if entry_name.to_lowercase().contains(needle_lower) {
        return true;
    }
    if let Ok(rel) = entry_path.strip_prefix(root) {
        let rel_norm = rel.to_string_lossy().replace('\\', "/").to_lowercase();
        if rel_norm.contains(needle_lower) {
            return true;
        }
    }
    false
}

/// Collects every cached directory under `root` that contains at least one cached descendant
/// matching `needle_lower`.
fn matching_ancestors(root: &Path, needle_lower: &str, cache: &HashMap<PathBuf, CachedDir>) -> HashSet<PathBuf> {
    let mut ancestors = HashSet::new();
    if needle_lower.is_empty() {
        return ancestors;
    }
    for (dir_path, cached) in cache {
        if !dir_path.starts_with(root) {
            continue;
        }
        let Ok(entries) = &cached.result else {
            continue;
        };
        if !entries.iter().any(|e| entry_matches_filter(root, &e.path, &e.name, needle_lower)) {
            continue;
        }
        let mut cur = dir_path.as_path();
        while cur != root && cur.starts_with(root) {
            if !ancestors.insert(cur.to_path_buf()) {
                break;
            }
            let Some(parent) = cur.parent() else {
                break;
            };
            cur = parent;
        }
    }
    ancestors
}

const ICON_COL_W: f32 = 16.0;
const GIT_COL_INSET: f32 = 11.0;

fn paint_indent_guides(painter: &egui::Painter, rect: egui::Rect, depth: usize, p: crate::theme::Palette) {
    let guide_stroke = egui::Stroke::new(1.0, p.line.gamma_multiply(0.55));
    for level in 0..depth {
        let gx = rect.left() + 8.0 + level as f32 * 14.0;
        painter.line_segment([egui::pos2(gx, rect.top()), egui::pos2(gx, rect.bottom())], guide_stroke);
    }
}

fn paint_row_bg(
    painter: &egui::Painter,
    rect: egui::Rect,
    p: crate::theme::Palette,
    highlight: RowHighlight,
    hovered: bool,
) {
    match highlight {
        RowHighlight::Active => {
            painter.rect_filled(rect, 3.0, p.row_active());
            painter.line_segment(
                [egui::pos2(rect.left() + 1.0, rect.top() + 1.0), egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0)],
                egui::Stroke::new(2.0, p.accent),
            );
        }
        RowHighlight::Danger => {
            painter.rect_filled(rect, 3.0, p.row_active());
            painter.line_segment(
                [egui::pos2(rect.left() + 1.0, rect.top() + 1.0), egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0)],
                egui::Stroke::new(2.0, p.danger()),
            );
        }
        RowHighlight::Selected => {
            painter.rect_filled(rect, 3.0, p.row_active());
        }
        RowHighlight::None if hovered => {
            painter.rect_filled(rect, 3.0, p.row);
        }
        RowHighlight::None => {}
    }
}

fn draw_dir_row(
    ui: &mut Ui,
    root: &Path,
    path: &Path,
    name: &str,
    meta: DirRowMeta,
    actions: &mut Actions,
) -> DirRowOutcome {
    let p = crate::theme::palette(ui);
    let indent = meta.depth as f32 * 14.0;
    let dimmed = workspace::ignore::is_dimmed_dir(name);
    let text_color = if dimmed {
        p.faint
    } else if meta.has_git {
        p.warn()
    } else {
        p.fg
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), egui::Sense::click());
    paint_row_bg(ui.painter(), rect, p, meta.highlight, resp.hovered());
    paint_indent_guides(ui.painter(), rect, meta.depth, p);
    let c = egui::pos2(rect.left() + 8.0 + indent, rect.center().y);
    let stroke = egui::Stroke::new(1.3, if dimmed { p.faint } else { p.dim });
    if meta.expanded {
        ui.painter()
            .line(vec![c + egui::vec2(-3.0, -1.5), c + egui::vec2(0.0, 1.5), c + egui::vec2(3.0, -1.5)], stroke);
    } else {
        ui.painter()
            .line(vec![c + egui::vec2(-1.5, -3.0), c + egui::vec2(1.5, 0.0), c + egui::vec2(-1.5, 3.0)], stroke);
    }
    let git_x = rect.right() - GIT_COL_INSET;
    let text_x = rect.left() + 18.0 + indent;
    let clip_right = if meta.has_git { git_x - 8.0 } else { rect.right() - 6.0 };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = (clip_right - text_x).max(0.0);
    job.wrap.max_rows = 1;
    job.append(name, 0.0, egui::TextFormat::simple(egui::FontId::proportional(13.0), text_color));
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let text_clip =
        egui::Rect::from_min_max(egui::pos2(text_x, rect.top()), egui::pos2(clip_right.max(text_x), rect.bottom()));
    let text_y = rect.center().y - galley.size().y * 0.5;
    ui.painter_at(text_clip).galley(egui::pos2(text_x, text_y), galley, text_color);
    if meta.has_git {
        ui.painter().circle_filled(egui::pos2(git_x, rect.center().y), 2.5, p.warn());
    }
    let toggled = resp.clicked();
    let selected = toggled || resp.secondary_clicked();
    let mut op = None;
    resp.context_menu(|ui| {
        op = dir_menu(ui, root, path, meta.allow_mutate, actions);
    });
    resp.on_hover_text(app_io::files::display_path(path));
    DirRowOutcome { toggled, selected, op }
}

#[allow(clippy::too_many_arguments)]
fn draw_file_row(
    ui: &mut Ui,
    root: &Path,
    path: &Path,
    name: &str,
    depth: usize,
    highlight: RowHighlight,
    git_status: Option<u8>,
    actions: &mut Actions,
) -> FileRowOutcome {
    let p = crate::theme::palette(ui);
    let hidden = name.starts_with('.');
    let indent = depth as f32 * 14.0;
    let git_color = git_status.map(|status| match status {
        b'A' | b'U' => p.ok(),
        b'D' | b'!' => p.danger(),
        b'M' => p.warn(),
        _ => p.dim,
    });
    let text_color = if let Some(col) = git_color {
        col
    } else if hidden {
        p.dim
    } else {
        p.fg
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), egui::Sense::click());
    paint_row_bg(ui.painter(), rect, p, highlight, resp.hovered());
    paint_indent_guides(ui.painter(), rect, depth, p);
    let icon_left = rect.left() + 14.0 + indent;
    super::file_icons::paint_for_path(
        ui.painter(),
        egui::Rect::from_center_size(egui::pos2(icon_left + ICON_COL_W * 0.5, rect.center().y), egui::vec2(13.0, 13.0)),
        path,
        p,
    );
    let git_x = rect.right() - GIT_COL_INSET;
    let text_x = icon_left + ICON_COL_W + 4.0;
    let clip_right = if git_status.is_some() { git_x - 10.0 } else { rect.right() - 6.0 };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = (clip_right - text_x).max(0.0);
    job.wrap.max_rows = 1;
    job.append(
        name,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(13.0),
            color: text_color,
            italics: hidden,
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let text_clip =
        egui::Rect::from_min_max(egui::pos2(text_x, rect.top()), egui::pos2(clip_right.max(text_x), rect.bottom()));
    let text_y = rect.center().y - galley.size().y * 0.5;
    ui.painter_at(text_clip).galley(egui::pos2(text_x, text_y), galley, text_color);
    if let (Some(status), Some(color)) = (git_status, git_color) {
        ui.painter().text(
            egui::pos2(git_x, rect.center().y),
            egui::Align2::CENTER_CENTER,
            char::from(status),
            egui::FontId::monospace(11.0),
            color,
        );
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let selected = resp.clicked() || resp.double_clicked() || resp.secondary_clicked();
    if resp.double_clicked() {
        actions.push(Action::OpenPath(path.to_owned()));
    } else if resp.clicked() {
        actions.push(Action::OpenPathPreview(path.to_owned()));
    }
    let mut op = None;
    resp.context_menu(|ui| {
        op = file_menu(ui, root, path, actions);
    });
    resp.on_hover_text(format!(
        "{}\n{}",
        app_io::files::display_path(path),
        tr("file_tree.row_tip", "Click: open · Right-click: more")
    ));
    FileRowOutcome { selected, op }
}

/// A 20x20 painted icon button in the Explorer header.
fn icon_button(
    ui: &mut Ui,
    tooltip: &str,
    active: bool,
    paint: fn(&egui::Painter, egui::Pos2, egui::Stroke),
) -> egui::Response {
    let p = crate::theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
    if active || resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, p.row);
    }
    let color = if active {
        p.accent
    } else if resp.hovered() {
        p.fg
    } else {
        p.dim
    };
    paint(ui.painter(), rect.center(), egui::Stroke::new(1.3, color));
    resp.on_hover_text(tooltip)
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.trim_end_matches(['.', ' ']).split('.').next().unwrap_or("");
    if !stem.is_ascii() {
        return false;
    }
    match stem.as_bytes() {
        [_, _, _] => {
            stem.eq_ignore_ascii_case("CON")
                || stem.eq_ignore_ascii_case("PRN")
                || stem.eq_ignore_ascii_case("AUX")
                || stem.eq_ignore_ascii_case("NUL")
        }
        [a, b, c, d] if d.is_ascii_digit() && *d != b'0' => {
            let prefix: &[u8] = &[*a, *b, *c];
            prefix.eq_ignore_ascii_case(b"COM") || prefix.eq_ignore_ascii_case(b"LPT")
        }
        _ => false,
    }
}

fn is_strictly_inside_root(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut comps = rel.components();
    let Some(first) = comps.next() else {
        return false;
    };
    if !matches!(first, std::path::Component::Normal(_)) || !comps.all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    match (std::fs::canonicalize(root), std::fs::canonicalize(parent)) {
        (Ok(root), Ok(parent)) => parent.starts_with(root),
        _ => false,
    }
}

fn friendly_fs_error(err: &std::io::Error, is_dir: bool) -> String {
    match err.kind() {
        std::io::ErrorKind::DirectoryNotEmpty => tr("file_tree.delete_not_empty", "Folder is not empty.").into_owned(),
        std::io::ErrorKind::AlreadyExists if is_dir => {
            tr("file_tree.delete_not_empty", "Folder is not empty.").into_owned()
        }
        std::io::ErrorKind::AlreadyExists => {
            tr("file_tree.already_exists", "An item with that name already exists.").into_owned()
        }
        std::io::ErrorKind::NotFound => tr("file_tree.not_found", "Item no longer exists.").into_owned(),
        std::io::ErrorKind::PermissionDenied => tr("file_tree.permission_denied", "Permission denied.").into_owned(),
        _ => err.to_string(),
    }
}

fn validate_entry_name(raw: &str) -> Result<&str, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Name cannot be empty.");
    }
    if name == "." || name == ".." || name.contains("..") {
        return Err("Name cannot contain '..' or be '.'.");
    }
    if name.contains('/') || name.contains('\\') {
        return Err("Name cannot contain path separators.");
    }
    if name.bytes().any(|b| b == 0) || name.chars().any(char::is_control) {
        return Err("Name contains invalid control characters.");
    }
    if is_windows_reserved_name(name) {
        return Err("Name is reserved by the operating system.");
    }
    if name.len() > 255 {
        return Err("Name is too long.");
    }
    Ok(name)
}

fn paint_new_file(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.rect_stroke(egui::Rect::from_center_size(c, v(9.0, 11.0)), 1.0, s, egui::StrokeKind::Inside);
    g.line_segment([c + v(-2.0, 0.0), c + v(2.0, 0.0)], s);
    g.line_segment([c + v(0.0, -2.0), c + v(0.0, 2.0)], s);
}

fn paint_new_folder(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.line(
        vec![
            c + v(-5.0, -4.0),
            c + v(-1.5, -4.0),
            c + v(-0.5, -2.5),
            c + v(5.0, -2.5),
            c + v(5.0, 4.5),
            c + v(-5.0, 4.5),
            c + v(-5.0, -4.0),
        ],
        s,
    );
    g.line_segment([c + v(-2.0, 1.0), c + v(2.0, 1.0)], s);
    g.line_segment([c + v(0.0, -1.0), c + v(0.0, 3.0)], s);
}

fn paint_reveal(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.circle_stroke(c, 3.5, s);
    g.circle_filled(c, 1.1, s.color);
    g.line_segment([c + v(0.0, -5.5), c + v(0.0, -3.5)], s);
    g.line_segment([c + v(0.0, 3.5), c + v(0.0, 5.5)], s);
    g.line_segment([c + v(-5.5, 0.0), c + v(-3.5, 0.0)], s);
    g.line_segment([c + v(3.5, 0.0), c + v(5.5, 0.0)], s);
}

fn paint_refresh(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.circle_stroke(c, 4.5, s);
    g.line_segment([c + v(2.5, -4.5), c + v(5.0, -2.0)], s);
    g.line_segment([c + v(2.5, -4.5), c + v(0.5, -2.0)], s);
}

fn paint_hidden(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.circle_filled(c + v(-3.0, 2.0), 1.3, s.color);
    g.line_segment([c + v(0.0, -2.5), c + v(4.0, 1.5)], s);
    g.line_segment([c + v(4.0, -2.5), c + v(0.0, 1.5)], s);
}

fn paint_filter(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.circle_stroke(c + v(-1.2, -1.2), 3.3, s);
    g.line_segment([c + v(1.3, 1.3), c + v(4.0, 4.0)], s);
}

fn paint_collapse(g: &egui::Painter, c: egui::Pos2, s: egui::Stroke) {
    let v = egui::vec2;
    g.line_segment([c + v(-4.0, -4.0), c + v(4.0, -4.0)], s);
    g.line_segment([c + v(-3.0, 0.0), c + v(0.0, -2.5)], s);
    g.line_segment([c + v(3.0, 0.0), c + v(0.0, -2.5)], s);
    g.line_segment([c + v(-4.0, 4.0), c + v(4.0, 4.0)], s);
}

fn copy_file(root: &Path, path: &Path, cancel: &AtomicBool) -> Result<PathBuf, String> {
    if !is_strictly_inside_root(root, path) || cancel.load(Ordering::Relaxed) {
        return Err("Cannot copy outside the current folder.".into());
    }
    let dest = duplicate_destination(path).ok_or("Choose a different file name before copying.")?;
    copy_to_new_file(root, path, &dest, cancel)?;
    Ok(dest)
}

fn copy_to_new_file(root: &Path, path: &Path, dest: &Path, cancel: &AtomicBool) -> Result<(), String> {
    const MAX_DUPLICATE_BYTES: u64 = 32 * 1024 * 1024;
    if cancel.load(Ordering::Relaxed) || path.parent() != dest.parent() || !is_strictly_inside_root(root, dest) {
        return Err("Copy cancelled".into());
    }
    // Keep the temporary file private and perform all source checks *inside* its
    // write callback. A source change or cancellation aborts before publication.
    app_io::files::write_owner_only_no_replace_with(dest, |out| {
        app_io::files::read_nofollow_with(path, MAX_DUPLICATE_BYTES, |input, _| {
            let mut buf = [0; 32 * 1024];
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(std::io::Error::other("Copy cancelled"));
                }
                let count = match input.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    other => other?,
                };
                if count == 0 {
                    break;
                }
                out.write_all(&buf[..count])?;
            }
            Ok(())
        })
        .map_err(std::io::Error::other)?;
        if cancel.load(Ordering::Relaxed) || !is_strictly_inside_root(root, dest) {
            return Err(std::io::Error::other("Copy cancelled"));
        }
        Ok(())
    })
    .map_err(|e| format!("Cannot duplicate file: {e}"))?;
    Ok(())
}

/// Computes a non-colliding sibling path `<stem> copy[ N].<ext>` for duplicating a file.
fn duplicate_destination(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    for n in 1..=999 {
        let mut name = path.file_stem()?.to_owned();
        name.push(" copy");
        if n > 1 {
            name.push(format!(" {n}"));
        }
        if let Some(ext) = path.extension() {
            name.push(".");
            name.push(ext);
        }
        let candidate = parent.join(name);
        // A dangling link occupies a name too. Publication still uses atomic no-replace.
        match std::fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(candidate),
            Err(_) => return None,
            Ok(_) => {}
        }
    }
    None
}

/// The right-click menu of a file row.
fn file_menu(ui: &mut Ui, root: &Path, path: &Path, actions: &mut Actions) -> Option<RowOp> {
    let mut op = None;
    if ui.button(tr("file_tree.menu.open", "Open")).clicked() {
        actions.push(Action::OpenPath(path.to_owned()));
        ui.close();
    }
    if ui.button(tr("file_tree.menu.open_new_window", "Open in New Window")).clicked() {
        actions.push(Action::OpenPathInNewWindow(path.to_owned()));
        ui.close();
    }
    if ui.button("Compare with Active File").clicked() {
        actions.push(Action::CompareWithPath(path.to_owned()));
        ui.close();
    }
    ui.separator();
    if ui.button("Duplicate").clicked() {
        op = Some(RowOp::Duplicate(path.to_owned()));
        ui.close();
    }
    if ui.add(egui::Button::new(tr("file_tree.menu.rename", "Rename…")).shortcut_text("F2")).clicked() {
        op = Some(RowOp::Rename(path.to_owned()));
        ui.close();
    }
    if ui.button(tr("file_tree.menu.delete", "Delete…")).clicked() {
        op = Some(RowOp::Delete { path: path.to_owned(), is_dir: false });
        ui.close();
    }
    ui.separator();
    if ui.button(tr("file_tree.menu.copy_path", "Copy Path")).clicked() {
        ui.ctx().copy_text(app_io::files::display_path(path));
        ui.close();
    }
    if let Ok(rel) = path.strip_prefix(root) {
        if ui.button("Copy Relative Path").clicked() {
            ui.ctx().copy_text(rel.to_string_lossy().replace('\\', "/"));
            ui.close();
        }
    }
    #[cfg(feature = "plugins")]
    {
        let ext_items = crate::ext::context_menu(extensions::manifest::ContextMenuSlot::Explorer);
        if !ext_items.is_empty() {
            ui.separator();
            for (handle, title, ext_name) in ext_items {
                if ui.button(&title).on_hover_text(ext_name).clicked() {
                    actions.push(Action::Run(crate::commands::Command::Extension(handle)));
                    ui.close();
                }
            }
        }
    }
    op
}

/// The right-click menu of a directory row (never exposes rename/delete on the workspace root).
fn dir_menu(ui: &mut Ui, root: &Path, path: &Path, allow_mutate: bool, actions: &mut Actions) -> Option<RowOp> {
    let mut op = None;
    if ui.button(tr("file_tree.new_file", "New File")).clicked() {
        op = Some(RowOp::CreateIn { dir: path.to_owned(), kind: CreateKind::File });
        ui.close();
    }
    if ui.button(tr("file_tree.new_folder", "New Folder")).clicked() {
        op = Some(RowOp::CreateIn { dir: path.to_owned(), kind: CreateKind::Folder });
        ui.close();
    }
    ui.separator();
    if ui.button("Find in Folder…").clicked() {
        actions.push(Action::FindInFolder(path.to_owned()));
        ui.close();
    }
    if ui.button("Open in Integrated Terminal").clicked() {
        actions.push(Action::OpenTerminalAt(path.to_owned()));
        ui.close();
    }
    ui.separator();
    if allow_mutate {
        if ui.add(egui::Button::new(tr("file_tree.menu.rename", "Rename…")).shortcut_text("F2")).clicked() {
            op = Some(RowOp::Rename(path.to_owned()));
            ui.close();
        }
        if ui.button(tr("file_tree.menu.delete", "Delete…")).clicked() {
            op = Some(RowOp::Delete { path: path.to_owned(), is_dir: true });
            ui.close();
        }
        ui.separator();
    }
    if ui.button(tr("file_tree.menu.copy_path", "Copy Path")).clicked() {
        ui.ctx().copy_text(app_io::files::display_path(path));
        ui.close();
    }
    if let Ok(rel) = path.strip_prefix(root) {
        if ui.button("Copy Relative Path").clicked() {
            ui.ctx().copy_text(rel.to_string_lossy().replace('\\', "/"));
            ui.close();
        }
    }
    op
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_are_read_once_and_shared_between_frames() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        for i in 0..50 {
            std::fs::write(dir.path().join(format!("f{i}.txt")), "").unwrap();
        }
        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        let first = tree.entries_for(dir.path());
        std::fs::write(dir.path().join("late.txt"), "").unwrap();
        let second = tree.entries_for(dir.path());
        assert!(Arc::ptr_eq(&first, &second), "same allocation, no re-read and no copy");
        assert_eq!(second.len(), 50, "the cached listing is served until refresh");
        tree.refresh();
        assert_eq!(tree.entries_for(dir.path()).len(), 51);
    }

    #[test]
    fn old_directory_listings_are_evicted_when_the_cache_is_full() {
        let d = tempfile::tempdir().unwrap();
        let mut tree = FileTree::default();
        for i in 0..=MAX_CACHED_DIRS {
            let dir = d.path().join(format!("dir{i}"));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("note.txt"), "notes").unwrap();
            tree.entries_for(&dir);
        }
        assert_eq!(tree.cache.len(), MAX_CACHED_DIRS);
        assert_eq!(tree.entry_count, MAX_CACHED_DIRS);
        assert!(!tree.cache.contains_key(&d.path().join("dir0")));
        tree.refresh();
        assert_eq!(tree.entry_count, 0);
    }

    #[test]
    fn the_file_menu_offers_open_open_in_new_window_and_copy_path() {
        use egui::{epaint::Shape, RawInput};
        fn texts(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            let _ = file_menu(ui, Path::new("/a"), Path::new("/a/b.md"), &mut actions);
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        for needle in ["Open", "Open in New Window", "Rename…", "Delete…", "Copy Path", "Copy Relative Path"] {
            assert!(found.iter().any(|t| t == needle), "{needle} missing in {found:?}");
        }
        assert!(actions.is_empty(), "drawing the menu must not trigger anything");

        // Directory menu exposes Rename/Delete for child dirs, but never for the root.
        let mut dir_out = ctx.run_ui(RawInput::default(), |ui| {
            let _ = dir_menu(ui, Path::new("/a"), Path::new("/a/sub"), true, &mut actions);
        });
        dir_out.textures_delta.clear();
        let mut dir_found = Vec::new();
        dir_out.shapes.iter().for_each(|s| texts(&s.shape, &mut dir_found));
        for needle in [
            "New File",
            "New Folder",
            "Find in Folder…",
            "Open in Integrated Terminal",
            "Rename…",
            "Delete…",
            "Copy Path",
            "Copy Relative Path",
        ] {
            assert!(dir_found.iter().any(|t| t == needle), "{needle} missing in {dir_found:?}");
        }

        let mut root_out = ctx.run_ui(RawInput::default(), |ui| {
            let _ = dir_menu(ui, Path::new("/a"), Path::new("/a"), false, &mut actions);
        });
        root_out.textures_delta.clear();
        let mut root_found = Vec::new();
        root_out.shapes.iter().for_each(|s| texts(&s.shape, &mut root_found));
        assert!(!root_found.iter().any(|t| t == "Rename…" || t == "Delete…"), "{root_found:?}");
        assert!(root_found.iter().any(|t| t == "Copy Path"), "{root_found:?}");
    }

    fn settled_texts(tree: &mut FileTree, actions: &mut Actions) -> Vec<String> {
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 500.0))),
                    ..Default::default()
                },
                |ui| tree.show(ui, None, actions),
            );
            out.textures_delta.clear();
            if !tree.is_loading() || std::time::Instant::now() >= deadline {
                let mut found = Vec::new();
                fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
                    match shape {
                        egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                        egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                        _ => {}
                    }
                }
                out.shapes.iter().for_each(|s| collect(&s.shape, &mut found));
                return found;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn an_empty_folder_says_so_and_a_folder_with_files_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        let mut actions = Actions::new();
        let shown = settled_texts(&mut tree, &mut actions);
        assert!(shown.iter().any(|t| t == "This folder is empty."), "{shown:?}");
        std::fs::write(dir.path().join("a.md"), "x").unwrap();
        tree.refresh();
        let shown = settled_texts(&mut tree, &mut actions);
        assert!(!shown.iter().any(|t| t == "This folder is empty."));
        assert!(shown.iter().any(|t| t == "a.md"));
        let before = tree.collapse_gen;
        tree.collapse_all();
        assert_ne!(tree.collapse_gen, before);
    }

    #[test]
    fn unreadable_root_shows_honest_error_not_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let mut tree = FileTree::default();
        tree.set_root(missing);
        let mut actions = Actions::new();
        let shown = settled_texts(&mut tree, &mut actions);
        assert!(shown.iter().any(|t| t.starts_with("Cannot open folder:")), "{shown:?}");
        assert!(!shown.iter().any(|t| t == "This folder is empty."));
    }

    #[test]
    fn large_directory_renders_only_visible_rows() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..2000 {
            std::fs::write(dir.path().join(format!("file_{i:04}.txt")), "").unwrap();
        }
        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        let mut actions = Actions::new();
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let shapes;
        loop {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                    ..Default::default()
                },
                |ui| tree.show(ui, None, &mut actions),
            );
            out.textures_delta.clear();
            if !tree.is_loading() || std::time::Instant::now() >= deadline {
                // Run one more frame after loading settles.
                let mut out2 = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                        ..Default::default()
                    },
                    |ui| tree.show(ui, None, &mut actions),
                );
                out2.textures_delta.clear();
                shapes = out2.shapes.len();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(shapes > 0 && shapes < 200, "expected virtualized shapes for 2000 files, got {shapes}");
    }

    #[test]
    fn validate_entry_name_rejects_unsafe_names_and_accepts_normal_ones() {
        assert_eq!(validate_entry_name("notes.md"), Ok("notes.md"));
        assert_eq!(validate_entry_name("  lib.rs  "), Ok("lib.rs"));
        assert_eq!(validate_entry_name(".gitignore"), Ok(".gitignore"));
        assert_eq!(validate_entry_name("console.rs"), Ok("console.rs"));
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "a..b",
            "a/b",
            "a\\b",
            "bad\0name",
            "bad\nname",
            "bad\tname",
            "CON",
            "prn.txt",
            "AUX",
            "nul",
            "com1",
            "LPT9.rs",
        ] {
            assert!(validate_entry_name(bad).is_err(), "expected {bad:?} to be rejected");
        }
        let too_long = "a".repeat(256);
        assert!(validate_entry_name(&too_long).is_err());
    }

    #[test]
    fn submit_rename_renames_cleanly_and_rejects_duplicate_or_unsafe_names() {
        let dir = tempfile::tempdir().unwrap();
        let orig = dir.path().join("alpha.txt");
        let existing = dir.path().join("beta.txt");
        let sub = dir.path().join("sub");
        std::fs::write(&orig, "alpha").unwrap();
        std::fs::write(&existing, "beta").unwrap();
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("nested.rs"), "fn f() {}").unwrap();

        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        tree.entries_for(dir.path());
        tree.expanded.insert(sub.clone());

        // Clean file rename invalidates parent cache and leaves content intact.
        tree.start_rename(orig.clone());
        tree.rename.as_mut().unwrap().name = "gamma.txt".into();
        let parent = tree.submit_rename();
        let renamed = dir.path().join("gamma.txt");
        assert_eq!(parent.as_deref(), Some(dir.path()));
        assert!(tree.rename.is_none());
        assert!(!orig.exists());
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "alpha");
        assert!(!tree.cache.contains_key(dir.path()), "parent dir cache must be invalidated");

        // Directory rename updates expanded paths cleanly.
        tree.start_rename(sub.clone());
        tree.rename.as_mut().unwrap().name = "sub_renamed".into();
        assert_eq!(tree.submit_rename().as_deref(), Some(dir.path()));
        let sub_renamed = dir.path().join("sub_renamed");
        assert!(sub_renamed.join("nested.rs").is_file());
        assert!(tree.expanded.contains(&sub_renamed));
        assert!(!tree.expanded.contains(&sub));

        // Duplicate destination is refused without overwriting.
        tree.start_rename(renamed.clone());
        tree.rename.as_mut().unwrap().name = "beta.txt".into();
        assert!(tree.submit_rename().is_none());
        assert!(tree.rename.as_ref().and_then(|d| d.error.as_deref()).is_some());
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "alpha");
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "beta");

        // Unsafe traversal name (`../evil`) is refused.
        tree.rename.as_mut().unwrap().name = "../evil".into();
        assert!(tree.submit_rename().is_none());
        assert!(tree.rename.as_ref().and_then(|d| d.error.as_deref()).is_some());
        assert!(renamed.is_file());
        assert!(!dir.path().join("..").join("evil").exists());
    }

    #[test]
    fn submit_delete_deletes_file_refuses_root_and_refuses_non_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("remove_me.txt");
        let empty_dir = dir.path().join("empty_dir");
        let full_dir = dir.path().join("full_dir");
        std::fs::write(&file, "bye").unwrap();
        std::fs::create_dir(&empty_dir).unwrap();
        std::fs::create_dir(&full_dir).unwrap();
        std::fs::write(full_dir.join("keep.txt"), "stay").unwrap();

        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        tree.entries_for(dir.path());

        // Deleting a regular file removes it and invalidates parent cache.
        tree.start_delete(file.clone(), false);
        assert!(tree.confirm_delete.is_some());
        assert_eq!(tree.submit_delete().as_deref(), Some(dir.path()));
        assert!(!file.exists());
        assert!(tree.confirm_delete.is_none());
        assert!(!tree.cache.contains_key(dir.path()));

        // Deleting an empty folder succeeds cleanly.
        tree.start_delete(empty_dir.clone(), true);
        assert_eq!(tree.submit_delete().as_deref(), Some(dir.path()));
        assert!(!empty_dir.exists());

        // Refuses deleting the workspace root (both start_delete and direct submit_delete).
        tree.start_delete(dir.path().to_path_buf(), true);
        assert!(tree.confirm_delete.is_none(), "start_delete must refuse root");
        tree.confirm_delete = Some((dir.path().to_path_buf(), true, None));
        assert!(tree.submit_delete().is_none());
        assert!(dir.path().is_dir());
        assert!(tree.confirm_delete.as_ref().and_then(|(_, _, e)| e.as_deref()).is_some());

        // Refuses deleting a non-empty folder with an honest error and keeps contents intact.
        tree.start_delete(full_dir.clone(), true);
        assert!(tree.submit_delete().is_none());
        assert!(full_dir.join("keep.txt").is_file());
        let err = tree.confirm_delete.as_ref().and_then(|(_, _, e)| e.as_deref()).unwrap_or("");
        assert!(err.to_lowercase().contains("not empty"), "expected honest not-empty error, got {err:?}");
    }

    #[test]
    fn submit_create_creates_file_and_folder_atomically_and_rejects_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        let mut actions = Actions::new();

        tree.toggle_create(CreateKind::File, None);
        tree.create_input = "hello.txt".into();
        tree.submit_create(dir.path(), CreateKind::File, &mut actions);
        let file_path = dir.path().join("hello.txt");
        assert!(file_path.is_file());
        assert_eq!(actions, vec![Action::OpenPath(file_path.clone())]);
        assert!(tree.creating.is_none());

        // Duplicate file fails honestly without overwriting.
        tree.toggle_create(CreateKind::File, None);
        tree.create_input = "hello.txt".into();
        tree.submit_create(dir.path(), CreateKind::File, &mut actions);
        assert!(tree.create_error.is_some());
        assert_eq!(tree.creating, Some(CreateKind::File));

        // Folder creation and duplicate rejection.
        tree.toggle_create(CreateKind::Folder, None);
        tree.create_input = "subdir".into();
        tree.submit_create(dir.path(), CreateKind::Folder, &mut actions);
        assert!(dir.path().join("subdir").is_dir());
        assert!(tree.creating.is_none());

        tree.toggle_create(CreateKind::Folder, None);
        tree.create_input = "subdir".into();
        tree.submit_create(dir.path(), CreateKind::Folder, &mut actions);
        assert!(tree.create_error.is_some());
    }

    #[test]
    fn reveal_path_expands_ancestors_and_sets_one_shot_scroll() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("target.rs");
        std::fs::write(&file, "").unwrap();

        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        tree.reveal_path(Path::new("/outside/root/file.rs"));
        assert!(tree.expanded.is_empty());
        assert!(tree.scroll_to_path.is_none());

        tree.reveal_path(&file);
        assert!(tree.expanded.contains(&dir.path().join("a")));
        assert!(tree.expanded.contains(&nested));
        assert!(!tree.expanded.contains(&file));
        assert_eq!(tree.scroll_to_path.as_deref(), Some(file.as_path()));
    }

    #[test]
    fn compact_chain_collapses_single_child_dirs_and_respects_guards() {
        let dir_entry = |path: PathBuf, name: &str| Entry { name: name.to_owned(), path, is_dir: true };
        let file_entry = |path: PathBuf, name: &str| Entry { name: name.to_owned(), path, is_dir: false };

        let mut map: HashMap<PathBuf, Vec<Entry>> = HashMap::new();
        let d1 = PathBuf::from("/root/dir1");
        let d2 = PathBuf::from("/root/dir1/dir2");
        let d3 = PathBuf::from("/root/dir1/dir2/dir3");
        map.insert(d1.clone(), vec![dir_entry(d2.clone(), "dir2")]);
        map.insert(d2.clone(), vec![dir_entry(d3.clone(), "dir3")]);
        map.insert(d3.clone(), vec![file_entry(d3.join("a.rs"), "a.rs"), file_entry(d3.join("b.rs"), "b.rs")]);

        // Single-child directory chain collapses to leaf.
        let (leaf, label) = compact_chain(&d1, "dir1", None, |p| map.get(p).map(Vec::as_slice));
        assert_eq!(leaf, d3);
        assert_eq!(label, "dir1/dir2/dir3");

        // Multi-child directory is not compacted.
        let (leaf, label) = compact_chain(&d3, "dir3", None, |p| map.get(p).map(Vec::as_slice));
        assert_eq!(leaf, d3);
        assert_eq!(label, "dir3");

        // Directory with a single file child is not compacted.
        let single_file_dir = PathBuf::from("/root/only_file");
        map.insert(single_file_dir.clone(), vec![file_entry(single_file_dir.join("main.rs"), "main.rs")]);
        let (leaf, label) = compact_chain(&single_file_dir, "only_file", None, |p| map.get(p).map(Vec::as_slice));
        assert_eq!(leaf, single_file_dir);
        assert_eq!(label, "only_file");

        // Guard stops compaction when creating/renaming inside a directory in the chain.
        let (leaf, label) = compact_chain(&d1, "dir1", Some(d2.as_path()), |p| map.get(p).map(Vec::as_slice));
        assert_eq!(leaf, d1);
        assert_eq!(label, "dir1");

        // Max depth cap (MAX_COMPACT_DEPTH = 8) stops a 10-level chain at 8 segments.
        let mut deep_map: HashMap<PathBuf, Vec<Entry>> = HashMap::new();
        let mut cur = PathBuf::from("/deep/d1");
        let start = cur.clone();
        for i in 2..=10 {
            let name = format!("d{i}");
            let next = cur.join(&name);
            deep_map.insert(cur, vec![dir_entry(next.clone(), &name)]);
            cur = next;
        }
        let (leaf, label) = compact_chain(&start, "d1", None, |p| deep_map.get(p).map(Vec::as_slice));
        assert_eq!(label, "d1/d2/d3/d4/d5/d6/d7/d8");
        assert_eq!(leaf, PathBuf::from("/deep/d1/d2/d3/d4/d5/d6/d7/d8"));
    }

    #[test]
    fn compact_folders_render_collapsed_chain_and_expand_leaf() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = a.join("b");
        let c = b.join("c");
        std::fs::create_dir_all(&c).unwrap();
        let leaf_file = c.join("leaf.rs");
        std::fs::write(&leaf_file, "fn main() {}").unwrap();

        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        tree.entries_for(dir.path());
        tree.entries_for(&a);
        tree.entries_for(&b);
        tree.entries_for(&c);

        let ctx = egui::Context::default();
        tree.rebuild_flat(dir.path(), &ctx);
        assert_eq!(tree.flat_rows.len(), 1);
        match &tree.flat_rows[0] {
            FlatRow::Dir { path, name, depth, expanded } => {
                assert_eq!(path, &c);
                assert_eq!(name, "a/b/c");
                assert_eq!(*depth, 0);
                assert!(!expanded);
            }
            _ => panic!("expected compacted Dir row"),
        }

        // Expanding the leaf directory reveals its file child.
        tree.expanded.insert(c.clone());
        tree.rebuild_flat(dir.path(), &ctx);
        assert_eq!(tree.flat_rows.len(), 2);
        assert!(matches!(&tree.flat_rows[0], FlatRow::Dir { path, expanded: true, .. } if path == &c));
        assert!(matches!(&tree.flat_rows[1], FlatRow::File { path, depth: 1, .. } if path == &leaf_file));
    }

    #[test]
    fn filter_matching_matches_names_and_relative_paths_case_insensitively() {
        let root = Path::new("/proj");
        let file = Path::new("/proj/src/panels/file_tree.rs");
        assert!(entry_matches_filter(root, file, "file_tree.rs", ""));
        assert!(entry_matches_filter(root, file, "file_tree.rs", &normalize_filter("FILE_TREE")));
        assert!(entry_matches_filter(root, file, "file_tree.rs", &normalize_filter("panels/file")));
        assert!(entry_matches_filter(root, file, "file_tree.rs", &normalize_filter("panels\\file")));
        assert!(!entry_matches_filter(root, file, "file_tree.rs", &normalize_filter("settings")));
    }

    #[test]
    fn filter_shows_matching_ancestors_and_preserves_expanded_set() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let deep = src.join("deep");
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(&docs).unwrap();
        let target = deep.join("target.rs");
        let other = deep.join("other.rs");
        let readme = docs.join("readme.md");
        std::fs::write(&target, "").unwrap();
        std::fs::write(&other, "").unwrap();
        std::fs::write(&readme, "").unwrap();

        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        tree.entries_for(dir.path());
        tree.entries_for(&src);
        tree.entries_for(&deep);
        tree.entries_for(&docs);
        tree.expanded.insert(docs.clone());

        let ctx = egui::Context::default();
        tree.filter = "TARGET".into();
        tree.rebuild_flat(dir.path(), &ctx);

        // Matching ancestor `src/deep` is auto-expanded and only `target.rs` is shown.
        assert_eq!(tree.flat_rows.len(), 2);
        assert!(matches!(
            &tree.flat_rows[0],
            FlatRow::Dir { path, name, expanded: true, .. } if path == &deep && name == "src/deep"
        ));
        assert!(matches!(&tree.flat_rows[1], FlatRow::File { path, .. } if path == &target));

        // User's normal expanded set is untouched by filtering.
        assert_eq!(tree.expanded.len(), 1);
        assert!(tree.expanded.contains(&docs));

        // Clearing the filter restores the user's normal expanded state.
        tree.filter.clear();
        tree.rebuild_flat(dir.path(), &ctx);
        assert!(tree.flat_rows.iter().any(|r| matches!(r, FlatRow::File { path, .. } if path == &readme)));
        assert!(tree
            .flat_rows
            .iter()
            .any(|r| matches!(r, FlatRow::Dir { path, expanded: false, .. } if path == &deep)));
    }

    #[test]
    fn duplicate_rejects_destination_races_links_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src = root.join("original");
        std::fs::write(&src, "new").unwrap();
        let dest = duplicate_destination(&src).unwrap();
        std::fs::write(&dest, "existing").unwrap();
        assert!(copy_to_new_file(root, &src, &dest, &AtomicBool::new(false)).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"existing");
        let other = root.join("other");
        assert!(copy_to_new_file(root, &src, &other, &AtomicBool::new(true)).is_err());
        assert!(!other.exists());
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&src, &link).unwrap();
            assert!(copy_file(root, &link, &AtomicBool::new(false)).is_err());
            assert!(!root.join("link copy").exists());
        }
    }

    #[test]
    fn duplicate_respects_new_selection_and_cancels_on_folder_close() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        let src = dir.path().join("a");
        let other = dir.path().join("b");
        std::fs::write(&src, "a").unwrap();
        std::fs::write(&other, "b").unwrap();
        tree.duplicate_file(&src, &egui::Context::default());
        tree.selected = Some(other.clone());
        settled_texts(&mut tree, &mut Actions::new());
        assert_eq!(tree.selected, Some(other));
        tree.duplicate_file(&src, &egui::Context::default());
        tree.root = None;
        tree.refresh();
        assert!(tree.duplicate.as_ref().unwrap().cancel.load(Ordering::Relaxed));
    }

    #[cfg(unix)]
    #[test]
    fn dangling_duplicate_names_are_occupied_and_outside_parents_are_refused() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path();
        symlink("missing", root.join("notes copy.txt")).unwrap();
        assert_eq!(duplicate_destination(&root.join("notes.txt")), Some(root.join("notes copy 2.txt")));
        symlink(outside.path(), root.join("link")).unwrap();
        std::fs::write(outside.path().join("a"), "outside").unwrap();
        assert!(copy_file(root, &root.join("link/a"), &AtomicBool::new(false)).is_err());
        assert!(!outside.path().join("a copy").exists());
    }

    #[test]
    fn duplicate_file_creates_non_colliding_atomic_copy() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("notes.md");
        std::fs::write(&src, "hello").unwrap();
        let mut tree = FileTree::default();
        tree.set_root(dir.path().to_owned());
        tree.duplicate_file(&src, &egui::Context::default());
        settled_texts(&mut tree, &mut Actions::new());
        assert!(tree.duplicate_error.is_none());
        let copy1 = dir.path().join("notes copy.md");
        assert!(copy1.exists());
        assert_eq!(std::fs::read_to_string(&copy1).unwrap(), "hello");
        tree.duplicate_file(&src, &egui::Context::default());
        settled_texts(&mut tree, &mut Actions::new());
        assert!(tree.duplicate_error.is_none());
        let copy2 = dir.path().join("notes copy 2.md");
        assert!(copy2.exists());
        assert_eq!(std::fs::read_to_string(&copy2).unwrap(), "hello");
    }
}
