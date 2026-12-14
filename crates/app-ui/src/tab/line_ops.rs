//! Line commands (duplicate, move, delete, join, comment, indent, …) applied as one undo step each.

use super::Tab;
use editor_core::{lines, Selection};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineOp {
    Duplicate,
    MoveUp,
    MoveDown,
    Delete,
    InsertBelow,
    InsertAbove,
    Join,
    ToggleComment,
    Indent,
    Unindent,
}

/// Line-comment marker for the tab's language: an extension language's own token first, then the file extension,
/// then the format.
pub fn comment_prefix(ext: Option<&str>, format_id: &str) -> std::borrow::Cow<'static, str> {
    let contributed = ext.and_then(formats::languages::by_extension).and_then(|l| l.line_comment.clone());
    match contributed {
        Some(token) => std::borrow::Cow::Owned(token),
        None => std::borrow::Cow::Borrowed(builtin_comment_prefix(ext, format_id)),
    }
}

fn builtin_comment_prefix(ext: Option<&str>, format_id: &str) -> &'static str {
    match ext.map(str::to_ascii_lowercase).as_deref() {
        Some(
            "rs" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "hpp" | "cc" | "java" | "go" | "cs" | "swift",
        ) => "//",
        Some("py" | "sh" | "bash" | "rb" | "pl" | "toml" | "yaml" | "yml" | "conf" | "env" | "gitignore") => "#",
        Some("ini" | "cfg" | "properties") => ";",
        Some("sql" | "lua") => "--",
        _ => match format_id {
            "jsonc" => "//",
            "toml" | "yaml" => "#",
            "ini" => ";",
            _ => "#",
        },
    }
}

impl Tab {
    /// Applies a line operation to the current selection. Returns false when there was nothing to do.
    pub fn line_op(&mut self, op: LineOp, comment: &str, options: app_io::editor_settings::EditorOverrides) -> bool {
        if self.native_doc.is_some() {
            return false;
        }
        let len = self.doc.buffer().len();
        let sel = Selection { anchor: self.caret.start.min(len), head: self.caret.end.min(len) };
        let buf = self.doc.buffer();
        let width = options.tab_width.unwrap_or(app_io::editor_settings::DEFAULT_TAB_WIDTH);
        let edit = match op {
            LineOp::Duplicate => lines::duplicate(buf, &sel),
            LineOp::MoveUp => lines::move_lines(buf, &sel, true),
            LineOp::MoveDown => lines::move_lines(buf, &sel, false),
            LineOp::Delete => lines::delete(buf, &sel),
            LineOp::InsertBelow => lines::insert_line_below(buf, &sel),
            LineOp::InsertAbove => lines::insert_line_above(buf, &sel),
            LineOp::Join => lines::join(buf, &sel),
            LineOp::ToggleComment => lines::toggle_comment(buf, &sel, comment),
            LineOp::Indent => lines::indent(buf, &sel, options.indentation.unwrap_or_default().unit(width)),
            LineOp::Unindent => lines::unindent(buf, &sel, usize::from(width)),
        };
        let Some(edit) = edit else { return false };
        if !self.allows_input(edit.text.len(), edit.range.len()) {
            return false;
        }
        self.doc.replace_range(edit.range, &edit.text);
        self.after_line_edit(edit.select);
        true
    }

    /// Keep save-time trimming independent of the optional text-tools extension.
    pub fn trim_trailing(&mut self) -> bool {
        self.apply_text_transform(lines::trim_trailing)
    }

    /// Converts leading indentation across the whole document as one undo step. Returns false when unchanged.
    pub fn convert_indentation(&mut self, to_spaces: bool, tab_width: u8) -> bool {
        self.apply_text_transform(|text| convert_indentation(text, to_spaces, tab_width))
    }

