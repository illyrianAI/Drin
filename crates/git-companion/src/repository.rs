//! Bind only the selected worktree and its Git metadata into the Linux sandbox.

use super::RepositoryKey;
use rustix::{
    fd::{AsRawFd, OwnedFd},
    fs::{fstat, mkdirat, openat2, statat, AtFlags, Dir, Mode, OFlags, ResolveFlags, CWD},
    io::{fcntl_setfd, Errno, FdFlags},
};
use std::{
    ffi::{OsStr, OsString},
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

mod worktree_create;
mod worktree_lock;
pub(super) use worktree_create::WorktreeDestination;

pub(super) struct Repository {
    worktree: OwnedFd,
    pub(super) root: PathBuf,
    pub(super) primary_worktree: Option<PathBuf>,
    git_dir: OwnedFd,
    common_dir: Option<OwnedFd>,
    linked_name: Option<OsString>,
}

impl Repository {
    pub(super) fn discover(start: &Path) -> Result<Self, String> {
        if !start.is_absolute() {
            return Err("Git needs an absolute workspace folder".into());
        }
        let start = start.canonicalize().map_err(|e| format!("Cannot open the Git workspace: {e}"))?;
        if !start.is_dir() {
            return Err("Git needs a workspace folder".into());
        }
        for root in start.ancestors().take(64).filter(|root| root.parent().is_some()) {
            match std::fs::symlink_metadata(root.join(".git")) {
                Ok(metadata) if metadata.is_dir() || metadata.is_file() => return Self::open(root, metadata.is_dir()),
                Ok(_) => return Err("The Git metadata is neither a directory nor a worktree reference".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Cannot inspect the Git workspace: {e}")),
            }
        }
        Err("No Git repository found for this workspace".into())
    }

    fn open(root: &Path, main: bool) -> Result<Self, String> {
        let refuses = |e| format!("Cannot bind the Git workspace safely: {e}");
        let directory = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let worktree = openat2(CWD, root, directory, Mode::empty(), ResolveFlags::NO_SYMLINKS).map_err(refuses)?;
        if main {
            let git_dir = openat2(&worktree, ".git", directory, Mode::empty(), confined()).map_err(refuses)?;
            return Ok(Self {
                worktree,
                root: root.into(),
                primary_worktree: Some(root.into()),
                git_dir,
                common_dir: None,
                linked_name: None,
            });
        }
        let target = read_pointer(&worktree, ".git")?;
        let path =
            Path::new(target.strip_prefix(b"gitdir: ").map(OsStr::from_bytes).ok_or("Invalid Git worktree reference")?);
        let target = root.join(path).canonicalize().map_err(|e| format!("Cannot open linked Git metadata: {e}"))?;
        let folder = target
            .parent()
            .filter(|parent| parent.file_name() == Some(OsStr::new("worktrees")))
            .ok_or("Unsupported linked Git metadata layout")?;
        let shared = folder.parent().filter(|dir| dir.parent().is_some()).ok_or("Invalid Git common directory")?;
        let common_dir = openat2(CWD, shared, directory, Mode::empty(), ResolveFlags::NO_SYMLINKS).map_err(refuses)?;
        let relative = target.strip_prefix(shared).map_err(|e| e.to_string())?;
        let git_dir = openat2(&common_dir, relative, directory, Mode::empty(), confined()).map_err(refuses)?;
        let common = PathBuf::from(OsStr::from_bytes(&read_pointer(&git_dir, "commondir")?));
        if common != Path::new("../..") {
            return Err("Unsupported Git common directory reference".into());
        }
        let backlink = PathBuf::from(OsStr::from_bytes(&read_pointer(&git_dir, "gitdir")?));
        if backlink != root.join(".git") {
            return Err("Linked Git metadata points to a different worktree".into());
        }
        let primary_worktree =
            (shared.file_name() == Some(OsStr::new(".git"))).then(|| shared.parent().map(Path::to_owned)).flatten();
        let linked_name = target.file_name().ok_or("Linked worktree has no metadata directory name")?.to_owned();
        Ok(Self {
            worktree,
            root: root.into(),
            primary_worktree,
            git_dir,
            common_dir: Some(common_dir),
            linked_name: Some(linked_name),
        })
    }

    pub(super) fn relative_file(&self, file: &Path) -> Result<OsString, String> {
        let outside = || "The active file is outside this Git worktree".to_owned();
        if !file.is_absolute() {
            return Err(outside());
        }
        let name = file.file_name().ok_or_else(outside)?;
        // Resolve parent aliases without dereferencing a tracked file symlink.
        let parent = file
            .parent()
            .ok_or_else(outside)?
            .canonicalize()
            .map_err(|e| format!("Could not open the file's directory: {e}"))?;
        let path = parent.strip_prefix(&self.root).map_err(|_| outside())?.join(name);
        if !super::valid_path(path.as_os_str().as_bytes()) {
            return Err(outside());
        }
        Ok(path.into_os_string())
    }

    pub(super) fn git_mount(&self) -> &'static str {
        if self.common_dir.is_some() {
            "/common/worktrees/drin"
        } else {
            "/metadata"
        }
    }

    pub(super) fn primary_head(&self) -> Result<Vec<u8>, String> {
        let directory = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        let mut head = read_pointer(directory, "HEAD")?;
        head.push(b'\n');
        Ok(head)
    }

    pub(super) fn shared_mount(&self) -> &'static str {
        if self.common_dir.is_some() {
            "/shared"
        } else {
            "/metadata"
        }
    }

    pub(super) fn shared_config_path(&self) -> OsString {
        format!("{}/config", self.shared_mount()).into()
    }

    /// Reads the repository's `config` file directly from the pinned directory descriptor
    /// (`NOFOLLOW`, regular file only, bounded to `limit` bytes) without spawning `bwrap + git`.
    pub(super) fn read_shared_config(&self, limit: usize) -> Option<String> {
        let directory = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        let fd = openat2(
            directory,
            "config",
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .ok()?;
        let stat = fstat(&fd).ok()?;
        if (stat.st_mode & rustix::fs::FileType::RegularFile.as_raw_mode()) == 0
            || u64::try_from(stat.st_size).ok()? > limit as u64
        {
            return None;
        }
        let mut bytes = Vec::with_capacity(usize::try_from(stat.st_size).unwrap_or(0));
        std::fs::File::from(fd).take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() > limit {
            return None;
        }
        String::from_utf8(bytes).ok()
    }

    pub(super) fn key(&self) -> Result<RepositoryKey, String> {
        let identity = |fd: &OwnedFd| {
            fstat(fd)
                .map(|stat| (stat.st_dev, stat.st_ino))
                .map_err(|e| format!("Could not identify Git directory: {e}"))
        };
        Ok(RepositoryKey {
            worktree: identity(&self.worktree)?,
            git_dir: identity(&self.git_dir)?,
            common_dir: identity(self.common_dir.as_ref().unwrap_or(&self.git_dir))?,
        })
    }

    pub(super) fn commit_state(&self) -> Result<Option<String>, String> {
        for marker in ["CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-apply", "rebase-merge", "sequencer"] {
            match statat(&self.git_dir, marker, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => {
                    return Err("Finish the Git rebase, revert, or cherry-pick before creating a commit here".into())
                }
                Err(Errno::NOENT) => {}
                Err(error) => return Err(format!("Could not check Git operation state: {error}")),
            }
        }
        self.merge_fingerprint()
    }

    pub(super) fn merge_fingerprint(&self) -> Result<Option<String>, String> {
        let Some(mut bytes) = read_metadata(&self.git_dir, "MERGE_HEAD")? else { return Ok(None) };
        let text = std::str::from_utf8(&bytes).map_err(|_| "Git merge metadata contains invalid commit IDs")?;
        let mut parents = text.lines().peekable();
        if parents.peek().is_none() || parents.any(|id| !super::valid_id(id)) {
            return Err("Git merge metadata contains invalid commit IDs".into());
        }
        bytes.push(0);
        bytes.extend_from_slice(&read_pointer(&self.git_dir, "HEAD")?);
        Ok(Some(crate::sha256::hex(&bytes)))
    }

    pub(super) fn ensure_branch_delete_ready(&self) -> Result<(), String> {
        let common = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        let inspect = |error| format!("Could not inspect Git branch usage: {error}");
        match openat2(common, "info/grafts", OFlags::PATH | OFlags::CLOEXEC, Mode::empty(), confined()) {
            Err(Errno::NOENT) => {}
            Ok(_) => return Err("Git history grafts prevent Drin from checking whether a branch is merged".into()),
            Err(error) => return Err(inspect(error)),
        }
        check_branch_markers(common)?;
        let Some(linked) = self.linked_group()? else { return Ok(()) };
        let read_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let entries = openat2(&linked, ".", read_flags, Mode::empty(), confined()).map_err(inspect)?;
        let directory = Dir::new(entries).map_err(inspect)?;
        for (index, entry) in directory.enumerate() {
            if index >= 4098 {
                return Err("The worktree inventory exceeds Drin's review limit".into());
            }
            let entry = entry.map_err(inspect)?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let worktree = openat2(&linked, name, flags, Mode::empty(), confined()).map_err(inspect)?;
            check_branch_markers(&worktree)?;
        }
        Ok(())
    }

    pub(super) fn ensure_logs(&self) -> Result<(), String> {
        let directory = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        match mkdirat(directory, "logs", Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(format!("Could not create the Git reflog directory: {error}")),
        }
        openat2(directory, "logs", OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), confined())
            .map_err(|error| format!("Could not open the Git reflog directory safely: {error}"))?;
        Ok(())
    }

    pub(super) fn stash_directories(&self) -> Result<(OwnedFd, OwnedFd), String> {
        let common = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        let open = |directory| {
            openat2(common, directory, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty(), confined())
                .map_err(|error| format!("Could not safely open the Git stash metadata directory: {error}"))
        };
        Ok((open("refs")?, open("logs/refs")?))
    }

    pub(super) fn checkout_metadata(&self) -> OsString {
        self.linked_name.as_ref().map_or_else(
            || OsString::from("/metadata"),
            |name| Path::new("/common/worktrees").join(name).into_os_string(),
        )
    }

    pub(super) fn linked_group(&self) -> Result<Option<OwnedFd>, String> {
        let root = self.common_dir.as_ref().unwrap_or(&self.git_dir);
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        match openat2(root, "worktrees", flags, Mode::empty(), confined()) {
            Ok(fd) => Ok(Some(fd)),
            Err(Errno::NOENT) if self.linked_name.is_none() => Ok(None),
            Err(error) => Err(format!("Could not safely open linked worktree metadata: {error}")),
        }
    }

    /// Descriptors are inherited only by the companion's sandbox launcher.
    pub(super) fn mount_args(
        &self,
        args: &mut Vec<OsString>,
        metadata: &OsStr,
        metadata_write: bool,
        checkout: bool,
        linked_group: Option<&OwnedFd>,
    ) -> Result<(), String> {
        bind(args, &self.worktree, OsStr::new("/workspace"), checkout)?;
        if let Some(fd) = &self.common_dir {
            bind(args, fd, OsStr::new("/shared"), metadata_write)?;
        }
        if let Some(fd) = linked_group {
            bind(args, fd, OsStr::new("/common/worktrees"), false)?;
        }
        bind(args, &self.git_dir, metadata, metadata_write)
    }
}

