//! Keep the selected stash reachable until an exact reflog rewrite succeeds.

use super::reflog::{stale, Reflog, TRANSITION};
use crate::{sandbox::Sandbox, valid_id, StashDropKey, MAX_STATUS};
use app_io::files::GitReflogLock;

pub(crate) fn drop_entry(sandbox: &Sandbox<'_>, id: &str, selection: &StashDropKey) -> Result<(), String> {
    if !valid_id(id) || selection.newest_index >= 100 {
        return Err("Select an entry from the current stash list.".into());
    }
    if selection.newest_index == 0 {
        return drop_tip(sandbox, id, selection);
    }

    let locked = lock(sandbox)?;
    let bytes = locked.read(MAX_STATUS).map_err(io_error)?;
    let log = Reflog::parse(&bytes)?;
    let tip = locked.read_tip().map_err(io_error)?;
    let tip = tip.strip_suffix(b"\n").ok_or_else(stale)?;

    // A native crash can append the transition before publishing the ref. Roll
    // back only that marker, then retry the explicit drop against a fresh CAS.
    if Some(tip) != log.tip() {
        let original = log.before_uncommitted_transition(id, selection, tip).ok_or_else(stale)?;
        let selection = Reflog::parse(original)?.key(0).ok_or_else(stale)?;
        locked.replace_if_unchanged(&bytes, original).map_err(io_error)?;
        drop(locked);
        return drop_tip(sandbox, id, &selection);
    }
    rewrite(&locked, &bytes, &log, id, selection, tip)
}

fn drop_tip(sandbox: &Sandbox<'_>, id: &str, selection: &StashDropKey) -> Result<(), String> {
    let (_, logs) = sandbox.repository.stash_directories()?;
    let reviewed = GitReflogLock::read_unlocked(&logs, MAX_STATUS).map_err(io_error)?;
    let log = Reflog::parse(&reviewed)?;
    let previous = log.previous_tip(id, selection)?;
    if previous.is_some() && reviewed.len() > MAX_STATUS - 512 {
        return Err("The Git stash reflog is too large for a tip transition.".into());
    }
    let marker = format!("{TRANSITION}{}", selection.digest);
    sandbox.change_stash_ref(id, previous.map(|previous| (previous, marker.as_str())), || {
        let (refs, logs) = sandbox.repository.stash_directories()?;
        let actual = GitReflogLock::read_unlocked(&logs, MAX_STATUS).map_err(io_error)?;
        let tip = GitReflogLock::read_loose_tip(&refs).map_err(io_error)?;
        if actual != reviewed || tip.strip_suffix(b"\n") != Some(id.as_bytes()) {
            return Err(stale());
        }
        Ok(())
    })?;

    if previous.is_none() {
        return Ok(());
    }
    finish_transition(sandbox, id, &reviewed).map_err(|error| {
        format!(
            "Git advanced the stash tip. Refresh Stashes and retry the original entry to finish dropping it. {error}"
        )
    })
}

fn finish_transition(sandbox: &Sandbox<'_>, id: &str, reviewed: &[u8]) -> Result<(), String> {
    let locked = lock(sandbox)?;
    let bytes = locked.read(MAX_STATUS).map_err(io_error)?;
    if !bytes.starts_with(reviewed) {
        return Err(stale());
    }
    let log = Reflog::parse(&bytes)?;
    let selection = log.selection_after_transition(id, reviewed.len())?;
    let tip = locked.read_tip().map_err(io_error)?;
    let tip = tip.strip_suffix(b"\n").filter(|tip| Some(*tip) == log.tip()).ok_or_else(stale)?;
    rewrite(&locked, &bytes, &log, id, &selection, tip)
}

fn rewrite(
    locked: &GitReflogLock,
    bytes: &[u8],
    log: &Reflog<'_>,
    id: &str,
    selection: &StashDropKey,
    tip: &[u8],
) -> Result<(), String> {
    let replacement = log.without_entry(id, selection)?;
    if Reflog::parse(&replacement)?.tip() != Some(tip) {
        return Err(stale());
    }
    locked.replace_if_unchanged(bytes, &replacement).map_err(io_error)
}

fn lock(sandbox: &Sandbox<'_>) -> Result<GitReflogLock, String> {
    let (refs, logs) = sandbox.repository.stash_directories()?;
    GitReflogLock::acquire(&refs, &logs).map_err(io_error)
}

fn io_error(error: std::io::Error) -> String {
    format!("Could not safely update the Git stash reflog: {error}")
}
