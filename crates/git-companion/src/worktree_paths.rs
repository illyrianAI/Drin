//! Guard worktree writes against paths occupied by unrelated working files.

use super::{sandbox::Sandbox, valid_path};
use std::{collections::BTreeSet, ops::Bound};

pub(super) fn require_clear_paths(sandbox: &Sandbox<'_>, paths: &[&[u8]]) -> Result<(), String> {
    // Without excluding ignored files, this also protects ignored obstructions.
    let output = sandbox.git(&["ls-files", "--others", "-z"], &[], false)?;
    if !output.status.success() {
        return Err("Git could not inspect untracked files in the working tree".into());
    }
    if output.stdout.is_empty() {
        return Ok(());
    }
    let data = output.stdout.strip_suffix(&[0]).ok_or("Git returned an incomplete list of untracked files")?;
    let mut protected = BTreeSet::new();
    for entry in data.split(|byte| *byte == 0) {
        let path = entry.strip_suffix(b"/").unwrap_or(entry);
        if !valid_path(path) {
            return Err("Git returned an invalid untracked path".into());
        }
        protected.insert(path);
    }
    if overlaps(paths, &protected) {
        return Err("Move untracked or ignored files that overlap the affected paths first".into());
    }
    Ok(())
}

pub(super) fn overlaps(paths: &[&[u8]], protected: &BTreeSet<&[u8]>) -> bool {
    paths.iter().any(|path| {
        if protected.contains(path)
            || path.iter().enumerate().any(|(i, &b)| b == b'/' && protected.contains(&path[..i]))
        {
            return true;
        }
        let mut prefix = path.to_vec();
        prefix.push(b'/');
        protected
            .range::<[u8], _>((Bound::Included(prefix.as_slice()), Bound::Unbounded))
            .next()
            .is_some_and(|other| other.starts_with(&prefix))
    })
}
