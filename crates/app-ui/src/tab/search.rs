//! Find / replace operations on a tab, on the compiled `Searcher` (no whole-text copies).

use super::Tab;
use editor_core::{SearchError, Searcher};

impl Tab {
    /// Selects the next (or previous) match relative to the caret, wrapping around. Returns whether one was found.
    pub fn find_step(&mut self, searcher: &Searcher, forward: bool) -> bool {
        let buffer = self.doc.buffer();
        self.pending_select = if forward {
            searcher.find_next(buffer, self.caret.end)
        } else {
            searcher.find_prev(buffer, self.caret.start)
        };
        self.pending_select.is_some()
    }

    /// Selects a match while keeping navigation strictly inside `scope`, including wrap-around.
    pub fn find_step_in_range(&mut self, searcher: &Searcher, forward: bool, scope: std::ops::Range<usize>) -> bool {
        self.pending_select = if forward {
            searcher.find_next_in_range(self.doc.buffer(), scope, self.caret.end)
        } else {
            searcher.find_prev_in_range(self.doc.buffer(), scope, self.caret.start)
        };
        self.pending_select.is_some()
    }

    /// Replaces the selected match if the selection is one, then moves to the next match.
    pub fn replace_current(&mut self, searcher: &Searcher, replacement: &str) -> Result<(), SearchError> {
        if let Some(text) = searcher.replacement_at(self.doc.buffer(), self.caret.clone(), replacement)? {
            let range = self.caret.clone();
            if !self.allows_input(text.len(), range.len()) {
                return Err(SearchError::document_budget());
            }
            self.doc.replace_range(range.clone(), &text);
            self.resync_mirror();
            let end = range.start + text.len();
            self.caret = end..end;
            self.touch();
        }
        self.find_step(searcher, true);
        Ok(())
    }

    /// Replaces the selected match only when it is wholly inside `scope`, then advances within that scope.
    pub fn replace_current_in_range(
        &mut self,
        searcher: &Searcher,
        replacement: &str,
        scope: std::ops::Range<usize>,
    ) -> Result<(), SearchError> {
        // A manually selected overlapping occurrence may match in isolation even
        // though it is absent from the sequence shown by Find in Selection.
        if self.caret.is_empty()
            || self.caret.start < scope.start
            || self.caret.end > scope.end
            || searcher.find_next_in_range(self.doc.buffer(), self.caret.clone(), self.caret.start).as_ref()
                != Some(&self.caret)
        {
            self.find_step_in_range(searcher, true, scope);
            return Ok(());
        }
        if let Some(text) = searcher.replacement_at(self.doc.buffer(), self.caret.clone(), replacement)? {
            let range = self.caret.clone();
            if !self.allows_input(text.len(), range.len()) {
                return Err(SearchError::document_budget());
            }
            self.doc.replace_range(range.clone(), &text);
            self.resync_mirror();
            self.caret = range.start + text.len()..range.start + text.len();
            self.touch();
            return Ok(());
        }
        self.find_step_in_range(searcher, true, scope);
        Ok(())
    }

    /// Replaces every match as a single undo step; returns how many.
    pub fn replace_all(&mut self, searcher: &Searcher, replacement: &str) -> Result<usize, SearchError> {
        let max = self.max_edit_len.max(self.doc.buffer().len());
        let extra = max.saturating_sub(self.doc.buffer().len());
        let count = searcher.replace_all_in_limited(&mut self.doc, replacement, max, extra)?;
        if count > 0 {
            self.resync_mirror();
            self.clamp_selections();
            self.touch();
            memtrim::after_work(self.doc.buffer().len());
        }
        Ok(count)
    }

