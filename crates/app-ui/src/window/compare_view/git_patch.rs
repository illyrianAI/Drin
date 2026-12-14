//! Adapt a single-file Git patch to the same rows used by Drin's Compare window.

use super::{clipped, max_line_no, staging::Staging, widest_line, CompareView, Kind, Row, Source, MAX_ROWS};
use crate::{i18n::tr, panels::source_control::GitReview};
use git_companion::{join_git_path, DiffKind};

impl CompareView {
    pub fn from_git_patch(label: String, patch: String, review: Option<GitReview>) -> Result<Self, (String, String)> {
        let Some(parsed) = rows(&patch) else { return Err((label, patch)) };
        let changes = parsed.hunks.len();
        let (left_label, right_label) = match review.as_ref().map(|r| r.kind) {
            Some(DiffKind::Staged) => {
                (tr("scm.diff_head", "HEAD").into_owned(), tr("scm.diff_staged", "Staged (Index)").into_owned())
            }
            Some(DiffKind::Unstaged) => {
                (tr("scm.diff_head", "HEAD").into_owned(), tr("scm.diff_worktree", "Working Tree").into_owned())
            }
            Some(DiffKind::Untracked) => {
                (tr("scm.diff_empty", "Empty").into_owned(), tr("scm.diff_worktree", "Working Tree").into_owned())
            }
            None => (tr("compare.original", "Original").into_owned(), tr("compare.modified", "Modified").into_owned()),
        };
        let file_path = review.as_ref().map(|r| join_git_path(&r.root, &r.path));
        let hunk_rows = parsed.hunks.clone();
        let staging =
            review.filter(|_| !parsed.truncated).and_then(|review| Staging::new(review, &patch, parsed.hunks));
        let widest = widest_line(&parsed.rows);
        let max_line_no = max_line_no(&parsed.rows);
        Ok(Self {
            label,
            left_label,
            right_label,
            rows: parsed.rows,
            changes,
            truncated: parsed.truncated,
            widest,
            max_line_no,
            inline_mode: false,
            ignore_whitespace: false,
            hunk_rows,
            current_hunk: 0,
            scroll_to_row: None,
            inline_rows: Vec::new(),
            rebuilding: None,
            rebuild_error: None,
            file_path,
            source: Source::GitPatch(patch),
            staging,
        })
    }
}

struct PatchRows {
    rows: Vec<Row>,
    hunks: Vec<usize>,
    truncated: bool,
}

fn rows(patch: &str) -> Option<PatchRows> {
    let mut rows = Vec::new();
    let mut hunks = Vec::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut hunk = None;
    for line in patch.split_terminator('\n') {
        if line.starts_with("diff --git ") && hunk.is_some() {
            return None;
        }
        if let Some(range) = line.strip_prefix("@@ -") {
            if let Some((old, new)) = hunk {
                if !complete(old, new) {
                    return None;
                }
                flush(&mut rows, &mut removed, &mut added);
            }
            if rows.len() >= MAX_ROWS {
                return Some(PatchRows { rows, hunks, truncated: true });
            }
            hunks.push(rows.len());
            let header = clipped(line.strip_suffix('\r').unwrap_or(line));
            rows.push(Row { kind: Kind::Gap, old_no: None, new_no: None, old: header, new: String::new() });
            let (old, rest) = range.split_once(" +")?;
            let (new, _) = rest.split_once(" @@")?;
            hunk = Some((span(old)?, span(new)?));
            continue;
        }
        let Some((old, new)) = &mut hunk else { continue };
        if rows.len() + removed.len().max(added.len()) >= MAX_ROWS {
            flush(&mut rows, &mut removed, &mut added);
            rows.truncate(MAX_ROWS);
            return Some(PatchRows { rows, hunks, truncated: true });
        }
        if let Some(text) = line.strip_prefix('-') {
            removed.push((next(old)?, clipped(text.strip_suffix('\r').unwrap_or(text))));
        } else if let Some(text) = line.strip_prefix('+') {
            added.push((next(new)?, clipped(text.strip_suffix('\r').unwrap_or(text))));
        } else if let Some(text) = line.strip_prefix(' ') {
            flush(&mut rows, &mut removed, &mut added);
            let text = clipped(text.strip_suffix('\r').unwrap_or(text));
            rows.push(Row {
                kind: Kind::Same,
                old_no: Some(next(old)?),
                new_no: Some(next(new)?),
                old: text.clone(),
                new: text,
            });
        } else if line != "\\ No newline at end of file" {
            return None;
        }
    }
    let (old, new) = hunk?;
    if !complete(old, new) {
        return None;
    }
    flush(&mut rows, &mut removed, &mut added);
    let truncated = rows.len() > MAX_ROWS;
    rows.truncate(MAX_ROWS);
    Some(PatchRows { rows, hunks, truncated })
}

