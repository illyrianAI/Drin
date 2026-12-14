//! Whole-file staging through Git's exact-path index plumbing.

use super::{
    os_str_from_bytes, process::Output, repository::Repository, sandbox::Sandbox, valid_id, valid_path, IndexAction,
};
use std::ffi::{OsStr, OsString};

pub(super) fn change(repository: &Repository, path: &[u8], action: IndexAction) -> Result<(), String> {
    if !valid_path(path) {
        return Err("Invalid Git index path".into());
    }
    let mut sandbox = Sandbox::new(repository);
    let path_arg = os_str_from_bytes(path)?;
    // Only replay configuration values Git can apply without executing code. Repository filters
    // are refused explicitly so an LFS file cannot accidentally be staged as ordinary content.
    sandbox.extend_config(&safe_config(&sandbox)?);
    match action {
        IndexAction::Stage | IndexAction::Resolve { .. } => {
            if let IndexAction::Resolve { expected } = action {
                super::conflict::check_current(&sandbox, &path_arg, &expected)?;
            }
            require_no_filter(&sandbox, path)?;
            success(sandbox.git(
                &[OsStr::new("update-index"), OsStr::new("--add"), OsStr::new("--remove"), OsStr::new("--"), &path_arg],
                &[],
                true,
            )?)?;
        }
        IndexAction::Unstage => {
            let head = sandbox.git(&["rev-parse", "--verify", "--quiet", "HEAD"], &[], false)?;
            let tree = match head.status.code() {
                Some(1) if head.stdout.is_empty() => Vec::new(),
                Some(0) => {
                    success(sandbox.git(
                        &[OsStr::new("ls-tree"), OsStr::new("-z"), OsStr::new("HEAD"), OsStr::new("--"), &path_arg],
                        &[],
                        false,
                    )?)?
                    .stdout
                }
                _ => return Err("Git could not resolve the current commit".into()),
            };
            let input = unstage_record(path, &tree)?;
            success(sandbox.git(&["update-index", "-z", "--index-info"], &input, true)?)?;
        }
    }
    Ok(())
}

pub(super) fn stage_all(repository: &Repository) -> Result<(), String> {
    let mut sandbox = Sandbox::new(repository);
    sandbox.extend_config(&safe_config(&sandbox)?);
    let output = success(sandbox.git(
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        &[],
        false,
    )?)?;
    let key = repository.key()?;
    let status = super::parse_status(&output.stdout, key, repository.root.clone())?;
    let paths: Vec<&[u8]> = status
        .changes
        .iter()
        .filter(|c| !c.conflicted && !c.repository && c.worktree != b'.')
        .map(|c| c.path.as_slice())
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    let mut stdin = Vec::new();
    for path in &paths {
        if !valid_path(path) {
            return Err("Invalid Git index path".into());
        }
        stdin.extend_from_slice(path);
        stdin.push(0);
    }
    let attrs = success(sandbox.git(&["check-attr", "-z", "--stdin", "filter"], &stdin, false)?)?;
    let mut fields = attrs.stdout.split(|b| *b == 0);
    for _ in 0..paths.len() {
        let _path = fields.next();
        let _attr = fields.next();
        let val = fields.next();
        if !matches!(val, Some(b"unspecified" | b"unset")) {
            return Err("Drin cannot stage a file that requires a Git filter".into());
        }
    }
    success(sandbox.git(&["update-index", "--add", "--remove", "-z", "--stdin"], &stdin, true)?)?;
    Ok(())
}

pub(super) fn unstage_all(repository: &Repository) -> Result<(), String> {
    let mut sandbox = Sandbox::new(repository);
    sandbox.extend_config(&safe_config(&sandbox)?);
    let head = sandbox.git(&["rev-parse", "--verify", "--quiet", "HEAD"], &[], false)?;
    match head.status.code() {
        Some(1) if head.stdout.is_empty() => {
            success(sandbox.git(&["read-tree", "--empty"], &[], true)?)?;
        }
        Some(0) => {
            success(sandbox.git(&["read-tree", "--reset", "HEAD"], &[], true)?)?;
        }
        _ => return Err("Git could not resolve the current commit".into()),
    }
    Ok(())
}

