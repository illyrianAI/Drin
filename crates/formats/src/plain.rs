use crate::{
    text_util::{normalize_whitespace, normalize_whitespace_lines_to, normalize_whitespace_to},
    write_failed, Format, FormatLimits, FormatResult, Preview,
};
use std::fmt::Write;

pub struct Plain;

impl Format for Plain {
    fn id(&self) -> &str {
        "plain"
    }
    fn name(&self) -> &str {
        "Plain Text"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["txt", "log", "text"])
    }
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: FormatLimits::UNLIMITED, ..FormatLimits::default() }
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        Ok(normalize_whitespace(text))
    }
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        normalize_whitespace_to(text, out).map_err(write_failed)
    }
    fn format_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn Write) -> FormatResult<()> {
        normalize_whitespace_lines_to(buffer.chunks_by_line(), out).map_err(write_failed)
    }
    fn preview(&self, _text: &str) -> FormatResult<Preview> {
        Ok(Preview::None)
    }
}
