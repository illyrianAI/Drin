//! Languages contributed by extensions: file extensions, a line-comment token and an optional grammar. Data only;
//! built-in formats and highlighters always win (a language never shadows one).

use crate::grammar::Grammar;
use std::sync::{Arc, LazyLock, RwLock};

pub const MAX_LANGUAGES: usize = 64;

#[derive(Debug, Clone)]
pub struct Language {
    /// Registry key: `<extension id>/<language id>`.
    pub key: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub line_comment: Option<String>,
    pub grammar: Option<Grammar>,
}

static LANGUAGES: LazyLock<RwLock<Vec<Arc<Language>>>> = LazyLock::new(RwLock::default);

/// Adds a language; a duplicate key or a full registry is refused.
pub fn register(language: Language) -> Result<(), String> {
    let mut all = LANGUAGES.write().unwrap_or_else(|p| p.into_inner());
    if all.iter().any(|l| l.key == language.key) {
        return Err(format!("language `{}` is already registered", language.key));
    }
    if all.len() >= MAX_LANGUAGES {
        return Err("language limit reached".into());
    }
    all.push(Arc::new(language));
    Ok(())
}

/// Removes every language whose key starts with `prefix` (an extension's languages); returns how many.
pub fn unregister_prefix(prefix: &str) -> usize {
    let mut all = LANGUAGES.write().unwrap_or_else(|p| p.into_inner());
    let before = all.len();
    all.retain(|l| !l.key.starts_with(prefix));
    before - all.len()
}

/// The first registered language claiming file extension `ext` (case-insensitive).
pub fn by_extension(ext: &str) -> Option<Arc<Language>> {
    let all = LANGUAGES.read().unwrap_or_else(|p| p.into_inner());
    all.iter().find(|l| l.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))).cloned()
}

pub fn by_key(key: &str) -> Option<Arc<Language>> {
    LANGUAGES.read().unwrap_or_else(|p| p.into_inner()).iter().find(|l| l.key == key).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(key: &str, ext: &str) -> Language {
        Language {
            key: key.into(),
            name: "L".into(),
            extensions: vec![ext.into()],
            line_comment: Some("--".into()),
            grammar: None,
        }
    }

    #[test]
    fn register_find_and_unregister_by_extension_prefix() {
        register(lang("t.reg/a", "tla")).unwrap();
        register(lang("t.reg/b", "tlb")).unwrap();
        assert!(register(lang("t.reg/a", "x")).is_err(), "duplicate key");
        assert_eq!(by_extension("TLA").unwrap().key, "t.reg/a");
        assert_eq!(by_key("t.reg/b").unwrap().line_comment.as_deref(), Some("--"));
        assert_eq!(unregister_prefix("t.reg/"), 2);
        assert!(by_extension("tla").is_none() && by_key("t.reg/b").is_none());
    }
}
