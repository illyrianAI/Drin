//! UI-independent cursor movement and text editing on a `Document`, for editors that render the rope themselves.

use crate::{Buffer, Document, LineCol};
use std::ops::Range;

/// A selection in byte offsets; `head` is the moving end (the caret), `anchor` stays put.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn extend_to(self, head: usize) -> Self {
        Self { anchor: self.anchor, head }
    }

    /// Clamps both ends to the buffer after an external change.
    pub fn clamped(self, len: usize) -> Self {
        Self { anchor: self.anchor.min(len), head: self.head.min(len) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    PageUp(usize),
    PageDown(usize),
}

/// How far around the caret word motions look; keeps them O(1) on huge lines.
const WORD_WINDOW: usize = 2048;

/// Moves `head` by `motion`. `goal_col` remembers the wanted column across consecutive Up/Down moves.
pub fn move_head(buf: &Buffer, head: usize, motion: Motion, goal_col: &mut Option<usize>) -> usize {
    if !matches!(motion, Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)) {
        *goal_col = None;
    }
    match motion {
        Motion::Left => buf.prev_boundary(head),
        Motion::Right => buf.next_boundary(head),
        Motion::Up => vertical(buf, head, -1, goal_col),
        Motion::Down => vertical(buf, head, 1, goal_col),
        Motion::PageUp(n) => vertical(buf, head, -(n.max(1) as isize), goal_col),
        Motion::PageDown(n) => vertical(buf, head, n.max(1) as isize, goal_col),
        Motion::LineStart => buf.line_start(buf.line_of(head)),
        Motion::LineEnd => {
            let line = buf.line_of(head);
            buf.line_start(line) + buf.line_len(line)
        }
        Motion::DocStart => 0,
        Motion::DocEnd => buf.len(),
        Motion::WordLeft => word_left(buf, head),
        Motion::WordRight => word_right(buf, head),
    }
}

