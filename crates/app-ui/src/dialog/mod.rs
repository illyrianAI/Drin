//! A unified file dialog drawn by egui across Windows, Linux, macOS, iOS, and Android:
//! open files, save as, pick a folder, or choose an extension package.
//! The state machine here is pure and unit-tested; `view` only draws it.

#[cfg(target_os = "android")]
pub(crate) mod android;
mod listing;
mod path_bar;
mod places;
mod view;

pub use listing::{Listing, MAX_ENTRIES};
pub use path_bar::{breadcrumbs, resolve_typed, validate_file_name};
pub use view::show;

use crate::i18n::tr;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

enum PostDirAction {
    None,
    SelectFile(PathBuf),
    SetSaveName(String),
}

type DirReadResult = (u64, PathBuf, Result<(Listing, Vec<(String, PathBuf)>, PostDirAction), String>);
type MetaReadResult = (PathBuf, Vec<(PathBuf, places::Meta)>);

struct DirJob {
    rx: Receiver<DirReadResult>,
}

struct MetaJob {
    rx: Receiver<MetaReadResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    OpenFiles,
    SaveFile,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pending,
    #[cfg(target_os = "android")]
    BrowseDevice,
    Cancelled,
    Chosen(Vec<PathBuf>),
}

pub struct FileDialog {
    pub mode: Mode,
    pub title: String,
    pub dir: PathBuf,
    pub listing: Listing,
    /// The file name field (save mode).
    pub name: String,
    pub selected: Vec<PathBuf>,
    pub show_hidden: bool,
    /// The path field.
    pub path_text: String,
    /// True while editing `path_text` directly instead of showing clickable breadcrumbs.
    pub editing_path: bool,
    /// One-shot flag to focus the path `TextEdit` upon entering edit mode.
    pub(super) focus_path_edit: bool,
    /// Quick filename filter within the current folder.
    pub filter: String,
    /// Keyboard-highlighted row index in the filtered listing.
    pub focused_row: Option<usize>,
    /// One-shot flag set when keyboard navigation moves `focused_row` so the view scrolls to it once.
    pub(super) scroll_to_focused: bool,
    /// True on the first frame so the primary text input receives focus automatically.
    pub just_opened: bool,
    pub message: Option<String>,
    /// The exact file version shown for confirmation. Carry it through publication.
    pub overwrite: Option<(PathBuf, Option<app_io::FileStamp>)>,
    /// Size and modified time of the rows drawn so far in this folder.
    pub(super) meta: HashMap<PathBuf, places::Meta>,
    /// Cached sidebar places so drawing does not stat the filesystem every frame.
    pub(super) places: Vec<(String, PathBuf)>,
    /// Allow only a single selected file in `Mode::OpenFiles`.
    pub single_select: bool,
    /// Optional lowercase file extension filter without leading dot (e.g. `"dpx"`).
    pub extension_filter: Option<String>,
    /// Whether `extension_filter` is currently enforced.
    pub extension_filter_active: bool,
    /// Optional custom label for the confirm button (e.g. `"Install"`).
    pub confirm_label: Option<String>,
    dir_gen: u64,
    dir_job: Option<DirJob>,
    meta_job: Option<MetaJob>,
    meta_pending: HashSet<PathBuf>,
}

impl FileDialog {
    /// Starts in `start` when it is a folder, else the platform's default location.
    pub fn new(mode: Mode, title: &str, start: Option<&Path>, file_name: &str) -> Self {
        let start =
            start.filter(|p| p.is_dir()).map(Path::to_owned).or_else(default_location).unwrap_or_else(fallback_root);
        let mut d = Self {
            mode,
            title: title.to_owned(),
            dir: start.clone(),
            listing: Listing::default(),
            name: file_name.to_owned(),
            selected: Vec::new(),
            show_hidden: false,
            path_text: String::new(),
            editing_path: false,
            focus_path_edit: false,
            filter: String::new(),
            focused_row: None,
            scroll_to_focused: false,
            just_opened: true,
            message: None,
            overwrite: None,
            meta: HashMap::new(),
            places: places::places(places::home_dir().as_deref(), Path::is_dir),
            single_select: false,
            extension_filter: None,
            extension_filter_active: false,
            confirm_label: None,
            dir_gen: 0,
            dir_job: None,
            meta_job: None,
            meta_pending: HashSet::new(),
        };
        d.go_to(start);
        d
    }

