//! A document: rope text + history + file metadata.

use crate::{buffer::BufferSink, Buffer, Edit, History, LineEnding, TextEncoding};
use std::{
    fmt,
    io::{self, Write},
    ops::Range,
    path::PathBuf,
};

/// Largest changed region stored as copied text in history; bigger changes use a snapshot.
const SPLICE_LIMIT: usize = 256 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Document {
    buffer: Buffer,
    pub history: History,
    pub path: Option<PathBuf>,
    pub line_ending: LineEnding,
    pub encoding: TextEncoding,
    /// True when the file held bytes that are not valid in its encoding and were replaced by U+FFFD on load.
    /// Saving it would overwrite those bytes, so the UI asks first.
    pub lossy: bool,
}

impl Document {
    pub fn new() -> Self {
        Self { line_ending: LineEnding::PLATFORM, ..Self::default() }
    }

    /// Builds a document from raw file bytes.
    pub fn from_bytes(bytes: &[u8], path: Option<PathBuf>) -> Self {
        let decoded = TextEncoding::decode_checked(bytes);
        let line_ending = LineEnding::detect(&decoded.text);
        let buffer = Buffer::from_text_normalizing(&decoded.text);
        Self {
            buffer,
            history: History::default(),
            path,
            line_ending,
            encoding: decoded.encoding,
            lossy: decoded.lossy,
        }
    }

    /// Decodes directly into a rope without an intermediate full-file byte or text allocation.
    pub fn from_reader(reader: &mut dyn io::Read, path: Option<PathBuf>) -> io::Result<Self> {
        Self::from_reader_limited(reader, path, usize::MAX)
    }

    /// Enforces a decoded-text byte budget before appending data to the rope.
    pub fn from_reader_limited(reader: &mut dyn io::Read, path: Option<PathBuf>, limit: usize) -> io::Result<Self> {
        let (buffer, line_ending, encoding, lossy) = crate::streaming::decode(reader, limit)?;
        Ok(Self { buffer, history: History::default(), path, line_ending, encoding, lossy })
    }

    /// Estimated retained text bytes: the live rope plus the changed chunks charged to history.
    pub fn footprint_bytes(&self) -> usize {
        self.buffer.len() + self.history.pinned_bytes()
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    /// Immutable file image with a shared rope and no copied undo/redo history.
    pub fn snapshot_for_write(&self) -> Self {
        Self {
            buffer: self.buffer.clone(),
            history: History::default(),
            path: self.path.clone(),
            line_ending: self.line_ending,
            encoding: self.encoding,
            lossy: self.lossy,
        }
    }

    /// The whole text as a `String` (O(n)); prefer `buffer()` for large documents.
    pub fn to_text(&self) -> String {
        self.buffer.to_string()
    }

    /// Streams the document to `w`, honouring encoding and line ending, straight from the rope chunks
    /// (no whole-file copy).
    pub fn write_to<W: Write + ?Sized>(&self, w: &mut W) -> io::Result<()> {
        self.encoding.write_bom(w)?;
        self.buffer.chunks().try_for_each(|chunk| self.line_ending.write_str(w, self.encoding, chunk))
    }

    /// The file bytes in memory; prefer `write_to` for anything large.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.buffer.len() + self.buffer.len() / 16);
        // Writing to a `Vec` is infallible, so there is no error to report.
        let _ = self.write_to(&mut out);
        out
    }

    /// O(1): derived from the undo history's save point, never by comparing text.
    pub fn is_dirty(&self) -> bool {
        self.history.is_dirty()
    }

    /// Chooses how the text is written on the next save. A different encoding changes the file, so the document
    /// counts as modified until it is saved. No-op when unchanged.
    pub fn set_encoding(&mut self, encoding: TextEncoding) {
        if self.encoding != encoding {
            self.encoding = encoding;
            self.history.invalidate_save_point();
        }
    }

    /// Like [`Self::set_encoding`], for the line-ending style written on save.
    pub fn set_line_ending(&mut self, line_ending: LineEnding) {
        if self.line_ending != line_ending {
            self.line_ending = line_ending;
            self.history.invalidate_save_point();
        }
    }

    pub fn mark_saved(&mut self) {
        self.history.mark_saved();
    }

