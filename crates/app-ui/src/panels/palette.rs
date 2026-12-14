//! Command palette: fuzzy-ish filter over the command table.

use crate::{
    actions::{Action, Actions},
    commands::{self, Command},
    theme,
};
use egui::{Align2, Context, Key, KeyboardShortcut, Modifiers, Sense, TextEdit, Vec2};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
};

const MAX_QUICK_OPEN_FILES: usize = 5000;
const MAX_RECENT_COMMANDS: usize = 12;

/// One row: a built-in command, or one contributed by an extension.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: Cow<'static, str>,
    pub category: Cow<'static, str>,
    pub shortcut: Option<KeyboardShortcut>,
    pub command: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PaletteMode {
    #[default]
    Commands,
    Files,
    Symbols,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveMode {
    Commands,
    Files,
    Symbols,
    GoToLine,
    Views,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HelpRow {
    prefix_label: &'static str,
    description: &'static str,
    replacement: &'static str,
    target_mode: Option<PaletteMode>,
}

const HELP_ROWS: &[HelpRow] = &[
    HelpRow {
        prefix_label: ">",
        description: "Show and Run Commands",
        replacement: ">",
        target_mode: Some(PaletteMode::Commands),
    },
    HelpRow {
        prefix_label: "@",
        description: "Go to Symbol in Editor",
        replacement: "@",
        target_mode: Some(PaletteMode::Symbols),
    },
    HelpRow { prefix_label: ":", description: "Go to Line[:Column]", replacement: ":", target_mode: None },
    HelpRow {
        prefix_label: "(type file name)",
        description: "Quick Open File (supports :line[:col])",
        replacement: "",
        target_mode: Some(PaletteMode::Files),
    },
    HelpRow { prefix_label: "view ", description: "Open View / Panel", replacement: "view ", target_mode: None },
];

fn matching_help(query: &str) -> Vec<&'static HelpRow> {
    let q = query.trim();
    if q.is_empty() {
        return HELP_ROWS.iter().collect();
    }
    HELP_ROWS
        .iter()
        .filter(|r| fuzzy_score(r.description, q).is_some() || fuzzy_score(r.prefix_label, q).is_some())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileChoice {
    OpenTab { title: String, index: usize },
    WorkspaceFile { rel: String, path: PathBuf },
}

fn resolve_mode(base: PaletteMode, query: &str) -> (ActiveMode, &str) {
    if let Some(rest) = query.strip_prefix('?') {
        (ActiveMode::Help, rest.trim())
    } else if let Some(rest) = query.strip_prefix('>') {
        (ActiveMode::Commands, rest.trim())
    } else if let Some(rest) = query.strip_prefix('@') {
        (ActiveMode::Symbols, rest.trim())
    } else if let Some(rest) = query.strip_prefix(':') {
        (ActiveMode::GoToLine, rest.trim())
    } else if let Some(rest) = query.strip_prefix("view ") {
        (ActiveMode::Views, rest.trim())
    } else if query.trim() == "view" {
        (ActiveMode::Views, "")
    } else {
        let mode = match base {
            PaletteMode::Commands => ActiveMode::Commands,
            PaletteMode::Files => ActiveMode::Files,
            PaletteMode::Symbols => ActiveMode::Symbols,
        };
        (mode, query.trim())
    }
}

#[cfg(test)]
fn parse_line_number(query: &str) -> Option<usize> {
    parse_line_col(query).and_then(|(l, c)| c.is_none().then_some(l))
}

fn parse_line_col(query: &str) -> Option<(usize, Option<usize>)> {
    let q = query.trim();
    if let Some((l, c)) = q.split_once(':') {
        let line = l.trim().parse::<usize>().ok().filter(|&n| n >= 1)?;
        let col = if c.trim().is_empty() { None } else { Some(c.trim().parse::<usize>().ok().filter(|&n| n >= 1)?) };
        Some((line, col))
    } else {
        let line = q.parse::<usize>().ok().filter(|&n| n >= 1)?;
        Some((line, None))
    }
}

/// Splits a Quick Open query like `src/main.rs:42:10` into `("src/main.rs", Some((42, Some(10))))`.
fn split_file_line_col(query: &str) -> (&str, Option<(usize, Option<usize>)>) {
    let q = query.trim();
    if let Some(colon) = q.rfind(':') {
        let tail = &q[colon + 1..];
        if let Ok(n) = tail.parse::<usize>() {
            if n >= 1 {
                let before = &q[..colon];
                if let Some(prev_colon) = before.rfind(':') {
                    if let Ok(line) = before[prev_colon + 1..].parse::<usize>() {
                        if line >= 1 && !before[..prev_colon].is_empty() {
                            return (&before[..prev_colon], Some((line, Some(n))));
                        }
                    }
                }
                if !before.is_empty() {
                    return (before, Some((n, None)));
                }
            }
        }
    }
    (q, None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ViewChoice {
    id: Cow<'static, str>,
    label: String,
    category: &'static str,
}

fn matching_views(query: &str) -> Vec<ViewChoice> {
    #[allow(unused_mut)]
    let mut all: Vec<ViewChoice> = vec![
        ViewChoice { id: Cow::Borrowed("files"), label: "Explorer".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("search"), label: "Search".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("source-control"), label: "Source Control".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("outline"), label: "Outline".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("extensions"), label: "Extensions".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("problems"), label: "Problems".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("terminal"), label: "Terminal".into(), category: "View" },
        ViewChoice { id: Cow::Borrowed("output"), label: "Extension Output".into(), category: "View" },
    ];
    #[cfg(feature = "plugins")]
    for v in crate::ext::views().iter() {
        all.push(ViewChoice {
            id: Cow::Owned(crate::window::ext_views::dock_id(v)),
            label: v.title.clone(),
            category: "Extension View",
        });
    }
    let q = query.trim();
    if q.is_empty() {
        return all;
    }
    let mut scored: Vec<(i32, ViewChoice)> = all
        .into_iter()
        .filter_map(|v| fuzzy_score(&v.label, q).or_else(|| fuzzy_score(&v.id, q)).map(|s| (s, v)))
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.into_iter().map(|(_, v)| v).collect()
}

fn matching_symbols<'a>(outline: &'a [super::outline::OutlineRow], query: &str) -> Vec<&'a super::outline::OutlineRow> {
    let q = query.trim();
    if q.is_empty() {
        return outline.iter().collect();
    }
    let mut scored: Vec<(i32, &'a super::outline::OutlineRow)> =
        outline.iter().filter_map(|row| fuzzy_score(&row.title, q).map(|s| (s, row))).collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.into_iter().map(|(_, r)| r).collect()
}

fn build_file_choices(
    open_tabs: &[(String, usize)],
    workspace_files: &[(String, PathBuf)],
    query: &str,
) -> Vec<FileChoice> {
    let q = query.trim();
    let mut out = Vec::with_capacity(open_tabs.len() + workspace_files.len());
    if q.is_empty() {
        for (title, idx) in open_tabs {
            out.push(FileChoice::OpenTab { title: title.clone(), index: *idx });
        }
    } else {
        let mut scored_tabs: Vec<(i32, &str, usize)> = open_tabs
            .iter()
            .filter_map(|(title, idx)| fuzzy_score(title, q).map(|s| (s, title.as_str(), *idx)))
            .collect();
        scored_tabs.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_, title, idx) in scored_tabs {
            out.push(FileChoice::OpenTab { title: title.to_owned(), index: idx });
        }
    }
    for (rel, path) in workspace_files {
        out.push(FileChoice::WorkspaceFile { rel: rel.clone(), path: path.clone() });
    }
    out
}

struct FileListJob {
    cancelled: Arc<AtomicBool>,
    rx: Receiver<Vec<(String, PathBuf)>>,
}

impl Drop for FileListJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

type CmdCacheKey = (String, Option<String>, (u64, u64), Option<(Vec<String>, Vec<String>)>, u64, u64);

#[derive(Default)]
pub struct PaletteState {
    pub open: bool,
    mode: PaletteMode,
    query: String,
    selected: usize,
    just_opened: bool,
    /// Most-recently-used command labels (most recent first, capped at `MAX_RECENT_COMMANDS`).
    recent_commands: Vec<String>,
    recent_gen: u64,
    /// Relative display path + full path for Quick Open mode (cleared when closed).
    files: Vec<(String, PathBuf)>,
    files_gen: u64,
    file_job: Option<FileListJob>,
    cached_files_key: Option<(String, u64)>,
    cached_files: Vec<(String, PathBuf)>,
    cached_cmds_key: Option<CmdCacheKey>,
    cached_cmds: Vec<Item>,
    pending_rebind: Option<Command>,
}

impl PaletteState {
    pub(crate) fn needs_tabs(&self) -> bool {
        self.open && matches!(resolve_mode(self.mode, &self.query).0, ActiveMode::Files)
    }
    pub(crate) fn needs_symbols(&self) -> bool {
        self.open && matches!(resolve_mode(self.mode, &self.query).0, ActiveMode::Symbols)
    }
    fn clear_files(&mut self) {
        if self.files.len() > 256 {
            memtrim::after_work(512 * 1024);
        }
        self.files.clear();
        if self.files.capacity() > 64 {
            self.files.shrink_to_fit();
        }
        self.files_gen = self.files_gen.wrapping_add(1);
        self.cached_files_key = None;
        self.cached_files.clear();
        if self.cached_files.capacity() > 64 {
            self.cached_files.shrink_to_fit();
        }
        self.cancel_file_job();
    }

    fn clear_cmds_cache(&mut self) {
        self.cached_cmds_key = None;
        self.cached_cmds.clear();
    }

    fn cancel_file_job(&mut self) {
        self.file_job = None;
    }

    fn record_recent(&mut self, label: &str) {
        self.recent_commands.retain(|r| r != label);
        self.recent_commands.insert(0, label.to_owned());
        self.recent_commands.truncate(MAX_RECENT_COMMANDS);
        self.recent_gen = self.recent_gen.wrapping_add(1);
    }

    fn recent_rank(&self, label: &str) -> Option<usize> {
        self.recent_commands.iter().position(|r| r == label)
    }

    fn is_recent(&self, label: &str) -> bool {
        self.recent_rank(label).is_some()
    }

    fn apply_help_choice(&mut self, row: &HelpRow) {
        self.query = row.replacement.to_owned();
        if let Some(mode) = row.target_mode {
            self.mode = mode;
        }
        self.selected = 0;
        self.just_opened = true;
        self.clear_cmds_cache();
    }

    pub fn open(&mut self) {
        self.open = true;
        self.mode = PaletteMode::Commands;
        self.selected = 0;
        self.just_opened = true;
        self.clear_files();
        self.clear_cmds_cache();
    }

    /// Opens with `query` already typed (e.g. "snippet: ").
    pub fn open_with(&mut self, query: &str) {
        self.open = true;
        self.mode = PaletteMode::Commands;
        self.query = query.to_owned();
        self.selected = 0;
        self.just_opened = true;
        self.clear_files();
        self.clear_cmds_cache();
    }

    /// Opens Go to Symbol mode with `@` pre-filled.
    pub fn open_symbols(&mut self) {
        self.open = true;
        self.just_opened = true;
        self.mode = PaletteMode::Symbols;
        self.query = "@".to_owned();
        self.selected = 0;
        self.clear_files();
        self.clear_cmds_cache();
    }

    /// Opens Quick Open File mode over the workspace folder `root` on a background thread.
    pub fn open_files(&mut self, root: &Path, show_hidden: bool, ctx: Option<&Context>) {
        self.clear_files();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancelled);
        let root = root.to_path_buf();
        let ctx = ctx.cloned();
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("drin-quick-open".into())
            .spawn(move || {
                if cancel_bg.load(Ordering::Relaxed) {
                    return;
                }
                let files = workspace::list_files_recursive(&root, show_hidden, MAX_QUICK_OPEN_FILES)
                    .into_iter()
                    .map(|p| {
                        let rel = p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().into_owned();
                        (rel, p)
                    })
                    .collect();
                if cancel_bg.load(Ordering::Relaxed) {
                    return;
                }
                let _ = tx.send(files);
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            })
            .is_ok()
        {
            self.file_job = Some(FileListJob { cancelled, rx });
        }
        self.open = true;
        self.mode = PaletteMode::Files;
        self.query.clear();
        self.selected = 0;
        self.just_opened = true;
    }

    pub fn poll_file_job(&mut self) {
        let Some(job) = &self.file_job else {
            return;
        };
        match job.rx.try_recv() {
            Ok(files) => {
                self.files = files;
                self.files_gen = self.files_gen.wrapping_add(1);
                self.cached_files_key = None;
                self.file_job = None;
            }
            Err(TryRecvError::Disconnected) => self.file_job = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    pub fn is_loading_files(&self) -> bool {
        self.file_job.is_some()
    }

    /// The text currently in the palette search box (preserved across dismisses so the top bar can show it).
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Takes a built-in command whose keybinding gear was clicked in the palette.
    pub fn take_pending_rebind(&mut self) -> Option<Command> {
        self.pending_rebind.take()
    }

    /// Matching workspace files for Quick Open mode, ranked by fuzzy filename/path relevance.
    pub fn matching_files(&self) -> Vec<&(String, PathBuf)> {
        let q = self.query.trim();
        if q.is_empty() {
            return self.files.iter().take(200).collect();
        }
        let mut scored: Vec<(i32, &(String, PathBuf))> = self
            .files
            .iter()
            .filter_map(|entry| {
                let path_score = fuzzy_score(&entry.0, q)?;
                let name = Path::new(&entry.0).file_name().and_then(|n| n.to_str()).unwrap_or(&entry.0);
                let bonus = fuzzy_score(name, q).map_or(0, |s| s + 40);
                let len_penalty = (entry.0.len().min(120) as i32) / 4;
                Some((path_score + bonus - len_penalty, entry))
            })
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored.into_iter().take(200).map(|(_, e)| e).collect()
    }

    /// Matching rows; `file_ext` limits snippets to those for the current file.
    pub fn matching(&self, file_ext: Option<&str>) -> Vec<Item> {
        let q = self.query.strip_prefix('>').unwrap_or(&self.query).trim();
        let score = |label: &str| if q.is_empty() { Some(0) } else { fuzzy_score(label, q) };
        let builtin = commands::ALL.iter().filter_map(|i| {
            let label = crate::i18n::command_label(i.command, i.label);
            let s = if crate::i18n::is_english() {
                score(label.as_ref())
            } else {
                match (score(label.as_ref()), score(i.label)) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                }
            }?;
            Some((
                s,
                Item { label, category: crate::i18n::menu_label(i.menu), shortcut: i.shortcut, command: i.command },
            ))
        });
        let table = crate::ext::table();
        let contributed = table.iter().filter_map(|c| {
            score(&c.label).map(|s| {
                (
                    s,
                    Item {
                        label: Cow::Owned(c.label.clone()),
                        category: Cow::Borrowed("Extension"),
                        shortcut: c.shortcut,
                        command: Command::Extension(c.handle),
                    },
                )
            })
        });
        let mut items: Vec<(i32, Item)> = builtin.chain(contributed).collect();
        #[cfg(feature = "plugins")]
        for s in crate::ext::snippets().iter().filter(|s| s.applies_to(file_ext)) {
            let label = format!("Snippet: {} ({}) [{}]", s.title, s.prefix, s.extension_name);
            if let Some(sc) = score(&label) {
                items.push((
                    sc,
                    Item {
                        label: Cow::Owned(label),
                        category: Cow::Borrowed("Snippet"),
                        shortcut: None,
                        command: Command::Snippet(s.handle),
                    },
                ));
            }
        }
        #[cfg(not(feature = "plugins"))]
        let _ = file_ext;
        if q.is_empty() {
            items.sort_by_key(|(_, item)| self.recent_rank(item.label.as_ref()).unwrap_or(usize::MAX));
        } else {
            for (sc, item) in &mut items {
                if let Some(rank) = self.recent_rank(item.label.as_ref()) {
                    *sc += (MAX_RECENT_COMMANDS.saturating_sub(rank)) as i32;
                }
            }
            items.sort_by_key(|a| std::cmp::Reverse(a.0));
        }
        items.into_iter().map(|(_, item)| item).collect()
    }

    fn refresh_files_cache(&mut self) {
        let key = (self.query.trim().to_owned(), self.files_gen);
        if self.cached_files_key.as_ref() != Some(&key) {
            if self.cached_files_key.as_ref().is_some_and(|(prev_q, _)| prev_q != &key.0) {
                self.selected = 0;
            }
            self.cached_files = self.matching_files().into_iter().cloned().collect();
            self.cached_files_key = Some(key);
        }
    }

    fn refresh_cmds_cache(&mut self, file_ext: Option<&str>, settings: Option<&app_io::Settings>) {
        let key: CmdCacheKey = (
            self.query.strip_prefix('>').unwrap_or(&self.query).trim().to_owned(),
            file_ext.map(str::to_owned),
            crate::ext::runtime_key(),
            settings.map(|s| (s.enabled_builtins.clone(), s.disabled_builtins.clone())),
            crate::i18n::locale_generation(),
            self.recent_gen,
        );
        if self.cached_cmds_key.as_ref() != Some(&key) {
            if self.cached_cmds_key.as_ref().is_some_and(|prev| prev.0 != key.0) {
                self.selected = 0;
            }
            let mut items = self.matching(file_ext);
            if let Some(s) = settings {
                items.retain(|i| crate::builtins::command_enabled(i.command, s));
            }
            self.cached_cmds = items;
            self.cached_cmds_key = Some(key);
        }
    }
}

const DP_CELL_LIMIT: usize = 8192;
const NEG_INF: i32 = i32::MIN / 4;

#[derive(Clone, Copy)]
struct CandChar {
    lower: char,
    byte_start: usize,
    byte_end: usize,
    pos_bonus: i32,
}

fn prepare_candidate(haystack: &str) -> Vec<CandChar> {
    let mut out = Vec::with_capacity(haystack.len());
    let mut prev_orig: Option<char> = None;
    for (byte_start, orig) in haystack.char_indices() {
        let byte_end = byte_start + orig.len_utf8();
        let bonus = match prev_orig {
            None => 25,
            Some(' ' | '_' | '-' | '/' | '\\' | '.' | ':') => 20,
            Some(prev) if prev.is_lowercase() && orig.is_uppercase() => 16,
            Some(_) => 0,
        };
        for (idx, lower) in orig.to_lowercase().enumerate() {
            out.push(CandChar { lower, byte_start, byte_end, pos_bonus: if idx == 0 { bonus } else { 0 } });
        }
        prev_orig = Some(orig);
    }
    out
}

fn match_token(
    cand: &[CandChar],
    tok: &[char],
    mut out_ranges: Option<&mut Vec<std::ops::Range<usize>>>,
) -> Option<i32> {
    let m = tok.len();
    let n = cand.len();
    let &first_tc = tok.first()?;
    if m > n {
        return None;
    }

    // Fast O(n) subsequence check: rejects non-matches with zero allocations.
    let mut greedy_first = 0usize;
    let mut ti = 0usize;
    for (ci, c) in cand.iter().enumerate() {
        if tok.get(ti) == Some(&c.lower) {
            if ti == 0 {
                greedy_first = ci;
            }
            ti += 1;
            if ti == m {
                break;
            }
        }
    }
    if ti < m {
        return None;
    }

    // Prefer the highest-scoring contiguous substring match (earliest on tie).
    let mut best_contig: Option<(i32, usize)> = None;
    let last_start = n - m;
    for start in greedy_first..=last_start {
        let Some(window) = cand.get(start..start + m) else { continue };
        if window.first().is_none_or(|c| c.lower != first_tc) {
            continue;
        }
        if window.iter().zip(tok.iter()).all(|(c, &tc)| c.lower == tc) {
            let mut score = 0i32;
            for (k, c) in window.iter().enumerate() {
                score = score.saturating_add(10 + c.pos_bonus);
                if k > 0 {
                    score = score.saturating_add(15);
                }
            }
            if best_contig.is_none_or(|(best_score, _)| score > best_score) {
                best_contig = Some((score, start));
            }
        }
    }
    if let Some((score, start)) = best_contig {
        if let Some(ranges) = out_ranges {
            if let Some(window) = cand.get(start..start + m) {
                for c in window {
                    ranges.push(c.byte_start..c.byte_end);
                }
            }
        }
        return Some(score);
    }

    // Bound DP cost on adversarial inputs by falling back to a greedy subsequence scan.
    if m.saturating_mul(n) > DP_CELL_LIMIT {
        let mut score = 0i32;
        let mut prev_pos: Option<usize> = None;
        let mut ci = greedy_first;
        for &tc in tok {
            let mut found = None;
            while let Some(c) = cand.get(ci) {
                if c.lower == tc {
                    found = Some((ci, *c));
                    ci += 1;
                    break;
                }
                ci += 1;
            }
            let (pos, c) = found?;
            score = score.saturating_add(10 + c.pos_bonus);
            if prev_pos.is_some_and(|p| p + 1 == pos) {
                score = score.saturating_add(15);
            }
            prev_pos = Some(pos);
            if let Some(ranges) = &mut out_ranges {
                ranges.push(c.byte_start..c.byte_end);
            }
        }
        return Some(score);
    }

    // Optimal-scoring subsequence via bounded DP using the same bonus weights.
    let collect = out_ranges.is_some();
    let mut prev_match = vec![NEG_INF; n];
    let mut curr_match = vec![NEG_INF; n];
    let mut prev_best_score = vec![NEG_INF; n];
    let mut prev_best_idx = vec![0usize; n];
    let mut back = if collect { vec![usize::MAX; m * n] } else { Vec::new() };

    for (slot, c) in prev_match.iter_mut().zip(cand.iter()) {
        if c.lower == first_tc {
            *slot = 10 + c.pos_bonus;
        }
    }

    for (j, &tc) in tok.iter().enumerate().skip(1) {
        let mut best_s = NEG_INF;
        let mut best_k = 0usize;
        for ((i, &score), (bs, bk)) in
            prev_match.iter().enumerate().zip(prev_best_score.iter_mut().zip(prev_best_idx.iter_mut()))
        {
            if score > best_s {
                best_s = score;
                best_k = i;
            }
            *bs = best_s;
            *bk = best_k;
        }

        curr_match.fill(NEG_INF);
        for (i, (slot, c)) in curr_match.iter_mut().zip(cand.iter()).enumerate().skip(j) {
            if c.lower != tc {
                continue;
            }
            let non_consec = prev_best_score.get(i - 1).copied().unwrap_or(NEG_INF);
            let consec_prev = prev_match.get(i - 1).copied().unwrap_or(NEG_INF);
            let consec = if consec_prev > NEG_INF { consec_prev.saturating_add(15) } else { NEG_INF };

            let (best_prev_score, best_prev_pos) = if consec > NEG_INF && consec >= non_consec {
                (consec, i - 1)
            } else if non_consec > NEG_INF {
                (non_consec, prev_best_idx.get(i - 1).copied().unwrap_or(0))
            } else {
                continue;
            };

            *slot = best_prev_score.saturating_add(10 + c.pos_bonus);
            if collect {
                if let Some(b) = back.get_mut(j * n + i) {
                    *b = best_prev_pos;
                }
            }
        }
        std::mem::swap(&mut prev_match, &mut curr_match);
    }

    let mut best_score = NEG_INF;
    let mut best_end = None;
    for (i, &score) in prev_match.iter().enumerate() {
        if score > best_score {
            best_score = score;
            best_end = Some(i);
        }
    }
    let mut end_idx = best_end?;
    if best_score <= NEG_INF {
        return None;
    }

    if let Some(ranges) = out_ranges {
        let mut positions = Vec::with_capacity(m);
        for j in (0..m).rev() {
            positions.push(end_idx);
            if j > 0 {
                let prev = back.get(j * n + end_idx).copied().unwrap_or(usize::MAX);
                if prev >= n {
                    return None;
                }
                end_idx = prev;
            }
        }
        positions.reverse();
        for pos in positions {
            if let Some(c) = cand.get(pos) {
                ranges.push(c.byte_start..c.byte_end);
            }
        }
    }

    Some(best_score)
}

fn merge_ranges(mut ranges: Vec<std::ops::Range<usize>>, haystack: &str) -> Vec<std::ops::Range<usize>> {
    ranges.retain(|r| {
        r.start < r.end
            && r.end <= haystack.len()
            && haystack.is_char_boundary(r.start)
            && haystack.is_char_boundary(r.end)
    });
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<std::ops::Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

/// Scores how well `candidate` matches `query` (higher is better; `None` if not a match).
/// Supports multi-word queries and subsequence matching with bonuses for word boundaries,
/// camelCase capitals, consecutive runs, and prefix matches.
pub fn fuzzy_score(candidate: &str, query: &str) -> Option<i32> {
    let q = query.trim();
    if q.is_empty() {
        return Some(0);
    }
    let cand = prepare_candidate(candidate);
    let mut total = 0i32;
    for token in q.split_whitespace() {
        let tok: Vec<char> = token.chars().flat_map(|c| c.to_lowercase()).collect();
        if tok.is_empty() {
            continue;
        }
        total = total.saturating_add(match_token(&cand, &tok, None)?);
    }
    Some(total)
}

/// Returns merged, sorted, valid UTF-8 byte ranges in `haystack` for the characters matched by `query`,
/// matching the case-insensitive subsequence rules of [`fuzzy_score`].
/// Returns an empty `Vec` when `query.trim().is_empty()` or `haystack` does not match.
fn fuzzy_match_ranges(haystack: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let cand = prepare_candidate(haystack);
    let mut raw = Vec::new();
    for token in q.split_whitespace() {
        let tok: Vec<char> = token.chars().flat_map(|c| c.to_lowercase()).collect();
        if tok.is_empty() {
            continue;
        }
        if match_token(&cand, &tok, Some(&mut raw)).is_none() {
            return Vec::new();
        }
    }
    merge_ranges(raw, haystack)
}

fn split_rel_path(rel: &str) -> (&str, usize, &str, usize) {
    if let Some(sep) = rel.rfind(['/', '\\']) {
        let name_start = sep + 1;
        if let Some(name) = rel.get(name_start..).filter(|n| !n.is_empty()) {
            let parent = if sep == 0 { rel.get(..1).unwrap_or("") } else { rel.get(..sep).unwrap_or("") };
            return (name, name_start, parent, 0);
        }
    }
    (rel, 0, "", 0)
}

fn slice_ranges(ranges: &[std::ops::Range<usize>], offset: usize, len: usize) -> Vec<std::ops::Range<usize>> {
    let end = offset.saturating_add(len);
    ranges
        .iter()
        .filter_map(|r| {
            let s = r.start.max(offset);
            let e = r.end.min(end);
            (s < e).then(|| (s - offset)..(e - offset))
        })
        .collect()
}

fn consume_command_shortcut(ctx: &Context, command: Command) -> bool {
    let strokes: Vec<crate::keybindings::Stroke> = if let Some(table) = crate::keybindings::table(ctx) {
        table
            .rows
            .iter()
            .position(|row| row.command == crate::keybindings::Target::Command(command))
            .map(|row| table.bindings_for(row).filter(|b| b.keys.1.is_none()).map(|b| b.keys.0).collect())
            .unwrap_or_default()
    } else {
        commands::shortcut(command)
            .map(|s| vec![crate::keybindings::Stroke::new(s.logical_key, s.modifiers)])
            .unwrap_or_default()
    };
    if strokes.is_empty() {
        return false;
    }
    ctx.input_mut(|i| {
        let mut matched = false;
        i.events.retain(|event| {
            if !matched {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = *event {
                    let stroke = crate::keybindings::Stroke::new(key, modifiers);
                    if strokes.contains(&stroke) {
                        matched = true;
                        return false;
                    }
                }
            }
            true
        });
        matched
    })
}

fn can_rebind_command(cmd: Command) -> bool {
    !matches!(cmd, Command::Extension(_) | Command::Snippet(_))
}

/// Paints a compact geometric gear icon (outer circle, 6 short spoke ticks, inner cutout) with `egui::Painter`.
fn paint_gear_icon(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    painter.circle_stroke(center, 4.0, egui::Stroke::new(1.3, color));
    let spoke = egui::Stroke::new(1.5, color);
    for k in 0..6 {
        let angle = k as f32 * std::f32::consts::FRAC_PI_3;
        let dir = Vec2::new(angle.cos(), angle.sin());
        painter.line_segment([center + dir * 4.0, center + dir * 5.8], spoke);
    }
    painter.circle_stroke(center, 1.7, egui::Stroke::new(1.1, color));
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &Context,
    state: &mut PaletteState,
    file_ext: Option<&str>,
    settings: Option<&app_io::Settings>,
    open_tabs: &[(String, usize)],
    outline: &[super::outline::OutlineRow],
    actions: &mut Actions,
) {
    if !state.open {
        return;
    }
    state.poll_file_job();
    let (active_mode, effective_query_str) = resolve_mode(state.mode, &state.query);
    let effective_query = effective_query_str.to_owned();
    let mut file_choices: Vec<FileChoice> = Vec::new();
    let mut file_line_col: Option<(usize, Option<usize>)> = None;
    let mut symbol_rows: Vec<&super::outline::OutlineRow> = Vec::new();
    let mut help_rows: Vec<&'static HelpRow> = Vec::new();
    let mut view_choices: Vec<ViewChoice> = Vec::new();
    let mut goto_line: Option<(usize, Option<usize>)> = None;

    match active_mode {
        ActiveMode::Files => {
            state.refresh_files_cache();
            let (file_q, loc) = split_file_line_col(&effective_query);
            file_line_col = loc;
            file_choices = build_file_choices(open_tabs, &state.cached_files, file_q);
        }
        ActiveMode::Commands => {
            state.refresh_cmds_cache(file_ext, settings);
        }
        ActiveMode::Symbols => {
            symbol_rows = matching_symbols(outline, &effective_query);
        }
        ActiveMode::GoToLine => {
            goto_line = parse_line_col(&effective_query);
        }
        ActiveMode::Views => {
            view_choices = matching_views(&effective_query);
        }
        ActiveMode::Help => {
            help_rows = matching_help(&effective_query);
        }
    }

    let count = match active_mode {
        ActiveMode::Files => file_choices.len(),
        ActiveMode::Commands => state.cached_cmds.len(),
        ActiveMode::Symbols => symbol_rows.len(),
        ActiveMode::GoToLine => usize::from(goto_line.is_some()),
        ActiveMode::Views => view_choices.len(),
        ActiveMode::Help => help_rows.len(),
    };
    state.selected = state.selected.min(count.saturating_sub(1));
    let was_just_opened = state.just_opened;
    let toggle_cmd = match state.mode {
        PaletteMode::Files => Command::QuickOpen,
        PaletteMode::Commands | PaletteMode::Symbols => Command::Palette,
    };
    let toggle_close = !was_just_opened && consume_command_shortcut(ctx, toggle_cmd);
    let (down, up, enter, esc) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::Enter),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    let prev_selected = state.selected;
    if down {
        state.selected = (state.selected + 1).min(count.saturating_sub(1));
    }
    if up {
        state.selected = state.selected.saturating_sub(1);
    }
    let selection_moved = (down || up) && state.selected != prev_selected;
    let mut chosen_cmd = (active_mode == ActiveMode::Commands && enter)
        .then(|| state.cached_cmds.get(state.selected).cloned())
        .flatten();
    let mut chosen_file =
        (active_mode == ActiveMode::Files && enter).then(|| file_choices.get(state.selected).cloned()).flatten();
    let mut chosen_line: Option<(usize, Option<usize>)> = match active_mode {
        ActiveMode::Symbols if enter => symbol_rows.get(state.selected).map(|r| (r.line, None)),
        ActiveMode::GoToLine if enter => goto_line,
        _ => None,
    };
    let mut chosen_view =
        (active_mode == ActiveMode::Views && enter).then(|| view_choices.get(state.selected).cloned()).flatten();
    let mut chosen_help =
        (active_mode == ActiveMode::Help && enter).then(|| help_rows.get(state.selected).copied()).flatten();
    let mut rebind_cmd: Option<Command> = None;

    let palette_w = (ctx.content_rect().width() - 32.0).clamp(280.0, 620.0);
    let list_max_h = (ctx.content_rect().height() - 180.0).clamp(120.0, 340.0);
    let inner = egui::Window::new("Command Palette")
        .title_bar(false)
        .anchor(Align2::CENTER_TOP, [0.0, 60.0])
        .resizable(false)
        .fixed_size([palette_w, 0.0])
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(0)))
        .show(ctx, |ui| {
            let p = theme::palette(ui);
            egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let hint = match active_mode {
                        ActiveMode::Files => crate::i18n::tr(
                            "palette.quick_open_hint",
                            "Quick open file (> commands, @ symbols, : line)",
                        ),
                        ActiveMode::Commands => crate::i18n::tr("menubar.search_commands", "Search commands"),
                        ActiveMode::Symbols => crate::i18n::tr("palette.symbols_hint", "Go to symbol in file (@)"),
                        ActiveMode::GoToLine => crate::i18n::tr("palette.goto_line_hint", "Go to line number (:42)"),
                        ActiveMode::Views => Cow::Borrowed("Open view or panel (view )"),
                        ActiveMode::Help => Cow::Borrowed("Palette help (choose a mode)"),
                    };
                    let resp = ui.add(
                        TextEdit::singleline(&mut state.query)
                            .hint_text(hint.as_ref())
                            .font(egui::FontId::proportional(15.0))
                            .frame(egui::Frame::NONE)
                            .desired_width((palette_w - 190.0).clamp(100.0, 430.0)),
                    );
                    if resp.changed() {
                        state.selected = 0;
                    }
                    if std::mem::take(&mut state.just_opened) {
                        resp.request_focus();
                        if !state.query.is_empty() {
                            let mut edit_state = TextEdit::load_state(ui.ctx(), resp.id).unwrap_or_default();
                            let len = state.query.chars().count();
                            let range = if matches!(state.query.as_str(), "@" | ":" | ">") {
                                egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(len),
                                    egui::text::CCursor::new(len),
                                )
                            } else {
                                egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(len),
                                )
                            };
                            edit_state.cursor.set_char_range(Some(range));
                            TextEdit::store_state(ui.ctx(), resp.id, edit_state);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        super::welcome::keycap(ui, "Esc");
                        let noun = match active_mode {
                            ActiveMode::Files => crate::i18n::tr("palette.files", "files"),
                            ActiveMode::Commands => crate::i18n::tr("palette.commands", "commands"),
                            ActiveMode::Symbols => crate::i18n::tr("palette.symbols", "symbols"),
                            ActiveMode::GoToLine => crate::i18n::tr("palette.line", "line"),
                            ActiveMode::Views => Cow::Borrowed("views"),
                            ActiveMode::Help => Cow::Borrowed("modes"),
                        };
                        ui.label(egui::RichText::new(format!("{count} {noun}")).small().color(p.faint));
                    });
                });
            });
            ui.separator();
            egui::Frame::new().inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                let row_h = 30.0;
                if count == 0 {
                    ui.add_space(12.0);
                    let empty_msg = match active_mode {
                        ActiveMode::Files => {
                            if state.is_loading_files() {
                                crate::i18n::tr("palette.loading_files", "Loading files…")
                            } else {
                                crate::i18n::tr("palette.no_files", "No matching files in folder.")
                            }
                        }
                        ActiveMode::Commands => crate::i18n::tr("palette.no_commands", "No matching commands."),
                        ActiveMode::Symbols => {
                            if outline.is_empty() {
                                crate::i18n::tr("palette.no_outline", "No outline symbols for this file.")
                            } else {
                                crate::i18n::tr("palette.no_symbols", "No matching symbols.")
                            }
                        }
                        ActiveMode::GoToLine => {
                            crate::i18n::tr("palette.goto_line_prompt", "Type a 1-based line number (e.g. :42).")
                        }
                        ActiveMode::Views => Cow::Borrowed("No matching views."),
                        ActiveMode::Help => Cow::Borrowed("No matching palette modes."),
                    };
                    ui.label(egui::RichText::new(empty_msg).color(p.dim));
                }
                egui::ScrollArea::vertical().max_height(list_max_h).show_rows(ui, row_h, count, |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    match active_mode {
                        ActiveMode::Files => {
                            for i in range {
                                let Some(choice) = file_choices.get(i) else { continue };
                                let (rect, row) =
                                    ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                                let on = i == state.selected;
                                if on {
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    let edge = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
                                    ui.painter().rect_filled(edge, 0.0, p.accent);
                                    if selection_moved {
                                        row.scroll_to_me(None);
                                    }
                                } else if row.hovered() {
                                    ui.painter().rect_filled(rect, 3.0, p.row);
                                }
                                let base_name_color = if on { p.fg } else { p.dim };
                                let (mut job, trailing_job, trailing_color) = match choice {
                                    FileChoice::OpenTab { title, .. } => {
                                        let badge = crate::i18n::tr("palette.open_tab", "open").into_owned();
                                        let name_job = highlighted_job(
                                            title,
                                            &effective_query,
                                            egui::FontId::proportional(13.0),
                                            base_name_color,
                                            p.accent_text,
                                        );
                                        let trailing_job = (!badge.is_empty()).then(|| {
                                            let mut j = egui::text::LayoutJob::single_section(
                                                badge,
                                                egui::TextFormat::simple(egui::FontId::monospace(12.0), p.accent_text),
                                            );
                                            j.wrap.max_width = f32::INFINITY;
                                            j
                                        });
                                        (name_job, trailing_job, p.accent_text)
                                    }
                                    FileChoice::WorkspaceFile { rel, .. } => {
                                        let (name, name_off, parent, parent_off) = split_rel_path(rel);
                                        if parent.is_empty() {
                                            let name_job = highlighted_job(
                                                name,
                                                &effective_query,
                                                egui::FontId::proportional(13.0),
                                                base_name_color,
                                                p.accent_text,
                                            );
                                            (name_job, None, p.faint)
                                        } else {
                                            let rel_ranges = fuzzy_match_ranges(rel, &effective_query);
                                            let direct_name_ranges = fuzzy_match_ranges(name, &effective_query);
                                            let name_ranges = if !direct_name_ranges.is_empty() {
                                                direct_name_ranges
                                            } else {
                                                slice_ranges(&rel_ranges, name_off, name.len())
                                            };
                                            let name_job = layout_job_with_ranges(
                                                name,
                                                &name_ranges,
                                                egui::FontId::proportional(13.0),
                                                base_name_color,
                                                p.accent_text,
                                            );
                                            let parent_ranges = slice_ranges(&rel_ranges, parent_off, parent.len());
                                            let mut parent_job = layout_job_with_ranges(
                                                parent,
                                                &parent_ranges,
                                                egui::FontId::monospace(12.0),
                                                p.faint,
                                                p.accent_text,
                                            );
                                            parent_job.wrap.max_width = f32::INFINITY;
                                            (name_job, Some(parent_job), p.faint)
                                        }
                                    }
                                };
                                let mut name_right = rect.right() - 10.0;
                                if let Some(parent_job) = trailing_job {
                                    let max_parent_w = (rect.width() * 0.45).clamp(40.0, 240.0);
                                    let parent_galley = ui.painter().layout_job(parent_job);
                                    let parent_w = parent_galley.size().x.min(max_parent_w);
                                    let parent_clip = egui::Rect::from_min_max(
                                        egui::pos2((rect.right() - 10.0 - parent_w).max(rect.left()), rect.top()),
                                        egui::pos2(rect.right() - 10.0, rect.bottom()),
                                    );
                                    ui.painter_at(parent_clip).galley(
                                        egui::pos2(
                                            parent_clip.right() - parent_galley.size().x,
                                            rect.center().y - parent_galley.size().y * 0.5,
                                        ),
                                        parent_galley,
                                        trailing_color,
                                    );
                                    name_right = (parent_clip.left() - 10.0).max(rect.left() + 12.0);
                                }
                                job.wrap.max_width = (name_right - (rect.left() + 12.0)).max(0.0);
                                job.wrap.max_rows = 1;
                                let galley = ui.painter().layout_job(job);
                                let name_clip = egui::Rect::from_min_max(
                                    egui::pos2(rect.left() + 12.0, rect.top()),
                                    egui::pos2(name_right, rect.bottom()),
                                );
                                let top = rect.left_center() + Vec2::new(12.0, -galley.size().y / 2.0);
                                ui.painter_at(name_clip).galley(top, galley, p.fg);
                                if row.clicked() {
                                    chosen_file = Some(choice.clone());
                                }
                            }
                        }
                        ActiveMode::Commands => {
                            for i in range {
                                let Some(info) = state.cached_cmds.get(i) else { continue };
                                let (rect, row) =
                                    ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                                let on = i == state.selected;
                                let hovered = ui.rect_contains_pointer(rect);
                                if on {
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    let edge = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
                                    ui.painter().rect_filled(edge, 0.0, p.accent);
                                    if selection_moved {
                                        row.scroll_to_me(None);
                                    }
                                } else if hovered {
                                    ui.painter().rect_filled(rect, 3.0, p.row);
                                }
                                let show_gear = can_rebind_command(info.command) && (on || hovered);
                                let gear_rect = egui::Rect::from_center_size(
                                    egui::pos2(rect.right() - 15.0, rect.center().y),
                                    Vec2::splat(18.0),
                                );
                                let mut gear_clicked = false;
                                let mut right_x = rect.right() - 10.0;
                                if show_gear {
                                    let gear_id = ui.make_persistent_id(("palette-rebind", i));
                                    let gear_resp = ui
                                        .interact(gear_rect, gear_id, Sense::click())
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text("Configure Keybinding");
                                    if gear_resp.hovered() {
                                        ui.painter().rect_filled(gear_rect, 3.0, p.surface);
                                        ui.painter().rect_stroke(
                                            gear_rect,
                                            3.0,
                                            egui::Stroke::new(1.0, p.line_strong()),
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                    let gear_color = if gear_resp.hovered() { p.fg } else { p.dim };
                                    paint_gear_icon(ui.painter(), gear_rect.center(), gear_color);
                                    gear_clicked = gear_resp.clicked();
                                    right_x = gear_rect.left() - 6.0;
                                }
                                if let Some(formatted) =
                                    crate::keybindings::label(ui.ctx(), info.command, info.shortcut)
                                {
                                    for part in super::welcome::keycap_tokens(&formatted).into_iter().rev() {
                                        let key_galley = ui.painter().layout_no_wrap(
                                            part.to_owned(),
                                            egui::FontId::monospace(11.0),
                                            p.fg,
                                        );
                                        let pad = Vec2::new(5.0, 2.0);
                                        let chip_size = key_galley.size() + pad * 2.0;
                                        if right_x - chip_size.x < rect.left() + 100.0 {
                                            break;
                                        }
                                        let chip_rect = egui::Rect::from_min_size(
                                            egui::pos2(right_x - chip_size.x, rect.center().y - chip_size.y * 0.5),
                                            chip_size,
                                        );
                                        ui.painter().rect_filled(chip_rect, 3.0, p.surface);
                                        ui.painter().rect_stroke(
                                            chip_rect,
                                            3.0,
                                            egui::Stroke::new(1.0, p.line_strong()),
                                            egui::StrokeKind::Inside,
                                        );
                                        ui.painter().galley(chip_rect.min + pad, key_galley, p.fg);
                                        right_x = chip_rect.left() - 3.0;
                                    }
                                }
                                if effective_query.is_empty() && state.is_recent(info.label.as_ref()) {
                                    let recent_galley = ui.painter().layout_no_wrap(
                                        "recent".to_owned(),
                                        egui::FontId::proportional(11.0),
                                        p.dim,
                                    );
                                    let recent_w = recent_galley.size().x;
                                    if right_x - recent_w - 16.0 > rect.left() + 80.0 {
                                        ui.painter().galley(
                                            egui::pos2(
                                                right_x - 8.0 - recent_w,
                                                rect.center().y - recent_galley.size().y * 0.5,
                                            ),
                                            recent_galley,
                                            p.dim,
                                        );
                                        right_x -= 12.0 + recent_w;
                                    }
                                }
                                let cat_galley = ui.painter().layout_no_wrap(
                                    info.category.as_ref().to_owned(),
                                    egui::FontId::proportional(12.0),
                                    p.faint,
                                );
                                let cat_w = cat_galley.size().x;
                                let label_right = if right_x - cat_w - 16.0 > rect.left() + 80.0 {
                                    ui.painter().galley(
                                        egui::pos2(right_x - 8.0 - cat_w, rect.center().y - cat_galley.size().y * 0.5),
                                        cat_galley,
                                        p.faint,
                                    );
                                    right_x - 16.0 - cat_w
                                } else {
                                    right_x - 8.0
                                };
                                let mut job = highlighted_job(
                                    info.label.as_ref(),
                                    &effective_query,
                                    egui::FontId::proportional(13.0),
                                    if on { p.fg } else { p.dim },
                                    p.accent_text,
                                );
                                job.wrap.max_width = (label_right - (rect.left() + 12.0)).max(0.0);
                                job.wrap.max_rows = 1;
                                let galley = ui.painter().layout_job(job);
                                let label_clip = egui::Rect::from_min_max(
                                    egui::pos2(rect.left() + 12.0, rect.top()),
                                    egui::pos2(label_right.max(rect.left() + 12.0), rect.bottom()),
                                );
                                let top = rect.left_center() + Vec2::new(12.0, -galley.size().y / 2.0);
                                ui.painter_at(label_clip).galley(top, galley, p.fg);
                                if gear_clicked {
                                    rebind_cmd = Some(info.command);
                                } else if row.clicked() {
                                    chosen_cmd = Some(info.clone());
                                }
                            }
                        }
                        ActiveMode::Symbols => {
                            for i in range {
                                let Some(sym) = symbol_rows.get(i) else { continue };
                                let (rect, row) =
                                    ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                                let on = i == state.selected;
                                if on {
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    let edge = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
                                    ui.painter().rect_filled(edge, 0.0, p.accent);
                                    if selection_moved {
                                        row.scroll_to_me(None);
                                    }
                                } else if row.hovered() {
                                    ui.painter().rect_filled(rect, 3.0, p.row);
                                }
                                let level_tag = format!("H{}", sym.level.clamp(1, 6));
                                ui.painter().text(
                                    egui::pos2(rect.left() + 12.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    &level_tag,
                                    egui::FontId::monospace(11.0),
                                    p.faint,
                                );
                                let line_text = format!("L{}", sym.line);
                                let line_galley =
                                    ui.painter().layout_no_wrap(line_text, egui::FontId::monospace(12.0), p.faint);
                                let line_w = line_galley.size().x;
                                ui.painter().galley(
                                    egui::pos2(
                                        rect.right() - 10.0 - line_w,
                                        rect.center().y - line_galley.size().y * 0.5,
                                    ),
                                    line_galley,
                                    p.faint,
                                );
                                let title_left = rect.left() + 36.0;
                                let title_right = (rect.right() - 18.0 - line_w).max(title_left);
                                let mut job = highlighted_job(
                                    &sym.title,
                                    &effective_query,
                                    egui::FontId::proportional(13.0),
                                    if on { p.fg } else { p.dim },
                                    p.accent_text,
                                );
                                job.wrap.max_width = (title_right - title_left).max(0.0);
                                job.wrap.max_rows = 1;
                                let galley = ui.painter().layout_job(job);
                                let title_clip = egui::Rect::from_min_max(
                                    egui::pos2(title_left, rect.top()),
                                    egui::pos2(title_right, rect.bottom()),
                                );
                                let top = egui::pos2(title_left, rect.center().y - galley.size().y / 2.0);
                                ui.painter_at(title_clip).galley(top, galley, p.fg);
                                if row.clicked() {
                                    chosen_line = Some((sym.line, None));
                                }
                            }
                        }
                        ActiveMode::GoToLine => {
                            if let Some((line_num, col_num)) = goto_line {
                                for _ in range {
                                    let (rect, row) =
                                        ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    let edge = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
                                    ui.painter().rect_filled(edge, 0.0, p.accent);
                                    let label = match col_num {
                                        Some(c) => format!("Go to line {line_num}, column {c}"),
                                        None => format!("Go to line {line_num}"),
                                    };
                                    ui.painter().text(
                                        egui::pos2(rect.left() + 12.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        label,
                                        egui::FontId::proportional(13.0),
                                        p.fg,
                                    );
                                    if row.clicked() {
                                        chosen_line = Some((line_num, col_num));
                                    }
                                }
                            }
                        }
                        ActiveMode::Views => {
                            for i in range {
                                let Some(view) = view_choices.get(i) else { continue };
                                let (rect, row) =
                                    ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                                let on = i == state.selected;
                                if on {
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    let edge = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
                                    ui.painter().rect_filled(edge, 0.0, p.accent);
                                    if selection_moved {
                                        row.scroll_to_me(None);
                                    }
                                } else if row.hovered() {
                                    ui.painter().rect_filled(rect, 3.0, p.row);
                                }
                                let cat_galley = ui.painter().layout_no_wrap(
                                    view.category.to_owned(),
                                    egui::FontId::proportional(12.0),
                                    p.faint,
                                );
                                let cat_w = cat_galley.size().x;
                                ui.painter().galley(
                                    egui::pos2(
                                        rect.right() - 10.0 - cat_w,
                                        rect.center().y - cat_galley.size().y * 0.5,
                                    ),
                                    cat_galley,
                                    p.faint,
                                );
                                ui.painter().text(
                                    egui::pos2(rect.left() + 12.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    &view.label,
                                    egui::FontId::proportional(13.0),
                                    if on { p.fg } else { p.dim },
                                );
                                if row.clicked() {
                                    chosen_view = Some(view.clone());
                                }
                            }
                        }
                        ActiveMode::Help => {
                            for i in range {
                                let Some(help) = help_rows.get(i) else { continue };
                                let (rect, row) =
                                    ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                                let on = i == state.selected;
                                if on {
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    let edge = egui::Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height()));
                                    ui.painter().rect_filled(edge, 0.0, p.accent);
                                    if selection_moved {
                                        row.scroll_to_me(None);
                                    }
                                } else if row.hovered() {
                                    ui.painter().rect_filled(rect, 3.0, p.row);
                                }
                                let prefix_galley = ui.painter().layout_no_wrap(
                                    help.prefix_label.to_owned(),
                                    egui::FontId::monospace(12.0),
                                    p.accent_text,
                                );
                                let prefix_w = prefix_galley.size().x;
                                ui.painter().galley(
                                    egui::pos2(rect.left() + 12.0, rect.center().y - prefix_galley.size().y * 0.5),
                                    prefix_galley,
                                    p.accent_text,
                                );
                                let desc_left = (rect.left() + 24.0 + prefix_w).max(rect.left() + 44.0);
                                let desc_right = (rect.right() - 12.0).max(desc_left);
                                let desc_clip = egui::Rect::from_min_max(
                                    egui::pos2(desc_left, rect.top()),
                                    egui::pos2(desc_right, rect.bottom()),
                                );
                                let desc_galley = ui.painter().layout_no_wrap(
                                    help.description.to_owned(),
                                    egui::FontId::proportional(13.0),
                                    if on { p.fg } else { p.dim },
                                );
                                ui.painter_at(desc_clip).galley(
                                    egui::pos2(desc_left, rect.center().y - desc_galley.size().y * 0.5),
                                    desc_galley,
                                    if on { p.fg } else { p.dim },
                                );
                                if row.clicked() {
                                    chosen_help = Some(*help);
                                }
                            }
                        }
                    }
                });
            });
            ui.separator();
            egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let left = match active_mode {
                        ActiveMode::Files => {
                            crate::i18n::tr("palette.footer_files", "Up/Down move · Enter open · Esc close")
                        }
                        ActiveMode::Commands => {
                            crate::i18n::tr("palette.footer_commands", "Up/Down move · Enter run · Esc close")
                        }
                        ActiveMode::Symbols => {
                            crate::i18n::tr("palette.footer_symbols", "Up/Down move · Enter jump · Esc close")
                        }
                        ActiveMode::GoToLine => {
                            crate::i18n::tr("palette.footer_goto_line", "Enter jump to line · Esc close")
                        }
                        ActiveMode::Views => Cow::Borrowed("Up/Down move · Enter open view · Esc close"),
                        ActiveMode::Help => Cow::Borrowed("Up/Down move · Enter select mode · Esc close"),
                    };
                    ui.label(egui::RichText::new(left).small().color(p.dim));
                    if palette_w >= 420.0 {
                        let right = match active_mode {
                            ActiveMode::Files => {
                                crate::i18n::tr("palette.footer_hint_files", "> commands · @ symbols · : line")
                                    .into_owned()
                            }
                            ActiveMode::Commands => crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &crate::i18n::tr("palette.footer_hint_commands", "Ctrl+E quick open file"),
                                "Ctrl+E",
                                Command::QuickOpen,
                            ),
                            ActiveMode::Symbols => {
                                crate::i18n::tr("palette.footer_hint_symbols", "> commands · : line").into_owned()
                            }
                            ActiveMode::GoToLine => {
                                crate::i18n::tr("palette.footer_hint_goto_line", "> commands · @ symbols").into_owned()
                            }
                            ActiveMode::Views => "view <panel name>".to_owned(),
                            ActiveMode::Help => "Type ? anytime for help".to_owned(),
                        };
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new(right).small().color(p.faint));
                        });
                    }
                });
            });
        });
    let clicked_outside = !was_just_opened
        && inner.as_ref().is_some_and(|r| {
            ctx.input(|i| {
                i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.response.rect.contains(p))
            })
        });
    if let Some(cmd) = rebind_cmd {
        state.pending_rebind = Some(cmd);
        state.open = false;
        state.query.clear();
        state.clear_files();
        state.clear_cmds_cache();
    } else if let Some(choice) = chosen_file {
        match choice {
            FileChoice::OpenTab { index, .. } => {
                actions.push(Action::Activate(index));
                if let Some((line, col)) = file_line_col {
                    if let Some(c) = col {
                        actions.push(Action::GoToLineCol { line, col: c });
                    } else {
                        actions.push(Action::GoToLine(line));
                    }
                    actions.push(Action::FocusEditor);
                }
            }
            FileChoice::WorkspaceFile { path, .. } => {
                if let Some((line, col)) = file_line_col {
                    actions.push(Action::OpenAtLineCol { path, line, col });
                } else {
                    actions.push(Action::OpenPath(path));
                }
            }
        }
        state.open = false;
        state.query.clear();
        state.clear_files();
        state.clear_cmds_cache();
    } else if let Some((line, col)) = chosen_line {
        if let Some(c) = col {
            actions.push(Action::GoToLineCol { line, col: c });
        } else {
            actions.push(Action::GoToLine(line));
        }
        actions.push(Action::FocusEditor);
        state.open = false;
        state.query.clear();
        state.clear_files();
        state.clear_cmds_cache();
    } else if let Some(view) = chosen_view {
        actions.push(Action::FocusDockView(view.id));
        state.open = false;
        state.query.clear();
        state.clear_files();
        state.clear_cmds_cache();
    } else if let Some(info) = chosen_cmd {
        state.record_recent(info.label.as_ref());
        actions.push(Action::Run(info.command));
        state.open = false;
        state.query.clear();
        state.clear_files();
        state.clear_cmds_cache();
    } else if let Some(help) = chosen_help {
        state.apply_help_choice(help);
    } else if esc || toggle_close || clicked_outside {
        state.open = false;
        state.clear_files();
        state.clear_cmds_cache();
        if esc || toggle_close {
            actions.push(Action::FocusEditor);
        }
    }
}

