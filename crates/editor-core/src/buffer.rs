//! Rope-backed text buffer: O(log n) edits and line lookups, cheap O(1) snapshots.
//!
//! Line breaks are `\n` only (text is LF-normalised on load), matching `position::line_count`.

use crate::{Edit, LineCol};
use ropey::{Rope, RopeBuilder};
use std::{fmt, ops::Range};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buffer {
    rope: Rope,
}

impl Buffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_text(text: &str) -> Self {
        Self { rope: Rope::from_str(text) }
    }

    pub(crate) fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Builds a buffer from text that may contain CRLF, converting to LF while building (no intermediate `String`).
    pub fn from_text_normalizing(text: &str) -> Self {
        if !text.contains('\r') {
            return Self::from_text(text);
        }
        let mut builder = RopeBuilder::new();
        for (i, part) in text.split("\r\n").enumerate() {
            if i > 0 {
                builder.append("\n");
            }
            builder.append(part);
        }
        Self { rope: builder.finish() }
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// Number of lines (a trailing newline starts an empty last line).
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// Counts whitespace-separated words by streaming rope chunks (zero heap allocation).
    pub fn word_count(&self) -> usize {
        let mut count = 0usize;
        let mut in_word = false;
        for chunk in self.rope.chunks() {
            for c in chunk.chars() {
                if c.is_whitespace() {
                    in_word = false;
                } else if !in_word {
                    in_word = true;
                    count += 1;
                }
            }
        }
        count
    }

    /// Leading indentation width in visual columns for 0-based `line` (zero heap allocation).
    pub fn line_indent_columns(&self, line: usize, tab_width: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let mut cols = 0usize;
        for b in self.rope.line(line).bytes() {
            match b {
                b' ' => cols += 1,
                b'\t' => cols += tab_width,
                _ => break,
            }
        }
        cols
    }

    fn char_of(&self, byte: usize) -> usize {
        self.rope.byte_to_char(byte.min(self.len()))
    }

    /// End of a prefix of at most `max` bytes that stops at a line boundary (the whole text if it is shorter).
    /// A first line longer than `max` is cut at a character boundary instead.
    pub fn line_aligned_prefix(&self, max: usize) -> usize {
        if self.len() <= max {
            return self.len();
        }
        match self.line_start(self.line_of(max)) {
            0 => (0..=max).rev().find(|b| self.is_char_boundary(*b)).unwrap_or(0),
            start => start,
        }
    }

    /// Character index of a byte offset, O(log n).
    pub fn byte_to_char(&self, byte: usize) -> usize {
        self.char_of(byte)
    }

    /// Byte offset of a character index (clamped to the end), O(log n).
    pub fn char_to_byte(&self, ch: usize) -> usize {
        self.rope.char_to_byte(ch.min(self.len_chars()))
    }

    /// True if `byte` is within bounds and on a UTF-8 character boundary.
    pub fn is_char_boundary(&self, byte: usize) -> bool {
        byte <= self.len() && self.rope.char_to_byte(self.rope.byte_to_char(byte)) == byte
    }

    /// Previous character boundary before `byte` (0 at the start).
    pub fn prev_boundary(&self, byte: usize) -> usize {
        let c = self.char_of(byte);
        self.rope.char_to_byte(c.saturating_sub(1))
    }

    /// Next character boundary after `byte` (end of text at the end).
    pub fn next_boundary(&self, byte: usize) -> usize {
        let c = self.char_of(byte);
        self.rope.char_to_byte((c + 1).min(self.len_chars()))
    }

    /// Number of characters in a byte range.
    pub fn chars_in(&self, range: Range<usize>) -> usize {
        self.char_of(range.end).saturating_sub(self.char_of(range.start))
    }

    /// The range with its ends ordered, clamped to the text and rounded down to character boundaries, so that no
    /// caller (a stale selection, a hostile offset) can hand the rope an invalid span and make it panic.
    pub fn clamp_range(&self, range: Range<usize>) -> Range<usize> {
        let chars = self.char_range(range);
        let start = self.rope.char_to_byte(chars.start);
        let end = if chars.is_empty() { start } else { self.rope.char_to_byte(chars.end) };
        start..end
    }

    // Rope edits take character indices. Clamp once without converting back and forth
    // through byte offsets, and only look up the caret once for insertions.
    fn char_range(&self, range: Range<usize>) -> Range<usize> {
        let a = self.char_of(range.start);
        let b = if range.start == range.end { a } else { self.char_of(range.end) };
        a.min(b)..a.max(b)
    }

    pub fn slice_string(&self, range: Range<usize>) -> String {
        if range.start == range.end {
            return String::new();
        }
        self.rope.slice(self.char_range(range)).to_string()
    }

    pub fn insert(&mut self, byte: usize, text: &str) {
        self.rope.insert(self.char_of(byte), text);
    }

    pub fn remove(&mut self, range: Range<usize>) {
        self.rope.remove(self.char_range(range));
    }

    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        let range = self.char_range(range);
        let start = range.start;
        if !range.is_empty() {
            self.rope.remove(range);
        }
        self.rope.insert(start, text);
    }

    /// Replaces `range` with `text`, normalising CRLF to LF while building without an intermediate `String`.
    /// Returns the number of inserted LF-normalised bytes.
    pub fn replace_normalizing(&mut self, range: Range<usize>, text: &str) -> usize {
        if !text.contains('\r') {
            self.replace(range, text);
            return text.len();
        }
        let range = self.char_range(range);
        let start = range.start;
        self.rope.remove(range);
        let norm = Self::from_text_normalizing(text);
        let added = norm.len();
        let tail = self.rope.split_off(start);
        self.rope.append(norm.rope);
        self.rope.append(tail);
        added
    }

    /// Appends the valid char-aligned `range` of bytes directly into `sink` without allocating a `String`.
    pub(crate) fn write_byte_range_into(&self, range: Range<usize>, sink: &mut BufferSink) {
        let range = self.clamp_range(range);
        if range.is_empty() {
            return;
        }
        for chunk in self.rope.byte_slice(range).chunks() {
            let _ = fmt::Write::write_str(sink, chunk);
        }
    }

    /// 0-based line containing `byte`.
    pub fn line_of(&self, byte: usize) -> usize {
        self.rope.byte_to_line(byte.min(self.len()))
    }

    /// Byte offset where 0-based `line` starts (clamped to the end).
    pub fn line_start(&self, line: usize) -> usize {
        if line >= self.len_lines() {
            self.len()
        } else {
            self.rope.line_to_byte(line)
        }
    }

    /// Text of 0-based `line` without its trailing newline. Copies the whole line: for a possibly huge line use
    /// [`Self::line_prefix`] and [`Self::line_len`].
    pub fn line_text(&self, line: usize) -> String {
        if line >= self.len_lines() {
            return String::new();
        }
        let mut text = self.rope.line(line).to_string();
        if text.ends_with('\n') {
            text.pop();
        }
        text
    }

    /// Iterates borrowed chunk iterators for successive lines, excluding each trailing LF.
    /// Unlike repeated line lookups, traversal advances through the rope in order.
    pub fn chunks_by_line(&self) -> impl Iterator<Item = impl Iterator<Item = &str> + Clone> {
        self.rope.lines().map(|line| {
            let len = line.len_bytes();
            let end = len - usize::from(len > 0 && line.byte(len - 1) == b'\n');
            line.byte_slice(..end).chunks()
        })
    }

    /// Length in bytes of 0-based `line` without its trailing newline, O(log n) however long the line is.
    pub fn line_len(&self, line: usize) -> usize {
        if line >= self.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let len = slice.len_bytes();
        len - usize::from(len > 0 && slice.byte(len - 1) == b'\n')
    }

    /// The first `max_chars` characters of 0-based `line` (never its newline), copying only that much: a 50 MB
    /// single-line file costs the same as a short one.
    pub fn line_prefix(&self, line: usize, max_chars: usize) -> String {
        self.line_char_slice(line, 0..max_chars)
    }

    /// Character count without the newline, using the rope's stored counts.
    pub fn line_char_len(&self, line: usize) -> usize {
        if line >= self.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let len = slice.len_chars();
        len - usize::from(len > 0 && slice.char(len - 1) == '\n')
    }

    /// Copies an indexed character range, never scanning or copying the preceding text.
    pub fn line_char_slice(&self, line: usize, range: Range<usize>) -> String {
        if line >= self.len_lines() {
            return String::new();
        }
        let len = self.line_char_len(line);
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        self.rope.line(line).slice(start..end).to_string()
    }

    pub fn line_col(&self, byte: usize) -> LineCol {
        let byte = byte.min(self.len());
        let line = self.line_of(byte);
        let col = self.rope.byte_to_char(byte) - self.rope.line_to_char(line);
        LineCol { line: line + 1, col: col + 1 }
    }

    /// Byte offset for a 1-based position, clamped to the end of its line.
    pub fn offset_of(&self, pos: LineCol) -> usize {
        let line = pos.line.saturating_sub(1);
        if line >= self.len_lines() {
            return self.len();
        }
        let start = self.rope.line_to_char(line);
        let slice = self.rope.line(line);
        let has_nl = slice.len_bytes() > 0 && slice.byte(slice.len_bytes() - 1) == b'\n';
        let max = slice.len_chars() - usize::from(has_nl);
        self.rope.char_to_byte(start + pos.col.saturating_sub(1).min(max))
    }

    pub fn chunks(&self) -> impl Iterator<Item = &str> {
        self.rope.chunks()
    }

    /// O(log n) structural sub-buffer slice sharing untouched rope chunks.
    pub fn slice_buffer(&self, range: Range<usize>) -> Self {
        let range = self.char_range(range);
        if range.start == 0 && range.end == self.len_chars() {
            return self.clone();
        }
        let mut rope = self.rope.clone();
        if range.end < rope.len_chars() {
            rope.remove(range.end..);
        }
        if range.start > 0 {
            rope.remove(..range.start);
        }
        Self { rope }
    }

    /// O(log n) appends `other` onto this buffer without re-copying chunks.
    pub fn append_buffer(&mut self, other: Self) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            self.rope = other.rope;
        } else {
            self.rope.append(other.rope);
        }
    }

    pub fn eq_str(&self, other: &str) -> bool {
        if self.len() != other.len() {
            return false;
        }
        let mut rest = other.as_bytes();
        self.chunks().all(|c| {
            let ok = rest.starts_with(c.as_bytes());
            rest = &rest[c.len()..];
            ok
        })
    }

    /// Length in bytes of the common prefix of two buffers (compared chunk by chunk, no copies).
    pub fn common_prefix_len(&self, other: &Buffer) -> usize {
        let (mut a, mut b) = (self.chunks().peekable(), other.chunks().peekable());
        let (mut ra, mut rb): (&[u8], &[u8]) = (&[], &[]);
        let mut matched = 0;
        loop {
            if ra.is_empty() {
                match a.next() {
                    Some(c) => ra = c.as_bytes(),
                    None => break,
                }
            }
            if rb.is_empty() {
                match b.next() {
                    Some(c) => rb = c.as_bytes(),
                    None => break,
                }
            }
            let n = ra.len().min(rb.len());
            if ra[..n] == rb[..n] {
                matched += n;
                ra = &ra[n..];
                rb = &rb[n..];
            } else if let Some(i) = ra[..n].iter().zip(&rb[..n]).position(|(x, y)| x != y) {
                matched += i;
                break;
            }
        }
        // Never end inside a multi-byte character.
        while !self.is_char_boundary(matched) {
            matched -= 1;
        }
        matched
    }

    /// Byte length of a common UTF-8 suffix. Walk leaves backwards without flattening either rope.
    pub fn common_suffix_len(&self, other: &Self) -> usize {
        let mut a = self.rope.chunks_at_byte(self.len()).0;
        let mut b = other.rope.chunks_at_byte(other.len()).0;
        let (mut x, mut y): (&[u8], &[u8]) = (&[], &[]);
        let mut matched = 0;
        loop {
            if x.is_empty() {
                let Some(chunk) = a.prev() else { break };
                x = chunk.as_bytes();
            }
            if y.is_empty() {
                let Some(chunk) = b.prev() else { break };
                y = chunk.as_bytes();
            }
            let n = x.len().min(y.len());
            let (left, x_tail) = x.split_at(x.len() - n);
            let (right, y_tail) = y.split_at(y.len() - n);
            if x_tail != y_tail {
                matched += x_tail.iter().rev().zip(y_tail.iter().rev()).take_while(|(u, v)| u == v).count();
                break;
            }
            x = left;
            y = right;
            matched += n;
        }
        while matched > 0 && !self.is_char_boundary(self.len() - matched) {
            matched -= 1;
        }
        matched
    }

    /// The differing region between this buffer and `new`, found by trimming the common prefix and suffix
    /// without copying anything. Costs O(size of the unchanged prefix/suffix) byte comparisons.
    pub fn diff_ranges(&self, new: &str) -> Option<DiffRange> {
        let nb = new.as_bytes();
        let mut prefix = 0;
        'outer: for chunk in self.chunks() {
            let cb = chunk.as_bytes();
            let n = cb.len().min(nb.len() - prefix);
            match cb[..n].iter().zip(&nb[prefix..prefix + n]).position(|(a, b)| a != b) {
                Some(i) => {
                    prefix += i;
                    break 'outer;
                }
                None => prefix += n,
            }
            if n < cb.len() {
                break;
            }
        }
        if prefix == self.len() && self.len() == new.len() {
            return None;
        }
        while !(new.is_char_boundary(prefix) && self.is_char_boundary(prefix)) {
            prefix -= 1;
        }
        let max_suffix = self.len().min(new.len()) - prefix;
        let mut suffix = 0;
        let mut old_bytes = self.rope.bytes_at(self.len()).reversed();
        for nbyte in nb.iter().rev().take(max_suffix) {
            if old_bytes.next() != Some(*nbyte) {
                break;
            }
            suffix += 1;
        }
        while !(new.is_char_boundary(new.len() - suffix) && self.is_char_boundary(self.len() - suffix)) {
            suffix -= 1;
        }
        Some(DiffRange { start: prefix, old_end: self.len() - suffix, new_end: new.len() - suffix })
    }

    /// Minimal edit turning this buffer into `new` (copies the differing region; see `diff_ranges`).
    pub fn diff_against(&self, new: &str) -> Option<Edit> {
        self.diff_ranges(new).map(|d| Edit {
            start: d.start,
            removed: self.slice_string(d.start..d.old_end),
            inserted: new[d.start..d.new_end].to_owned(),
        })
    }
}

