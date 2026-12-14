//! Shared strings can produce much more text than the retained workbook occupies.
use super::{Cell, Workbook};
use std::sync::atomic::{AtomicBool, Ordering};

impl Workbook {
    /// Exports the entire workbook to Markdown tables.
    pub fn to_markdown(&self) -> String {
        self.to_markdown_limited(usize::MAX, &AtomicBool::new(false)).unwrap_or_default()
    }

    /// Enforce a byte budget while expanding each row. Never return a partial document.
    pub fn to_markdown_limited(&self, limit: usize, cancelled: &AtomicBool) -> Result<String, String> {
        let mut out = String::new();
        let mut append = |s: &str| -> Result<(), String> {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            if s.len() > limit - out.len() {
                return Err("Workbook text exceeds the conversion size limit.".into());
            }
            if out.len() + s.len() > out.capacity() && out.capacity() > limit / 2 {
                out.reserve_exact(limit - out.len());
            }
            out.push_str(s);
            Ok(())
        };
        for (idx, sheet) in self.sheets.iter().enumerate() {
            append(if idx == 0 { "## " } else { "\n\n## " })?;
            append(&sheet.name)?;
            append("\n\n")?;
            let non_empty = sheet.rows.iter().filter(|r| r.iter().any(|c| !c.display.is_empty()));
            let Some(cols) = non_empty.clone().map(|r| r.len()).max() else {
                append("*(empty sheet)*")?;
                continue;
            };
            for (row_index, row) in non_empty.enumerate() {
                if row_index != 0 {
                    append("\n")?;
                }
                write_row(&mut append, row, cols)?;
                if row_index == 0 {
                    append("\n|")?;
                    for _ in 0..cols {
                        append(" --- |")?;
                    }
                }
            }
        }
        if !self.sheets.is_empty() {
            append("\n")?;
        }
        Ok(out)
    }
}

fn write_row(append: &mut impl FnMut(&str) -> Result<(), String>, row: &[Cell], cols: usize) -> Result<(), String> {
    append("|")?;
    for col in 0..cols {
        append(" ")?;
        let val = row.get(col).map_or("", |cell| cell.display.as_str());
        let mut start = 0;
        for (i, matched) in val.match_indices(['|', '\n', '\r']) {
            append(&val[start..i])?;
            append(if matched == "|" { "\\|" } else { " " })?;
            start = i + 1;
        }
        append(&val[start..])?;
        append(" |")?;
    }
    Ok(())
}
