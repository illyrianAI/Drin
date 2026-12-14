//! One immutable private base plus one atomic splice. No patch chain, in-place writes or
//! dependency on the user's file. Normal full saves supersede both files.
use super::*;
use crate::FileStamp;

pub(super) const MAGIC: &[u8] = b"RNS1\n";
const HEADER: usize = 20;
const LIMIT: usize = 256 * 1024;
pub(super) const MAX_PATCH: usize = LIMIT + HEADER;
pub struct Checkpoint {
    id: String,
    base: PathBuf,
    stamp: FileStamp,
    hash: u64,
}

impl Recovery {
    /// Creates a new private base without replacing an earlier generation. Publish the
    /// manifest last. The caller can always fall back to a normal single-file record.
    pub fn checkpoint(
        &self,
        id: &str,
        original: Option<&Path>,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> IoResult<Checkpoint> {
        self.prepare(id)?;
        let base = self.dir.join(format!("{id}.base"));
        let mut hash = HASH_START;
        let stamp = files::write_private_no_replace_with(&base, |w| {
            let mut stream = JournalWriter { inner: w, remaining: MAX_ENTRY_BYTES, hash: HASH_START };
            write(&mut stream)?;
            stream.flush()?;
            hash = stream.hash;
            Ok(())
        })
        .map_err(journal_error)?
        .ok_or_else(|| IoError::io(base.clone(), io::Error::other("missing recovery base stamp")))?;
        let handle = Checkpoint { id: id.to_owned(), base, stamp, hash };
        if let Err(error) = self.splice(&handle, original, 0..0, &[]) {
            OwnedBase(handle.base, handle.stamp).remove_if_unchanged();
            return Err(error);
        }
        Ok(handle)
    }

    /// Replace a range of the original checkpoint. A stale or missing base must
    /// never acknowledge a new revision. Lengths are checked again during replay.
    pub fn splice(
        &self,
        handle: &Checkpoint,
        original: Option<&Path>,
        range: std::ops::Range<usize>,
        insert: &[u8],
    ) -> IoResult<()> {
        let len = handle.stamp.len as usize;
        if handle.base != self.dir.join(format!("{}.base", handle.id))
            || range.start > range.end
            || range.end > len
            || insert.len() > LIMIT
            || len > MAX_ENTRY_BYTES
            || len - range.len() + insert.len() > MAX_ENTRY_BYTES
            || base_stamp(&handle.base) != Some(handle.stamp)
        {
            return Err(IoError::io(handle.base.clone(), io::Error::other("invalid recovery base or patch")));
        }
        self.write_record(&handle.id, original, MAGIC, |out| {
            out.write_all(&handle.hash.to_le_bytes())?;
            for n in [len, range.start, range.end] {
                out.write_all(&(n as u32).to_le_bytes())?;
            }
            out.write_all(insert)
        })
    }
}

pub(super) struct OwnedBase(PathBuf, FileStamp);

fn base_stamp(path: &Path) -> Option<FileStamp> {
    FileStamp::from_metadata(&std::fs::symlink_metadata(path).ok()?)
}

impl OwnedBase {
    pub(super) fn remove_if_unchanged(self) {
        let Self(path, expected) = self;
        if base_stamp(&path) == Some(expected) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A sidecar name alone does not establish ownership. Require a verified splice
/// manifest referencing a regular base of the declared length. Never follow links.
pub(super) fn owned_base(record: &Path) -> Option<OwnedBase> {
    let path = record.with_extension("base");
    let stamp = base_stamp(&path)?;
    let (data, _) = files::read_nofollow_with(record, (MAX_PATCH + 4096) as u64, |r, n| {
        let mut data = vec![0; n as usize];
        r.read_exact(&mut data)?;
        Ok(data)
    })
    .ok()?;
    let (magic, _, patch) = record_body(&data)?;
    if magic != MAGIC {
        return None;
    }
    let (_, len, _, _) = patch_header(patch)?;
    (stamp.len == len as u64).then_some(OwnedBase(path, stamp))
}

fn patch_header(patch: &[u8]) -> Option<(u64, usize, usize, usize)> {
    let (head, insert) = patch.split_at_checked(HEADER)?;
    let hash = u64::from_le_bytes(head[..8].try_into().ok()?);
    let num = |p: usize| Some(u32::from_le_bytes(head[p..p + 4].try_into().ok()?) as usize);
    let (len, start, end) = (num(8)?, num(12)?, num(16)?);
    if len > MAX_ENTRY_BYTES || start > end || end > len || insert.len() > LIMIT {
        return None;
    }
    if len - (end - start) + insert.len() > MAX_ENTRY_BYTES {
        return None;
    }
    Some((hash, len, start, end))
}

pub(super) fn replay(dir: &Path, id: &str, patch: &[u8], remaining: usize) -> Option<Vec<u8>> {
    let (hash, len, start, end) = patch_header(patch)?;
    let insert = &patch[HEADER..];
    let size = len - (end - start) + insert.len();
    if len.max(size) > remaining {
        return None;
    }
    let path = dir.join(format!("{id}.base"));
    let (mut bytes, _) = files::read_nofollow_with(&path, len as u64, |r, n| {
        if n != len as u64 {
            return Err(io::Error::other("invalid checkpoint size"));
        }
        let mut data = vec![0; len.max(size)];
        r.read_exact(&mut data[..len])?;
        data.truncate(len);
        Ok(data)
    })
    .ok()?;
    if bytes.len() != len || checksum(&bytes) != hash {
        return None;
    }
    bytes.resize(len.max(size), 0);
    bytes.copy_within(end..len, start + insert.len());
    bytes[start..start + insert.len()].copy_from_slice(insert);
    bytes.truncate(size);
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn splice_rejects_a_symlink_even_when_the_target_stamp_matches() {
        let dir = tempfile::tempdir().unwrap();
        let active = dir.path().join("active");
        let moved = dir.path().join("moved");
        let store = Recovery::at(active.clone());
        let handle = store.checkpoint("t1", None, |out| out.write_all(b"abc")).unwrap();
        // Moving the directory leaves the file's ctime unchanged.
        std::fs::rename(&active, &moved).unwrap();
        std::fs::create_dir(&active).unwrap();
        std::os::unix::fs::symlink(moved.join("t1.base"), &handle.base).unwrap();
        assert_eq!(FileStamp::of(&handle.base), Some(handle.stamp));
        assert!(store.splice(&handle, None, 0..1, b"z").is_err());
        store.save("t1", None, b"zbc").unwrap();
        assert_eq!(store.list()[0].bytes, b"zbc");
        assert_eq!(std::fs::read(moved.join("t1.base")).unwrap(), b"abc");
    }

    #[test]
    fn failed_checkpoint_does_not_claim_an_unrelated_base_on_fallback_or_discard() {
        let dir = tempfile::tempdir().unwrap();
        let r = Recovery::at(dir.path().to_owned());
        let foreign = dir.path().join("t1.base");
        std::fs::write(&foreign, b"keep").unwrap();
        assert!(r.checkpoint("t1", None, |out| out.write_all(b"data")).is_err());
        r.save("t1", None, b"full").unwrap();
        assert_eq!(std::fs::read(&foreign).unwrap(), b"keep");
        r.discard("t1");
        assert_eq!(std::fs::read(&foreign).unwrap(), b"keep");
    }

    #[test]
    fn splices_always_apply_to_verified_original_and_full_save_compacts() {
        let dir = tempfile::tempdir().unwrap();
        let r = Recovery::at(dir.path().join("r"));
        let base = r.checkpoint("t1", None, |w| w.write_all(b"abcdef")).unwrap();
        assert_eq!(r.list()[0].bytes, b"abcdef");
        r.splice(&base, None, 1..4, b"X").unwrap();
        assert_eq!(r.list()[0].bytes, b"aXef");
        r.splice(&base, None, 2..2, b"12345").unwrap();
        assert_eq!(r.list()[0].bytes, b"ab12345cdef");
        assert!(r.splice(&base, None, 0..7, b"").is_err());
        assert!(r.checkpoint("t1", None, |w| w.write_all(b"bad")).is_err());
        assert_eq!(r.list()[0].bytes, b"ab12345cdef");
        r.save("t1", None, b"full").unwrap();
        assert!(!base.base.exists());
        assert!(r.splice(&base, None, 0..1, b"bad").is_err());
        assert_eq!(r.list()[0].bytes, b"full");
    }
    #[test]
    fn checkpoint_corruption_and_restore_limits_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let r = Recovery::at(dir.path().join("r"));
        let base = r.checkpoint("t2", None, |w| w.write_all(&[42; 8192])).unwrap();
        assert!(r.list_budget(4096, 10).0.is_empty());
        std::fs::write(&base.base, [43; 8192]).unwrap();
        assert!(r.list().is_empty());
        r.discard("t2");
        assert!(!base.base.exists());
    }
}
