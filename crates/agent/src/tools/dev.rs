//! Read-only Git inspection tools backed by Drin's first-party `git-companion`.

use super::editor::truncate_utf8;
use git_companion::{DiffKind, Operation, Request, Response};
use std::path::Path;

const MAX_GIT_OUTPUT_BYTES: usize = 32 * 1024;

pub fn git_status(workspace_root: Option<&Path>) -> Result<String, String> {
    let root = workspace_root.ok_or("No workspace folder is currently open")?;
    let req = Request { root: root.to_path_buf(), repository: None, operation: Operation::Status };
    match git_companion::native::handle(req)? {
        Response::Status(st) => {
            let mut out = format!("Branch: {}", st.branch);
            if let Some(head) = &st.head {
                out.push_str(&format!(" ({head})"));
            }
            if st.ahead > 0 || st.behind > 0 {
                out.push_str(&format!(" [ahead {}, behind {}]", st.ahead, st.behind));
            }
            out.push('\n');
            if st.changes.is_empty() {
                out.push_str("Working tree clean.\n");
            } else {
                for ch in &st.changes {
                    let path = String::from_utf8_lossy(&ch.path);
                    let idx = char::from(ch.index);
                    let wt = char::from(ch.worktree);
                    out.push_str(&format!("  {idx}{wt} {path}\n"));
                }
            }
            Ok(truncate_utf8(&out, MAX_GIT_OUTPUT_BYTES))
        }
        Response::Error(err) => Err(err),
        _ => Err("Unexpected Git status response".into()),
    }
}

pub fn git_diff(workspace_root: Option<&Path>, rel_path: Option<&str>, staged: bool) -> Result<String, String> {
    let root = workspace_root.ok_or("No workspace folder is currently open")?;
    let status_req = Request { root: root.to_path_buf(), repository: None, operation: Operation::Status };
    let status = match git_companion::native::handle(status_req)? {
        Response::Status(st) => st,
        Response::Error(err) => return Err(err),
        _ => return Err("Unexpected Git status response".into()),
    };

    let explicit = rel_path.map(str::trim).filter(|s| !s.is_empty());
    let targets: Vec<(Vec<u8>, DiffKind)> = if let Some(path) = explicit {
        let kind = if staged { DiffKind::Staged } else { DiffKind::Unstaged };
        vec![(path.replace('\\', "/").into_bytes(), kind)]
    } else {
        status
            .changes
            .iter()
            .take(12)
            .map(|c| {
                let kind = if staged {
                    DiffKind::Staged
                } else if c.untracked {
                    DiffKind::Untracked
                } else {
                    DiffKind::Unstaged
                };
                (c.path.clone(), kind)
            })
            .collect()
    };

    if targets.is_empty() {
        return Ok("No Git changes to diff.".into());
    }

    let mut out = String::new();
    for (path_bytes, kind) in targets {
        let req = Request {
            root: root.to_path_buf(),
            repository: Some(status.repository.clone()),
            operation: Operation::Diff { path: path_bytes.clone(), kind },
        };
        match git_companion::native::handle(req) {
            Ok(Response::Diff(text)) => {
                if !text.trim().is_empty() {
                    out.push_str(&text);
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            Ok(Response::Error(err)) if explicit.is_some() => return Err(err),
            Err(err) if explicit.is_some() => return Err(err),
            _ => {}
        }
        if out.len() >= MAX_GIT_OUTPUT_BYTES {
            break;
        }
    }
    if out.is_empty() {
        Ok("No diff output for the requested scope.".into())
    } else {
        Ok(truncate_utf8(&out, MAX_GIT_OUTPUT_BYTES))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn git_status_and_diff_handle_missing_workspace_non_repo_and_traversal() {
        assert!(git_status(None).unwrap_err().contains("No workspace"));
        assert!(git_diff(None, None, false).unwrap_err().contains("No workspace"));

        let non_repo = tempfile::tempdir().unwrap();
        assert!(git_status(Some(non_repo.path())).is_err());
        assert!(git_diff(Some(non_repo.path()), None, false).is_err());

        // Real repo check (skip cleanly if git binary is absent on host).
        if !Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "--initial-branch=main"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "init"]);
        std::fs::write(root.join("a.txt"), "two\n").unwrap();

        let status = git_status(Some(root)).unwrap();
        assert!(status.contains("Branch: main") && status.contains("a.txt"), "{status}");

        let diff = git_diff(Some(root), Some("a.txt"), false).unwrap();
        assert!(diff.contains("+two"), "{diff}");

        // Traversal rel_path must return an explicit error, not be silently swallowed.
        assert!(git_diff(Some(root), Some("../outside.txt"), false).is_err());
        assert!(git_diff(Some(root), Some("a/../../outside.txt"), false).is_err());
        assert!(git_diff(Some(root), Some(".git/config"), false).is_err());
    }
}
