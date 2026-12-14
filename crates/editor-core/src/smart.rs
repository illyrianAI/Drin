//! Smart typing for code: auto-closing pairs, skip-over of a typed closer, indent-aware Enter, pair-aware
//! Backspace and bracket matching. Everything looks only at a few characters around the caret (or a bounded scan),
//! so the cost does not depend on the size of the document or the length of the line.

use crate::{editing, Buffer, Document, Selection};

/// Bracket matching gives up after this many bytes (the match is then simply not shown).
pub const MATCH_SCAN_LIMIT: usize = 256 * 1024;
/// Indentation is read from at most this many leading characters of a line.
const INDENT_WINDOW: usize = 512;
const SCAN_CHUNK: usize = 16 * 1024;

fn closer_of(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn opener_of(close: char) -> Option<char> {
    match close {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn char_before(buf: &Buffer, at: usize) -> Option<char> {
    buf.rope().get_char(buf.byte_to_char(at).checked_sub(1)?)
}

fn char_after(buf: &Buffer, at: usize) -> Option<char> {
    buf.rope().get_char(buf.byte_to_char(at))
}

/// Handles one typed character. `None` means "insert it normally".
pub fn type_char(doc: &mut Document, sel: Selection, c: char) -> Option<Selection> {
    let closer = closer_of(c).or_else(|| is_quote(c).then_some(c));
    if closer.is_none() && opener_of(c).is_none() {
        return None;
    }
    let range = doc.buffer().clamp_range(sel.range());
    if range != sel.range() || range.len() > 1024 * 1024 {
        return None;
    }
    if let Some(close) = closer.filter(|_| !sel.is_empty()) {
        // Surround the selection and keep it selected.
        let inner = doc.buffer().slice_string(range.clone());
        doc.edit(range.clone(), &format!("{c}{inner}{close}"), false);
        let start = range.start + c.len_utf8();
        return Some(Selection { anchor: start, head: start + inner.len() });
    }
    if !sel.is_empty() {
        return None;
    }
    let after = char_after(doc.buffer(), sel.head);
    if after == Some(c) && (is_quote(c) || opener_of(c).is_some()) {
        return Some(Selection::caret(sel.head + c.len_utf8())); // typing over an identical closer
    }
    if let Some(close) = closer {
        if is_quote(c) && char_before(doc.buffer(), sel.head).is_some_and(is_word) {
            return None; // an apostrophe in a word
        }
        if after.is_some_and(is_word) {
            return None; // do not wrap the word that follows
        }
        doc.edit(range.clone(), &format!("{c}{close}"), false);
        return Some(Selection::caret(range.start + c.len_utf8()));
    }
    None
}

/// Typing a closer where the same closer already is just steps over it.
pub fn type_closer(doc: &Document, sel: Selection, c: char) -> Option<Selection> {
    (sel.is_empty() && opener_of(c).is_some() && char_after(doc.buffer(), sel.head) == Some(c))
        .then(|| Selection::caret(sel.head + c.len_utf8()))
}

/// Enter: keeps the indentation, adds one level after an opener, and splits an empty pair onto three lines.
pub fn smart_newline_with_indent(doc: &mut Document, sel: Selection, unit: &str) -> Selection {
    let buf = doc.buffer();
    let start = sel.range().start;
    let line = buf.line_of(start);
    let indent: String = buf.line_prefix(line, INDENT_WINDOW).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let (before, after) = (char_before(buf, start), char_after(buf, sel.range().end));
    let opens = before.and_then(closer_of);
    if let (Some(close), true) = (opens, sel.is_empty()) {
        if after == Some(close) {
            let text = format!("\n{indent}{unit}\n{indent}");
            doc.edit(sel.range(), &text, false);
            return Selection::caret(start + 1 + indent.len() + unit.len());
        }
    }
    let extra = if opens.is_some() { unit } else { "" };
    editing::replace_selection(doc, sel, &format!("\n{indent}{extra}"), false)
}

/// True when the caret sits inside an empty pair: `(|)`, `[|]`, `{|}`, `"|"`, `'|'` or `` `|` ``.
pub fn between_empty_pair(buf: &Buffer, at: usize) -> bool {
    match (char_before(buf, at), char_after(buf, at)) {
        (Some(b), Some(a)) => closer_of(b) == Some(a) || (is_quote(b) && a == b),
        _ => false,
    }
}

/// Backspace between an empty pair removes both characters; anywhere else it is an ordinary backspace.
pub fn smart_backspace(doc: &mut Document, sel: Selection) -> Selection {
    if sel.is_empty() && between_empty_pair(doc.buffer(), sel.head) {
        let (b, a) = (char_before(doc.buffer(), sel.head), char_after(doc.buffer(), sel.head));
        let width = b.map_or(0, char::len_utf8);
        let range = sel.head - width..sel.head + a.map_or(0, char::len_utf8);
        let at = range.start;
        doc.edit(range, "", false);
        return Selection::caret(at);
    }
    editing::backspace(doc, sel)
}

/// The bracket that matches the one just before or at `caret`, as `(bracket, partner)` byte offsets. Only brackets
/// of the same kind are counted (strings and comments are not understood), within [`MATCH_SCAN_LIMIT`] bytes.
pub fn match_bracket(buf: &Buffer, caret: usize) -> Option<(usize, usize)> {
    let caret = buf.clamp_range(caret..caret).start;
    let before = char_before(buf, caret).map(|c| (c, caret - c.len_utf8()));
    let at = char_after(buf, caret).map(|c| (c, caret));
    [before, at].into_iter().flatten().find_map(|(c, pos)| partner(buf, c, pos).map(|p| (pos, p)))
}

fn partner(buf: &Buffer, c: char, pos: usize) -> Option<usize> {
    if let Some(close) = closer_of(c) {
        scan_forward(buf, c, close, pos + c.len_utf8())
    } else {
        let open = opener_of(c)?;
        scan_backward(buf, open, c, pos)
    }
}

fn scan_forward(buf: &Buffer, open: char, close: char, from: usize) -> Option<usize> {
    let end = from.saturating_add(MATCH_SCAN_LIMIT).min(buf.len());
    let (mut depth, mut at) = (1usize, from);
    while at < end {
        let mut stop = (at + SCAN_CHUNK).min(end);
        while !buf.is_char_boundary(stop) {
            stop += 1;
        }
        for (i, ch) in buf.slice_string(at..stop).char_indices() {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return Some(at + i);
                }
            }
        }
        at = stop;
    }
    None
}

fn scan_backward(buf: &Buffer, open: char, close: char, before: usize) -> Option<usize> {
    let floor = before.saturating_sub(MATCH_SCAN_LIMIT);
    let (mut depth, mut at) = (1usize, before);
    while at > floor {
        let mut start = at.saturating_sub(SCAN_CHUNK).max(floor);
        while !buf.is_char_boundary(start) {
            start += 1;
        }
        if start >= at {
            break;
        }
        for (i, ch) in buf.slice_string(start..at).char_indices().rev() {
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    return Some(start + i);
                }
            }
        }
        at = start;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(t: &str) -> Document {
        Document::from_bytes(t.as_bytes(), None)
    }

    #[test]
    fn typing_an_opener_closes_it_and_a_closer_steps_over() {
        let _serial = perfkit::serial();
        let mut d = doc("");
        let sel = type_char(&mut d, Selection::caret(0), '(').unwrap();
        assert_eq!((d.to_text().as_str(), sel), ("()", Selection::caret(1)));
        assert_eq!(type_closer(&d, sel, ')'), Some(Selection::caret(2)));
        assert_eq!(type_closer(&d, Selection::caret(0), ')'), None);
        assert_eq!(type_closer(&d, sel, ']'), None);
        let sel = type_char(&mut d, Selection::caret(2), '"').unwrap();
        assert_eq!(d.to_text(), "()\"\"");
        assert_eq!(type_char(&mut d, sel, '"'), Some(Selection::caret(4)), "typing the closing quote steps over it");
    }

    #[test]
    fn apostrophes_and_words_are_left_alone() {
        let _serial = perfkit::serial();
        let mut d = doc("don");
        assert_eq!(type_char(&mut d, Selection::caret(3), '\''), None);
        let mut d = doc("word");
        assert_eq!(type_char(&mut d, Selection::caret(0), '('), None, "not before a word");
        assert_eq!(type_char(&mut d, Selection::caret(4), 'x'), None, "ordinary characters are not handled");
    }

    #[test]
    fn a_selection_is_surrounded_and_stays_selected() {
        let _serial = perfkit::serial();
        let mut d = doc("say hello now");
        let sel = type_char(&mut d, Selection { anchor: 4, head: 9 }, '[').unwrap();
        assert_eq!(d.to_text(), "say [hello] now");
        assert_eq!(sel, Selection { anchor: 5, head: 10 });
        assert_eq!(type_char(&mut d, sel, 'x'), None, "other characters replace the selection as usual");
        d.undo();
        assert_eq!(d.to_text(), "say hello now");
    }

    #[test]
    fn enter_keeps_indent_adds_a_level_after_an_opener_and_splits_pairs() {
        let _serial = perfkit::serial();
        let mut d = doc("  fn a() {}");
        let sel = smart_newline_with_indent(&mut d, Selection::caret(10), "    ");
        assert_eq!(d.to_text(), "  fn a() {\n      \n  }");
        assert_eq!(sel, Selection::caret(10 + 1 + 2 + 4));
        let mut d = doc("\tif x {");
        let sel = smart_newline_with_indent(&mut d, Selection::caret(7), "    ");
        assert_eq!(d.to_text(), "\tif x {\n\t    ");
        assert_eq!(sel, Selection::caret(d.buffer().len()));
        let mut d = doc("  plain");
        smart_newline_with_indent(&mut d, Selection::caret(7), "    ");
        assert_eq!(d.to_text(), "  plain\n  ");
    }

    #[test]
    fn backspace_inside_an_empty_pair_removes_both() {
        let _serial = perfkit::serial();
        for (text, caret) in [("()", 1), ("\"\"", 1), ("a{}b", 2), ("é[]", 3)] {
            let mut d = doc(text);
            let sel = smart_backspace(&mut d, Selection::caret(caret));
            assert_eq!(sel, Selection::caret(caret - 1), "{text}");
            assert_eq!(d.buffer().len(), text.len() - 2, "{text}");
        }
        let mut d = doc("(x)");
        smart_backspace(&mut d, Selection::caret(2));
        assert_eq!(d.to_text(), "()", "an ordinary backspace elsewhere");
        let mut d = doc("(");
        assert_eq!(smart_backspace(&mut d, Selection::caret(0)), Selection::caret(0));
    }

    #[test]
    fn matching_brackets_nest_and_ignore_other_kinds() {
        let _serial = perfkit::serial();
        let b = Buffer::from_text("f(a[1], (b))");
        assert_eq!(match_bracket(&b, 2), Some((1, 11)), "after the opener");
        assert_eq!(match_bracket(&b, 1), Some((1, 11)), "on the opener");
        assert_eq!(match_bracket(&b, 12), Some((11, 1)), "after the closer");
        assert_eq!(match_bracket(&b, 4), Some((3, 5)));
        assert_eq!(match_bracket(&b, 0), None);
        assert_eq!(match_bracket(&Buffer::from_text("(("), 1), None, "unbalanced");
        assert_eq!(match_bracket(&Buffer::from_text(")"), 1), None);
        assert_eq!(match_bracket(&Buffer::from_text("日(é)日"), 4), Some((3, 6)), "multi-byte text");
        assert_eq!(match_bracket(&Buffer::new(), 0), None);
        assert_eq!(match_bracket(&b, 999), Some((11, 1)), "caret past the end is clamped");
    }

    #[test]
    fn never_panics_at_any_offset_of_hostile_text() {
        let _serial = perfkit::serial();
        let text = "é(日[{\"'`)]}\n\t";
        let b = Buffer::from_text(text);
        for at in 0..text.len() + 3 {
            let _ = match_bracket(&b, at);
            for c in "([{\"')]}x".chars() {
                let mut d = doc(text);
                let sel = Selection::caret(at.min(d.buffer().len()));
                if d.buffer().is_char_boundary(sel.head) {
                    let _ = (type_char(&mut d, sel, c), type_closer(&d, sel, c));
                    let _ = (smart_newline_with_indent(&mut d, sel, "    "), smart_backspace(&mut d, sel));
                }
            }
        }
    }

    #[test]
    fn matching_is_bounded_on_a_huge_document() {
        let _serial = perfkit::serial();
        let n = MATCH_SCAN_LIMIT * 4;
        let text = format!("({}x{})", "a".repeat(n), "b".repeat(8));
        let b = Buffer::from_text(&text);
        assert_eq!(match_bracket(&b, 1), None, "partner is beyond the scan limit: gives up instead of scanning");
        let near = Buffer::from_text(&format!("({})", "a".repeat(MATCH_SCAN_LIMIT / 2)));
        assert_eq!(match_bracket(&near, 1), Some((0, near.len() - 1)));
        let nested = Buffer::from_text(&format!("{}{}", "(".repeat(100_000), ")".repeat(100_000)));
        assert_eq!(match_bracket(&nested, 1), Some((0, 199_999)), "100k levels of nesting");
        assert_eq!(match_bracket(&nested, 100_001), Some((100_000, 99_999)));
    }
}
