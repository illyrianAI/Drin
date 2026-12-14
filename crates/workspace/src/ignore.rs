//! One definition of "files we never descend into or read", shared by tree and search.

use std::path::Path;

const VCS_DIRS: &[&str] = &[".git", ".hg", ".svn"];
const SKIPPED_DIRS: &[&str] = &[".git", ".hg", ".svn", "node_modules", "target", ".idea", ".vscode"];

pub fn is_vcs_dir(name: &str) -> bool {
    VCS_DIRS.contains(&name)
}

pub fn is_dimmed_dir(name: &str) -> bool {
    matches!(name, "node_modules" | "target" | ".idea" | ".vscode")
}

pub fn is_skipped_dir(name: &str) -> bool {
    SKIPPED_DIRS.contains(&name)
}

pub fn is_hidden(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'))
}

/// Binary heuristic: a NUL byte in the first 8 KiB.
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0) && !(bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]))
}