pub(super) fn discard_file(repository: &Repository, path: &str) -> Result<(), String> {
    if !valid_path(path.as_bytes()) || path.contains('\\') {
        return Err("Invalid Git review path".into());
    }
    let mut sandbox = Sandbox::new(repository);
    sandbox.extend_config(&safe_config(&sandbox)?);
    let tracked = sandbox.git(&["ls-files", "--error-unmatch", "--", path], &[], false)?;
    if tracked.status.success() {
        require_no_filter(&sandbox, path.as_bytes())?;
        let output = sandbox.write_worktree(&["checkout", "--", path], &[])?;
        if !output.status.success() {
            return Err("Git could not discard changes for this file.".into());
        }
        return Ok(());
    }
    let status = sandbox.git(&["status", "--porcelain=v2", "-z", "--untracked-files=all", "--", path], &[], false)?;
    let expected = format!("? {path}\0");
    if !status.status.success() || status.stdout != expected.as_bytes() {
        return Err("Only tracked or untracked files in this worktree can be discarded.".into());
    }
    let output = sandbox.write_worktree(&["clean", "-f", "--", path], &[])?;
    if !output.status.success() {
        return Err("Git could not remove the untracked file.".into());
    }
    Ok(())
}

pub(super) fn require_no_filter(sandbox: &Sandbox<'_>, path: &[u8]) -> Result<(), String> {
    if !valid_path(path) {
        return Err("Invalid Git index path".into());
    }
    let path_arg = os_str_from_bytes(path)?;
    let attributes = success(sandbox.git(
        &[OsStr::new("check-attr"), OsStr::new("-z"), OsStr::new("filter"), OsStr::new("--"), &path_arg],
        &[],
        false,
    )?)?;
    if matches!(attributes.stdout.split(|b| *b == 0).nth(2), Some(b"unspecified" | b"unset")) {
        Ok(())
    } else {
        Err("Drin cannot stage a file that requires a Git filter".into())
    }
}

fn unstage_record(path: &[u8], tree: &[u8]) -> Result<Vec<u8>, String> {
    let bad = || "Git returned an unsupported tree entry".to_owned();
    let mut input = b"0 0000000000000000000000000000000000000000\t".to_vec();
    input.extend_from_slice(path);
    input.push(0);
    if tree.is_empty() {
        return Ok(input);
    }
    let tree = tree.strip_suffix(&[0]).filter(|data| !data.contains(&0)).ok_or_else(bad)?;
    let tab = tree.iter().position(|b| *b == b'\t').ok_or_else(bad)?;
    let meta = std::str::from_utf8(tree.get(..tab).ok_or_else(bad)?).map_err(|_| bad())?;
    let mut fields = meta.split(' ');
    let mode =
        fields.next().filter(|mode| matches!(*mode, "100644" | "100755" | "120000" | "160000")).ok_or_else(bad)?;
    let _kind = fields.next().filter(|kind| matches!(*kind, "blob" | "commit")).ok_or_else(bad)?;
    let id = fields.next().filter(|id| valid_id(id) && id.len() == 40).ok_or_else(bad)?;
    if fields.next().is_some() || tree.get(tab + 1..) != Some(path) {
        return Err(bad());
    }
    input.extend_from_slice(mode.as_bytes());
    input.push(b' ');
    input.extend_from_slice(id.as_bytes());
    input.push(b'\t');
    input.extend_from_slice(path);
    input.push(0);
    Ok(input)
}

pub(super) fn safe_config(sandbox: &Sandbox<'_>) -> Result<Vec<OsString>, String> {
    // Fast path: parse bounded `.git/config` directly in-process when it uses standard INI syntax,
    // avoiding a `git config --list` subprocess spawn on every status/diff/stage operation.
    if let Some(text) = sandbox.repository.read_shared_config(256 * 1024) {
        if let Some(entries) = parse_simple_git_config(&text) {
            return filter_safe_config(entries.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }
    }
    let file = sandbox.repository.shared_config_path();
    let output = success(sandbox.git(
        &[
            OsStr::new("config"),
            OsStr::new("--no-includes"),
            OsStr::new("--null"),
            OsStr::new("--file"),
            &file,
            OsStr::new("--list"),
        ],
        &[],
        false,
    )?)?;
    let data = std::str::from_utf8(&output.stdout).map_err(|_| "Cannot parse Git repository configuration")?;
    filter_safe_config(data.split_terminator('\0').map(|entry| entry.split_once('\n').unwrap_or((entry, "true"))))
}

fn filter_safe_config<'a>(entries: impl Iterator<Item = (&'a str, &'a str)>) -> Result<Vec<OsString>, String> {
    let mut args = Vec::new();
    for (key, value) in entries {
        let allowed =
            matches!(key, "core.filemode" | "core.ignorecase" | "core.symlinks" | "core.autocrlf" | "core.safecrlf")
                && matches!(
                    value.to_ascii_lowercase().as_str(),
                    "true" | "false" | "yes" | "no" | "on" | "off" | "0" | "1" | "input" | "warn"
                )
                || key == "core.eol" && matches!(value, "native" | "lf" | "crlf");
        if allowed {
            args.extend(["-c".into(), format!("{key}={value}").into()]);
        } else if key.starts_with("include")
            || key.starts_with("extensions.")
            || matches!(
                key,
                "core.attributesfile" | "core.worktree" | "core.sparsecheckout" | "core.sparsecheckoutcone"
            )
            || key == "core.repositoryformatversion" && value != "0"
        {
            return Err("This repository configuration requires Git features outside Drin's staging sandbox".into());
        }
    }
    Ok(args)
}