fn layout_job_with_ranges(
    text: &str,
    ranges: &[std::ops::Range<usize>],
    font: egui::FontId,
    base_color: egui::Color32,
    match_color: egui::Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let base_fmt = egui::TextFormat::simple(font.clone(), base_color);
    let mut match_fmt = egui::TextFormat::simple(font, match_color);
    match_fmt.underline = egui::Stroke::new(1.0, match_color.gamma_multiply(0.55));

    let mut at = 0usize;
    for r in ranges {
        if r.start < at
            || r.start >= r.end
            || r.end > text.len()
            || !text.is_char_boundary(r.start)
            || !text.is_char_boundary(r.end)
        {
            continue;
        }
        if let Some(before) = text.get(at..r.start).filter(|s| !s.is_empty()) {
            job.append(before, 0.0, base_fmt.clone());
        }
        if let Some(matched) = text.get(r.start..r.end).filter(|s| !s.is_empty()) {
            job.append(matched, 0.0, match_fmt.clone());
        }
        at = r.end;
    }
    if let Some(tail) = text.get(at..).filter(|s| !s.is_empty()) {
        job.append(tail, 0.0, base_fmt);
    }
    job
}

/// Builds a `LayoutJob` painting fuzzy-matched characters in `match_color` (with a subtle accent underline)
/// and unmatched segments in `base_color`.
fn highlighted_job(
    text: &str,
    query: &str,
    font: egui::FontId,
    base_color: egui::Color32,
    match_color: egui::Color32,
) -> egui::text::LayoutJob {
    let ranges = fuzzy_match_ranges(text, query);
    layout_job_with_ranges(text, &ranges, font, base_color, match_color)
}

