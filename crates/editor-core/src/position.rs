//! Conversions between byte offsets and line/column positions.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineCol {
    /// 1-based line.
    pub line: usize,
    /// 1-based column, in characters.
    pub col: usize,
}

impl LineCol {
    pub fn from_offset(text: &str, offset: usize) -> Self {
        let offset = offset.min(text.len());
        let before = &text[..floor_boundary(text, offset)];
        let line = before.matches('\n').count() + 1;
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        LineCol { line, col: before[line_start..].chars().count() + 1 }
    }

    /// Byte offset of this position, clamped to the end of its line / text.
    pub fn to_offset(self, text: &str) -> usize {
        let mut start = 0;
        for _ in 1..self.line {
            match text[start..].find('\n') {
                Some(i) => start += i + 1,
                None => return text.len(),
            }
        }
        let line = text[start..].split('\n').next().unwrap_or("");
        let col_bytes = line.char_indices().nth(self.col.saturating_sub(1)).map_or(line.len(), |(i, _)| i);
        start + col_bytes
    }
}

pub fn line_count(text: &str) -> usize {
    text.matches('\n').count() + 1
}

fn floor_boundary(text: &str, mut i: usize) -> usize {
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let t = "ab\ncdé\nf";
        for off in [0, 2, 3, 5, 8] {
            let lc = LineCol::from_offset(t, off);
            assert_eq!(lc.to_offset(t), off, "{lc:?}");
        }
        assert_eq!(LineCol::from_offset(t, 3), LineCol { line: 2, col: 1 });
        assert_eq!(line_count(t), 3);
    }
}

/// Converts a byte offset to a character index (egui cursors count characters).
pub fn byte_to_char(text: &str, byte: usize) -> usize {
    text[..floor_boundary(text, byte.min(text.len()))].chars().count()
}

/// Converts a character index to a byte offset, clamped to the end of the text.
pub fn char_to_byte(text: &str, ch: usize) -> usize {
    text.char_indices().nth(ch).map_or(text.len(), |(i, _)| i)
}

#[cfg(test)]
mod char_tests {
    use super::*;

    #[test]
    fn byte_char_conversion() {
        let t = "aé日b";
        for (ch, byte) in [(0, 0), (1, 1), (2, 3), (3, 6), (4, 7)] {
            assert_eq!(char_to_byte(t, ch), byte);
            assert_eq!(byte_to_char(t, byte), ch);
        }
        assert_eq!(char_to_byte(t, 99), t.len());
    }
}
