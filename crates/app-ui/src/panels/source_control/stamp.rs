//! Lightweight filesystem metadata stamp of `.git` state for event-driven Source Control refreshes.

use std::{
    ffi::OsStr,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

type FileMeta = Option<(SystemTime, u64)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GitStamp {
    pub root: PathBuf,
    head: FileMeta,
    index: FileMeta,
    merge_head: FileMeta,
    packed_refs: FileMeta,
    active_ref: FileMeta,
}

impl GitStamp {
    pub(super) fn of(start: &Path) -> Option<Self> {
        let (root, git_dir, common_dir) = discover_dirs(start)?;
        let active_ref = active_ref_path(&git_dir, &common_dir).and_then(|p| meta(&p));
        Some(Self {
            root,
            head: meta(&git_dir.join("HEAD")),
            index: meta(&git_dir.join("index")),
            merge_head: meta(&git_dir.join("MERGE_HEAD")),
            packed_refs: meta(&common_dir.join("packed-refs")),
            active_ref,
        })
    }
}

fn meta(path: &Path) -> FileMeta {
    fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())))
}

fn read_prefix(path: &Path, limit: u64) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(limit).read_to_string(&mut text).ok()?;
    Some(text)
}

fn active_ref_path(git_dir: &Path, common_dir: &Path) -> Option<PathBuf> {
    let head = read_prefix(&git_dir.join("HEAD"), 512)?;
    let target = head.trim().strip_prefix("ref: ")?.trim();
    let rel = Path::new(target);
    if target.is_empty() || rel.is_absolute() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(common_dir.join(rel))
}

fn discover_dirs(start: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let start = start.canonicalize().ok()?;
    for root in start.ancestors().take(64).filter(|r| r.parent().is_some()) {
        let dot_git = root.join(".git");
        let Ok(md) = fs::symlink_metadata(&dot_git) else { continue };
        if md.is_dir() {
            return Some((root.to_owned(), dot_git.clone(), dot_git));
        }
        if md.is_file() {
            let line = read_prefix(&dot_git, 4096)?;
            let target = line.trim().strip_prefix("gitdir: ")?.trim();
            let git_dir = root.join(target).canonicalize().ok()?;
            let common_dir = match read_prefix(&git_dir.join("commondir"), 512) {
                Some(rel) => git_dir.join(rel.trim()).canonicalize().unwrap_or_else(|_| git_dir.clone()),
                None => git_dir.clone(),
            };
            if git_dir.parent().and_then(Path::file_name) == Some(OsStr::new("worktrees")) {
                return Some((root.to_owned(), git_dir, common_dir));
            }
            return None;
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_head_index_and_active_ref_changes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(GitStamp::of(dir.path()).is_none());
        let git = dir.path().join(".git");
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(git.join("refs/heads/main"), "1111\n").unwrap();
        fs::write(git.join("index"), "idx").unwrap();

        let s1 = GitStamp::of(dir.path()).unwrap();
        assert_eq!(s1, GitStamp::of(dir.path()).unwrap());

        fs::write(git.join("index"), "idx-updated").unwrap();
        let s2 = GitStamp::of(dir.path()).unwrap();
        assert_ne!(s1, s2);

        fs::write(git.join("refs/heads/main"), "222222\n").unwrap();
        let s3 = GitStamp::of(dir.path()).unwrap();
        assert_ne!(s2, s3);

        fs::write(git.join("HEAD"), "ref: refs/heads/other\n").unwrap();
        let s4 = GitStamp::of(dir.path()).unwrap();
        assert_ne!(s3, s4);
    }
}