    fn apply_text_transform(&mut self, transform: impl FnOnce(&str) -> String) -> bool {
        if self.native_doc.is_some() {
            return false;
        }
        if self.doc.buffer().len() > lines::MAX_LINE_EDIT_BYTES
            || self.doc.buffer().len_lines() > lines::MAX_LINE_EDIT_COUNT
        {
            return false;
        }
        let text = self.doc.to_text();
        let out = transform(&text);
        if out == text {
            return false;
        }
        if !self.allows_input(out.len(), text.len()) {
            return false;
        }
        let at = self.caret.end.min(out.len());
        let at = (0..=at).rev().find(|i| out.is_char_boundary(*i)).unwrap_or(0);
        self.replace_text(&out);
        self.pending_select = Some(at..at);
        self.request_scroll();
        true
    }

    /// Replaces `range` with text an extension returned, as one undo step within the edit budget, and selects the
    /// result. False (and no change) when the range is no longer valid or the result does not fit.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    pub fn apply_extension_edit(&mut self, range: std::ops::Range<usize>, text: &str) -> bool {
        let buf = self.doc.buffer();
        let valid = range.start <= range.end
            && range.end <= buf.len()
            && buf.is_char_boundary(range.start)
            && buf.is_char_boundary(range.end);
        let unchanged = valid && range.len() == text.len() && buf.slice_string(range.clone()) == text;
        if !valid || !self.allows_input(text.len(), range.len()) {
            return false;
        }
        if unchanged {
            return true; // nothing to change, no empty undo step
        }
        let start = range.start;
        self.doc.replace_range(range, text);
        self.after_line_edit(start..start + text.len());
        true
    }

    /// Inserts a snippet body at the caret, replacing the selection and lining continuation lines up with the
    /// current indentation, as one undo step; then selects its first placeholder.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    pub fn insert_snippet(&mut self, body: &str) -> bool {
        if self.native_doc.is_some() {
            return false;
        }
        let buf = self.doc.buffer();
        let len = buf.len();
        let range = self.caret.start.min(self.caret.end).min(len)..self.caret.start.max(self.caret.end).min(len);
        let line = buf.line_of(range.start);
        let indent: String = buf.line_prefix(line, 256).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let filename = self.doc.path.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str());
        let expansion = editor_core::snippet::expand_with_filename(body, &indent, filename);
        let start = range.start;
        if !self.apply_extension_edit(range, &expansion.text) {
            return false;
        }
        let shifted_stops: Vec<std::ops::Range<usize>> =
            expansion.stops.into_iter().map(|r| start + r.start..start + r.end).collect();
        if shifted_stops.len() > 1 {
            self.snippet_session =
                Some(super::SnippetSession { stops: shifted_stops, index: 0, last_doc_len: self.doc.buffer().len() });
        } else {
            self.snippet_session = None;
        }
        self.pending_select = Some(start + expansion.select.start..start + expansion.select.end);
        true
    }

    fn after_line_edit(&mut self, select: std::ops::Range<usize>) {
        self.resync_mirror();
        self.touch();
        self.pending_select = Some(select);
        self.request_scroll();
    }
}

/// Converts leading indentation on each line between spaces and tabs while preserving exact line endings,
/// blank lines, and all content after leading whitespace.
pub fn convert_indentation(text: &str, to_spaces: bool, tab_width: u8) -> String {
    let width = usize::from(tab_width.clamp(1, app_io::editor_settings::MAX_TAB_WIDTH));
    let mut out = String::with_capacity(text.len());
    for segment in text.split_inclusive('\n') {
        let (body, eol) = if let Some(rest) = segment.strip_suffix("\r\n") {
            (rest, "\r\n")
        } else if let Some(rest) = segment.strip_suffix('\n') {
            (rest, "\n")
        } else {
            (segment, "")
        };
        let lead_len = body.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
        if lead_len == 0 {
            out.push_str(segment);
            continue;
        }
        let leading = &body[..lead_len];
        let rest = &body[lead_len..];
        let mut col = 0usize;
        for &b in leading.as_bytes() {
            let step = if b == b'\t' { width - (col % width) } else { 1 };
            col = col.saturating_add(step);
        }
        if to_spaces {
            for _ in 0..col {
                out.push(' ');
            }
        } else {
            for _ in 0..(col / width) {
                out.push('\t');
            }
            for _ in 0..(col % width) {
                out.push(' ');
            }
        }
        out.push_str(rest);
        out.push_str(eol);
    }
    out
}

