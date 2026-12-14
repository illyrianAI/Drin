//! Reading and atomically writing files.

use crate::{FileStamp, IoError, IoResult};
use std::{
    fs::OpenOptions,
    io::{self, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "linux")]
mod archive_directory;
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[path = "files/archive_directory_portable.rs"]
mod archive_directory;
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub use archive_directory::directory_identity;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use archive_directory::{archive_directory, DirectoryArchive};

#[cfg(target_os = "linux")]
mod git_reflog;
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[path = "files/git_reflog_portable.rs"]
mod git_reflog;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub use git_reflog::GitReflogLock;

const WRITE_BUFFER: usize = 64 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Removes Windows verbatim path prefixes (`\\?\C:\...` -> `C:\...`, `\\?\UNC\...` -> `\\...`)
/// so paths display cleanly and match across Git/workspace/UI lookups.
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(clean) = strip_verbatim_str(&path.to_string_lossy()) {
            return PathBuf::from(clean);
        }
    }
    path
}

#[cfg(any(windows, test))]
fn strip_verbatim_str(text: &str) -> Option<String> {
    let rest = text.strip_prefix(r"\\?\")?;
    if let Some(unc) = rest.strip_prefix(r"UNC\").or_else(|| rest.strip_prefix(r"unc\")) {
        return Some(format!(r"\\{unc}"));
    }
    if rest.as_bytes().get(1) == Some(&b':') {
        return Some(rest.to_owned());
    }
    None
}

/// Canonicalizes `path` and strips any Windows verbatim `\\?\` prefix.
pub fn canonicalize_clean(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(strip_verbatim)
}

/// Best-effort `canonicalize_clean`, falling back to `strip_verbatim(path)`.
pub fn canonicalize_or_clean(path: &Path) -> PathBuf {
    canonicalize_clean(path).unwrap_or_else(|_| strip_verbatim(path.to_path_buf()))
}

/// Formats a path for user-facing display without Windows `\\?\` prefixes.
pub fn display_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        strip_verbatim_str(&text).unwrap_or_else(|| text.into_owned())
    }
    #[cfg(not(windows))]
    {
        path.display().to_string()
    }
}

