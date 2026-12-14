//! Bounded, lock-protected replacement of a Git stash reflog on Windows and macOS.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_GIT_REFLOG_BYTES: usize = 8 * 1024 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Holds refs/stash.lock followed by logs/refs/stash.lock.
pub struct GitReflogLock {
    logs: PathBuf,
    _log_lock: LockFile,
    _ref_lock: LockFile,
}

struct LockFile {
    path: PathBuf,
    file: Option<File>,
}

impl GitReflogLock {
    /// Acquires conventional Git lockfiles in ref-first order.
    pub fn acquire(refs: &Path, logs: &Path) -> io::Result<Self> {
        let ref_lock = LockFile::create(refs.join("stash.lock"))?;
        let log_lock = LockFile::create(logs.join("stash.lock"))?;
        Ok(Self { logs: logs.to_owned(), _log_lock: log_lock, _ref_lock: ref_lock })
    }

    /// Reads the bounded stash reflog for a review snapshot.
    pub fn read_unlocked(logs: &Path, limit: usize) -> io::Result<Vec<u8>> {
        read_file(&logs.join("stash"), limit)
    }

    /// Reads the reflog while both locks are held.
    pub fn read(&self, limit: usize) -> io::Result<Vec<u8>> {
        read_file(&self.logs.join("stash"), limit)
    }

    /// Reads the loose stash ref protected by the native ref lock.
    pub fn read_tip(&self) -> io::Result<Vec<u8>> {
        let refs = self._ref_lock.path.parent().ok_or_else(|| io::Error::other("Invalid refs directory"))?;
        Self::read_loose_tip(refs)
    }

    /// Reads a loose stash tip when a prepared Git transaction holds the ref lock.
    pub fn read_loose_tip(refs: &Path) -> io::Result<Vec<u8>> {
        read_file(&refs.join("stash"), 65)
    }

    /// Atomically replaces the locked reflog if its bytes still equal `expected`.
    pub fn replace_if_unchanged(&self, expected: &[u8], replacement: &[u8]) -> io::Result<()> {
        if expected.len() > MAX_GIT_REFLOG_BYTES || replacement.len() > MAX_GIT_REFLOG_BYTES {
            return Err(io::Error::other("Git reflog exceeds the review limit"));
        }
        let target = self.logs.join("stash");
        let name = format!(".drin-reflog-{}-{}.tmp", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed));
        let mut temp = TempFile::create(self.logs.join(name))?;
        temp.write_and_sync(replacement)?;
        // Verify before dropping the temp file handle and renaming.
        let current = read_file(&target, expected.len().max(1))?;
        if current.as_slice() != expected {
            return Err(io::Error::other("Git reflog changed during the operation"));
        }
        temp.persist_over(&target)
    }
}

struct TempFile {
    path: PathBuf,
    file: Option<File>,
    persisted: bool,
}

impl TempFile {
    fn create(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).open(&path)?;
        Ok(Self { path, file: Some(file), persisted: false })
    }

    fn write_and_sync(&mut self, data: &[u8]) -> io::Result<()> {
        let file = self.file.as_mut().ok_or_else(|| io::Error::other("Temporary reflog file closed"))?;
        file.write_all(data)?;
        file.sync_all()
    }

    fn persist_over(mut self, target: &Path) -> io::Result<()> {
        // Close handle before renaming (required on Windows).
        drop(self.file.take());
        fs::rename(&self.path, target)?;
        self.persisted = true;
        Ok(())
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.persisted {
            drop(self.file.take());
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl LockFile {
    fn create(path: PathBuf) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).open(&path)?;
        Ok(Self { path, file: Some(file) })
    }
}

impl Drop for LockFile {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

fn read_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::other("Git reflog is not a regular file"));
    }
    let limit = limit.min(MAX_GIT_REFLOG_BYTES);
    if meta.len() > limit as u64 {
        return Err(io::Error::other("Git reflog exceeds the review limit"));
    }
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("Git reflog exceeds the review limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflog_lock_replaces_only_when_unchanged_and_cleans_locks() {
        let dir = tempfile::tempdir().unwrap();
        let refs = dir.path().join("refs");
        let logs = dir.path().join("logs/refs");
        fs::create_dir_all(&refs).unwrap();
        fs::create_dir_all(&logs).unwrap();
        fs::write(refs.join("stash"), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n").unwrap();
        fs::write(logs.join("stash"), b"old-content\n").unwrap();

        let lock = GitReflogLock::acquire(&refs, &logs).unwrap();
        assert!(GitReflogLock::acquire(&refs, &logs).is_err());
        assert_eq!(lock.read(1024).unwrap(), b"old-content\n");
        assert!(lock.replace_if_unchanged(b"wrong\n", b"new\n").is_err());
        lock.replace_if_unchanged(b"old-content\n", b"new-content\n").unwrap();
        drop(lock);

        assert_eq!(fs::read(logs.join("stash")).unwrap(), b"new-content\n");
        assert!(!refs.join("stash.lock").exists());
        assert!(!logs.join("stash.lock").exists());
    }
}
