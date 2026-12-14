//! Local `file:line[:col]` link detection for Ctrl+Click navigation in Drin.
//!
//! Strictly local paths only — `http://`, `https://`, and other URL schemes are ignored so
//! Drin never opens external URLs or spawns browsers.

use std::path::{Path, PathBuf};

/// A clickable local file reference detected on a rendered terminal row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedLink {
    pub col_start: usize,
    pub col_end: usize,
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

/// Scans `row_text` for a local file path (optionally `:line` or `:line:col`) covering `col`.
pub fn detect_link_at(row_text: &str, col: usize, base_dirs: &[&Path]) -> Option<DetectedLink> {
    let chars: Vec<char> = row_text.chars().collect();
    if col >= chars.len() || chars[col].is_whitespace() {
        return None;
    }
    let mut start = col;
    while start > 0 && !is_delimiter(chars[start - 1]) {
        start -= 1;
    }
    let mut end = col + 1;
    while end < chars.len() && !is_delimiter(chars[end]) {
        end += 1;
    }

    let token: String = chars[start..end].iter().collect();
    let trimmed = trim_token(&token);
    if trimmed.is_empty() || is_url_scheme(trimmed) {
        return None;
    }

    let leading = token.find(trimmed).unwrap_or(0);
    let col_start = start + token[..leading].chars().count();
    let col_end = col_start + trimmed.chars().count();

    let (raw_path, line, column) = split_path_and_location(trimmed);
    if raw_path.is_empty() || !looks_like_path(raw_path) {
        return None;
    }

    let resolved = resolve_existing_file(raw_path, base_dirs)?;
    Some(DetectedLink { col_start, col_end, path: resolved, line, column })
}

fn is_delimiter(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '<' | '>' | '{' | '}')
}

/// Trims surrounding punctuation while preserving a balanced trailing `)` for MSVC `path(line,col)` links.
fn trim_token(token: &str) -> &str {
    let mut s = token.trim_start_matches(['(', ')', '[', ']', '<', '>', '\'', '"', ',', ';']);
    loop {
        let before = s;
        s = s.trim_end_matches(['[', ']', '<', '>', '\'', '"', ',', ';', ':', '(']);
        if s.ends_with(')') {
            let opens = s.chars().filter(|&c| c == '(').count();
            let closes = s.chars().filter(|&c| c == ')').count();
            if closes > opens {
                s = &s[..s.len() - 1];
            }
        }
        if s.len() == before.len() {
            break;
        }
    }
    s
}

fn is_url_scheme(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("mailto:")
        || lower.starts_with("file://")
}

fn looks_like_path(s: &str) -> bool {
    s.contains('/') || s.contains('\\') || s.contains('.')
}

/// Splits `foo/bar.rs:42:10` or `C:\src\main.rs:12` into `(path, Some(42), Some(10))`.
pub fn split_path_and_location(token: &str) -> (&str, Option<usize>, Option<usize>) {
    // Handle `path(line,col)` (MSVC/PowerShell style) as well as `path:line:col`.
    if let Some(open) = token.rfind('(') {
        if token.ends_with(')') && open > 1 {
            let inside = &token[open + 1..token.len() - 1];
            let mut parts = inside.split(',');
            if let Some(line) = parts.next().and_then(|p| p.trim().parse::<usize>().ok()) {
                let col = parts.next().and_then(|p| p.trim().parse::<usize>().ok());
                if parts.next().is_none() {
                    return (&token[..open], Some(line), col);
                }
            }
        }
    }

    // Preserve Windows drive prefix `C:` by only splitting colons after index 2.
    let prefix_guard = if token.as_bytes().get(1) == Some(&b':') { 2 } else { 0 };
    let tail = &token[prefix_guard..];
    let mut segments: Vec<&str> = tail.rsplitn(3, ':').collect();
    segments.reverse();
    match segments.as_slice() {
        [head, mid, last] => {
            if let (Ok(line), Ok(col)) = (mid.parse::<usize>(), last.parse::<usize>()) {
                return (&token[..prefix_guard + head.len()], Some(line), Some(col));
            }
            if let Ok(line) = last.parse::<usize>() {
                let path_end = prefix_guard + head.len() + 1 + mid.len();
                return (&token[..path_end], Some(line), None);
            }
            (token, None, None)
        }
        [head, last] => {
            if let Ok(line) = last.parse::<usize>() {
                return (&token[..prefix_guard + head.len()], Some(line), None);
            }
            (token, None, None)
        }
        _ => (token, None, None),
    }
}

fn resolve_existing_file(raw: &str, base_dirs: &[&Path]) -> Option<PathBuf> {
    let p = Path::new(raw);
    if p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    for base in base_dirs {
        let candidate = base.join(p);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
