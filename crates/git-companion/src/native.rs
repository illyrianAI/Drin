//! Native Git request dispatch. All Git execution is delegated to the companion and sandbox.

use super::sandbox::{check_tools, os_args, Sandbox, TIMEOUT};
use super::{checkout, commit, index, merge, references, repository::Repository, stash, worktrees};
use super::{
    os_str_from_bytes, os_str_to_git_bytes, parse_blame_line, parse_history, parse_status, process, valid_id,
    valid_path, DiffKind, Operation, Request, Response, MAX_RESPONSE,
};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Host authorization & companion-mode hook implemented by the editor's extension runtime.
pub trait GitProvider {
    fn verify(&self) -> Result<(), String>;
    fn is_builtin(&self) -> bool;
    fn is_active(&self) -> bool;
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Called on a worker. The package is independently verified before launching the companion.
pub fn request(provider: &impl GitProvider, request: &Request) -> Result<Response, String> {
    provider.verify()?;
    let input = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    if input.len() > super::MAX_REQUEST {
        return Err("Git request exceeds the review limit".into());
    }
    let lease = if request.operation.writes() {
        let key = request.repository.as_ref().ok_or("Refresh the Git repository before changing it")?;
        Some(WriteLease::acquire(key.common_dir)?)
    } else {
        None
    };

    // On Windows, `apply_rlimits` is a Unix no-op and there is no bwrap sandbox on the middleman;
    // dispatching built-in Git requests directly in-process avoids spawning `drin.exe --drin-internal-git`
    // (and Windows Defender AV scanning) before spawning `git.exe`, while preserving all verification,
    // size-limit, WriteLease, and active-provider checks.
    #[cfg(windows)]
    if provider.is_builtin() {
        let owned: Request = serde_json::from_slice(&input).map_err(|e| e.to_string())?;
        let response = handle(owned)?;
        drop(lease);
        if !provider.is_active() {
            return Err("Git source control was disabled".into());
        }
        return match response {
            Response::Error(error) => Err(error),
            response => Ok(response),
        };
    }

    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let (companion, args) = if provider.is_builtin() {
        (executable, vec![super::COMPANION_ARG.into()])
    } else {
        let name = format!("drin-git{}", std::env::consts::EXE_SUFFIX);
        (executable.with_file_name(name), Vec::new())
    };
    let timeout = if lease.is_some() { Duration::from_secs(60) } else { TIMEOUT * 2 + Duration::from_secs(2) };
    let env = process::companion_env();
    let output =
        process::run_with_env(&companion, &args, &env, process::default_working_dir(), &input, MAX_RESPONSE, timeout)?;
    if !output.status.success() {
        return Err("The Git companion stopped before returning a result".into());
    }
    if !provider.is_active() {
        return Err("Git source control was disabled".into());
    }
    match serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid Git companion response: {e}"))? {
        Response::Error(error) => Err(error),
        response => Ok(response),
    }
}

type DirectoryId = (u64, u64);
static WRITING: LazyLock<Mutex<HashSet<DirectoryId>>> = LazyLock::new(Mutex::default);

struct WriteLease(DirectoryId);

impl WriteLease {
    fn acquire(directory: DirectoryId) -> Result<Self, String> {
        if !lock(&WRITING).insert(directory) {
            return Err("Another Drin window is updating this Git repository".into());
        }
        Ok(Self(directory))
    }
}

impl Drop for WriteLease {
    fn drop(&mut self) {
        lock(&WRITING).remove(&self.0);
    }
}

