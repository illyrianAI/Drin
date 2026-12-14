//! Switch an existing branch with native Git's overwrite and linked-worktree checks.

use super::{references::valid_name, sandbox::Sandbox, valid_id, valid_path};

pub(super) fn switch(sandbox: &Sandbox<'_>, branch: &str, target: &str) -> Result<(), String> {
    let target = target.to_ascii_lowercase();
    if !valid_name(branch) || !valid_id(&target) {
        return Err("Invalid Git branch or commit".into());
    }
    let reference = format!("refs/heads/{branch}");
    let head = sandbox.git(&["rev-parse", "--verify", "--end-of-options", &reference], &[], false)?;
    if !head.status.success() || head.stdout.strip_suffix(b"\n") != Some(target.as_bytes()) {
        return Err("This branch changed. Refresh the branch list before switching.".into());
    }

    // A checkout can replace a materialized file with a pointer when its smudge filter is unavailable.
    // Verify attributes on both sides of the transition and for staged paths.
    let changed = sandbox.git(
        &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-only", "-z", &target, "--"],
        &[],
        false,
    )?;
    if !changed.status.success() {
        return Err("Git could not inspect the files affected by switching branches".into());
    }
    if !changed.stdout.is_empty() {
        let names = changed.stdout.strip_suffix(&[0]).ok_or("Git returned an incomplete checkout file list")?;
        if !names.split(|b| *b == 0).all(valid_path) {
            return Err("Git returned an invalid checkout path".into());
        }
        check_filters(sandbox, &changed.stdout, None)?;
        check_filters(sandbox, &changed.stdout, Some(&target))?;
    }

    sandbox.repository.ensure_logs()?;
    if !sandbox.checkout(branch)?.status.success() {
        return Err("Git refused to switch branches. Check local changes, ignored files, or linked worktrees.".into());
    }
    Ok(())
}

pub(super) fn check_filters(sandbox: &Sandbox<'_>, names: &[u8], tree: Option<&str>) -> Result<(), String> {
    let mut args = vec!["--no-replace-objects", "check-attr", "--stdin", "-z"];
    if let Some(tree) = tree {
        args.extend(["--source", tree]);
    }
    args.push("filter");
    let output = sandbox.git(&args, names, false)?;
    if !output.status.success() {
        return Err("Git could not check filters for the affected files".into());
    }
    let attributes = output.stdout.strip_suffix(&[0]).ok_or("Git returned an incomplete attribute list")?;
    let fields: Vec<_> = attributes.split(|b| *b == 0).collect();
    let paths = names.iter().filter(|b| **b == 0).count();
    if fields.len() != paths.saturating_mul(3)
        || !fields.as_chunks::<3>().0.iter().all(|row| matches!(row.get(2), Some(&b"unspecified" | &b"unset")))
    {
        return Err("An affected file requires a Git filter that Drin cannot apply".into());
    }
    Ok(())
}
