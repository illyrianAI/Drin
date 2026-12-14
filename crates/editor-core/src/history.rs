//! Undo/redo with typing coalescing, O(1) rope snapshots for bulk edits, a memory budget and an O(1) dirty flag.

use crate::{buffer::Buffer, edit::Edit};
use std::collections::VecDeque;

/// Total bytes of text held in small-edit entries before the oldest entries are dropped.
const MAX_SPLICE_BYTES: usize = 32 * 1024 * 1024;
/// Whole-document snapshots kept (they share memory with the live text, but can still pin old chunks).
const MAX_SNAPSHOTS: usize = 8;

/// A bulk change stored as two rope clones (O(1), sharing unchanged chunks) instead of copied strings.
#[derive(Debug, Clone)]
pub struct Snapshot {
    before: Buffer,
    after: Buffer,
    /// Caret position (first differing byte) after undoing/redoing.
    caret: usize,
    /// Estimated changed chunks pinned on either side (old or new).
    unshared_bytes: usize,
}

#[derive(Debug, Clone)]
enum Change {
    Splice(Edit),
    Batch(Vec<Edit>),
    Replace(Snapshot),
}

impl Change {
    fn cost(&self) -> usize {
        match self {
            Change::Splice(e) => e.removed.len() + e.inserted.len(),
            Change::Batch(edits) => edits.iter().map(|e| e.removed.len() + e.inserted.len()).sum(),
            Change::Replace(s) => s.unshared_bytes,
        }
    }
}

#[derive(Debug, Clone)]
pub struct History {
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    /// Whether the next simple edit may merge into the newest undo entry.
    can_merge: bool,
    /// Undo depth of the last saved state; `None` once that state is unreachable (branched or evicted).
    save_point: Option<usize>,
    splice_bytes: usize,
    snapshots: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            can_merge: false,
            save_point: Some(0),
            splice_bytes: 0,
            snapshots: 0,
        }
    }
}

impl History {
    pub fn record(&mut self, edit: Edit) {
        self.begin_new_change();
        if self.can_merge && edit.is_simple_typing() {
            if let Some(Change::Splice(top)) = self.undo.back_mut() {
                let before = top.removed.len() + top.inserted.len();
                if try_merge(top, &edit) {
                    self.splice_bytes += top.removed.len() + top.inserted.len() - before;
                    self.enforce_budget();
                    return;
                }
            }
        }
        self.can_merge = edit.is_simple_typing();
        self.push(Change::Splice(edit));
    }

    /// Records a batch of edits applied sequentially as a single atomic undo/redo step.
    /// Charged to `MAX_SPLICE_BYTES` (never `MAX_SNAPSHOTS`).
    pub fn record_batch(&mut self, edits: Vec<Edit>) {
        if edits.is_empty() {
            return;
        }
        self.begin_new_change();
        self.can_merge = false;
        self.push(Change::Batch(edits));
    }

    /// Records two O(1) rope clones. The caller charges estimated changed chunks on either side,
    /// including deleted text retained solely by undo.
    pub fn record_replace(&mut self, before: Buffer, after: Buffer, unshared_bytes: usize) {
        self.begin_new_change();
        self.can_merge = false;
        let caret = before.common_prefix_len(&after);
        self.push(Change::Replace(Snapshot { before, after, caret, unshared_bytes }));
    }

    /// New edits discard the redo branch, which also makes a save point inside it unreachable.
    fn begin_new_change(&mut self) {
        for change in self.redo.drain(..) {
            self.splice_bytes -= change.cost();
            self.snapshots -= usize::from(matches!(change, Change::Replace(_)));
        }
        if self.save_point.is_some_and(|p| p > self.undo.len()) {
            self.save_point = None;
        }
    }

    fn push(&mut self, change: Change) {
        self.splice_bytes += change.cost();
        self.snapshots += usize::from(matches!(change, Change::Replace(_)));
        self.undo.push_back(change);
        self.enforce_budget();
    }

    /// Retained text allowed: the usual allowance plus the largest single entry, so one big operation (format of
    /// a huge file) can still be undone after further small edits instead of being evicted by the next keystroke.
    fn budget(&self) -> usize {
        MAX_SPLICE_BYTES + self.undo.iter().map(Change::cost).max().unwrap_or(0)
    }

