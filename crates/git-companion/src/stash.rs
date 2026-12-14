//! Keep stash reads and tracked-file stash creation inside the Git sandbox.

use super::worktree_paths::require_clear_paths;
use super::{checkout::check_filters, parse_status, safe_text, sandbox::Sandbox, valid_id, RepositoryKey};
use super::{Stash, Stashes, MAX_STATUS};
use app_io::files::GitReflogLock;

mod apply;
mod drop_entry;
mod reflog;
pub(super) use apply::apply;
pub(super) use drop_entry::drop_entry;

pub(super) fn list(sandbox: &Sandbox<'_>, repository: RepositoryKey) -> Result<Stashes, String> {
    let logs = sandbox.repository.stash_directories().ok().map(|(_, logs)| logs);
    let before = logs.as_ref().and_then(|logs| GitReflogLock::read_unlocked(logs, MAX_STATUS).ok());
    let output = sandbox.git(
        &["--no-replace-objects", "stash", "list", "-z", "-n", "100", "--date=iso-strict", "--format=%H%x00%gD%x00%gs"],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not list stashes".into());
    }
    let mut items = Vec::new();
    if !output.stdout.is_empty() {
        let invalid = || "Git returned an invalid stash list".to_owned();
        let data = output.stdout.strip_suffix(&[0]).ok_or_else(invalid)?;
        let fields: Vec<_> = data.split(|byte| *byte == 0).collect();
        let (records, remainder) = fields.as_chunks::<3>();
        if !remainder.is_empty() || records.len() > 100 {
            return Err(invalid());
        }
        for [id, selector, summary] in records {
            let id = std::str::from_utf8(id).ok().filter(|id| valid_id(id)).ok_or_else(invalid)?;
            let date = std::str::from_utf8(selector)
                .ok()
                .and_then(|text| text.strip_prefix("refs/stash@{")?.strip_suffix('}'))
                .filter(|date| !date.is_empty())
                .ok_or_else(invalid)?;
            items.push(Stash {
                id: id.into(),
                date: safe_text(date),
                summary: safe_text(&String::from_utf8_lossy(summary)),
                drop_key: None,
            });
        }
    }
    let stable = before.as_deref().filter(|&before| {
        logs.as_ref()
            .is_some_and(|logs| GitReflogLock::read_unlocked(logs, MAX_STATUS).is_ok_and(|after| after == before))
    });
    if let Some(log) = stable
        .and_then(|bytes| reflog::Reflog::parse(bytes).ok())
        .filter(|log| log.matches(items.iter().map(|item| &item.id)))
    {
        items = items
            .into_iter()
            .enumerate()
            .filter_map(|(index, mut item)| {
                item.drop_key = log.key(index);
                (!log.is_transition(index)).then_some(item)
            })
            .collect();
    }
    Ok(Stashes { repository, worktree_root: sandbox.repository.root.clone(), items })
}

pub(super) fn show(sandbox: &Sandbox<'_>, repository: RepositoryKey, id: &str) -> Result<String, String> {
    require_listed(sandbox, repository, id)?;
    let output = sandbox.git(
        &[
            "--no-replace-objects",
            "stash",
            "show",
            "--patch",
            "--include-untracked",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            id,
        ],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not show this stash".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn require_listed(sandbox: &Sandbox<'_>, repository: RepositoryKey, id: &str) -> Result<(), String> {
    if !valid_id(id) || !list(sandbox, repository)?.items.iter().any(|stash| stash.id == id) {
        return Err("This stash is unavailable. Refresh the stash list.".into());
    }
    Ok(())
}

pub(super) fn create(sandbox: &mut Sandbox<'_>, repository: RepositoryKey, message: &str) -> Result<(), String> {
    let message = message.trim();
    if message.is_empty() || message.len() > 512 || message.chars().any(char::is_control) {
        return Err("Enter a stash message of at most 512 bytes on one line".into());
    }
    if sandbox.repository.commit_state()?.is_some() {
        return Err("Finish the current Git merge before stashing changes".into());
    }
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
        return Err("Git could not inspect the files to stash".into());
    }
    let status = parse_status(&output.stdout, repository, sandbox.repository.root.clone())?;
    let head = status.head.ok_or("Create a commit before stashing changes")?;
    if status.truncated || status.changes.iter().any(|change| change.conflicted) {
        return Err("Stashing requires a complete, conflict-free list of changes".into());
    }
    if status.changes.is_empty() {
        return Err("There are no tracked changes to stash".into());
    }
    let paths: Vec<_> = status.changes.iter().map(|change| change.path.as_slice()).collect();
    require_clear_paths(sandbox, &paths)?;
    let mut input = Vec::new();
    for path in &paths {
        input.extend_from_slice(path);
        input.push(0);
    }
    check_filters(sandbox, &input, None)?;
    check_filters(sandbox, &input, Some(&head))?;

    sandbox.repository.ensure_logs()?;
    sandbox.extend_config(&super::sandbox::os_args(&[
        "-c",
        "user.name=Drin",
        "-c",
        "user.email=drin@localhost",
        "-c",
        "maintenance.auto=false",
        "-c",
        "gc.auto=0",
    ]));
    let commit_message = format!("Drin stash: {message}");
    let snapshot = sandbox.git(&["stash", "create", &commit_message], &[], true)?;
    let id = std::str::from_utf8(&snapshot.stdout)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .filter(|id| valid_id(id) && snapshot.status.success())
        .ok_or("Git could not snapshot the index and tracked changes")?;
    let stored = sandbox.git(&["stash", "store", "-m", message, id], &[], true)?;
    if !stored.status.success() {
        return Err("Git could not save the stash. The working files were not cleared.".into());
    }

    clear_stashed_paths(sandbox, &head, id, &paths, &input).map_err(|error| format!("The stash was saved. {error}"))
}

fn clear_stashed_paths(
    sandbox: &Sandbox<'_>,
    head: &str,
    id: &str,
    paths: &[&[u8]],
    input: &[u8],
) -> Result<(), String> {
    // Restoring explicit paths covers staged deletions too. Verify the snapshots again before cleaning.
    let saved_index = format!("{id}^2");
    let saved_base = format!("{id}^1");
    let base = sandbox.git(&["rev-parse", &saved_base, "HEAD"], &[], false)?;
    let matched = format!("{head}\n{head}\n");
    if !base.status.success()
        || base.stdout != matched.as_bytes()
        || !matches_saved(sandbox, &["--cached", &saved_index])?
        || !matches_saved(sandbox, &[id])?
    {
        return Err("New changes prevented Drin from clearing the working files.".into());
    }
    require_clear_paths(sandbox, paths)?;
    let output = sandbox.write_worktree(
        &[
            "restore",
            "--source",
            head,
            "--staged",
            "--worktree",
            "--no-recurse-submodules",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        input,
    )?;
    if !output.status.success() {
        return Err("Git could not finish clearing the working files.".into());
    }
    Ok(())
}

fn matches_saved(sandbox: &Sandbox<'_>, suffix: &[&str]) -> Result<bool, String> {
    let mut args = vec!["diff", "--quiet", "--no-ext-diff", "--no-textconv", "--ignore-submodules=dirty"];
    args.extend_from_slice(suffix);
    args.push("--");
    Ok(sandbox.git(&args, &[], false)?.status.success())
}
