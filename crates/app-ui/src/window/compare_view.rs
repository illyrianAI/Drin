//! Side-by-side and inline comparison: the changed lines of two buffers with a few lines of context,
//! built once from a line diff and drawn with virtualised rows.

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
mod git_patch;
#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
mod staging;

mod render;
#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
pub use render::{show_docked, Dock};
pub use render::{show_with_escape, Request};

use editor_core::{diff, Buffer};

/// Unchanged lines kept around each change.
const CONTEXT: usize = 3;
/// Most rows kept; a comparison with more changes than this is cut off and says so.
pub const MAX_ROWS: usize = 20_000;
/// Longest line text kept (longer lines are cut with an ellipsis).
const MAX_LINE_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Same,
    Changed,
    Removed,
    Added,
    /// Skipped unchanged lines between two changes (or a Git `@@ ... @@` hunk header in `old`).
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    pub old: String,
    pub new: String,
}

pub struct CompareView {
    pub label: String,
    pub left_label: String,
    pub right_label: String,
    pub rows: Vec<Row>,
    /// Number of changed regions.
    pub changes: usize,
    pub truncated: bool,
    /// Widest line column count across both sides (for native horizontal scrolling).
    pub(super) widest: usize,
    /// Highest line number present across both sides (for dynamic gutter sizing).
    pub(super) max_line_no: usize,
    /// Toggle between Side-by-Side (`false`) and Inline (`true`) diff views.
    pub inline_mode: bool,
    /// When true, ignores leading/trailing and repeated ASCII whitespace differences.
    pub ignore_whitespace: bool,
    // Per-view channel prevents an old result from ever replacing a new comparison.
    rebuilding: Option<std::sync::mpsc::Receiver<Result<Self, String>>>,
    rebuild_error: Option<String>,
    /// Row indices marking the start of each change/hunk for Prev/Next Change navigation.
    pub(super) hunk_rows: Vec<usize>,
    /// Active hunk index for Prev/Next Change navigation.
    pub(super) current_hunk: usize,
    /// One-shot scroll target row index (in current display coordinates).
    pub(super) scroll_to_row: Option<usize>,
    /// Lazily-built row map for inline mode: `(source_row_index, is_new_side_for_changed)`.
    pub(super) inline_rows: Vec<(usize, bool)>,
    /// Working-tree file path when known (enables the "Open File" button in docked Git diffs).
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub file_path: Option<std::path::PathBuf>,
    /// The original inputs provide the unified diff on request.
    pub source: Source,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub staging: Option<staging::Staging>,
}

pub(super) fn widest_line(rows: &[Row]) -> usize {
    rows.iter()
        .filter(|r| r.kind != Kind::Gap)
        .flat_map(|r| [&r.old, &r.new])
        .map(|line| line.chars().map(|ch| if ch == '\t' { 4 } else { 1 }).sum())
        .max()
        .unwrap_or(0)
}

pub(super) fn max_line_no(rows: &[Row]) -> usize {
    rows.iter().flat_map(|r| [r.old_no, r.new_no]).flatten().max().unwrap_or(0)
}

pub enum Source {
    Buffers {
        old: Buffer,
        new: Buffer,
    },
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitPatch(String),
}

fn line_count(buf: &Buffer) -> usize {
    let n = buf.len_lines();
    if n > 0 && buf.line_len(n - 1) == 0 && buf.line_start(n - 1) == buf.len() {
        n - 1
    } else {
        n
    }
}

fn text(buf: &Buffer, line: usize) -> String {
    let t = buf.line_prefix(line, MAX_LINE_CHARS + 1);
    clipped(t.trim_end_matches(['\n', '\r']))
}

fn clipped(t: &str) -> String {
    match t.char_indices().nth(MAX_LINE_CHARS) {
        Some((cut, _)) => format!("{}…", &t[..cut]),
        None => t.to_owned(),
    }
}