    /// Replaces the whole text (e.g. from an external editor widget), recording only the minimal diff.
    pub fn set_text(&mut self, new: &str) {
        if let Some(edit) = self.buffer.diff_against(new) {
            edit.apply(&mut self.buffer);
            self.history.record(edit);
        }
    }

    /// Replaces a byte range as its own undo step, without touching the rest of the text.
    pub fn replace_range(&mut self, range: Range<usize>, with: &str) {
        self.edit(range, with, false);
    }

    /// Applies multiple non-overlapping byte-range edits atomically as a single undo/redo step.
    /// Returns the updated collapsed caret positions in ascending order.
    pub fn edit_batch(&mut self, edits: &[(Range<usize>, &str)]) -> Vec<crate::Selection> {
        if edits.is_empty() {
            return Vec::new();
        }
        let mut sorted: Vec<(Range<usize>, &str)> =
            edits.iter().map(|(r, s)| (self.buffer.clamp_range(r.clone()), *s)).collect();
        sorted.sort_by_key(|(r, _)| r.start);
        // Drop any overlapping trailing edit defensively so offsets stay valid.
        let mut clean: Vec<(Range<usize>, &str)> = Vec::with_capacity(sorted.len());
        for (r, s) in sorted {
            if clean.last().is_some_and(|(prev, _)| r.start < prev.end) {
                continue;
            }
            clean.push((r, s));
        }
        let mut out_sels = Vec::with_capacity(clean.len());
        let mut running_delta: isize = 0;
        for (r, s) in &clean {
            let new_pos = (r.start as isize + running_delta).max(0) as usize + s.len();
            out_sels.push(crate::Selection::caret(new_pos));
            running_delta += s.len() as isize - r.len() as isize;
        }
        let mut applied = Vec::with_capacity(clean.len());
        for (r, s) in clean.into_iter().rev() {
            let edit = Edit { start: r.start, removed: self.buffer.slice_string(r), inserted: s.to_owned() };
            edit.apply(&mut self.buffer);
            applied.push(edit);
        }
        self.history.record_batch(applied);
        out_sels
    }

    /// Applies one edit in place. With `coalesce`, consecutive typing/backspacing merges into one undo step.
    /// Small edits store their text in history; a large one (cut, paste, delete of a big selection) is stored as an
    /// O(1) snapshot that shares memory with the document, so the removed text is never copied.
    pub fn edit(&mut self, range: Range<usize>, with: &str, coalesce: bool) {
        let range = self.buffer.clamp_range(range);
        if (range.end - range.start) + with.len() > SPLICE_LIMIT {
            self.history.break_group();
            let before = self.buffer.clone();
            let cost = range.len().max(with.len());
            self.buffer.replace(range, with);
            self.history.record_replace(before, self.buffer.clone(), cost);
            self.history.break_group();
            return;
        }
        let edit = Edit { start: range.start, removed: self.buffer.slice_string(range), inserted: with.to_owned() };
        if !coalesce {
            self.history.break_group();
        }
        edit.apply(&mut self.buffer);
        self.history.record(edit);
        if !coalesce {
            self.history.break_group();
        }
    }

    /// Like [`Self::edit`], but normalises CRLF in `with` to LF while inserting (returns inserted byte count).
    /// Large pastes (> `SPLICE_LIMIT`) stream directly into the rope with no intermediate normalized `String`.
    pub fn edit_normalizing(&mut self, range: Range<usize>, with: &str) -> usize {
        if !with.contains('\r') {
            self.edit(range, with, false);
            return with.len();
        }
        let range = self.buffer.clamp_range(range);
        if (range.end - range.start) + with.len() > SPLICE_LIMIT {
            self.history.break_group();
            let before = self.buffer.clone();
            let added = self.buffer.replace_normalizing(range.clone(), with);
            let cost = range.len().max(added);
            self.history.record_replace(before, self.buffer.clone(), cost);
            self.history.break_group();
            return added;
        }
        let norm = crate::LineEnding::normalize(with);
        let added = norm.len();
        self.edit(range, &norm, false);
        added
    }

