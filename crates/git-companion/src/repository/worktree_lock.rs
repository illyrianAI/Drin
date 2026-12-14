//! Resolve a selected linked worktree to its metadata directory without opening its working files.

use super::{confined, read_pointer, Repository};
use rustix::{
    fd::OwnedFd,
    fs::{openat2, statat, AtFlags, Dir, FileType, Mode, OFlags},
    io::Errno,
};
use std::{os::unix::ffi::OsStrExt, path::Path};

impl Repository {
    pub(crate) fn worktree_lock_entry(&self, location: &Path) -> Result<OwnedFd, String> {
        let linked = self.linked_group()?.ok_or("This Git repository has no linked worktrees")?;
        let failed = |error| format!("Could not open linked Git metadata: {error}");
        let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let entries =
            Dir::new(openat2(&linked, ".", dir_flags, Mode::empty(), confined()).map_err(failed)?).map_err(failed)?;
        let pointer = location.join(".git");
        let mut found = None;
        for (index, entry) in entries.enumerate() {
            if index >= 4098 {
                return Err("The worktree inventory exceeds Drin's review limit".into());
            }
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let Ok(metadata) = openat2(&linked, name, flags, Mode::empty(), confined()) else { continue };
            if read_pointer(&metadata, "gitdir").is_ok_and(|data| data == pointer.as_os_str().as_bytes()) {
                if found.is_some() {
                    return Err("More than one linked Git worktree matches the selected path".into());
                }
                found = Some(metadata);
            }
        }
        let metadata = found.ok_or("The selected linked Git metadata is unavailable")?;
        match statat(&metadata, "locked", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {}
            Err(Errno::NOENT) => {}
            Ok(_) => return Err("The linked Git worktree lock is not a regular file".into()),
            Err(error) => return Err(failed(error)),
        }
        Ok(metadata)
    }
}
