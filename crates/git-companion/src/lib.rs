//! Typed, bounded messages between Drin and the first-party Git companion.

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod companion;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use companion::run as run_companion;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub const COMPANION_ARG: &str = "--drin-internal-git";

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod checkout;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod commit;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod conflict;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod index;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod merge;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub mod native;
mod parse;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod process;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod references;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod remote_destination;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod remotes;
#[cfg(target_os = "linux")]
mod repository;
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[path = "repository/portable.rs"]
mod repository;
#[cfg(target_os = "linux")]
mod sandbox;
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[path = "sandbox/portable.rs"]
mod sandbox;
mod selection;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub mod sha256;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod stash;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod worktree_create;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod worktree_paths;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod worktree_remove;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod worktrees;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use selection::hunk_count;
pub use selection::{DiffLine, DiffSelection, MAX_SELECTED_LINES};

pub const MAX_REQUEST: usize = 32 * 1024;
pub const MAX_RESPONSE: usize = 8 * 1024 * 1024;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const MAX_STATUS: usize = 512 * 1024;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const MAX_CHANGES: usize = 4096;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub root: PathBuf,
    #[serde(default)]
    pub repository: Option<RepositoryKey>,
    pub operation: Operation,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Status,
    History,
    FileHistory {
        file: PathBuf,
    },
    Blame {
        file: PathBuf,
    },
    BlameLine {
        file: PathBuf,
        line: usize,
    },
    HeadBlob {
        file: PathBuf,
    },
    HeadMessage,
    References,
    Remotes,
    Worktrees,
    SetWorktreeLock {
        location: PathBuf,
        locked: bool,
    },
    CreateWorktree {
        location: PathBuf,
        branch: String,
        id: String,
    },
    RemoveWorktree {
        location: PathBuf,
        expected: String,
    },
    Stashes,
    ShowStash {
        id: String,
    },
    CreateStash {
        message: String,
    },
    ApplyStash {
        id: String,
    },
    ApplyStashWorkingTree {
        id: String,
    },
    DropStash {
        id: String,
        selection: StashDropKey,
    },
    CreateReference {
        kind: ReferenceKind,
        name: String,
        target: String,
    },
    DeleteReference {
        kind: ReferenceKind,
        name: String,
        expected: String,
    },
    ShowCommit {
        id: String,
    },
    CommitFiles {
        id: String,
    },
    CommitFileDiff {
        id: String,
        path: Vec<u8>,
    },
    SwitchBranch {
        branch: String,
        target: String,
    },
    StartMerge {
        id: String,
    },
    Index {
        path: Vec<u8>,
        action: IndexAction,
    },
    IndexFile {
        file: PathBuf,
        action: IndexAction,
    },
    StageAll,
    UnstageAll,
    DiscardFile(String),
    Commit {
        name: String,
        email: String,
        message: String,
        #[serde(default)]
        amend: bool,
        #[serde(default)]
        stage_all: bool,
    },
    CommitMerge {
        name: String,
        email: String,
        message: String,
        expected: String,
    },
    Diff {
        path: Vec<u8>,
        kind: DiffKind,
    },
    ApplyPartial {
        path: Vec<u8>,
        kind: DiffKind,
        digest: String,
        selection: DiffSelection,
    },
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
impl Operation {
    fn writes(&self) -> bool {
        matches!(
            self,
            Self::Index { .. }
                | Self::IndexFile { .. }
                | Self::StageAll
                | Self::UnstageAll
                | Self::DiscardFile(_)
                | Self::Commit { .. }
                | Self::CommitMerge { .. }
                | Self::ApplyPartial { .. }
                | Self::CreateReference { .. }
                | Self::DeleteReference { .. }
                | Self::SwitchBranch { .. }
                | Self::StartMerge { .. }
                | Self::SetWorktreeLock { .. }
                | Self::CreateWorktree { .. }
                | Self::RemoveWorktree { .. }
                | Self::CreateStash { .. }
                | Self::ApplyStash { .. }
                | Self::ApplyStashWorkingTree { .. }
                | Self::DropStash { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexAction {
    Stage,
    Unstage,
    Resolve { expected: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Status(Status),
    History(Vec<Commit>),
    FileHistory(Vec<Commit>),
    References(References),
    Remotes(Vec<Remote>),
    Worktrees(Worktrees),
    WorktreeRemoved { inventory: Worktrees, archive: PathBuf },
    Stashes(Stashes),
    StashCreated,
    StashApplied { conflicted: bool },
    StashDropped,
    ReferenceCreated,
    ReferenceDeleted,
    BranchSwitched,
    MergeStarted(MergeOutcome),
    IndexUpdated,
    Committed,
    Diff(String),
    CommitFiles { id: String, files: Vec<CommitFile> },
    HeadBlob(Option<String>),
    HeadMessage(Option<String>),
    BlameLine(Option<LineBlame>),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineBlame {
    pub commit: Option<String>,
    pub author: String,
    pub date: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitFile {
    pub status: u8,
    pub path: Vec<u8>,
    #[serde(default)]
    pub old_path: Option<Vec<u8>>,
}

impl CommitFile {
    pub fn label(&self) -> String {
        parse::safe_text(&String::from_utf8_lossy(&self.path))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub date: String,
    pub summary: String,
    #[serde(default)]
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeOutcome {
    Ready,
    Conflicted,
    AlreadyUpToDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceKind {
    Branch,
    Tag,
    RemoteTracking,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Reference {
    pub name: String,
    pub branch_name: Option<String>,
    #[serde(default)]
    pub name_is_exact: bool,
    pub id: String,
    pub kind: ReferenceKind,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct References {
    pub repository: RepositoryKey,
    pub worktree_root: PathBuf,
    pub items: Vec<Reference>,
    pub head: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Remote {
    pub name: String,
    pub fetch: Option<RemoteEndpoint>,
    pub push: Vec<RemoteEndpoint>,
}

/// Supported remote transport protocols for Git endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteTransport {
    Https,
    Ssh,
}

impl std::fmt::Display for RemoteTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Https => "https",
            Self::Ssh => "ssh",
        })
    }
}

/// Canonical remote transport, host, and port without URL userinfo or repository path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteDestination {
    transport: RemoteTransport,
    host: String,
    port: u16,
}

impl RemoteDestination {
    pub fn new(transport: RemoteTransport, host: &str, port: u16) -> Result<Self, &'static str> {
        let invalid = || "invalid remote destination";
        if host.is_empty() || host.len() > 253 || port == 0 {
            return Err(invalid());
        }
        let host = if let Ok(ip) = host.parse::<core::net::IpAddr>() {
            ip.to_string()
        } else {
            let host = host.strip_suffix('.').unwrap_or(host);
            if host.split('.').all(|label| {
                label.bytes().all(|byte| byte.is_ascii_digit())
                    || label.get(..2).is_some_and(|prefix| prefix.eq_ignore_ascii_case("0x"))
                        && label.bytes().skip(2).all(|byte| byte.is_ascii_hexdigit())
            }) || !host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }) {
                return Err(invalid());
            }
            host.to_ascii_lowercase()
        };
        Ok(Self { transport, host, port })
    }

    pub fn transport(&self) -> RemoteTransport {
        self.transport
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl std::fmt::Display for RemoteDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.host.contains(':') {
            write!(f, "{}://[{}]:{}", self.transport, self.host, self.port)
        } else {
            write!(f, "{}://{}:{}", self.transport, self.host, self.port)
        }
    }
}

/// The connection identity without a URL's user information or repository path.
#[derive(Debug, Serialize, Deserialize)]
pub struct RemoteEndpoint {
    pub destination: Option<RemoteDestination>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Worktrees {
    pub repository: RepositoryKey,
    pub items: Vec<Worktree>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Worktree {
    pub location: String,
    #[serde(default)]
    pub lock_target: Option<PathBuf>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub current: bool,
    pub locked: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Stashes {
    pub repository: RepositoryKey,
    pub worktree_root: PathBuf,
    pub items: Vec<Stash>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Stash {
    pub id: String,
    pub date: String,
    pub summary: String,
    #[serde(default)]
    pub drop_key: Option<StashDropKey>,
}

/// Identifies one entry in the exact reflog snapshot presented to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StashDropKey {
    pub digest: String,
    pub newest_index: usize,
}

/// Identifies the directories opened by the last status call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryKey {
    worktree: (u64, u64),
    git_dir: (u64, u64),
    common_dir: (u64, u64),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub repository: RepositoryKey,
    pub worktree_root: PathBuf,
    #[serde(default)]
    pub merge: Option<String>,
    pub branch: String,
    pub head: Option<String>,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    pub changes: Vec<Change>,
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Change {
    pub path: Vec<u8>,
    pub index: u8,
    pub worktree: u8,
    pub conflicted: bool,
    #[serde(default)]
    pub conflict: Option<String>,
    pub untracked: bool,
    pub repository: bool,
}

use parse::safe_text;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use parse::{parse_blame_line, parse_history, parse_status, valid_id, valid_path};

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(crate) fn os_str_from_bytes(bytes: &[u8]) -> Result<std::ffi::OsString, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(std::ffi::OsStr::from_bytes(bytes).to_owned())
    }
    #[cfg(windows)]
    {
        std::str::from_utf8(bytes).map(std::ffi::OsString::from).map_err(|_| "Git path is not valid UTF-8".to_owned())
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(crate) fn os_str_to_git_bytes(value: &std::ffi::OsStr) -> Result<Vec<u8>, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(value.as_bytes().to_vec())
    }
    #[cfg(windows)]
    {
        let text = value.to_str().ok_or_else(|| "Git path is not valid UTF-8".to_owned())?;
        Ok(text.replace('\\', "/").into_bytes())
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) fn os_str_raw_bytes(value: &std::ffi::OsStr) -> Result<Vec<u8>, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(value.as_bytes().to_vec())
    }
    #[cfg(windows)]
    {
        let text = value.to_str().ok_or_else(|| "Git path is not valid UTF-8".to_owned())?;
        Ok(text.as_bytes().to_vec())
    }
}

impl Change {
    /// Escapes control characters before rendering a path supplied by a worktree.
    pub fn label(&self) -> String {
        safe_text(&String::from_utf8_lossy(&self.path))
    }
}

/// Joins a Git-relative path (raw bytes on Unix, UTF-8 with `/` separators on Windows) onto `root`.
pub fn join_git_path(root: &std::path::Path, path: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        root.join(std::ffi::OsStr::from_bytes(path))
    }
    #[cfg(not(unix))]
    {
        let text = String::from_utf8_lossy(path);
        let mut out = root.to_owned();
        for part in text.split('/') {
            if !part.is_empty() {
                out.push(part);
            }
        }
        out
    }
}