    /// Replaces the entire text as a single undo step. Only the differing region is touched: small regions are
    /// stored in history as copied text, large ones as an O(1) snapshot whose new rope shares every unchanged
    /// chunk with the old one, so neither history nor the edit copies a whole big file.
    pub fn replace_all_text(&mut self, new: &str) {
        let Some(d) = self.buffer.diff_ranges(new) else { return };
        self.history.break_group();
        if (d.old_end - d.start) + (d.new_end - d.start) <= SPLICE_LIMIT {
            let edit = Edit {
                start: d.start,
                removed: self.buffer.slice_string(d.start..d.old_end),
                inserted: new[d.start..d.new_end].to_owned(),
            };
            edit.apply(&mut self.buffer);
            self.history.record(edit);
        } else {
            let before = self.buffer.clone();
            self.buffer.replace(d.start..d.old_end, &new[d.start..d.new_end]);
            self.history.record_replace(before, self.buffer.clone(), (d.new_end - d.start).max(d.old_end - d.start));
        }
        self.history.break_group();
    }

    /// Swaps in a fully built buffer as one undo step (snapshot; no text is copied). The caller ensures it
    /// differs. `unshared_bytes` estimates changed chunks pinned on either side of the snapshot.
    pub fn replace_buffer(&mut self, after: Buffer, unshared_bytes: usize) {
        let before = std::mem::replace(&mut self.buffer, after.clone());
        self.history.break_group();
        self.history.record_replace(before, after, unshared_bytes);
        self.history.break_group();
    }

    /// Rebuilds the whole text by streaming into a new rope (no intermediate `String`) and swaps it in as one
    /// undo step. Returns `Ok(false)` without touching history if the result equals the current text; if
    /// `build` fails the document is unchanged.
    pub fn replace_with<E>(&mut self, build: impl FnOnce(&mut dyn fmt::Write) -> Result<(), E>) -> Result<bool, E> {
        let mut sink = BufferSink::default();
        build(&mut sink)?;
        let after = sink.finish();
        if after == self.buffer {
            return Ok(false);
        }
        let unshared = after.len().max(self.buffer.len());
        self.replace_buffer(after, unshared);
        Ok(true)
    }

    /// Releases the memory held by undo/redo history; returns how many bytes it was pinning.
    pub fn clear_history(&mut self) -> usize {
        let freed = self.history.pinned_bytes();
        let dirty = self.history.is_dirty();
        self.history.forget(dirty);
        freed
    }

    pub fn undo(&mut self) -> Option<usize> {
        self.history.undo(&mut self.buffer)
    }

    pub fn redo(&mut self) -> Option<usize> {
        self.history.redo(&mut self.buffer)
    }

    /// Replaces text from disk, resetting history; used for external reloads.
    pub fn reload(&mut self, bytes: &[u8]) {
        let path = self.path.take();
        *self = Self::from_bytes(bytes, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_tracking_and_undo() {
        let mut d = Document::from_bytes(b"a\r\nb", None);
        assert_eq!(d.to_text(), "a\nb");
        assert!(!d.is_dirty());
        d.replace_range(0..1, "zz");
        assert!(d.is_dirty());
        d.undo();
        assert!(!d.is_dirty());
        assert_eq!(d.to_bytes(), b"a\r\nb");
    }

    /// Independent oracle: whole-string conversion, no streaming.
    fn naive_bytes(text: &str, le: LineEnding, enc: TextEncoding) -> Vec<u8> {
        let t = if le == LineEnding::CrLf { text.replace('\n', "\r\n") } else { text.to_owned() };
        let mut out = match enc {
            TextEncoding::Utf8 => vec![],
            TextEncoding::Utf8Bom => vec![0xEF, 0xBB, 0xBF],
            TextEncoding::Utf16Le => vec![0xFF, 0xFE],
            TextEncoding::Utf16Be => vec![0xFE, 0xFF],
        };
        match enc {
            TextEncoding::Utf8 | TextEncoding::Utf8Bom => out.extend(t.bytes()),
            TextEncoding::Utf16Le => out.extend(t.encode_utf16().flat_map(u16::to_le_bytes)),
            TextEncoding::Utf16Be => out.extend(t.encode_utf16().flat_map(u16::to_be_bytes)),
        }
        out
    }

    #[test]
    fn streaming_write_matches_naive_encoder_for_every_encoding_and_line_ending() {
        // Several rope chunks, multi-byte chars, astral chars, empty lines and a lone CR inside a line.
        let text = "héllo wörld 日本語 😀 line\n\nlast\rpart\n".repeat(9000);
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        assert!(doc.buffer().chunks().count() > 3);
        for enc in [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
            for le in [LineEnding::Lf, LineEnding::CrLf] {
                doc.encoding = enc;
                doc.line_ending = le;
                let mut streamed = Vec::new();
                doc.write_to(&mut streamed).unwrap();
                assert!(streamed == naive_bytes(doc.buffer().to_string().as_str(), le, enc), "{enc:?} {le:?}");
                assert_eq!(streamed, doc.to_bytes());
            }
        }
    }

    #[test]
    fn crlf_file_roundtrips_byte_for_byte() {
        let original = "a\r\nb\r\n\r\nc".as_bytes();
        assert_eq!(Document::from_bytes(original, None).to_bytes(), original);
        let utf16 = TextEncoding::Utf16Le.encode("x\r\ny\r\n");
        assert_eq!(Document::from_bytes(&utf16, None).to_bytes(), utf16);
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self, bound: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % bound as u64) as usize
        }
    }

