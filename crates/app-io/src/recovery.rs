//! Crash-recovery journal: unsaved buffers are written as small checksummed files and restored after a crash.
//! Nothing here ever touches the user's real files.

use crate::{files, IoError, IoResult};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

mod checkpoint;
pub use checkpoint::Checkpoint;
const NATIVE_MAGIC: &[u8] = b"RNN1\n";
const MAGIC: &[u8] = b"RNR1\n";
const STREAM_MAGIC: &[u8] = b"RNR2\n";
const HASH_START: u64 = 0xcbf2_9ce4_8422_2325;
const MAX_ORIGIN_BYTES: usize = 4080;
const MAX_RESTORE_BYTES: usize = 128 * 1024 * 1024;
const MAX_RESTORE_ENTRIES: usize = 256;
/// Entries bigger than this are not journaled (the user's file or undo history remains the safety net).
pub const MAX_ENTRY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// The file this buffer was editing, if it had a path (display only; never written to).
    pub original: Option<PathBuf>,
    pub bytes: Vec<u8>,
    pub native_codec: Option<String>,
}

pub struct Recovery {
    dir: PathBuf,
    dir_ensured: AtomicBool,
    // Keep the run's lock and any abandoned runs we claimed alive for this instance.
    _lease: Option<File>,
    claimed: HashMap<String, (PathBuf, File)>,
}

/// FNV-1a 64: detects torn or corrupted files (not an authenticity check).
fn checksum(data: &[u8]) -> u64 {
    hash_update(HASH_START, data)
}

