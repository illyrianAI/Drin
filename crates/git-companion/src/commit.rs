//! Local commits use Git's normal index and reference transactions in the Linux sandbox.

use super::{index, repository::Repository, sandbox::Sandbox};
use std::ffi::OsString;

pub(super) fn create(
    repository: &Repository,
    name: &str,
    email: &str,
    message: &str,
    merge: Option<&str>,
    amend: bool,
) -> Result<(), String> {
    let name = identity(name, 128).ok_or("Enter a valid Git author name")?;
    let email = identity(email, 254)
        .filter(|s| s.contains('@') && !s.contains(char::is_whitespace))
        .ok_or("Enter a valid Git author email")?;
    if message.trim().is_empty() || message.len() > 8192 || message.contains('\0') {
        return Err("Enter a Git commit message of at most 8192 bytes".into());
    }
    if amend && (merge.is_some() || repository.commit_state()?.is_some()) {
        return Err("Cannot amend during an active Git merge".into());
    }
    check_state(repository, merge)?;
    let mut sandbox = Sandbox::new(repository);
    sandbox.extend_config(&index::safe_config(&sandbox)?);
    sandbox.extend_config(&[
        OsString::from("-c"),
        format!("user.name={name}").into(),
        OsString::from("-c"),
        format!("user.email={email}").into(),
        OsString::from("-c"),
        OsString::from("core.logallrefupdates=true"),
        OsString::from("-c"),
        OsString::from("maintenance.auto=false"),
        OsString::from("-c"),
        OsString::from("gc.auto=0"),
    ]);
    if amend {
        let head = sandbox.git(&["rev-parse", "--verify", "--quiet", "HEAD"], &[], false)?;
        if !head.status.success() {
            return Err("Cannot amend because there is no commit yet".into());
        }
    } else if merge.is_none() {
        let staged =
            sandbox.git(&["diff", "--cached", "--quiet", "--no-ext-diff", "--no-textconv", "--"], &[], false)?;
        match staged.status.code() {
            Some(0) => return Err("There are no staged changes to commit".into()),
            Some(1) => {}
            _ => return Err("Git could not inspect the staged changes".into()),
        }
    }
    check_state(repository, merge)?;
    repository.ensure_logs()?;
    let mut args = vec!["commit", "--file=-", "--no-verify", "--no-post-rewrite", "--no-gpg-sign", "--quiet"];
    if amend {
        args.push("--amend");
    }
    let result = sandbox.git(&args, message.as_bytes(), true)?;
    if !result.status.success() {
        return Err("Git could not commit the staged changes. Refresh and check for conflicts or an index lock.".into());
    }
    Ok(())
}

fn check_state(repository: &Repository, expected: Option<&str>) -> Result<(), String> {
    let actual = repository.commit_state()?;
    match (expected, actual.as_deref()) {
        (None, Some(_)) => Err("Finish the Git merge using Commit Merge in Source Control".into()),
        (Some(expected), Some(actual)) if expected == actual => Ok(()),
        (Some(_), _) => Err("The Git merge changed. Refresh Source Control before committing it".into()),
        (None, None) => Ok(()),
    }
}

fn identity(text: &str, max: usize) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= max && !text.contains(['<', '>']) && !text.contains(char::is_control))
        .then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_and_commit_message_validation_reject_hostile_inputs() {
        assert_eq!(identity("  Ada Lovelace  ", 128), Some("Ada Lovelace"));
        assert!(identity("", 128).is_none());
        assert!(identity("   \t ", 128).is_none());
        assert!(identity("Ada <ada@example.com>", 128).is_none());
        assert!(identity("Ada >", 128).is_none());
        assert!(identity("Ada\nLovelace", 128).is_none());
        assert!(identity("Ada\0Lovelace", 128).is_none());
        assert!(identity("Ada\x07", 128).is_none());
        assert_eq!(identity(&"a".repeat(128), 128).map(str::len), Some(128));
        assert!(identity(&"a".repeat(129), 128).is_none());

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let repo = Repository::discover(dir.path()).unwrap();

        // Name / email / message guards reject before invoking Git.
        assert!(create(&repo, "", "a@b.invalid", "msg", None, false).unwrap_err().contains("author name"));
        assert!(create(&repo, "Bad<Name>", "a@b.invalid", "msg", None, false).unwrap_err().contains("author name"));
        assert!(create(&repo, "Good", "missing-at", "msg", None, false).unwrap_err().contains("author email"));
        assert!(create(&repo, "Good", "bad email@example.invalid", "msg", None, false)
            .unwrap_err()
            .contains("author email"));
        assert!(create(&repo, "Good", "a<b@example.invalid", "msg", None, false).unwrap_err().contains("author email"));
        assert!(create(&repo, "Good", "a@b.invalid", "   \n ", None, false).unwrap_err().contains("commit message"));
        assert!(create(&repo, "Good", "a@b.invalid", "hello\0world", None, false)
            .unwrap_err()
            .contains("commit message"));
        assert!(create(&repo, "Good", "a@b.invalid", &"x".repeat(8193), None, false)
            .unwrap_err()
            .contains("commit message"));
    }
}