#[cfg(test)]
std::thread_local! {
    static TEST_FAILURE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
const FAIL_FLUSH: u64 = 1;
#[cfg(test)]
const FAIL_SYNC: u64 = 2;
#[cfg(test)]
const FAIL_RENAME: u64 = 3;
#[cfg(test)]
const FAIL_PERMISSIONS: u64 = 4;

#[cfg(test)]
fn inject_failure(stage: u64) -> io::Result<()> {
    if TEST_FAILURE.with(|failure| failure.get() == stage) {
        return Err(io::Error::other("injected atomic-write failure"));
    }
    Ok(())
}

pub(crate) fn unique_token() -> String {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
    let mut x = nanos ^ ((std::process::id() as u64) << 32) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    if x == 0 {
        x = 0x517C_C1B7_2722_0A95;
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    format!("{:x}-{:012x}", std::process::id(), x & 0xFFFF_FFFF_FFFF)
}

/// Allocates a new uniquely named subdirectory inside `root` without external crates.
pub(crate) fn create_temp_dir(root: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..64 {
        let candidate = root.join(format!("{prefix}{}", unique_token()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(ErrorKind::AlreadyExists, "could not allocate unique temp directory"))
}

struct TempFile {
    path: PathBuf,
    file: Option<std::fs::File>,
    persisted: bool,
}

impl TempFile {
    fn create_in(dir: &Path, mode: u32) -> io::Result<Self> {
        #[cfg(not(unix))]
        let _ = mode;
        for _ in 0..64 {
            let candidate = dir.join(format!(".drin-tmp-{}", unique_token()));
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(mode);
            }
            match opts.open(&candidate) {
                Ok(file) => return Ok(Self { path: candidate, file: Some(file), persisted: false }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(ErrorKind::AlreadyExists, "could not allocate unique temp file"))
    }

    fn file_mut(&mut self) -> io::Result<&mut std::fs::File> {
        self.file.as_mut().ok_or_else(|| io::Error::other("temp file handle closed"))
    }

    fn file(&self) -> io::Result<&std::fs::File> {
        self.file.as_ref().ok_or_else(|| io::Error::other("temp file handle closed"))
    }

    fn persist(mut self, target: &Path, need_stamp: bool) -> io::Result<Option<FileStamp>> {
        #[cfg(not(unix))]
        let stamp = if need_stamp {
            self.file.as_ref().and_then(|f| f.metadata().ok()).as_ref().and_then(FileStamp::from_metadata)
        } else {
            None
        };
        #[cfg(not(unix))]
        drop(self.file.take());
        #[cfg(test)]
        inject_failure(FAIL_RENAME)?;
        std::fs::rename(&self.path, target)?;
        self.persisted = true;
        #[cfg(unix)]
        {
            if need_stamp {
                Ok(self.file.as_ref().and_then(|f| f.metadata().ok()).as_ref().and_then(FileStamp::from_metadata))
            } else {
                Ok(None)
            }
        }
        #[cfg(not(unix))]
        {
            Ok(stamp)
        }
    }

    /// Publishes the temporary inode only if the destination does not exist.
    fn persist_no_replace(mut self, target: &Path) -> io::Result<Option<FileStamp>> {
        // A closed handle is required for Windows. The caller has flushed (and synced, when required) the temp file.
        drop(self.file.take());
        #[cfg(test)]
        inject_failure(FAIL_RENAME)?;
        #[cfg(target_os = "android")]
        {
            // SELinux denies hard links to app data. The no-replace rename keeps publication atomic.
            use rustix::fs::{renameat_with, RenameFlags, CWD};
            renameat_with(CWD, &self.path, CWD, target, RenameFlags::NOREPLACE)?;
        }
        #[cfg(not(target_os = "android"))]
        {
            std::fs::hard_link(&self.path, target)?;
            // Publication succeeded. Failure to unlink the temporary name must not report a failed save.
            let _ = std::fs::remove_file(&self.path);
        }
        self.persisted = true;
        Ok(FileStamp::of(target))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.persisted {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Largest file `read` will load (a hostile or accidental multi-gigabyte file must not exhaust memory).
pub const MAX_READ_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const PAGE_BYTES: usize = 8 * 1024;

/// Open the candidate and compare the opened handle with the observed regular file.
/// On Unix a nonblocking, no-controlling-terminal open also avoids waiting on a substituted pipe.
fn open_regular(path: &Path, stamp: FileStamp) -> IoResult<std::fs::File> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        let fd =
            rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY, Mode::empty())
                .map_err(|e| IoError::io(path, e.into()))?;
        std::fs::File::from(fd)
    };
    #[cfg(not(unix))]
    let file = std::fs::File::open(path).map_err(|e| IoError::io(path, e))?;
    let opened = file.metadata().map_err(|e| IoError::io(path, e))?;
    if FileStamp::from_metadata(&opened) != Some(stamp) {
        return Err(IoError::Changed { path: path.to_owned() });
    }
    Ok(file)
}

fn unchanged(path: &Path, file: &std::fs::File, stamp: FileStamp) -> IoResult<()> {
    if file.metadata().ok().as_ref().and_then(FileStamp::from_metadata) != Some(stamp)
        || FileStamp::of(path) != Some(stamp)
    {
        return Err(IoError::Changed { path: path.to_owned() });
    }
    Ok(())
}

fn unchanged_nofollow(path: &Path, file: &std::fs::File, stamp: FileStamp) -> IoResult<()> {
    if file.metadata().ok().as_ref().and_then(FileStamp::from_metadata) != Some(stamp)
        || std::fs::symlink_metadata(path).ok().as_ref().and_then(FileStamp::from_metadata) != Some(stamp)
    {
        return Err(IoError::Changed { path: path.to_owned() });
    }
    Ok(())
}

/// A fixed-size raw byte page. File size does not determine memory allocation.
pub struct FilePage {
    pub stamp: FileStamp,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// Read a single page without mapping, decoding or loading the rest of a huge file.
pub fn read_page(path: &Path, offset: u64, expected: Option<FileStamp>) -> IoResult<FilePage> {
    let stamp = regular_stamp(path)?;
    if expected.is_some_and(|expected| expected != stamp) {
        return Err(IoError::Changed { path: path.to_owned() });
    }
    let offset = offset.min(stamp.len.saturating_sub(1)) / PAGE_BYTES as u64 * PAGE_BYTES as u64;
    read_page_at(path, stamp, offset)
}

/// Read the newest 8 KiB after a change, including appended, shortened or rotated files.
/// An unchanged file needs no content allocation or open.
pub fn read_tail_if_changed(path: &Path, known: Option<FileStamp>) -> IoResult<Option<FilePage>> {
    let stamp = regular_stamp(path)?;
    if Some(stamp) == known {
        return Ok(None);
    }
    read_page_at(path, stamp, stamp.len.saturating_sub(PAGE_BYTES as u64)).map(Some)
}

fn regular_stamp(path: &Path) -> IoResult<FileStamp> {
    let meta = std::fs::metadata(path).map_err(|e| IoError::io(path, e))?;
    FileStamp::from_metadata(&meta).ok_or_else(|| IoError::NotRegular { path: path.to_owned() })
}

fn read_page_at(path: &Path, stamp: FileStamp, offset: u64) -> IoResult<FilePage> {
    let mut file = open_regular(path, stamp)?;
    file.seek(SeekFrom::Start(offset)).map_err(|e| IoError::io(path, e))?;
    let mut bytes = vec![0; (stamp.len - offset).min(PAGE_BYTES as u64) as usize];
    file.read_exact(&mut bytes).map_err(|e| IoError::io(path, e))?;
    unchanged(path, &file, stamp)?;
    Ok(FilePage { stamp, offset, bytes })
}

/// Reads a regular file of at most `MAX_READ_BYTES`. Devices, pipes and sockets are refused without being opened
/// for reading, so `/dev/zero` or a FIFO cannot hang or fill memory.
pub fn read(path: &Path) -> IoResult<(Vec<u8>, Option<FileStamp>)> {
    read_limited(path, MAX_READ_BYTES)
}

pub fn read_limited(path: &Path, limit: u64) -> IoResult<(Vec<u8>, Option<FileStamp>)> {
    read_with(path, limit, |reader, len| {
        // Reserve one extra byte so `read_to_end`'s final EOF probe never doubles capacity.
        let mut bytes = Vec::with_capacity(usize::try_from(len.saturating_add(1)).unwrap_or(0));
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

fn read_bounded<T>(
    path: &Path,
    file: &std::fs::File,
    stamp: FileStamp,
    limit: u64,
    read: impl FnOnce(&mut dyn Read, u64) -> std::io::Result<T>,
) -> IoResult<T> {
    let cap = limit.saturating_add(1);
    let mut stream = file.take(cap);
    let value = read(&mut stream, stamp.len).map_err(|e| IoError::io(path, e))?;
    let consumed = cap - stream.limit();
    if consumed > limit {
        return Err(IoError::TooLarge { path: path.to_owned(), len: consumed, limit });
    }
    if consumed != stamp.len {
        return Err(IoError::Changed { path: path.to_owned() });
    }
    Ok(value)
}

/// Opens a bounded regular file for read-only random access (refuses devices, pipes, sockets,
/// directories, and files larger than `limit`).
pub fn open_regular_read(path: &Path, limit: u64) -> IoResult<(std::fs::File, FileStamp)> {
    let meta = std::fs::metadata(path).map_err(|e| IoError::io(path, e))?;
    if !meta.is_file() {
        return Err(IoError::NotRegular { path: path.to_owned() });
    }
    if meta.len() > limit {
        return Err(IoError::TooLarge { path: path.to_owned(), len: meta.len(), limit });
    }
    let stamp = FileStamp::from_metadata(&meta).ok_or_else(|| IoError::NotRegular { path: path.to_owned() })?;
    let file = open_regular(path, stamp)?;
    Ok((file, stamp))
}

/// Process a bounded open file without materializing its bytes. The callback must read to EOF.
pub fn read_with<T>(
    path: &Path,
    limit: u64,
    read: impl FnOnce(&mut dyn Read, u64) -> std::io::Result<T>,
) -> IoResult<(T, Option<FileStamp>)> {
    let meta = std::fs::metadata(path).map_err(|e| IoError::io(path, e))?;
    if !meta.is_file() {
        return Err(IoError::NotRegular { path: path.to_owned() });
    }
    if meta.len() > limit {
        return Err(IoError::TooLarge { path: path.to_owned(), len: meta.len(), limit });
    }
    let stamp = FileStamp::from_metadata(&meta).ok_or_else(|| IoError::NotRegular { path: path.to_owned() })?;
    let file = open_regular(path, stamp)?;
    let value = read_bounded(path, &file, stamp, limit, read)?;
    unchanged(path, &file, stamp)?;
    Ok((value, Some(stamp)))
}

/// Process a bounded regular file without following a final symlink and without materializing its bytes.
///
/// Refuses symlinks, directories, FIFOs, sockets, and devices without blocking, enforces `limit` even if
/// the file grows mid-read, and verifies after reading that the file was neither modified nor substituted.
/// The callback must read to EOF.
pub fn read_nofollow_with<T>(
    path: &Path,
    limit: u64,
    read: impl FnOnce(&mut dyn Read, u64) -> std::io::Result<T>,
) -> IoResult<(T, FileStamp)> {
    #[cfg(unix)]
    let (file, stamp) = {
        use rustix::{
            fs::{Mode, OFlags},
            io::Errno,
        };
        let fd = match rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::LOOP | Errno::NXIO | Errno::OPNOTSUPP) => {
                return Err(IoError::NotRegular { path: path.to_owned() });
            }
            Err(e) => return Err(IoError::io(path, e.into())),
        };
        let file = std::fs::File::from(fd);
        let opened = file.metadata().map_err(|e| IoError::io(path, e))?;
        let stamp = FileStamp::from_metadata(&opened).ok_or_else(|| IoError::NotRegular { path: path.to_owned() })?;
        if stamp.len > limit {
            return Err(IoError::TooLarge { path: path.to_owned(), len: stamp.len, limit });
        }
        (file, stamp)
    };
    #[cfg(not(unix))]
    let (file, stamp) = {
        let meta = std::fs::symlink_metadata(path).map_err(|e| IoError::io(path, e))?;
        if !meta.file_type().is_file() {
            return Err(IoError::NotRegular { path: path.to_owned() });
        }
        if meta.len() > limit {
            return Err(IoError::TooLarge { path: path.to_owned(), len: meta.len(), limit });
        }
        let stamp = FileStamp::from_metadata(&meta).ok_or_else(|| IoError::NotRegular { path: path.to_owned() })?;
        let file = open_regular(path, stamp)?;
        (file, stamp)
    };
    let value = read_bounded(path, &file, stamp, limit, read)?;
    unchanged_nofollow(path, &file, stamp)?;
    Ok((value, stamp))
}

/// Who may read a file while and after it is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Normal user data: a new file follows the umask, an existing file keeps its permissions.
    LikeTarget,
    /// Private data (unsaved-text journal, settings, session): owner only (0600 on unix).
    OwnerOnly,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SyncMode {
    None,
    Data,
    All,
}

/// A symlinked document is saved *through* the link (the link survives, the target is replaced atomically); a
/// dangling or missing path is used as given.
fn resolve_link(path: &Path) -> std::path::PathBuf {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
        _ => path.to_owned(),
    }
}

fn resolve_link_meta(path: &Path) -> (std::path::PathBuf, Option<std::fs::Metadata>) {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
            let meta = std::fs::metadata(&resolved).ok();
            (resolved, meta)
        }
        Ok(m) => (path.to_owned(), Some(m)),
        Err(_) => (path.to_owned(), None),
    }
}

enum WriteBody<'a, F> {
    Bytes(&'a [u8]),
    Stream(F),
}

struct PublishCheck<'a> {
    expected: Option<FileStamp>,
    validate: &'a dyn Fn() -> io::Result<()>,
}

fn write_atomic_access<F>(
    requested: &Path,
    access: Access,
    check: Option<PublishCheck<'_>>,
    no_replace: bool,
    sync: SyncMode,
    need_stamp: bool,
    body: WriteBody<'_, F>,
) -> IoResult<Option<FileStamp>>
where
    F: FnOnce(&mut dyn Write) -> std::io::Result<()>,
{
    let expected = check.as_ref().map(|c| c.expected);
    let (path, existing) = if no_replace {
        // Skip the entire write on a known collision. persist_no_replace
        // still rejects competing claims made after this lookup.
        match std::fs::symlink_metadata(requested) {
            Ok(_) => return Err(IoError::io(requested, io::ErrorKind::AlreadyExists.into())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (requested.to_owned(), None),
            Err(e) => return Err(IoError::io(requested, e)),
        }
    } else if access == Access::OwnerOnly {
        let meta = std::fs::symlink_metadata(requested).ok();
        if meta.as_ref().is_some_and(|m| !m.is_file()) {
            return Err(IoError::NotRegular { path: requested.to_owned() });
        }
        (requested.to_owned(), meta)
    } else {
        resolve_link_meta(requested)
    };
    let path = path.as_path();
    let err = |e| IoError::io(path, e);
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if existing.as_ref().is_some_and(|m| !m.is_file()) {
        return Err(IoError::NotRegular { path: path.to_owned() });
    }
    if expected.is_some_and(|stamp| stamp != existing.as_ref().and_then(FileStamp::from_metadata)) {
        return Err(IoError::Changed { path: requested.to_owned() });
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        match (access, &existing) {
            (Access::OwnerOnly, _) => 0o600,
            (Access::LikeTarget, Some(meta)) => meta.permissions().mode() & 0o777,
            (Access::LikeTarget, None) => 0o666,
        }
    };
    #[cfg(not(unix))]
    let mode = 0;
    let mut tmp = TempFile::create_in(dir, mode).map_err(err)?;
    {
        let file = tmp.file_mut().map_err(err)?;
        match body {
            WriteBody::Bytes(bytes) => {
                file.write_all(bytes).map_err(err)?;
                #[cfg(test)]
                inject_failure(FAIL_FLUSH).map_err(err)?;
            }
            WriteBody::Stream(write) => {
                let mut out = BufWriter::with_capacity(WRITE_BUFFER, file);
                write(&mut out).map_err(err)?;
                #[cfg(test)]
                inject_failure(FAIL_FLUSH).map_err(err)?;
                out.flush().map_err(err)?;
            }
        }
    }
    if let (Access::LikeTarget, Some(meta)) = (access, &existing) {
        #[cfg(test)]
        inject_failure(FAIL_PERMISSIONS).map_err(err)?;
        tmp.file()
            .and_then(|file| {
                #[cfg(unix)]
                let needs_chmod = {
                    use std::os::unix::fs::PermissionsExt;
                    file.metadata()?.permissions().mode() & 0o7777 != meta.permissions().mode() & 0o7777
                };
                #[cfg(not(unix))]
                let needs_chmod = file.metadata()?.permissions() != meta.permissions();
                if needs_chmod {
                    file.set_permissions(meta.permissions())?;
                }
                Ok(())
            })
            .map_err(err)?;
    }
    match sync {
        SyncMode::None => {}
        SyncMode::Data => {
            #[cfg(test)]
            inject_failure(FAIL_SYNC).map_err(err)?;
            tmp.file().and_then(|f| f.sync_data()).map_err(err)?;
        }
        SyncMode::All => {
            #[cfg(test)]
            inject_failure(FAIL_SYNC).map_err(err)?;
            tmp.file().and_then(|f| f.sync_all()).map_err(err)?;
        }
    }
    if let Some(check) = check {
        (check.validate)().map_err(err)?;
    }
    if expected.is_some_and(|stamp| stamp != FileStamp::of(path) || resolve_link(requested) != path) {
        return Err(IoError::Changed { path: requested.to_owned() });
    }
    if no_replace {
        tmp.persist_no_replace(path).map_err(err)
    } else {
        tmp.persist(path, need_stamp).map_err(err)
    }
}

fn dummy_stream(_: &mut dyn Write) -> std::io::Result<()> {
    Ok(())
}

/// Writes via a temp file in the same directory then renames, so a crash never leaves a half-written file.
/// `write` streams the content (buffered); existing permissions are preserved and a symlink is written through.
/// Returns the new stamp.
pub fn write_atomic_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::LikeTarget, None, false, SyncMode::All, true, WriteBody::Stream(write))
}

/// Rechecks the observed destination just before the atomic rename. The portable filesystem API
/// does not make this check and the rename one indivisible operation.
pub fn write_atomic_checked_with(
    path: &Path,
    expected: Option<FileStamp>,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_guarded_with(path, expected, write, || Ok(()))
}

/// Check producer authority after syncing the temporary file, alongside the
/// destination check. A failed check leaves the original untouched.
pub fn write_atomic_guarded_with(
    path: &Path,
    expected: Option<FileStamp>,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    validate: impl Fn() -> io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    let check = PublishCheck { expected, validate: &validate };
    write_atomic_access(path, Access::LikeTarget, Some(check), false, SyncMode::All, true, WriteBody::Stream(write))
}

/// Like [`write_atomic_with`] for private data (crash journal, settings, session): the file is owner-only.
pub fn write_private_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::OwnerOnly, None, false, SyncMode::Data, true, WriteBody::Stream(write))
}

