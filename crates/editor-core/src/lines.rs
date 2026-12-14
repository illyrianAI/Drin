//! Line-oriented edits. Pure functions: each returns a [`LineEdit`] (one replacement + the new selection) for the
//! caller to apply as a single undo step, or `None` when there is nothing to do. The buffer uses `\n` internally.

use crate::{Buffer, Selection};
use std::{collections::HashSet, ops::Range};

pub const MAX_LINE_EDIT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LINE_EDIT_COUNT: usize = 100_000;
/// Maximum editor input in one operation, including a new line's indentation.
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

fn bounded(span: &Range<usize>, count: usize) -> bool {
    span.len() <= MAX_LINE_EDIT_BYTES && count <= MAX_LINE_EDIT_COUNT
}

/// One replacement of `range` by `text`; afterwards `select` should be selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineEdit {
    pub range: Range<usize>,
    pub text: String,
    pub select: Range<usize>,
}

/// Whole lines touched by the selection: first/last 0-based line and their byte span (incl. the final newline).
/// A non-empty selection that ends at the very start of a line does not include that line.
fn block(buf: &Buffer, sel: Range<usize>) -> (usize, usize, Range<usize>) {
    let first = buf.line_of(sel.start);
    let mut last = buf.line_of(sel.end);
    if sel.end > sel.start && sel.end == buf.line_start(last) && last > first {
        last -= 1;
    }
    (first, last, buf.line_start(first)..buf.line_start(last + 1))
}

