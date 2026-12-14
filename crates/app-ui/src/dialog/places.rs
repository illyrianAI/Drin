//! The places column and the per-row facts (size, modified time) of the file dialog. Pure helpers, no drawing.

use crate::i18n::tr;
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Folders worth jumping to: the home folder and its usual children that exist, then the file system root.
pub fn places(home: Option<&Path>, is_dir: impl Fn(&Path) -> bool) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    if let Some(home) = home.filter(|h| is_dir(h)) {
        out.push((tr("dialog.place.home", "Home").into_owned(), home.to_owned()));
        for (dir_name, key) in [
            ("Documents", "dialog.place.documents"),
            ("Desktop", "dialog.place.desktop"),
            ("Downloads", "dialog.place.downloads"),
        ] {
            let dir = home.join(dir_name);
            if is_dir(&dir) {
                out.push((tr(key, dir_name).into_owned(), dir));
            }
        }
    }
    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let drive = format!("{}:\\", letter as char);
            let path = PathBuf::from(&drive);
            if is_dir(&path) {
                out.push((drive, path));
            }
        }
    }
    #[cfg(not(windows))]
    {
        out.push((tr("dialog.place.filesystem", "File system").into_owned(), PathBuf::from("/")));
    }
    out
}

/// The current user's home folder from the environment.
pub fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"].iter().find_map(std::env::var_os).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// What the list shows besides the name. Read once per drawn row and cached per folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Meta {
    pub size: Option<u64>,
    /// Seconds since the Unix epoch.
    pub modified: Option<u64>,
}

pub fn read_meta(path: &Path) -> Meta {
    let Ok(m) = std::fs::metadata(path) else { return Meta::default() };
    Meta {
        size: m.is_file().then_some(m.len()),
        modified: m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
    }
}

pub fn format_size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0),
    }
}

/// `YYYY-MM-DD HH:MM` in UTC (the standard library has no time-zone support and no date dependency is added).
pub fn format_modified(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil-from-days, valid for the whole Unix era.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_list_only_folders_that_exist() {
        let home = Path::new("/home/ada");
        let exists = |p: &Path| {
            p == home
                || p == home.join("Documents")
                || p == home.join("Downloads")
                || (cfg!(windows) && p == Path::new("C:\\"))
        };
        let names: Vec<_> = places(Some(home), exists).into_iter().map(|(n, _)| n).collect();
        #[cfg(windows)]
        assert_eq!(names, ["Home", "Documents", "Downloads", "C:\\"]);
        #[cfg(not(windows))]
        assert_eq!(names, ["Home", "Documents", "Downloads", "File system"]);
        let none: Vec<_> =
            places(None, |p| cfg!(not(windows)) || p == Path::new("C:\\")).into_iter().map(|(n, _)| n).collect();
        #[cfg(windows)]
        assert_eq!(none, ["C:\\"]);
        #[cfg(not(windows))]
        assert_eq!(none, ["File system"]);
    }

    #[test]
    fn modified_times_and_sizes_are_formatted() {
        assert_eq!(format_modified(0), "1970-01-01 00:00");
        assert_eq!(format_modified(1_000_000_000), "2001-09-09 01:46");
        assert_eq!(format_modified(1_764_079_320), "2025-11-25 14:02");
        assert_eq!(format_modified(951_782_400 + 3600 * 23 + 59 * 60), "2000-02-29 23:59", "leap day");
        assert_eq!(format_size(46), "46 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1_048_576), "5.0 MB");
        assert_eq!(format_size(3 * 1_073_741_824), "3.0 GB");
    }

    #[test]
    fn meta_reports_file_size_but_none_for_folders_and_nothing_for_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        assert_eq!(read_meta(&file).size, Some(5));
        assert!(read_meta(&file).modified.is_some());
        assert_eq!(read_meta(dir.path()).size, None);
        assert_eq!(read_meta(&dir.path().join("missing")), Meta::default());
    }
}