    /// The O(1) save-point flag must never claim "clean" when the text differs from the saved text, and
    /// must be clean whenever it equals it, except for the documented conservative case (saved state unreachable).
    #[test]
    fn dirty_flag_agrees_with_text_comparison_over_random_edit_sequences() {
        for seed in 1..=40u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut doc = Document::from_bytes(b"start\nof the\ndocument\n", None);
            let mut saved = doc.to_text();
            let mut conservative_cases = 0;
            for _ in 0..400 {
                let text = doc.to_text();
                let len = text.len();
                let at = |rng: &mut Rng| {
                    let mut i = rng.next(len + 1);
                    while !text.is_char_boundary(i) {
                        i -= 1;
                    }
                    i
                };
                match rng.next(8) {
                    0 | 1 => {
                        let p = at(&mut rng);
                        doc.edit(p..p, ["a", "é", "\n", "xyz"][rng.next(4)], true);
                    }
                    2 => {
                        let p = at(&mut rng);
                        let q = (p + rng.next(4)).min(len);
                        if text.is_char_boundary(q) {
                            doc.edit(p..q, "", true);
                        }
                    }
                    3 => {
                        let (p, q) = (at(&mut rng), at(&mut rng));
                        doc.replace_range(p.min(q)..p.max(q), "[repl]");
                    }
                    4 => doc.replace_all_text(&text.replace('o', "0")),
                    5 => {
                        doc.undo();
                    }
                    6 => {
                        doc.redo();
                    }
                    _ => {
                        doc.mark_saved();
                        saved = doc.to_text();
                    }
                }
                let same = doc.to_text() == saved;
                assert!(same || doc.is_dirty(), "seed {seed}: text differs from saved but flag says clean");
                if !doc.is_dirty() {
                    assert!(same, "seed {seed}: clean flag with different text");
                }
                conservative_cases += usize::from(same && doc.is_dirty());
            }
            // Conservative dirtiness is allowed, but it must stay the exception.
            assert!(conservative_cases < 200, "seed {seed}: {conservative_cases}");
        }
    }

    #[test]
    fn replace_all_text_is_a_small_splice_for_small_changes_and_a_snapshot_for_large_ones() {
        let big = "word and more words\n".repeat(100_000); // ~2 MB
        let mut doc = Document::from_bytes(big.as_bytes(), None);
        doc.replace_all_text(&big.replacen("word", "WORD", 1));
        assert!(doc.history.retained_bytes() < 64, "tiny change copies only the changed bytes");
        doc.replace_all_text(&big.replace("word", "w"));
        let charged = doc.history.retained_bytes();
        assert!(
            charged > 64 && charged <= big.len() + 64,
            "a huge change is one snapshot charged for its changed bytes: {charged}"
        );
        assert_eq!(doc.to_text(), big.replace("word", "w"));
        doc.undo();
        assert_eq!(doc.to_text(), big.replacen("word", "WORD", 1));
        doc.undo();
        assert_eq!(doc.to_text(), big);
        assert!(!doc.is_dirty());
    }

    #[test]
    fn set_text_edits_in_place() {
        let mut d = Document::from_bytes(b"hello world", None);
        d.set_text("hello brave world");
        assert_eq!(d.to_text(), "hello brave world");
        d.undo();
        assert_eq!(d.to_text(), "hello world");
        assert!(!d.is_dirty());
        d.redo();
        assert!(d.is_dirty());
    }

    #[test]
    fn large_document_stays_fast() {
        let text = "some line of source code\n".repeat(400_000); // ~10 MB
        let mut d = Document::from_bytes(text.as_bytes(), None);
        let start = std::time::Instant::now();
        let mid = d.buffer().len() / 2;
        for i in 0..200 {
            d.replace_range(mid + i..mid + i, "x");
        }
        for _ in 0..200 {
            d.undo();
        }
        assert!(!d.is_dirty());
        assert_eq!(d.buffer().len(), text.len());
        assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)] // reversed ranges are the point of this test
    fn a_reversed_or_out_of_range_edit_never_panics_and_undoes_cleanly() {
        let mut d = Document::from_bytes(b"hello world", None);
        d.edit(8..2, "-", false);
        assert_eq!(d.buffer().slice_string(0..d.buffer().len()), "he-rld", "reversed means the same span");
        d.edit(1000..2000, "!", false);
        assert!(d.buffer().eq_str("he-rld!"), "beyond the end appends");
        d.edit(usize::MAX..0, "", false);
        assert!(d.buffer().is_empty() || d.buffer().eq_str(""), "the whole text was the span");
        assert!(d.undo().is_some() && d.undo().is_some() && d.undo().is_some());
        assert!(d.buffer().eq_str("hello world"));
        let big = "x".repeat(SPLICE_LIMIT + 10);
        d.edit(50..3, &big, false);
        assert_eq!(d.buffer().len(), 3 + big.len(), "oversized edits also normalise their range");
    }

    #[test]
    fn invalid_bytes_mark_the_document_lossy_and_reload_updates_the_flag() {
        let mut d = Document::from_bytes(b"ok \xFF", None);
        assert!(d.lossy);
        assert!(d.to_text().contains('\u{FFFD}'));
        d.reload(b"all good");
        assert!(!d.lossy);
        assert!(!Document::from_bytes("héllo".as_bytes(), None).lossy);
        assert!(Document::from_bytes(&[0xFF, 0xFE, 0x41], None).lossy, "an odd-length UTF-16 file");
    }

    /// Every edit used to walk the whole undo list to compute its memory budget (quadratic over a session).
    #[test]
    fn many_separate_edits_cost_a_constant_each_not_the_length_of_the_history() {
        let mut d = Document::from_bytes(b"", None);
        let start = std::time::Instant::now();
        for i in 0..25_000 {
            d.edit(i..i, "x", false);
        }
        assert_eq!(d.buffer().len(), 25_000);
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "took {:?}", start.elapsed());
        for _ in 0..25_000 {
            assert!(d.undo().is_some());
        }
        assert!(d.buffer().is_empty());
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;

    #[test]
    fn changing_encoding_or_line_endings_marks_the_document_modified_and_saving_clears_it() {
        let mut d = Document::from_bytes(b"a\nb\n", None);
        assert_eq!(d.line_ending, LineEnding::Lf);
        assert!(!d.is_dirty());
        d.set_line_ending(LineEnding::Lf);
        d.set_encoding(TextEncoding::Utf8);
        assert!(!d.is_dirty(), "setting the same value changes nothing");
        d.set_line_ending(LineEnding::CrLf);
        assert!(d.is_dirty());
        assert_eq!(d.to_bytes(), b"a\r\nb\r\n".to_vec(), "written with the new line endings");
        d.mark_saved();
        assert!(!d.is_dirty());
        d.set_encoding(TextEncoding::Utf16Le);
        assert!(d.is_dirty());
        assert_eq!(&d.to_bytes()[..2], &[0xFF, 0xFE], "UTF-16 LE gets its byte order mark");
    }
}
