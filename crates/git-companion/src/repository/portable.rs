//! Portable Git repository discovery and metadata checks for Windows and macOS.

use super::RepositoryKey;
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) type DirHandle = PathBuf;

pub(super) struct WorktreeDestination {
    pub location: PathBuf,
    pub common_path: PathBuf,
}

pub(super) struct Repository {
    pub(super) root: PathBuf,
    pub(super) primary_worktree: Option<PathBuf>,
    git_dir: PathBuf,
    common_dir: Option<PathBuf>,
    linked_name: Option<OsString>,
}

impl Repository {
    pub(super) fn discover(start: &Path) -> Result<Self, String> {
        if !start.is_absolute() {
            return Err("Git needs an absolute workspace folder".into());
        }
        let start = canonicalize_clean(start).map_err(|e| format!("Cannot open the Git workspace: {e}"))?;
        if !start.is_dir() {
            return Err("Git needs a workspace folder".into());
        }
        for root in start.ancestors().take(64).filter(|root| root.parent().is_some()) {
            match fs::symlink_metadata(root.join(".git")) {
                Ok(metadata) if metadata.is_dir() || metadata.is_file() => return Self::open(root, metadata.is_dir()),
                Ok(_) => return Err("The Git metadata is neither a directory nor a worktree reference".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Cannot inspect the Git workspace: {e}")),
            }
        }
        Err("No Git repository found for this workspace".into())
    }

    fn open(root: &Path, main: bool) -> Result<Self, String> {
        let root = canonicalize_clean(root).map_err(|e| format!("Cannot open the Git workspace: {e}"))?;
        if main {
            let git_dir = root.join(".git");
            if !fs::symlink_metadata(&git_dir).is_ok_and(|m| m.is_dir()) {
                return Err("Cannot bind the Git workspace safely".into());
            }
            return Ok(Self {
                root: root.clone(),
                primary_worktree: Some(root),
                git_dir,
                common_dir: None,
                linked_name: None,
            });
        }
        let target = read_pointer(&root, ".git")?;
        let raw = target.strip_prefix(b"gitdir: ").ok_or("Invalid Git worktree reference")?;
        let path = PathBuf::from(super::os_str_from_bytes(raw)?);
        let target =
            canonicalize_clean(&root.join(path)).map_err(|e| format!("Cannot open linked Git metadata: {e}"))?;
        let folder = target
            .parent()
            .filter(|parent| parent.file_name() == Some(OsStr::new("worktrees")))
            .ok_or("Unsupported linked Git metadata layout")?;
        let shared = folder.parent().filter(|dir| dir.parent().is_some()).ok_or("Invalid Git common directory")?;
        let common = PathBuf::from(super::os_str_from_bytes(&read_pointer(&target, "commondir")?)?);
        if common != Path::new("../..") {
            return Err("Unsupported Git common directory reference".into());
        }
        let backlink = PathBuf::from(super::os_str_from_bytes(&read_pointer(&target, "gitdir")?)?);
        let expected_backlink = root.join(".git");
        if !paths_match(&backlink, &expected_backlink) {
            return Err("Linked Git metadata points to a different worktree".into());
        }
        let primary_worktree =
            (shared.file_name() == Some(OsStr::new(".git"))).then(|| shared.parent().map(Path::to_owned)).flatten();
        let linked_name = target.file_name().ok_or("Linked worktree has no metadata directory name")?.to_owned();
        let common_dir = shared.to_owned();
        Ok(Self {
            root,
            primary_worktree,
            git_dir: target,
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
        let parent = canonicalize_clean(file.parent().ok_or_else(outside)?)
            .map_err(|e| format!("Could not open the file's directory: {e}"))?;
        let path = parent.strip_prefix(&self.root).map_err(|_| outside())?.join(name);
        let git_bytes = super::os_str_to_git_bytes(path.as_os_str())?;
        if !super::valid_path(&git_bytes) {
            return Err(outside());
        }
        super::os_str_from_bytes(&git_bytes)
    }

    pub(super) fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub(super) fn common_dir(&self) -> &Path {
        self.common_dir.as_deref().unwrap_or(&self.git_dir)
    }

    pub(super) fn shared_config_path(&self) -> OsString {
        self.common_dir().join("config").into_os_string()
    }

    /// Reads the repository's `config` file directly (regular file only, bounded to `limit` bytes)
    /// without spawning a `git config --list` subprocess.
    pub(super) fn read_shared_config(&self, limit: usize) -> Option<String> {
        use std::io::Read;
        let path = self.common_dir().join("config");
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > limit as u64 {
            return None;
        }
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        fs::File::open(&path).ok()?.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() > limit {
            return None;
        }
        String::from_utf8(bytes).ok()
    }

    pub(super) fn key(&self) -> Result<RepositoryKey, String> {
        Ok(RepositoryKey {
            worktree: app_io::files::directory_identity(&self.root)
                .map_err(|e| format!("Could not identify Git directory: {e}"))?,
            git_dir: dir_identity(&self.git_dir)?,
            common_dir: dir_identity(self.common_dir())?,
        })
    }

    pub(super) fn commit_state(&self) -> Result<Option<String>, String> {
        for marker in ["CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-apply", "rebase-merge", "sequencer"] {
            match fs::symlink_metadata(self.git_dir.join(marker)) {
                Ok(_) => {
                    return Err("Finish the Git rebase, revert, or cherry-pick before creating a commit here".into())
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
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
        let common = self.common_dir();
        let inspect = |error| format!("Could not inspect Git branch usage: {error}");
        match fs::symlink_metadata(common.join("info").join("grafts")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Err("Git history grafts prevent Drin from checking whether a branch is merged".into()),
            Err(error) => return Err(inspect(error)),
        }
        check_branch_markers(common)?;
        let Some(linked) = self.linked_group()? else { return Ok(()) };
        let entries = fs::read_dir(&linked).map_err(inspect)?;
        for (index, entry) in entries.enumerate() {
            if index >= 4098 {
                return Err("The worktree inventory exceeds Drin's review limit".into());
            }
            let entry = entry.map_err(inspect)?;
            let path = entry.path();
            if fs::symlink_metadata(&path).map_err(inspect)?.is_dir() {
                check_branch_markers(&path)?;
            }
        }
        Ok(())
    }

    pub(super) fn ensure_logs(&self) -> Result<(), String> {
        let logs = self.common_dir().join("logs");
        match fs::create_dir(&logs) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("Could not create the Git reflog directory: {error}")),
        }
        if !fs::symlink_metadata(&logs).is_ok_and(|m| m.is_dir()) {
            return Err("Could not open the Git reflog directory safely".into());
        }
        Ok(())
    }

    pub(super) fn stash_directories(&self) -> Result<(DirHandle, DirHandle), String> {
        let common = self.common_dir();
        let refs = common.join("refs");
        let logs = common.join("logs").join("refs");
        if !fs::symlink_metadata(&refs).is_ok_and(|m| m.is_dir())
            || !fs::symlink_metadata(&logs).is_ok_and(|m| m.is_dir())
        {
            return Err("Could not safely open the Git stash metadata directory".into());
        }
        Ok((refs, logs))
    }

    pub(super) fn linked_group(&self) -> Result<Option<DirHandle>, String> {
        let path = self.common_dir().join("worktrees");
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => Ok(Some(path)),
            Ok(_) => Err("Could not safely open linked worktree metadata".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.linked_name.is_none() => Ok(None),
            Err(error) => Err(format!("Could not safely open linked worktree metadata: {error}")),
        }
    }

    pub(super) fn worktree_destination(&self, location: &Path) -> Result<WorktreeDestination, String> {
        if !location.is_absolute() {
            return Err("Select an absolute folder for the new Git worktree".into());
        }
        let primary = self.primary_worktree.as_ref().ok_or("Git worktree creation requires a primary checkout")?;
        let common_path = primary.join(".git");
        let location =
            canonicalize_clean(location).map_err(|error| format!("Could not open the worktree folder: {error}"))?;
        if overlaps(&common_path, &location)
            || [&common_path, &location].iter().any(|path| {
                super::os_str_raw_bytes(path.as_os_str())
                    .map_or(true, |bytes| bytes.iter().any(|byte| matches!(byte, b'\r' | b'\n')))
                    || super::sandbox::protected_path(path)
            })
        {
            return Err("The worktree folder or repository conflicts with a protected sandbox path".into());
        }

        let config = fs::symlink_metadata(self.common_dir().join("config"))
            .map_err(|error| format!("Could not verify the Git configuration mount: {error}"))?;
        if !config.is_file() {
            return Err("The repository Git configuration must be a regular file".into());
        }
        self.linked_group()?;

        if !fs::symlink_metadata(&location).is_ok_and(|m| m.is_dir()) {
            return Err("Could not open the worktree folder safely".into());
        }
        let mut entries =
            fs::read_dir(&location).map_err(|error| format!("Could not inspect the worktree folder: {error}"))?;
        if entries.next().is_some() {
            return Err("Select an empty folder for the new Git worktree".into());
        }
        Ok(WorktreeDestination { location, common_path })
    }

    pub(super) fn worktree_lock_entry(&self, location: &Path) -> Result<DirHandle, String> {
        let linked = self.linked_group()?.ok_or("This Git repository has no linked worktrees")?;
        let failed = |error| format!("Could not open linked Git metadata: {error}");
        let entries = fs::read_dir(&linked).map_err(failed)?;
        let pointer = location.join(".git");
        let mut found = None;
        for (index, entry) in entries.enumerate() {
            if index >= 4098 {
                return Err("The worktree inventory exceeds Drin's review limit".into());
            }
            let entry = entry.map_err(failed)?;
            let metadata = entry.path();
            if !fs::symlink_metadata(&metadata).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            if let Ok(data) = read_pointer(&metadata, "gitdir") {
                if let Ok(os) = super::os_str_from_bytes(&data) {
                    if paths_match(Path::new(&os), &pointer) {
                        if found.is_some() {
                            return Err("More than one linked Git worktree matches the selected path".into());
                        }
                        found = Some(metadata);
                    }
                }
            }
        }
        let metadata = found.ok_or("The selected linked Git metadata is unavailable")?;
        match fs::symlink_metadata(metadata.join("locked")) {
            Ok(meta) if meta.is_file() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Err("The linked Git worktree lock is not a regular file".into()),
            Err(error) => return Err(failed(error)),
        }
        Ok(metadata)
    }
}

pub(super) fn dir_identity(path: &Path) -> Result<(u64, u64), String> {
    let base = app_io::files::directory_identity(path).map_err(|e| format!("Could not identify Git directory: {e}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).map_err(|e| format!("Could not identify Git directory: {e}"))?;
        let created = meta.creation_time();
        Ok((base.0 ^ created, base.1 ^ created.rotate_left(17).wrapping_mul(0x9e37_79b9_7f4a_7c15)))
    }
    #[cfg(not(windows))]
    {
        Ok(base)
    }
}

pub(super) fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = fs::canonicalize(path)?;
    Ok(strip_verbatim(canonical))
}

#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    if let Some(text) = path.to_str() {
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            if stripped.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(stripped);
            }
        }
    }
    path
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

fn paths_match(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (canonicalize_clean(left), canonicalize_clean(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => {
            #[cfg(windows)]
            {
                let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
                norm(left) == norm(right)
            }
            #[cfg(not(windows))]
            {
                false
            }
        }
    }
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn check_branch_markers(metadata: &Path) -> Result<(), String> {
    for marker in ["rebase-apply", "rebase-merge", "BISECT_START", "sequencer"] {
        match fs::symlink_metadata(metadata.join(marker)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err("Finish the Git rebase, bisect, or sequencer operation before deleting a branch".into())
            }
            Err(error) => return Err(format!("Could not check Git branch usage: {error}")),
        }
    }
    Ok(())
}

fn read_metadata(dir: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let path = dir.join(name);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Cannot read Git metadata: {error}")),
    };
    if !meta.is_file() {
        return Err("Git metadata pointer is not a regular file".into());
    }
    let file = fs::File::open(&path).map_err(|e| format!("Cannot read Git pointer: {e}"))?;
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).map_err(|e| format!("Cannot read Git pointer: {e}"))?;
    if bytes.len() > 4096 {
        return Err("Git metadata pointer is too long".into());
    }
    Ok(Some(bytes))
}

