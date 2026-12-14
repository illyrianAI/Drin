//! Format support: validate / format / minify / preview, behind one trait and registry.
//! Adding a format = one new module + one line in `registry.rs`.
//!
//! Formatting streams into a `fmt::Write` sink where the format allows it (JSON, CSV, whitespace
//! normalisation), so output can go straight into the editor's rope. Formats that must build a parse tree
//! declare a size limit instead of risking gigabytes of RAM.

pub mod csv_format;
pub mod html;
pub mod indexed_csv;
pub mod indexed_json;
pub mod ini;
pub mod json;
pub mod json_sort;
pub mod json_stream;
pub mod jsonc;
pub mod markdown;
pub mod ndjson;
pub mod plain;
pub mod registry;
pub mod syntax;
pub mod text_util;
pub mod toml_format;
pub mod yaml;

pub use formats_core::{
    check_format_size, diagnostics, grammar, languages, preview, Buffer, Diagnostic, Format, FormatLimits,
    FormatResult, Preview, Table,
};
pub(crate) use formats_core::{render, write_failed};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    #[test]
    fn tree_building_formats_refuse_oversized_documents_with_a_clear_message() {
        for id in ["html", "markdown"] {
            let format = registry::by_id(id).unwrap();
            let limit = format.limits().max_format_bytes;
            assert!(check_format_size(format.as_ref(), limit).is_ok());
            let err = check_format_size(format.as_ref(), limit + 1).unwrap_err();
            assert!(
                err.message.contains("too large to format") && err.message.contains(format.name()),
                "{}",
                err.message
            );
        }
    }

    #[test]
    fn streaming_formats_have_no_format_limit() {
        for id in ["json", "csv", "plain"] {
            let format = registry::by_id(id).unwrap();
            assert_eq!(format.limits().max_format_bytes, FormatLimits::UNLIMITED, "{id}");
            assert!(check_format_size(format.as_ref(), usize::MAX - 1).is_ok());
        }
    }

    #[test]
    fn built_in_formats_are_native_and_always_available() {
        for f in registry::all() {
            assert!(!f.is_sandboxed() && f.is_available(), "{}", f.id());
        }
    }

    #[test]
    fn every_format_limit_is_sane() {
        for f in registry::all() {
            let l = f.limits();
            assert!(l.max_preview_bytes >= 64 * 1024, "{}", f.id());
            assert!(l.max_format_bytes >= l.max_preview_bytes, "{}", f.id());
        }
    }

    #[test]
    fn format_to_and_format_agree_for_every_format() {
        let samples = [
            ("json", "{ \"a\" : [1, 2,3] }"),
            ("csv", "a,b\r\n1,\"x\"\r\n"),
            ("markdown", "Title\n=====\n\n* a\n* b\n"),
            ("toml", "# c\na = 1   \n"),
            ("yaml", "a:   1  \n\n"),
            ("html", "<div><p>x</p></div>"),
            ("plain", "a  \n\n\n"),
        ];
        for (id, text) in samples {
            let f = registry::by_id(id).unwrap();
            let mut streamed = String::new();
            f.format_to(text, &mut streamed).unwrap();
            assert_eq!(streamed, f.format(text).unwrap(), "{id}");
        }
    }

    #[test]
    fn capability_flags_reflect_format_and_minify_support() {
        for id in ["json", "ndjson"] {
            let f = registry::by_id(id).unwrap();
            assert!(f.can_format(), "{id}");
            assert!(f.can_minify(), "{id}");
        }
        for id in ["markdown", "toml", "yaml", "plain"] {
            let f = registry::by_id(id).unwrap();
            assert!(f.can_format(), "{id}");
            assert!(!f.can_minify(), "{id}");
        }
    }
}
