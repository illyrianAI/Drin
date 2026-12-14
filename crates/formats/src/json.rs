use crate::{json_stream, render, Diagnostic, Format, FormatLimits, FormatResult, Preview};
use serde_json::Value;
use std::fmt::Write;

pub struct Json;

fn parse(text: &str) -> FormatResult<Value> {
    serde_json::from_str(text).map_err(|e| Diagnostic::at(e.to_string(), e.line(), e.column()))
}

impl Format for Json {
    fn id(&self) -> &str {
        "json"
    }
    fn name(&self) -> &str {
        "JSON"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["json", "geojson", "webmanifest"])
    }
    fn can_minify(&self) -> bool {
        true
    }

    /// Format and minify stream (no limit); only the tree preview needs a cap.
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: FormatLimits::UNLIMITED, ..FormatLimits::default() }
    }

    fn format(&self, text: &str) -> FormatResult<String> {
        render(text.len(), |out| self.format_to(text, out))
    }

    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        json_stream::pretty_to(text, out)
    }

    fn format_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        json_stream::pretty_buffer_to(buffer, out)
    }

    fn minify(&self, text: &str) -> FormatResult<String> {
        render(text.len(), |out| self.minify_to(text, out))
    }

    fn minify_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        json_stream::minify_to(text, out)
    }

    fn minify_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        json_stream::minify_buffer_to(buffer, out)
    }

    fn validate(&self, text: &str) -> FormatResult<()> {
        json_stream::validate(text)
    }

    fn preview(&self, text: &str) -> FormatResult<Preview> {
        parse(text).map(Preview::Tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_minify() {
        let src = r#"{"b":1,"a":[1,2,{"c":null}]}"#;
        let pretty = Json.format(src).unwrap();
        assert!(pretty.starts_with("{\n  \"b\": 1"), "key order preserved: {pretty}");
        assert_eq!(Json.minify(&pretty).unwrap(), src);
    }

    #[test]
    fn formatting_never_changes_numbers() {
        let src = r#"{"big":12345678901234567890123,"dec":0.1234567890123456789012345678,"neg":-0.0,"exp":1e5}"#;
        assert_eq!(Json.minify(src).unwrap(), src, "even exponents are kept exactly as written");
        assert!(Json.format(src).unwrap().contains("12345678901234567890123"));
    }

    #[test]
    fn error_has_position() {
        let err = Json.validate("{\n  \"a\": ,\n}").unwrap_err();
        assert_eq!(err.pos.unwrap().line, 2);
        assert_eq!(Json.preview("{\n  \"a\": ,\n}").unwrap_err().pos.unwrap().line, 2);
    }

    #[test]
    fn json_has_no_format_limit_but_previews_are_capped() {
        assert_eq!(Json.limits().max_format_bytes, FormatLimits::UNLIMITED);
        assert!(Json.limits().max_preview_bytes < 4 * 1024 * 1024);
    }
}