fn read_pointer(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_repo_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("drin-git-portable-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git")).unwrap();
        dir
    }

    #[test]
    fn merge_fingerprint_accepts_sha1_and_sha256_and_rejects_invalid() {
        let root = temp_repo_dir("merge-oid");
        let git_dir = root.join(".git");
        fs::write(git_dir.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
        let repo = Repository {
            root: root.clone(),
            primary_worktree: Some(root.clone()),
            git_dir: git_dir.clone(),
            common_dir: None,
            linked_name: None,
        };

        assert_eq!(repo.merge_fingerprint().unwrap(), None);

        // 40-char SHA-1
        fs::write(git_dir.join("MERGE_HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
        let sha1 = repo.merge_fingerprint().unwrap();
        assert!(sha1.is_some());

        // 64-char SHA-256
        fs::write(git_dir.join("MERGE_HEAD"), format!("{}\n", "b".repeat(64))).unwrap();
        let sha256 = repo.merge_fingerprint().unwrap();
        assert!(sha256.is_some());
        assert_ne!(sha1, sha256);

        // Invalid length
        fs::write(git_dir.join("MERGE_HEAD"), format!("{}\n", "c".repeat(32))).unwrap();
        assert!(repo.merge_fingerprint().is_err());

        // Non-hex
        fs::write(git_dir.join("MERGE_HEAD"), format!("{}\n", "z".repeat(40))).unwrap();
        assert!(repo.merge_fingerprint().is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
