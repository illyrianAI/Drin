//! Single dispatch point from path/content to a `Format`.

pub use formats_core::registry::{FormatHandle, RegisterError, MAX_REGISTERED_FORMATS};

use crate::{
    csv_format::{Csv, Tsv},
    html::HtmlFormat,
    ini::Ini,
    json::Json,
    jsonc::Jsonc,
    markdown::Markdown,
    ndjson::Ndjson,
    plain::Plain,
    toml_format::Toml,
    yaml::Yaml,
};
use std::{
    path::Path,
    sync::{Arc, LazyLock, Once},
};

static FORMATS: LazyLock<[FormatHandle; 11]> = LazyLock::new(|| {
    [
        Arc::new(Json),
        Arc::new(Markdown),
        Arc::new(Toml),
        Arc::new(Yaml),
        Arc::new(HtmlFormat),
        Arc::new(Csv),
        Arc::new(Plain),
        Arc::new(Ndjson),
        Arc::new(Tsv),
        Arc::new(Jsonc),
        Arc::new(Ini),
    ]
});

static INIT: Once = Once::new();

/// Ensures the built-in formats are registered in `formats_core::registry`.
pub fn ensure_builtins() {
    INIT.call_once(|| {
        formats_core::registry::init_builtins(FORMATS.to_vec());
    });
}

/// Replaces the set of disabled built-in format ids (`"plain"` is always kept enabled).
pub fn set_disabled<'a>(ids: impl IntoIterator<Item = &'a str>) {
    ensure_builtins();
    formats_core::registry::set_disabled(ids);
}

/// Whether built-in format `id` is currently disabled.
pub fn is_disabled(id: &str) -> bool {
    ensure_builtins();
    formats_core::registry::is_disabled(id)
}

/// Adds a runtime format. Refuses duplicates (built-in or already registered) and enforces the cap.
pub fn register(format: FormatHandle) -> Result<(), RegisterError> {
    ensure_builtins();
    formats_core::registry::register(format)
}

/// Removes a runtime format from discovery. Existing users retain their handle until dropped.
pub fn unregister(id: &str) -> bool {
    ensure_builtins();
    formats_core::registry::unregister(id)
}

/// Enabled built-in formats first, then registered ones in registration order.
pub fn all() -> Vec<FormatHandle> {
    ensure_builtins();
    formats_core::registry::all()
}

pub fn by_id(id: &str) -> Option<FormatHandle> {
    ensure_builtins();
    formats_core::registry::by_id(id)
}

pub fn by_extension(ext: &str) -> Option<FormatHandle> {
    ensure_builtins();
    formats_core::registry::by_extension(ext)
}

/// Picks a format from the file extension, falling back to a content sniff, then plain text.
pub fn detect(path: Option<&Path>, text: &str) -> FormatHandle {
    ensure_builtins();
    path.and_then(|p| p.extension()).and_then(|e| e.to_str()).and_then(by_extension).unwrap_or_else(|| sniff(text))
}

fn sniff(text: &str) -> FormatHandle {
    let head = text.trim_start();
    if (head.starts_with('{') || head.starts_with('[')) && !is_disabled("json") {
        FORMATS[0].clone()
    } else if (head.starts_with("<!") || head.starts_with("<html")) && !is_disabled("html") {
        FORMATS[4].clone()
    } else {
        FORMATS[6].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn detects_by_extension_then_content() {
        assert_eq!(detect(Some(Path::new("a/B.MD")), "").id(), "markdown");
        assert_eq!(detect(Some(Path::new("x.yml")), "").id(), "yaml");
        assert_eq!(detect(None, "  {\"a\":1}").id(), "json");
        assert_eq!(detect(Some(Path::new("notes")), "hello").id(), "plain");
    }

    #[test]
    fn ids_are_unique() {
        let formats = all();
        let mut ids: Vec<_> = formats.iter().map(|f| f.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all().len());
    }

    #[test]
    fn disabled_formats_fall_back_to_plain_and_never_disable_plain() {
        set_disabled(["csv", "html", "plain"]);
        assert!(is_disabled("csv"));
        assert!(!is_disabled("plain"));
        assert_eq!(detect(Some(Path::new("a.csv")), "a,b\n1,2").id(), "plain");
        assert_eq!(detect(None, "<html>hi</html>").id(), "plain");
        assert!(!all().iter().any(|f| f.id() == "csv"));
        set_disabled([]);
        assert_eq!(detect(Some(Path::new("a.csv")), "a,b\n1,2").id(), "csv");
    }

    #[test]
    fn builtin_tables_match_formats_core() {
        let ids: BTreeSet<&str> = FORMATS.iter().map(|f| f.id()).collect();
        let core_ids: BTreeSet<&str> = formats_core::registry::BUILTIN_FORMAT_IDS.iter().copied().collect();
        assert_eq!(ids, core_ids);

        let exts: BTreeSet<String> = FORMATS
            .iter()
            .flat_map(|f| f.extensions().iter().map(|e| e.to_ascii_lowercase()).collect::<Vec<_>>())
            .collect();
        let core_exts: BTreeSet<String> =
            formats_core::registry::BUILTIN_EXTENSIONS.iter().map(|e| e.to_ascii_lowercase()).collect();
        assert_eq!(exts, core_exts);
    }
}
