//! Create a native linked checkout in an explicitly selected empty directory.

use super::{
    checkout::check_filters, references::valid_name, repository::Repository, sandbox::Sandbox, valid_id, valid_path,
};
use std::path::Path;

pub(super) fn create(sandbox: &Sandbox<'_>, location: &Path, branch: &str, id: &str) -> Result<(), String> {
    if !valid_name(branch) || !valid_id(id) {
        return Err("Invalid Git worktree branch".into());
    }
    let id = id.to_ascii_lowercase();
    let reference = format!("refs/heads/{branch}");
    verify_branch(sandbox, &reference, &id)?;
    let tree = sandbox.git(&["--no-replace-objects", "ls-tree", "-r", "-z", "--name-only", &id, "--"], &[], false)?;
    if !tree.status.success() {
        return Err("Git could not inspect the selected worktree branch".into());
    }
    if !tree.stdout.is_empty() {
        let names = tree.stdout.strip_suffix(&[0]).ok_or("Git returned an incomplete list of worktree files")?;
        if !names.split(|byte| *byte == 0).all(valid_path) {
            return Err("The selected tree has invalid worktree paths".into());
        }
        check_filters(sandbox, &tree.stdout, Some(&id))?;
    }
    let destination = sandbox.repository.worktree_destination(location)?;
    verify_branch(sandbox, &reference, &id)?;
    let output = sandbox.create_worktree(&destination, branch)?;
    if !output.status.success() {
        return Err(
            "Git could not create the worktree. Check that the folder is empty and the branch is unused.".into()
        );
    }
    let opened = Repository::discover(&destination.location)?;
    if opened.root != destination.location || opened.key()?.common_dir != sandbox.repository.key()?.common_dir {
        return Err("Git created worktree metadata, but Drin could not verify the checkout on disk".into());
    }
    Ok(())
}

fn verify_branch(sandbox: &Sandbox<'_>, reference: &str, id: &str) -> Result<(), String> {
    let current =
        sandbox.git(&["--no-replace-objects", "rev-parse", "--verify", "--end-of-options", reference], &[], false)?;
    if !current.status.success() || current.stdout.strip_suffix(b"\n") != Some(id.as_bytes()) {
        return Err("The selected branch changed. Refresh Source Control before adding a worktree.".into());
    }
    Ok(())
}
