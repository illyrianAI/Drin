//! Per-turn checkpoints for one-click "Revert Turn" across both open tabs and closed workspace files.

use crate::error::AgentError;
use app_io::{files, FileStamp, IoError};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(crate) const MAX_CHECKPOINT_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RETAINED_CHECKPOINTS: usize = 10;
const MAX_CHECKPOINT_BYTES: usize = 64 * 1024 * 1024;

/// Sent with a guarded edit so the actual tab can be checked before mutation.
/// A second edit to an already captured tab never consumes another snapshot.
pub struct SnapshotBudget {
    pub(crate) approved: Option<ApprovedTarget>,
    remaining: usize,
    captured: BTreeMap<u64, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ApprovedTarget {
    Tab { id: u64, revision: u64, caret: usize, selection: Option<std::ops::Range<usize>> },
    Disk { path: PathBuf, stamp: Option<FileStamp> },
}

impl SnapshotBudget {
    pub fn check_approval(
        &self,
        id: u64,
        revision: u64,
        caret: usize,
        selection: Option<std::ops::Range<usize>>,
    ) -> Result<(), String> {
        if self.approved.as_ref().is_some_and(|a| *a != ApprovedTarget::Tab { id, revision, caret, selection }) {
            return Err("The approved tab or selection changed. Request approval again.".into());
        }
        Ok(())
    }