/// Where two texts differ: `old[start..old_end]` was replaced by `new[start..new_end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffRange {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
}

const BUFFER_SINK_STAGE: usize = 32 * 1024;

/// Builds a `Buffer` from streamed text pieces without ever holding the whole text as a `String`.
#[derive(Default)]
pub struct BufferSink {
    builder: RopeBuilder,
    stage: String,
}

impl BufferSink {
    fn flush_stage(&mut self) {
        if !self.stage.is_empty() {
            self.builder.append(&self.stage);
            self.stage.clear();
        }
    }

    pub fn finish(mut self) -> Buffer {
        self.flush_stage();
        Buffer { rope: self.builder.finish() }
    }
}

impl fmt::Write for BufferSink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.is_empty() {
            return Ok(());
        }
        if s.len() >= BUFFER_SINK_STAGE {
            self.flush_stage();
            self.builder.append(s);
            return Ok(());
        }
        if self.stage.len() + s.len() > BUFFER_SINK_STAGE {
            self.flush_stage();
        }
        self.stage.push_str(s);
        Ok(())
    }
}

/// Forward sequential byte cursor over a `Buffer`'s rope chunks (zero O(log n) B-tree walks per span).
pub(crate) struct ForwardByteCursor<'a> {
    chunks: ropey::iter::Chunks<'a>,
    cur: &'a str,
    pos: usize,
}

