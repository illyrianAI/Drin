//! Move a reviewed directory next to its original path without replacing any files.

use rustix::{
    fd::OwnedFd,
    fs::{openat2, renameat_with, statat, AtFlags, FileType, Mode, OFlags, RenameFlags, ResolveFlags, CWD},
    io::Errno,
};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

pub struct DirectoryArchive {
    parent: OwnedFd,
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
        let archived = self.path.file_name().ok_or_else(|| io::Error::other("Invalid recovery folder"))?;
        verify(&self.parent, archived, self.identity)?;
        renameat_with(&self.parent, archived, &self.parent, &self.original, RenameFlags::NOREPLACE)?;
        Ok(())
    }
}

/// Archive a reviewed directory by renaming it within its pinned parent.
pub fn archive_directory(path: &Path, identity: (u64, u64)) -> io::Result<DirectoryArchive> {
    let parent = path.parent().filter(|_| path.is_absolute()).ok_or_else(|| io::Error::other("Invalid folder"))?;
    let name = path.file_name().ok_or_else(|| io::Error::other("Invalid folder name"))?;
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let fd = openat2(CWD, parent, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?;
    let base = name.to_str().filter(|value| value.len() <= 220).unwrap_or("worktree");
    for serial in 0..64 {
        let suffix = if serial == 0 { String::new() } else { format!("-{serial}") };
        let archived = format!("{base}.drin-removed{suffix}");
        verify(&fd, name, identity)?;
        match renameat_with(&fd, name, &fd, archived.as_str(), RenameFlags::NOREPLACE) {
            Ok(()) => {
                let recovery = parent.join(&archived);
                if verify(&fd, OsStr::new(&archived), identity).is_err() {
                    return match renameat_with(&fd, archived.as_str(), &fd, name, RenameFlags::NOREPLACE) {
                        Ok(()) => Err(io::Error::other("The selected folder changed during removal")),
                        Err(error) => Err(io::Error::other(format!(
                            "The folder changed and could not be restored: {error}. Files are at {}",
                            recovery.display()
                        ))),
                    };
                }
                return Ok(DirectoryArchive { parent: fd, original: name.into(), path: recovery, identity });
            }
            Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "No available recovery folder name"))
}

fn verify(parent: &OwnedFd, name: &OsStr, identity: (u64, u64)) -> io::Result<()> {
    let stat = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if (stat.st_dev, stat.st_ino) != identity || FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(io::Error::other("The selected folder changed during removal"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn folder_recovery_never_overwrites_an_occupied_name() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("checkout");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("file"), "original").unwrap();
        let info = std::fs::metadata(&path).unwrap();
        let identity = (info.dev(), info.ino());
        assert!(archive_directory(&path, (0, 0)).is_err());
        let first = archive_directory(&path, identity).unwrap();
        first.restore().unwrap();
        assert_eq!(std::fs::read(path.join("file")).unwrap(), b"original");

        let second = archive_directory(&path, identity).unwrap();
        let recovery = second.path().to_owned();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("file"), "new").unwrap();
        assert!(second.restore().is_err());
        assert_eq!(std::fs::read(path.join("file")).unwrap(), b"new");
        assert_eq!(std::fs::read(recovery.join("file")).unwrap(), b"original");
    }
}
