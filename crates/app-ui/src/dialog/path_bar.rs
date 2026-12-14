//! Pure helpers for the dialog's path bar and file-name field.

use crate::i18n::tr;
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Reserved,
    TooLong,
    BadCharacter,
}

impl NameError {
    pub fn message(self) -> Cow<'static, str> {
        match self {
            Self::Empty => tr("dialog.name_empty", "Type a file name."),
            Self::Reserved => tr("dialog.name_reserved", "“.” and “..” are not file names."),
            Self::TooLong => tr("dialog.name_too_long", "That file name is too long."),
            Self::BadCharacter => tr("dialog.name_bad_char", "A file name cannot contain / \\ or control characters."),
        }
    }
}

/// A plain file name for saving: no separators (so no path traversal), no control characters, at most 255 bytes.
pub fn validate_file_name(name: &str) -> Result<&str, NameError> {
    let name = name.trim();
    if name.is_empty() {
        Err(NameError::Empty)
    } else if name == "." || name == ".." {
        Err(NameError::Reserved)
    } else if name.len() > 255 {
        Err(NameError::TooLong)
    } else if name.chars().any(|c| c == '/' || c == '\\' || c.is_control()) {
        Err(NameError::BadCharacter)
    } else {
        Ok(name)
    }
}

/// Clickable path segments from the root down to `dir`.
pub fn breadcrumbs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut parts: Vec<(String, PathBuf)> = dir
        .ancestors()
        .map(|p| {
            (p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()), p.to_owned())
        })
        .collect();
    parts.reverse();
    parts
}

/// What the user typed in the path field: absolute as given, otherwise relative to the folder being shown.
pub fn resolve_typed(base: &Path, text: &str) -> PathBuf {
    let typed = Path::new(text.trim());
    if typed.is_absolute() {
        typed.to_owned()
    } else {
        base.join(typed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_reject_separators_traversal_controls_and_overlong_names() {
        assert_eq!(validate_file_name("  notes.txt "), Ok("notes.txt"));
        assert_eq!(validate_file_name(".hidden"), Ok(".hidden"));
        assert_eq!(validate_file_name(""), Err(NameError::Empty));
        assert_eq!(validate_file_name("   "), Err(NameError::Empty));
        assert_eq!(validate_file_name(".."), Err(NameError::Reserved));
        assert_eq!(validate_file_name("."), Err(NameError::Reserved));
        for bad in ["a/b", "../x", "a\\b", "a\0b", "a\nb"] {
            assert_eq!(validate_file_name(bad), Err(NameError::BadCharacter), "{bad:?}");
        }
        assert_eq!(validate_file_name(&"x".repeat(256)), Err(NameError::TooLong));
        assert!(validate_file_name(&"x".repeat(255)).is_ok());
        for e in [NameError::Empty, NameError::Reserved, NameError::TooLong, NameError::BadCharacter] {
            assert!(!e.message().is_empty());
        }
    }

    #[test]
    fn breadcrumbs_run_from_the_root_to_the_folder() {
        let crumbs = breadcrumbs(Path::new("/a/b/c"));
        let paths: Vec<_> = crumbs.iter().map(|(_, p)| p.clone()).collect();
        assert_eq!(paths, [PathBuf::from("/"), "/a".into(), "/a/b".into(), "/a/b/c".into()]);
        assert_eq!(crumbs.last().map(|(n, _)| n.as_str()), Some("c"));
    }

    #[test]
    fn typed_paths_are_absolute_or_relative_to_the_shown_folder() {
        assert_eq!(resolve_typed(Path::new("/base"), " /etc "), PathBuf::from("/etc"));
        assert_eq!(resolve_typed(Path::new("/base"), "sub/x"), PathBuf::from("/base/sub/x"));
    }
}
