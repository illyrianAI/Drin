//! Unregister a linked checkout only after moving its files to a recovery folder.

use super::{
    index,
    repository::{dir_identity, Repository},
    sandbox::{protected_path, Sandbox},
    valid_id, worktrees,
};
use std::path::{Path, PathBuf};

pub(super) fn remove(sandbox: &Sandbox<'_>, location: &Path, expected: &str) -> Result<PathBuf, String> {
    if !valid_id(expected) || protected_path(location) {
        return Err("Invalid Git worktree removal target".into());
    }
    let inventory = worktrees::list(sandbox)?;
    let mut matches = inventory.iter().filter(|entry| entry.lock_target.as_deref() == Some(location));
    let Some(selected) = matches.next() else { return Err("The linked worktree is unavailable".into()) };
    if selected.current
        || selected.locked
        || matches.next().is_some()
        || sandbox.repository.root.starts_with(location)
        || sandbox.repository.primary_worktree.as_ref().is_some_and(|main| main.starts_with(location))
    {
        return Err("Select an unlocked linked worktree outside the current checkout".into());
    }
    if selected.head.as_deref() != Some(expected) {
        return Err("The selected worktree commit changed. Refresh Source Control before removing it.".into());
    }
    let source_key = sandbox.repository.key()?;
    let target = Repository::discover(location)?;
    let target_key = target.key()?;
    if target.root != location
        || target_key.common_dir != source_key.common_dir
        || target_key.worktree == source_key.worktree
    {
        return Err("The selected checkout no longer belongs to this Git repository".into());
    }
    if target.commit_state()?.is_some() {
        return Err("Finish the current merge before removing the worktree".into());
    }
    let linked = sandbox.repository.linked_group()?.ok_or("This repository has no linked worktrees")?;
    let verified_metadata = sandbox.repository.worktree_lock_entry(location)?;
    let before = dir_identity(&verified_metadata)?;
    if before != target_key.git_dir {
        return Err("The selected linked Git metadata changed".into());
    }
    require_clean(&target, expected)?;

    let archive = app_io::files::archive_directory(location, target_key.worktree)
        .map_err(|error| format!("Could not move the worktree to recovery: {error}"))?;
    let archive_path = archive.path().to_owned();
    let result = sandbox.remove_worktree(location, &linked);
    if result.is_ok_and(|output| output.status.success()) {
        return Ok(archive_path);
    }
    if sandbox
        .repository
        .worktree_lock_entry(location)
        .ok()
        .and_then(|entry| dir_identity(&entry).ok())
        .is_some_and(|identity| identity == target_key.git_dir)
        && archive.restore().is_ok()
    {
        return Err(
            "Git could not remove the linked metadata. The checkout was restored to its original location.".into()
        );
    }
    Err(format!("Git could not finish removing the worktree. Its files are at {}", archive_path.display()))
}

fn require_clean(target: &Repository, expected: &str) -> Result<(), String> {
    let mut sandbox = Sandbox::new(target);
    sandbox.extend_config(&index::safe_config(&sandbox)?);
    let output = sandbox.git(
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--ignored=matching",
            "--ignore-submodules=none",
        ],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not verify that the selected worktree is clean".into());
    }
    let data = output.stdout.strip_suffix(&[0]).ok_or("Git returned incomplete worktree status")?;
    let mut head = None;
    for record in data.split(|byte| *byte == 0) {
        if let Some(id) = record.strip_prefix(b"# branch.oid ") {
            head = Some(id);
        } else if !record.starts_with(b"# ") {
            return Err("The selected worktree contains changes, untracked files, or ignored files".into());
        }
    }
    if head != Some(expected.as_bytes()) {
        return Err("The selected worktree commit changed. Refresh Source Control before removing it.".into());
    }
    Ok(())
}
