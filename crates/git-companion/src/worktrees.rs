//! Read Git's worktree inventory without mounting the other working files.

use super::{os_str_from_bytes, safe_text, sandbox::Sandbox, valid_id, Worktree};
use std::path::{Component, Path, PathBuf};

pub(super) fn list(sandbox: &Sandbox<'_>) -> Result<Vec<Worktree>, String> {
    let output = sandbox.worktrees()?;
    if !output.status.success() {
        return Err("Git could not list the linked worktrees".into());
    }
    let repository = sandbox.repository;
    let invalid = || "Git returned an invalid worktree inventory".to_owned();
    let data = output.stdout.strip_suffix(b"\0\0").ok_or_else(invalid)?;
    let mut worktrees = Vec::new();
    for values in data.split(|b| *b == 0).collect::<Vec<_>>().split(|record| record.is_empty()) {
        let (path, attributes) = values.split_first().ok_or_else(invalid)?;
        let path = path.strip_prefix(b"worktree ").ok_or_else(invalid)?;
        let path_os = os_str_from_bytes(path).map_err(|_| invalid())?;
        #[cfg(windows)]
        let path = PathBuf::from(path_os.to_string_lossy().replace('/', "\\"));
        #[cfg(not(windows))]
        let path = PathBuf::from(&path_os);
        let primary = worktrees.is_empty();
        let path = if primary { repository.primary_worktree.as_deref() } else { Some(path.as_path()) };
        let lock_target = path.filter(|path| !primary && lockable_path(path)).map(Path::to_owned);
        let mut worktree = Worktree {
            location: path.map_or_else(String::new, |path| safe_text(&path.to_string_lossy())),
            lock_target,
            branch: None,
            head: None,
            current: path == Some(repository.root.as_path()),
            locked: false,
        };
        for attribute in attributes {
            if let Some(name) = attribute.strip_prefix(b"branch refs/heads/") {
                worktree.branch = Some(safe_text(&String::from_utf8_lossy(name)));
            } else if let Some(id) = attribute.strip_prefix(b"HEAD ") {
                worktree.head =
                    Some(std::str::from_utf8(id).ok().filter(|id| valid_id(id)).ok_or_else(invalid)?.to_owned());
            } else if *attribute == b"locked" || attribute.starts_with(b"locked ") {
                worktree.locked = true;
            }
        }
        worktrees.push(worktree);
        if worktrees.len() > 4096 {
            return Err("The worktree inventory exceeds Drin's review limit".into());
        }
    }
    Ok(worktrees)
}

fn lockable_path(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && path.to_str().is_some()
        && !path.components().any(|part| part == Component::ParentDir)
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

pub(super) fn set_lock(sandbox: &Sandbox<'_>, location: &Path, locked: bool) -> Result<Vec<Worktree>, String> {
    let inventory = list(sandbox)?;
    let mut matches = inventory.iter().filter(|entry| entry.lock_target.as_deref() == Some(location));
    let Some(selected) = matches.next() else { return Err("The selected linked Git worktree is unavailable".into()) };
    if matches.next().is_some() {
        return Err("More than one linked worktree has the selected path".into());
    }
    if selected.locked == locked {
        return Ok(inventory);
    }
    let metadata = sandbox.repository.worktree_lock_entry(location)?;
    if !sandbox.set_worktree_lock(location, &metadata, locked)?.status.success() {
        return Err("Git could not update the worktree lock. Refresh the worktree list.".into());
    }
    list(sandbox)
}
