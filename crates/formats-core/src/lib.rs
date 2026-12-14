//! Core format contract, format-neutral preview model, declarative syntax grammars, languages, and format registry.
//!
//! Kept free of heavy built-in parser dependencies (`pulldown-cmark`, `saphyr-parser`, `toml`) so `plugin-host`,
//! `extensions`, and `extkit` compile cleanly without pulling built-in parsers.

pub mod diagnostics;
pub mod grammar;
pub mod indexed_csv;
pub mod indexed_json;
pub mod languages;
pub mod preview;
pub mod registry;
pub mod syntax;

pub use diagnostics::{Diagnostic, FormatResult};
pub use editor_core::Buffer;
pub use preview::{Preview, Table};

use std::fmt;

const KB: usize = 1024;
const MB: usize = 1024 * KB;

/// Size caps for operations that build a parse tree (the rest stream and have no cap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatLimits {
    /// Largest document `format`/`minify` will accept.
    pub max_format_bytes: usize,
    /// Largest document a preview is built for.
    pub max_preview_bytes: usize,
}

impl FormatLimits {
    pub const UNLIMITED: usize = usize::MAX;
}

impl Default for FormatLimits {
    fn default() -> Self {
        Self { max_format_bytes: 4 * MB, max_preview_bytes: 512 * KB }
    }
}

/// A file format the editor understands.
pub trait Format: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]>;

    fn matches_extension(&self, ext: &str) -> bool {
        self.extensions().iter().any(|e| e.eq_ignore_ascii_case(ext))
    }

    fn limits(&self) -> FormatLimits {
        FormatLimits::default()
    }

    /// True when the format runs untrusted sandboxed code (an extension): callers must keep every call to it off
    /// the UI thread.
    fn is_sandboxed(&self) -> bool {
        false
    }

    /// False once a runtime format was revoked (its extension was disabled or uninstalled); tabs using it then
    /// switch back to automatic detection.
    fn is_available(&self) -> bool {
        true
    }

    /// Formats whose preview only shows a leading part of the document (e.g. a row-capped table) can ask the caller
    /// to pass just that many leading bytes, so a huge document is not copied to build a preview of its first rows.
    fn preview_prefix_bytes(&self) -> Option<usize> {
        None
    }

    /// False only for formats/extensions that provide preview/minify without reformatting.
    fn can_format(&self) -> bool {
        true
    }

    /// Re-indents / normalises the text.
    fn format(&self, text: &str) -> FormatResult<String>;

    /// Like `format`, but writes into `out`. Streaming formats override this (and build `format` on top of it).
    fn format_to(&self, text: &str, out: &mut dyn fmt::Write) -> FormatResult<()> {
        out.write_str(&self.format(text)?).map_err(write_failed)
    }

    /// Like `format_to`, streaming directly from a rope `Buffer` without materialising a whole-text `String`.
    fn format_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn fmt::Write) -> FormatResult<()> {
        self.format_to(&buffer.to_string(), out)
    }

    /// Builds the structured preview; also the source of syntax errors.
    fn preview(&self, text: &str) -> FormatResult<Preview>;

    fn can_minify(&self) -> bool {
        false
    }

    fn minify(&self, _text: &str) -> FormatResult<String> {
        Err(Diagnostic::new(format!("{} does not support minify", self.name())))
    }

    fn minify_to(&self, text: &str, out: &mut dyn fmt::Write) -> FormatResult<()> {
        out.write_str(&self.minify(text)?).map_err(write_failed)
    }

    /// Like `minify_to`, streaming directly from a rope `Buffer` without materialising a whole-text `String`.
    fn minify_buffer_to(&self, buffer: &editor_core::Buffer, out: &mut dyn fmt::Write) -> FormatResult<()> {
        self.minify_to(&buffer.to_string(), out)
    }

    /// Syntax check. Formats that can check without building a tree override this.
    fn validate(&self, text: &str) -> FormatResult<()> {
        self.preview(text).map(|_| ())
    }
}

/// Refuses documents above the format's `max_format_bytes` with a message the UI can show as is.
pub fn check_format_size(format: &dyn Format, len: usize) -> FormatResult<()> {
    let limit = format.limits().max_format_bytes;
    if len > limit {
        return Err(Diagnostic::new(format!(
            "{} is too large to format ({:.1} MB; limit {:.1} MB)",
            format.name(),
            len as f64 / MB as f64,
            limit as f64 / MB as f64
        )));
    }
    Ok(())
}

pub fn write_failed(_: fmt::Error) -> Diagnostic {
    Diagnostic::new("could not write the formatted text")
}

/// Runs a streaming formatter into a pre-sized `String` (for the `String`-returning trait methods).
pub fn render(len: usize, f: impl FnOnce(&mut dyn fmt::Write) -> FormatResult<()>) -> FormatResult<String> {
    let mut out = String::with_capacity(len + len / 4);
    f(&mut out)?;
    Ok(out)
}
