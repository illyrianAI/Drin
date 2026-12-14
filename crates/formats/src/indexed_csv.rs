//! Source-backed, packed CSV/TSV preview index builders.

pub use formats_core::indexed_csv::{
    format_field_delimited, push_field_delimited, CellKind, IndexedCsv, IndexedCsvBuilder,
};

use crate::{
    csv_format::{
        read::{RawCellKind, Reader, Record},
        PREVIEW_CELLS, PREVIEW_ROWS, PREVIEW_TEXT_BYTES,
    },
    Diagnostic, FormatResult,
};
use std::borrow::Cow;

pub fn build(source: &str, delimiter: u8) -> FormatResult<IndexedCsv> {
    build_cow(Cow::Borrowed(source), delimiter)
}

pub fn build_cow(source: Cow<'_, str>, delimiter: u8) -> FormatResult<IndexedCsv> {
    let mut raw_spans = Vec::new();
    let mut builder = IndexedCsvBuilder::new(delimiter);
    let mut truncated = false;

    let push_record = |builder: &mut IndexedCsvBuilder,
                       record: &Record,
                       raw_spans: &[(usize, usize, RawCellKind)],
                       row_range: (usize, usize)|
     -> FormatResult<()> {
        for (idx, &(raw_start, raw_end, kind)) in raw_spans.iter().enumerate() {
            let cell_kind = match kind {
                RawCellKind::Unquoted => CellKind::Unquoted,
                RawCellKind::QuotedSimple => CellKind::QuotedSimple,
                RawCellKind::QuotedEscaped => CellKind::QuotedEscaped,
            };
            let text = if matches!(kind, RawCellKind::QuotedEscaped) { record.get(idx) } else { "" };
            builder.push_cell(raw_start, raw_end, cell_kind, text)?;
        }
        builder.end_row(record.len(), row_range)
    };

    {
        let mut reader = Reader::with_delimiter(&source, delimiter);
        let mut record = Record::default();

        if let Some(header_range) = reader.read_record_spans(&mut record, &mut raw_spans)? {
            if record.bytes() > PREVIEW_TEXT_BYTES || record.len() > PREVIEW_CELLS {
                return Err(Diagnostic::new("CSV header exceeds the preview budget"));
            }
            let mut total_bytes = record.bytes();
            push_record(&mut builder, &record, &raw_spans, header_range)?;

            while let Some(row_range) = reader.read_record_spans(&mut record, &mut raw_spans)? {
                if builder.data_rows() == PREVIEW_ROWS
                    || builder.cell_count().saturating_add(record.len()) > PREVIEW_CELLS
                    || total_bytes.saturating_add(record.bytes()) > PREVIEW_TEXT_BYTES
                {
                    truncated = true;
                    break;
                }
                total_bytes += record.bytes();
                push_record(&mut builder, &record, &raw_spans, row_range)?;
            }
        }
    }

    Ok(builder.finish(source, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_packed_index_with_exact_source_offsets_and_unescaping() {
        let src = "id,name,note\n1,\"Alice, B.\",\"say \"\"hi\"\"\"\n2,Bob,plain\n";
        let idx = build(src, b',').unwrap();
        assert_eq!(idx.columns(), 3);
        assert_eq!(idx.row_count(), 2);
        assert!(!idx.truncated());
        assert_eq!(idx.headers().collect::<Vec<_>>(), ["id", "name", "note"]);
        assert_eq!(idx.cell_text(0, 0), "1");
        assert_eq!(idx.cell_text(0, 1), "Alice, B.");
        assert_eq!(idx.cell_text(0, 2), "say \"hi\"");
        assert_eq!(idx.cell_text(1, 1), "Bob");

        let range = idx.cell_source_range(0, 1).unwrap();
        assert_eq!(&src[range], "\"Alice, B.\"");
        let row_range = idx.row_source_range(1).unwrap();
        assert_eq!(&src[row_range], "2,Bob,plain");
    }

    #[test]
    fn edit_cell_patch_handles_minimal_quoting_and_ragged_rows() {
        let src = "a,b,c\n1\n2,plain,3\n";
        let idx = build(src, b',').unwrap();

        let (range, rep) = idx.edit_cell_patch(1, 1, "x,y").unwrap();
        assert_eq!(&src[range.clone()], "plain");
        assert_eq!(rep, "\"x,y\"");

        let (pad_range, pad_rep) = idx.edit_cell_patch(0, 2, "end").unwrap();
        assert_eq!(pad_range, 7..7);
        assert_eq!(pad_rep, ",,end");

        let single = "only\nval\n";
        let idx_single = build(single, b',').unwrap();
        let (sr, srep) = idx_single.edit_cell_patch(0, 0, "").unwrap();
        assert_eq!(&single[sr], "val");
        assert_eq!(srep, "\"\"");
    }

    #[test]
    fn trailing_delimiter_at_eof_keeps_exact_zero_len_range() {
        let src = "a,b\n1,";
        let idx = build(src, b',').unwrap();
        assert_eq!(idx.row_count(), 1);
        assert_eq!(idx.cell_text(0, 1), "");
        assert_eq!(idx.cell_source_range(0, 1), Some(src.len()..src.len()));
    }

    #[test]
    fn quoted_simple_borrows_source_and_only_escaped_or_lenient_cells_use_slab() {
        let simple_src = "h1,\"h,2\",h3\n\"\",\"Alice, B.\",\"two\nlines\"\nplain,ab\"c,end\n";
        let simple = build(simple_src, b',').unwrap();
        assert_eq!(simple.unescaped_len(), 0, "simple quoted cells must not copy into slab");
        assert_eq!(simple.escaped_count(), 0, "simple quoted cells must not populate escaped table");
        assert_eq!(simple.headers().collect::<Vec<_>>(), ["h1", "h,2", "h3"]);
        assert_eq!(simple.cell_text(0, 0), "");
        assert_eq!(simple.cell_text(0, 1), "Alice, B.");
        assert_eq!(simple.cell_text(0, 2), "two\nlines");
        assert_eq!(simple.cell_text(1, 1), "ab\"c");
        assert_eq!(&simple_src[simple.cell_source_range(0, 0).unwrap()], "\"\"");
        assert_eq!(&simple_src[simple.cell_source_range(0, 1).unwrap()], "\"Alice, B.\"");

        let escaped_src = "a,b,c\n\"say \"\"hi\"\"\",\"a\"b,\"a\"b\"\n\"\"\"\",\"open\ntail";
        let escaped = build(escaped_src, b',').unwrap();
        assert_eq!(escaped.escaped_count(), 5);
        assert_eq!(escaped.cell_text(0, 0), "say \"hi\"");
        assert_eq!(escaped.cell_text(0, 1), "ab");
        assert_eq!(escaped.cell_text(0, 2), "ab\"");
        assert_eq!(escaped.cell_text(1, 0), "\"");
        assert_eq!(escaped.cell_text(1, 1), "open\ntail");
        assert_eq!(&escaped_src[escaped.cell_source_range(0, 0).unwrap()], "\"say \"\"hi\"\"\"");
        assert_eq!(&escaped_src[escaped.cell_source_range(0, 1).unwrap()], "\"a\"b");
        assert_eq!(&escaped_src[escaped.cell_source_range(0, 2).unwrap()], "\"a\"b\"");
        assert_eq!(&escaped_src[escaped.cell_source_range(1, 1).unwrap()], "\"open\ntail");
    }

    #[test]
    fn build_cow_truncates_owned_source_in_place_and_matches_build() {
        let mut owned = String::with_capacity(64 * 1024);
        owned.push_str("k,v\n");
        for i in 0..PREVIEW_ROWS + 25 {
            owned.push_str(&format!("{i},\"val,{i}\"\n"));
        }
        let borrowed = build(&owned, b',').unwrap();
        let full_len = owned.len();
        let from_owned = build_cow(Cow::Owned(owned), b',').unwrap();
        assert_eq!(from_owned, borrowed);
        assert!(from_owned.truncated());
        assert_eq!(from_owned.row_count(), PREVIEW_ROWS);
        assert!(from_owned.source_len() < full_len, "owned source should be truncated to retained prefix");
        assert_eq!(from_owned.unescaped_len(), 0);

        let empty = build_cow(Cow::Owned(String::from("\n\n")), b',').unwrap();
        assert_eq!((empty.header_count(), empty.row_count(), empty.source_len()), (0, 0, 0));
    }

    #[test]
    fn row_at_offset_maps_bytes_to_data_rows() {
        let src = "id,name\n1,alice\n2,bob\n3,carol\n";
        let idx = build(src, b',').unwrap();
        assert_eq!(idx.row_at_offset(0), None);
        assert_eq!(idx.row_at_offset(7), None);
        assert_eq!(idx.row_at_offset(8), Some(0));
        assert_eq!(idx.row_at_offset(14), Some(0));
        assert_eq!(idx.row_at_offset(15), Some(0));
        assert_eq!(idx.row_at_offset(16), Some(1));
        assert_eq!(idx.row_at_offset(22), Some(2));
        assert_eq!(idx.row_at_offset(src.len() + 10), Some(2));

        let header_only = build("a,b\n", b',').unwrap();
        assert_eq!(header_only.row_at_offset(0), None);
        assert_eq!(header_only.row_at_offset(10), None);
    }
}