    fn enforce_budget(&mut self) {
        // The budget is never below `MAX_SPLICE_BYTES`, so below that nothing can be over it. Computing it walks the
        // whole undo list, which made every keystroke O(number of edits so far).
        if self.splice_bytes <= MAX_SPLICE_BYTES && self.snapshots <= MAX_SNAPSHOTS {
            return;
        }
        let mut budget = self.budget();
        while self.undo.len() > 1 && (self.splice_bytes > budget || self.snapshots > MAX_SNAPSHOTS) {
            let Some(old) = self.undo.pop_front() else { break };
            self.splice_bytes -= old.cost();
            self.snapshots -= usize::from(matches!(old, Change::Replace(_)));
            self.save_point = self.save_point.and_then(|p| p.checked_sub(1));
            budget = self.budget();
        }
    }

    /// Forces the next edit to start a new undo step.
    pub fn break_group(&mut self) {
        self.can_merge = false;
    }

    pub fn mark_saved(&mut self) {
        self.save_point = Some(self.undo.len());
        self.can_merge = false;
    }

    /// The file now contains a different snapshot whose position in history is not known.
    pub fn invalidate_save_point(&mut self) {
        self.save_point = None;
        self.can_merge = false;
    }

    /// True unless the document is exactly at the last saved state (conservative once that state is unreachable).
    pub fn is_dirty(&self) -> bool {
        self.save_point != Some(self.undo.len())
    }

    pub fn undo(&mut self, text: &mut Buffer) -> Option<usize> {
        let change = self.undo.pop_back()?;
        let caret = match &change {
            Change::Splice(edit) => {
                let inv = edit.invert();
                inv.apply(text);
                inv.end()
            }
            Change::Batch(edits) => {
                let mut caret = 0;
                for edit in edits.iter().rev() {
                    let inv = edit.invert();
                    inv.apply(text);
                    caret = inv.end();
                }
                caret
            }
            Change::Replace(s) => {
                *text = s.before.clone();
                s.caret
            }
        };
        self.redo.push(change);
        self.can_merge = false;
        Some(caret)
    }