fn vertical(buf: &Buffer, head: usize, delta: isize, goal_col: &mut Option<usize>) -> usize {
    let pos = buf.line_col(head);
    let col = *goal_col.get_or_insert(pos.col - 1);
    let target = pos.line as isize - 1 + delta;
    if target < 0 {
        return 0;
    }
    if target as usize >= buf.len_lines() {
        return buf.len();
    }
    buf.offset_of(LineCol { line: target as usize + 1, col: col + 1 })
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

fn word_right(buf: &Buffer, head: usize) -> usize {
    let window = buf.slice_string(head..(head + WORD_WINDOW).min(buf.len()));
    let mut chars = window.char_indices().peekable();
    while chars.next_if(|(_, c)| class(*c) == Class::Space).is_some() {}
    if let Some(&(_, first)) = chars.peek() {
        let kind = class(first);
        while chars.next_if(|(_, c)| class(*c) == kind).is_some() {}
    }
    head + chars.peek().map_or(window.len(), |(i, _)| *i)
}

fn word_left(buf: &Buffer, head: usize) -> usize {
    let window = buf.slice_string(head.saturating_sub(WORD_WINDOW)..head);
    let base = head - window.len();
    let mut chars = window.char_indices().rev().peekable();
    while chars.next_if(|(_, c)| class(*c) == Class::Space).is_some() {}
    if let Some(&(_, last)) = chars.peek() {
        let kind = class(last);
        while chars.next_if(|(_, c)| class(*c) == kind).is_some() {}
    }
    base + chars.peek().map_or(0, |(i, c)| i + c.len_utf8())
}

/// Replaces the selection with `text` (typing merges into one undo step when `coalesce` and nothing was selected).
pub fn replace_selection(doc: &mut Document, sel: Selection, text: &str, coalesce: bool) -> Selection {
    let range = sel.range();
    doc.edit(range.clone(), text, coalesce && sel.is_empty());
    Selection::caret(range.start + text.len())
}

/// Like [`replace_selection`], normalising any CRLF in `text` to LF without copying large pastes twice.
pub fn replace_selection_normalizing(doc: &mut Document, sel: Selection, text: &str) -> Selection {
    let range = sel.range();
    let start = range.start;
    let added = doc.edit_normalizing(range, text);
    Selection::caret(start + added)
}

pub fn backspace(doc: &mut Document, sel: Selection) -> Selection {
    if !sel.is_empty() {
        return replace_selection(doc, sel, "", false);
    }
    let start = doc.buffer().prev_boundary(sel.head);
    if start == sel.head {
        return sel;
    }
    doc.edit(start..sel.head, "", true);
    Selection::caret(start)
}

pub fn delete_forward(doc: &mut Document, sel: Selection) -> Selection {
    if !sel.is_empty() {
        return replace_selection(doc, sel, "", false);
    }
    let end = doc.buffer().next_boundary(sel.head);
    if end == sel.head {
        return sel;
    }
    doc.edit(sel.head..end, "", true);
    sel
}

/// Inserts a newline that keeps the current line's leading whitespace.
pub fn insert_newline(doc: &mut Document, sel: Selection) -> Selection {
    let buf = doc.buffer();
    let line = buf.line_of(sel.range().start);
    // Looking at the first 512 characters is plenty to find the indentation (and keeps Enter cheap on a huge line).
    let indent: String = buf.line_prefix(line, 512).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    replace_selection(doc, sel, &format!("\n{indent}"), false)
}

pub fn selected_text(doc: &Document, sel: Selection) -> String {
    doc.buffer().slice_string(sel.range())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::from_bytes(text.as_bytes(), None)
    }

    fn mv(text: &str, from: usize, m: Motion) -> usize {
        move_head(doc(text).buffer(), from, m, &mut None)
    }

    #[test]
    fn horizontal_and_line_motions() {
        assert_eq!(mv("aé日", 1, Motion::Right), 3);
        assert_eq!(mv("aé日", 3, Motion::Left), 1);
        assert_eq!(mv("ab", 2, Motion::Right), 2);
        assert_eq!(mv("ab\ncd", 4, Motion::LineStart), 3);
        assert_eq!(mv("ab\ncd", 3, Motion::LineEnd), 5);
        assert_eq!(mv("ab\ncd", 4, Motion::DocStart), 0);
        assert_eq!(mv("ab\ncd", 0, Motion::DocEnd), 5);
    }

    #[test]
    fn vertical_keeps_goal_column() {
        let d = doc("long line\nab\nlong line\n");
        let mut goal = None;
        let down1 = move_head(d.buffer(), 6, Motion::Down, &mut goal); // col 6 -> short line clamps
        assert_eq!(down1, 12);
        let down2 = move_head(d.buffer(), down1, Motion::Down, &mut goal);
        assert_eq!(down2, 13 + 6, "goal column restored on the longer line");
        assert_eq!(move_head(d.buffer(), 3, Motion::Up, &mut None), 0, "up from first line goes to start");
        assert_eq!(mv("a\nb", 2, Motion::Down), 3, "down from last line goes to end");
    }

    #[test]
    fn word_motions() {
        assert_eq!(mv("foo  bar_baz, x", 0, Motion::WordRight), 3);
        assert_eq!(mv("foo  bar_baz, x", 3, Motion::WordRight), 12);
        assert_eq!(mv("foo  bar_baz, x", 12, Motion::WordRight), 13);
        assert_eq!(mv("foo  bar_baz, x", 15, Motion::WordLeft), 14);
        assert_eq!(mv("foo  bar_baz, x", 12, Motion::WordLeft), 5);
        assert_eq!(mv("foo  bar", 5, Motion::WordLeft), 0);
    }

    #[test]
    fn typing_coalesces_and_undoes() {
        let mut d = doc("");
        let mut sel = Selection::caret(0);
        for c in "hello".chars() {
            sel = replace_selection(&mut d, sel, &c.to_string(), true);
        }
        sel = backspace(&mut d, sel);
        sel = backspace(&mut d, sel);
        assert_eq!(d.to_text(), "hel");
        d.undo(); // the two backspaces
        assert_eq!(d.to_text(), "hello");
        d.undo(); // the typing
        assert_eq!(d.to_text(), "");
        assert!(!d.is_dirty());
        let _ = sel;
    }

    #[test]
    fn selection_replace_delete_newline() {
        let mut d = doc("  fn main() {}");
        let sel = Selection { anchor: 5, head: 9 };
        assert_eq!(selected_text(&d, sel), "main");
        let sel = replace_selection(&mut d, sel, "run", false);
        assert_eq!((d.to_text().as_str(), sel), ("  fn run() {}", Selection::caret(8)));
        let sel = insert_newline(&mut d, Selection::caret(12));
        assert_eq!(d.to_text(), "  fn run() {\n  }");
        assert_eq!(sel, Selection::caret(15));
        let sel = delete_forward(&mut d, Selection::caret(0));
        assert_eq!((d.to_text().as_str(), sel), (" fn run() {\n  }", Selection::caret(0)));
        assert_eq!(backspace(&mut d, Selection::caret(0)), Selection::caret(0));
    }
}
