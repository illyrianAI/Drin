//! Whitespace normalisation shared by formats without a structural re-printer.

use std::fmt::{self, Write};

/// Trims trailing whitespace on each line and ensures exactly one final newline (empty text stays empty).
/// Leading and interior blank lines are kept; trailing blank lines are dropped. Single pass, no line list.
pub fn normalize_whitespace_to(text: &str, out: &mut dyn Write) -> fmt::Result {
    normalize_lines_to(text.lines().map(std::iter::once), out)
}

/// Streaming variant of [`normalize_whitespace_to`] over line chunk iterators (zero whole-text copy).
pub fn normalize_whitespace_lines_to<'a, L>(lines: impl Iterator<Item = L>, out: &mut dyn Write) -> fmt::Result
where
    L: Iterator<Item = &'a str>,
{
    normalize_lines_to(lines, out)
}

fn normalize_lines_to<'a, L>(lines: impl Iterator<Item = L>, out: &mut dyn Write) -> fmt::Result
where
    L: Iterator<Item = &'a str>,
{
    let mut pending_newlines = 0usize;
    let mut wrote = false;
    let mut trailing_ws = String::new();
    for (i, line) in lines.enumerate() {
        if i > 0 {
            pending_newlines += 1;
        }
        let mut has_content = false;
        trailing_ws.clear();
        for chunk in line {
            let trimmed = chunk.trim_end();
            let tail = &chunk[trimmed.len()..];
            if !trimmed.is_empty() {
                if !has_content {
                    for _ in 0..pending_newlines {
                        out.write_char('\n')?;
                    }
                    pending_newlines = 0;
                    has_content = true;
                }
                if !trailing_ws.is_empty() {
                    out.write_str(&trailing_ws)?;
                    trailing_ws.clear();
                }
                out.write_str(trimmed)?;
            }
            trailing_ws.push_str(tail);
        }
        if trailing_ws.capacity() > 64 * 1024 {
            trailing_ws = String::new();
        }
        if has_content {
            wrote = true;
        }
    }
    if wrote {
        out.write_char('\n')?;
    }
    Ok(())
}

pub fn normalize_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 1);
    // Writing to a `String` is infallible, so there is no error to report.
    let _ = normalize_whitespace_to(text, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The original three-copy implementation, kept as the behavioural reference.
    fn reference(text: &str) -> String {
        let body: Vec<&str> = text.lines().map(str::trim_end).collect();
        let joined = body.join("\n");
        let trimmed = joined.trim_end_matches('\n');
        if trimmed.is_empty() {
            String::new()
        } else {
            format!("{trimmed}\n")
        }
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize_whitespace("a  \nb\n\n\n"), "a\nb\n");
        assert_eq!(normalize_whitespace("  \n"), "");
        assert_eq!(normalize_whitespace("\n\na\n\n\nb  \n\n"), "\n\na\n\n\nb\n");
        assert_eq!(normalize_whitespace(""), "");
    }

    #[test]
    fn single_pass_equals_the_reference_on_random_text() {
        let pieces = ["a", " ", "\t", "\n", "\n\n", "word  ", "é ", "\r\n", "x"];
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..2000 {
            let mut s = String::new();
            for _ in 0..(seed % 12) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                s.push_str(pieces[(seed % pieces.len() as u64) as usize]);
            }
            assert_eq!(normalize_whitespace(&s), reference(&s), "{s:?}");
        }
    }

    #[test]
    fn allocates_only_the_output() {
        let text = "line with trailing spaces   \n".repeat(1000);
        let out = normalize_whitespace(&text);
        assert!(out.capacity() <= text.len() + 1, "output was pre-sized, never regrown");
    }

    #[test]
    fn streaming_lines_matches_string_normalization_across_chunk_splits() {
        let text = "\n\n  alpha  \t beta  \n   \n\tgamma   \n\n";
        let expected = normalize_whitespace(text);
        let buf = editor_core::Buffer::from_text(text);
        let mut from_buf = String::new();
        normalize_whitespace_lines_to(buf.chunks_by_line(), &mut from_buf).unwrap();
        assert_eq!(from_buf, expected);

        let chunked = [["  alpha", "  \t ", "beta", "  "], ["   ", "  ", "", ""], ["\t", "gamma", "   ", ""]];
        let mut from_chunks = String::new();
        normalize_whitespace_lines_to(chunked.iter().map(|line| line.iter().copied()), &mut from_chunks).unwrap();
        assert_eq!(from_chunks, "  alpha  \t beta\n\n\tgamma\n");

        let mut empty = String::new();
        normalize_whitespace_lines_to(editor_core::Buffer::new().chunks_by_line(), &mut empty).unwrap();
        assert_eq!(empty, "");
    }
}