    /// Replaces every match inside `scope` as a single undo step without copying `scope` out of the rope; returns how many.
    pub fn replace_all_in_range(
        &mut self,
        searcher: &Searcher,
        replacement: &str,
        scope: std::ops::Range<usize>,
    ) -> Result<usize, SearchError> {
        let max = self.max_edit_len.max(self.doc.buffer().len());
        let extra = max.saturating_sub(self.doc.buffer().len());
        let (count, new_scope) =
            searcher.replace_all_in_scope_limited(&mut self.doc, scope, replacement, max, extra)?;
        if count > 0 {
            self.resync_mirror();
            self.caret = new_scope.clone();
            if self.large {
                self.view.sel = editor_core::Selection { anchor: new_scope.start, head: new_scope.end };
            }
            self.clamp_selections();
            self.touch();
            memtrim::after_work(self.doc.buffer().len());
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::SearchQuery;

    #[test]
    fn replacement_budget_refuses_the_whole_operation_without_changing_history() {
        let _serial = perfkit::serial();
        let mut t = tab("a a a");
        t.doc.mark_saved();
        t.set_edit_budget(4);
        let s = searcher("a");
        assert!(t.replace_all(&s, "long").is_err());
        assert_eq!(t.text(), "a a a");
        assert!(!t.is_dirty());
        t.caret = 0..1;
        assert!(t.replace_current(&s, "too long").is_err());
        assert_eq!(t.text(), "a a a");
        assert!(!t.is_dirty());
        assert_eq!(t.replace_all(&s, "").unwrap(), 3);
        assert_eq!(t.text(), "  ");
        t.undo();
        assert_eq!(t.text(), "a a a");
        assert!(!t.is_dirty());
    }

    fn tab(text: &str) -> Tab {
        let mut t = Tab::untitled(1);
        t.replace_text(text);
        t
    }

    fn searcher(p: &str) -> Searcher {
        SearchQuery { pattern: p.into(), ..Default::default() }.searcher().unwrap()
    }

    #[test]
    fn replace_all_is_one_undo_step() {
        let _serial = perfkit::serial();
        let mut t = tab("a b a b a");
        assert_eq!(t.replace_all(&searcher("a"), "X").unwrap(), 3);
        assert_eq!(t.buffer, "X b X b X");
        t.undo();
        assert_eq!(t.replace_all_in_range(&searcher("a"), "Z", 0..5).unwrap(), 2);
        assert_eq!(t.buffer, "Z b Z b a");
        t.undo();
        assert_eq!(t.buffer, "a b a b a");
    }

    #[test]
    fn replace_current_walks_matches() {
        let _serial = perfkit::serial();
        let mut t = tab("one two one");
        let s = searcher("one");
        t.find_step(&s, true);
        t.caret = t.pending_select.take().unwrap();
        t.replace_current(&s, "1").unwrap();
        assert_eq!(t.buffer, "1 two one");
        assert_eq!(t.pending_select, Some(6..9));
    }

    #[test]
    fn replace_current_without_a_selected_match_only_advances() {
        let _serial = perfkit::serial();
        let mut t = tab("one two one");
        t.caret = 4..7; // "two" is selected, which is not a match
        t.replace_current(&searcher("one"), "1").unwrap();
        assert_eq!(t.buffer, "one two one");
        assert_eq!(t.pending_select, Some(8..11));
    }

    #[test]
    fn previous_wraps_to_the_last_match() {
        let _serial = perfkit::serial();
        let mut t = tab("x_x_x");
        assert!(t.find_step(&searcher("x"), false));
        assert_eq!(t.pending_select, Some(4..5));
    }

    #[test]
    fn scoped_navigation_wraps_only_inside_scope() {
        let _serial = perfkit::serial();
        let mut t = tab("a a a");
        let s = searcher("a");
        t.caret = 0..0;
        assert!(t.find_step_in_range(&s, true, 0..3));
        assert_eq!(t.pending_select, Some(0..1));
        t.caret = 0..1;
        assert!(t.find_step_in_range(&s, false, 0..3));
        assert_eq!(t.pending_select, Some(2..3));
        t.caret = 4..5;
        assert!(t.find_step_in_range(&s, true, 0..3));
        assert_eq!(t.pending_select, Some(0..1));
    }

    #[test]
    fn scoped_replace_never_edits_a_match_outside_scope() {
        let _serial = perfkit::serial();
        let mut t = tab("a a a");
        t.caret = 4..5;
        t.replace_current_in_range(&searcher("a"), "", 0..3).unwrap();
        assert_eq!(t.text(), "a a a");
        assert_eq!(t.pending_select, Some(0..1));
    }

    #[test]
    fn scoped_replace_current_obeys_the_non_overlapping_find_sequence() {
        let _serial = perfkit::serial();
        let mut t = tab("banana");
        let s = searcher("ana");
        t.caret = 3..6;
        t.replace_current_in_range(&s, "X", 2..6).unwrap();
        assert_eq!(t.text(), "banana");
        assert_eq!(t.pending_select, None);
        t.caret = 1..4;
        t.replace_current_in_range(&s, "X", 1..6).unwrap();
        assert_eq!(t.text(), "bXna");
    }

    #[test]
    fn save_conflict_and_reload() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.json");
        std::fs::write(&path, "{}").unwrap();
        let mut t = Tab::open(&path, 1).unwrap();
        t.replace_text("{\"a\":1}");
        std::fs::write(&path, "{\"other\": true}").unwrap();
        assert_eq!(t.save(false), crate::tab::SaveOutcome::Conflict);
        assert!(t.poll_external() || t.external.is_some());
        t.keep_mine();
        assert_eq!(t.save(false), crate::tab::SaveOutcome::Saved);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn clean_tab_reloads_silently() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, "v1").unwrap();
        let mut t = Tab::open(&path, 1).unwrap();
        std::fs::write(&path, "version two").unwrap();
        assert!(t.poll_external());
        assert_eq!(t.buffer, "version two");
        assert!(t.external.is_none());
    }

    #[test]
    fn preserve_case_applies_to_replace_current_and_replace_all() {
        let _serial = perfkit::serial();
        let mut t = tab("FOO Foo foo foO");
        let s = searcher("foo").with_preserve_case(true);
        t.caret = 0..3;
        t.replace_current(&s, "bar").unwrap();
        assert_eq!(t.text(), "BAR Foo foo foO");
        assert_eq!(t.pending_select, Some(4..7));

        t.caret = 4..7;
        t.replace_current_in_range(&s, "bar", 4..11).unwrap();
        assert_eq!(t.text(), "BAR Bar foo foO");

        let mut all = tab("FOO Foo foo foO");
        assert_eq!(all.replace_all(&s, "bAz").unwrap(), 4);
        assert_eq!(all.text(), "BAZ Baz baz bAz");

        let mut scoped = tab("FOO Foo foo");
        assert_eq!(scoped.replace_all_in_range(&s, "bar", 0..7).unwrap(), 2);
        assert_eq!(scoped.text(), "BAR Bar foo");
    }
}
