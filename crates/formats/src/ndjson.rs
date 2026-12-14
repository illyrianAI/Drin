//! Newline-delimited JSON (`.ndjson`, `.jsonl`): one JSON value per line.

use crate::{json_stream, Diagnostic, Format, FormatLimits, FormatResult, Preview};
use serde_json::Value;
use std::fmt::Write;

pub struct Ndjson;

pub(crate) const PREVIEW_RECORDS: usize = 10_000;

fn each_line(text: &str, mut f: impl FnMut(&str) -> FormatResult<()>) -> FormatResult<()> {
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        f(line).map_err(|d| Diagnostic::at(d.message, i + 1, d.pos.map_or(1, |p| p.col)))?;
    }
    Ok(())
}

impl Format for Ndjson {
    fn id(&self) -> &str {
        "ndjson"
    }
    fn name(&self) -> &str {
        "JSON Lines"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["ndjson", "jsonl"])
    }
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: FormatLimits::UNLIMITED, ..FormatLimits::default() }
    }
    fn can_minify(&self) -> bool {
        true
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        self.minify(text)
    }
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        self.minify_to(text, out)
    }

    fn format_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        buffer_lines(buffer, out)
    }
    /// Canonical form: each record compact on its own line.
    fn minify_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        let mut stage = String::new();
        each_line(text, |l| {
            json_stream::minify_chunks_with_stage(|| std::iter::once(l), &mut stage, out)?;
            out.write_char('\n').map_err(crate::write_failed)
        })
    }

    fn minify_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        buffer_lines(buffer, out)
    }
    fn minify(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.minify_to(text, out))
    }
    fn validate(&self, text: &str) -> FormatResult<()> {
        each_line(text, json_stream::validate)
    }
    fn preview(&self, text: &str) -> FormatResult<Preview> {
        if text.len() > self.limits().max_preview_bytes {
            return Err(Diagnostic::new("JSON Lines preview exceeds the byte budget"));
        }
        let mut rows = Vec::new();
        each_line(text, |l| {
            if rows.len() >= PREVIEW_RECORDS {
                return Err(Diagnostic::new("JSON Lines preview exceeds the record budget"));
            }
            let v: Value = serde_json::from_str(l).map_err(|e| Diagnostic::at(e.to_string(), 1, e.column()))?;
            rows.push(v);
            Ok(())
        })?;
        Ok(Preview::Tree(Value::Array(rows)))
    }
}

/// Formats one rope line at a time. This avoids the inherited `Buffer::to_string()` copy for JSONL documents;
/// individual records are discarded before the next line is read.
fn buffer_lines(buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
    let mut stage = String::new();
    for (line_no, chunks) in buffer.chunks_by_line().enumerate() {
        if chunks.clone().all(|chunk| chunk.trim().is_empty()) {
            continue;
        }
        json_stream::minify_chunks_with_stage(|| chunks.clone(), &mut stage, out)
            .map_err(|d| Diagnostic::at(d.message, line_no + 1, d.pos.map_or(1, |p| p.col)))?;
        out.write_char('\n').map_err(crate::write_failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_validate_format_and_preview() {
        let src = "{ \"a\" : 1 }\n\n[1, 2]\n";
        assert!(Ndjson.validate(src).is_ok());
        assert_eq!(Ndjson.format(src).unwrap(), "{\"a\":1}\n[1,2]\n");
        let Preview::Tree(v) = Ndjson.preview(src).unwrap() else { panic!() };
        assert_eq!(v.as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn the_bad_line_is_reported() {
        let err = Ndjson.validate("{}\n{\"a\":,}\n").unwrap_err();
        assert_eq!(err.pos.unwrap().line, 2);
        assert!(Ndjson.format("{}\nnope\n").is_err());
    }
}