/// Like [`write_private_with`] for an already-serialized byte slice (zero `BufWriter` allocation).
pub fn write_private_bytes(path: &Path, bytes: &[u8]) -> IoResult<()> {
    write_atomic_access(
        path,
        Access::OwnerOnly,
        None,
        false,
        SyncMode::Data,
        false,
        WriteBody::Bytes::<fn(&mut dyn Write) -> std::io::Result<()>>(bytes),
    )?;
    Ok(())
}

/// Like [`write_private_with`] (owner-only 0600, atomic temp-file + rename), but skips `sync_data()`.
///
/// **ONLY** for ephemeral process-crash markers or local IPC files where kernel page-cache survival across
/// a process crash suffices. Never use for user documents, settings, session, or crash-recovery text.
pub fn write_private_unsynced_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::OwnerOnly, None, false, SyncMode::None, true, WriteBody::Stream(write))
}

/// Like [`write_private_unsynced_with`] for an already-serialized byte slice (zero `BufWriter` allocation).
pub fn write_private_unsynced_bytes(path: &Path, bytes: &[u8]) -> IoResult<()> {
    write_atomic_access(
        path,
        Access::OwnerOnly,
        None,
        false,
        SyncMode::None,
        false,
        WriteBody::Bytes::<fn(&mut dyn Write) -> std::io::Result<()>>(bytes),
    )?;
    Ok(())
}

