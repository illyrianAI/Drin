//! Editor buffer bridge (`EditorBridge`) and open-tab tools.
//!
//! All open-tab reads and edits flow through `EditorBridge` so the UI thread owns the rope buffer
//! and applies every edit as a single atomic `Ctrl+Z` undo step without ever clobbering unsaved text.

use crate::checkpoint::SnapshotBudget;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTabInfo {
    pub tab_id: u64,
    pub revision: u64,
    pub title: String,
    pub path: Option<PathBuf>,
    pub language: String,
    pub line_count: usize,
    pub char_count: usize,
    pub dirty: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabReadResult {
    pub tab: OpenTabInfo,
    // A cheap immutable rope snapshot. Worker-side readers request only their
    // excerpt. Edit previews have a separate, explicit full-text path.
    pub buffer: editor_core::Buffer,
    pub selection: Option<std::ops::Range<usize>>,
    pub caret: usize,
}

pub(crate) fn check_edit_size(bytes: usize) -> Result<(), String> {
    if bytes > 32 * 1024 * 1024 {
        return Err("Replacement exceeds the 32 MiB edit limit.".into());
    }
    Ok(())
}

impl TabReadResult {
    // Validate the source before flattening even a single byte. For local
    // cursor edits, the preview can share the untouched rope with the tab.
    pub(super) fn preview_edit(&self, op: &TabEditOp) -> Result<String, String> {
        check_edit_size(self.buffer.len())?;
        let after = match op {
            TabEditOp::ReplaceSelection { new_text } | TabEditOp::InsertAtCaret { new_text } => {
                check_edit_size(new_text.len())?;
                let mut range = self.caret..self.caret;
                if let (TabEditOp::ReplaceSelection { .. }, Some(selected)) = (op, &self.selection) {
                    range = selected.clone();
                }
                let mut preview = self.buffer.clone();
                preview.replace_normalizing(range, new_text);
                preview
            }
            TabEditOp::ReplaceAll { new_text } => {
                check_edit_size(new_text.len())?;
                editor_core::Buffer::from_text_normalizing(new_text)
            }
            _ => {
                let before = self.buffer.slice_string(0..self.buffer.len());
                editor_core::Buffer::from_text_normalizing(&apply_edit_op_to_string(&before, op)?)
            }
        };
        Ok(format!("Tab #{} · {}\n{}", self.tab.tab_id, self.tab.title, buffer_diff_preview(&self.buffer, &after)))
    }

    pub(super) fn numbered(&self, start: Option<usize>, end: Option<usize>, limit: usize) -> (usize, usize, String) {
        let buf = &self.buffer;
        let total = buf.len_lines();
        // Match str::lines for the tools, including the treatment of a final LF.
        let count = if total > 1 && buf.line_start(total - 1) == buf.len() { total - 1 } else { total };
        let first = start.unwrap_or(1).clamp(1, count);
        let last = end.unwrap_or(count).clamp(first, count);
        let from = buf.line_start(first - 1);
        // Four bytes of lookahead keep truncation detectable for multibyte text.
        let until = buf.line_start(last).min(from.saturating_add(limit).saturating_add(4));
        numbered_lines(buf.slice_string(from..until).lines(), first, limit)
    }

    pub(crate) fn excerpt(&self, range: std::ops::Range<usize>, limit: usize) -> String {
        let end = range.end.min(range.start.saturating_add(limit));
        let mut result = self.buffer.slice_string(range.start..end);
        if end < range.end {
            result.push_str("\n... [truncated]");
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabEditOp {
    /// Replace exact unique substring `old_text` with `new_text` (or all occurrences when `replace_all` is true).
    ReplaceText { old_text: String, new_text: String, replace_all: bool },
    /// Replace 1-based inclusive line range `start_line..=end_line` with `new_text`.
    ReplaceLines { start_line: usize, end_line: usize, new_text: String },
    /// Replace entire document contents.
    ReplaceAll { new_text: String },
    /// Replace current selection (or insert at caret when selection is empty).
    ReplaceSelection { new_text: String },
    /// Insert text at the current caret without overwriting a selection.
    InsertAtCaret { new_text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabEditOutcome {
    pub tab_id: u64,
    pub revision: u64,
    pub title: String,
    pub before_text: editor_core::Buffer,
    pub unified_diff: String,
    pub changed: bool,
}

impl TabEditOutcome {
    pub(super) fn record(&self, checkpoint: &mut crate::checkpoint::TurnCheckpoint) {
        if self.changed {
            checkpoint.record_tab_before_change(self.tab_id, self.revision, self.before_text.clone());
        }
    }
}

/// Thread-safe bridge allowing `crates/agent` workers to inspect and edit open Drin tabs safely.
pub trait EditorBridge: Send + Sync {
    fn list_open_tabs(&self) -> Result<Vec<OpenTabInfo>, String>;
    fn read_tab(&self, tab_id: Option<u64>) -> Result<TabReadResult, String>;
    fn read_open_path(&self, path: &Path) -> Result<Option<TabReadResult>, String>;
    fn edit_tab(&self, tab_id: Option<u64>, op: TabEditOp, budget: SnapshotBudget) -> Result<TabEditOutcome, String>;
    fn edit_open_path(
        &self,
        path: &Path,
        op: TabEditOp,
        budget: SnapshotBudget,
    ) -> Result<Option<TabEditOutcome>, String>;
    fn create_tab(&self, title: Option<String>, content: String) -> Result<OpenTabInfo, String>;
}

/// Computes a bounded unified diff between `before` and `after` using `editor_core::diff::unified`.
pub fn unified_diff_preview(before: &str, after: &str) -> String {
    let old_buf = editor_core::Buffer::from_text(before);
    let new_buf = editor_core::Buffer::from_text(after);
    buffer_diff_preview(&old_buf, &new_buf)
}

pub fn buffer_diff_preview(before: &editor_core::Buffer, after: &editor_core::Buffer) -> String {
    match editor_core::diff::unified(before, after, 2) {
        Ok(diff) if !diff.is_empty() => truncate_utf8(&diff, 12 * 1024),
        Ok(_) => "(no textual changes)".into(),
        Err(_) => format!(
            "--- before ({} bytes)\n+++ after ({} bytes)\n(diff omitted: change exceeded diff budget)",
            before.len(),
            after.len()
        ),
    }
}

/// Applies `op` to a full UTF-8 document string (shared by tests and buffer-first helpers).
pub fn apply_edit_op_to_string(text: &str, op: &TabEditOp) -> Result<String, String> {
    match op {
        TabEditOp::ReplaceAll { new_text } => {
            check_edit_size(new_text.len())?;
            Ok(new_text.clone())
        }
        TabEditOp::ReplaceText { old_text, new_text, replace_all } => {
            if old_text.is_empty() {
                return Err("`old_text` must not be empty".into());
            }
            let count = text.matches(old_text.as_str()).count();
            if count == 0 {
                return Err("Could not find exact `old_text` in document".into());
            }
            if count > 1 && !replace_all {
                return Err(format!(
                    "`old_text` matched {count} times; provide more surrounding context or set `replace_all: true`"
                ));
            }
            // Refuse multiplicative expansion before str::replace allocates
            // the output, including for previews generated before approval.
            let growth = new_text.len().saturating_sub(old_text.len()).saturating_mul(count);
            check_edit_size(text.len().saturating_add(growth))?;
            if *replace_all {
                Ok(text.replace(old_text.as_str(), new_text))
            } else {
                Ok(text.replacen(old_text.as_str(), new_text, 1))
            }
        }
        TabEditOp::ReplaceLines { start_line, end_line, new_text } => {
            check_edit_size(new_text.len())?;
            if *start_line == 0 || *end_line < *start_line {
                return Err(format!("Invalid line range {start_line}..={end_line} (lines are 1-based)"));
            }
            if text.is_empty() {
                if *start_line > 1 {
                    return Err(format!("`start_line` {start_line} is out of range for an empty document"));
                }
                return Ok(new_text.clone());
            }
            let mut left = 0;
            let mut right = 0;
            let mut count = 0;
            for line in text.split_inclusive('\n') {
                count += 1;
                if count == *start_line {
                    left = right;
                }
                right += line.len();
                if count == *end_line {
                    break;
                }
            }
            if count < *end_line {
                return Err(format!(
                    "Line range {start_line}..={end_line} is out of range (document has {count} line(s))"
                ));
            }
            let separator = !new_text.is_empty() && !new_text.ends_with('\n') && right < text.len();
            let size =
                (text.len() - (right - left)).saturating_add(new_text.len()).saturating_add(usize::from(separator));
            check_edit_size(size)?;
            let mut out = String::with_capacity(size);
            out.push_str(&text[..left]);
            out.push_str(new_text);
            if separator {
                out.push('\n');
            }
            out.push_str(&text[right..]);
            Ok(out)
        }
        TabEditOp::ReplaceSelection { new_text } | TabEditOp::InsertAtCaret { new_text } => {
            check_edit_size(text.len().saturating_add(new_text.len()))?;
            let mut out = text.to_owned();
            out.push_str(new_text);
            Ok(out)
        }
    }
}

pub fn slice_lines_numbered(
    text: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
    max_bytes: usize,
) -> (usize, usize, String) {
    let mut iter = text.lines();
    let mut first = 1;
    let Some(mut current) = iter.next() else { return (1, 1, String::new()) };
    while first < start_line.unwrap_or(1) {
        let Some(next) = iter.next() else { break };
        current = next;
        first += 1;
    }
    let count = end_line.unwrap_or(usize::MAX).max(first) - first + 1;
    numbered_lines(std::iter::once(current).chain(iter).take(count), first, max_bytes)
}

fn numbered_lines<'a>(lines: impl Iterator<Item = &'a str>, first: usize, max_bytes: usize) -> (usize, usize, String) {
    use std::fmt::Write;
    let mut out = String::new();
    let mut actual = first;
    for (index, line) in lines.enumerate() {
        let number = first + index;
        let previous = out.len();
        let _ = write!(out, "{number:>4} | ");
        if out.len().saturating_add(line.len()).saturating_add(1) > max_bytes {
            out.truncate(previous);
            const NOTE: &str = "... [truncated; pass start_line/end_line to read more]\n";
            out.push_str(&NOTE[..NOTE.len().min(max_bytes.saturating_sub(previous))]);
            break;
        }
        out.push_str(line);
        out.push('\n');
        actual = number;
    }
    (first, actual, out)
}

pub fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_owned();
    out.push_str("\n... [truncated]");
    out
}

/// No-op editor bridge used when running headless without open tabs.
pub struct NullEditorBridge;

impl EditorBridge for NullEditorBridge {
    fn list_open_tabs(&self) -> Result<Vec<OpenTabInfo>, String> {
        Ok(Vec::new())
    }
    fn read_tab(&self, _: Option<u64>) -> Result<TabReadResult, String> {
        Err("No open editor tab available".into())
    }
    fn read_open_path(&self, _: &Path) -> Result<Option<TabReadResult>, String> {
        Ok(None)
    }
    fn edit_tab(&self, _: Option<u64>, _: TabEditOp, _: SnapshotBudget) -> Result<TabEditOutcome, String> {
        Err("No open editor tab available".into())
    }
    fn edit_open_path(&self, _: &Path, _: TabEditOp, _: SnapshotBudget) -> Result<Option<TabEditOutcome>, String> {
        Ok(None)
    }
    fn create_tab(&self, _: Option<String>, _: String) -> Result<OpenTabInfo, String> {
        Err("Cannot create tabs without an active editor window".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_replacement_expansion_before_building_the_diff() {
        assert!(check_edit_size(32 * 1024 * 1024).is_ok());
        assert!(check_edit_size(32 * 1024 * 1024 + 1).is_err());
        assert!(check_edit_size(usize::MAX).is_err());
        let op = TabEditOp::ReplaceText { old_text: "x".into(), new_text: "y".repeat(8192), replace_all: true };
        assert!(apply_edit_op_to_string(&"x".repeat(8192), &op).is_err());
    }

    #[test]
    fn indexed_and_streamed_reads_have_matching_line_numbers_and_limits() {
        let mut res = TabReadResult {
            tab: OpenTabInfo {
                tab_id: 1,
                revision: 3,
                title: String::new(),
                path: None,
                language: String::new(),
                line_count: 1,
                char_count: 0,
                dirty: true,
                active: true,
            },

            buffer: editor_core::Buffer::new(),
            selection: None,
            caret: 0,
        };
        for text in ["", "\n", "é漢\n\nβ", "a\nb\nc\n", "a\n\n", &"β".repeat(1024 * 1024)] {
            res.buffer = editor_core::Buffer::from_text(text);
            for start in [0, 1, 2, 3, usize::MAX] {
                for end in [None, Some(1), Some(2), Some(usize::MAX)] {
                    let actual = res.numbered(Some(start), end, 64);
                    assert_eq!(actual, slice_lines_numbered(text, Some(start), end, 64));
                    assert!(actual.2.len() <= 64);
                }
            }
        }
        assert_eq!(res.excerpt(0..res.buffer.len(), 3), "β\n... [truncated]");
    }

    #[test]
    fn applies_text_and_line_edits_with_diff_preview() {
        let src = "line 1\nline 2\nline 3\n";
        let updated = apply_edit_op_to_string(
            src,
            &TabEditOp::ReplaceText { old_text: "line 2".into(), new_text: "LINE TWO".into(), replace_all: false },
        )
        .unwrap();
        assert_eq!(updated, "line 1\nLINE TWO\nline 3\n");
        let diff = unified_diff_preview(src, &updated);
        assert!(diff.contains("-line 2") && diff.contains("+LINE TWO"));

        let lined = apply_edit_op_to_string(
            src,
            &TabEditOp::ReplaceLines { start_line: 2, end_line: 3, new_text: "replaced".into() },
        )
        .unwrap();
        assert_eq!(lined, "line 1\nreplaced");
    }

    #[test]
    fn edit_op_rejects_missing_ambiguous_out_of_range_and_truncates_utf8_safely() {
        let src = "foo\nbar\nfoo\n";

        // Empty old_text
        assert!(apply_edit_op_to_string(
            src,
            &TabEditOp::ReplaceText { old_text: String::new(), new_text: "x".into(), replace_all: false }
        )
        .is_err());

        // Missing old_text
        assert!(apply_edit_op_to_string(
            src,
            &TabEditOp::ReplaceText { old_text: "absent".into(), new_text: "x".into(), replace_all: false }
        )
        .unwrap_err()
        .contains("Could not find"));

        // Ambiguous multiple matches when replace_all = false
        assert!(apply_edit_op_to_string(
            src,
            &TabEditOp::ReplaceText { old_text: "foo".into(), new_text: "baz".into(), replace_all: false }
        )
        .unwrap_err()
        .contains("matched 2 times"));

        // Succeeds when replace_all = true
        assert_eq!(
            apply_edit_op_to_string(
                src,
                &TabEditOp::ReplaceText { old_text: "foo".into(), new_text: "baz".into(), replace_all: true }
            )
            .unwrap(),
            "baz\nbar\nbaz\n"
        );

        // Out-of-range / invalid start_line and end_line
        for (s, e) in [(0, 1), (3, 2), (4, 4), (2, 5)] {
            assert!(
                apply_edit_op_to_string(
                    src,
                    &TabEditOp::ReplaceLines { start_line: s, end_line: e, new_text: "x".into() }
                )
                .is_err(),
                "expected ReplaceLines({s}..={e}) to fail"
            );
        }
        assert!(apply_edit_op_to_string(
            "",
            &TabEditOp::ReplaceLines { start_line: 2, end_line: 2, new_text: "x".into() }
        )
        .is_err());
        assert_eq!(
            apply_edit_op_to_string("", &TabEditOp::ReplaceLines { start_line: 1, end_line: 1, new_text: "ok".into() })
                .unwrap(),
            "ok"
        );

        // Multi-byte UTF-8 boundary truncation never panics across every byte boundary.
        let utf8 = "a🚀日本語b"; // 'a'(1) + '🚀'(4) + '日'(3) + '本'(3) + '語'(3) + 'b'(1)
        for max in 0..=utf8.len() + 2 {
            let t = truncate_utf8(utf8, max);
            if max >= utf8.len() {
                assert_eq!(t, utf8);
            } else {
                assert!(t.ends_with("... [truncated]"));
                let prefix = t.strip_suffix("\n... [truncated]").unwrap();
                assert!(prefix.len() <= max);
                assert!(utf8.starts_with(prefix));
            }
        }
    }
}