fn strip_nl(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

pub fn duplicate(buf: &Buffer, sel: &Selection) -> Option<LineEdit> {
    let (first, last, span) = block(buf, sel.range());
    if !bounded(&span, last - first + 1) {
        return None;
    }
    let mut text = buf.slice_string(span.clone());
    let start = if text.ends_with('\n') {
        span.end
    } else {
        text.insert(0, '\n');
        span.end + 1
    };
    Some(LineEdit { range: span.end..span.end, select: start..start + span.len(), text })
}

pub fn move_lines(buf: &Buffer, sel: &Selection, up: bool) -> Option<LineEdit> {
    let r = sel.range();
    let (first, last, span) = block(buf, r.clone());
    if !bounded(&span, last - first + 1) {
        return None;
    }
    let neighbor = if up { first.checked_sub(1) } else { Some(last + 1) };
    if neighbor.is_some_and(|line| buf.line_len(line).saturating_add(span.len()) > MAX_LINE_EDIT_BYTES) {
        return None;
    }
    let body = buf.slice_string(span.clone());
    let had_nl = body.ends_with('\n');
    let rel = |p: usize| p.saturating_sub(span.start);
    if up {
        if first == 0 {
            return None;
        }
        let prev = buf.line_start(first - 1)..span.start;
        let p = buf.slice_string(prev.clone());
        let text = format!("{}\n{}{}", strip_nl(&body), strip_nl(&p), if had_nl { "\n" } else { "" });
        let s = prev.start;
        let limit = prev.start + text.len();
        Some(LineEdit {
            range: prev.start..span.end,
            text,
            select: (s + rel(r.start.max(span.start))).min(limit)..(s + rel(r.end.max(span.start))).min(limit),
        })
    } else {
        if span.end >= buf.len() && last + 1 >= buf.len_lines() {
            return None;
        }
        let next = span.end..buf.line_start(last + 2);
        if next.is_empty() {
            return None;
        }
        let n = buf.slice_string(next.clone());
        let n_nl = n.ends_with('\n');
        let text = format!("{}\n{}{}", strip_nl(&n), strip_nl(&body), if n_nl { "\n" } else { "" });
        let s = span.start + strip_nl(&n).len() + 1;
        let limit = span.start + text.len();
        Some(LineEdit {
            range: span.start..next.end,
            text,
            select: (s + rel(r.start.max(span.start))).min(limit)..(s + rel(r.end.max(span.start))).min(limit),
        })
    }
}

pub fn delete(buf: &Buffer, sel: &Selection) -> Option<LineEdit> {
    let (_, _, span) = block(buf, sel.range());
    if span.is_empty() {
        return None;
    }
    let ends_nl = buf.slice_string(span.end.saturating_sub(1)..span.end) == "\n";
    let start = if !ends_nl && span.start > 0 { span.start - 1 } else { span.start };
    Some(LineEdit { range: start..span.end, text: String::new(), select: start..start })
}

/// Inserts a blank line below the caret line, preserving leading indentation.
pub fn insert_line_below(buf: &Buffer, sel: &Selection) -> Option<LineEdit> {
    insert_blank_line(buf, sel, true)
}

/// Inserts a blank line above the caret line, preserving leading indentation.
pub fn insert_line_above(buf: &Buffer, sel: &Selection) -> Option<LineEdit> {
    insert_blank_line(buf, sel, false)
}

fn insert_blank_line(buf: &Buffer, sel: &Selection, below: bool) -> Option<LineEdit> {
    let line = buf.line_of(sel.head);
    let at = buf.line_start(line) + if below { buf.line_len(line) } else { 0 };
    let source = buf.rope().line(line);
    let mut indent = 0;
    for chunk in source.chunks() {
        let leading = indent_of(chunk);
        indent += leading;
        if indent >= MAX_INPUT_BYTES {
            return None; // The newline itself also needs one byte.
        }
        if leading < chunk.len() {
            break;
        }
    }
    let mut text = String::with_capacity(indent + 1);
    if below {
        text.push('\n');
    }
    text.extend(source.byte_slice(..indent).chunks());
    let caret = at + text.len();
    if !below {
        text.push('\n');
    }
    Some(LineEdit { range: at..at, text, select: caret..caret })
}

/// Joins the selected lines (or the caret line with the next) into one, collapsing the break and indentation to a space.
pub fn join(buf: &Buffer, sel: &Selection) -> Option<LineEdit> {
    let (first, mut last, _) = block(buf, sel.range());
    if last == first {
        last += 1;
    }
    if last >= buf.len_lines() {
        return None;
    }
    let start = buf.line_start(first);
    let end = buf.line_start(last) + buf.line_len(last);
    if !bounded(&(start..end), last - first + 1) {
        return None;
    }
    let mut out = String::new();
    for (i, line) in (first..=last).map(|l| buf.line_text(l)).enumerate() {
        if i == 0 {
            out.push_str(&line);
        } else {
            let t = line.trim_start();
            if !t.is_empty() && !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(t);
        }
    }
    let caret = start + out.trim_end().len();
    Some(LineEdit { range: start..end, text: out, select: caret..caret })
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// Comments the lines with `prefix`, or removes it when every non-blank line already has it.
pub fn toggle_comment(buf: &Buffer, sel: &Selection, prefix: &str) -> Option<LineEdit> {
    if prefix.is_empty() {
        return None;
    }
    let (first, last, span) = block(buf, sel.range());
    if !bounded(&span, last - first + 1) || prefix.len() > 16 {
        return None;
    }
    let lines: Vec<String> = (first..=last).map(|l| buf.line_text(l)).collect();
    let live: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    if live.is_empty() {
        return None;
    }
    let all = live.iter().all(|l| l[indent_of(l)..].starts_with(prefix));
    let col = live.iter().map(|l| indent_of(l)).min().unwrap_or(0);
    let mapped: Vec<String> = lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                l.clone()
            } else if all {
                let i = indent_of(l);
                let rest = &l[i + prefix.len()..];
                format!("{}{}", &l[..i], rest.strip_prefix(' ').unwrap_or(rest))
            } else {
                format!("{}{prefix} {}", &l[..col], &l[col..])
            }
        })
        .collect();
    Some(rebuilt(buf, span, &mapped))
}

fn rebuilt(buf: &Buffer, span: Range<usize>, lines: &[String]) -> LineEdit {
    let had_nl = span.end > span.start && buf.slice_string(span.end - 1..span.end) == "\n";
    let mut text = lines.join("\n");
    let select = span.start..span.start + text.len();
    if had_nl {
        text.push('\n');
    }
    LineEdit { range: span, text, select }
}

pub fn indent(buf: &Buffer, sel: &Selection, unit: &str) -> Option<LineEdit> {
    let (first, last, span) = block(buf, sel.range());
    if !bounded(&span, last - first + 1) || unit.len() > 16 {
        return None;
    }
    let mapped: Vec<String> =
        (first..=last).map(|l| buf.line_text(l)).map(|t| if t.is_empty() { t } else { format!("{unit}{t}") }).collect();
    Some(rebuilt(buf, span, &mapped))
}

