//! Pure multi-cursor / multi-selection primitives over [`Document`] and [`Buffer`].
//! Bounded to [`MAX_CURSORS`] cursors and applied atomically via [`Document::edit_batch`].

use crate::{editing, Buffer, Document, Motion, Selection};
use std::ops::Range;

pub const MAX_CURSORS: usize = 256;

/// Clamps, sorts ascending, merges overlapping selections, and caps at [`MAX_CURSORS`].
pub fn normalize(sels: &mut Vec<Selection>, buf: &Buffer) {
    for s in sels.iter_mut() {
        let a = buf.clamp_range(s.anchor..s.anchor).start;
        let h = buf.clamp_range(s.head..s.head).start;
        *s = Selection { anchor: a, head: h };
    }
    sels.sort_by_key(|s| {
        let r = s.range();
        (r.start, r.end)
    });
    let mut merged: Vec<Selection> = Vec::with_capacity(sels.len().min(MAX_CURSORS));
    for s in sels.drain(..) {
        if let Some(last) = merged.last_mut() {
            let lr = last.range();
            let sr = s.range();
            let overlaps = if last.is_empty() && s.is_empty() {
                lr.start == sr.start
            } else {
                sr.start < lr.end || (sr.start == lr.end && (last.is_empty() || s.is_empty()))
            };
            if overlaps {
                let start = lr.start.min(sr.start);
                let end = lr.end.max(sr.end);
                *last = if s.head >= s.anchor {
                    Selection { anchor: start, head: end }
                } else {
                    Selection { anchor: end, head: start }
                };
                continue;
            }
        }
        if merged.len() < MAX_CURSORS {
            merged.push(s);
        }
    }
    *sels = merged;
}

/// Toggles a caret at `pos` (Alt+Click): removes an existing caret at `pos` if more than one exists,
/// otherwise adds a new caret at `pos` (up to [`MAX_CURSORS`]).
pub fn toggle_or_add(sels: &mut Vec<Selection>, buf: &Buffer, pos: usize) {
    let pos = buf.clamp_range(pos..pos).start;
    if sels.len() > 1 {
        if let Some(idx) = sels.iter().position(|s| s.is_empty() && s.head == pos) {
            sels.remove(idx);
            return;
        }
    }
    if sels.len() < MAX_CURSORS {
        sels.push(Selection::caret(pos));
        normalize(sels, buf);
    }
}

/// Moves every cursor by `motion` (extending if `extend`), then normalizes overlapping cursors.
pub fn move_all(buf: &Buffer, sels: &mut Vec<Selection>, motion: Motion, extend: bool) {
    for s in sels.iter_mut() {
        let mut goal = None;
        let next = editing::move_head(buf, s.head, motion, &mut goal);
        *s = if extend { s.extend_to(next) } else { Selection::caret(next) };
    }
    normalize(sels, buf);
}

/// Inserts `text` at every selection/caret atomically as one undo step.
pub fn insert_all(doc: &mut Document, sels: &mut Vec<Selection>, text: &str) {
    normalize(sels, doc.buffer());
    if sels.is_empty() {
        return;
    }
    let edits: Vec<(Range<usize>, &str)> = sels.iter().map(|s| (s.range(), text)).collect();
    *sels = doc.edit_batch(&edits);
}

/// Backspaces at every cursor/selection atomically as one undo step.
pub fn backspace_all(doc: &mut Document, sels: &mut Vec<Selection>) {
    normalize(sels, doc.buffer());
    if sels.is_empty() {
        return;
    }
    let buf = doc.buffer();
    let mut ranges: Vec<Range<usize>> = Vec::with_capacity(sels.len());
    for s in sels.iter() {
        if !s.is_empty() {
            ranges.push(s.range());
        } else if s.head > 0 {
            let prev = buf.prev_boundary(s.head);
            ranges.push(prev..s.head);
        } else {
            ranges.push(0..0);
        }
    }
    let edits: Vec<(Range<usize>, &str)> = ranges.into_iter().map(|r| (r, "")).collect();
    *sels = doc.edit_batch(&edits);
    normalize(sels, doc.buffer());
}