/// Writes owner-only data atomically, refusing to replace a destination that
/// appeared concurrently. This is intended for one-time ownership claims such
/// as generated signing keys.
pub fn write_private_no_replace_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::OwnerOnly, None, true, SyncMode::Data, false, WriteBody::Stream(write))
}

/// Like [`write_private_no_replace_with`], but skips `sync_data()`.
///
/// **ONLY** for ephemeral local IPC files (such as single-instance `.req`/`.ack` handoffs).
pub(crate) fn write_private_no_replace_unsynced_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::OwnerOnly, None, true, SyncMode::None, false, WriteBody::Stream(write))
}

/// Publishes an owner-only document with full durability and no overwrite.
/// Used when copying files whose source permissions may be restrictive.
pub fn write_owner_only_no_replace_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::OwnerOnly, None, true, SyncMode::All, true, WriteBody::Stream(write))
}

/// Writes data atomically, refusing to replace a destination that appeared
/// concurrently. Existing destination permissions are never changed.
pub fn write_no_replace_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
) -> IoResult<Option<FileStamp>> {
    write_atomic_access(path, Access::LikeTarget, None, true, SyncMode::All, true, WriteBody::Stream(write))
}

/// Creates `dir` (and parents) if needed and makes it owner-only (0700 on unix), even if it already existed with
/// wider permissions.
pub fn ensure_private_dir(dir: &Path) -> IoResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| IoError::io(dir, e))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).map_err(|e| IoError::io(dir, e))?;
    let meta = std::fs::symlink_metadata(dir).map_err(|e| IoError::io(dir, e))?;
    if !meta.is_dir() {
        return Err(IoError::NotRegular { path: dir.to_owned() });
    }
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let fd = rustix::fs::open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| IoError::io(dir, e.into()))?;
        let opened = std::fs::File::from(fd);
        let current = opened.metadata().map_err(|e| IoError::io(dir, e))?;
        if !current.is_dir() || (meta.dev(), meta.ino()) != (current.dev(), current.ino()) {
            return Err(IoError::Changed { path: dir.to_owned() });
        }
        if current.permissions().mode() & 0o7777 != 0o700 {
            opened.set_permissions(std::fs::Permissions::from_mode(0o700)).map_err(|e| IoError::io(dir, e))?;
        }
    }
    Ok(())
}

