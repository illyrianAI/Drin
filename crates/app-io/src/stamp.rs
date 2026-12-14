//! Cheap change detection using metadata from the opened file, including identity where available.

use std::{path::Path, time::SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    creation_time: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalChange {
    Unchanged,
    Modified,
    Deleted,
}

impl FileStamp {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Self::from_metadata(&meta)
    }

    pub fn from_metadata(meta: &std::fs::Metadata) -> Option<Self> {
        if !meta.is_file() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(windows)]
            creation_time: meta.creation_time(),
        })
    }

    /// Compares the file on disk with the stamp taken when we last read or wrote it.
    pub fn check(path: &Path, known: Option<FileStamp>) -> ExternalChange {
        match (Self::of(path), known) {
            (None, _) => ExternalChange::Deleted,
            (Some(now), Some(then)) if now == then => ExternalChange::Unchanged,
            (Some(_), None) => ExternalChange::Modified,
            (Some(_), Some(_)) => ExternalChange::Modified,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn detects_modify_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one").unwrap();
        let stamp = FileStamp::of(&path);
        assert_eq!(FileStamp::check(&path, stamp), ExternalChange::Unchanged);

        std::fs::write(&path, "one-two").unwrap();
        assert_eq!(FileStamp::check(&path, stamp), ExternalChange::Modified);

        // Changing mtime on a same-length file must register as Modified before deletion.
        let same_len_stamp = FileStamp::of(&path);
        assert_eq!(FileStamp::check(&path, same_len_stamp), ExternalChange::Unchanged);
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        drop(f);
        assert_eq!(FileStamp::check(&path, same_len_stamp), ExternalChange::Modified);

        std::fs::remove_file(&path).unwrap();
        assert_eq!(FileStamp::check(&path, same_len_stamp), ExternalChange::Deleted);
        std::fs::write(&path, "new file").unwrap();
        assert_eq!(FileStamp::check(&path, None), ExternalChange::Modified);
    }

    #[test]
    fn directory_metadata_yields_no_file_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let meta = std::fs::metadata(dir.path()).unwrap();
        assert_eq!(FileStamp::from_metadata(&meta), None);
        assert_eq!(FileStamp::of(dir.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn unix_detects_same_len_same_mtime_inode_swap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        let swap = dir.path().join("b.txt");
        let fixed_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::write(&path, "abc").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(fixed_time).unwrap();
        let before = FileStamp::of(&path).unwrap();

        std::fs::write(&swap, "xyz").unwrap();
        std::fs::File::options().write(true).open(&swap).unwrap().set_modified(fixed_time).unwrap();
        std::fs::rename(&swap, &path).unwrap();

        assert_eq!(FileStamp::check(&path, Some(before)), ExternalChange::Modified);
    }
}
