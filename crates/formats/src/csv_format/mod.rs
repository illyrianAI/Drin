//! CSV: normalise quoting and line endings (streaming, one record at a time) and preview as a table.
//! Reading and writing are in-house (`read`, `write`): RFC 4180, lenient, linear time, bounded record allocations.

pub mod read;
pub mod write;

use crate::{indexed_csv, write_failed, Format, FormatLimits, FormatResult, Preview};
use read::{Reader, Record};
use std::fmt::Write;

pub struct Csv;
pub struct Tsv;

/// A preview holds at most this many rows (cells are individual allocations).
pub const PREVIEW_ROWS: usize = 50_000;
/// How much of the start of a document a CSV preview reads (rows are cut at a line boundary).
pub const PREVIEW_PREFIX_BYTES: usize = 4 * 1024 * 1024;
/// Output is staged in a buffer this big before being handed to the sink.
const STAGE: usize = 32 * 1024;
pub(crate) const PREVIEW_CELLS: usize = 250_000;
pub(crate) const PREVIEW_TEXT_BYTES: usize = 8 * 1024 * 1024;

impl Format for Csv {
    fn id(&self) -> &str {
        "csv"
    }
    fn name(&self) -> &str {
        "CSV"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["csv"])
    }

    /// Formatting streams bounded records and previews have cumulative budgets.
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: FormatLimits::UNLIMITED, max_preview_bytes: FormatLimits::UNLIMITED }
    }

    /// The preview shows at most `PREVIEW_ROWS` rows, so only the start of a big file is needed.
    fn preview_prefix_bytes(&self) -> Option<usize> {
        Some(PREVIEW_PREFIX_BYTES)
    }

    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }

    /// Re-serialises with minimal quoting and `\n` line endings, one record at a time.
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        format_delimited(std::iter::once(text), out, b',')
    }

    fn format_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        format_delimited(buffer.chunks(), out, b',')
    }

    fn validate(&self, _text: &str) -> FormatResult<()> {
        Ok(())
    }

    fn preview(&self, text: &str) -> FormatResult<Preview> {
        preview_delimited(text, b',')
    }
}

impl Format for Tsv {
    fn id(&self) -> &str {
        "tsv"
    }
    fn name(&self) -> &str {
        "TSV"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["tsv"])
    }
    fn limits(&self) -> FormatLimits {
        Csv.limits()
    }
    fn preview_prefix_bytes(&self) -> Option<usize> {
        Csv.preview_prefix_bytes()
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        format_delimited(std::iter::once(text), out, b'\t')
    }
    fn format_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        format_delimited(buffer.chunks(), out, b'\t')
    }
    fn validate(&self, _text: &str) -> FormatResult<()> {
        Ok(())
    }
    fn preview(&self, text: &str) -> FormatResult<Preview> {
        preview_delimited(text, b'\t')
    }
}

fn format_delimited<'a>(chunks: impl Iterator<Item = &'a str>, out: &mut dyn Write, delimiter: u8) -> FormatResult<()> {
    let (mut input, mut record) = (Reader::from_chunks(chunks, delimiter), Record::default());
    let mut stage = String::with_capacity(STAGE + 1024);
    loop {
        if let Some(plain_line) = input.try_take_plain_line() {
            stage.push_str(plain_line);
        } else if input.read_record(&mut record)? {
            write::write_record_delimited(&mut stage, record.iter(), delimiter);
        } else {
            break;
        }
        if stage.len() >= STAGE {
            out.write_str(&stage).map_err(write_failed)?;
            stage.clear();
        }
    }
    out.write_str(&stage).map_err(write_failed)
}

fn preview_delimited(text: &str, delimiter: u8) -> FormatResult<Preview> {
    indexed_csv::build(text, delimiter).map(Preview::IndexedCsv)
}

#[cfg(test)]
mod tests;