fn hash_update(start: u64, data: &[u8]) -> u64 {
    data.iter().fold(start, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

// Preserve the distinction between an encoded image over our limit and a
// transient storage error through the io::Write callback.
#[derive(Debug, thiserror::Error)]
#[error("recovery entry exceeds encoded byte limit")]
struct EncodedOverflow(u64);

fn journal_error(error: IoError) -> IoError {
    if let IoError::Io { path, source } = &error {
        if let Some(length) = source.get_ref().and_then(|e| e.downcast_ref::<EncodedOverflow>()) {
            return IoError::TooLarge { path: path.clone(), len: length.0, limit: MAX_ENTRY_BYTES as u64 };
        }
    }
    error
}

struct JournalWriter<'a> {
    inner: &'a mut dyn Write,
    remaining: usize,
    hash: u64,
}

impl Write for JournalWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            let attempted = (MAX_ENTRY_BYTES - self.remaining).saturating_add(bytes.len());
            return Err(io::Error::other(EncodedOverflow(attempted as u64)));
        }
        let n = self.inner.write(bytes)?;
        self.remaining -= n;
        self.hash = hash_update(self.hash, &bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Ids become file names, so only a safe alphabet is accepted.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Recovery {
    pub fn at(dir: PathBuf) -> Self {
        Self { dir, dir_ensured: AtomicBool::new(false), _lease: None, claimed: HashMap::new() }
    }

    pub fn default_location() -> IoResult<Self> {
        Self::isolated(crate::paths::config_dir()?.join("recovery"))
    }

    /// Each running editor writes into its own persistent directory. OS file locks
    /// are released on process exit, including crashes; only abandoned runs may be claimed.
    pub fn isolated(root: PathBuf) -> IoResult<Self> {
        files::ensure_private_dir(&root)?;
        let startup = files::open_private_lock(&root.join("startup.lock"))?;
        startup.lock().map_err(|e| IoError::io(&root, e))?;
        let dir = files::create_temp_dir(&root, "run-").map_err(|e| IoError::io(&root, e))?;
        files::ensure_private_dir(&dir)?;
        let lease = files::open_private_lock(&dir.join("owner.lock"))?;
        lease.lock().map_err(|e| IoError::io(&dir, e))?;
        let mut claimed = HashMap::new();
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path == dir
                || !name.starts_with("run-")
                || !valid_id(&name)
                || !entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                continue;
            }
            // Do not create a lease for unknown directories.
            let owner = path.join("owner.lock");
            let Ok(lock) = files::open_existing_private_lock(&owner) else { continue };
            if lock.try_lock().is_ok() {
                // Only clean a finished run containing exactly its empty lease file;
                // corrupt journals, unknown files, and incomplete directory reads are preserved.
                match inspect_abandoned_run(&path, &lock) {
                    AbandonedRun::HasRecords => {
                        claimed.insert(name, (path, lock));
                    }
                    AbandonedRun::OnlyEmptyLease => {
                        drop(lock);
                        if std::fs::remove_file(&owner).is_ok() && std::fs::remove_dir(&path).is_err() {
                            let _ = files::open_private_lock(&owner);
                        }
                    }
                    AbandonedRun::Preserve => {}
                }
            }
        }
        // Pre-isolation journal records remain recoverable, but only one new
        // instance may claim them at a time.
        if let Ok(lock) = files::open_private_lock(&root.join("legacy.lock")) {
            if lock.try_lock().is_ok() {
                claimed.insert("legacy".into(), (root.clone(), lock));
            }
        }
        Ok(Self { dir, dir_ensured: AtomicBool::new(true), _lease: Some(lease), claimed })
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.rnr"))
    }

    /// Writes (replaces) the entry atomically. Oversized entries and invalid ids are refused.
    pub fn save(&self, id: &str, original: Option<&Path>, bytes: &[u8]) -> IoResult<()> {
        if !valid_id(id) {
            return Err(IoError::io(
                self.file("invalid"),
                io::Error::new(io::ErrorKind::InvalidInput, "invalid recovery entry id"),
            ));
        }
        if bytes.len() > MAX_ENTRY_BYTES {
            return Err(IoError::TooLarge {
                path: self.file(id),
                len: bytes.len() as u64,
                limit: MAX_ENTRY_BYTES as u64,
            });
        }
        self.save_with(id, original, |w| w.write_all(bytes))
    }

    /// Streams encoded bytes into an atomic journal replacement. A trailing checksum allows one pass
    /// through the document without allocating a second complete file image.
    pub fn save_with(
        &self,
        id: &str,
        original: Option<&Path>,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> IoResult<()> {
        self.write_record(id, original, STREAM_MAGIC, write)
    }

    /// Store native output with a separate, checksummed codec tag. Untagged user text is
    /// always treated as text even when the bytes happen to match a file signature.
    pub fn save_native(&self, id: &str, original: Option<&Path>, codec: &str, bytes: &[u8]) -> IoResult<()> {
        self.save_native_parts(id, original, codec, bytes, &[])
    }

    /// A PDF's immutable source and editable overlays share a checksum and an atomic publication.
    pub fn save_native_parts(
        &self,
        id: &str,
        original: Option<&Path>,
        codec: &str,
        bytes: &[u8],
        suffix: &[u8],
    ) -> IoResult<()> {
        if !valid_codec(codec) || bytes.is_empty() {
            return Err(IoError::io(self.file("invalid"), io::Error::other("invalid native recovery record")));
        }
        self.write_record(id, original, NATIVE_MAGIC, |w| {
            w.write_all(codec.as_bytes())?;
            w.write_all(&[0])?;
            w.write_all(bytes)?;
            w.write_all(suffix)
        })
    }

    fn prepare(&self, id: &str) -> IoResult<()> {
        if !valid_id(id) {
            return Err(IoError::io(
                self.file("invalid"),
                io::Error::new(io::ErrorKind::InvalidInput, "invalid recovery entry id"),
            ));
        }
        if !self.dir_ensured.load(Ordering::Relaxed) {
            files::ensure_private_dir(&self.dir)?;
            self.dir_ensured.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    fn write_record(
        &self,
        id: &str,
        original: Option<&Path>,
        magic: &[u8],
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> IoResult<()> {
        self.prepare(id)?;
        let origin = original
            .map(|p| p.to_string_lossy().replace('\n', " "))
            .filter(|s| s.len() <= MAX_ORIGIN_BYTES)
            .unwrap_or_default();
        let target = self.file(id);
        // Inspect the old manifest before replacing it. A refused checkpoint
        // may have left an unrelated file with the same .base name.
        let previous = if magic == checkpoint::MAGIC { None } else { checkpoint::owned_base(&target) };
        let write_result = files::write_private_with(&target, |w| {
            w.write_all(magic)?;
            w.write_all(origin.as_bytes())?;
            w.write_all(b"\n")?;
            let mut stream = JournalWriter {
                inner: w,
                remaining: MAX_ENTRY_BYTES,
                hash: if magic == STREAM_MAGIC { HASH_START } else { checksum(magic) },
            };
            write(&mut stream)?;
            let sum = stream.hash;
            w.write_all(&sum.to_le_bytes())
        });
        if matches!(&write_result, Err(IoError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound) {
            self.dir_ensured.store(false, Ordering::Relaxed);
        }
        write_result.map_err(journal_error)?;
        if let Some(base) = previous {
            base.remove_if_unchanged();
        }
        Ok(())
    }

    pub fn discard(&self, id: &str) {
        let target = if valid_id(id) {
            self.file(id)
        } else {
            let Some((run, entry)) = id.split_once('/') else { return };
            if !valid_id(entry) {
                return;
            }
            let Some((dir, _)) = self.claimed.get(run) else { return };
            dir.join(format!("{entry}.rnr"))
        };
        let previous = checkpoint::owned_base(&target);
        if std::fs::remove_file(target).is_ok() {
            if let Some(base) = previous {
                base.remove_if_unchanged();
            }
        }
    }

    /// Removes every entry whose id is not in `keep` (buffers that have since been saved or closed).
    pub fn retain(&self, keep: &[String]) {
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".rnr") {
                if !keep.iter().any(|k| k == id) {
                    self.discard(id);
                }
            }
        }
    }

    /// Intact entries up to the startup memory limit. Other records remain on disk.
    pub fn list(&self) -> Vec<Entry> {
        self.list_limited().0
    }

    /// Returns whether additional records were deferred because of the startup budget.
    pub fn list_limited(&self) -> (Vec<Entry>, bool) {
        self.list_budget(MAX_RESTORE_BYTES, MAX_RESTORE_ENTRIES)
    }

    fn list_budget(&self, mut remaining: usize, max_entries: usize) -> (Vec<Entry>, bool) {
        let mut out = Vec::new();
        let mut deferred = false;
        Self::list_dir(&self.dir, None, &mut out, &mut remaining, max_entries, &mut deferred);
        for (run, (dir, _)) in &self.claimed {
            Self::list_dir(dir, Some(run), &mut out, &mut remaining, max_entries, &mut deferred);
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        (out, deferred)
    }

    fn list_dir(
        dir: &Path,
        run: Option<&str>,
        out: &mut Vec<Entry>,
        remaining: &mut usize,
        max_entries: usize,
        deferred: &mut bool,
    ) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                *deferred |= e.kind() != io::ErrorKind::NotFound;
                return;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                *deferred = true;
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".rnr").filter(|i| valid_id(i)) else { continue };
            let Ok(meta) = entry.metadata() else {
                *deferred = true;
                continue;
            };
            if !meta.is_file() {
                *deferred = true;
                continue;
            }
            if out.len() >= max_entries || meta.len() > *remaining as u64 {
                *deferred = true;
                continue;
            }
            let data = files::read_nofollow_with(
                &entry.path(),
                (MAX_ENTRY_BYTES as u64 + 4096).min(*remaining as u64),
                |r, n| {
                    let mut buf = vec![0; n as usize];
                    r.read_exact(&mut buf)?;
                    Ok(buf)
                },
            );
            if let Ok((b, _)) = data {
                let Some(mut e) = parse(dir, id, b, *remaining) else {
                    *deferred = true;
                    continue;
                };
                if let Some(run) = run {
                    e.id = format!("{run}/{id}");
                }
                *remaining = remaining.saturating_sub(e.bytes.capacity());
                out.push(e);
            } else {
                *deferred = true;
            }
        }
    }
}