    pub fn check(&self, tab_id: u64, revision: u64, bytes: usize) -> Result<(), String> {
        if let Some(expected) = self.captured.get(&tab_id) {
            return if *expected == revision {
                Ok(())
            } else {
                Err("The tab changed since the last edit. Start a new turn.".into())
            };
        }
        if bytes > self.remaining {
            return Err("Turn checkpoint full. Start another turn before editing this tab.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSnapshot {
    before: Option<Vec<u8>>,
    expected: Option<FileStamp>,
}

/// The preview and the eventual checkpoint must observe a regular file through the same reader.
pub(crate) fn read_snapshot(path: &Path, limit: u64) -> Result<Option<(Vec<u8>, FileStamp)>, String> {
    match files::read_nofollow_with(path, limit, |r, len| {
        let mut bytes = Vec::with_capacity(len as usize + 1);
        r.read_to_end(&mut bytes)?;
        Ok(bytes)
    }) {
        Ok(snapshot) => Ok(Some(snapshot)),
        Err(IoError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

// The preview resolves symlinks before obtaining approval. Never follow a
// redirect introduced later, even to create an otherwise missing parent.
fn ensure_parent(path: &Path) -> Result<(), String> {
    let parent = path.parent().ok_or("Missing destination directory")?;
    let mut missing = Vec::new();
    for dir in parent.ancestors() {
        match std::fs::symlink_metadata(dir) {
            Ok(meta) if meta.is_dir() && files::canonicalize_clean(dir).ok().as_deref() == Some(dir) => {
                for next in missing.into_iter().rev() {
                    std::fs::create_dir(next).map_err(|e| e.to_string())?;
                    if files::canonicalize_clean(next).ok().as_deref() != Some(next) {
                        return Err("Destination changed while creating directories.".into());
                    }
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push(dir),
            _ => break,
        }
    }
    Err("Destination directory changed. Request approval again.".into())
}

fn verify_destination(path: &Path, expected: Option<FileStamp>) -> Result<(), String> {
    let changed = || format!("{} changed outside this turn. Review the file before continuing.", path.display());
    let parent = path.parent().ok_or_else(changed)?;
    if files::canonicalize_clean(parent).ok().as_deref() != Some(parent) {
        return Err(changed());
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && FileStamp::from_metadata(&meta) == expected => Ok(()),
        Err(e) if expected.is_none() && e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(changed()),
    }
}

/// Publish only against the version we read. A deleted file is restored
/// owner-only because its original permissions may have been restrictive.
fn publish(path: &Path, expected: Option<FileStamp>, bytes: Option<&[u8]>) -> Result<Option<FileStamp>, String> {
    verify_destination(path, expected)?;
    let Some(bytes) = bytes else {
        if expected.is_some() {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        }
        return Ok(None);
    };
    let result = if expected.is_some() {
        files::write_atomic_checked_with(path, expected, |w| w.write_all(bytes))
    } else {
        files::write_no_replace_with(path, |w| w.write_all(bytes))
    };
    result.map_err(|e| e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSnapshot {
    pub tab_id: u64,
    pub revision: u64,
    pub before_text: editor_core::Buffer,
    pub created_during_turn: bool,
}

/// All filesystem and open-tab mutations recorded during one agent turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCheckpoint {
    pub id: u64,
    files: BTreeMap<PathBuf, FileSnapshot>,
    pub tabs: BTreeMap<u64, TabSnapshot>,
}

impl TurnCheckpoint {
    pub fn new(id: u64) -> Self {
        Self { id, files: BTreeMap::new(), tabs: BTreeMap::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.tabs.is_empty()
    }

    fn bytes(&self) -> usize {
        let files = self.files.values().filter_map(|snap| snap.before.as_ref().map(Vec::len));
        files.chain(self.tabs.values().map(|t| t.before_text.len())).fold(0, usize::saturating_add)
    }

    pub(crate) fn budget(&self) -> SnapshotBudget {
        SnapshotBudget {
            approved: None,
            remaining: MAX_CHECKPOINT_BYTES.saturating_sub(self.bytes()),
            captured: self.tabs.iter().map(|(&id, snap)| (id, snap.revision)).collect(),
        }
    }

    /// Take the snapshot from the exact bytes used by the edit. Publish it
    /// to the ledger only after the corresponding write or delete succeeds.
    pub(crate) fn change_file<T>(
        &mut self,
        path: &Path,
        approval: Option<&ApprovedTarget>,
        change: impl FnOnce(Option<&[u8]>) -> Result<(Option<Vec<u8>>, T), String>,
    ) -> Result<T, String> {
        let previous = self.files.get(path);
        let limit = if previous.is_some() {
            MAX_CHECKPOINT_FILE_BYTES
        } else {
            MAX_CHECKPOINT_FILE_BYTES.min(MAX_CHECKPOINT_BYTES.saturating_sub(self.bytes()) as u64)
        };
        let (original, stamp) = read_snapshot(path, limit)?.unzip();
        if let Some(approved) = approval {
            if !matches!(approved,ApprovedTarget::Disk{path:target,stamp:expected} if target==path && *expected==stamp)
            {
                return Err("The file changed after preview. Request approval again.".into());
            }
        }
        if previous.is_some_and(|snap| snap.expected != stamp) {
            return Err("The file changed since the previous edit. Review it before continuing.".into());
        }
        let (next, output) = change(original.as_deref())?;
        if next == original {
            return Ok(output);
        }
        if stamp.is_none() {
            ensure_parent(path)?;
        }
        let expected = publish(path, stamp, next.as_deref())?;
        self.files
            .entry(path.to_owned())
            .and_modify(|snap| snap.expected = expected)
            .or_insert(FileSnapshot { before: original, expected });
        Ok(output)
    }

    pub fn disk_paths(&self) -> impl Iterator<Item = &Path> {
        self.files.keys().map(PathBuf::as_path)
    }

    /// Captures the pre-turn contents of an open tab the first time it is edited during this turn.
    pub(crate) fn record_tab_before_change(&mut self, tab_id: u64, revision: u64, before_text: editor_core::Buffer) {
        self.tabs.entry(tab_id).and_modify(|snap| snap.revision = revision).or_insert(TabSnapshot {
            tab_id,
            revision,
            before_text,
            created_during_turn: false,
        });
    }

    /// Records a new untitled tab created during this turn so revert can close or clear it.
    pub fn record_tab_created(&mut self, tab_id: u64, revision: u64) {
        self.tabs.entry(tab_id).or_insert(TabSnapshot {
            tab_id,
            revision,
            before_text: editor_core::Buffer::new(),
            created_during_turn: true,
        });
    }

    pub fn summary(&self) -> String {
        let f = self.files.len();
        let t = self.tabs.len();
        match (f, t) {
            (0, 0) => "No changes".into(),
            (f, 0) => format!("{f} file(s) modified"),
            (0, t) => format!("{t} open tab(s) modified"),
            (f, t) => format!("{f} file(s) and {t} open tab(s) modified"),
        }
    }

    /// Check all destinations before the first mutation. Keep only pending
    /// files if a later disk error interrupts the restore.
    pub fn revert_disk_files(&mut self) -> Result<usize, AgentError> {
        for (path, snap) in &self.files {
            verify_destination(path, snap.expected).map_err(AgentError::Storage)?;
        }
        let count = self.files.len();
        while let Some((path, snap)) = self.files.first_key_value() {
            publish(path, snap.expected, snap.before.as_deref()).map_err(AgentError::Storage)?;
            self.files.pop_first();
        }
        Ok(count)
    }
}

/// Bounded in-memory ring of recent turn checkpoints (cleared on panel hide / thread switch).
#[derive(Debug, Default)]
pub struct CheckpointLedger {
    entries: Vec<TurnCheckpoint>,
}

impl CheckpointLedger {
    pub fn push(&mut self, checkpoint: TurnCheckpoint) {
        if checkpoint.is_empty() {
            return;
        }
        self.entries.retain(|c| c.id != checkpoint.id);
        self.entries.push(checkpoint);
        self.trim(MAX_CHECKPOINT_BYTES);
    }

    fn trim(&mut self, limit: usize) {
        let mut remaining = limit;
        let mut keep = 0;
        for entry in self.entries.iter().rev().take(MAX_RETAINED_CHECKPOINTS) {
            let Some(rest) = remaining.checked_sub(entry.bytes()) else { break };
            remaining = rest;
            keep += 1;
        }
        self.entries.drain(..self.entries.len() - keep);
    }

    pub fn take(&mut self, checkpoint_id: u64) -> Option<TurnCheckpoint> {
        let pos = self.entries.iter().position(|c| c.id == checkpoint_id)?;
        Some(self.entries.remove(pos))
    }

    pub fn contains(&self, checkpoint_id: u64) -> bool {
        self.entries.iter().any(|c| c.id == checkpoint_id)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_is_bound_to_the_previewed_tab_revision_and_selection() {
        let mut budget = TurnCheckpoint::new(1).budget();
        budget.approved = Some(ApprovedTarget::Tab { id: 1, revision: 7, caret: 4, selection: Some(0..4) });
        assert!(budget.check_approval(1, 7, 4, Some(0..4)).is_ok());
        assert!(budget.check_approval(1, 7, 4, None).is_err());
        assert!(budget.check_approval(2, 7, 4, Some(0..4)).is_err());
        assert!(budget.check_approval(1, 8, 4, Some(0..4)).is_err());
    }

    #[test]
    fn snapshot_budget_charges_once_and_evicts_the_oldest() {
        let mut turn = TurnCheckpoint::new(1);
        let text = editor_core::Buffer::from_text("hello");
        turn.record_tab_before_change(1, 1, text.clone());
        assert_eq!(turn.budget().remaining, MAX_CHECKPOINT_BYTES - 5);
        assert!(turn.budget().check(1, 1, usize::MAX).is_ok());
        assert!(turn.budget().check(1, 2, 4).is_err());
        assert!(turn.budget().check(2, 1, MAX_CHECKPOINT_BYTES).is_err());
        let mut next = TurnCheckpoint::new(2);
        next.record_tab_before_change(2, 1, text);
        let mut ledger = CheckpointLedger::default();
        ledger.push(turn);
        ledger.push(next);
        ledger.trim(9);
        assert!(!ledger.contains(1));
        assert!(ledger.contains(2));
    }

    #[cfg(unix)]
    #[test]
    fn changed_parent_cannot_create_directories_before_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = files::canonicalize_clean(dir.path()).unwrap();
        let target = root.join("parent/new/file.txt");
        let mut turn = TurnCheckpoint::new(1);
        let approved = ApprovedTarget::Disk { path: target.clone(), stamp: None };
        std::os::unix::fs::symlink(outside.path(), root.join("parent")).unwrap();
        assert!(turn.change_file(&target, Some(&approved), |_| Ok((Some(b"wrong".to_vec()), ()))).is_err());
        assert!(!outside.path().join("new").exists());
        assert!(turn.is_empty());
    }

    #[test]
    fn reverts_modified_created_and_deleted_files_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("notes.txt");
        let doomed = dir.path().join("old.txt");
        let created = dir.path().join("new.txt");
        std::fs::write(&existing, b"original content").unwrap();
        std::fs::write(&doomed, b"keep me safe").unwrap();

        let mut ckpt = TurnCheckpoint::new(7);
        replace(&mut ckpt, &existing, Some(b"mutated 1")).unwrap();
        replace(&mut ckpt, &existing, Some(b"mutated 2")).unwrap();
        replace(&mut ckpt, &doomed, None).unwrap();
        replace(&mut ckpt, &created, Some(b"brand new")).unwrap();
        assert_eq!(ckpt.revert_disk_files().unwrap(), 3);
        assert_eq!(std::fs::read(&existing).unwrap(), b"original content");
        assert_eq!(std::fs::read(&doomed).unwrap(), b"keep me safe");
        assert!(!created.exists());
    }

    fn replace(ckpt: &mut TurnCheckpoint, path: &Path, bytes: Option<&[u8]>) -> Result<(), String> {
        let path = files::canonicalize_clean(path.parent().unwrap()).unwrap().join(path.file_name().unwrap());
        ckpt.change_file(&path, None, |_| Ok((bytes.map(<[u8]>::to_vec), ())))
    }

    #[test]
    fn failed_edits_and_stale_reverts_never_destroy_newer_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let mut ckpt = TurnCheckpoint::new(7);
        assert!(ckpt.change_file::<()>(&a, None, |_| Err("cancelled".into())).is_err());
        assert!(ckpt.is_empty());
        replace(&mut ckpt, &a, Some(b"from agent")).unwrap();
        replace(&mut ckpt, &b, Some(b"from agent")).unwrap();
        std::fs::write(&b, "new user text").unwrap();
        assert!(replace(&mut ckpt, &b, None).is_err());
        assert!(ckpt.revert_disk_files().is_err());
        assert_eq!(std::fs::read(&a).unwrap(), b"from agent");
        assert_eq!(std::fs::read(&b).unwrap(), b"new user text");
        assert_eq!(ckpt.disk_paths().count(), 2);
    }

    #[test]
    fn ledger_eviction_empty_skip_duplicate_replace_take_clear_and_4mib_cap() {
        let dir = tempfile::tempdir().unwrap();

        // summary() across all 4 combinations + record_tab_created.
        let mut c = TurnCheckpoint::new(1);
        assert_eq!(c.summary(), "No changes");
        c.record_tab_created(10, 1);
        assert!(c.tabs[&10].created_during_turn);
        assert_eq!(c.summary(), "1 open tab(s) modified");
        let f = dir.path().join("f.txt");
        std::fs::write(&f, "hi").unwrap();
        replace(&mut c, &f, Some(b"new")).unwrap();
        assert_eq!(c.summary(), "1 file(s) and 1 open tab(s) modified");

        let mut file_only = TurnCheckpoint::new(2);
        replace(&mut file_only, &f, Some(b"newer")).unwrap();
        assert_eq!(file_only.summary(), "1 file(s) modified");

        // MAX_CHECKPOINT_FILE_BYTES (4 MiB) rejection.
        let huge = dir.path().join("huge.bin");
        std::fs::write(&huge, vec![b'z'; MAX_CHECKPOINT_FILE_BYTES as usize + 1]).unwrap();
        let mut huge_ckpt = TurnCheckpoint::new(3);
        assert!(replace(&mut huge_ckpt, &huge, Some(b"new")).is_err());

        // CheckpointLedger ignores empty checkpoints.
        let mut ledger = CheckpointLedger::default();
        ledger.push(TurnCheckpoint::new(100));
        assert!(!ledger.contains(100));

        // Duplicate id replacement.
        let mut dup1 = TurnCheckpoint::new(5);
        dup1.record_tab_before_change(1, 1, editor_core::Buffer::from_text("v1"));
        let mut dup2 = TurnCheckpoint::new(5);
        dup2.record_tab_before_change(1, 1, editor_core::Buffer::from_text("v2"));
        ledger.push(dup1);
        ledger.push(dup2);
        let taken = ledger.take(5).unwrap();
        assert_eq!(taken.tabs[&1].before_text, editor_core::Buffer::from_text("v2"));
        assert!(!ledger.contains(5));

        // 10-entry eviction ring: push 12 non-empty checkpoints -> 1 & 2 evicted, 3..=12 retained.
        for id in 1..=12u64 {
            let mut ck = TurnCheckpoint::new(id);
            ck.record_tab_created(id, 1);
            ledger.push(ck);
        }
        assert!(!ledger.contains(1));
        assert!(!ledger.contains(2));
        for id in 3..=12u64 {
            assert!(ledger.contains(id), "expected checkpoint {id} retained");
        }
        assert!(ledger.take(7).is_some());
        assert!(!ledger.contains(7));
        ledger.clear();
        assert!(!ledger.contains(12));
    }
}