#[cfg(test)]
mod highlight_tests {
    use super::*;

    fn pieces(query: &str) -> Vec<(String, bool)> {
        let accent = egui::Color32::RED;
        let job = highlighted_job(
            "Toggle Line Comment",
            query,
            egui::FontId::proportional(13.0),
            egui::Color32::GRAY,
            accent,
        );
        job.sections
            .iter()
            .map(|s| (job.text[s.byte_range.start.0..s.byte_range.end.0].to_owned(), s.format.color == accent))
            .collect()
    }

    #[test]
    fn every_query_word_is_marked_once_and_the_rest_is_kept() {
        assert_eq!(pieces(""), vec![("Toggle Line Comment".to_owned(), false)]);
        let marked: Vec<_> = pieces("line com").into_iter().filter(|(_, m)| *m).map(|(t, _)| t).collect();
        assert_eq!(marked, vec!["Line", "Com"]);
        let rebuilt: String = pieces("line com").into_iter().map(|(t, _)| t).collect();
        assert_eq!(rebuilt, "Toggle Line Comment");
        assert!(pieces("zzz").iter().all(|(_, m)| !m));
    }

    #[test]
    fn quick_open_lists_and_filters_workspace_files() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("src");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.path().join("README.md"), "# hi").unwrap();

        let mut st = PaletteState::default();
        st.open_files(dir.path(), false, None);
        for _ in 0..100 {
            st.poll_file_job();
            if !st.is_loading_files() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!st.is_loading_files());
        assert_eq!(st.matching_files().len(), 2);
        st.query = "src main".into();
        let found = st.matching_files();
        assert_eq!(found.len(), 1);
        assert!(found[0].0.ends_with("main.rs"));
    }

    #[test]
    fn clicking_outside_closes_the_palette_and_keeps_the_typed_query() {
        let ctx = egui::Context::default();
        let mut st = PaletteState::default();
        st.open_with("format");
        let mut actions = Actions::new();
        // Frame 1: opens and lays out (just_opened = true).
        let input1 = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input1, |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions));
        out.textures_delta.clear();
        assert!(st.open);
        assert_eq!(st.query(), "format");

        // Frame 2: click at bottom-left corner far outside the centered palette.
        let outside = egui::pos2(10.0, 680.0);
        let input2 = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            events: vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input2, |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions));
        out.textures_delta.clear();
        assert!(!st.open, "click outside should close palette");
        assert_eq!(st.query(), "format", "typed query should be preserved for the top bar");
    }

    #[test]
    fn fuzzy_score_ranks_initials_and_word_boundaries_above_scattered_matches() {
        let fb = fuzzy_score("find_bar.rs", "fb").unwrap();
        let scattered = fuzzy_score("foo_albhabet.rs", "fb").unwrap();
        assert!(fb > scattered, "word-boundary match ({fb}) should beat scattered ({scattered})");
        assert!(fuzzy_score("Toggle Line Comment", "tlc").is_some());
        assert!(fuzzy_score("Save", "zzz").is_none());
    }

    #[test]
    fn keycap_tokens_preserve_plus_keys_and_split_chords() {
        assert_eq!(super::super::welcome::keycap_tokens("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(super::super::welcome::keycap_tokens("Ctrl+Shift++"), ["Ctrl", "Shift", "+"]);
        assert_eq!(super::super::welcome::keycap_tokens("+"), ["+"]);
        assert_eq!(super::super::welcome::keycap_tokens("Ctrl+="), ["Ctrl", "="]);
        assert_eq!(super::super::welcome::keycap_tokens("Ctrl+K Ctrl+S"), ["Ctrl", "K", "Ctrl", "S"]);
    }

    #[test]
    fn palette_virtualizes_rows_and_reuses_cached_results() {
        let ctx = egui::Context::default();
        let mut st = PaletteState {
            open: true,
            mode: PaletteMode::Files,
            files: (0..2000).map(|i| (format!("dir/f{i}.rs"), PathBuf::from(format!("/dir/f{i}.rs")))).collect(),
            files_gen: 1,
            ..Default::default()
        };
        let mut actions = Actions::new();
        let mut shapes = 0;
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(700.0, 600.0))),
                    ..Default::default()
                },
                |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions),
            );
            out.textures_delta.clear();
            shapes = out.shapes.len();
        }
        assert!(shapes > 0 && shapes < 120, "expected virtualized palette rows, got {shapes}");
        assert_eq!(st.cached_files.len(), 200);
    }

    #[test]
    fn open_symbols_and_prefix_switching_work_across_modes() {
        let mut st = PaletteState::default();
        st.open_symbols();
        assert!(st.open);
        assert!(st.just_opened);
        assert_eq!(st.mode, PaletteMode::Symbols);
        assert_eq!(st.query(), "@");
        assert_eq!(st.selected, 0);

        assert_eq!(resolve_mode(PaletteMode::Files, ">save"), (ActiveMode::Commands, "save"));
        assert_eq!(resolve_mode(PaletteMode::Files, "@init"), (ActiveMode::Symbols, "init"));
        assert_eq!(resolve_mode(PaletteMode::Files, ":42"), (ActiveMode::GoToLine, "42"));
        assert_eq!(resolve_mode(PaletteMode::Files, "main"), (ActiveMode::Files, "main"));
        assert_eq!(parse_line_number("42"), Some(42));
        assert_eq!(parse_line_number("0"), None);
        assert_eq!(parse_line_number("abc"), None);
    }

    #[test]
    fn symbols_and_goto_line_emit_go_to_line_and_focus_editor() {
        let ctx = egui::Context::default();
        let outline = [
            super::super::outline::OutlineRow {
                extension_name: "md".into(),
                line: 10,
                level: 1,
                title: "Introduction".into(),
            },
            super::super::outline::OutlineRow {
                extension_name: "md".into(),
                line: 45,
                level: 2,
                title: "Architecture".into(),
            },
        ];

        // Symbols mode: @arch + Enter -> GoToLine(45) + FocusEditor
        let mut st = PaletteState::default();
        st.open_symbols();
        st.query = "@arch".into();
        let mut actions = Actions::new();
        let enter_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(enter_input.clone(), |ui| {
            show(ui.ctx(), &mut st, None, None, &[], &outline, &mut actions);
        });
        out.textures_delta.clear();
        assert!(!st.open);
        assert_eq!(actions, vec![Action::GoToLine(45), Action::FocusEditor]);

        // Go to Line mode: :77 + Enter -> GoToLine(77) + FocusEditor
        st.open();
        st.query = ":77".into();
        actions.clear();
        let mut out = ctx.run_ui(enter_input, |ui| {
            show(ui.ctx(), &mut st, None, None, &[], &outline, &mut actions);
        });
        out.textures_delta.clear();
        assert!(!st.open);
        assert_eq!(actions, vec![Action::GoToLine(77), Action::FocusEditor]);
    }

    #[test]
    fn quick_open_ranks_open_tabs_above_workspace_files_and_activates_them() {
        let ctx = egui::Context::default();
        let mut st = PaletteState {
            open: true,
            mode: PaletteMode::Files,
            files: vec![("src/main.rs".into(), PathBuf::from("/ws/src/main.rs"))],
            files_gen: 1,
            ..Default::default()
        };
        let open_tabs = vec![("notes.md".to_owned(), 2), ("main.rs".to_owned(), 0)];
        let mut actions = Actions::new();
        let enter_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        st.query = "main".into();
        let mut out = ctx.run_ui(enter_input, |ui| {
            show(ui.ctx(), &mut st, None, None, &open_tabs, &[], &mut actions);
        });
        out.textures_delta.clear();
        assert!(!st.open);
        assert_eq!(actions, vec![Action::Activate(0)]);
    }

    #[test]
    fn switching_between_non_english_locales_invalidates_cached_command_labels() {
        struct ResetLocale;
        impl Drop for ResetLocale {
            fn drop(&mut self) {
                crate::i18n::set_active(None);
            }
        }
        let _serial = perfkit::serial();
        let _reset = ResetLocale;
        let mut st = PaletteState::default();
        st.open();

        crate::i18n::set_active(Some("de"));
        st.refresh_cmds_cache(None, None);
        let save_de = st.cached_cmds.iter().find(|i| i.command == Command::Save).unwrap().label.clone();
        assert_eq!(save_de, "Speichern");

        crate::i18n::set_active(Some("fr"));
        st.refresh_cmds_cache(None, None);
        let save_fr = st.cached_cmds.iter().find(|i| i.command == Command::Save).unwrap().label.clone();
        assert_eq!(save_fr, "Enregistrer");
    }

    #[test]
    fn mru_pinning_orders_recent_commands_first_caps_at_twelve_and_boosts_queries() {
        let mut st = PaletteState::default();
        st.open();

        // Cap at MAX_RECENT_COMMANDS (12) and deduplicate with most-recent first.
        for i in 0..15 {
            st.record_recent(&format!("Cmd {i}"));
        }
        assert_eq!(st.recent_commands.len(), MAX_RECENT_COMMANDS);
        assert_eq!(st.recent_commands[0], "Cmd 14");
        assert_eq!(st.recent_commands[11], "Cmd 3");

        // Recording an already-present item moves it to the front without duplicating.
        st.record_recent("Cmd 5");
        assert_eq!(st.recent_commands.len(), MAX_RECENT_COMMANDS);
        assert_eq!(st.recent_commands[0], "Cmd 5");

        // In Commands mode with empty query, recently used commands appear first in MRU order.
        st.recent_commands.clear();
        st.record_recent("Toggle Word Wrap");
        st.record_recent("Save As…");
        st.query = ">".into();
        let items = st.matching(None);
        assert!(items.len() >= 2);
        assert_eq!(items[0].label, "Save As…");
        assert_eq!(items[1].label, "Toggle Word Wrap");

        // Non-empty query gives MRU commands a recency boost over equal/close fuzzy matches.
        st.query = ">save".into();
        let boosted = st.matching(None);
        assert_eq!(boosted[0].label, "Save As…");
    }

    #[test]
    fn help_prefix_mode_lists_modes_and_transitions_query_while_staying_open() {
        assert_eq!(resolve_mode(PaletteMode::Commands, "?"), (ActiveMode::Help, ""));
        assert_eq!(resolve_mode(PaletteMode::Files, "?sym"), (ActiveMode::Help, "sym"));

        let ctx = egui::Context::default();
        let mut st = PaletteState::default();
        st.open();
        st.query = "?".into();
        let mut actions = Actions::new();

        // Press Down once to select "@" ("Go to Symbol in Editor") and Enter to switch prefix.
        let down_enter = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events: vec![
                egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(down_enter, |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions));
        out.textures_delta.clear();
        assert!(st.open, "selecting a help mode must keep the palette open");
        assert!(st.just_opened, "selecting a help mode must keep focus on the input");
        assert_eq!(st.query(), "@");
        assert_eq!(resolve_mode(st.mode, st.query()), (ActiveMode::Symbols, ""));
        assert!(actions.is_empty());

        // Selecting "(type file name)" clears query and switches base mode to Files.
        st.query = "?".into();
        st.selected = 3;
        let enter_only = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(enter_only, |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions));
        out.textures_delta.clear();
        assert!(st.open);
        assert_eq!(st.query(), "");
        assert_eq!(resolve_mode(st.mode, st.query()), (ActiveMode::Files, ""));
    }

    #[test]
    fn fuzzy_match_ranges_covers_subsequences_case_merging_non_matches_and_empty() {
        // Empty and whitespace-only queries produce no highlight ranges.
        assert!(fuzzy_match_ranges("Toggle Line Comment", "").is_empty());
        assert!(fuzzy_match_ranges("Toggle Line Comment", "   \t  ").is_empty());

        // Non-matches and partially matching multi-word queries return empty.
        assert!(fuzzy_match_ranges("Toggle Line Comment", "zzz").is_empty());
        assert!(fuzzy_match_ranges("Toggle Line Comment", "line zzz").is_empty());

        // ASCII subsequence picks word boundaries ("T", "L", "C").
        let tlc = fuzzy_match_ranges("Toggle Line Comment", "tlc");
        assert_eq!(tlc, vec![0..1, 7..8, 12..13]);
        let tlc_slices: Vec<&str> = tlc.iter().map(|r| &"Toggle Line Comment"[r.clone()]).collect();
        assert_eq!(tlc_slices, vec!["T", "L", "C"]);

        // File-name subsequence highlights initials.
        assert_eq!(fuzzy_match_ranges("find_bar.rs", "fb"), vec![0..1, 5..6]);

        // Case-insensitive contiguous runs are merged, even when tokens are out of order or overlap.
        assert_eq!(fuzzy_match_ranges("Toggle Line Comment", "LINE com"), vec![7..11, 12..15]);
        assert_eq!(fuzzy_match_ranges("Toggle Line Comment", "com line"), vec![7..11, 12..15]);
        assert_eq!(fuzzy_match_ranges("Toggle Line Comment", "line in"), vec![7..11]);
    }

    #[test]
    fn fuzzy_match_ranges_handles_multibyte_utf8_safely() {
        let name = "café_file.rs";

        // Full accented word (case-insensitive) merges into one valid UTF-8 byte range.
        let cafe = fuzzy_match_ranges(name, "CAFÉ");
        assert_eq!(cafe, vec![0..5]);
        assert_eq!(&name[cafe[0].clone()], "café");

        // Subsequence across a 2-byte UTF-8 char and adjacent ASCII run.
        let efi = fuzzy_match_ranges(name, "éfi");
        assert_eq!(efi, vec![3..5, 6..8]);
        let efi_slices: Vec<&str> = efi.iter().map(|r| &name[r.clone()]).collect();
        assert_eq!(efi_slices, vec!["é", "fi"]);

        // Word-boundary subsequence across multibyte characters.
        let cf = fuzzy_match_ranges(name, "CF");
        assert_eq!(cf, vec![0..1, 6..7]);
        assert_eq!(&name[cf[0].clone()], "c");
        assert_eq!(&name[cf[1].clone()], "f");

        // Unicode character whose lowercase expands to multiple codepoints ('İ' -> "i\u{307}").
        let city = "İstanbul";
        for q in ["is", "İs"] {
            let ranges = fuzzy_match_ranges(city, q);
            assert_eq!(ranges, vec![0..3]);
            assert!(city.is_char_boundary(ranges[0].start) && city.is_char_boundary(ranges[0].end));
            assert_eq!(&city[ranges[0].clone()], "İs");
        }
    }

    #[test]
    fn highlighted_job_preserves_full_text_and_applies_distinct_match_colors() {
        let p = theme::DARK;
        let font = egui::FontId::proportional(13.0);

        for (text, query, expected_marked) in [
            ("Toggle Line Comment", "tlc", vec!["T", "L", "C"]),
            ("café_file.rs", "éfi", vec!["é", "fi"]),
            ("café_file.rs", "", Vec::<&str>::new()),
            ("café_file.rs", "zzz", Vec::<&str>::new()),
        ] {
            let job = highlighted_job(text, query, font.clone(), p.dim, p.accent_text);
            assert_eq!(job.text, text);

            let mut rebuilt = String::new();
            let mut marked = Vec::new();
            for s in &job.sections {
                let slice = &job.text[s.byte_range.start.0..s.byte_range.end.0];
                rebuilt.push_str(slice);
                if s.format.color == p.accent_text {
                    assert_ne!(s.format.underline, egui::Stroke::NONE);
                    marked.push(slice);
                } else {
                    assert_eq!(s.format.color, p.dim);
                    assert_eq!(s.format.underline, egui::Stroke::NONE);
                }
            }
            assert_eq!(rebuilt, text);
            assert_eq!(marked, expected_marked);
        }
    }

    #[test]
    fn quick_open_path_highlighting_projects_matches_to_parent_and_filename() {
        let rel = "src/panels/palette.rs";
        let (name, name_off, parent, parent_off) = split_rel_path(rel);
        assert_eq!(name, "palette.rs");
        assert_eq!(parent, "src/panels");

        let rel_ranges = fuzzy_match_ranges(rel, "src pal");
        let parent_ranges = slice_ranges(&rel_ranges, parent_off, parent.len());
        let name_ranges = slice_ranges(&rel_ranges, name_off, name.len());
        assert_eq!(parent_ranges, vec![0..3]);
        assert_eq!(&parent[parent_ranges[0].clone()], "src");
        assert_eq!(name_ranges, vec![0..3]);
        assert_eq!(&name[name_ranges[0].clone()], "pal");

        // Windows backslash separator splits and projects identically.
        let win_rel = "src\\main.rs";
        let (w_name, w_name_off, w_parent, w_parent_off) = split_rel_path(win_rel);
        assert_eq!((w_name, w_parent), ("main.rs", "src"));
        let w_ranges = fuzzy_match_ranges(win_rel, "src main");
        assert_eq!(slice_ranges(&w_ranges, w_parent_off, w_parent.len()), vec![0..3]);
        assert_eq!(slice_ranges(&w_ranges, w_name_off, w_name.len()), vec![0..4]);
    }

    #[test]
    fn paint_gear_icon_and_hover_rebind_gear_queue_pending_rebind_without_running_command() {
        use egui::{epaint::Shape, Event, PointerButton, Pos2, RawInput, Rect};

        fn collect_gear_shapes(shape: &Shape, circles: &mut Vec<Pos2>, segments: &mut usize, texts: &mut usize) {
            match shape {
                Shape::Circle(c) => circles.push(c.center),
                Shape::LineSegment { .. } => *segments += 1,
                Shape::Text(_) => *texts += 1,
                Shape::Vec(v) => v.iter().for_each(|s| collect_gear_shapes(s, circles, segments, texts)),
                _ => {}
            }
        }

        // Direct geometry check: outer circle + inner cutout + 6 spokes, zero text glyphs.
        let icon_ctx = egui::Context::default();
        let mut icon_out = icon_ctx.run_ui(RawInput::default(), |ui| {
            paint_gear_icon(ui.painter(), egui::pos2(24.0, 24.0), theme::DARK.dim);
        });
        icon_out.textures_delta.clear();
        let (mut circles, mut segments, mut texts) = (Vec::new(), 0usize, 0usize);
        for s in &icon_out.shapes {
            collect_gear_shapes(&s.shape, &mut circles, &mut segments, &mut texts);
        }
        assert_eq!(circles.len(), 2, "expected outer ring and inner cutout");
        assert_eq!(segments, 6, "expected 6 spoke ticks");
        assert_eq!(texts, 0, "gear icon must use egui::Painter, not font glyphs");

        // Built-in commands are rebindable; extension and snippet commands are excluded.
        assert!(can_rebind_command(Command::Save));
        assert!(!can_rebind_command(Command::Extension(1)));
        assert!(!can_rebind_command(Command::Snippet(1)));

        // Interactive palette check: hover an unselected built-in row, click its gear -> closes & queues rebind.
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let mut st = PaletteState::default();
        assert_eq!(st.take_pending_rebind(), None);
        st.open_with(">");
        let mut actions = Actions::new();

        // Frame 1: measure & anchor the floating palette Window.
        let mut out1 = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| {
            show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions);
        });
        out1.textures_delta.clear();

        // Frame 2: settled layout; selected row 0 paints its gear icon.
        let mut out2 = ctx.run_ui(RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| {
            show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions);
        });
        out2.textures_delta.clear();
        let mut row0_circles = Vec::new();
        for s in &out2.shapes {
            collect_gear_shapes(&s.shape, &mut row0_circles, &mut 0, &mut 0);
        }
        let row0_gear = *row0_circles.first().expect("selected built-in command row should paint gear icon");
        assert!(st.cached_cmds.len() >= 2);
        let row1_cmd = st.cached_cmds[1].command;
        assert!(can_rebind_command(row1_cmd));
        let row1_gear = egui::pos2(row0_gear.x, row0_gear.y + 30.0);

        // Frame 3: hover row 1 so its gear button appears and registers on top of the row.
        let mut out3 = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                focused: true,
                events: vec![Event::PointerMoved(row1_gear)],
                ..Default::default()
            },
            |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions),
        );
        out3.textures_delta.clear();
        let mut hovered_circles = Vec::new();
        for s in &out3.shapes {
            collect_gear_shapes(&s.shape, &mut hovered_circles, &mut 0, &mut 0);
        }
        assert!(
            hovered_circles.iter().any(|c| c.distance(row1_gear) < 1.0),
            "hovered built-in row should paint its gear icon: {hovered_circles:?}"
        );

        // Frame 4: click row 1's gear -> sets pending_rebind, closes palette, does NOT run the command.
        let click = |pressed| Event::PointerButton {
            pos: row1_gear,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut out4 = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                focused: true,
                events: vec![Event::PointerMoved(row1_gear), click(true), click(false)],
                ..Default::default()
            },
            |ui| show(ui.ctx(), &mut st, None, None, &[], &[], &mut actions),
        );
        out4.textures_delta.clear();

        assert!(!st.open, "clicking the gear must close the palette");
        assert!(actions.is_empty(), "clicking the gear must not run the command: {actions:?}");
        assert_eq!(st.take_pending_rebind(), Some(row1_cmd));
        assert_eq!(st.take_pending_rebind(), None, "take_pending_rebind must drain the queued command");
    }

    #[test]
    fn parses_line_col_and_file_line_col_and_view_mode() {
        assert_eq!(parse_line_col("42"), Some((42, None)));
        assert_eq!(parse_line_col("42:7"), Some((42, Some(7))));
        assert_eq!(parse_line_col("0:5"), None);
        assert_eq!(split_file_line_col("src/main.rs:12"), ("src/main.rs", Some((12, None))));
        assert_eq!(split_file_line_col("src/main.rs:12:5"), ("src/main.rs", Some((12, Some(5)))));
        assert_eq!(split_file_line_col("src/main.rs"), ("src/main.rs", None));
        assert_eq!(resolve_mode(PaletteMode::Files, "view out"), (ActiveMode::Views, "out"));
        let views = matching_views("out");
        assert!(views.iter().any(|v| v.id == "outline"));
    }
}
