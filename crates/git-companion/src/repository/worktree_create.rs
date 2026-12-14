//! Open only the approved destination and the existing repository metadata.

use super::{bind, Repository};
use rustix::{
    fd::OwnedFd,
    fs::{openat2, statat, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, CWD},
};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(crate) struct WorktreeDestination {
    pub location: PathBuf,
    pub common_path: PathBuf,
    directory: OwnedFd,
}

impl Repository {
    pub(crate) fn worktree_destination(&self, location: &Path) -> Result<WorktreeDestination, String> {
        if !location.is_absolute() {
            return Err("Select an absolute folder for the new Git worktree".into());
        }
        let primary = self.primary_worktree.as_ref().ok_or("Git worktree creation requires a primary checkout")?;
        let common_path = primary.join(".git");
        let location =
            location.canonicalize().map_err(|error| format!("Could not open the worktree folder: {error}"))?;
        if overlaps(&common_path, &location)
            || [&common_path, &location].iter().any(|path| {
                !path.as_os_str().as_bytes().iter().all(|byte| !matches!(byte, b'\r' | b'\n'))
                    || crate::sandbox::protected_path(path)
            })
        {
            return Err("The worktree folder or repository conflicts with a protected sandbox path".into());
        }

        let shared = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        let config = statat(shared, "config", AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|error| format!("Could not verify the Git configuration mount: {error}"))?;
        if FileType::from_raw_mode(config.st_mode) != FileType::RegularFile {
            return Err("The repository Git configuration must be a regular file".into());
        }
        self.linked_group()?;

        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let directory = openat2(CWD, &location, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)
            .map_err(|error| format!("Could not open the worktree folder safely: {error}"))?;
        let entries =
            Dir::read_from(&directory).map_err(|error| format!("Could not inspect the worktree folder: {error}"))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("Could not inspect the worktree folder: {error}"))?;
            if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                return Err("Select an empty folder for the new Git worktree".into());
            }
        }
        Ok(WorktreeDestination { location, common_path, directory })
    }

    pub(crate) fn mount_worktree_destination(
        &self,
        args: &mut Vec<OsString>,
        destination: &WorktreeDestination,
    ) -> Result<(), String> {
        let shared = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        bind(args, &self.worktree, OsStr::new("/workspace"), false)?;
        bind(args, shared, destination.common_path.as_os_str(), true)?;
        bind(args, &destination.directory, destination.location.as_os_str(), true)
    }
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}
