//! Misspelled-word marks for a tab: byte ranges computed by a spelling provider for one revision of the text.
//! A mark set belongs to exactly one revision; any edit invalidates it (offsets would be wrong), and it is rebuilt
//! after typing pauses.
#![cfg_attr(not(feature = "plugins"), allow(dead_code))]

use super::Tab;
use std::{collections::HashMap, ops::Range, sync::Arc};

#[derive(Debug, Default)]
pub struct SpellMarks {
    pub revision: u64,
    /// The byte range of the document that was checked.
    pub checked: Range<usize>,
    /// Sorted, non-overlapping byte ranges of misspelled words inside `checked`.
    pub ranges: Vec<Range<usize>>,
    pub suggestions: HashMap<String, Vec<String>>,
    /// Changes with every new mark set; part of the layout cache key.
    pub generation: u64,
}

impl Tab {
    /// `(generation, ranges)` of the marks valid for the current text; `(0, [])` when there are none.
    pub fn spell_marks(&self) -> (u64, Arc<[Range<usize>]>) {
        match self.spell.as_ref().filter(|s| s.revision == self.revision) {
            Some(s) => (s.generation, s.ranges.clone().into()),
            None => (0, Arc::from(Vec::new())),
        }
    }

    pub fn set_spell_marks(&mut self, mut marks: SpellMarks) {
        self.spell_generation += 1;
        marks.generation = self.spell_generation;
        self.spell = Some(Arc::new(marks));
    }

    pub fn clear_spell_marks(&mut self) {
        self.spell = None;
    }

    /// The mark at or touching `offset`, with its word and the provider's suggestions.
    pub fn misspelling_at(&self, offset: usize) -> Option<(Range<usize>, String, Vec<String>)> {
        let marks = self.spell.as_ref().filter(|s| s.revision == self.revision)?;
        let range = marks.ranges.iter().find(|r| r.start <= offset && offset <= r.end)?.clone();
        let word = self.doc.buffer().slice_string(range.clone());
        let suggestions = marks.suggestions.get(&word).cloned().unwrap_or_default();
        Some((range, word, suggestions))
    }

    /// True when the visible part of the document is not covered by the current marks (or they are stale).
    pub fn spell_needs_check(&self, wanted: &Range<usize>) -> bool {
        match self.spell.as_ref() {
            Some(s) => s.revision != self.revision || wanted.start < s.checked.start || wanted.end > s.checked.end,
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_spell_marks_resets_generation_and_requires_recheck_at_revision_zero() {
        let mut t = Tab::untitled(1);
        assert_eq!(t.revision, 0);
        t.set_spell_marks(SpellMarks { revision: 0, checked: 0..0, ..Default::default() });
        assert_ne!(t.spell_marks().0, 0);
        assert!(!t.spell_needs_check(&(0..0)));
        t.clear_spell_marks();
        assert_eq!(t.spell_marks().0, 0);
        assert!(t.spell_marks().1.is_empty());
        assert!(t.spell_needs_check(&(0..0)));
    }
}