enum AbandonedRun {
    HasRecords,
    OnlyEmptyLease,
    Preserve,
}

fn inspect_abandoned_run(dir: &Path, lock: &File) -> AbandonedRun {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return AbandonedRun::Preserve;
    };
    let mut saw_owner_lock = false;
    let mut saw_other = false;
    for entry in entries {
        let Ok(entry) = entry else {
            saw_other = true;
            continue;
        };
        let name = entry.file_name();
        if Path::new(&name).extension().is_some_and(|ext| ext == "rnr") {
            return AbandonedRun::HasRecords;
        }
        if name == "owner.lock" && !saw_owner_lock {
            saw_owner_lock = true;
        } else {
            saw_other = true;
        }
    }
    if saw_owner_lock && !saw_other && lock.metadata().is_ok_and(|m| m.is_file() && m.len() == 0) {
        AbandonedRun::OnlyEmptyLease
    } else {
        AbandonedRun::Preserve
    }
}

fn valid_codec(name: &str) -> bool {
    matches!(name, "docx" | "odt" | "rtf" | "xlsx" | "pdf")
}
fn record_body(data: &[u8]) -> Option<(&[u8], Option<PathBuf>, &[u8])> {
    let magic = [STREAM_MAGIC, MAGIC, NATIVE_MAGIC, checkpoint::MAGIC].into_iter().find(|m| data.starts_with(m))?;
    let stream = magic != MAGIC;
    let rest = data.strip_prefix(magic)?;
    let nl = rest.iter().position(|b| *b == b'\n')?;
    if nl > MAX_ORIGIN_BYTES {
        return None;
    }
    let origin = std::str::from_utf8(&rest[..nl]).ok()?;
    let original = (!origin.is_empty()).then(|| PathBuf::from(origin));
    let body = &rest[nl + 1..];
    let (sum, bytes) = if stream {
        let (bytes, sum) = body.split_at_checked(body.len().checked_sub(8)?)?;
        (sum, bytes)
    } else {
        (body.get(..8)?, body.get(8..)?)
    };
    if magic == checkpoint::MAGIC && bytes.len() > checkpoint::MAX_PATCH {
        return None;
    }
    let hash = if matches!(magic, NATIVE_MAGIC | checkpoint::MAGIC) {
        hash_update(checksum(magic), bytes)
    } else {
        checksum(bytes)
    };
    if bytes.len() > MAX_ENTRY_BYTES || u64::from_le_bytes(sum.try_into().ok()?) != hash {
        return None;
    }
    Some((magic, original, bytes))
}