/// Deletes forward at every cursor/selection atomically as one undo step.
pub fn delete_all(doc: &mut Document, sels: &mut Vec<Selection>) {
    normalize(sels, doc.buffer());
    if sels.is_empty() {
        return;
    }
    let buf = doc.buffer();
    let len = buf.len();
    let mut ranges: Vec<Range<usize>> = Vec::with_capacity(sels.len());
    for s in sels.iter() {
        if !s.is_empty() {
            ranges.push(s.range());
        } else if s.head < len {
            let next = buf.next_boundary(s.head);
            ranges.push(s.head..next);
        } else {
            ranges.push(len..len);
        }
    }
    let edits: Vec<(Range<usize>, &str)> = ranges.into_iter().map(|r| (r, "")).collect();
    *sels = doc.edit_batch(&edits);
    normalize(sels, doc.buffer());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_backspace_delete_and_atomic_undo_redo_work() {
        let mut doc = Document::from_bytes(b"foo bar\nfoo baz\nfoo qux\n", None);
        let mut sels = vec![
            Selection { anchor: 0, head: 3 },
            Selection { anchor: 8, head: 11 },
            Selection { anchor: 16, head: 19 },
        ];
        insert_all(&mut doc, &mut sels, "HELLO");
        assert_eq!(doc.to_text(), "HELLO bar\nHELLO baz\nHELLO qux\n");
        assert_eq!(sels, vec![Selection::caret(5), Selection::caret(15), Selection::caret(25)]);

        backspace_all(&mut doc, &mut sels);
        assert_eq!(doc.to_text(), "HELL bar\nHELL baz\nHELL qux\n");

        delete_all(&mut doc, &mut sels);
        assert_eq!(doc.to_text(), "HELLbar\nHELLbaz\nHELLqux\n");

        // Three atomic undos restore original text completely.
        assert!(doc.undo().is_some());
        assert_eq!(doc.to_text(), "HELL bar\nHELL baz\nHELL qux\n");
        assert!(doc.undo().is_some());
        assert_eq!(doc.to_text(), "HELLO bar\nHELLO baz\nHELLO qux\n");
        assert!(doc.undo().is_some());
        assert_eq!(doc.to_text(), "foo bar\nfoo baz\nfoo qux\n");

        // Redo restores step by step.
        assert!(doc.redo().is_some());
        assert_eq!(doc.to_text(), "HELLO bar\nHELLO baz\nHELLO qux\n");
    }

    #[test]
    fn normalize_merges_overlaps_and_caps_at_max_cursors() {
        let buf = Buffer::from_text(&"a".repeat(1000));
        let mut sels: Vec<Selection> = (0..400).map(|i| Selection::caret(i * 2)).collect();
        normalize(&mut sels, &buf);
        assert_eq!(sels.len(), MAX_CURSORS);

        let mut dup = vec![Selection::caret(5), Selection::caret(5), Selection { anchor: 4, head: 8 }];
        normalize(&mut dup, &buf);
        assert_eq!(dup, vec![Selection { anchor: 4, head: 8 }]);
    }

    #[test]
    fn toggle_or_add_and_utf8_backspace_are_safe() {
        let mut doc = Document::from_bytes("héllo\nhéllo\n".as_bytes(), None);
        let mut sels = vec![Selection::caret(3)];
        toggle_or_add(&mut sels, doc.buffer(), 10);
        assert_eq!(sels.len(), 2);
        backspace_all(&mut doc, &mut sels);
        assert_eq!(doc.to_text(), "hllo\nhllo\n");
        let second_head = sels[1].head;
        toggle_or_add(&mut sels, doc.buffer(), second_head);
        assert_eq!(sels.len(), 1);
    }
}