impl<'a> ForwardByteCursor<'a> {
    pub(crate) fn new(buf: &'a Buffer, start_byte: usize) -> Self {
        let start = buf.clamp_range(start_byte..start_byte).start;
        let (mut chunks, chunk_byte_idx, _, _) = buf.rope.chunks_at_byte(start);
        let cur = match chunks.next() {
            Some(c) => &c[start - chunk_byte_idx..],
            None => "",
        };
        Self { chunks, cur, pos: start }
    }

    pub(crate) fn copy_to(&mut self, target_byte: usize, sink: &mut BufferSink) {
        while self.pos < target_byte {
            if self.cur.is_empty() {
                match self.chunks.next() {
                    Some(c) => self.cur = c,
                    None => break,
                }
            }
            let want = target_byte - self.pos;
            if want >= self.cur.len() {
                let _ = fmt::Write::write_str(sink, self.cur);
                self.pos += self.cur.len();
                self.cur = "";
            } else {
                let _ = fmt::Write::write_str(sink, &self.cur[..want]);
                self.cur = &self.cur[want..];
                self.pos += want;
            }
        }
    }

    pub(crate) fn skip_to(&mut self, target_byte: usize) {
        while self.pos < target_byte {
            if self.cur.is_empty() {
                match self.chunks.next() {
                    Some(c) => self.cur = c,
                    None => break,
                }
            }
            let want = target_byte - self.pos;
            if want >= self.cur.len() {
                self.pos += self.cur.len();
                self.cur = "";
            } else {
                self.cur = &self.cur[want..];
                self.pos += want;
            }
        }
    }
}

