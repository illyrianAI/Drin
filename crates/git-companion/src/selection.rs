//! Read Git's single-file unified patch and project a selection onto the target index.

use serde::{Deserialize, Serialize};

pub const MAX_SELECTED_LINES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLine {
    Old(usize),
    New(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSelection {
    Hunk(usize),
    Lines(Vec<DiffLine>),
}

/// Returns the number of hunks if the comparison is suitable for partial staging.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub fn hunk_count(patch: &str) -> Option<usize> {
    Some(Patch::parse(patch)?.hunks.len())
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
struct Patch<'a> {
    header: &'a str,
    old_path: &'a str,
    new_path: &'a str,
    mode: Option<&'a str>,
    hunks: Vec<Hunk<'a>>,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
struct Hunk<'a> {
    old: Range,
    new: Range,
    lines: Vec<&'a str>,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[derive(Clone, Copy)]
struct Range {
    anchor: usize,
    count: usize,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
impl Range {
    fn parse(text: &str) -> Option<Self> {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let start = start.parse::<usize>().ok()?;
        let count = count.parse::<usize>().ok()?;
        let anchor = if count == 0 { start } else { start.checked_sub(1)? };
        anchor.checked_add(count)?;
        Some(Self { anchor, count })
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
impl<'a> Patch<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        if !text.ends_with('\n') || text.contains('\0') {
            return None;
        }
        let mut lines = text.split_terminator('\n');
        let header = lines.next()?.strip_prefix("diff --git ")?;
        let mut structural = None;
        let mut mode = None;
        let old_path = loop {
            let line = lines.next()?;
            if let Some(path) = line.strip_prefix("--- ") {
                break path;
            }
            if let Some(value) = line.strip_prefix("new file mode ").or_else(|| line.strip_prefix("deleted file mode "))
            {
                if structural.replace(value).is_some() {
                    return None;
                }
            } else {
                // Mode changes, renames, binary patches, and other structural changes use whole-file actions.
                let index = line.strip_prefix("index ")?;
                if let Some((_, value)) = index.split_once(' ') {
                    mode = Some(value);
                }
            }
        };
        let new_path = lines.next()?.strip_prefix("+++ ")?;
        let missing = old_path == "/dev/null" || new_path == "/dev/null";
        if missing != structural.is_some()
            || old_path == "/dev/null" && new_path == "/dev/null"
            || !matches!(mode.or(structural), Some("100644" | "100755"))
        {
            return None;
        }
        let mut hunks = Vec::new();
        for line in lines {
            if let Some(range) = line.strip_prefix("@@ -") {
                let (old, after) = range.split_once(" +")?;
                let (new, _) = after.split_once(" @@")?;
                hunks.push(Hunk { old: Range::parse(old)?, new: Range::parse(new)?, lines: Vec::new() });
            } else if matches!(line.as_bytes().first(), Some(b' ' | b'+' | b'-'))
                || line == "\\ No newline at end of file"
            {
                hunks.last_mut()?.lines.push(line);
            } else {
                return None;
            }
        }
        if hunks.is_empty() || missing && hunks.len() != 1 {
            return None;
        }
        for hunk in &hunks {
            let old = hunk.lines.iter().filter(|line| line.starts_with([' ', '-'])).count();
            let new = hunk.lines.iter().filter(|line| line.starts_with([' ', '+'])).count();
            if old != hunk.old.count || new != hunk.new.count {
                return None;
            }
        }
        Some(Self { header, old_path, new_path, mode: structural, hunks })
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn selected_patch(text: &str, selection: DiffSelection, reverse: bool) -> Option<String> {
    use std::{collections::BTreeSet, fmt::Write};

    let patch = Patch::parse(text)?;
    let (whole, mut requested) = match selection {
        DiffSelection::Hunk(i) if i < patch.hunks.len() => (Some(i), BTreeSet::new()),
        DiffSelection::Lines(lines) if !lines.is_empty() && lines.len() <= MAX_SELECTED_LINES => {
            (None, lines.into_iter().collect())
        }
        _ => return None,
    };
    let (base, target) = if reverse { (patch.new_path, patch.old_path) } else { (patch.old_path, patch.new_path) };
    let mut body = String::new();
    let mut delta = 0isize;
    let mut remove = false;
    for (i, hunk) in patch.hunks.iter().enumerate() {
        let origin = if reverse { hunk.new } else { hunk.old };
        let mut old_number = hunk.old.anchor;
        let mut new_number = hunk.new.anchor;
        let mut projected = String::new();
        let mut new_count = 0usize;
        let mut changed = false;
        let mut previous = None;
        let mut ends_without_newline = false;
        for line in &hunk.lines {
            let marker = *line.as_bytes().first()?;
            if marker == b'\\' {
                if let Some(marker) = previous.take() {
                    ends_without_newline |= marker != b'-';
                    writeln!(projected, "{line}").ok()?;
                }
                continue;
            }
            if marker != b'+' {
                old_number += 1;
            }
            if marker != b'-' {
                new_number += 1;
            }
            let selected = whole == Some(i)
                || match marker {
                    b'-' => requested.remove(&DiffLine::Old(old_number)),
                    b'+' => requested.remove(&DiffLine::New(new_number)),
                    _ => false,
                };
            let directional = match (reverse, marker) {
                (true, b'-') => b'+',
                (true, b'+') => b'-',
                _ => marker,
            };
            let marker = match (selected, directional) {
                (false, b'+') => None,
                (false, b'-') => Some(b' '),
                _ => Some(directional),
            };
            previous = marker;
            if let Some(marker) = marker {
                // Leaving an unterminated line in the file cannot silently concatenate a selected line.
                if ends_without_newline && marker != b'-' {
                    return None;
                }
                changed |= marker != b' ';
                new_count += usize::from(marker != b'-');
                let content = line.get(1..)?;
                writeln!(projected, "{}{content}", char::from(marker)).ok()?;
            }
        }
        if changed {
            let new_anchor = origin.anchor.checked_add_signed(delta)?;
            let old_start = origin.anchor.checked_add(usize::from(origin.count > 0))?;
            let new_start = new_anchor.checked_add(usize::from(new_count > 0))?;
            write!(body, "@@ -{old_start},{} +{new_start},{new_count} @@\n{projected}", origin.count).ok()?;
            delta = delta.checked_add(isize::try_from(new_count).ok()? - isize::try_from(origin.count).ok()?)?;
            remove = target == "/dev/null" && new_count == 0;
        }
    }
    if body.is_empty() || !requested.is_empty() {
        return None;
    }
    let mut output = format!("diff --git {}\n", patch.header);
    if let Some(mode) = patch.mode {
        if base == "/dev/null" {
            writeln!(output, "new file mode {mode}").ok()?;
        } else if remove {
            writeln!(output, "deleted file mode {mode}").ok()?;
        }
    }
    let target = if target == "/dev/null" && !remove { base } else { target };
    write!(output, "--- {base}\n+++ {target}\n{body}").ok()?;
    Some(output)
}

#[cfg(all(test, any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_concatenate_an_unterminated_line_with_a_partial_addition() {
        let patch = "diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n";
        assert!(selected_patch(patch, DiffSelection::Lines(vec![DiffLine::New(1)]), false).is_none());
        let projected = selected_patch(patch, DiffSelection::Hunk(0), false).unwrap();
        assert!(projected.contains("-old\n\\ No newline at end of file\n+new\n"));
    }

    #[test]
    fn rejects_invalid_or_non_change_line_numbers() {
        let patch = "diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n context\n-old\n+new\n";
        assert!(selected_patch(patch, DiffSelection::Hunk(1), false).is_none());
        assert!(selected_patch(patch, DiffSelection::Lines(vec![DiffLine::Old(1)]), false).is_none());
        assert!(selected_patch(patch, DiffSelection::Lines(vec![DiffLine::New(3)]), true).is_none());
    }
}
