//! Prepare a merge in the selected worktree. The normal Git commit flow records the result separately.

use super::{
    checkout::check_filters,
    sandbox::{os_args, Sandbox},
    valid_id, valid_path,
    worktree_paths::require_clear_paths,
    MergeOutcome, MAX_CHANGES,
};
use std::collections::BTreeSet;

pub(super) fn start(sandbox: &mut Sandbox<'_>, target: &str) -> Result<MergeOutcome, String> {
    if !valid_id(target) {
        return Err("Invalid Git merge target".into());
    }
    if sandbox.repository.commit_state()?.is_some() {
        return Err("Finish the current merge before starting another".into());
    }
    let head = current_head(sandbox)?;
    let target = target.to_ascii_lowercase();
    let spec = format!("{target}^{{commit}}");
    let resolved =
        sandbox.git(&["--no-replace-objects", "rev-parse", "--verify", "--end-of-options", &spec], &[], false)?;
    if !resolved.status.success() || resolved.stdout.strip_suffix(b"\n") != Some(target.as_bytes()) {
        return Err("The selected merge target must be a Git commit".into());
    }
    let ancestor = sandbox.git(&["--no-replace-objects", "merge-base", "--is-ancestor", &target, &head], &[], false)?;
    match ancestor.status.code() {
        Some(0) => return Ok(MergeOutcome::AlreadyUpToDate),
        Some(1) => {}
        _ => return Err("Git could not check the merge ancestry".into()),
    }
    let base = sandbox.git(&["--no-replace-objects", "merge-base", &head, &target], &[], false)?;
    if !base.status.success() {
        return Err("Git could not find a common ancestor for the merge".into());
    }
    let paths = sandbox.git(
        &[
            "--no-replace-objects",
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            &head,
            &target,
            "--",
        ],
        &[],
        false,
    )?;
    if !paths.status.success() {
        return Err("Git could not inspect the merge paths".into());
    }
    let affected = if paths.stdout.is_empty() {
        Vec::new()
    } else {
        let affected = check_paths(&paths.stdout)?;
        check_filters(sandbox, &paths.stdout, None)?;
        check_filters(sandbox, &paths.stdout, Some(&head))?;
        check_filters(sandbox, &paths.stdout, Some(&target))?;
        affected
    };

    // Git requires an identity to prepare merge metadata. The user supplies the actual commit identity later.
    sandbox.extend_config(&os_args(&[
        "-c",
        "user.name=Drin",
        "-c",
        "user.email=drin@localhost",
        "-c",
        "merge.renames=false",
        "-c",
        "merge.directoryRenames=false",
        "-c",
        "maintenance.auto=false",
        "-c",
        "gc.auto=0",
    ]));
    if current_head(sandbox)? != head {
        return Err("The current Git commit changed. Refresh Source Control before merging.".into());
    }
    if sandbox.repository.commit_state()?.is_some() {
        return Err("Finish the current merge before starting another".into());
    }
    if !affected.is_empty() {
        require_clear_paths(sandbox, &affected)?;
    }
    let output = sandbox.write_worktree(
        &[
            "--no-replace-objects",
            "merge",
            "--no-commit",
            "--no-ff",
            "--no-edit",
            "--no-stat",
            "--no-verify",
            "--no-gpg-sign",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--",
            &target,
        ],
        &[],
    )?;
    let pending = sandbox.repository.merge_fingerprint()?.is_some();
    if output.status.success() {
        return Ok(if pending { MergeOutcome::Ready } else { MergeOutcome::AlreadyUpToDate });
    }
    if pending {
        let conflicts = sandbox.git(&["ls-files", "--unmerged", "-z"], &[], false)?;
        if conflicts.status.success() && !conflicts.stdout.is_empty() {
            return Ok(MergeOutcome::Conflicted);
        }
    }
    Err("Git could not prepare the merge. Check for local changes or an index lock and review the working tree.".into())
}

fn current_head(sandbox: &Sandbox<'_>) -> Result<String, String> {
    let head = sandbox.git(&["--no-replace-objects", "rev-parse", "--verify", "HEAD^{commit}"], &[], false)?;
    std::str::from_utf8(&head.stdout)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .filter(|id| head.status.success() && valid_id(id))
        .map(str::to_owned)
        .ok_or_else(|| "Create a commit before starting a merge".into())
}

fn check_paths(raw: &[u8]) -> Result<Vec<&[u8]>, String> {
    let bytes = raw.strip_suffix(&[0]).ok_or("Git returned an incomplete list of merge paths")?;
    let mut paths = BTreeSet::new();
    for path in bytes.split(|byte| *byte == 0) {
        if !valid_path(path) {
            return Err("Git returned an invalid merge path".into());
        }
        paths.insert(path);
        if paths.len() > MAX_CHANGES {
            return Err("The merge exceeds Drin's path limit".into());
        }
    }
    // Git can create extra paths for directory/file collisions. Refuse the merge before it
    // can write to a path for which Drin has not verified the working-tree filters.
    if paths
        .iter()
        .any(|path| path.iter().enumerate().any(|(index, &byte)| byte == b'/' && paths.contains(&path[..index])))
    {
        return Err("Resolve the file and directory path collision before merging in Drin".into());
    }
    Ok(paths.into_iter().collect())
}
