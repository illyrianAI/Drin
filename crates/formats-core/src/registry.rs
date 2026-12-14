//! Shared format registry: built-in format reservations plus runtime-registered plugin formats.

use crate::Format;
use std::{
    collections::HashSet,
    sync::{Arc, LazyLock, OnceLock, RwLock, Weak},
};

pub type FormatHandle = Arc<dyn Format>;

/// Built-in format ids reserved by `formats` (verified against `formats::registry::FORMATS` by unit tests).
pub const BUILTIN_FORMAT_IDS: &[&str] =
    &["json", "markdown", "toml", "yaml", "html", "csv", "plain", "ndjson", "tsv", "jsonc", "ini"];

/// Built-in file extensions reserved by `formats` (verified against `formats::registry::FORMATS` by unit tests).
pub const BUILTIN_EXTENSIONS: &[&str] = &[
    "json",
    "geojson",
    "webmanifest",
    "md",
    "markdown",
    "mdown",
    "mkd",
    "toml",
    "yaml",
    "yml",
    "html",
    "htm",
    "xhtml",
    "csv",
    "txt",
    "log",
    "text",
    "ndjson",
    "jsonl",
    "tsv",
    "jsonc",
    "ini",
];

pub fn is_builtin_id(id: &str) -> bool {
    BUILTIN_FORMAT_IDS.contains(&id)
}

pub fn is_builtin_extension(ext: &str) -> bool {
    BUILTIN_EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

static BUILTINS: OnceLock<Vec<FormatHandle>> = OnceLock::new();

/// Registers the built-in format implementations once (called by `formats::registry::ensure_builtins`).
pub fn init_builtins(builtins: Vec<FormatHandle>) {
    let _ = BUILTINS.set(builtins);
}

fn builtins() -> &'static [FormatHandle] {
    BUILTINS.get().map_or(&[], Vec::as_slice)
}

pub const MAX_REGISTERED_FORMATS: usize = 32;

/// Formats added at runtime (plugins). Built-ins always win a lookup, so a plugin can never shadow one.
#[derive(Default)]
struct RuntimeFormats {
    active: Vec<FormatHandle>,
    retired: Vec<Weak<dyn Format>>,
}
static EXTRA: LazyLock<RwLock<RuntimeFormats>> = LazyLock::new(|| RwLock::new(RuntimeFormats::default()));
/// Built-in format ids currently disabled by the user (plain text can never be disabled).
static DISABLED: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

/// Replaces the set of disabled built-in format ids (`"plain"` is always kept enabled).
pub fn set_disabled<'a>(ids: impl IntoIterator<Item = &'a str>) {
    let mut set = DISABLED.write().unwrap_or_else(|p| p.into_inner());
    set.clear();
    for id in ids {
        if id != "plain" {
            set.insert(id.to_owned());
        }
    }
}

/// Whether built-in format `id` is currently disabled.
pub fn is_disabled(id: &str) -> bool {
    id != "plain" && DISABLED.read().unwrap_or_else(|p| p.into_inner()).contains(id)
}

/// Why a format could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    #[error("a format with id `{0}` already exists")]
    DuplicateId(String),
    #[error("too many formats are registered (limit {MAX_REGISTERED_FORMATS})")]
    Limit,
}

/// Adds a runtime format. Refuses duplicates (built-in or already registered) and enforces the cap.
pub fn register(format: FormatHandle) -> Result<(), RegisterError> {
    let mut extra = EXTRA.write().unwrap_or_else(|p| p.into_inner());
    if is_builtin_id(format.id()) || builtins().iter().chain(extra.active.iter()).any(|f| f.id() == format.id()) {
        return Err(RegisterError::DuplicateId(format.id().to_owned()));
    }
    extra.retired.retain(|f| f.strong_count() != 0);
    if extra.active.len() + extra.retired.len() >= MAX_REGISTERED_FORMATS {
        return Err(RegisterError::Limit);
    }
    extra.active.push(format);
    Ok(())
}

/// Removes a runtime format from discovery. Existing users retain their handle until dropped.
pub fn unregister(id: &str) -> bool {
    let mut extra = EXTRA.write().unwrap_or_else(|p| p.into_inner());
    let Some(index) = extra.active.iter().position(|f| f.id() == id) else { return false };
    let removed = extra.active.remove(index);
    if Arc::strong_count(&removed) > 1 {
        extra.retired.push(Arc::downgrade(&removed));
    }
    true
}

/// Enabled built-in formats first, then registered ones in registration order.
pub fn all() -> Vec<FormatHandle> {
    let disabled = DISABLED.read().unwrap_or_else(|p| p.into_inner());
    let mut all: Vec<FormatHandle> = builtins().iter().filter(|f| !disabled.contains(f.id())).cloned().collect();
    all.extend(EXTRA.read().unwrap_or_else(|p| p.into_inner()).active.iter().cloned());
    all
}

pub fn by_id(id: &str) -> Option<FormatHandle> {
    find(|f| f.id() == id)
}

pub fn by_extension(ext: &str) -> Option<FormatHandle> {
    find(|f| f.matches_extension(ext))
}

fn find(predicate: impl Fn(&dyn Format) -> bool) -> Option<FormatHandle> {
    let disabled = DISABLED.read().unwrap_or_else(|p| p.into_inner());
    builtins().iter().find(|f| !disabled.contains(f.id()) && predicate(f.as_ref())).cloned().or_else(|| {
        EXTRA.read().unwrap_or_else(|p| p.into_inner()).active.iter().find(|f| predicate(f.as_ref())).cloned()
    })
}
