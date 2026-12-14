//! Restore the selected stash's index and working snapshots through Git.

use super::require_listed;
use crate::{
    checkout::check_filters,
    parse_status,
    sandbox::{os_args, Sandbox},
    valid_id, valid_path,
    worktree_paths::{overlaps, require_clear_paths},
    RepositoryKey,
};
use std::collections::BTreeSet;

pub(crate) fn apply(
    sandbox: &mut Sandbox<'_>,
    repository: RepositoryKey,
    id: &str,
    restore_index: bool,
) -> Result<bool, String> {
    require_listed(sandbox, repository.clone(), id)?;
    if sandbox.repository.commit_state()?.is_some() {
        return Err("Finish the current Git merge before applying a stash".into());
    }
    let parents = parents(sandbox, id)?;
    let [base, index, ..] = parents.as_slice() else { return Err("Invalid Git stash parents".into()) };
    let mut paths = BTreeSet::new();
    for other in [id, index.as_str()] {
        let diff = sandbox.git(
            &[
                "--no-replace-objects",
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
                base,
                other,
                "--",
            ],
            &[],
            false,
        )?;
        collect_paths(diff, &mut paths)?;
    }
    if let Some(untracked) = parents.get(2) {
        collect_paths(
            sandbox.git(&["--no-replace-objects", "ls-tree", "-rz", "--name-only", untracked], &[], false)?,
            &mut paths,
        )?;
    }
    if paths.is_empty() {
        return Err("This stash has no changes to apply".into());
    }
    let paths: Vec<_> = paths.iter().map(Vec::as_slice).collect();
    let affected: Vec<_> = paths.iter().flat_map(|path| path.iter().copied().chain([0])).collect();
    check_filters(sandbox, &affected, None)?;
    for tree in std::iter::once(id).chain(parents.iter().map(String::as_str)) {
        check_filters(sandbox, &affected, Some(tree))?;
    }
    require_clear_paths(sandbox, &paths)?;
    check_tracked(sandbox, repository, &paths)?;

    // A rename-aware merge can move a write to a path outside the preflight set.
    sandbox.extend_config(&os_args(&[
        "-c",
        "merge.renames=false",
        "-c",
        "merge.directoryRenames=false",
        "-c",
        "maintenance.auto=false",
    ]));
    let mut args = vec!["--no-replace-objects", "stash", "apply"];
    if restore_index {
        args.push("--index");
    }
    args.push(id);
    let applied = sandbox.write_worktree(&args, &[])?;
    if applied.status.success() {
        return Ok(false);
    }
    let conflicts = sandbox.git(&["ls-files", "--unmerged", "-z"], &[], false)?;
    if conflicts.status.success() && !conflicts.stdout.is_empty() {
        return Ok(true);
    }
    Err("Git could not finish applying the stash. The stash is still available. Review the working tree.".into())
}

fn parents(sandbox: &Sandbox<'_>, id: &str) -> Result<Vec<String>, String> {
    let output = sandbox.git(&["--no-replace-objects", "show", "-s", "--format=%P", id, "--"], &[], false)?;
    let invalid = || "Invalid Git stash parents".to_owned();
    if !output.status.success() {
        return Err(invalid());
    }
    let ids = std::str::from_utf8(&output.stdout).map_err(|_| invalid())?;
    let ids: Vec<_> = ids.split_ascii_whitespace().collect();
    if !(2..=3).contains(&ids.len()) || !ids.iter().all(|id| valid_id(id)) {
        return Err(invalid());
    }
    Ok(ids.into_iter().map(str::to_owned).collect())
}

fn collect_paths(output: crate::process::Output, paths: &mut BTreeSet<Vec<u8>>) -> Result<(), String> {
    if !output.status.success() {
        return Err("Git could not inspect the stash paths".into());
    }
    if output.stdout.is_empty() {
        return Ok(());
    }
    let data = output.stdout.strip_suffix(&[0]).ok_or("Git returned an incomplete list of stash paths")?;
    for path in data.split(|byte| *byte == 0) {
        if !valid_path(path) {
            return Err("Git returned an invalid stash path".into());
        }
        paths.insert(path.to_vec());
        if paths.len() > crate::MAX_CHANGES {
            return Err("The stash exceeds Drin's path limit".into());
        }
    }
    Ok(())
}

fn check_tracked(sandbox: &Sandbox<'_>, repository: RepositoryKey, paths: &[&[u8]]) -> Result<(), String> {
    let output = sandbox.git(
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-renames",
            "--untracked-files=no",
            "--ignore-submodules=dirty",
        ],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not inspect the working tree before applying the stash".into());
    }
    let status = parse_status(&output.stdout, repository, sandbox.repository.root.clone())?;
    if status.head.is_none() || status.truncated || status.changes.iter().any(|change| change.conflicted) {
        return Err(
            "Applying a stash requires a current commit and a complete, conflict-free working tree status".into()
        );
    }
    let dirty = status.changes.iter().map(|change| change.path.as_slice()).collect();
    if overlaps(paths, &dirty) {
        return Err("Save the tracked changes that overlap this stash before applying it".into());
    }
    Ok(())
}
