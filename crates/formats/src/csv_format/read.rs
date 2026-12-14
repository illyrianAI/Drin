//! RFC 4180 reading, record by record, with no allocation per field: a record is one contiguous buffer plus the end
//! offsets of its fields. Lenient like spreadsheets are (a quote left open runs to the end of the
//! input), `\n`, `\r` and `\r\n` all end a record, and blank lines are skipped.

use crate::{Diagnostic, FormatResult};

const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const MAX_CELL_BYTES: usize = 8 * 1024 * 1024;
const MAX_COLUMNS: usize = 16_384;

/// Classification of a raw CSV field span for zero-copy borrowing in `IndexedCsv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawCellKind {
    /// Unquoted field: text is `source[raw_start..raw_end]`.
    Unquoted,
    /// Properly closed quoted field with no `""` escapes and no trailing characters:
    /// text is `source[raw_start + 1..raw_end - 1]`.
    QuotedSimple,
    /// Quoted field that contains `""` escapes, is unclosed at EOF, or has lenient trailing text:
    /// text must come from the parsed `Record`.
    QuotedEscaped,
}

/// One parsed record: the fields' text back to back, and where each one ends.
#[derive(Debug, Default, Clone)]
pub struct Record {
    buf: String,
    ends: Vec<usize>,
}

impl Record {
    pub fn clear(&mut self) {
        self.buf.clear();
        self.ends.clear();
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.buf.len()
    }

    fn append(&mut self, text: &str) -> FormatResult<()> {
        let cell_start = self.ends.last().copied().unwrap_or(0);
        let next = self.buf.len().saturating_add(text.len());
        if next > MAX_RECORD_BYTES || next.saturating_sub(cell_start) > MAX_CELL_BYTES {
            return Err(Diagnostic::new("CSV record or cell exceeds the size limit"));
        }
        self.buf.push_str(text);
        Ok(())
    }

    pub fn get(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.ends.get(i - 1).copied().unwrap_or(0) };
        let end = self.ends.get(i).copied().unwrap_or(start);
        self.buf.get(start..end).unwrap_or("")
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &str> {
        (0..self.len()).map(|i| self.get(i))
    }

    fn end_field(&mut self) -> FormatResult<()> {
        if self.ends.len() >= MAX_COLUMNS {
            return Err(Diagnostic::new("CSV record exceeds the column limit"));
        }
        self.ends.push(self.buf.len());
        Ok(())
    }
}

pub struct Reader<'a, I = std::iter::Once<&'a str>> {
    chunks: I,
    chunk: &'a str,
    pos: usize,
    total_pos: usize,
    delimiter: u8,
}

impl<'a> Reader<'a, std::iter::Once<&'a str>> {
    #[cfg(test)]
    pub fn new(text: &'a str) -> Self {
        Self::with_delimiter(text, b',')
    }

    pub fn with_delimiter(text: &'a str, delimiter: u8) -> Self {
        Self::from_chunks(std::iter::once(text), delimiter)
    }
}

