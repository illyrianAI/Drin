//! Repository references published through Git's create-only transaction.

use super::{safe_text, sandbox::Sandbox, valid_id, Reference, ReferenceKind, References, RepositoryKey};

const MAX_REFS: usize = 4096;

pub(super) fn list(sandbox: &Sandbox<'_>, repository: RepositoryKey) -> Result<References, String> {
    let output = sandbox.git(
        &[
            "for-each-ref",
            "--count=4097",
            "--sort=refname",
            "--format=%(refname)%00%(objectname)",
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not list repository references".into());
    }
    let mut items = Vec::new();
    let mut truncated = false;
    for record in output.stdout.split(|b| *b == b'\n').filter(|record| !record.is_empty()) {
        if items.len() == MAX_REFS {
            truncated = true;
            break;
        }
        items.push(parse_reference(record).ok_or("Git returned an invalid reference")?);
    }
    let output = sandbox.git(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], &[], false)?;
    let head = match output.status.code() {
        Some(0) => Some(parse_id(&output.stdout)?.to_owned()),
        Some(1) if output.stdout.is_empty() => None,
        _ => return Err("Git could not resolve the current commit".into()),
    };
    Ok(References { repository, worktree_root: sandbox.repository.root.clone(), items, head, truncated })
}

fn parse_reference(record: &[u8]) -> Option<Reference> {
    let split = record.iter().position(|b| *b == 0)?;
    let full_name = record.get(..split)?;
    let id = std::str::from_utf8(record.get(split + 1..)?).ok()?.to_owned();
    if !valid_id(&id) {
        return None;
    }
    for (prefix, kind) in [
        (b"refs/heads/".as_slice(), ReferenceKind::Branch),
        (b"refs/tags/", ReferenceKind::Tag),
        (b"refs/remotes/", ReferenceKind::RemoteTracking),
    ] {
        if let Some(name) = full_name.strip_prefix(prefix) {
            let display = safe_text(&String::from_utf8_lossy(name));
            let branch_name =
                if kind == ReferenceKind::Branch && display.as_bytes() == name { Some(display.clone()) } else { None };
            let name_is_exact = display.as_bytes() == name;
            return Some(Reference { name: display, branch_name, name_is_exact, id, kind });
        }
    }
    None
}

pub(super) fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 240
        || name.starts_with('-')
        || name == "HEAD"
        || name == "@"
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("@{")
        || name.contains("//")
        || name.contains(['\\', '~', '^', ':', '?', '*', '['])
        || name.chars().any(|c| c.is_whitespace() || c.is_control())
        || safe_text(name) != name
    {
        return false;
    }
    name.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn local_ref(kind: ReferenceKind, name: &str) -> Result<String, String> {
    let prefix = match kind {
        ReferenceKind::Branch => "refs/heads/",
        ReferenceKind::Tag => "refs/tags/",
        ReferenceKind::RemoteTracking => return Err("Remote-tracking branches are managed by Git fetch".into()),
    };
    if !valid_name(name) {
        return Err("Enter a valid Git reference name".into());
    }
    Ok(format!("{prefix}{name}"))
}

pub(super) fn create(sandbox: &Sandbox<'_>, kind: ReferenceKind, name: &str, target: &str) -> Result<(), String> {
    if !valid_id(target) {
        return Err("Enter a valid Git commit".into());
    }
    let reference = local_ref(kind, name)?;
    if !sandbox.git(&["check-ref-format", &reference], &[], false)?.status.success() {
        return Err("Enter a valid Git reference name".into());
    }
    let spec = format!("{target}^{{commit}}");
    let commit = sandbox.git(&["rev-parse", "--verify", "--end-of-options", &spec], &[], false)?;
    if !commit.status.success() {
        return Err("The selected target no longer resolves to a Git commit".into());
    }
    let id = parse_id(&commit.stdout)?;
    let transaction = format!("option no-deref\0create {reference}\0{id}\0");
    let mut args = vec![
        "-c",
        "user.name=Drin",
        "-c",
        "user.email=drin@localhost",
        "update-ref",
        "--stdin",
        "-z",
        "-m",
        "reference: created in Drin",
    ];
    if kind == ReferenceKind::Branch {
        sandbox.repository.ensure_logs()?;
        args.push("--create-reflog");
    }
    if !sandbox.git(&args, transaction.as_bytes(), true)?.status.success() {
        return Err("Git could not create the reference. The name may already exist.".into());
    }
    Ok(())
}

pub(super) fn delete(sandbox: &Sandbox<'_>, kind: ReferenceKind, name: &str, expected: &str) -> Result<(), String> {
    let reference = local_ref(kind, name)?;
    if !valid_id(expected) || expected.bytes().all(|byte| byte == b'0') {
        return Err("Refresh Git references before deleting this reference".into());
    }
    if !sandbox.git(&["check-ref-format", &reference], &[], false)?.status.success() {
        return Err("Enter a valid Git reference name".into());
    }
    let expected = expected.to_ascii_lowercase();
    if kind == ReferenceKind::Branch {
        if super::worktrees::list(sandbox)?.iter().any(|worktree| worktree.branch.as_deref() == Some(name)) {
            return Err("Switch away from this branch in every worktree before deleting it".into());
        }
        sandbox.repository.ensure_branch_delete_ready()?;
        let merged =
            sandbox.git(&["--no-replace-objects", "merge-base", "--is-ancestor", &expected, "HEAD"], &[], false)?;
        match merged.status.code() {
            Some(0) => {}
            Some(1) => return Err("Merge this branch into the current checkout before deleting it".into()),
            _ => return Err("Git could not verify that this branch is merged".into()),
        }
    }

    // This compares the raw object ID, including the tag object for annotated tags.
    // A name that moved after the confirmation must survive the operation.
    let transaction = format!("option no-deref\0delete {reference}\0{expected}\0");
    let output = sandbox.git(
        &["update-ref", "--stdin", "-z", "-m", "reference: deleted in Drin"],
        transaction.as_bytes(),
        true,
    )?;
    if !output.status.success() {
        return Err("Git could not delete the reference. Refresh the list and check whether it changed.".into());
    }
    Ok(())
}

fn parse_id(raw: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(raw)
        .ok()
        .and_then(|id| id.strip_suffix('\n'))
        .filter(|id| valid_id(id))
        .ok_or_else(|| "Git returned an invalid commit identity".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_name_enforces_git_ref_format_and_security_rules() {
        for good in ["main", "feature/foo-1.2_3", "v1.0.0", "release/2026.01", "a/b/c"] {
            assert!(valid_name(good), "expected valid_name to accept {good:?}");
        }
        let max_ok = "a".repeat(240);
        let too_long = "a".repeat(241);
        assert!(valid_name(&max_ok));
        assert!(!valid_name(&too_long));

        for bad in [
            "",
            "-flag",
            "--all",
            "HEAD",
            "@",
            "has space",
            "has\ttab",
            "has\nnewline",
            "ctrl\x07char",
            "bidi\u{202e}name",
            "a..b",
            "../escape",
            "foo@{0}",
            "branch.lock",
            "dir.lock/name",
            "trailing/",
            "/leading",
            "double//slash",
            ".leadingdot",
            "dir/.hidden",
            "trailing.",
            "back\\slash",
            "tilde~1",
            "caret^2",
            "colon:ref",
            "glob*name",
            "qmark?name",
            "bracket[0]",
        ] {
            assert!(!valid_name(bad), "expected valid_name to reject {bad:?}");
        }
    }
}