/// Returns the smallest strictly larger semantic range containing `current` in `text`:
/// 1. Identifier word (`[A-Za-z0-9_]+`) around `current.start`
/// 2. Inner then outer enclosing quotes (`"..."`, `'...'`, `` `...` ``) on the same line
/// 3. Inner then outer enclosing matching bracket pair (`(...)`, `[...]`, `{...}`)
/// 4. Current line contents (excluding trailing `\r\n`), then full line including `\n`
/// 5. Whole document (`0..text.len()`)
pub fn expand_selection_range(text: &str, current: std::ops::Range<usize>) -> std::ops::Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let cur = clamp_char_range(text, current);
    let doc_range = 0..text.len();
    if cur == doc_range {
        return doc_range;
    }

    let bytes = text.as_bytes();
    let cur_len = cur.end - cur.start;
    let mut best = doc_range.clone();
    let mut consider = |cand: std::ops::Range<usize>| {
        if cand.start <= cur.start && cur.end <= cand.end {
            let len = cand.end - cand.start;
            if len > cur_len && len < (best.end - best.start) {
                best = cand;
            }
        }
    };

    // 1. Identifier word around `cur.start`.
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut ws = cur.start;
    while ws > 0 && is_word(bytes[ws - 1]) {
        ws -= 1;
    }
    let mut we = cur.start;
    while we < bytes.len() && is_word(bytes[we]) {
        we += 1;
    }
    if ws < we {
        consider(ws..we);
    }

    // Current line boundaries (used by both quote matching and line expansion).
    let line_start = text[..cur.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end_anchor = if cur.end > cur.start && bytes[cur.end - 1] == b'\n' { cur.end - 1 } else { cur.end };
    let full_line_end = text[line_end_anchor..].find('\n').map_or(text.len(), |i| line_end_anchor + i + 1);
    let mut line_content_end = full_line_end;
    if line_content_end > line_start && bytes[line_content_end - 1] == b'\n' {
        line_content_end -= 1;
    }
    if line_content_end > line_start && bytes[line_content_end - 1] == b'\r' {
        line_content_end -= 1;
    }

    // 2. Enclosing quotes on the same line (inner then outer).
    if !text[cur.start..cur.end].contains('\n') {
        for q in *b"\"'`" {
            let mut open: Option<usize> = None;
            let mut escaped = false;
            for (offset, &b) in bytes[line_start..line_content_end].iter().enumerate() {
                let pos = line_start + offset;
                if escaped {
                    escaped = false;
                    continue;
                }
                if b == b'\\' {
                    escaped = true;
                    continue;
                }
                if b == q {
                    if let Some(start_q) = open.take() {
                        consider((start_q + 1)..pos);
                        consider(start_q..(pos + 1));
                    } else {
                        open = Some(pos);
                    }
                }
            }
        }
    }

    // 3. Enclosing matching bracket pairs (inner then outer), bounded for huge texts.
    const BRACKET_SCAN_RADIUS: usize = 128 * 1024;
    let win_start = floor_char_boundary(text, cur.start.saturating_sub(BRACKET_SCAN_RADIUS));
    let win_end = ceil_char_boundary(text, cur.end.saturating_add(BRACKET_SCAN_RADIUS).min(text.len()));
    let mut stack: Vec<(u8, usize)> = Vec::new();
    for (offset, &b) in bytes[win_start..win_end].iter().enumerate() {
        let pos = win_start + offset;
        match b {
            b'(' => stack.push((b')', pos)),
            b'[' => stack.push((b']', pos)),
            b'{' => stack.push((b'}', pos)),
            b')' | b']' | b'}' => {
                if let Some(idx) = stack.iter().rposition(|&(close, _)| close == b) {
                    let (_, open_pos) = stack[idx];
                    stack.truncate(idx);
                    consider((open_pos + 1)..pos);
                    consider(open_pos..(pos + 1));
                }
            }
            _ => {}
        }
    }

    // 4. Current line contents (excluding trailing \r\n), then full line including \n.
    consider(line_start..line_content_end);
    consider(line_start..full_line_end);

    // 5. Whole document (`best` starts as `0..text.len()`).
    best
}

