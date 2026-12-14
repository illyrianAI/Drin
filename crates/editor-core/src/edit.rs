//! A single reversible text edit, expressed as a byte-range replacement.

use crate::Buffer;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// Byte offset where the change starts.
    pub start: usize,
    pub removed: String,
    pub inserted: String,
}

impl Edit {
    /// Computes the minimal edit turning `old` into `new` (common prefix/suffix trimming).
    pub fn diff(old: &str, new: &str) -> Option<Edit> {
        if old == new {
            return None;
        }
        let mut prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
        while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
            prefix -= 1;
        }
        let (o, n) = (&old[prefix..], &new[prefix..]);
        let mut suffix = o.bytes().rev().zip(n.bytes().rev()).take_while(|(a, b)| a == b).count();
        while !o.is_char_boundary(o.len() - suffix) || !n.is_char_boundary(n.len() - suffix) {
            suffix -= 1;
        }
        Some(Edit {
            start: prefix,
            removed: o[..o.len() - suffix].to_owned(),
            inserted: n[..n.len() - suffix].to_owned(),
        })
    }

    pub fn apply(&self, buffer: &mut Buffer) {
        buffer.replace(self.start..self.start + self.removed.len(), &self.inserted);
    }

    pub fn invert(&self) -> Edit {
        Edit { start: self.start, removed: self.inserted.clone(), inserted: self.removed.clone() }
    }

    /// Byte offset of the caret after applying this edit.
    pub fn end(&self) -> usize {
        self.start + self.inserted.len()
    }

    /// True for a pure single-run insertion or deletion that doesn't span a newline.
    pub fn is_simple_typing(&self) -> bool {
        (self.removed.is_empty() ^ self.inserted.is_empty())
            && !self.removed.contains('\n')
            && !self.inserted.contains('\n')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_apply_roundtrip() {
        for (a, b) in [("hello", "help"), ("", "x"), ("héllo wörld", "héllo wörld!"), ("abc", "")] {
            let e = Edit::diff(a, b).unwrap();
            let mut s = Buffer::from_text(a);
            e.apply(&mut s);
            assert_eq!(s.to_string(), b);
            e.invert().apply(&mut s);
            assert_eq!(s.to_string(), a);
        }
    }

    #[test]
    fn identical_is_none() {
        assert!(Edit::diff("same", "same").is_none());
    }

    #[test]
    fn multibyte_boundaries() {
        let e = Edit::diff("aé", "aè").unwrap();
        let mut s = Buffer::from_text("aé");
        e.apply(&mut s);
        assert_eq!(s.to_string(), "aè");
    }
}
