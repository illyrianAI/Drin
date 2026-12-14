//! Bounded, directory-relative replacement of a Git stash reflog.

use rustix::fs::{fchmod, fstat, fsync, openat, renameat, statat, unlinkat, AtFlags, FileType, Mode, OFlags};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_GIT_REFLOG_BYTES: usize = 8 * 1024 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Holds refs/stash.lock followed by logs/refs/stash.lock.
pub struct GitReflogLock {
    logs: OwnedFd,
    _log_lock: LockFile,
    _ref_lock: LockFile,
}

struct LockFile {
    directory: OwnedFd,
    name: OsString,
    _file: OwnedFd,
    identity: (u64, u64),
}

impl GitReflogLock {
    /// Duplicates safely-opened directories and acquires the conventional Git
    /// locks in ref-first order. No path components are resolved here.
    pub fn acquire(refs: &impl AsFd, logs: &impl AsFd) -> io::Result<Self> {
        let logs = logs.as_fd().try_clone_to_owned()?;
        let ref_lock = LockFile::create(refs.as_fd().try_clone_to_owned()?, "stash.lock")?;
        let log_lock = LockFile::create(logs.try_clone()?, "stash.lock")?;
        Ok(Self { logs, _log_lock: log_lock, _ref_lock: ref_lock })
    }

    /// Reads the bounded stash reflog for a review snapshot.
    pub fn read_unlocked(logs: &impl AsFd, limit: usize) -> io::Result<Vec<u8>> {
        read_file(logs, limit)
    }

    /// Reads the reflog while both locks are held.
    pub fn read(&self, limit: usize) -> io::Result<Vec<u8>> {
        read_file(&self.logs, limit)
    }

    /// Reads the loose stash ref protected by the native ref lock.
    pub fn read_tip(&self) -> io::Result<Vec<u8>> {
        Self::read_loose_tip(&self._ref_lock.directory)
    }

    /// Reads a loose stash tip when a prepared Git transaction holds the ref lock.
    pub fn read_loose_tip(refs: &impl AsFd) -> io::Result<Vec<u8>> {
        read_file(refs, 65)
    }