impl CompareView {
    pub(super) fn ensure_inline_rows(&mut self) {
        if !self.inline_rows.is_empty() || self.rows.is_empty() {
            return;
        }
        self.inline_rows.reserve(self.rows.len());
        for (idx, row) in self.rows.iter().enumerate() {
            match row.kind {
                Kind::Changed => {
                    self.inline_rows.push((idx, false));
                    self.inline_rows.push((idx, true));
                }
                _ => self.inline_rows.push((idx, false)),
            }
        }
    }

    pub fn build(label: &str, old: &Buffer, new: &Buffer) -> Result<Self, diff::DiffError> {
        Self::build_with_options(label, old, new, false)
    }

    pub fn build_with_options(
        label: &str,
        old: &Buffer,
        new: &Buffer,
        ignore_whitespace: bool,
    ) -> Result<Self, diff::DiffError> {
        let hunks = if ignore_whitespace {
            let norm_old = normalize_ws_buffer(old);
            let norm_new = normalize_ws_buffer(new);
            diff::diff(&norm_old, &norm_new)?
        } else {
            diff::diff(old, new)?
        };
        let (n_old, n_new) = (line_count(old), line_count(new));
        let mut rows = Vec::new();
        let mut hunk_rows = Vec::with_capacity(hunks.len());
        let mut truncated = false;
        // `done` = first old line not yet emitted; new lines follow by the running offset.
        let mut done = 0usize;
        let mut offset = 0isize; // new line = old line + offset in unchanged regions
        let same = |rows: &mut Vec<Row>, o: usize, offset: isize| {
            let n = (o as isize + offset) as usize;
            rows.push(Row {
                kind: Kind::Same,
                old_no: Some(o + 1),
                new_no: Some(n + 1),
                old: text(old, o),
                new: text(new, n),
            });
        };
        'outer: for h in &hunks {
            let start = h.old.start.saturating_sub(CONTEXT).max(done);
            if start > done && !rows.is_empty() {
                rows.push(Row { kind: Kind::Gap, old_no: None, new_no: None, old: String::new(), new: String::new() });
            }
            for o in start..h.old.start {
                same(&mut rows, o, offset);
            }
            if rows.len() < MAX_ROWS {
                hunk_rows.push(rows.len());
            }
            let (a, b) = (h.old.len(), h.new.len());
            for k in 0..a.max(b) {
                if rows.len() >= MAX_ROWS {
                    truncated = true;
                    break 'outer;
                }
                let (o, n) = (h.old.start + k, h.new.start + k);
                let (has_o, has_n) = (k < a, k < b);
                rows.push(Row {
                    kind: match (has_o, has_n) {
                        (true, true) => Kind::Changed,
                        (true, false) => Kind::Removed,
                        _ => Kind::Added,
                    },
                    old_no: has_o.then_some(o + 1),
                    new_no: has_n.then_some(n + 1),
                    old: if has_o { text(old, o) } else { String::new() },
                    new: if has_n { text(new, n) } else { String::new() },
                });
            }
            done = h.old.end;
            offset = h.new.end as isize - h.old.end as isize;
        }
        if !truncated {
            for o in done..(done + CONTEXT).min(n_old) {
                if (o as isize + offset) as usize >= n_new {
                    break;
                }
                same(&mut rows, o, offset);
            }
        }
        let widest = widest_line(&rows);
        let max_line_no = max_line_no(&rows);
        Ok(Self {
            label: label.to_owned(),
            left_label: crate::i18n::tr("compare.original", "Original").into_owned(),
            right_label: crate::i18n::tr("compare.modified", "Modified").into_owned(),
            rows,
            changes: hunks.len(),
            truncated,
            widest,
            max_line_no,
            inline_mode: false,
            ignore_whitespace,
            hunk_rows,
            current_hunk: 0,
            scroll_to_row: None,
            inline_rows: Vec::new(),
            rebuilding: None,
            rebuild_error: None,
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            file_path: None,
            source: Source::Buffers { old: old.clone(), new: new.clone() },
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            staging: None,
        })
    }

    fn toggle_whitespace(&mut self, ctx: &egui::Context) {
        if self.rebuilding.is_some() {
            return;
        }
        #[allow(irrefutable_let_patterns)]
        let Source::Buffers { old, new } = &self.source
        else {
            return;
        };
        let (old, new) = (old.clone(), new.clone());
        let label = self.label.clone();
        let mode = !self.ignore_whitespace;
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let ctx = ctx.clone();
        self.rebuild_error = None;
        match std::thread::Builder::new().name("drin-compare-whitespace".into()).spawn(move || {
            let result = Self::build_with_options(&label, &old, &new, mode).map_err(|e| format!("Cannot compare: {e}"));
            let _ = send.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => self.rebuilding = Some(receive),
            Err(e) => self.rebuild_error = Some(format!("Cannot start comparison: {e}")),
        }
    }

    fn poll_rebuild(&mut self) {
        let Some(receive) = &self.rebuilding else { return };
        match receive.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => self.rebuild_error = Some("Comparison stopped".into()),
            Ok(Err(message)) => self.rebuild_error = Some(message),
            Ok(Ok(mut rebuilt)) => {
                rebuilt.inline_mode = self.inline_mode;
                *self = rebuilt;
            }
        }
        self.rebuilding = None;
    }
}

