//! Lazy directory listing for a file-tree sidebar.

use crate::ignore::{is_hidden, is_skipped_dir, is_vcs_dir};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub const MAX_ENTRIES: usize = 5000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Lists one directory level: folders first, then files, each case-insensitively sorted.
/// Hidden entries are included only when `show_hidden`; build/VCS folders are always skipped.
pub fn list_dir(dir: &Path, show_hidden: bool) -> std::io::Result<Vec<Entry>> {
    list_dir_limited(dir, show_hidden, false, MAX_ENTRIES).map(|(entries, _)| entries)
}

/// Lists one directory level for the File Explorer: skips only VCS internals (`.git`, `.hg`,
/// `.svn`), allowing build/output folders (`target`, `node_modules`) to appear (dimmed in UI).
pub fn list_dir_for_explorer(dir: &Path, show_hidden: bool) -> std::io::Result<Vec<Entry>> {
    let mut entries = BTreeMap::new();
    for entry in std::fs::read_dir(dir)?.filter_map(Result::ok).filter_map(|e| {
        let kind = e.file_type().ok()?;
        let is_symlink = kind.is_symlink();
        let raw_name = e.file_name();
        if !show_hidden && raw_name.to_str().is_some_and(|n| n.starts_with('.')) {
            return None;
        }
        let path = e.path();
        let is_dir = kind.is_dir() || (is_symlink && path.is_dir());
        let name = raw_name.to_string_lossy().into_owned();
        let skip = (is_dir && is_vcs_dir(&name)) || (!show_hidden && is_hidden(&path));
        (!skip).then_some(Entry { name, path, is_dir })
    }) {
        let key = (!entry.is_dir, entry.name.to_lowercase(), entry.path.clone());
        entries.insert(key, entry);
        if entries.len() > MAX_ENTRIES {
            entries.pop_last();
        }
    }
    Ok(entries.into_values().collect())
}

/// Keep only the first `limit` sorted entries, including when selecting directories only.
pub fn list_dir_limited(
    dir: &Path,
    show_hidden: bool,
    dirs_only: bool,
    limit: usize,
) -> std::io::Result<(Vec<Entry>, bool)> {
    let mut entries = BTreeMap::new();
    let mut truncated = false;
    for entry in std::fs::read_dir(dir)?.filter_map(Result::ok).filter_map(|e| {
        let kind = e.file_type().ok()?;
        let is_symlink = kind.is_symlink();
        if dirs_only && !kind.is_dir() && !is_symlink {
            return None;
        }
        let raw_name = e.file_name();
        if !show_hidden && raw_name.to_str().is_some_and(|n| n.starts_with('.')) {
            return None;
        }
        let path = e.path();
        let is_dir = kind.is_dir() || (is_symlink && path.is_dir());
        if dirs_only && !is_dir {
            return None;
        }
        let name = raw_name.to_string_lossy().into_owned();
        let skip = (is_dir && is_skipped_dir(&name)) || (!show_hidden && is_hidden(&path));
        (!skip).then_some(Entry { name, path, is_dir })
    }) {
        let key = (!entry.is_dir, entry.name.to_lowercase(), entry.path.clone());
        entries.insert(key, entry);
        if entries.len() > limit {
            entries.pop_last();
            truncated = true;
        }
    }
    Ok((entries.into_values().collect(), truncated))
}

/// Collects regular files under `root` (skipping VCS/build folders and symlinks) up to `limit` paths, sorted.
pub fn list_files_recursive(root: &Path, show_hidden: bool, limit: usize) -> Vec<PathBuf> {
    list_files_recursive_cancellable(root, show_hidden, limit, &AtomicBool::new(false))
}

/// Like `list_files_recursive`, discarding partial results on cancellation.
pub fn list_files_recursive_cancellable(
    root: &Path,
    show_hidden: bool,
    limit: usize,
    cancel: &AtomicBool,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    const MAX_DEPTH: usize = 32;
    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if out.len() >= limit {
            break;
        }
        if depth > MAX_DEPTH {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        let mut subdirs = Vec::new();
        for entry in read.filter_map(Result::ok) {
            if cancel.load(Ordering::Relaxed) {
                return Vec::new();
            }
            if out.len() >= limit {
                break;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !show_hidden && is_hidden(&path) {
                continue;
            }
            if kind.is_dir() {
                if !is_skipped_dir(&name) {
                    subdirs.push(path);
                }
            } else if kind.is_file() {
                out.push(path);
            }
        }
        subdirs.sort();
        for sub in subdirs.into_iter().rev() {
            stack.push((sub, depth + 1));
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_listing_discards_results() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x"), "").unwrap();
        let cancel = AtomicBool::new(true);
        assert!(list_files_recursive_cancellable(dir.path(), false, 10, &cancel).is_empty());
        cancel.store(false, Ordering::Relaxed);
        assert_eq!(
            list_files_recursive_cancellable(dir.path(), false, 10, &cancel),
            list_files_recursive(dir.path(), false, 10)
        );
    }

    #[test]
    fn an_overdeep_branch_does_not_hide_shallow_siblings() {
        let root = tempfile::tempdir().unwrap();
        let mut deep = root.path().join("a");
        for _ in 0..34 {
            std::fs::create_dir(&deep).unwrap();
            deep = deep.join("a");
        }
        let shallow = root.path().join("z");
        std::fs::create_dir(&shallow).unwrap();
        let target = shallow.join("target.txt");
        std::fs::write(&target, b"visible").unwrap();
        assert_eq!(list_files_recursive(root.path(), false, 100), vec![target]);
    }

    #[test]
    fn sorted_filtered_listing() {
        let d = tempfile::tempdir().unwrap();
        for f in ["b.txt", "A.md", ".secret"] {
            std::fs::write(d.path().join(f), "").unwrap();
        }
        for dir in ["zdir", ".git", "node_modules", "adir"] {
            std::fs::create_dir(d.path().join(dir)).unwrap();
        }
        let names = |hidden| list_dir(d.path(), hidden).unwrap().into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names(false), ["adir", "zdir", "A.md", "b.txt"]);
        assert_eq!(names(true), ["adir", "zdir", ".secret", "A.md", "b.txt"]);
        let (entries, truncated) = list_dir_limited(d.path(), true, false, 3).unwrap();
        assert!(truncated);
        assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["adir", "zdir", ".secret"]);
        let (entries, truncated) = list_dir_limited(d.path(), true, true, 2).unwrap();
        assert!(!truncated);
        assert_eq!(entries.len(), 2);
        let nested = d.path().join("adir").join("nested.rs");
        std::fs::write(&nested, "fn main() {}").unwrap();
        std::fs::write(d.path().join(".git").join("HEAD"), "ref").unwrap();
        let files = list_files_recursive(d.path(), false, 100);
        let rel: Vec<_> =
            files.iter().map(|p| p.strip_prefix(d.path()).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(rel, ["A.md", "adir/nested.rs", "b.txt"]);
        assert_eq!(list_files_recursive(d.path(), false, 2).len(), 2);
    }
}