/// Opens an owner-only, non-truncating lease file. Keep its handle alive while holding a file lock.
pub fn open_private_lock(path: &Path) -> IoResult<std::fs::File> {
    open_lock_file(path, true)
}

/// Opens an existing lease file without following symlinks or creating a new file.
pub fn open_existing_private_lock(path: &Path) -> IoResult<std::fs::File> {
    open_lock_file(path, false)
}

fn open_lock_file(path: &Path, create: bool) -> IoResult<std::fs::File> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(IoError::NotRegular { path: path.to_owned() });
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if create {
            options.mode(0o600);
        }
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = options.open(path).map_err(|e| IoError::io(path, e))?;
    if !file.metadata().map_err(|e| IoError::io(path, e))?.is_file() {
        return Err(IoError::NotRegular { path: path.to_owned() });
    }
    Ok(file)
}

/// An owner-only (`0600` on Unix, `O_NOFOLLOW`) reusable file handle for ephemeral process-crash
/// markers such as `inflight.json`. Updating in place avoids temp-file create/rename/unlink churn,
/// antivirus filter hooks, and flash metadata amplification while preserving kernel page-cache
/// survival across process aborts or OOM kills.
pub struct PrivateMarkerFile {
    path: PathBuf,
    file: std::fs::File,
}

impl PrivateMarkerFile {
    pub fn open(path: &Path) -> IoResult<Self> {
        let file = open_lock_file(path, true)?;
        Ok(Self { path: path.to_owned(), file })
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> IoResult<()> {
        self.file.seek(SeekFrom::Start(0)).map_err(|e| IoError::io(&self.path, e))?;
        self.file.write_all(bytes).map_err(|e| IoError::io(&self.path, e))?;
        self.file.set_len(bytes.len() as u64).map_err(|e| IoError::io(&self.path, e))
    }

    pub fn clear(&mut self) -> IoResult<()> {
        self.file.set_len(0).map_err(|e| IoError::io(&self.path, e))?;
        self.file.seek(SeekFrom::Start(0)).map_err(|e| IoError::io(&self.path, e))?;
        Ok(())
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> IoResult<Option<FileStamp>> {
    let _ = dummy_stream;
    write_atomic_access(
        path,
        Access::LikeTarget,
        None,
        false,
        SyncMode::All,
        true,
        WriteBody::Bytes::<fn(&mut dyn Write) -> std::io::Result<()>>(bytes),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn producer_can_lose_authority_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        std::fs::write(&path, b"old").unwrap();
        let enabled = std::cell::Cell::new(true);
        let result = write_atomic_guarded_with(
            &path,
            FileStamp::of(&path),
            |out| {
                out.write_all(b"new")?;
                enabled.set(false);
                Ok(())
            },
            || if enabled.get() { Ok(()) } else { Err(io::Error::other("revoked")) },
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn private_document_copy_never_replaces_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.txt");
        write_owner_only_no_replace_with(&path, |out| out.write_all(b"first")).unwrap();
        assert!(write_owner_only_no_replace_with(&path, |_| panic!("known collision ran the writer")).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[test]
    fn tail_only_reads_the_current_end_when_a_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        let mut bytes = vec![b'x'; PAGE_BYTES + 25];
        bytes.extend_from_slice(b"first");
        std::fs::write(&path, &bytes).unwrap();
        let first = read_tail_if_changed(&path, None).unwrap().unwrap();
        assert_eq!(first.offset, 30);
        assert_eq!(first.bytes.len(), PAGE_BYTES);
        assert!(first.bytes.ends_with(b"first"));
        assert!(read_tail_if_changed(&path, Some(first.stamp)).unwrap().is_none());
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b" appended").unwrap();
        let next = read_tail_if_changed(&path, Some(first.stamp)).unwrap().unwrap();
        assert!(next.bytes.ends_with(b"first appended"));
        std::fs::write(&path, "shorter").unwrap();
        #[cfg(windows)]
        {
            // Avoid NTFS clock-tick & filename-tunneling collision on immediate same-length recreate.
            let past = std::time::SystemTime::now() - std::time::Duration::from_secs(2);
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(past).unwrap();
        }
        let truncated = read_tail_if_changed(&path, Some(next.stamp)).unwrap().unwrap();
        assert_eq!(truncated.offset, 0);
        assert_eq!(truncated.bytes, b"shorter");
        std::fs::rename(&path, dir.path().join("previous.log")).unwrap();
        std::fs::write(&path, "rotated").unwrap();
        let rotated = read_tail_if_changed(&path, Some(truncated.stamp)).unwrap().unwrap();
        assert_eq!(rotated.bytes, b"rotated");
    }

    #[test]
    fn byte_pages_are_bounded_aligned_and_checked_against_the_opened_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.txt");
        let mut bytes = vec![b'a'; PAGE_BYTES];
        bytes.extend_from_slice(b"end");
        std::fs::write(&path, &bytes).unwrap();
        let first = read_page(&path, 0, None).unwrap();
        assert_eq!(first.bytes.len(), PAGE_BYTES);
        let last = read_page(&path, u64::MAX, Some(first.stamp)).unwrap();
        assert_eq!(last.offset, PAGE_BYTES as u64);
        assert_eq!(last.bytes, b"end");
        std::fs::write(&path, "updated").unwrap();
        assert!(matches!(read_page(&path, 0, Some(first.stamp)), Err(IoError::Changed { .. })));
        assert_eq!(read_page(&path, 0, None).unwrap().bytes, b"updated");
    }

    #[cfg(unix)]
    #[test]
    fn reads_the_end_of_a_five_gib_sparse_file_without_loading_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.txt");
        let mut file = std::fs::File::create(&path).unwrap();
        let end = 5 * 1024 * 1024 * 1024u64;
        file.seek(SeekFrom::Start(end)).unwrap();
        file.write_all(b"tail").unwrap();
        drop(file);
        let first = read_page(&path, 0, None).unwrap();
        let last = read_page(&path, end, Some(first.stamp)).unwrap();
        assert_eq!(last.offset, end);
        assert_eq!(last.bytes, b"tail");
        assert_eq!(first.bytes.len(), PAGE_BYTES);
        assert_eq!(first.stamp.len, end + 4);
    }

    #[test]
    fn checked_save_does_not_overwrite_a_new_external_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "original").unwrap();
        let expected = FileStamp::of(&path);
        let result = write_atomic_checked_with(&path, expected, |w| {
            w.write_all(b"editor version")?;
            std::fs::write(&path, "external version")
        });
        assert!(matches!(result, Err(IoError::Changed { .. })));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external version");
    }

