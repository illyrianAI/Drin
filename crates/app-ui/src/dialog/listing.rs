//! The directory listing a file dialog shows: one level, capped, never recursive.

use std::path::Path;
use workspace::Entry;

/// Most entries shown for one folder (a folder with millions of files must not stall the UI).
pub const MAX_ENTRIES: usize = workspace::tree::MAX_ENTRIES;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// True when the folder holds more than `MAX_ENTRIES` entries.
    pub truncated: bool,
}

impl Listing {
    /// Folders first, then files, sorted; with `dirs_only` (folder picking) the files are left out.
    pub fn read(dir: &Path, show_hidden: bool, dirs_only: bool) -> std::io::Result<Self> {
        let (entries, truncated) = workspace::tree::list_dir_limited(dir, show_hidden, dirs_only, MAX_ENTRIES)?;
        Ok(Self { entries, truncated })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_come_first_hidden_ones_only_on_request_and_dirs_only_drops_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("b.txt"), "").unwrap();
        std::fs::write(d.path().join(".hidden"), "").unwrap();
        std::fs::create_dir(d.path().join("sub")).unwrap();
        let names = |l: &Listing| l.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&Listing::read(d.path(), false, false).unwrap()), ["sub", "b.txt"]);
        assert_eq!(names(&Listing::read(d.path(), true, false).unwrap()), ["sub", ".hidden", "b.txt"]);
        assert_eq!(names(&Listing::read(d.path(), true, true).unwrap()), ["sub"]);
    }

    #[test]
    fn a_huge_folder_is_capped_and_flagged() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..MAX_ENTRIES + 25 {
            std::fs::write(d.path().join(format!("f{i:05}")), "").unwrap();
        }
        let l = Listing::read(d.path(), false, false).unwrap();
        assert_eq!(l.entries.len(), MAX_ENTRIES);
        assert!(l.truncated);
    }

    #[test]
    fn a_missing_or_file_path_is_an_error_not_a_panic() {
        let d = tempfile::tempdir().unwrap();
        assert!(Listing::read(&d.path().join("nope"), false, false).is_err());
        std::fs::write(d.path().join("f"), "").unwrap();
        assert!(Listing::read(&d.path().join("f"), false, false).is_err());
    }
}