fn span(value: &str) -> Option<(usize, usize)> {
    let (start, len) = value.split_once(',').unwrap_or((value, "1"));
    let start = start.parse::<usize>().ok()?;
    let len = len.parse::<usize>().ok()?;
    (start != 0 || len == 0).then_some(())?;
    Some((start, start.checked_add(len)?))
}

fn next(span: &mut (usize, usize)) -> Option<usize> {
    if span.0 >= span.1 {
        return None;
    }
    let line = span.0;
    span.0 += 1;
    Some(line)
}

fn complete(old: (usize, usize), new: (usize, usize)) -> bool {
    old.0 == old.1 && new.0 == new.1
}

fn flush(rows: &mut Vec<Row>, removed: &mut Vec<(usize, String)>, added: &mut Vec<(usize, String)>) {
    let count = removed.len().max(added.len());
    let (mut removed, mut added) = (removed.drain(..), added.drain(..));
    for _ in 0..count {
        let old = removed.next();
        let new = added.next();
        rows.push(Row {
            kind: match (&old, &new) {
                (Some(_), Some(_)) => Kind::Changed,
                (Some(_), None) => Kind::Removed,
                _ => Kind::Added,
            },
            old_no: old.as_ref().map(|(n, _)| *n),
            new_no: new.as_ref().map(|(n, _)| *n),
            old: old.map(|(_, s)| s).unwrap_or_default(),
            new: new.map(|(_, s)| s).unwrap_or_default(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_patch_hunks_with_git_line_numbers() {
        let patch = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -8,2 +8,3 @@ fn a\n context\n-old\n+new\n+extra\n@@ -20 +21 @@\n-one\n+two\n\\ No newline at end of file\n";
        let parsed = rows(patch).unwrap();
        assert_eq!(parsed.hunks, [0, 4]);
        assert!(!parsed.truncated);
        let rows = parsed.rows;
        assert_eq!(rows[0].old, "@@ -8,2 +8,3 @@ fn a");
        assert_eq!(rows[1].old_no, Some(8));
        assert_eq!(rows[2].kind, Kind::Changed);
        assert_eq!((&*rows[2].old, &*rows[2].new), ("old", "new"));
        assert_eq!(rows[3].new_no, Some(10));
        assert_eq!(rows[4].kind, Kind::Gap);
        assert_eq!(rows[4].old, "@@ -20 +21 @@");
        assert_eq!(rows[5].new_no, Some(21));
    }

    #[test]
    fn exact_line_counts_are_required_and_binary_patches_fall_back() {
        assert!(rows("@@ -0,0 +1 @@\n+new\n").is_some());
        assert!(rows("@@ -0,0 +1 @@\n").is_none());
        assert!(rows("Binary files a/p and b/p differ\n").is_none());
        assert!(rows("@@ -1 +1 @@\n-a\n+b\ndiff --git a/b b/b\n").is_none());
        assert!(rows("@@ -1 +0,1 @@\n-a\n+b\n").is_none());
    }
}