fn normalize_ws_buffer(buf: &Buffer) -> Buffer {
    let mut out = String::with_capacity(buf.len());
    for line_idx in 0..line_count(buf) {
        let raw = buf.line_text(line_idx);
        let mut prev_ws = false;
        for ch in raw.trim().chars() {
            if ch == ' ' || ch == '\t' {
                if !prev_ws {
                    out.push(' ');
                    prev_ws = true;
                }
            } else {
                out.push(ch);
                prev_ws = false;
            }
        }
        out.push('\n');
    }
    Buffer::from_text(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(s: &str) -> Buffer {
        Buffer::from_text(s)
    }

    #[test]
    fn changed_added_and_removed_lines_are_aligned_with_context_and_numbers() {
        let old = buf("a\nb\nc\nd\ne\nf\ng\nh\n");
        let new = buf("a\nb\nC\nd\ne\nf\ng\nh\nextra\n");
        let v = CompareView::build("t", &old, &new).unwrap();
        assert_eq!(v.changes, 2);
        let changed: Vec<_> = v.rows.iter().filter(|r| r.kind != Kind::Same && r.kind != Kind::Gap).collect();
        assert_eq!(changed[0].kind, Kind::Changed);
        assert_eq!((changed[0].old.as_str(), changed[0].new.as_str()), ("c", "C"));
        assert_eq!((changed[0].old_no, changed[0].new_no), (Some(3), Some(3)));
        assert_eq!(changed[1].kind, Kind::Added);
        assert_eq!((changed[1].old_no, changed[1].new_no), (None, Some(9)));
        assert_eq!(changed[1].new, "extra");
    }

    #[test]
    fn ignore_whitespace_hides_ws_only_changes_and_preserves_real_changes() {
        let old = buf("  hello   world\nkeep\nfoo\n");
        let new = buf("hello world\nkeep\nbar\n");
        let mut v = CompareView::build("t", &old, &new).unwrap();
        assert_eq!(v.changes, 2);
        v.toggle_whitespace(&egui::Context::default());
        assert!(!v.ignore_whitespace);
        v.inline_mode = true;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while v.rebuilding.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            v.poll_rebuild();
        }
        assert!(v.ignore_whitespace && v.inline_mode);
        assert_eq!(v.changes, 1);
        let changed: Vec<_> = v.rows.iter().filter(|r| r.kind == Kind::Changed).collect();
        assert_eq!(changed.len(), 1);
        assert_eq!((changed[0].old.as_str(), changed[0].new.as_str()), ("foo", "bar"));
    }

    #[test]
    fn far_apart_changes_are_separated_by_a_gap_and_identical_texts_have_no_changes() {
        let lines = |change: &[usize]| -> String {
            (0..40).map(|i| if change.contains(&i) { format!("X{i}\n") } else { format!("l{i}\n") }).collect()
        };
        let v = CompareView::build("t", &buf(&lines(&[])), &buf(&lines(&[2, 30]))).unwrap();
        assert_eq!(v.changes, 2);
        assert!(v.rows.iter().any(|r| r.kind == Kind::Gap));
        assert!(v.rows.len() < 20, "only changes and context are kept, not 40 lines");
        let same = CompareView::build("t", &buf("a\nb\n"), &buf("a\nb\n")).unwrap();
        assert_eq!(same.changes, 0);
    }

    #[test]
    fn removed_lines_have_no_new_side_and_very_long_lines_are_cut() {
        let long = "x".repeat(1000);
        let v = CompareView::build("t", &buf(&format!("keep\n{long}\n")), &buf("keep\n")).unwrap();
        let removed = v.rows.iter().find(|r| r.kind == Kind::Removed).unwrap();
        assert_eq!((removed.old_no, removed.new_no), (Some(2), None));
        assert!(removed.old.chars().count() <= MAX_LINE_CHARS + 1 && removed.old.ends_with('…'));
    }

    #[test]
    fn huge_single_line_uses_bounded_prefix_without_copying_whole_line() {
        let _serial = perfkit::serial();
        let line_a = format!("A{}", "x".repeat(2 * 1024 * 1024));
        let line_b = format!("B{}", "x".repeat(2 * 1024 * 1024));
        let old = buf(&line_a);
        let new = buf(&line_b);
        let (v, stats) = perfkit::measure(|| CompareView::build("huge", &old, &new).unwrap());
        assert_eq!(v.changes, 1);
        assert_eq!(v.rows.len(), 1);
        assert_eq!(v.rows[0].kind, Kind::Changed);
        assert_eq!(v.rows[0].old.chars().count(), MAX_LINE_CHARS + 1);
        assert!(v.rows[0].old.starts_with("Axxx") && v.rows[0].old.ends_with('…'));
        assert!(v.rows[0].new.starts_with("Bxxx") && v.rows[0].new.ends_with('…'));
        assert!(
            stats.peak_extra < 512 * 1024,
            "building CompareView on 2 MiB single lines must stay bounded, peaked at {} bytes",
            stats.peak_extra
        );
    }

    #[test]
    fn show_with_escape_respects_allow_escape_and_renders_native_scroll_for_long_lines() {
        let long_old = format!("old_{}", "a".repeat(180));
        let long_new = format!("new_{}", "b".repeat(180));
        let mut view = CompareView::build("a → b", &buf(&long_old), &buf(&long_new)).unwrap();
        assert!(view.widest >= 184);
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx, &app_io::Settings::default());
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let input = |events| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 400.0))),
            focused: true,
            events,
            ..Default::default()
        };
        // With allow_escape = false, Escape must NOT close the Compare window.
        let mut req = Request::Close;
        let mut out = ctx.run_ui(input(vec![esc.clone()]), |ui| {
            req = show_with_escape(ui.ctx(), &mut view, false);
        });
        assert_eq!(req, Request::None);
        // Second frame paints the Window body; verify inline/side-by-side toggle & pane headers render without the legacy slider.
        let mut texts = Vec::new();
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        out.textures_delta.clear();
        let mut out2 = ctx.run_ui(input(vec![]), |ui| {
            req = show_with_escape(ui.ctx(), &mut view, false);
        });
        out2.shapes.iter().for_each(|s| collect(&s.shape, &mut texts));
        out2.textures_delta.clear();
        assert!(
            !texts.iter().any(|t| t == "Horizontal scroll"),
            "legacy horizontal slider should be removed: {texts:?}"
        );
        assert!(texts.iter().any(|t| t == "Original"), "expected pane header label: {texts:?}");

        // With allow_escape = true (and `show`), Escape closes the Compare window.
        let mut out3 = ctx.run_ui(input(vec![esc]), |ui| {
            req = show_with_escape(ui.ctx(), &mut view, true);
        });
        out3.textures_delta.clear();
        assert_eq!(req, Request::Close);
    }
}