pub(super) fn dir_identity(fd: &OwnedFd) -> Result<(u64, u64), String> {
    fstat(fd).map(|stat| (stat.st_dev, stat.st_ino)).map_err(|e| format!("Could not identify Git directory: {e}"))
}

pub(super) fn bind(args: &mut Vec<OsString>, fd: &OwnedFd, mount: &OsStr, writable: bool) -> Result<(), String> {
    fcntl_setfd(fd, FdFlags::empty()).map_err(|e| format!("Cannot pass Git directory to sandbox: {e}"))?;
    let flag = if writable { "--bind-fd" } else { "--ro-bind-fd" };
    args.extend([flag.into(), fd.as_raw_fd().to_string().into(), mount.to_owned()]);
    Ok(())
}

fn check_branch_markers(metadata: &OwnedFd) -> Result<(), String> {
    for marker in ["rebase-apply", "rebase-merge", "BISECT_START", "sequencer"] {
        match statat(metadata, marker, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => {}
            Ok(_) => {
                return Err("Finish the Git rebase, bisect, or sequencer operation before deleting a branch".into())
            }
            Err(error) => return Err(format!("Could not check Git branch usage: {error}")),
        }
    }
    Ok(())
}

fn confined() -> ResolveFlags {
    ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV
}

fn read_metadata(dir: &OwnedFd, name: &str) -> Result<Option<Vec<u8>>, String> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = match openat2(dir, name, flags, Mode::empty(), confined()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(format!("Cannot read Git metadata: {error}")),
    };
    let file: std::fs::File = fd.into();
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("Git metadata pointer is not a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).map_err(|e| format!("Cannot read Git pointer: {e}"))?;
    if bytes.len() > 4096 {
        return Err("Git metadata pointer is too long".into());
    }
    Ok(Some(bytes))
}

fn read_pointer(dir: &OwnedFd, name: &str) -> Result<Vec<u8>, String> {
    let mut bytes = read_metadata(dir, name)?.ok_or("Git metadata pointer is missing")?;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    if bytes.is_empty() || bytes.contains(&0) || bytes.contains(&b'\n') {
        return Err("Invalid Git metadata pointer".into());
    }
    Ok(bytes)
}