/// Companion entry point for the supported local operations.
pub fn handle(request: Request) -> Result<Response, String> {
    let repository = Repository::discover(&request.root)?;
    let key = repository.key()?;
    let detected = request.repository.as_ref();
    if detected.is_some_and(|detected| detected != &key) || request.operation.writes() && detected.is_none() {
        return Err("The Git repository changed. Refresh before retrying.".into());
    }
    check_tools()?;
    let mut sandbox = Sandbox::new(&repository);
    match request.operation {
        Operation::Index { path, action } => {
            index::change(&repository, &path, action)?;
            Ok(Response::IndexUpdated)
        }
        Operation::IndexFile { file, action } => {
            let file = repository.relative_file(&file)?;
            let bytes = os_str_to_git_bytes(&file)?;
            index::change(&repository, &bytes, action)?;
            Ok(Response::IndexUpdated)
        }
        Operation::StageAll => {
            index::stage_all(&repository)?;
            Ok(Response::IndexUpdated)
        }
        Operation::UnstageAll => {
            index::unstage_all(&repository)?;
            Ok(Response::IndexUpdated)
        }
        Operation::DiscardFile(path) => {
            index::discard_file(&repository, &path)?;
            Ok(Response::IndexUpdated)
        }
        Operation::Commit { name, email, message, amend, stage_all } => {
            if stage_all {
                index::stage_all(&repository)?;
            }
            commit::create(&repository, &name, &email, &message, None, amend)?;
            Ok(Response::Committed)
        }
        Operation::CommitMerge { name, email, message, expected } => {
            commit::create(&repository, &name, &email, &message, Some(&expected), false)?;
            Ok(Response::Committed)
        }
        Operation::Status => {
            let output = sandbox.git(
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
            )?;
            let mut status = parse_status(&read_output(output)?, key, repository.root.clone())?;
            status.merge = repository.merge_fingerprint()?;
            Ok(Response::Status(status))
        }
        Operation::History => history(&sandbox, None).map(Response::History),
        Operation::FileHistory { file } => {
            let file = repository.relative_file(&file)?;
            history(&sandbox, Some(&file)).map(Response::FileHistory)
        }
        Operation::Blame { file } => {
            let file = repository.relative_file(&file)?;
            let args = [OsStr::new("blame"), OsStr::new("--date=short"), OsStr::new("--root"), OsStr::new("--"), &file];
            let output = sandbox.git(&args, &[], false)?;
            if !output.status.success() {
                return Err("Git could not annotate this file. Check that it is tracked and exists on disk.".into());
            }
            Ok(Response::Diff(String::from_utf8_lossy(&output.stdout).into_owned()))
        }
        Operation::BlameLine { file, line } => {
            if line == 0 {
                return Ok(Response::BlameLine(None));
            }
            let file = repository.relative_file(&file)?;
            let range = OsString::from(format!("{line},{line}"));
            let args = [
                OsStr::new("blame"),
                OsStr::new("--porcelain"),
                OsStr::new("-L"),
                &range,
                OsStr::new("--root"),
                OsStr::new("--"),
                &file,
            ];
            let output = sandbox.git(&args, &[], false)?;
            if !output.status.success() {
                return Ok(Response::BlameLine(None));
            }
            Ok(Response::BlameLine(parse_blame_line(&output.stdout)))
        }
        Operation::HeadBlob { file } => {
            let file = repository.relative_file(&file)?;
            let mut spec = OsString::from("HEAD:");
            spec.push(&file);
            let args = [OsStr::new("cat-file"), OsStr::new("blob"), &spec];
            let output = sandbox.git(&args, &[], false)?;
            if !output.status.success() || output.stdout.len() > 256 * 1024 || output.stdout.contains(&0) {
                return Ok(Response::HeadBlob(None));
            }
            Ok(Response::HeadBlob(String::from_utf8(output.stdout).ok()))
        }
        Operation::HeadMessage => {
            let output = sandbox.git(&["log", "-1", "--format=%B", "HEAD", "--"], &[], false)?;
            if !output.status.success() || output.stdout.contains(&0) {
                return Ok(Response::HeadMessage(None));
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let trimmed = text.trim_end_matches(['\r', '\n']);
            let msg = if trimmed.is_empty() {
                None
            } else {
                let mut end = trimmed.len().min(8192);
                while !trimmed.is_char_boundary(end) {
                    end -= 1;
                }
                Some(trimmed[..end].to_owned())
            };
            Ok(Response::HeadMessage(msg))
        }
        Operation::Worktrees => {
            let items = worktrees::list(&sandbox)?;
            Ok(Response::Worktrees(super::Worktrees { repository: key, items }))
        }
        Operation::CreateWorktree { location, branch, id } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            super::worktree_create::create(&sandbox, &location, &branch, &id)?;
            let items = worktrees::list(&sandbox)?;
            Ok(Response::Worktrees(super::Worktrees { repository: key, items }))
        }
        Operation::RemoveWorktree { location, expected } => {
            let archive = super::worktree_remove::remove(&sandbox, &location, &expected)?;
            let items = worktrees::list(&sandbox)
                .map_err(|error| format!("Worktree removed. Files are at {}. {error}", archive.display()))?;
            Ok(Response::WorktreeRemoved { inventory: super::Worktrees { repository: key, items }, archive })
        }
        Operation::SetWorktreeLock { location, locked } => {
            let items = worktrees::set_lock(&sandbox, &location, locked)?;
            Ok(Response::Worktrees(super::Worktrees { repository: key, items }))
        }
        Operation::Stashes => stash::list(&sandbox, key).map(Response::Stashes),
        Operation::ShowStash { id } => stash::show(&sandbox, key, &id).map(Response::Diff),
        Operation::ApplyStash { id } => apply_stash(&mut sandbox, key, &id, true),
        Operation::ApplyStashWorkingTree { id } => apply_stash(&mut sandbox, key, &id, false),
        Operation::DropStash { id, selection } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            stash::drop_entry(&sandbox, &id, &selection)?;
            Ok(Response::StashDropped)
        }
        Operation::CreateStash { message } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            stash::create(&mut sandbox, key, &message)?;
            Ok(Response::StashCreated)
        }
        Operation::References => references::list(&sandbox, key).map(Response::References),
        Operation::Remotes => super::remotes::list(&sandbox).map(Response::Remotes),
        Operation::CreateReference { kind, name, target } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            references::create(&sandbox, kind, &name, &target)?;
            Ok(Response::ReferenceCreated)
        }
        Operation::DeleteReference { kind, name, expected } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            references::delete(&sandbox, kind, &name, &expected)?;
            Ok(Response::ReferenceDeleted)
        }
        Operation::SwitchBranch { branch, target } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            checkout::switch(&sandbox, &branch, &target)?;
            Ok(Response::BranchSwitched)
        }
        Operation::StartMerge { id } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            merge::start(&mut sandbox, &id).map(Response::MergeStarted)
        }
        Operation::ShowCommit { id } => {
            if !valid_id(&id) {
                return Err("Invalid Git commit identity".into());
            }
            let output = sandbox.git(
                &["show", "--no-ext-diff", "--no-textconv", "--no-color", "--format=fuller", &id, "--"],
                &[],
                false,
            )?;
            Ok(Response::Diff(String::from_utf8_lossy(&read_output(output)?).into_owned()))
        }
        Operation::CommitFiles { id } => {
            if !valid_id(&id) {
                return Err("Invalid Git commit identity".into());
            }
            let output = sandbox.git(
                &["diff-tree", "--no-commit-id", "--name-status", "-r", "--root", "-M", "-z", &id],
                &[],
                false,
            )?;
            let files = super::parse::parse_commit_files(&read_output(output)?)?;
            Ok(Response::CommitFiles { id, files })
        }
        Operation::CommitFileDiff { id, path } => {
            if !valid_id(&id) {
                return Err("Invalid Git commit identity".into());
            }
            if !valid_path(&path) {
                return Err("Invalid Git review path".into());
            }
            let mut args = os_args(&[
                "show",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--format=",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                &id,
                "--",
            ]);
            args.push(os_str_from_bytes(&path)?);
            let output = sandbox.git(&args, &[], false)?;
            Ok(Response::Diff(String::from_utf8_lossy(&read_output(output)?).into_owned()))
        }
        Operation::Diff { path, kind } => {
            // A configuration that prevents writing can still be inspected.
            if let Ok(config) = index::safe_config(&sandbox) {
                sandbox.extend_config(&config);
            }
            let bytes = file_diff(&sandbox, &path, kind)?;
            Ok(Response::Diff(String::from_utf8_lossy(&bytes).into_owned()))
        }
        Operation::ApplyPartial { path, kind, digest, selection } => {
            sandbox.extend_config(&index::safe_config(&sandbox)?);
            if kind != DiffKind::Staged {
                index::require_no_filter(&sandbox, &path)?;
            }
            let bytes = file_diff(&sandbox, &path, kind)?;
            if crate::sha256::hex(&bytes) != digest {
                return Err("The Git diff changed. Open the current diff before staging selected changes.".into());
            }
            let patch = std::str::from_utf8(&bytes)
                .ok()
                .and_then(|patch| super::selection::selected_patch(patch, selection, kind == DiffKind::Staged))
                .ok_or("Git cannot apply this partial selection")?;
            let output = sandbox.git(&["apply", "--cached", "--whitespace=nowarn", "-"], patch.as_bytes(), true)?;
            if !output.status.success() {
                return Err("Git could not apply the selection to the index. Refresh and try again.".into());
            }
            Ok(Response::IndexUpdated)
        }
    }
}

