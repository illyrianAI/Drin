//! Read-only Markdown projection of native XLSX. Both readers must enforce the same
//! expansion budgets, in particular for repeated shared-string references.

pub use super::xlsx_workbook::{MAX_COLS, MAX_ROWS, MAX_SHEETS};
use super::{xlsx_workbook::decode_workbook, CodecDecoded};

pub fn decode(bytes: &[u8]) -> Result<CodecDecoded, String> {
    let book = decode_workbook(bytes)?;
    let text = book.to_markdown();
    let mut warnings = book.warnings;
    warnings.push(String::from("read-only workbook view (formulas and formatting are not editable)"));
    Ok(CodecDecoded { text, lossy: true, warnings, title: None })
}
