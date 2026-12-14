//! Portable directory archiving for Windows and macOS without overwriting existing paths.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

pub struct DirectoryArchive {
    parent: PathBuf,
    original: OsString,
    path: PathBuf,
    identity: (u64, u64),
}

impl DirectoryArchive {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Restore the directory while the original name is still free.
    pub fn restore(self) -> io::Result<()> {
        verify(&self.path, self.identity)?;
        let destination = self.parent.join(&self.original);
        if fs::symlink_metadata(&destination).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "The original folder name is already occupied"));
        }
        fs::rename(&self.path, &destination)?;
        Ok(())
    }
}

/// Deterministic directory identity used to guard Git worktree operations.
pub fn directory_identity(path: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(io::Error::other("The selected path is not a directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let canonical = fs::canonicalize(path)?;
        Ok(fnv1a_128(canonical.as_os_str().to_string_lossy().as_bytes()))
    }
}

/// Archive a reviewed directory by renaming it next to its original path.
pub fn archive_directory(path: &Path, identity: (u64, u64)) -> io::Result<DirectoryArchive> {
    let parent = path.parent().filter(|_| path.is_absolute()).ok_or_else(|| io::Error::other("Invalid folder"))?;
    let name = path.file_name().ok_or_else(|| io::Error::other("Invalid folder name"))?;
    let base = name.to_str().filter(|value| value.len() <= 220).unwrap_or("worktree");
    for serial in 0..64 {
        let suffix = if serial == 0 { String::new() } else { format!("-{serial}") };
        let archived = format!("{base}.drin-removed{suffix}");
        let recovery = parent.join(&archived);
        if fs::symlink_metadata(&recovery).is_ok() {
            continue;
        }
        verify(path, identity)?;
        match fs::rename(path, &recovery) {
            Ok(()) => {
                let archive_identity = directory_identity(&recovery)?;
                return Ok(DirectoryArchive {
                    parent: parent.to_owned(),
                    original: name.into(),
                    path: recovery,
                    identity: archive_identity,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "No available recovery folder name"))
}

fn verify(path: &Path, expected: (u64, u64)) -> io::Result<()> {
    let actual = directory_identity(path)?;
    if actual != expected {
        return Err(io::Error::other("The selected folder changed during removal"));
    }
    Ok(())
}

#[cfg(windows)]
fn fnv1a_128(bytes: &[u8]) -> (u64, u64) {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for &byte in bytes {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    ((hash >> 64) as u64, hash as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_recovery_never_overwrites_an_occupied_name() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("checkout");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("file"), "original").unwrap();
        let identity = directory_identity(&path).unwrap();
        assert!(archive_directory(&path, (0, 0)).is_err());

        let first = archive_directory(&path, identity).unwrap();
        first.restore().unwrap();
        assert_eq!(fs::read(path.join("file")).unwrap(), b"original");

        let second = archive_directory(&path, identity).unwrap();
        let recovery = second.path().to_owned();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("file"), "new").unwrap();
        assert!(second.restore().is_err());
        assert_eq!(fs::read(path.join("file")).unwrap(), b"new");
        assert_eq!(fs::read(recovery.join("file")).unwrap(), b"original");
    }
}