fn history(sandbox: &Sandbox<'_>, file: Option<&OsStr>) -> Result<Vec<super::Commit>, String> {
    let mut args =
        os_args(&["log", "--all", "--date-order", "-n", "100", "-z", "--format=%H%x00%P%x00%an%x00%as%x00%s%x00%D"]);
    if let Some(file) = file {
        args.extend(os_args(&["--follow", "--"]));
        args.push(file.to_owned());
    }
    let output = sandbox.git(&args, &[], false)?;
    parse_history(&read_output(output)?)
}

fn file_diff(sandbox: &Sandbox<'_>, path: &[u8], kind: DiffKind) -> Result<Vec<u8>, String> {
    if !valid_path(path) {
        return Err("Invalid Git review path".into());
    }
    let mut args = os_args(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    match kind {
        DiffKind::Staged => args.extend(os_args(&["--cached", "--ignore-submodules=all", "--"])),
        DiffKind::Unstaged => args.extend(os_args(&["--ignore-submodules=all", "--"])),
        DiffKind::Untracked => args.extend(os_args(&["--no-index", "--", "/dev/null"])),
    }
    args.push(os_str_from_bytes(path)?);
    let output = sandbox.git(&args, &[], false)?;
    if kind == DiffKind::Untracked && output.status.code() == Some(1) {
        Ok(output.stdout)
    } else {
        read_output(output)
    }
}

fn apply_stash(
    sandbox: &mut Sandbox<'_>,
    key: super::RepositoryKey,
    id: &str,
    restore_index: bool,
) -> Result<Response, String> {
    sandbox.extend_config(&index::safe_config(sandbox)?);
    let conflicted = stash::apply(sandbox, key, id, restore_index)?;
    Ok(Response::StashApplied { conflicted })
}

fn read_output(output: process::Output) -> Result<Vec<u8>, String> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err("Git could not read this repository inside the sandbox".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_share_a_lease_through_the_common_repository() {
        let lease = WriteLease::acquire((1, 2)).unwrap();
        assert!(WriteLease::acquire((1, 2)).is_err());
        assert!(WriteLease::acquire((1, 3)).is_ok());
        drop(lease);
        assert!(WriteLease::acquire((1, 2)).is_ok());
    }
}