    #[test]
    fn write_then_read_roundtrip_and_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        let stamp = write_atomic(&path, b"v1").unwrap();
        assert_eq!(read(&path).unwrap(), (b"v1".to_vec(), stamp));
        write_atomic(&path, b"v2 longer").unwrap();
        assert_eq!(read(&path).unwrap().0, b"v2 longer");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temp files left");
    }

    #[cfg(unix)]
    #[test]
    fn new_files_follow_umask_like_normal_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let normal = dir.path().join("normal");
        std::fs::File::create(&normal).unwrap();
        let ours = dir.path().join("ours");
        write_atomic(&ours, b"x").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&ours), mode(&normal));
    }

    #[test]
    fn read_missing_is_error() {
        assert!(read(Path::new("/definitely/not/here")).is_err());
    }

    #[test]
    fn directories_are_not_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(read(dir.path()), Err(IoError::NotRegular { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn devices_and_fifos_are_refused_without_hanging() {
        assert!(matches!(read(Path::new("/dev/zero")), Err(IoError::NotRegular { .. })));
        assert!(matches!(read(Path::new("/dev/null")), Err(IoError::NotRegular { .. })));
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status().map(|s| s.success()).unwrap_or(false);
        if made {
            assert!(matches!(read(&fifo), Err(IoError::NotRegular { .. })), "a FIFO must not block the reader");
        }
    }

    #[test]
    fn files_over_the_limit_are_refused_and_at_the_limit_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"12345").unwrap();
        assert_eq!(read_limited(&p, 5).unwrap().0, b"12345");
        let err = read_limited(&p, 4).unwrap_err();
        assert!(matches!(err, IoError::TooLarge { len: 5, limit: 4, .. }), "{err}");
        assert!(err.to_string().contains("over the 4 byte limit"));
    }

    #[test]
    fn empty_files_read_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("e");
        std::fs::write(&p, b"").unwrap();
        assert!(read(&p).unwrap().0.is_empty());
    }

    #[test]
    fn read_limited_with_the_largest_limit_does_not_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(read_limited(&path, u64::MAX).unwrap().0, b"abc");
        assert!(matches!(read_limited(&path, 2), Err(IoError::TooLarge { .. })));
        assert!(matches!(read_limited(dir.path(), 10), Err(IoError::NotRegular { .. })));
    }

    #[test]
    fn a_failing_writer_leaves_the_original_and_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, b"original").unwrap();
        let result = write_atomic_with(&path, |w| {
            w.write_all(b"partial")?;
            Err(std::io::Error::other("disk full"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "the temp file is cleaned up");
    }

    #[test]
    fn injected_failures_are_local_to_the_test_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ordinary.txt");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                TEST_FAILURE.with(|failure| failure.set(FAIL_SYNC));
                barrier.wait();
                barrier.wait();
                TEST_FAILURE.with(|failure| failure.set(0));
            });
            barrier.wait();
            let result = write_atomic(&path, b"unaffected");
            barrier.wait();
            worker.join().unwrap();
            result.unwrap();
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"unaffected");
    }

    #[cfg(unix)]
    #[test]
    fn injected_flush_sync_and_rename_failures_preserve_the_original_and_clean_temp_files() {
        for stage in [FAIL_FLUSH, FAIL_SYNC, FAIL_PERMISSIONS, FAIL_RENAME] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("f.txt");
            std::fs::write(&path, b"original").unwrap();
            TEST_FAILURE.with(|failure| failure.set(stage));
            let result = write_atomic_with(&path, |w| w.write_all(b"replacement"));
            TEST_FAILURE.with(|failure| failure.set(0));
            assert!(result.is_err(), "stage {stage} must fail");
            assert_eq!(std::fs::read(&path).unwrap(), b"original", "stage {stage} changed the destination");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "stage {stage} leaked its temp file");
        }
    }

    #[test]
    fn create_temp_dir_makes_unique_accessible_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let a = create_temp_dir(dir.path(), "run-").unwrap();
        let b = create_temp_dir(dir.path(), "run-").unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        let name = a.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("run-") && name.len() <= 64);
    }

    #[test]
    fn write_private_unsynced_is_atomic_skips_sync_and_cleans_up_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marker.json");
        TEST_FAILURE.with(|failure| failure.set(FAIL_SYNC));
        let stamp = write_private_unsynced_with(&path, |w| w.write_all(b"[\"ext.a\"]")).unwrap();
        TEST_FAILURE.with(|failure| failure.set(0));
        assert_eq!(read(&path).unwrap(), (b"[\"ext.a\"]".to_vec(), stamp));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temp files left");

        // Flush and rename failures still preserve the original and clean up temp files.
        for stage in [FAIL_FLUSH, FAIL_RENAME] {
            TEST_FAILURE.with(|failure| failure.set(stage));
            let res = write_private_unsynced_with(&path, |w| w.write_all(b"[\"ext.b\"]"));
            TEST_FAILURE.with(|failure| failure.set(0));
            assert!(res.is_err(), "stage {stage} must fail");
            assert_eq!(std::fs::read(&path).unwrap(), b"[\"ext.a\"]");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }

        // No-replace unsynced refuses existing destinations and skips sync.
        let ipc = dir.path().join("request.req");
        TEST_FAILURE.with(|failure| failure.set(FAIL_SYNC));
        write_private_no_replace_unsynced_with(&ipc, |w| w.write_all(b"req")).unwrap();
        TEST_FAILURE.with(|failure| failure.set(0));
        let dup = write_private_no_replace_unsynced_with(&ipc, |w| w.write_all(b"dup"));
        assert!(matches!(dup, Err(IoError::Io { source, .. }) if source.kind() == ErrorKind::AlreadyExists));
        assert_eq!(std::fs::read(&ipc).unwrap(), b"req");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn read_nofollow_with_enforces_limits_and_detects_mid_read_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.txt");
        std::fs::write(&path, b"hello").unwrap();

        let read_all = |r: &mut dyn Read, len: u64| {
            let mut out = Vec::with_capacity(usize::try_from(len.saturating_add(1)).unwrap_or(0));
            r.read_to_end(&mut out)?;
            Ok(out)
        };

        let (bytes, stamp) = read_nofollow_with(&path, 5, read_all).unwrap();
        assert_eq!(bytes, b"hello");
        assert_eq!(Some(stamp), FileStamp::of(&path));
        assert_eq!(read_nofollow_with(&path, u64::MAX, read_all).unwrap().0, b"hello");

        let err = read_nofollow_with(&path, 4, read_all).unwrap_err();
        assert!(matches!(err, IoError::TooLarge { len: 5, limit: 4, .. }));
        assert!(matches!(read_nofollow_with(dir.path(), 64, read_all), Err(IoError::NotRegular { .. })));

        // Growth past limit during read is refused as TooLarge.
        let grow = read_nofollow_with(&path, 6, |r, _| {
            std::fs::OpenOptions::new().append(true).open(&path)?.write_all(b"!!!")?;
            let mut out = Vec::new();
            r.read_to_end(&mut out)?;
            Ok(out)
        });
        assert!(matches!(grow, Err(IoError::TooLarge { limit: 6, .. })));

        // Replacement with a different file mid-read is refused as Changed.
        std::fs::write(&path, b"alpha").unwrap();
        #[cfg(windows)]
        {
            // Avoid NTFS clock-tick & filename-tunneling collision on immediate same-length recreate.
            let past = std::time::SystemTime::now() - std::time::Duration::from_secs(2);
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(past).unwrap();
        }
        let replaced = read_nofollow_with(&path, 64, |r, _| {
            let mut out = Vec::new();
            r.read_to_end(&mut out)?;
            std::fs::remove_file(&path)?;
            std::fs::write(&path, b"omega")?;
            Ok(out)
        });
        assert!(matches!(replaced, Err(IoError::Changed { .. })));

        // Truncation mid-read is refused as Changed.
        let truncated = read_nofollow_with(&path, 64, |r, _| {
            std::fs::write(&path, b"a")?;
            let mut out = Vec::new();
            r.read_to_end(&mut out)?;
            Ok(out)
        });
        assert!(matches!(truncated, Err(IoError::Changed { .. })));
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        fn mode(p: &Path) -> u32 {
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn private_writes_are_owner_only() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("secret");
            write_private_with(&path, |w| w.write_all(b"unsaved text")).unwrap();
            assert_eq!(mode(&path), 0o600);
            write_private_with(&path, |w| w.write_all(b"again")).unwrap();
            assert_eq!(mode(&path), 0o600, "an overwrite stays private");
        }

        #[test]
        fn private_unsynced_writes_are_owner_only_and_refuse_symlinks() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("inflight.json");
            write_private_unsynced_with(&path, |w| w.write_all(b"[\"a.b\"]")).unwrap();
            assert_eq!(mode(&path), 0o600);
            write_private_unsynced_with(&path, |w| w.write_all(b"[\"a.c\"]")).unwrap();
            assert_eq!(mode(&path), 0o600);

            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(matches!(
                write_private_unsynced_with(&link, |w| w.write_all(b"x")),
                Err(IoError::NotRegular { .. })
            ));
        }

        #[test]
        fn like_target_preserves_permissions_wider_than_umask() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("shared.sh");
            std::fs::write(&path, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o775)).unwrap();
            write_atomic(&path, b"#!/bin/sh\necho ok\n").unwrap();
            assert_eq!(mode(&path), 0o775);
        }

        #[test]
        fn the_temp_file_is_never_more_readable_than_the_file_it_replaces() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("private.txt");
            std::fs::write(&path, b"old").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let watched = dir.path().to_owned();
            write_atomic_with(&path, |w| {
                w.write_all(b"new text")?;
                w.flush()?;
                for entry in std::fs::read_dir(&watched)?.flatten() {
                    assert_eq!(
                        mode(&entry.path()) & 0o077,
                        0,
                        "{:?} is readable by others while being written",
                        entry.path()
                    );
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(mode(&path), 0o600, "the original permissions survive the replace");
            assert_eq!(std::fs::read(&path).unwrap(), b"new text");
        }

        #[test]
        fn saving_a_symlinked_document_writes_through_the_link() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("real.txt");
            let link = dir.path().join("link.txt");
            std::fs::write(&target, b"old").unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
            write_atomic(&link, b"new").unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link survives");
            assert_eq!(std::fs::read(&target).unwrap(), b"new", "the target is updated");
        }

        #[test]
        fn an_unwritable_directory_fails_without_touching_the_original() {
            let dir = tempfile::tempdir().unwrap();
            let sub = dir.path().join("ro");
            std::fs::create_dir(&sub).unwrap();
            let path = sub.join("f.txt");
            std::fs::write(&path, b"original").unwrap();
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o500)).unwrap();
            let writable = std::fs::File::create(sub.join("probe")).is_ok(); // true when running as root
            let result = write_atomic(&path, b"changed");
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
            if !writable {
                assert!(result.is_err());
                assert_eq!(std::fs::read(&path).unwrap(), b"original");
            }
        }

        #[test]
        fn ensure_private_dir_tightens_looser_and_special_modes_and_skips_fchmod_when_already_0700() {
            let dir = tempfile::tempdir().unwrap();
            let sub = dir.path().join("a/b");
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
            ensure_private_dir(&sub).unwrap();
            assert_eq!(std::fs::metadata(&sub).unwrap().permissions().mode() & 0o7777, 0o700);

            // Calling again when already 0o700 skips fchmod and leaves ctime untouched.
            let before = std::fs::metadata(&sub).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
            ensure_private_dir(&sub).unwrap();
            let after = std::fs::metadata(&sub).unwrap();
            assert_eq!(after.permissions().mode() & 0o7777, 0o700);
            assert_eq!(
                (before.ctime(), before.ctime_nsec()),
                (after.ctime(), after.ctime_nsec()),
                "already-0700 directory should not be dirtied by redundant fchmod"
            );

            // Special bits (e.g. sticky bit) are also stripped back to 0o700.
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o1700)).unwrap();
            assert_eq!(std::fs::metadata(&sub).unwrap().permissions().mode() & 0o7777, 0o1700);
            ensure_private_dir(&sub).unwrap();
            assert_eq!(std::fs::metadata(&sub).unwrap().permissions().mode() & 0o7777, 0o700);
        }

        #[test]
        fn read_nofollow_with_refuses_symlinks_devices_sockets_fifos_and_mid_read_symlink_substitution() {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real.txt");
            std::fs::write(&real, b"hello").unwrap();

            let read_all = |r: &mut dyn Read, _: u64| {
                let mut out = Vec::new();
                r.read_to_end(&mut out)?;
                Ok(out)
            };

            // Symlinks (to regular file, to device, and dangling) are refused without following.
            let link = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(matches!(read_nofollow_with(&link, 64, read_all), Err(IoError::NotRegular { .. })));

            let dangling = dir.path().join("dangling.txt");
            std::os::unix::fs::symlink(dir.path().join("missing"), &dangling).unwrap();
            assert!(matches!(read_nofollow_with(&dangling, 64, read_all), Err(IoError::NotRegular { .. })));

            let link_zero = dir.path().join("zero_link");
            std::os::unix::fs::symlink("/dev/zero", &link_zero).unwrap();
            assert!(matches!(read_nofollow_with(&link_zero, 64, read_all), Err(IoError::NotRegular { .. })));

            // Devices are refused without hanging.
            assert!(matches!(
                read_nofollow_with(Path::new("/dev/zero"), 64, read_all),
                Err(IoError::NotRegular { .. })
            ));
            assert!(matches!(
                read_nofollow_with(Path::new("/dev/null"), 64, read_all),
                Err(IoError::NotRegular { .. })
            ));

            // Unix domain sockets are refused.
            let sock = dir.path().join("ipc.sock");
            let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
            assert!(matches!(read_nofollow_with(&sock, 64, read_all), Err(IoError::NotRegular { .. })));

            // FIFOs are refused without blocking.
            let fifo = dir.path().join("pipe");
            let made = std::process::Command::new("mkfifo").arg(&fifo).status().map(|s| s.success()).unwrap_or(false);
            if made {
                let (tx, rx) = std::sync::mpsc::channel();
                let fifo_clone = fifo.clone();
                std::thread::spawn(move || {
                    let res = read_nofollow_with(&fifo_clone, 64, |r, _| {
                        let mut out = Vec::new();
                        r.read_to_end(&mut out)?;
                        Ok(out)
                    });
                    let _ = tx.send(res);
                });
                let res = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("FIFO blocked read_nofollow_with");
                assert!(matches!(res, Err(IoError::NotRegular { .. })));
            }

            // Mid-read replacement by a symlink to the same original inode is still rejected.
            let moved = dir.path().join("moved.txt");
            let substituted = read_nofollow_with(&real, 64, |r, _| {
                let mut out = Vec::new();
                r.read_to_end(&mut out)?;
                std::fs::rename(&real, &moved)?;
                std::os::unix::fs::symlink(&moved, &real)?;
                Ok(out)
            });
            assert!(matches!(substituted, Err(IoError::Changed { .. })));
        }

        #[test]
        fn ensure_private_dir_creates_intermediate_directories_owner_only_and_locks_refuse_symlinks() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            let nested = dir.path().join("app/recovery");
            ensure_private_dir(&nested).unwrap();
            assert_eq!(mode(dir.path()), 0o755, "pre-existing parent keeps its permissions");
            assert_eq!(mode(&dir.path().join("app")), 0o700, "newly created parent is owner-only");
            assert_eq!(mode(&nested), 0o700);

            let real = nested.join("real.lock");
            std::fs::write(&real, b"").unwrap();
            let link = nested.join("link.lock");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(matches!(open_existing_private_lock(&link), Err(IoError::NotRegular { .. })));
            assert!(open_existing_private_lock(&real).is_ok());
            assert!(open_existing_private_lock(&nested.join("missing.lock")).is_err());
        }
    }

    #[test]
    fn open_regular_read_enforces_limit_and_regular_files() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("sample.bin");
        std::fs::write(&file_path, b"0123456789").unwrap();

        let (mut f, stamp) = open_regular_read(&file_path, 10).unwrap();
        assert_eq!(stamp.len, 10);
        let mut buf = [0u8; 4];
        f.seek(SeekFrom::Start(6)).unwrap();
        f.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"6789");

        assert!(matches!(open_regular_read(&file_path, 9), Err(IoError::TooLarge { len: 10, limit: 9, .. })));
        assert!(matches!(open_regular_read(dir.path(), 1024), Err(IoError::NotRegular { .. })));
    }

    #[test]
    fn strip_verbatim_removes_windows_drive_and_unc_prefixes() {
        assert_eq!(strip_verbatim_str(r"\\?\C:\Users\ada\Drin").as_deref(), Some(r"C:\Users\ada\Drin"));
        assert_eq!(strip_verbatim_str(r"\\?\UNC\server\share\file.rs").as_deref(), Some(r"\\server\share\file.rs"));
        assert_eq!(strip_verbatim_str(r"C:\Users\ada\Drin"), None);
        assert_eq!(strip_verbatim_str("/home/ada/drin"), None);
        let dir = tempfile::tempdir().unwrap();
        let clean = canonicalize_clean(dir.path()).unwrap();
        assert!(!clean.to_string_lossy().starts_with(r"\\?\"));
    }
}