impl<'a, I: Iterator<Item = &'a str>> Reader<'a, I> {
    pub fn from_chunks(chunks: I, delimiter: u8) -> Self {
        Self { chunks, chunk: "", pos: 0, total_pos: 0, delimiter }
    }

    /// Fast path for formatting: if the current chunk starts with a complete, non-empty,
    /// unquoted record (no `"` or `\r`, length `< MAX_COLUMNS`, terminated by `\n`),
    /// returns the entire line including its trailing `\n` without copying into a `Record`.
    pub(crate) fn try_take_plain_line(&mut self) -> Option<&'a str> {
        loop {
            if !self.ensure_chunk() {
                return None;
            }
            let bytes = self.chunk.as_bytes();
            let b = bytes[self.pos];
            if b == b'\n' || b == b'\r' {
                self.pos += 1;
                self.total_pos += 1;
                continue;
            }
            let rem = &bytes[self.pos..];
            let idx = memchr::memchr3(b'\n', b'\r', b'"', rem)?;
            if rem[idx] == b'\n' && idx > 0 && idx < MAX_COLUMNS {
                let start = self.pos;
                let end = start + idx + 1;
                self.pos = end;
                self.total_pos += idx + 1;
                return Some(&self.chunk[start..end]);
            }
            return None;
        }
    }

    fn ensure_chunk(&mut self) -> bool {
        while self.pos >= self.chunk.len() {
            let Some(next) = self.chunks.next() else {
                self.chunk = "";
                self.pos = 0;
                return false;
            };
            self.chunk = next;
            self.pos = 0;
        }
        true
    }

    fn byte(&mut self) -> Option<u8> {
        if self.ensure_chunk() {
            self.chunk.as_bytes().get(self.pos).copied()
        } else {
            None
        }
    }

    fn bump(&mut self) {
        self.pos += 1;
        self.total_pos += 1;
    }

    /// Consumes a record terminator (`\n`, `\r` or `\r\n`) if one is next.
    fn eat_terminator(&mut self) -> bool {
        match self.byte() {
            Some(b'\n') => self.bump(),
            Some(b'\r') => {
                self.bump();
                if self.byte() == Some(b'\n') {
                    self.bump();
                }
            }
            _ => return false,
        }
        true
    }

    /// Appends the source from `self.pos` up to (not including) the next of `stops` (or the end).
    fn copy_until(&mut self, stops: &[u8], rec: &mut Record) -> FormatResult<()> {
        while self.ensure_chunk() {
            let rest = self.chunk.get(self.pos..).unwrap_or("");
            let found = match stops {
                [a] => memchr::memchr(*a, rest.as_bytes()),
                [a, b] => memchr::memchr2(*a, *b, rest.as_bytes()),
                [a, b, c] => memchr::memchr3(*a, *b, *c, rest.as_bytes()),
                _ => rest.bytes().position(|b| stops.contains(&b)),
            };
            if let Some(n) = found {
                rec.append(rest.get(..n).unwrap_or(""))?;
                self.pos += n;
                self.total_pos += n;
                return Ok(());
            }
            rec.append(rest)?;
            self.total_pos += rest.len();
            self.pos = self.chunk.len();
        }
        Ok(())
    }

    /// Reads the next record into `rec`; false at the end of the input.
    pub fn read_record(&mut self, rec: &mut Record) -> FormatResult<bool> {
        self.read_record_inner(rec, |_, _, _| {}).map(|r| r.is_some())
    }

    /// Reads the next record into `rec`, recording `(raw_start, raw_end, kind)` per field and returning
    /// `Some((row_start, row_end))` (byte offsets excluding the trailing line terminator).
    pub(crate) fn read_record_spans(
        &mut self,
        rec: &mut Record,
        spans: &mut Vec<(usize, usize, RawCellKind)>,
    ) -> FormatResult<Option<(usize, usize)>> {
        spans.clear();
        self.read_record_inner(rec, |s, e, kind| spans.push((s, e, kind)))
    }

    fn read_record_inner(
        &mut self,
        rec: &mut Record,
        mut on_field: impl FnMut(usize, usize, RawCellKind),
    ) -> FormatResult<Option<(usize, usize)>> {
        rec.clear();
        while self.eat_terminator() {} // blank lines
        if !self.ensure_chunk() {
            return Ok(None);
        }
        let row_start = self.total_pos;
        let mut row_end;
        loop {
            let raw_start = self.total_pos;
            let kind = if self.byte() == Some(b'"') {
                self.bump();
                let (closed, escaped) = self.quoted(rec)?;
                let trailing_start = self.total_pos;
                self.copy_until(&[self.delimiter, b'\r', b'\n'], rec)?;
                let has_trailing = self.total_pos != trailing_start;
                if closed && !escaped && !has_trailing {
                    RawCellKind::QuotedSimple
                } else {
                    RawCellKind::QuotedEscaped
                }
            } else {
                self.copy_until(&[self.delimiter, b'\r', b'\n'], rec)?;
                RawCellKind::Unquoted
            };
            let raw_end = self.total_pos;
            row_end = raw_end;
            on_field(raw_start, raw_end, kind);
            rec.end_field()?;
            if self.byte() == Some(self.delimiter) {
                self.bump();
                continue; // a trailing comma at the very end still yields a last, empty field
            }
            self.eat_terminator();
            return Ok(Some((row_start, row_end)));
        }
    }

    /// Inside quotes: `""` is a quote, a single `"` closes, anything else (even a newline) is content.
    /// Returns `(closed, escaped)`.
    fn quoted(&mut self, rec: &mut Record) -> FormatResult<(bool, bool)> {
        let mut escaped = false;
        loop {
            self.copy_until(b"\"", rec)?;
            if self.byte().is_none() {
                return Ok((false, escaped)); // never closed: the rest of the input belongs to this field
            }
            self.bump(); // the quote
            if self.byte() == Some(b'"') {
                escaped = true;
                rec.append("\"")?;
                self.bump();
            } else {
                return Ok((true, escaped));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn parse(text: &str) -> Vec<Vec<String>> {
        let (mut reader, mut rec, mut out) = (Reader::new(text), Record::default(), Vec::new());
        while reader.read_record(&mut rec).unwrap() {
            out.push(rec.iter().map(str::to_owned).collect());
        }
        out
    }

    fn v(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter().map(|r| r.iter().map(|s| (*s).to_owned()).collect()).collect()
    }

    #[test]
    fn plain_quoted_escaped_and_multiline_fields() {
        assert_eq!(parse("a,b\n1,2\n"), v(&[&["a", "b"], &["1", "2"]]));
        assert_eq!(parse("\"x,y\",\"q\"\"t\",\"two\nlines\"\n"), v(&[&["x,y", "q\"t", "two\nlines"]]));
        assert_eq!(parse("é,日本,😀\n"), v(&[&["é", "日本", "😀"]]));
    }

    #[test]
    fn every_line_ending_and_blank_lines_and_a_missing_final_newline() {
        let expected = v(&[&["a"], &["b"], &["c"], &["d"]]);
        assert_eq!(parse("a\nb\r\nc\rd"), expected);
        assert_eq!(parse("\n\r\na\n\n\n b\r\n\r\nc\n\nd\n\n"), v(&[&["a"], &[" b"], &["c"], &["d"]]));
        assert_eq!(parse(""), Vec::<Vec<String>>::new());
        assert_eq!(parse("\n\n\r\n"), Vec::<Vec<String>>::new());
    }

    #[test]
    fn empty_fields_and_trailing_delimiters() {
        assert_eq!(parse(",\n"), v(&[&["", ""]]));
        assert_eq!(parse("a,b,"), v(&[&["a", "b", ""]]));
        assert_eq!(parse("a,,c\n,\n"), v(&[&["a", "", "c"], &["", ""]]));
        assert_eq!(parse("\"\"\n"), v(&[&[""]]), "a quoted empty field is a record, not a blank line");
    }

    #[test]
    fn lenient_quotes_never_fail() {
        assert_eq!(parse("\"open,still\nquoted"), v(&[&["open,still\nquoted"]]));
        assert_eq!(parse("ab\"c,d\n"), v(&[&["ab\"c", "d"]]), "a quote inside an unquoted field is literal");
        assert_eq!(parse("\"a\"b,c\n"), v(&[&["ab", "c"]]), "text after a closing quote is kept");
        assert_eq!(parse("\"\"\"\"\n"), v(&[&["\""]]));
        assert_eq!(parse("\""), v(&[&[""]]));
    }

    #[test]
    fn record_accessors_are_safe_out_of_range() {
        let mut r = Record::default();
        assert!(Reader::new("a,b\n").read_record(&mut r).unwrap());
        assert_eq!((r.len(), r.get(0), r.get(1), r.get(2), r.get(99)), (2, "a", "b", "", ""));
    }
}
