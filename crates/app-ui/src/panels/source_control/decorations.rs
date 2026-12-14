//! Shared Explorer index based on one Source Control status snapshot.

use git_companion::{join_git_path, Status};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

pub(crate) struct Decorations {
    files: HashMap<PathBuf, u8>,
    dirs: HashSet<PathBuf>,
}

impl Decorations {
    pub(super) fn new(status: &Status) -> Self {
        let mut files = HashMap::with_capacity(status.changes.len());
        let mut dirs = HashSet::new();
        for change in &status.changes {
            let state = if change.conflicted {
                b'!'
            } else if change.untracked {
                b'U'
            } else if change.worktree != b'.' {
                change.worktree
            } else {
                change.index
            };
            let full = join_git_path(&status.worktree_root, &change.path);
            let mut dir = full.parent();
            while let Some(d) = dir {
                if !dirs.insert(d.to_path_buf()) {
                    break;
                }
                if d == status.worktree_root {
                    break;
                }
                dir = d.parent();
            }
            files.insert(full, state);
        }
        Self { files, dirs }
    }

    pub(crate) fn file(&self, path: &Path) -> Option<u8> {
        self.files.get(path).copied()
    }

    pub(crate) fn directory(&self, path: &Path) -> bool {
        self.dirs.contains(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_companion::Change;

    fn status_with(root: PathBuf, paths: &[(&[u8], bool)]) -> Status {
        let key: git_companion::RepositoryKey =
            serde_json::from_str(r#"{"worktree":[1,1],"git_dir":[1,2],"common_dir":[1,2]}"#).unwrap();
        Status {
            repository: key,
            worktree_root: root,
            merge: None,
            branch: "main".into(),
            head: None,
            ahead: 0,
            behind: 0,
            changes: paths
                .iter()
                .map(|(path, untracked)| Change {
                    path: path.to_vec(),
                    index: b'.',
                    worktree: if *untracked { b'?' } else { b'M' },
                    conflicted: false,
                    conflict: None,
                    untracked: *untracked,
                    repository: false,
                })
                .collect(),
            truncated: false,
        }
    }

    #[test]
    fn directory_decorations_handle_sibling_prefixes_on_unix_and_windows_paths() {
        for root in [PathBuf::from("/repo"), PathBuf::from(r"C:\repo")] {
            // Both `src-extra/a.rs` and `src/main.rs` dirty: `src-extra` sorts between `src` and `src/main.rs`.
            let status = status_with(root.clone(), &[(b"src-extra/a.rs", true), (b"src/main.rs", false)]);
            let dec = Decorations::new(&status);
            assert!(dec.directory(&root.join("src")), "src should be dirty for root {}", root.display());
            assert!(dec.directory(&root.join("src-extra")), "src-extra should be dirty for root {}", root.display());
            assert!(!dec.directory(&root.join("other")), "other should not be dirty for root {}", root.display());
            assert_eq!(dec.file(&root.join("src").join("main.rs")), Some(b'M'));
            assert_eq!(dec.file(&root.join("src-extra").join("a.rs")), Some(b'U'));

            // Only `src-extra/a.rs` dirty: `src` must NOT be marked dirty.
            let only_extra = status_with(root.clone(), &[(b"src-extra/a.rs", true)]);
            let dec_extra = Decorations::new(&only_extra);
            assert!(!dec_extra.directory(&root.join("src")), "src must not be dirty for root {}", root.display());
            assert!(dec_extra.directory(&root.join("src-extra")));
        }
    }
}