/// Removes one tab or up to `width` leading spaces from each selected line.
pub fn unindent(buf: &Buffer, sel: &Selection, width: usize) -> Option<LineEdit> {
    let (first, last, span) = block(buf, sel.range());
    if !bounded(&span, last - first + 1) {
        return None;
    }
    let mut changed = false;
    let mapped: Vec<String> = (first..=last)
        .map(|l| {
            let t = buf.line_text(l);
            let cut = if t.starts_with('\t') { 1 } else { t.bytes().take(width).take_while(|b| *b == b' ').count() };
            changed |= cut > 0;
            t[cut..].to_owned()
        })
        .collect();
    changed.then(|| rebuilt(buf, span, &mapped))
}

fn lines_keep_end(text: &str) -> (Vec<&str>, bool) {
    let nl = text.ends_with('\n');
    (strip_nl(text).split('\n').collect(), nl)
}

fn join_lines(lines: &[&str], nl: bool) -> String {
    let mut s = lines.join("\n");
    if nl {
        s.push('\n');
    }
    s
}

fn merge_sorted<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] <= b[j] {
            out.push(a[i]);
            i += 1;
        } else {
            out.push(b[j]);
            j += 1;
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// Sorts all lines (stable, byte order); scales threads adaptively (~1 CPU per 16 384 lines up to all CPUs).
pub fn sort_lines(text: &str, descending: bool) -> String {
    let (mut v, nl) = lines_keep_end(text);
    let max_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let workers = (v.len() / 16_384).clamp(1, max_cpus);
    if workers <= 1 {
        v.sort();
    } else {
        let chunk_len = v.len().div_ceil(workers);
        std::thread::scope(|s| {
            for chunk in v.chunks_mut(chunk_len) {
                s.spawn(move || chunk.sort());
            }
        });
        let mut runs: Vec<Vec<&str>> = v.chunks(chunk_len).map(|c| c.to_vec()).collect();
        while runs.len() > 1 {
            let mut next = Vec::with_capacity(runs.len().div_ceil(2));
            let mut it = runs.into_iter();
            while let Some(a) = it.next() {
                if let Some(b) = it.next() {
                    next.push(merge_sorted(&a, &b));
                } else {
                    next.push(a);
                }
            }
            runs = next;
        }
        if let Some(sorted) = runs.into_iter().next() {
            v = sorted;
        }
    }
    if descending {
        v.reverse();
    }
    join_lines(&v, nl)
}

/// Keeps the first occurrence of every line.
pub fn dedupe_lines(text: &str) -> String {
    let (v, nl) = lines_keep_end(text);
    let mut seen = HashSet::new();
    let kept: Vec<&str> = v.into_iter().filter(|l| seen.insert(*l)).collect();
    join_lines(&kept, nl)
}

pub fn trim_trailing(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i != 0 {
            out.push('\n');
        }
        out.push_str(line.trim_end_matches([' ', '\t', '\r']));
    }
    out
}

