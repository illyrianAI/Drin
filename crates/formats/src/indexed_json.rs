//! Source-backed JSON preview builders backed by `json_stream` validation.

pub use formats_core::indexed_json::*;

#[cfg(test)]
use crate::FormatLimits;
use std::borrow::Cow;

/// Returns the original source on fallback so the normal parser can supply its usual model or diagnostic.
pub fn try_build(source: Cow<'_, str>) -> Result<IndexedJson, Cow<'_, str>> {
    IndexedJson::try_build_with(source, |s| crate::json_stream::validate(s).is_ok())
}

/// Indexes JSON Lines with a synthetic array root and original document byte ranges.
pub fn try_build_lines(source: Cow<'_, str>) -> Result<IndexedJson, Cow<'_, str>> {
    IndexedJson::try_build_lines_with(source, crate::ndjson::PREVIEW_RECORDS, |s| {
        crate::json_stream::validate(s).is_ok()
    })
}

#[cfg(test)]
#[path = "indexed_json_tests.rs"]
mod tests;
