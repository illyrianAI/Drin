//! Output parsing and path/object validation for Git companion responses.

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use super::{conflict, Commit, RepositoryKey, Status, MAX_CHANGES};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::path::PathBuf;

pub(super) fn safe_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    escaped
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn parse_status(data: &[u8], repository: RepositoryKey, worktree_root: PathBuf) -> Result<Status, String> {
    let mut result = Status {
        repository,
        worktree_root,
        merge: None,
        branch: String::new(),
        head: None,
        ahead: 0,
        behind: 0,
        changes: Vec::new(),
        truncated: false,
    };
    let data = data.strip_suffix(&[0]).ok_or("Git returned an incomplete status response")?;
    let mut records = data.split(|byte| *byte == 0);
    // Git -z emits every header and every path as a NUL-terminated field.
    while let Some(record) = records.next() {
        if let Some(branch) = record.strip_prefix(b"# branch.head ") {
            result.branch = safe_text(&String::from_utf8_lossy(branch));
            continue;
        }
        if let Some(head) = record.strip_prefix(b"# branch.oid ") {
            result.head = std::str::from_utf8(head).ok().filter(|id| valid_id(id)).map(str::to_owned);
            continue;
        }
        if let Some(ab) = record.strip_prefix(b"# branch.ab ") {
            if let Ok(text) = std::str::from_utf8(ab) {
                let mut parts = text.split_ascii_whitespace();
                if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
                    if let (Some(ahead), Some(behind)) = (
                        a.strip_prefix('+').and_then(|s| s.parse::<u32>().ok()),
                        b.strip_prefix('-').and_then(|s| s.parse::<u32>().ok()),
                    ) {
                        result.ahead = ahead;
                        result.behind = behind;
                    }
                }
            }
            continue;
        }
        if record.starts_with(b"# ") {
            continue;
        }
        let bad = || "Git returned an invalid status record".to_owned();
        let kind = *record.first().ok_or_else(bad)?;
        let fields = match kind {
            b'1' => 8,
            b'2' => 9,
            b'u' => 10,
            b'?' => 1,
            _ => return Err(bad()),
        };
        let mut columns = record.splitn(fields + 1, |b| *b == b' ');
        let _ = columns.next();
        let (index, worktree) = if kind == b'?' {
            (b'.', b'?')
        } else {
            let [index, worktree] = columns.next().ok_or_else(bad)? else { return Err(bad()) };
            (*index, *worktree)
        };
        let (path, conflict) = if kind == b'u' {
            let data: Vec<_> = columns.collect();
            let &[_, mode1, mode2, mode3, _, id1, id2, id3, path] = data.as_slice() else { return Err(bad()) };
            let entries = [(mode1, id1, b'1'), (mode2, id2, b'2'), (mode3, id3, b'3')];
            (path, Some(conflict::fingerprint(entries.into_iter().filter(|(mode, _, _)| *mode != b"000000"))?))
        } else {
            (columns.nth(fields - if kind == b'?' { 1 } else { 2 }).ok_or_else(bad)?, None)
        };
        let directory = kind == b'?' && path.ends_with(b"/");
        let path = if directory { path.strip_suffix(b"/").ok_or_else(bad)? } else { path };
        if !valid_path(path) {
            return Err(bad());
        }
        if kind == b'2' {
            let _original = records.next().filter(|p| valid_path(p)).ok_or_else(bad)?;
        }
        if result.changes.len() >= MAX_CHANGES {
            result.truncated = true;
            break;
        }
        result.changes.push(super::Change {
            path: path.to_vec(),
            index,
            worktree,
            conflicted: kind == b'u',
            conflict,
            untracked: kind == b'?',
            repository: directory,
        });
    }
    if result.branch.is_empty() {
        return Err("Git returned no branch information".into());
    }
    Ok(result)
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn valid_path(path: &[u8]) -> bool {
    if path.is_empty() || path.len() > 4096 || path.contains(&0) || path.contains(&b'\\') {
        return false;
    }
    if path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':' {
        return false;
    }
    path.split(|b| *b == b'/').all(|part| !matches!(part, b"" | b"." | b"..") && !part.eq_ignore_ascii_case(b".git"))
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn parse_history(data: &[u8]) -> Result<Vec<Commit>, String> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let bad = || "Git returned an invalid history record".to_owned();
    let data = data.strip_suffix(&[0]).ok_or_else(bad)?;
    let mut fields = data.split(|byte| *byte == 0);
    let mut commits = Vec::new();
    while let Some(id) = fields.next() {
        let id = std::str::from_utf8(id).ok().filter(|s| valid_id(s)).ok_or_else(bad)?;
        let parent_ids = std::str::from_utf8(fields.next().ok_or_else(bad)?).map_err(|_| bad())?;
        let mut parents = Vec::new();
        for parent in parent_ids.split_ascii_whitespace() {
            if !valid_id(parent) || parents.len() >= 32 {
                return Err(bad());
            }
            parents.push(parent.to_owned());
        }
        let mut text = || fields.next().map(|b| safe_text(&String::from_utf8_lossy(b))).ok_or_else(bad);
        let author = text()?;
        let date = text()?;
        let summary = text()?;
        let raw_refs = text()?;
        let refs = parse_ref_decorations(&raw_refs);
        commits.push(Commit { id: id.to_owned(), parents, author, date, summary, refs });
        if commits.len() > 100 {
            return Err(bad());
        }
    }
    Ok(commits)
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn parse_ref_decorations(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let item = part.trim();
        if item.is_empty() || item == "HEAD" {
            continue;
        }
        let cleaned = item.strip_prefix("HEAD -> ").unwrap_or(item);
        if !cleaned.is_empty() && !out.iter().any(|existing| existing == cleaned) {
            out.push(cleaned.to_owned());
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn parse_commit_files(data: &[u8]) -> Result<Vec<super::CommitFile>, String> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let bad = || "Git returned an invalid commit file list".to_owned();
    let data = data.strip_suffix(&[0]).unwrap_or(data);
    let mut fields = data.split(|byte| *byte == 0);
    let mut files = Vec::new();
    while let Some(status_bytes) = fields.next() {
        if status_bytes.is_empty() {
            continue;
        }
        let status = status_bytes[0];
        if !matches!(status, b'A' | b'M' | b'D' | b'R' | b'C' | b'T' | b'U' | b'X' | b'B') {
            return Err(bad());
        }
        let (path, old_path) = if matches!(status, b'R' | b'C') {
            let old = fields.next().ok_or_else(bad)?;
            let new = fields.next().ok_or_else(bad)?;
            if !valid_path(old) || !valid_path(new) {
                return Err(bad());
            }
            (new.to_vec(), Some(old.to_vec()))
        } else {
            let path = fields.next().ok_or_else(bad)?;
            if !valid_path(path) {
                return Err(bad());
            }
            (path.to_vec(), None)
        };
        files.push(super::CommitFile { status, path, old_path });
        if files.len() >= 2048 {
            break;
        }
    }
    Ok(files)
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn valid_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn parse_blame_line(data: &[u8]) -> Option<super::LineBlame> {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines();
    let oid = lines.next()?.split(' ').next()?;
    if !valid_id(oid) {
        return None;
    }
    if oid.bytes().all(|b| b == b'0') {
        return Some(super::LineBlame {
            commit: None,
            author: "Not committed yet".into(),
            date: String::new(),
            summary: "Uncommitted change".into(),
        });
    }
    let mut author = String::new();
    let mut date = String::new();
    let mut summary = String::new();
    for line in lines {
        if line.starts_with('\t') {
            break;
        }
        if let Some(value) = line.strip_prefix("author ") {
            author = safe_text(value);
        } else if let Some(value) = line.strip_prefix("author-time ") {
            if let Ok(secs) = value.trim().parse::<i64>() {
                date = format_unix_date(secs);
            }
        } else if let Some(value) = line.strip_prefix("summary ") {
            summary = safe_text(value);
        }
    }
    Some(super::LineBlame { commit: Some(oid[..7].to_owned()), author, date, summary })
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn format_unix_date(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

#[cfg(all(test, any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn parses_committed_uncommitted_and_invalid_porcelain_blame() {
        let oid = "a".repeat(40);
        let raw = format!("{oid} 1 1 1\nauthor Jane\x07Doe\nauthor-time 1709164800\nsummary Fix bug\n\tlet x = 1;\n");
        let blame = parse_blame_line(raw.as_bytes()).unwrap();
        assert_eq!(blame.commit.as_deref(), Some("aaaaaaa"));
        assert_eq!(blame.author, r"Jane\u{7}Doe");
        assert_eq!(blame.date, "2024-02-29");
        assert_eq!(blame.summary, "Fix bug");

        let zero = format!("{} 1 1 1\nauthor Not Committed Yet\n\tx\n", "0".repeat(40));
        let uncommitted = parse_blame_line(zero.as_bytes()).unwrap();
        assert_eq!((uncommitted.commit, uncommitted.author.as_str()), (None, "Not committed yet"));

        assert_eq!(format_unix_date(0), "1970-01-01");
        assert!(parse_blame_line(b"not-a-hash 1 1\n").is_none());
    }

    #[test]
    fn parses_status_branch_ahead_behind() {
        let key = RepositoryKey { worktree: (1, 1), git_dir: (1, 2), common_dir: (1, 2) };
        let raw = format!(
            "# branch.oid {}\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +3 -2\0",
            "a".repeat(40)
        );
        let status = parse_status(raw.as_bytes(), key.clone(), PathBuf::from("/repo")).unwrap();
        assert_eq!(status.branch, "main");
        assert_eq!(status.ahead, 3);
        assert_eq!(status.behind, 2);

        // Missing or malformed branch.ab defaults cleanly to 0/0.
        let malformed = b"# branch.head dev\0# branch.ab bad values\0";
        let status = parse_status(malformed, key, PathBuf::from("/repo")).unwrap();
        assert_eq!((status.ahead, status.behind), (0, 0));
    }

    #[test]
    fn parses_history_refs_and_commit_files() {
        let oid = "b".repeat(40);
        let raw = format!("{oid}\0\0Dev\02026-01-01\0Initial\0HEAD -> main, origin/main, tag: v1.0\0");
        let commits = parse_history(raw.as_bytes()).unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].refs, vec!["main", "origin/main", "tag: v1.0"]);

        let files_raw = b"M\0src/main.rs\0A\0README.md\0R100\0old.txt\0new.txt\0";
        let files = parse_commit_files(files_raw).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!((files[0].status, files[0].label().as_str()), (b'M', "src/main.rs"));
        assert_eq!((files[1].status, files[1].label().as_str()), (b'A', "README.md"));
        assert_eq!(files[2].status, b'R');
        assert_eq!(files[2].label(), "new.txt");
        assert_eq!(files[2].old_path.as_deref(), Some(b"old.txt".as_slice()));

        assert!(parse_commit_files(b"M\0../escape.rs\0").is_err());
    }

    #[test]
    fn valid_path_valid_id_and_safe_text_reject_hostile_inputs() {
        // valid_path accepts clean repo-relative paths including leading-dash filenames.
        for good in [b"a.txt".as_slice(), b"dir/sub/file.rs", b"--exec=evil", b"-u.txt", b".gitignore", b"a/.github/ci"]
        {
            assert!(valid_path(good), "expected valid_path to accept {:?}", String::from_utf8_lossy(good));
        }
        let max_len = vec![b'a'; 4096];
        let over_len = vec![b'a'; 4097];
        assert!(valid_path(&max_len));
        assert!(!valid_path(&over_len));

        for bad in [
            b"".as_slice(),
            b"../outside.txt",
            b"a/../../b",
            b"a/./b",
            b".",
            b"..",
            b"/etc/passwd",
            b"dir/",
            b"a//b",
            b"file\0name",
            b".git/config",
            b"sub/.GIT/HEAD",
            b"..\\outside.txt",
            b"a\\..\\..\\b",
            b".git\\config",
            b"C:/Windows/win.ini",
            b"C:relative.txt",
        ] {
            assert!(!valid_path(bad), "expected valid_path to reject {:?}", String::from_utf8_lossy(bad));
        }

        // valid_id accepts 40-char SHA-1 and 64-char SHA-256 hex, rejects everything else.
        assert!(valid_id("0123456789abcdefABCDEF0123456789abcdef01"));
        assert!(valid_id(&"a".repeat(64)));
        for bad in ["", &"a".repeat(39), &"a".repeat(41), &"a".repeat(63), &"a".repeat(65), &"g".repeat(40)] {
            assert!(!valid_id(bad), "expected valid_id to reject {bad:?}");
        }

        // safe_text escapes control characters and Unicode bidi overrides, preserves normal text.
        assert_eq!(safe_text("plain-file_1.rs"), "plain-file_1.rs");
        assert_eq!(safe_text("a\nb\tc\x07\x1b"), r"a\nb\tc\u{7}\u{1b}");
        assert_eq!(safe_text("hi\u{202e}txt"), r"hi\u{202e}txt");
        assert_eq!(safe_text("a\u{2066}b\u{2069}"), r"a\u{2066}b\u{2069}");
    }
}