fn parse(dir: &Path, id: &str, mut data: Vec<u8>, remaining: usize) -> Option<Entry> {
    let (magic, original, bytes) = record_body(&data)?;
    let mut native_codec = None;
    if magic == checkpoint::MAGIC {
        data = checkpoint::replay(dir, id, bytes, remaining)?;
    } else {
        let tag = if magic == NATIVE_MAGIC {
            let pos = bytes.iter().position(|b| *b == 0)?;
            let name = std::str::from_utf8(&bytes[..pos]).ok()?;
            if !valid_codec(name) || bytes.len() <= pos + 1 {
                return None;
            }
            native_codec = Some(name.to_owned());
            pos + 1
        } else {
            0
        };
        let len = bytes.len() - tag;
        let start = data.len() - len - if magic == MAGIC { 0 } else { 8 };
        data.copy_within(start..start + len, 0);
        data.truncate(len);
    }
    Some(Entry { id: id.to_owned(), original, bytes: data, native_codec })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Recovery) {
        let d = tempfile::tempdir().unwrap();
        let r = Recovery::at(d.path().join("rec"));
        (d, r)
    }

    #[test]
    fn live_runs_are_isolated_and_abandoned_runs_can_be_recovered() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("recovery");
        let first = Recovery::isolated(root.clone()).unwrap();
        first.save("same", None, b"first").unwrap();
        let second = Recovery::isolated(root.clone()).unwrap();
        assert!(second.list().is_empty());
        second.save("same", None, b"second").unwrap();
        assert_eq!(first.list()[0].bytes, b"first");
        assert_eq!(second.list()[0].bytes, b"second");
        drop(first);
        let third = Recovery::isolated(root).unwrap();
        let entries = third.list();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].bytes, b"first");
        third.discard(&entries[0].id);
        assert!(third.list().is_empty());
        assert_eq!(second.list()[0].bytes, b"second");
    }

    #[test]
    fn startup_reclaims_only_empty_completed_run_directories() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("recovery");
        let empty = Recovery::isolated(root.clone()).unwrap();
        let empty_dir = empty.dir.clone();
        drop(empty);
        let with_notes = Recovery::isolated(root.clone()).unwrap();
        assert!(!empty_dir.exists());
        let notes_dir = with_notes.dir.clone();
        std::fs::write(notes_dir.join("notes.txt"), "keep this").unwrap();
        drop(with_notes);
        let _next = Recovery::isolated(root).unwrap();
        assert_eq!(std::fs::read_to_string(notes_dir.join("notes.txt")).unwrap(), "keep this");
    }

    #[test]
    fn roundtrip_with_and_without_original_path() {
        let (_d, r) = store();
        r.save("a-1", Some(Path::new("/home/u/notes.md")), "héllo\n日本".as_bytes()).unwrap();
        r.save("b_2", None, b"").unwrap();
        let list = r.list();
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0],
            Entry {
                native_codec: None,
                id: "a-1".into(),
                original: Some("/home/u/notes.md".into()),
                bytes: "héllo\n日本".into()
            }
        );
        assert_eq!(list[1], Entry { native_codec: None, id: "b_2".into(), original: None, bytes: vec![] });
    }

    #[test]
    fn streaming_and_legacy_records_are_read_and_failed_writes_preserve_previous_text() {
        let (d, r) = store();
        r.save_with("stream", None, |w| {
            w.write_all(b"hello ")?;
            w.write_all(b"world")
        })
        .unwrap();
        let mut legacy = b"RNR1\n\n".to_vec();
        legacy.extend_from_slice(&checksum(b"old").to_le_bytes());
        legacy.extend_from_slice(b"old");
        std::fs::write(d.path().join("rec/legacy.rnr"), legacy).unwrap();
        assert!(r
            .save_with("stream", None, |w| {
                w.write_all(b"incomplete")?;
                Err(io::Error::other("write failed"))
            })
            .is_err());
        let entries = r.list();
        assert_eq!(entries[0].bytes, b"old");
        assert_eq!(entries[1].bytes, b"hello world");
        let (limited, deferred) = r.list_budget(64, 1);
        assert_eq!(limited.len(), 1);
        assert!(deferred);
        assert_eq!(r.list().len(), 2, "deferred records stay on disk");
    }

    #[test]
    fn oversized_stream_returns_typed_error_and_keeps_previous_record() {
        let (_dir, r) = store();
        r.save("same", None, b"good").unwrap();
        let error = r.save_with("same", None, |w| w.write_all(&vec![0; MAX_ENTRY_BYTES + 1]));
        assert!(matches!(error, Err(IoError::TooLarge { len, .. }) if len == MAX_ENTRY_BYTES as u64 + 1));
        assert_eq!(r.list()[0].bytes, b"good");
    }

    #[test]
    fn unreadable_record_is_deferred_without_discarding_other_records() {
        let (_dir, r) = store();
        r.save("ok", None, b"ok").unwrap();
        std::fs::create_dir(r.file("inaccessible")).unwrap();
        let (entries, deferred) = r.list_limited();
        assert!(deferred);
        assert_eq!(entries.len(), 1);
        assert!(r.file("inaccessible").exists());
    }

    #[test]
    fn save_replaces_and_discard_and_retain_remove() {
        let (_d, r) = store();
        r.save("x", None, b"one").unwrap();
        r.save("x", None, b"two").unwrap();
        r.save("y", None, b"y").unwrap();
        r.save("z", None, b"z").unwrap();
        assert_eq!(r.list().iter().find(|e| e.id == "x").unwrap().bytes, b"two");
        r.discard("y");
        r.retain(&["x".to_owned()]);
        assert_eq!(r.list().iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["x"]);
    }

    #[test]
    fn corrupt_truncated_and_foreign_files_are_preserved_not_trusted() {
        let (d, r) = store();
        r.save("good", None, b"data").unwrap();
        let dir = d.path().join("rec");
        let mut bad = std::fs::read(dir.join("good.rnr")).unwrap();
        *bad.last_mut().unwrap() ^= 1; // flip a bit in the body
        std::fs::write(dir.join("flipped.rnr"), &bad).unwrap();
        std::fs::write(dir.join("short.rnr"), b"RNR1\nx\n123").unwrap();
        std::fs::write(dir.join("foreign.rnr"), b"not a journal file").unwrap();
        std::fs::write(dir.join("ignored.txt"), b"other").unwrap();
        let ids: Vec<_> = r.list().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["good"]);
        assert!(dir.join("flipped.rnr").exists() && dir.join("short.rnr").exists() && dir.join("foreign.rnr").exists());
        assert!(dir.join("ignored.txt").exists(), "unrelated files are left alone");
    }

    #[test]
    fn ids_cannot_escape_the_directory_and_big_entries_are_refused() {
        let (d, r) = store();
        for bad in ["", "../evil", "a/b", "a b", &"x".repeat(65), "é"] {
            assert!(
                matches!(
                    r.save(bad, None, b"x"),
                    Err(IoError::Io { source, .. }) if source.kind() == io::ErrorKind::InvalidInput
                ),
                "{bad:?}"
            );
        }
        assert!(matches!(
            r.save("big", None, &vec![0u8; MAX_ENTRY_BYTES + 1]),
            Err(IoError::TooLarge { limit, .. }) if limit == MAX_ENTRY_BYTES as u64
        ));
        assert!(!d.path().join("evil.rnr").exists());
        r.discard("../x"); // must be a no-op, not a path traversal
    }

    #[cfg(unix)]
    #[test]
    fn isolated_locks_are_owner_only_and_refuse_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("recovery");
        let rec = Recovery::isolated(root.clone()).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root.join("startup.lock")), 0o600);
        assert_eq!(mode(&rec.dir.join("owner.lock")), 0o600);
        assert_eq!(mode(&root.join("legacy.lock")), 0o600);

        let abandoned = root.join("run-abandoned");
        std::fs::create_dir(&abandoned).unwrap();
        std::fs::write(abandoned.join("keep.rnr"), b"bad").unwrap();
        let target = d.path().join("outside.lock");
        std::fs::write(&target, b"").unwrap();
        std::os::unix::fs::symlink(&target, abandoned.join("owner.lock")).unwrap();
        drop(rec);

        let next = Recovery::isolated(root.clone()).unwrap();
        assert!(!next.claimed.contains_key("run-abandoned"), "symlink owner.lock must not be opened");
        drop(next);

        std::fs::remove_file(root.join("startup.lock")).unwrap();
        std::os::unix::fs::symlink(&target, root.join("startup.lock")).unwrap();
        assert!(matches!(Recovery::isolated(root), Err(IoError::NotRegular { .. })));
    }

    #[test]
    fn listing_a_missing_directory_is_empty() {
        let (_d, r) = store();
        assert!(r.list().is_empty());
        r.retain(&[]);
    }

    #[test]
    fn newlines_in_the_original_path_cannot_forge_the_format() {
        let (_d, r) = store();
        r.save("n", Some(Path::new("/a\nb")), b"body").unwrap();
        let e = &r.list()[0];
        assert_eq!(e.bytes, b"body");
        assert_eq!(e.original.as_deref(), Some(Path::new("/a b")));
    }

    #[cfg(unix)]
    #[test]
    fn the_journal_directory_and_entries_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("rec");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = Recovery::at(dir.clone());
        r.save("w1-t1", Some(Path::new("/home/me/doc.txt")), b"unsaved text").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700, "an existing wider directory is tightened");
        assert_eq!(mode(&dir.join("w1-t1.rnr")), 0o600);
    }
}