    /// Atomically replaces the locked reflog if its bytes still equal
    /// `expected`. The same-directory temporary is synced before rename.
    pub fn replace_if_unchanged(&self, expected: &[u8], replacement: &[u8]) -> io::Result<()> {
        if expected.len() > MAX_GIT_REFLOG_BYTES || replacement.len() > MAX_GIT_REFLOG_BYTES {
            return Err(io::Error::other("Git reflog exceeds the review limit"));
        }
        let (target, stat) = open_stash(&self.logs)?;
        let mode = Mode::from_raw_mode(stat.st_mode & 0o777);
        let name = OsString::from(format!(
            ".drin-reflog-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut temp = TempFile::create(&self.logs, name)?;
        temp.file.write_all(replacement)?;
        fchmod(&temp.file, mode)?;
        temp.file.sync_all()?;
        if read_contents(target, stat, expected.len())?.as_slice() != expected {
            return Err(io::Error::other("Git reflog changed during the operation"));
        }
        let current = statat(&self.logs, "stash", AtFlags::SYMLINK_NOFOLLOW)?;
        if (current.st_dev, current.st_ino) != (stat.st_dev, stat.st_ino) {
            return Err(io::Error::other("Git reflog changed during the operation"));
        }
        renameat(&self.logs, &temp.name, &self.logs, "stash")?;
        temp.persisted = true;
        fsync(&self.logs)?;
        Ok(())
    }
}

struct TempFile<'a> {
    directory: &'a OwnedFd,
    name: OsString,
    file: std::fs::File,
    persisted: bool,
}

impl<'a> TempFile<'a> {
    fn create(directory: &'a OwnedFd, name: OsString) -> io::Result<Self> {
        let fd = openat(
            directory,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?;
        Ok(Self { directory, name, file: std::fs::File::from(fd), persisted: false })
    }
}

impl Drop for TempFile<'_> {
    fn drop(&mut self) {
        if !self.persisted {
            let _ = unlinkat(self.directory, &self.name, AtFlags::empty());
        }
    }
}

impl LockFile {
    fn create(directory: OwnedFd, name: &str) -> io::Result<Self> {
        let file = openat(
            &directory,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_raw_mode(0o600),
        )?;
        let stat = fstat(&file)?;
        Ok(Self { directory, name: name.into(), _file: file, identity: (stat.st_dev, stat.st_ino) })
    }
}

impl Drop for LockFile {
    fn drop(&mut self) {
        if statat(&self.directory, &self.name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| (stat.st_dev, stat.st_ino) == self.identity)
        {
            let _ = unlinkat(&self.directory, &self.name, AtFlags::empty());
        }
    }
}

fn read_file(directory: &impl AsFd, limit: usize) -> io::Result<Vec<u8>> {
    let (fd, stat) = open_stash(directory)?;
    read_contents(fd, stat, limit)
}

fn open_stash(directory: &impl AsFd) -> io::Result<(OwnedFd, rustix::fs::Stat)> {
    let fd = openat(
        directory,
        "stash",
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(io::Error::other("Git reflog is not a regular file"));
    }
    Ok((fd, stat))
}

fn read_contents(fd: OwnedFd, stat: rustix::fs::Stat, limit: usize) -> io::Result<Vec<u8>> {
    let limit = limit.min(MAX_GIT_REFLOG_BYTES);
    if stat.st_size < 0 || stat.st_size as usize > limit {
        return Err(io::Error::other("Git reflog exceeds the review limit"));
    }
    let file = std::fs::File::from(fd);
    let mut bytes = Vec::with_capacity(stat.st_size as usize);
    file.take((limit as u64).saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("Git reflog exceeds the review limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn locks_both_git_paths_and_replaces_only_the_reviewed_regular_file() {
        let scratch = tempfile::tempdir().unwrap();
        let refs = scratch.path().join("refs");
        let logs = scratch.path().join("logs");
        std::fs::create_dir(&refs).unwrap();
        std::fs::create_dir(&logs).unwrap();
        std::fs::write(refs.join("stash"), "tip\n").unwrap();
        std::fs::write(logs.join("stash"), "original\n").unwrap();
        std::fs::set_permissions(logs.join("stash"), std::fs::Permissions::from_mode(0o640)).unwrap();
        let ref_dir = std::fs::File::open(&refs).unwrap();
        let log_dir = std::fs::File::open(&logs).unwrap();
        assert!(GitReflogLock::read_unlocked(&log_dir, 3).is_err());
        assert_eq!(GitReflogLock::read_unlocked(&log_dir, 15).unwrap(), b"original\n");

        std::fs::write(logs.join("stash.lock"), "external writer").unwrap();
        assert!(GitReflogLock::acquire(&ref_dir, &log_dir).is_err());
        assert!(!refs.join("stash.lock").exists());
        std::fs::remove_file(logs.join("stash.lock")).unwrap();

        let lock = GitReflogLock::acquire(&ref_dir, &log_dir).unwrap();
        assert!(GitReflogLock::acquire(&ref_dir, &log_dir).is_err());
        assert_eq!(lock.read_tip().unwrap(), b"tip\n");
        assert_eq!(lock.read(15).unwrap(), b"original\n");
        assert!(lock.replace_if_unchanged(b"stale\n", b"edited\n").is_err());
        lock.replace_if_unchanged(b"original\n", b"edited\n").unwrap();
        assert_eq!(std::fs::metadata(logs.join("stash")).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read(logs.join("stash")).unwrap(), b"edited\n");
        assert_eq!(std::fs::read_dir(&logs).unwrap().count(), 2);
        drop(lock);
        assert!(!refs.join("stash.lock").exists() && !logs.join("stash.lock").exists());

        std::fs::remove_file(logs.join("stash")).unwrap();
        symlink(refs.join("stash"), logs.join("stash")).unwrap();
        assert!(GitReflogLock::read_unlocked(&log_dir, 15).is_err());
        let lock = GitReflogLock::acquire(&ref_dir, &log_dir).unwrap();
        assert!(lock.replace_if_unchanged(b"tip\n", b"edited\n").is_err());
        assert_eq!(std::fs::read(refs.join("stash")).unwrap(), b"tip\n");
    }
}