fn floor_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(text: &str, mut idx: usize) -> usize {
    idx = idx.min(text.len());
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn clamp_char_range(text: &str, range: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let start = floor_char_boundary(text, range.start.min(range.end));
    if range.start == range.end {
        return start..start;
    }
    let end = ceil_char_boundary(text, range.start.max(range.end));
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(text: &str) -> Tab {
        let mut t = Tab::untitled(1);
        t.replace_text(text);
        t.doc.mark_saved();
        t
    }

    #[test]
    fn extension_edits_are_one_undo_step_and_refuse_invalid_ranges() {
        let _serial = perfkit::serial();
        let mut t = tab("héllo world");
        assert!(t.apply_extension_edit(0..6, "HÉLLO"));
        assert_eq!(t.text(), "HÉLLO world");
        assert_eq!(t.pending_select, Some(0..6));
        t.undo();
        assert_eq!(t.text(), "héllo world");
        assert!(!t.apply_extension_edit(0..2, "x"), "inside a character");
        assert!(!t.apply_extension_edit(5..100, "x"), "past the end");
        let history = (t.doc.history.can_undo(), t.doc.history.can_redo());
        assert!(t.apply_extension_edit(0..1, "h"), "identical text is accepted without an edit");
        assert_eq!((t.doc.history.can_undo(), t.doc.history.can_redo()), history, "no empty undo step");
        t.set_edit_budget(0);
        assert!(!t.apply_extension_edit(0..0, &"x".repeat(100)), "over the edit budget");
    }

    #[test]
    fn snippets_insert_indented_as_one_step_and_select_the_placeholder() {
        let _serial = perfkit::serial();
        let mut t = tab("    x\n");
        t.caret = 4..5;
        assert!(t.insert_snippet("if ${1:cond} {\n    $0\n}"));
        assert_eq!(t.text(), "    if cond {\n        \n    }\n");
        assert_eq!(t.pending_select, Some(7..11));
        t.undo();
        assert_eq!(t.text(), "    x\n");
    }

    #[test]
    fn each_line_op_is_one_undo_step_and_the_mirror_follows() {
        let _serial = perfkit::serial();
        let mut t = tab("a\nb\nc\n");
        t.caret = 2..2;
        assert!(t.line_op(LineOp::Duplicate, "#", Default::default()));
        assert_eq!(t.buffer, "a\nb\nb\nc\n");
        assert_eq!(t.buffer, t.doc.to_text());
        assert_eq!(t.pending_select, Some(4..6));
        assert!(t.is_dirty());
        t.undo();
        assert_eq!(t.buffer, "a\nb\nc\n");
        assert!(!t.is_dirty());
    }

    #[test]
    fn nothing_to_do_changes_nothing() {
        let _serial = perfkit::serial();
        let mut t = tab("a\nb");
        t.caret = 0..0;
        let rev = t.revision;
        assert!(!t.line_op(LineOp::MoveUp, "#", Default::default()));
        assert!(!t.line_op(LineOp::Unindent, "#", Default::default()));
        assert!(!t.trim_trailing());
        assert_eq!((t.revision, t.is_dirty(), t.buffer.as_str()), (rev, false, "a\nb"));
    }

    #[test]
    fn save_time_trimming_is_one_undo_step() {
        let _serial = perfkit::serial();
        let mut t = tab("b  \na\nb  \n");
        assert!(t.trim_trailing());
        assert_eq!(t.buffer, "b\na\nb\n");
        assert!(!t.trim_trailing());
        t.undo();
        assert_eq!(t.buffer, "b  \na\nb  \n");
    }

    #[test]
    fn comment_markers_follow_the_language() {
        assert_eq!(comment_prefix(Some("RS"), "plain"), "//");
        assert_eq!(comment_prefix(Some("yml"), "yaml"), "#");
        assert_eq!(comment_prefix(Some("ini"), "ini"), ";");
        assert_eq!(comment_prefix(Some("sql"), "plain"), "--");
        assert_eq!(comment_prefix(None, "jsonc"), "//");
        assert_eq!(comment_prefix(None, "plain"), "#");
        let language = formats::languages::Language {
            key: "t.comment/x".into(),
            name: "X".into(),
            extensions: vec!["xq".into()],
            line_comment: Some("%%".into()),
            grammar: None,
        };
        formats::languages::register(language).unwrap();
        assert_eq!(comment_prefix(Some("xq"), "plain"), "%%", "an extension language's token wins");
        formats::languages::unregister_prefix("t.comment/");
    }

    #[test]
    fn works_on_large_tabs_without_a_mirror() {
        let _serial = perfkit::serial();
        let mut t = tab(&"x\n".repeat(40_000));
        assert!(t.is_large());
        t.caret = 0..0;
        assert!(t.line_op(LineOp::Delete, "#", Default::default()));
        assert!(t.buffer.is_empty());
        assert_eq!(t.doc.buffer().len(), 79_998);
    }

    #[test]
    fn expand_selection_progresses_through_semantic_levels() {
        let text = "fn main() {\n    call(\"hello_world foo\")\n}\n";
        let pos = text.find("world").unwrap();
        let r1 = expand_selection_range(text, pos..pos);
        assert_eq!(&text[r1.clone()], "hello_world");

        let r2 = expand_selection_range(text, r1);
        assert_eq!(&text[r2.clone()], "hello_world foo");

        let r3 = expand_selection_range(text, r2);
        assert_eq!(&text[r3.clone()], "\"hello_world foo\"");

        let r4 = expand_selection_range(text, r3);
        assert_eq!(&text[r4.clone()], "(\"hello_world foo\")");

        let r5 = expand_selection_range(text, r4);
        assert_eq!(&text[r5.clone()], "    call(\"hello_world foo\")");

        let r6 = expand_selection_range(text, r5);
        assert_eq!(&text[r6.clone()], "    call(\"hello_world foo\")\n");

        let r7 = expand_selection_range(text, r6);
        assert_eq!(&text[r7.clone()], "\n    call(\"hello_world foo\")\n");

        let r8 = expand_selection_range(text, r7);
        assert_eq!(&text[r8.clone()], "{\n    call(\"hello_world foo\")\n}");

        let r9 = expand_selection_range(text, r8);
        assert_eq!(&text[r9.clone()], "fn main() {\n    call(\"hello_world foo\")\n}");

        let r10 = expand_selection_range(text, r9);
        assert_eq!(&text[r10.clone()], text);

        // Expanding full document is idempotent.
        assert_eq!(expand_selection_range(text, r10.clone()), r10);
    }

    #[test]
    fn expand_selection_handles_empty_text_crlf_and_multibyte_utf8() {
        assert_eq!(expand_selection_range("", 0..0), 0..0);
        assert_eq!(expand_selection_range("", 5..10), 0..0);

        let crlf = "let x = 'hi';\r\nnext\r\n";
        let hi = crlf.find("hi").unwrap();
        let s1 = expand_selection_range(crlf, hi..hi);
        assert_eq!(&crlf[s1.clone()], "hi");
        let s2 = expand_selection_range(crlf, s1);
        assert_eq!(&crlf[s2.clone()], "'hi'");
        let s3 = expand_selection_range(crlf, s2);
        assert_eq!(&crlf[s3.clone()], "let x = 'hi';");
        let s4 = expand_selection_range(crlf, s3);
        assert_eq!(&crlf[s4.clone()], "let x = 'hi';\r\n");
        let s5 = expand_selection_range(crlf, s4);
        assert_eq!(&crlf[s5], crlf);

        // Multibyte UTF-8 with mid-codepoint input offsets never panics and stays on char boundaries.
        let utf8 = "café(\"naïve 🌍\")\n";
        let mid_e_acute = 4; // inside 2-byte 'é' (bytes 3..5)
        assert!(!utf8.is_char_boundary(mid_e_acute));
        let u1 = expand_selection_range(utf8, mid_e_acute..mid_e_acute);
        assert!(utf8.is_char_boundary(u1.start) && utf8.is_char_boundary(u1.end));
        assert_eq!(&utf8[u1.clone()], "caf");

        let mid_emoji = utf8.find('🌍').unwrap() + 1;
        assert!(!utf8.is_char_boundary(mid_emoji));
        let u2 = expand_selection_range(utf8, mid_emoji..mid_emoji);
        assert!(utf8.is_char_boundary(u2.start) && utf8.is_char_boundary(u2.end));
        assert_eq!(&utf8[u2.clone()], "naïve 🌍");
        let u3 = expand_selection_range(utf8, u2);
        assert_eq!(&utf8[u3], "\"naïve 🌍\"");
    }

    #[test]
    fn convert_indentation_tabs_to_spaces_aligns_tab_stops() {
        assert_eq!(convert_indentation("\tx", true, 4), "    x");
        assert_eq!(convert_indentation("  \tx", true, 4), "    x");
        assert_eq!(convert_indentation(" \tx", true, 4), "    x");
        assert_eq!(convert_indentation("\t  \tx", true, 4), "        x");
        assert_eq!(convert_indentation("  \tx", true, 2), "    x");
        assert_eq!(convert_indentation(" \tx", true, 2), "  x");
    }

    #[test]
    fn convert_indentation_spaces_to_tabs_handles_multiples_and_remainders() {
        assert_eq!(convert_indentation("    x", false, 4), "\tx");
        assert_eq!(convert_indentation("        x", false, 4), "\t\tx");
        assert_eq!(convert_indentation("      x", false, 4), "\t  x");
        assert_eq!(convert_indentation("   x", false, 4), "   x");
        assert_eq!(convert_indentation("  \t  x", false, 4), "\t  x");
        assert_eq!(convert_indentation("     x", false, 2), "\t\t x");
    }

    #[test]
    fn convert_indentation_preserves_line_endings_blank_lines_and_utf8() {
        assert_eq!(convert_indentation("", true, 4), "");
        assert_eq!(convert_indentation("", false, 4), "");

        let input = "\tx\r\n\r\n  \ty\tz\n\t\n\t🌍\tcafé";
        let spaces = convert_indentation(input, true, 4);
        assert_eq!(spaces, "    x\r\n\r\n    y\tz\n    \n    🌍\tcafé");

        let tabs = convert_indentation(&spaces, false, 4);
        assert_eq!(tabs, "\tx\r\n\r\n\ty\tz\n\t\n\t🌍\tcafé");

        // Internal tabs and lines with no leading whitespace are untouched.
        assert_eq!(convert_indentation("a\tb\r\nc\td", true, 4), "a\tb\r\nc\td");
        assert_eq!(convert_indentation("a    b\nc    d", false, 4), "a    b\nc    d");
    }

    #[test]
    fn convert_indentation_clamps_width_and_is_idempotent() {
        assert_eq!(convert_indentation("\tx", true, 0), " x");
        assert_eq!(convert_indentation("\tx", true, 99), format!("{}x", " ".repeat(16)));

        let sample = "  \ta\r\n      b\n\n\t\tc\td";
        for width in [1, 2, 4, 8] {
            let s1 = convert_indentation(sample, true, width);
            let s2 = convert_indentation(&s1, true, width);
            assert_eq!(s1, s2);

            let t1 = convert_indentation(sample, false, width);
            let t2 = convert_indentation(&t1, false, width);
            assert_eq!(t1, t2);
        }
    }

    #[test]
    fn tab_convert_indentation_is_one_undo_step_and_skips_unchanged() {
        let _serial = perfkit::serial();
        let mut t = tab("\ta\n\t\tb\n");
        assert!(t.convert_indentation(true, 4));
        assert_eq!(t.buffer, "    a\n        b\n");
        assert!(t.is_dirty());
        let rev = t.revision;
        assert!(!t.convert_indentation(true, 4), "already converted");
        assert_eq!(t.revision, rev);
        t.undo();
        assert_eq!(t.buffer, "\ta\n\t\tb\n");
        assert!(!t.is_dirty());
    }
}
