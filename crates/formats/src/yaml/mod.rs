//! YAML: validate, normalise whitespace (comments and anchors survive) and preview as a tree. Parsing is done by a
//! small safe-Rust event parser (`saphyr-parser`); typing, anchors and limits are ours (`scalar`, `build`).

mod build;
mod scalar;

use crate::{text_util::normalize_whitespace, write_failed, Format, FormatLimits, FormatResult, Preview};
use serde_json::Value;
use std::fmt::Write;

pub struct Yaml;

/// True when `normalize_whitespace(text)` would return `text` byte-for-byte unchanged.
pub(crate) fn is_normalized_whitespace(text: &str) -> bool {
    let Some(body) = text.strip_suffix('\n') else {
        return text.is_empty();
    };
    if body.is_empty() || body.ends_with('\n') {
        return false;
    }
    body.split('\n').all(|line| !line.ends_with(char::is_whitespace))
}

/// A single document is its value; several documents (`---` separated) become an array of them.
fn tree(text: &str) -> FormatResult<Value> {
    let mut docs = build::documents(text)?;
    Ok(match docs.len() {
        0 => Value::Null,
        1 => docs.remove(0),
        _ => Value::Array(docs),
    })
}

impl Format for Yaml {
    fn id(&self) -> &str {
        "yaml"
    }
    fn name(&self) -> &str {
        "YAML"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["yaml", "yml"])
    }

    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }

    /// Normalize only when parser events (including scalar values and styles) are unchanged.
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        if is_normalized_whitespace(text) {
            self.validate(text)?;
            return out.write_str(text).map_err(write_failed);
        }
        let candidate = normalize_whitespace(text);
        let equivalent = build::check_and_compare(text, &candidate)?;
        out.write_str(if equivalent { &candidate } else { text }).map_err(write_failed)
    }

    fn validate(&self, text: &str) -> FormatResult<()> {
        build::check(text)
    }

    fn preview(&self, text: &str) -> FormatResult<Preview> {
        tree(text).map(Preview::Tree)
    }

    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 3 * 1024 * 1024, ..FormatLimits::default() }
    }
}

#[cfg(test)]
mod tests;