/// Reverses the order of all lines in `text`, preserving whether it ends with a newline.
pub fn reverse_lines(text: &str) -> String {
    let (mut v, nl) = lines_keep_end(text);
    v.reverse();
    join_lines(&v, nl)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseKind {
    Upper,
    Lower,
    Title,
}

/// Transforms the case of the active selection (or the current line when nothing is selected).
pub fn transform_case(buf: &Buffer, sel: &Selection, kind: CaseKind) -> Option<LineEdit> {
    let range = if sel.is_empty() {
        let line = buf.line_of(sel.head);
        let start = buf.line_start(line);
        let len = buf.line_len(line);
        start..start + len
    } else {
        sel.range()
    };
    if range.is_empty() || range.len() > MAX_LINE_EDIT_BYTES {
        return None;
    }
    let src = buf.slice_string(range.clone());
    let text = match kind {
        CaseKind::Upper => src.to_uppercase(),
        CaseKind::Lower => src.to_lowercase(),
        CaseKind::Title => title_case(&src),
    };
    if text == src {
        return None;
    }
    let select = range.start..range.start + text.len();
    Some(LineEdit { range, text, select })
}

fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word_start = true;
    for c in s.chars() {
        if c.is_alphanumeric() {
            if word_start {
                out.extend(c.to_uppercase());
                word_start = false;
            } else {
                out.extend(c.to_lowercase());
            }
        } else {
            out.push(c);
            word_start = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(
        text: &str,
        sel: Range<usize>,
        f: impl Fn(&Buffer, &Selection) -> Option<LineEdit>,
    ) -> Option<(String, Range<usize>)> {
        let b = Buffer::from_text(text);
        let e = f(&b, &Selection { anchor: sel.start, head: sel.end })?;
        let mut out = text.to_owned();
        out.replace_range(e.range.clone(), &e.text);
        Some((out, e.select))
    }

    #[test]
    fn duplicate_a_line_with_and_without_a_final_newline() {
        let _serial = perfkit::serial();
        let (t, s) = apply("a\nb\n", 0..0, duplicate).unwrap();
        assert_eq!(t, "a\na\nb\n");
        assert_eq!(&t[s], "a\n");
        let (t, s) = apply("a\nb", 3..3, duplicate).unwrap();
        assert_eq!(t, "a\nb\nb");
        assert_eq!(&t[s], "b");
        assert_eq!(apply("a\nb\nc\n", 0..3, duplicate).unwrap().0, "a\nb\na\nb\nc\n");
    }

    #[test]
    fn selection_ending_at_a_line_start_excludes_that_line() {
        let _serial = perfkit::serial();
        assert_eq!(apply("a\nb\nc\n", 0..2, duplicate).unwrap().0, "a\na\nb\nc\n");
    }

    #[test]
    fn move_up_and_down_keep_the_caret_on_the_moved_line() {
        let _serial = perfkit::serial();
        let (t, s) = apply("a\nb\nc\n", 3..3, |b, s| move_lines(b, s, true)).unwrap();
        assert_eq!(t, "b\na\nc\n");
        assert_eq!(s, 1..1);
        let (t, s) = apply("a\nb\nc", 0..0, |b, s| move_lines(b, s, false)).unwrap();
        assert_eq!(t, "b\na\nc");
        assert_eq!(s, 2..2);
        let (t, _) = apply("a\nb\nc", 2..2, |b, s| move_lines(b, s, false)).unwrap();
        assert_eq!(t, "a\nc\nb");
        let (t, _) = apply("a\nb\nc", 4..4, |b, s| move_lines(b, s, true)).unwrap();
        assert_eq!(t, "a\nc\nb");
        assert!(apply("a\nb", 0..0, |b, s| move_lines(b, s, true)).is_none());
        assert!(apply("a\nb", 2..2, |b, s| move_lines(b, s, false)).is_none());
        assert!(apply("a\nb\n", 2..2, |b, s| move_lines(b, s, false)).is_none());
    }

    #[test]
    fn move_down_a_multi_line_block() {
        let _serial = perfkit::serial();
        assert_eq!(apply("a\nb\nc\nd\n", 0..3, |b, s| move_lines(b, s, false)).unwrap().0, "c\na\nb\nd\n");
    }

    #[test]
    fn move_down_onto_eof_without_trailing_newline_clamps_selection_to_text_end() {
        let _serial = perfkit::serial();
        let (t, s) = apply("a\nb", 0..2, |b, s| move_lines(b, s, false)).unwrap();
        assert_eq!(t, "b\na");
        assert_eq!(s, 2..3);
        assert_eq!(&t[s], "a");
    }

    #[test]
    fn delete_lines() {
        let _serial = perfkit::serial();
        assert_eq!(apply("a\nb\nc\n", 2..2, delete).unwrap().0, "a\nc\n");
        assert_eq!(apply("a\nb", 2..2, delete).unwrap().0, "a");
        assert_eq!(apply("a", 0..0, delete).unwrap().0, "");
        assert!(apply("", 0..0, delete).is_none());
    }

    #[test]
    fn join_lines_collapses_indentation() {
        let _serial = perfkit::serial();
        assert_eq!(apply("a\n   b\nc", 0..0, join).unwrap().0, "a b\nc");
        assert_eq!(apply("a\nb\nc\nd", 0..5, join).unwrap().0, "a b c\nd");
        assert!(apply("only", 0..0, join).is_none());
    }

    #[test]
    fn comments_toggle_both_ways_and_ignore_blank_lines() {
        let _serial = perfkit::serial();
        let (t, _) = apply("a\n\n  b\n", 0..6, |b, s| toggle_comment(b, s, "//")).unwrap();
        assert_eq!(t, "// a\n\n//   b\n");
        let (t, _) = apply(&t, 0..t.len(), |b, s| toggle_comment(b, s, "//")).unwrap();
        assert_eq!(t, "a\n\n  b\n");
        assert!(apply("\n\n", 0..0, |b, s| toggle_comment(b, s, "#")).is_none());
        assert!(apply("a", 0..0, |b, s| toggle_comment(b, s, "")).is_none());
    }

    #[test]
    fn indent_and_unindent() {
        let _serial = perfkit::serial();
        let (t, _) = apply("a\n\nb\n", 0..4, |b, s| indent(b, s, "  ")).unwrap();
        assert_eq!(t, "  a\n\n  b\n");
        assert_eq!(apply(&t, 0..t.len(), |b, s| unindent(b, s, 4)).unwrap().0, "a\n\nb\n");
        assert_eq!(apply("\ta\n   b", 0..7, |b, s| unindent(b, s, 4)).unwrap().0, "a\nb");
        assert!(apply("a", 0..0, |b, s| unindent(b, s, 4)).is_none());
    }

    #[test]
    fn whole_text_operations_keep_the_final_newline() {
        let _serial = perfkit::serial();
        assert_eq!(sort_lines("b\na\nc\n", false), "a\nb\nc\n");
        assert_eq!(sort_lines("b\na\nc", true), "c\nb\na");
        assert_eq!(dedupe_lines("a\nb\na\nb\nc\n"), "a\nb\nc\n");
        assert_eq!(trim_trailing("a  \n\tb\t\n"), "a\n\tb\n");
        assert_eq!(trim_trailing("\n  \r\né \n\nx\t"), "\n\né\n\nx");
        assert_eq!(trim_trailing(""), "");
        assert_eq!(reverse_lines("a\nb\nc\n"), "c\nb\na\n");
        assert_eq!(reverse_lines("a\nb"), "b\na");
        assert_eq!(sort_lines("", false), "");
    }

    #[test]
    fn case_transforms_act_on_selection_or_current_line() {
        let _serial = perfkit::serial();
        assert_eq!(apply("hello world", 0..5, |b, s| transform_case(b, s, CaseKind::Upper)).unwrap().0, "HELLO world");
        assert_eq!(apply("HELLO WORLD", 6..11, |b, s| transform_case(b, s, CaseKind::Lower)).unwrap().0, "HELLO world");
        assert_eq!(
            apply("hello_world foo", 0..0, |b, s| transform_case(b, s, CaseKind::Title)).unwrap().0,
            "Hello_World Foo"
        );
    }

    #[test]
    fn hostile_offsets_never_panic() {
        let _serial = perfkit::serial();
        let b = Buffer::from_text("é\nü");
        for a in 0..8 {
            for h in 0..8 {
                let s = Selection { anchor: a, head: h };
                let _ = (duplicate(&b, &s), delete(&b, &s), join(&b, &s), indent(&b, &s, " "), unindent(&b, &s, 2));
                let _ = (move_lines(&b, &s, true), move_lines(&b, &s, false), toggle_comment(&b, &s, "#"));
            }
        }
    }

    #[test]
    fn parallel_sort_lines_matches_standard_sort_on_25k_lines() {
        let mut input = String::new();
        for i in (0..40_000u32).rev() {
            input.push_str(&format!("line_{:05}\n", (i.wrapping_mul(2654435761)) % 40_000));
        }
        let mut expected: Vec<&str> = input.strip_suffix('\n').unwrap().split('\n').collect();
        expected.sort();
        let asc = sort_lines(&input, false);
        assert_eq!(asc, format!("{}\n", expected.join("\n")));
        expected.reverse();
        let desc = sort_lines(&input, true);
        assert_eq!(desc, format!("{}\n", expected.join("\n")));
    }

    #[test]
    fn insert_line_below_and_above_preserve_indentation() {
        let b = Buffer::from_text("    hello\nworld");
        let sel = Selection { anchor: 6, head: 6 };
        let below = insert_line_below(&b, &sel).unwrap();
        assert_eq!(below.range, 9..9);
        assert_eq!(below.text, "\n    ");
        assert_eq!(below.select, 14..14);

        let above = insert_line_above(&b, &sel).unwrap();
        assert_eq!(above.range, 0..0);
        assert_eq!(above.text, "    \n");
        assert_eq!(above.select, 4..4);

        let indent = " \t".repeat(2048);
        let input = format!("α\n{indent}中\n");
        let buf = Buffer::from_text(&input);
        let start = "α\n".len();
        let sel = Selection::caret(start);
        assert_eq!(insert_line_below(&buf, &sel).unwrap().text, format!("\n{indent}"));
        assert_eq!(insert_line_above(&buf, &sel).unwrap().text, format!("{indent}\n"));
        assert_eq!(insert_line_above(&buf, &Selection::caret(usize::MAX)).unwrap().text, "\n");
        assert_eq!(insert_line_below(&Buffer::new(), &Selection::caret(0)).unwrap().text, "\n");
    }
}