impl Buffer {
    /// Appends the whole text to `out` (one copy; reuses `out`'s capacity).
    pub fn write_into(&self, out: &mut String) {
        out.reserve(self.len());
        self.chunks().for_each(|c| out.push_str(c));
    }
}

impl fmt::Display for Buffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chunks().try_for_each(|c| f.write_str(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_and_lines() {
        let mut b = Buffer::from_text("héllo\nwörld\n");
        assert_eq!((b.len(), b.len_chars(), b.len_lines()), (14, 12, 3));
        b.insert(b.len() - 1, "!");
        b.replace(0..1, "J");
        assert_eq!(b.to_string(), "Jéllo\nwörld!\n");
        b.remove(0..b.line_start(1));
        assert_eq!(b.to_string(), "wörld!\n");
        assert_eq!(b.line_text(0), "wörld!");
        assert_eq!(b.line_text(1), "");
    }

    #[test]
    fn line_col_matches_position_module() {
        let text = "ab\ncdé\nf";
        let b = Buffer::from_text(text);
        for off in [0, 2, 3, 5, 8] {
            let lc = b.line_col(off);
            assert_eq!(lc, LineCol::from_offset(text, off));
            assert_eq!(b.offset_of(lc), off);
        }
        assert_eq!(b.offset_of(LineCol { line: 1, col: 99 }), 2, "clamped before the newline");
        assert_eq!(b.offset_of(LineCol { line: 99, col: 1 }), text.len());
    }

    #[test]
    fn diff_matches_string_diff() {
        for (a, b) in [
            ("hello", "help"),
            ("", "x"),
            ("héllo wörld", "héllo wörld!"),
            ("abc", ""),
            ("aé", "aè"),
            ("日本語", "日本"),
            ("aaa", "aaaa"),
        ] {
            let rope = Buffer::from_text(a);
            let e = rope.diff_against(b).unwrap();
            assert_eq!(Some(&e), Edit::diff(a, b).as_ref(), "{a:?} -> {b:?}");
            let mut r = rope.clone();
            e.apply(&mut r);
            assert_eq!(r.to_string(), b);
        }
        assert!(Buffer::from_text("same").diff_against("same").is_none());
    }

    #[test]
    fn diff_across_many_chunks() {
        let old = "line of text\n".repeat(50_000);
        let mut new = old.clone();
        new.insert_str(old.len() / 2, "INSERTED");
        let b = Buffer::from_text(&old);
        let e = b.diff_against(&new).unwrap();
        assert_eq!((e.start, e.removed.as_str(), e.inserted.as_str()), (old.len() / 2, "", "INSERTED"));
    }

    #[test]
    fn normalizing_build_equals_replace_then_build() {
        for text in ["", "no cr\nat all", "a\r\nb\r\n", "\r\n\r\n", "lone\rcr and \r\n crlf", "end\r\n"] {
            let expected = Buffer::from_text(&text.replace("\r\n", "\n"));
            assert_eq!(Buffer::from_text_normalizing(text), expected, "{text:?}");
        }
        let big = "line one\r\nline two\r\n".repeat(50_000);
        assert_eq!(Buffer::from_text_normalizing(&big).to_string(), big.replace("\r\n", "\n"));
    }

    #[test]
    fn suffix_matches_utf8_across_differently_sized_chunks() {
        let tail = "文🙂x".repeat(1700);
        let a = Buffer::from_text(&format!("α{tail}"));
        let b = Buffer::from_text(&format!("123ϱ{tail}"));
        assert_eq!(a.common_suffix_len(&b), tail.len());
        assert_eq!(a.common_suffix_len(&a), a.len());
        assert_eq!(a.common_suffix_len(&Buffer::new()), 0);
    }

    #[test]
    fn common_prefix_len_handles_unaligned_chunks_and_utf8() {
        let a = Buffer::from_text(&("é日x".repeat(40_000) + "A"));
        let b = Buffer::from_text(&("é日x".repeat(40_000) + "B"));
        assert_eq!(a.common_prefix_len(&b), a.len() - 1);
        assert_eq!(a.common_prefix_len(&a.clone()), a.len());
        assert_eq!(Buffer::new().common_prefix_len(&a), 0);
        let c = Buffer::from_text("aé");
        let d = Buffer::from_text("aè");
        assert_eq!(c.common_prefix_len(&d), 1, "é and è share a first byte but the prefix stops at the boundary");
    }

    #[test]
    fn sink_builds_a_buffer_from_pieces_and_write_into_reuses_capacity() {
        use std::fmt::Write;
        let mut sink = BufferSink::default();
        for piece in ["héllo ", "wörld\n", &"x".repeat(10_000)] {
            sink.write_str(piece).unwrap();
        }
        let b = sink.finish();
        assert_eq!(b.to_string(), format!("héllo wörld\n{}", "x".repeat(10_000)));
        let mut out = String::with_capacity(b.len());
        let ptr = out.as_ptr();
        b.write_into(&mut out);
        assert_eq!(out.len(), b.len());
        assert_eq!(out.as_ptr(), ptr, "no reallocation when capacity suffices");
    }

    #[test]
    fn line_aligned_prefix_stops_at_a_line_boundary() {
        let b = Buffer::from_text("aaa\nbbb\nccc\n");
        assert_eq!(b.line_aligned_prefix(100), b.len());
        assert_eq!(b.line_aligned_prefix(9), 8, "the third line would be cut, so stop after the second");
        assert_eq!(b.line_aligned_prefix(8), 8);
        let long = Buffer::from_text("é".repeat(100).as_str());
        let cut = long.line_aligned_prefix(51);
        assert!(cut <= 51 && long.is_char_boundary(cut) && cut > 0, "{cut}");
    }

    #[test]
    fn snapshots_are_independent() {
        let mut a = Buffer::from_text("one");
        let snapshot = a.clone();
        a.insert(3, " two");
        assert_eq!(snapshot.to_string(), "one");
        assert!(a.eq_str("one two") && !a.eq_str("one tw0"));
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)] // reversed ranges are the point of this test
    fn ranges_are_ordered_clamped_and_aligned_so_the_rope_can_never_panic() {
        let b = Buffer::from_text("héllo wörld");
        assert_eq!(b.clamp_range(5..2), 1..5, "reversed and rounded down to the start of `é`: the same span as 2..5");
        assert_eq!(b.clamp_range(0..9999), 0..b.len());
        assert_eq!(b.clamp_range(9999..8888), b.len()..b.len());
        assert_eq!(b.clamp_range(2..2), 1..1, "byte 2 is inside `é` and rounds down to its start");
        assert_eq!(b.slice_string(5..1), b.slice_string(1..5));
        assert_eq!(b.slice_string(0..usize::MAX), "héllo wörld");
        let mut c = b.clone();
        c.remove(usize::MAX..3);
        assert_eq!(c.slice_string(0..c.len()), "hé");
        let mut d = Buffer::from_text("abc");
        d.replace(100..200, "x");
        assert_eq!(d.slice_string(0..d.len()), "abcx");
    }

    #[test]
    fn edits_and_slices_share_the_same_clamped_utf8_span() {
        let original = "aé中🌍\nZ";
        let buf = Buffer::from_text(original);
        for start in (0..=original.len()).chain([usize::MAX]) {
            for end in (0..=original.len()).chain([usize::MAX]) {
                let range = start..end;
                let floor = |i: usize| original.floor_char_boundary(i);
                let span = floor(start.min(end))..floor(start.max(end));
                assert_eq!(buf.clamp_range(range.clone()), span);
                assert_eq!(buf.slice_string(range.clone()), original[span.clone()]);
                assert!(buf.slice_buffer(range.clone()).eq_str(&original[span.clone()]));
                let mut expected = original.to_owned();
                expected.replace_range(span, "ü\n");
                let mut edited = buf.clone();
                edited.replace(range.clone(), "ü\n");
                assert!(edited.eq_str(&expected));
                let mut normalized = buf.clone();
                assert_eq!(normalized.replace_normalizing(range, "ü\r\n"), "ü\n".len());
                assert_eq!(normalized, edited);
            }
        }
    }

    #[test]
    fn line_len_and_line_prefix_agree_with_line_text() {
        let b = Buffer::from_text("héllo\n\nwörld 日本😀\nlast without newline");
        for line in 0..b.len_lines() + 2 {
            let text = b.line_text(line);
            assert_eq!(b.line_len(line), text.len(), "line {line}");
            assert_eq!(b.line_prefix(line, usize::MAX), text, "line {line}");
            for n in 0..text.chars().count() + 2 {
                let want: String = text.chars().take(n).collect();
                assert_eq!(b.line_prefix(line, n), want, "line {line}, {n} chars");
            }
        }
        assert_eq!(b.line_len(99), 0);
        assert_eq!(b.line_prefix(99, 5), "");
        let b = Buffer::from_text("aé日本\nnext");
        assert_eq!(b.line_char_len(0), 4);
        assert_eq!(b.line_char_slice(0, 1..3), "é日");
        assert_eq!(b.line_char_slice(0, 3..usize::MAX), "本");
        assert_eq!(b.line_char_slice(0, 99..100), "");
        assert_eq!(Buffer::new().line_len(0), 0);
        assert_eq!(Buffer::from_text("\n").line_len(0), 0);
        assert_eq!(Buffer::from_text("a\n").line_len(1), 0, "the empty line after a final newline");
    }

    #[test]
    fn sequential_line_chunks_preserve_unicode_empty_and_long_lines() {
        for text in ["".to_owned(), "héllo\n\n日本\n".to_owned(), format!("{}\nend", "é".repeat(10_000))] {
            let b = Buffer::from_text(&text);
            let lines: Vec<String> = b.chunks_by_line().map(|chunks| chunks.collect()).collect();
            assert_eq!(lines.len(), b.len_lines());
            for (index, line) in lines.iter().enumerate() {
                assert_eq!(*line, b.line_text(index));
            }
        }
    }

    #[test]
    fn offset_of_clamps_to_the_end_of_the_line_without_scanning_it() {
        let b = Buffer::from_text("ab\ncdé\n");
        assert_eq!(b.offset_of(LineCol { line: 1, col: 99 }), 2);
        assert_eq!(b.offset_of(LineCol { line: 2, col: 99 }), 3 + "cdé".len());
        assert_eq!(b.offset_of(LineCol { line: 3, col: 5 }), b.len());
        assert_eq!(b.offset_of(LineCol { line: 99, col: 1 }), b.len());
        assert_eq!(b.offset_of(LineCol { line: 0, col: 0 }), 0);
    }

    #[test]
    fn helpers_on_a_huge_line_do_not_copy_it() {
        let _serial = perfkit::serial();
        let b = Buffer::from_text(&"x".repeat(8 * 1024 * 1024));
        let (_, stats) = perfkit::measure(|| {
            assert_eq!(b.line_len(0), 8 * 1024 * 1024);
            assert_eq!(b.line_prefix(0, 100).len(), 100);
            assert_eq!(b.offset_of(LineCol { line: 1, col: 50 }), 49);
        });
        assert!(stats.peak_extra < 64 * 1024, "peak {} bytes", stats.peak_extra);
    }

    #[test]
    fn word_count_and_indent_columns_stream_with_zero_heap_allocation() {
        let _serial = perfkit::serial();
        let line = "\t  alpha beta\tgamma\n";
        let repeats = 50_000;
        let b = Buffer::from_text(&line.repeat(repeats));
        let (words, stats) = perfkit::measure(|| {
            assert_eq!(b.line_indent_columns(0, 4), 6);
            assert_eq!(b.line_indent_columns(repeats - 1, 4), 6);
            assert_eq!(b.line_indent_columns(repeats + 5, 4), 0);
            b.word_count()
        });
        assert_eq!(words, repeats * 3);
        assert!(
            stats.peak_extra < 1024,
            "streaming word_count / line_indent_columns must be O(1) heap, got {} bytes",
            stats.peak_extra
        );
        assert_eq!(Buffer::from_text("   \t\n").word_count(), 0);
        assert_eq!(Buffer::from_text("héllo\u{00A0}wörld").word_count(), 2);
        assert_eq!(Buffer::from_text("   \t  x").line_indent_columns(0, 4), 9);
    }

    #[test]
    fn replace_normalizing_streams_crlf_without_intermediate_string_copy() {
        let _serial = perfkit::serial();
        let crlf = "alpha beta\r\ngamma\r\n".repeat(200_000); // ~3.8 MB
        let expected_added = crlf.len() - 400_000;
        let mut buf = Buffer::from_text("prefix--suffix");
        let (added, stats) = perfkit::measure(|| buf.replace_normalizing(7..7, &crlf));
        assert_eq!(added, expected_added);
        assert!(buf.slice_string(0..18).starts_with("prefix-alpha beta\n"));
        assert!(buf.slice_string(buf.len() - 7..buf.len()) == "-suffix");
        let ratio = stats.peak_extra as f64 / crlf.len() as f64;
        assert!(ratio < 1.35, "CRLF normalizing paste peaked at {ratio:.2}× input");
    }
}
