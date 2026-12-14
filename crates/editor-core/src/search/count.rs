//! Discontiguous cursors let a count stop at byte boundaries even when no matches are found.

use super::{Cursor, Input, Range, Searcher};

pub(super) fn visit<C: Cursor>(
    searcher: &Searcher,
    cursor: C,
    range: Range<usize>,
    stop: &impl Fn() -> bool,
    mut on_match: impl FnMut(Range<usize>) -> bool,
) {
    if stop() {
        return;
    }
    let frontier = cursor.offset() + cursor.chunk().len();
    let mut input = Input::new(Cancellable { cursor, frontier, stop });
    input.span(range);
    // A cancelled cursor exposes a shortened prefix. Matches at its synthetic end are
    // discarded, since they might use an end anchor or a word boundary that is not real.
    for m in searcher.matches(input) {
        if stop() || !on_match(m.range()) {
            break;
        }
    }
}

struct Cancellable<'a, C, F> {
    cursor: C,
    // The engines backtrack to resolve match starts and look-behind. Already visited chunks
    // remain available on replay, including an advance after a one-chunk look-behind.
    frontier: usize,
    stop: &'a F,
}

impl<C: Cursor, F: Fn() -> bool> Cursor for Cancellable<'_, C, F> {
    fn chunk(&self) -> &[u8] {
        self.cursor.chunk()
    }

    fn utf8_aware(&self) -> bool {
        self.cursor.utf8_aware()
    }

    fn advance(&mut self) -> bool {
        let end = self.offset() + self.chunk().len();
        if end >= self.frontier && (self.stop)() {
            return false;
        }
        if !self.cursor.advance() {
            return false;
        }
        self.frontier = self.frontier.max(self.offset() + self.chunk().len());
        true
    }

    fn backtrack(&mut self) -> bool {
        self.cursor.backtrack()
    }

    fn total_bytes(&self) -> Option<usize> {
        // The end is discovered during traversal because cancellation can end this cursor early.
        None
    }

    fn offset(&self) -> usize {
        self.cursor.offset()
    }
}

const STR_CHUNK: usize = 8 * 1024;

/// A borrowed string exposed as bounded, reversible UTF-8 chunks.
pub(super) struct StrChunks<'a> {
    text: &'a str,
    index: usize,
    start: usize,
    end: usize,
}

impl<'a> StrChunks<'a> {
    pub(super) fn at(text: &'a str, start: usize) -> Self {
        let index = start.min(text.len().saturating_sub(1)) / STR_CHUNK;
        let mut cursor = Self { text, index, start: 0, end: 0 };
        cursor.position(index);
        if cursor.offset() + cursor.chunk().len() <= start && !text.is_empty() {
            cursor.advance();
        }
        cursor
    }

    fn boundary(&self, index: usize) -> usize {
        self.text.floor_char_boundary(index.saturating_mul(STR_CHUNK))
    }

    fn position(&mut self, index: usize) {
        self.index = index;
        self.start = self.boundary(index);
        self.end = self.boundary(index + 1);
    }
}

impl Cursor for StrChunks<'_> {
    fn chunk(&self) -> &[u8] {
        &self.text.as_bytes()[self.start..self.end]
    }

    fn advance(&mut self) -> bool {
        if self.end == self.text.len() {
            return false;
        }
        self.position(self.index + 1);
        true
    }

    fn backtrack(&mut self) -> bool {
        if self.index == 0 {
            return false;
        }
        self.position(self.index - 1);
        true
    }

    fn total_bytes(&self) -> Option<usize> {
        Some(self.text.len())
    }

    fn offset(&self) -> usize {
        self.start
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Buffer, Haystack, SearchQuery};
    use std::{cell::Cell, sync::atomic::AtomicBool};

    fn query(pattern: &str) -> Searcher {
        SearchQuery { pattern: pattern.into(), use_regex: true, case_sensitive: true, whole_word: false }
            .searcher()
            .unwrap()
    }

    #[test]
    fn scoped_replacement_stops_at_empty_matches_before_visiting_the_suffix() {
        struct Probe<'a, F>(&'a str, F);
        impl<F: Fn() -> bool> Haystack for Probe<'_, F> {
            type Cur<'a>
                = Cancellable<'a, StrChunks<'a>, F>
            where
                Self: 'a;

            fn input(&self) -> Input<Self::Cur<'_>> {
                Input::new(Cancellable { cursor: StrChunks::at(self.0, 0), frontier: STR_CHUNK, stop: &self.1 })
            }

            fn len_bytes(&self) -> usize {
                self.0.len()
            }

            fn text(&self, range: Range<usize>) -> String {
                self.0[range].to_owned()
            }
        }

        let text = "x\n".repeat(STR_CHUNK * 2);
        let advances = Cell::new(0);
        let probe = Probe(&text, || {
            advances.set(advances.get() + 1);
            false
        });
        let searcher = query("^");
        for template in ["Y", "<$0>"] {
            let count =
                searcher.for_each_replacement_in_scope(&probe, Some(0..2), template, 0, 0, |_, _| Ok(())).unwrap();
            assert_eq!(count, 0);
            assert_eq!(advances.get(), 0, "{template} scanned beyond the first chunk");
        }
    }

    #[test]
    fn cancellation_stops_the_scan_before_reading_an_unmatched_suffix() {
        let text = format!("{}z", "a".repeat(512 * 1024));
        let end = text.len();
        for pattern in ["missing", "a+q", "a+z$", "(?:a|界)*z", "(?:a*)$", r"\bmissing\b", r"(?:.+\n){2}none"] {
            let searcher = query(pattern);
            let checks = Cell::new(0);
            let stop = || {
                checks.set(checks.get() + 1);
                checks.get() >= 6
            };
            let mut matches = 0;
            visit(&searcher, StrChunks::at(&text, 0), 0..end, &stop, |_| {
                matches += 1;
                true
            });
            assert_eq!(matches, 0, "published a match from a cutoff in {pattern}");
            assert!(checks.get() >= 6, "{pattern} skipped the byte-scan stop checks");
        }
    }

    #[test]
    fn cancellation_does_not_block_rewinding_and_replaying_visited_chunks() {
        let text = "界a".repeat(STR_CHUNK);
        let stop = Cell::new(false);
        let cursor = StrChunks::at(&text, 0);
        let frontier = cursor.chunk().len();
        let cancel = || stop.get();
        let mut cursor = Cancellable { cursor, frontier, stop: &cancel };
        assert!(cursor.advance());
        let position = cursor.offset();
        stop.set(true);
        assert!(cursor.backtrack());
        assert_eq!(cursor.offset(), 0);
        assert!(cursor.advance());
        assert_eq!(cursor.offset(), position);
        assert!(!cursor.advance());
        assert_eq!(cursor.offset(), position);
    }

    #[test]
    fn counts_keep_regex_semantics_across_utf8_and_rope_boundaries() {
        let text = format!("{}界 foo\nfoo z\n{}", "é".repeat(STR_CHUNK / 2 - 1), "foo aba\n".repeat(2_000));
        let buffer = Buffer::from_text(&text);
        let cancel = AtomicBool::new(false);
        for pattern in [r"\bfoo\b", r"^foo", r"foo\z", "界 foo\nfoo", "a.*a", "a*", "é+界", r"\b"] {
            let searcher = query(pattern);
            let expected = searcher.matches(text.input()).count();
            assert_eq!(searcher.count(text.as_str(), usize::MAX, &cancel).count, expected, "{pattern}");
            assert_eq!(searcher.count(&buffer, usize::MAX, &cancel).count, expected, "{pattern}");
        }
    }
}