    pub fn redo(&mut self, text: &mut Buffer) -> Option<usize> {
        let change = self.redo.pop()?;
        let caret = match &change {
            Change::Splice(edit) => {
                edit.apply(text);
                edit.end()
            }
            Change::Batch(edits) => {
                let mut caret = 0;
                for edit in edits {
                    edit.apply(text);
                    caret = edit.end();
                }
                caret
            }
            Change::Replace(s) => {
                *text = s.after.clone();
                s.caret
            }
        };
        self.undo.push_back(change);
        self.can_merge = false;
        Some(caret)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Estimated text retained by splices and changed snapshot chunks, across undo and redo.
    pub fn retained_bytes(&self) -> usize {
        self.splice_bytes
    }

    /// Forgets all undo/redo steps (frees the memory they pin). The text is unchanged; if the document was
    /// modified since the last save it stays modified.
    pub fn forget(&mut self, dirty: bool) {
        *self = Self { save_point: if dirty { None } else { Some(0) }, ..Self::default() };
    }

    /// O(1) estimate of text pinned by history, without double-counting every shared full-document snapshot.
    pub fn pinned_bytes(&self) -> usize {
        self.splice_bytes
    }

    pub fn len(&self) -> usize {
        self.undo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }
}

/// Merges `next` into `top` when they are contiguous insertions or deletions.
fn try_merge(top: &mut Edit, next: &Edit) -> bool {
    // Contiguous typing: insertion right after previous insertion.
    if top.removed.is_empty() && next.removed.is_empty() && next.start == top.end() {
        top.inserted.push_str(&next.inserted);
        return true;
    }
    // Backspace: deletion immediately before the previous deletion.
    if top.inserted.is_empty() && next.inserted.is_empty() && next.start + next.removed.len() == top.start {
        top.removed.insert_str(0, &next.removed);
        top.start = next.start;
        return true;
    }
    // Forward delete: deletion at the same spot.
    if top.inserted.is_empty() && next.inserted.is_empty() && next.start == top.start {
        top.removed.push_str(&next.removed);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_str(h: &mut History, text: &mut Buffer, s: &str) {
        for ch in s.chars() {
            let edit = Edit { start: text.len(), removed: String::new(), inserted: ch.to_string() };
            edit.apply(text);
            h.record(edit);
        }
    }

    #[test]
    fn typing_coalesces_into_one_step() {
        let (mut h, mut t) = (History::default(), Buffer::new());
        type_str(&mut h, &mut t, "hello");
        assert_eq!(h.len(), 1);
        assert_eq!(h.undo(&mut t), Some(0));
        assert_eq!(t.to_string(), "");
        assert_eq!(h.redo(&mut t), Some(5));
        assert_eq!(t.to_string(), "hello");
    }

    #[test]
    fn break_group_splits() {
        let (mut h, mut t) = (History::default(), Buffer::new());
        type_str(&mut h, &mut t, "ab");
        h.break_group();
        type_str(&mut h, &mut t, "cd");
        h.undo(&mut t);
        assert_eq!(t.to_string(), "ab");
    }

    #[test]
    fn new_edit_clears_redo() {
        let (mut h, mut t) = (History::default(), Buffer::new());
        type_str(&mut h, &mut t, "a");
        h.undo(&mut t);
        type_str(&mut h, &mut t, "b");
        assert!(!h.can_redo());
        assert_eq!(h.retained_bytes(), 1);
    }

    #[test]
    fn abandoning_snapshot_redo_releases_its_budget() {
        let mut h = History::default();
        let before = Buffer::from_text("before");
        let mut t = Buffer::from_text("after");
        h.record_replace(before, t.clone(), 5);
        h.undo(&mut t);
        type_str(&mut h, &mut t, "x");
        assert_eq!(h.snapshots, 0);
        assert_eq!(h.retained_bytes(), 1);
    }

    #[test]
    fn backspace_coalesces() {
        let (mut h, mut t) = (History::default(), Buffer::from_text("abc"));
        for _ in 0..3 {
            let edit =
                Edit { start: t.len() - 1, removed: t.slice_string(t.len() - 1..t.len()), inserted: String::new() };
            edit.apply(&mut t);
            h.record(edit);
        }
        h.undo(&mut t);
        assert_eq!(t.to_string(), "abc");
    }

    #[test]
    fn snapshot_undo_redo_restores_exact_text_and_caret() {
        let mut h = History::default();
        let before = Buffer::from_text("keep this\nchange this\ntail");
        let after = Buffer::from_text("keep this\nCHANGED\ntail");
        let mut t = after.clone();
        h.record_replace(before.clone(), after.clone(), 0);
        assert_eq!(h.retained_bytes(), 0, "a snapshot that shares everything costs nothing");
        assert_eq!(h.undo(&mut t), Some(10), "caret at the first difference");
        assert_eq!(t, before);
        h.redo(&mut t);
        assert_eq!(t, after);
    }

    #[test]
    fn save_point_tracks_dirtiness_through_undo_redo_and_branching() {
        let (mut h, mut t) = (History::default(), Buffer::new());
        assert!(!h.is_dirty());
        type_str(&mut h, &mut t, "abc");
        assert!(h.is_dirty());
        h.mark_saved();
        assert!(!h.is_dirty());
        type_str(&mut h, &mut t, "d");
        assert!(h.is_dirty(), "typing after save must not merge into the saved entry");
        h.undo(&mut t);
        assert!(!h.is_dirty(), "undo back to the saved state is clean");
        h.undo(&mut t);
        assert!(h.is_dirty());
        h.redo(&mut t);
        assert!(!h.is_dirty(), "redo back to the saved state is clean");
        h.undo(&mut t);
        type_str(&mut h, &mut t, "X");
        assert!(h.is_dirty(), "branching away from the saved state stays dirty");
        h.undo(&mut t);
        assert!(h.is_dirty(), "the saved state is unreachable now (conservative)");
    }

    #[test]
    fn budget_evicts_oldest_entries_and_invalidates_an_evicted_save_point() {
        let mut h = History::default();
        let mut t = Buffer::new();
        let chunk = "x".repeat(MAX_SPLICE_BYTES / 4);
        for i in 0..8 {
            let edit = Edit { start: t.len(), removed: String::new(), inserted: chunk.clone() };
            edit.apply(&mut t);
            h.record(edit);
            h.break_group();
            if i == 0 {
                h.mark_saved();
            }
        }
        let largest_entry = MAX_SPLICE_BYTES / 4;
        assert!(h.retained_bytes() <= MAX_SPLICE_BYTES + largest_entry, "{}", h.retained_bytes());
        assert!(h.len() < 8 && !h.is_empty());
        assert!(h.is_dirty(), "the saved state fell out of history");
        while h.undo(&mut t).is_some() {}
        assert!(!t.is_empty(), "evicted steps cannot be undone");
    }

    #[test]
    fn unshared_snapshots_are_charged_against_the_budget() {
        let mut h = History::default();
        let big = "x".repeat(MAX_SPLICE_BYTES / 3);
        let mut cur = Buffer::from_text("start");
        for i in 0..6 {
            let next = Buffer::from_text(&format!("{big}{i}"));
            let cost = next.len();
            h.record_replace(cur.clone(), next.clone(), cost);
            cur = next;
        }
        let largest_entry = MAX_SPLICE_BYTES / 3 + 1;
        assert!(h.retained_bytes() <= MAX_SPLICE_BYTES + largest_entry, "{}", h.retained_bytes());
        assert!(h.len() <= 4, "only about four of the six full-size snapshots fit the budget, kept {}", h.len());
    }

    #[test]
    fn a_huge_snapshot_survives_later_small_edits_and_can_still_be_undone() {
        let mut h = History::default();
        let before = Buffer::from_text("original");
        let after = Buffer::from_text("FORMATTED");
        let mut t = after.clone();
        // Pretend the format produced 40 MB of new text (more than the whole budget).
        h.record_replace(before.clone(), after, 40 * 1024 * 1024);
        for c in ["a", "b", "c"] {
            let edit = Edit { start: t.len(), removed: String::new(), inserted: c.into() };
            edit.apply(&mut t);
            h.record(edit);
            h.break_group();
        }
        assert_eq!(h.len(), 4, "typing must not evict the format snapshot");
        for _ in 0..4 {
            h.undo(&mut t);
        }
        assert_eq!(t, before, "the format can be undone after typing");
    }

    #[test]
    fn only_the_newest_of_two_huge_snapshots_is_kept() {
        let mut h = History::default();
        let mut cur = Buffer::from_text("0");
        for i in 1..=2 {
            let next = Buffer::from_text(&i.to_string());
            h.record_replace(cur.clone(), next.clone(), 40 * 1024 * 1024);
            cur = next;
        }
        assert_eq!(h.len(), 1, "two 40 MB entries exceed budget plus allowance, so the older goes");
    }

    #[test]
    fn forget_drops_steps_and_keeps_the_dirty_state() {
        let (mut h, mut t) = (History::default(), Buffer::new());
        type_str(&mut h, &mut t, "abc");
        h.forget(true);
        assert!(!h.can_undo() && !h.can_redo() && h.pinned_bytes() == 0 && h.is_dirty());
        h.mark_saved();
        type_str(&mut h, &mut t, "d");
        h.forget(false);
        assert!(!h.is_dirty(), "forgetting a clean document leaves it clean");
    }

    #[test]
    fn pinned_bytes_counts_snapshots_and_splices_in_undo_and_redo() {
        let mut h = History::default();
        assert_eq!(h.pinned_bytes(), 0);
        let mut t = Buffer::from_text("abc");
        h.record(Edit { start: 3, removed: String::new(), inserted: "de".into() });
        h.record_replace(Buffer::from_text("1234"), Buffer::from_text("12"), 4);
        assert_eq!(h.pinned_bytes(), 2 + 4);
        h.undo(&mut t);
        assert_eq!(h.pinned_bytes(), 6, "redo entries still pin memory");
    }

    #[test]
    fn snapshot_count_is_capped() {
        let mut h = History::default();
        let mut cur = Buffer::from_text("0");
        for i in 1..=(MAX_SNAPSHOTS * 3) {
            let next = Buffer::from_text(&i.to_string());
            h.record_replace(cur.clone(), next.clone(), 0);
            cur = next;
        }
        assert_eq!(h.len(), MAX_SNAPSHOTS);
    }
}