    pub fn with_single_select(mut self) -> Self {
        self.single_select = true;
        self
    }

    pub fn with_extension_filter(mut self, ext: &str) -> Self {
        let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if !clean.is_empty() {
            self.extension_filter = Some(clean);
            self.extension_filter_active = true;
        }
        self
    }

    pub fn with_confirm_label(mut self, label: impl Into<String>) -> Self {
        self.confirm_label = Some(label.into());
        self
    }

    fn apply_listing(&mut self, dir: PathBuf, listing: Listing, places: Vec<(String, PathBuf)>) {
        self.listing = listing;
        self.path_text = dir.display().to_string();
        self.editing_path = false;
        self.focus_path_edit = false;
        self.dir = dir;
        self.selected.clear();
        self.filter.clear();
        self.focused_row = None;
        self.scroll_to_focused = false;
        self.overwrite = None;
        self.meta.clear();
        self.meta_job = None;
        self.meta_pending.clear();
        self.places = places;
        self.message = self.listing.truncated.then(|| {
            tr("dialog.truncated", "Showing the first {max} entries.").replace("{max}", &MAX_ENTRIES.to_string())
        });
    }

    pub(super) fn is_loading(&self) -> bool {
        self.dir_job.is_some()
    }

    /// Polls any background directory listing or row-metadata jobs.
    pub(super) fn poll(&mut self) {
        if let Some(job) = &self.dir_job {
            match job.rx.try_recv() {
                Ok((gen_id, dir, Ok((listing, places, post)))) => {
                    self.dir_job = None;
                    if gen_id == self.dir_gen {
                        self.apply_listing(dir, listing, places);
                        match post {
                            PostDirAction::None => {}
                            PostDirAction::SelectFile(path) => self.selected = vec![path],
                            PostDirAction::SetSaveName(name) => self.name = name,
                        }
                    }
                }
                Ok((gen_id, _dir, Err(message))) => {
                    self.dir_job = None;
                    if gen_id == self.dir_gen {
                        self.message = Some(message);
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.dir_job = None;
                    self.message = Some(tr("dialog.read_failed", "Could not read folder.").into_owned());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(job) = &self.meta_job {
            match job.rx.try_recv() {
                Ok((dir, entries)) => {
                    self.meta_job = None;
                    if dir == self.dir {
                        for (path, m) in entries {
                            self.meta_pending.remove(&path);
                            self.meta.insert(path, m);
                        }
                    } else {
                        self.meta_pending.clear();
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.meta_job = None;
                    self.meta_pending.clear();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    /// Shows `dir` (resolved, so `..` and links are followed); an unreadable folder keeps the current one.
    pub fn go_to(&mut self, dir: PathBuf) -> bool {
        self.dir_gen = self.dir_gen.wrapping_add(1);
        self.dir_job = None;
        let dir = canonicalize_dir(dir);
        match Listing::read(&dir, self.show_hidden, self.mode == Mode::Folder) {
            Ok(listing) => {
                let places = places::places(places::home_dir().as_deref(), Path::is_dir);
                self.apply_listing(dir, listing, places);
                true
            }
            Err(e) => {
                self.message = Some(cannot_open_message(&dir, &e.to_string()));
                false
            }
        }
    }

    /// Starts reading `dir` on a background thread so UI frames never block on slow filesystems.
    pub(super) fn start_go_to(&mut self, dir: PathBuf, ctx: &egui::Context) {
        self.dir_gen = self.dir_gen.wrapping_add(1);
        let gen_id = self.dir_gen;
        let show_hidden = self.show_hidden;
        let dirs_only = self.mode == Mode::Folder;
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let dir_bg = dir.clone();
        match std::thread::Builder::new().name("drin-dialog-dir".into()).spawn(move || {
            let dir = canonicalize_dir(dir_bg);
            let res = Listing::read(&dir, show_hidden, dirs_only)
                .map_err(|e| cannot_open_message(&dir, &e.to_string()))
                .map(|listing| {
                    let places = places::places(places::home_dir().as_deref(), Path::is_dir);
                    (listing, places, PostDirAction::None)
                });
            let _ = tx.send((gen_id, dir, res));
            ctx.request_repaint();
        }) {
            Ok(_) => {
                self.dir_job = Some(DirJob { rx });
            }
            Err(_) => {
                self.go_to(dir);
            }
        }
    }

    /// Enter in the path field (async): resolves the path and reads the folder on a background thread.
    pub(super) fn submit_path_text_async(&mut self, ctx: &egui::Context) {
        self.dir_gen = self.dir_gen.wrapping_add(1);
        let gen_id = self.dir_gen;
        let base = self.dir.clone();
        let path_text = self.path_text.clone();
        let mode = self.mode;
        let show_hidden = self.show_hidden;
        let dirs_only = mode == Mode::Folder;
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().name("drin-dialog-dir".into()).spawn(move || {
            let target = resolve_typed(&base, &path_text);
            let (dir, res) = if target.is_dir() {
                let dir = canonicalize_dir(target);
                let res = Listing::read(&dir, show_hidden, dirs_only)
                    .map_err(|e| cannot_open_message(&dir, &e.to_string()))
                    .map(|listing| {
                        let places = places::places(places::home_dir().as_deref(), Path::is_dir);
                        (listing, places, PostDirAction::None)
                    });
                (dir, res)
            } else if let Some(parent) = target.parent().filter(|p| p.is_dir()) {
                match (mode, target.file_name()) {
                    (Mode::OpenFiles, Some(_)) if target.is_file() => {
                        let dir = canonicalize_dir(parent.to_owned());
                        let canonical = canonicalize_dir(target);
                        let res = Listing::read(&dir, show_hidden, dirs_only)
                            .map_err(|e| cannot_open_message(&dir, &e.to_string()))
                            .map(|listing| {
                                let places = places::places(places::home_dir().as_deref(), Path::is_dir);
                                (listing, places, PostDirAction::SelectFile(canonical))
                            });
                        (dir, res)
                    }
                    (Mode::SaveFile, Some(name)) => {
                        let name = name.to_string_lossy().into_owned();
                        let dir = canonicalize_dir(parent.to_owned());
                        let res = Listing::read(&dir, show_hidden, dirs_only)
                            .map_err(|e| cannot_open_message(&dir, &e.to_string()))
                            .map(|listing| {
                                let places = places::places(places::home_dir().as_deref(), Path::is_dir);
                                (listing, places, PostDirAction::SetSaveName(name))
                            });
                        (dir, res)
                    }
                    _ => (target.clone(), Err(not_available_message(&target))),
                }
            } else {
                (target.clone(), Err(not_found_message(&target)))
            };
            let _ = tx.send((gen_id, dir, res));
            ctx.request_repaint();
        }) {
            Ok(_) => self.dir_job = Some(DirJob { rx }),
            Err(_) => self.submit_path_text(),
        }
    }

    pub(super) fn start_go_up(&mut self, ctx: &egui::Context) {
        if let Some(parent) = self.dir.parent() {
            self.start_go_to(parent.to_owned(), ctx);
        }
    }

    pub(super) fn set_show_hidden_async(&mut self, on: bool, ctx: &egui::Context) {
        if self.show_hidden != on {
            self.show_hidden = on;
            self.start_go_to(self.dir.clone(), ctx);
        }
    }

    /// Queues a bounded background metadata batch for visible rows that have not been stat'd yet.
    pub(super) fn request_meta(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        if self.meta_job.is_some() || paths.is_empty() {
            return;
        }
        let batch: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !self.meta.contains_key(p) && !self.meta_pending.contains(p))
            .take(64)
            .collect();
        if batch.is_empty() {
            return;
        }
        for p in &batch {
            self.meta_pending.insert(p.clone());
        }
        let dir = self.dir.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().name("drin-dialog-meta".into()).spawn(move || {
            let out: Vec<(PathBuf, places::Meta)> = batch
                .into_iter()
                .map(|p| {
                    let m = places::read_meta(&p);
                    (p, m)
                })
                .collect();
            let _ = tx.send((dir, out));
            ctx.request_repaint();
        }) {
            Ok(_) => self.meta_job = Some(MetaJob { rx }),
            Err(_) => self.meta_pending.clear(),
        }
    }

    #[cfg(test)]
    pub fn go_up(&mut self) {
        if let Some(parent) = self.dir.parent() {
            self.go_to(parent.to_owned());
        }
    }

    #[cfg(test)]
    pub fn set_show_hidden(&mut self, on: bool) {
        if self.show_hidden != on {
            self.show_hidden = on;
            self.go_to(self.dir.clone());
        }
    }

    /// A click on a file: toggles it when opening (or replaces selection in single-select), copies its name when saving.
    pub fn click_file(&mut self, path: &Path) {
        self.overwrite = None;
        self.message = None;
        match self.mode {
            Mode::OpenFiles if self.single_select => {
                self.selected = vec![path.to_owned()];
            }
            Mode::OpenFiles => match self.selected.iter().position(|p| p == path) {
                Some(i) => {
                    self.selected.remove(i);
                }
                None => self.selected.push(path.to_owned()),
            },
            Mode::SaveFile => {
                self.name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            }
            Mode::Folder => {}
        }
    }

    /// Enter in the path field: a folder is entered, a file is selected (open) or chosen as the target (save).
    pub fn submit_path_text(&mut self) {
        let target = resolve_typed(&self.dir, &self.path_text);
        if target.is_dir() {
            self.go_to(target);
        } else if let Some(parent) = target.parent().filter(|p| p.is_dir()) {
            match (self.mode, target.file_name()) {
                (Mode::OpenFiles, Some(_)) if target.is_file() => {
                    let parent = parent.to_owned();
                    let canonical = canonicalize_dir(target);
                    if self.go_to(parent) {
                        self.selected = vec![canonical];
                    }
                }
                (Mode::SaveFile, Some(name)) => {
                    let name = name.to_string_lossy().into_owned();
                    if self.go_to(parent.to_owned()) {
                        self.name = name;
                    }
                }
                _ => self.message = Some(not_available_message(&target)),
            }
        } else {
            self.message = Some(not_found_message(&target));
        }
    }

    /// Entries matching the current quick filename filter (case-insensitive substring) and optional extension filter.
    pub fn visible_indices(&self) -> Vec<usize> {
        let needle = self.filter.trim().to_lowercase();
        let ext = self.extension_filter_active.then_some(self.extension_filter.as_deref()).flatten();
        self.listing
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                (e.is_dir || self.mode != Mode::Folder)
                    && (needle.is_empty() || e.name.to_lowercase().contains(&needle))
                    && (e.is_dir
                        || ext.is_none_or(|wanted| {
                            e.path.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(wanted))
                        }))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Moves keyboard highlight up or down in the filtered list.
    pub fn step_focus(&mut self, delta: isize) {
        let count = self.visible_indices().len();
        if count == 0 {
            self.focused_row = None;
            self.scroll_to_focused = false;
            return;
        }
        let next = match self.focused_row {
            None => {
                if delta >= 0 {
                    0
                } else {
                    count - 1
                }
            }
            Some(cur) => cur.saturating_add_signed(delta).min(count - 1),
        };
        self.focused_row = Some(next);
        self.scroll_to_focused = true;
    }

    /// Activates the currently keyboard-focused row (enters a folder or selects/opens a file).
    #[cfg(test)]
    pub fn activate_focused(&mut self) -> Outcome {
        let indices = self.visible_indices();
        let Some(entry_idx) = self.focused_row.and_then(|r| indices.get(r).copied()) else {
            return Outcome::Pending;
        };
        let Some(entry) = self.listing.entries.get(entry_idx).cloned() else {
            return Outcome::Pending;
        };
        if entry.is_dir {
            self.go_to(entry.path);
            Outcome::Pending
        } else if self.mode == Mode::OpenFiles && self.selected.is_empty() {
            self.selected = vec![entry.path];
            self.confirm()
        } else {
            self.click_file(&entry.path);
            Outcome::Pending
        }
    }

    pub(super) fn activate_focused_async(&mut self, ctx: &egui::Context) -> Outcome {
        let indices = self.visible_indices();
        let Some(entry_idx) = self.focused_row.and_then(|r| indices.get(r).copied()) else {
            return Outcome::Pending;
        };
        let Some(entry) = self.listing.entries.get(entry_idx).cloned() else {
            return Outcome::Pending;
        };
        if entry.is_dir {
            self.start_go_to(entry.path, ctx);
            Outcome::Pending
        } else if self.mode == Mode::OpenFiles && self.selected.is_empty() {
            self.selected = vec![entry.path];
            self.confirm()
        } else {
            self.click_file(&entry.path);
            Outcome::Pending
        }
    }

    /// The OK button. Saving over an existing file needs a second confirmation.
    pub fn confirm(&mut self) -> Outcome {
        match self.mode {
            Mode::OpenFiles if self.selected.is_empty() => {
                self.message = Some(tr("dialog.select_one", "Select at least one file.").into_owned());
                Outcome::Pending
            }
            Mode::OpenFiles => Outcome::Chosen(std::mem::take(&mut self.selected)),
            Mode::Folder => Outcome::Chosen(vec![self.dir.clone()]),
            Mode::SaveFile => self.confirm_save(),
        }
    }

    fn confirm_save(&mut self) -> Outcome {
        let name = match validate_file_name(&self.name) {
            Ok(name) => name.to_owned(),
            Err(e) => {
                self.message = Some(e.message().into_owned());
                return Outcome::Pending;
            }
        };
        let target = self.dir.join(name);
        let meta = target.metadata().ok();
        if meta.as_ref().is_some_and(|m| m.is_dir()) {
            self.message = Some(tr("dialog.name_is_folder", "That name is a folder.").into_owned());
            return Outcome::Pending;
        }
        let stamp = meta.as_ref().and_then(app_io::FileStamp::from_metadata);
        let exists = meta.is_some() || target.symlink_metadata().is_ok();
        if let Some((previous, old)) = &self.overwrite {
            if previous == &target {
                if exists && *old == stamp {
                    return Outcome::Chosen(vec![target]);
                }
                self.message = Some(
                    tr("save.destination_changed", "The file changed on disk. Check it before saving again.")
                        .into_owned(),
                );
                self.overwrite = exists.then_some((target, stamp));
                return Outcome::Pending;
            }
        }
        self.overwrite = None;
        if exists {
            self.overwrite = Some((target, stamp));
            return Outcome::Pending;
        }
        Outcome::Chosen(vec![target])
    }
}

fn cannot_open_message(dir: &Path, error: &str) -> String {
    tr("dialog.cannot_open", "Cannot open {path}: {error}")
        .replace("{path}", &dir.display().to_string())
        .replace("{error}", error)
}

fn not_available_message(target: &Path) -> String {
    tr("dialog.not_available", "{path} is not available here.").replace("{path}", &target.display().to_string())
}

fn not_found_message(target: &Path) -> String {
    tr("dialog.not_found", "{path} does not exist.").replace("{path}", &target.display().to_string())
}

fn canonicalize_dir(dir: PathBuf) -> PathBuf {
    let resolved = std::fs::canonicalize(&dir).unwrap_or(dir);
    #[cfg(windows)]
    {
        let raw = resolved.as_os_str().to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    resolved
}

fn fallback_root() -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from("C:\\");
    #[cfg(not(windows))]
    PathBuf::from("/")
}

fn default_location() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    return app_io::paths::android_documents_dir().ok();
    #[cfg(not(target_os = "android"))]
    std::env::current_dir().ok()
}

#[cfg(test)]
mod tests;
