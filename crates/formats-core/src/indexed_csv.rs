//! Source-backed, packed CSV/TSV preview index.
//!
//! Plain unquoted cells and simple quoted cells (no `""` escapes) borrow directly from the owned source prefix;
//! only cells whose quotes required unescaping or lenient fixup append into one shared `unescaped` slab with a
//! sparse `escaped` lookup table, avoiding per-cell heap allocations and redundant copies.

use crate::{Diagnostic, FormatResult, Table};
use std::{borrow::Cow, ops::Range};

/// Classification of a raw CSV field span for zero-copy borrowing in [`IndexedCsv`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    Unquoted,
    QuotedSimple,
    QuotedEscaped,
}

fn needs_quotes(field: &str, lone_empty: bool, delimiter: u8) -> bool {
    // An empty field alone on its line would read back as a blank line, which readers skip.
    (lone_empty && field.is_empty()) || field.bytes().any(|b| b == delimiter || matches!(b, b'"' | b'\n' | b'\r'))
}

pub fn format_field_delimited(field: &str, lone_empty: bool, delimiter: u8) -> String {
    let mut out = String::with_capacity(field.len() + 2);
    push_field_delimited(&mut out, field, lone_empty, delimiter);
    out
}

pub fn push_field_delimited(out: &mut String, field: &str, lone_empty: bool, delimiter: u8) {
    if needs_quotes(field, lone_empty, delimiter) {
        out.push('"');
        if !field.as_bytes().contains(&b'"') {
            out.push_str(field);
        } else {
            let mut rest = field;
            while let Some(pos) = rest.find('"') {
                out.push_str(&rest[..pos]);
                out.push_str("\"\"");
                rest = &rest[pos + 1..];
            }
            out.push_str(rest);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

const TAG_SHIFT: u32 = 30;
const OFFSET_MASK: u32 = (1 << TAG_SHIFT) - 1;
const MAX_INDEXED_OFFSET: usize = OFFSET_MASK as usize;

const TAG_UNQUOTED: u32 = 0 << TAG_SHIFT;
const TAG_QUOTED_SIMPLE: u32 = 1 << TAG_SHIFT;
const TAG_QUOTED_ESCAPED: u32 = 2 << TAG_SHIFT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellSpan {
    raw_start: u32,
    /// Low 30 bits store `raw_end`; top 2 bits store the cell kind tag.
    raw_end_tagged: u32,
}

impl CellSpan {
    fn new(raw_start: usize, raw_end: usize, tag: u32) -> FormatResult<Self> {
        if raw_start > MAX_INDEXED_OFFSET || raw_end > MAX_INDEXED_OFFSET {
            return Err(Diagnostic::new("CSV preview exceeds index bounds"));
        }
        Ok(Self { raw_start: raw_start as u32, raw_end_tagged: (raw_end as u32) | tag })
    }

    fn raw_start(self) -> usize {
        self.raw_start as usize
    }

    fn raw_end(self) -> usize {
        (self.raw_end_tagged & OFFSET_MASK) as usize
    }

    fn raw_range(self) -> Range<usize> {
        self.raw_start()..self.raw_end()
    }

    fn tag(self) -> u32 {
        self.raw_end_tagged & !OFFSET_MASK
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EscapedSpan {
    cell_index: u32,
    text_start: u32,
    text_end: u32,
}

/// Compact source-backed table index for CSV/TSV previews with jump-to-source and cell patching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedCsv {
    source: Box<str>,
    delimiter: u8,
    unescaped: String,
    /// Sparse table of escaped/leniently-parsed quoted cells, sorted by `cell_index`.
    escaped: Vec<EscapedSpan>,
    cells: Vec<CellSpan>,
    /// Start index in `cells` for each record (record 0 is the header when non-empty; sentinel at end).
    row_starts: Vec<u32>,
    /// Byte range `(start, end)` in `source` for each record (excluding its trailing line terminator).
    row_source_ranges: Vec<(u32, u32)>,
    columns: usize,
    truncated: bool,
}

/// Incremental builder used by CSV parsers to construct an [`IndexedCsv`].
pub struct IndexedCsvBuilder {
    delimiter: u8,
    unescaped: String,
    escaped: Vec<EscapedSpan>,
    cells: Vec<CellSpan>,
    row_starts: Vec<u32>,
    row_source_ranges: Vec<(u32, u32)>,
    columns: usize,
}

impl IndexedCsvBuilder {
    pub fn new(delimiter: u8) -> Self {
        let mut row_starts = Vec::with_capacity(64);
        row_starts.push(0);
        Self {
            delimiter,
            unescaped: String::new(),
            escaped: Vec::new(),
            cells: Vec::new(),
            row_starts,
            row_source_ranges: Vec::with_capacity(64),
            columns: 0,
        }
    }

    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }

    pub fn data_rows(&self) -> usize {
        self.row_starts.len().saturating_sub(2)
    }

    pub fn push_cell(
        &mut self,
        raw_start: usize,
        raw_end: usize,
        kind: CellKind,
        unescaped_text: &str,
    ) -> FormatResult<()> {
        let tag = match kind {
            CellKind::Unquoted => TAG_UNQUOTED,
            CellKind::QuotedSimple => TAG_QUOTED_SIMPLE,
            CellKind::QuotedEscaped => {
                let cell_index =
                    u32::try_from(self.cells.len()).map_err(|_| Diagnostic::new("CSV preview exceeds cell bounds"))?;
                let text_start = u32::try_from(self.unescaped.len())
                    .map_err(|_| Diagnostic::new("CSV preview exceeds index bounds"))?;
                self.unescaped.push_str(unescaped_text);
                let text_end = u32::try_from(self.unescaped.len())
                    .map_err(|_| Diagnostic::new("CSV preview exceeds index bounds"))?;
                self.escaped.push(EscapedSpan { cell_index, text_start, text_end });
                TAG_QUOTED_ESCAPED
            }
        };
        self.cells.push(CellSpan::new(raw_start, raw_end, tag)?);
        Ok(())
    }

    pub fn end_row(&mut self, record_len: usize, row_range: (usize, usize)) -> FormatResult<()> {
        self.columns = self.columns.max(record_len);
        let end_idx =
            u32::try_from(self.cells.len()).map_err(|_| Diagnostic::new("CSV preview exceeds cell bounds"))?;
        self.row_starts.push(end_idx);
        let rs = u32::try_from(row_range.0).map_err(|_| Diagnostic::new("CSV preview exceeds byte bounds"))?;
        let re = u32::try_from(row_range.1).map_err(|_| Diagnostic::new("CSV preview exceeds byte bounds"))?;
        self.row_source_ranges.push((rs, re));
        Ok(())
    }

    pub fn finish(mut self, source: Cow<'_, str>, truncated: bool) -> IndexedCsv {
        let used_len = self.row_source_ranges.last().map_or(0, |&(_, e)| e as usize);
        self.cells.shrink_to_fit();
        self.row_starts.shrink_to_fit();
        self.row_source_ranges.shrink_to_fit();
        self.unescaped.shrink_to_fit();
        self.escaped.shrink_to_fit();

        let source = match source {
            Cow::Owned(mut s) => {
                if used_len <= s.len() && s.is_char_boundary(used_len) {
                    s.truncate(used_len);
                }
                s.shrink_to_fit();
                s.into_boxed_str()
            }
            Cow::Borrowed(s) => s.get(..used_len).unwrap_or(s).to_owned().into_boxed_str(),
        };

        IndexedCsv {
            source,
            delimiter: self.delimiter,
            unescaped: self.unescaped,
            escaped: self.escaped,
            cells: self.cells,
            row_starts: self.row_starts,
            row_source_ranges: self.row_source_ranges,
            columns: self.columns,
            truncated,
        }
    }
}

impl IndexedCsv {
    #[doc(hidden)]
    pub fn source_len(&self) -> usize {
        self.source.len()
    }

    #[doc(hidden)]
    pub fn unescaped_len(&self) -> usize {
        self.unescaped.len()
    }

    #[doc(hidden)]
    pub fn escaped_count(&self) -> usize {
        self.escaped.len()
    }

    pub fn delimiter(&self) -> u8 {
        self.delimiter
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn set_truncated(&mut self, truncated: bool) {
        self.truncated = truncated;
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn row_count(&self) -> usize {
        self.row_starts.len().saturating_sub(2)
    }

    fn record_cells(&self, record_idx: usize) -> &[CellSpan] {
        let Some(&start) = self.row_starts.get(record_idx) else {
            return &[];
        };
        let Some(&end) = self.row_starts.get(record_idx + 1) else {
            return &[];
        };
        self.cells.get(start as usize..end as usize).unwrap_or(&[])
    }

    fn cell_at(&self, record_idx: usize, col: usize) -> Option<(usize, CellSpan)> {
        let &start = self.row_starts.get(record_idx)?;
        let &end = self.row_starts.get(record_idx + 1)?;
        let idx = (start as usize).checked_add(col)?;
        if idx >= end as usize {
            return None;
        }
        self.cells.get(idx).copied().map(|span| (idx, span))
    }

    fn span_text(&self, cell_index: usize, span: CellSpan) -> &str {
        match span.tag() {
            TAG_UNQUOTED => self.source.get(span.raw_range()).unwrap_or(""),
            TAG_QUOTED_SIMPLE => {
                let s = span.raw_start().saturating_add(1);
                let e = span.raw_end().saturating_sub(1);
                self.source.get(s..e).unwrap_or("")
            }
            TAG_QUOTED_ESCAPED => {
                let Ok(idx) = u32::try_from(cell_index) else {
                    return "";
                };
                match self.escaped.binary_search_by_key(&idx, |e| e.cell_index) {
                    Ok(pos) => {
                        let entry = self.escaped[pos];
                        self.unescaped.get(entry.text_start as usize..entry.text_end as usize).unwrap_or("")
                    }
                    Err(_) => "",
                }
            }
            _ => "",
        }
    }

    pub fn header_count(&self) -> usize {
        if self.row_starts.len() >= 2 {
            self.record_cells(0).len()
        } else {
            0
        }
    }

    pub fn header(&self, col: usize) -> &str {
        self.cell_at(0, col).map_or("", |(idx, span)| self.span_text(idx, span))
    }

    pub fn headers(&self) -> impl ExactSizeIterator<Item = &str> {
        let count = self.header_count();
        (0..count).map(|i| self.header(i))
    }

    pub fn header_source_range(&self, col: usize) -> Option<Range<usize>> {
        self.cell_at(0, col).map(|(_, span)| span.raw_range())
    }

    pub fn row_len(&self, data_row: usize) -> usize {
        data_row.checked_add(1).map_or(0, |r| self.record_cells(r).len())
    }

    pub fn cell_text(&self, data_row: usize, col: usize) -> &str {
        data_row.checked_add(1).and_then(|r| self.cell_at(r, col)).map_or("", |(idx, span)| self.span_text(idx, span))
    }

    pub fn cell_source_range(&self, data_row: usize, col: usize) -> Option<Range<usize>> {
        data_row.checked_add(1).and_then(|r| self.cell_at(r, col)).map(|(_, span)| span.raw_range())
    }

    pub fn row_source_range(&self, data_row: usize) -> Option<Range<usize>> {
        self.row_source_ranges.get(data_row.checked_add(1)?).map(|&(s, e)| s as usize..e as usize)
    }

    /// Returns the 0-based data row index containing `byte_offset`, or `None` for the header/empty CSV.
    pub fn row_at_offset(&self, byte_offset: usize) -> Option<usize> {
        let count = self.row_count();
        if count == 0 {
            return None;
        }
        let pos = self.row_source_ranges.partition_point(|&(s, _)| (s as usize) <= byte_offset);
        if pos <= 1 {
            None
        } else {
            Some((pos - 2).min(count - 1))
        }
    }

    /// Computes a lossless UTF-8 source byte-range replacement for editing cell `(data_row, col)`.
    pub fn edit_cell_patch(&self, data_row: usize, col: usize, new_value: &str) -> Option<(Range<usize>, String)> {
        if col >= self.columns || data_row >= self.row_count() {
            return None;
        }
        let len = self.row_len(data_row);
        if let Some(range) = self.cell_source_range(data_row, col) {
            let formatted = format_field_delimited(new_value, len == 1, self.delimiter);
            return Some((range, formatted));
        }
        // Ragged row: pad missing delimiters from the end of the row up to `col`.
        let row_range = self.row_source_range(data_row)?;
        let missing = col.saturating_sub(len) + 1;
        let mut patch = String::with_capacity(missing + new_value.len() + 2);
        for _ in 0..missing {
            patch.push(char::from(self.delimiter));
        }
        patch.push_str(&format_field_delimited(new_value, false, self.delimiter));
        Some((row_range.end..row_range.end, patch))
    }

    pub fn to_table(&self) -> Table {
        let headers = self.headers().map(str::to_owned).collect();
        let rows = (0..self.row_count())
            .map(|r| {
                let len = self.row_len(r);
                (0..len).map(|c| self.cell_text(r, c).to_owned()).collect()
            })
            .collect();
        Table { headers, rows, truncated: self.truncated, columns: self.columns }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_span_is_packed_to_8_bytes_and_enforces_30_bit_limit() {
        assert_eq!(std::mem::size_of::<CellSpan>(), 8);
        assert!(CellSpan::new(0, MAX_INDEXED_OFFSET, TAG_QUOTED_SIMPLE).is_ok());
        assert!(CellSpan::new(0, MAX_INDEXED_OFFSET + 1, TAG_UNQUOTED).is_err());
        assert!(CellSpan::new(MAX_INDEXED_OFFSET + 1, MAX_INDEXED_OFFSET + 1, TAG_UNQUOTED).is_err());
    }
}