/// Bounded in-process parser for simple `.git/config` files (`<= 256 KiB`).
/// Returns `None` if the file contains complex syntax (quoted values, escapes, line continuations,
/// or deprecated dotted section names) so the caller falls back to `git config --no-includes --null --list`.
fn parse_simple_git_config(text: &str) -> Option<Vec<(String, String)>> {
    let mut section = String::new();
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        // Any escape, quote in value, or line continuation falls back to `git config`.
        if line.ends_with('\\') {
            return None;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let close = rest.find(']')?;
            if !rest[close + 1..].trim().is_empty() && !rest[close + 1..].trim_start().starts_with(['#', ';']) {
                return None;
            }
            let header = rest[..close].trim();
            if header.contains('\\') {
                return None;
            }
            section.clear();
            if let Some(q) = header.find('"') {
                let sec = header[..q].trim().to_ascii_lowercase();
                let sub = header[q + 1..].strip_suffix('"')?;
                if sub.contains('"') {
                    return None;
                }
                section.push_str(&sec);
                section.push('.');
                section.push_str(sub);
            } else {
                if header.contains('.') {
                    return None;
                }
                section.push_str(&header.to_ascii_lowercase());
            }
            continue;
        }
        if section.is_empty() {
            return None;
        }
        // Strip unquoted trailing comments; fall back if quotes or escapes appear.
        if line.contains('"') || line.contains('\\') {
            return None;
        }
        let body = line.split(['#', ';']).next().unwrap_or(line).trim();
        if body.is_empty() {
            continue;
        }
        let (k, v) = match body.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (body, "true"),
        };
        if k.is_empty() {
            return None;
        }
        let full_key = format!("{section}.{}", k.to_ascii_lowercase());
        out.push((full_key, v.to_owned()));
    }
    Some(out)
}

fn success(output: Output) -> Result<Output, String> {
    if output.status.success() {
        Ok(output)
    } else {
        Err("Git could not update the index. Refresh and check whether another Git process has locked it.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};

    fn init_repo(name: &str) -> (PathBuf, Repository) {
        let dir = std::env::temp_dir().join(format!("drin-git-index-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let st = Command::new("git").args(args).current_dir(&dir).status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "initial\n\nbody line"]);
        let repo = Repository::discover(&dir).unwrap();
        (dir, repo)
    }

    #[test]
    fn stage_all_unstage_all_and_discard_file_work_safely() {
        let (dir, repo) = init_repo("ops");
        // Reject traversal / backslash paths before touching anything.
        assert!(discard_file(&repo, "../outside").is_err());
        assert!(discard_file(&repo, r"sub\file.txt").is_err());
        assert!(discard_file(&repo, ".git/HEAD").is_err());

        // Modify tracked file and create untracked file.
        fs::write(dir.join("a.txt"), "changed\n").unwrap();
        fs::write(dir.join("new.txt"), "untracked\n").unwrap();

        // Stage all & unstage all.
        stage_all(&repo).unwrap();
        let diff = Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(&dir).output().unwrap();
        let staged = String::from_utf8_lossy(&diff.stdout);
        assert!(staged.contains("a.txt") && staged.contains("new.txt"), "staged={staged}");

        unstage_all(&repo).unwrap();
        let diff = Command::new("git").args(["diff", "--cached", "--name-only"]).current_dir(&dir).output().unwrap();
        assert!(diff.stdout.is_empty(), "expected clean index after unstage_all");

        // Discard tracked modification.
        discard_file(&repo, "a.txt").unwrap();
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "hello\n");

        // Discard untracked file.
        discard_file(&repo, "new.txt").unwrap();
        assert!(!dir.join("new.txt").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
