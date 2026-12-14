//! Closing several tabs at once (the tab menu): clean tabs close, tabs with unsaved changes are always kept.

use super::EditorWindow;

impl EditorWindow {
    /// Closes every clean tab for which `close(index)` is true and reports how many unsaved tabs were kept.
    fn close_clean_where(&mut self, close: impl Fn(usize) -> bool) {
        if self.document_job_pending() {
            return self.toast(if self.has_save_pending() {
                crate::i18n::tr("tabs.wait_save_close", "Wait for the current save before closing tabs.")
            } else {
                crate::i18n::tr("scm.switch_wait", "Wait for the current file or Git operation.")
            });
        }
        let (mut uids, mut kept) = (Vec::new(), 0usize);
        for tab in self.tabs.iter().enumerate().filter(|(i, _)| close(*i)).map(|(_, t)| t) {
            if tab.pinned {
                continue;
            }
            if tab.is_dirty() {
                kept += 1;
            } else {
                uids.push(tab.uid);
            }
        }
        for uid in uids {
            if let Some(i) = self.tabs.iter().position(|t| t.uid == uid) {
                self.remove_tab(i);
            }
        }
        if kept > 0 {
            let noun = if kept == 1 {
                crate::i18n::tr("tabs.kept_tab", "tab")
            } else {
                crate::i18n::tr("tabs.kept_tabs", "tabs")
            };
            self.toast(format!(
                "{} {kept} {noun} {}",
                crate::i18n::tr("tabs.kept_prefix", "Kept"),
                crate::i18n::tr("tabs.kept_suffix", "with unsaved changes.")
            ));
        }
    }

    /// Every tab but `index`.
    pub(super) fn close_other_tabs(&mut self, index: usize) {
        let uid = self.tabs.get(index).map(|t| t.uid);
        self.close_clean_where(|i| i != index);
        if let Some(i) = self.tabs.iter().position(|t| Some(t.uid) == uid) {
            self.active = i;
        }
    }

    /// Every tab after `index`.
    pub(super) fn close_tabs_to_the_right(&mut self, index: usize) {
        self.close_clean_where(|i| i > index);
    }

    /// Every clean (saved/unchanged) tab in the window.
    pub(super) fn close_saved_tabs(&mut self) {
        self.close_clean_where(|_| true);
    }

    /// Pins or unpins tab `index`, keeping all pinned tabs grouped at the left edge.
    pub(super) fn toggle_pin_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let active_uid = self.tabs.get(self.active).map(|t| t.uid);
        let mut tab = self.tabs.remove(index);
        self.shift_deferred_on_remove(index);
        tab.set_pinned(!tab.pinned);
        let pinned_count = self.tabs.iter().take_while(|t| t.pinned).count();
        self.tabs.insert(pinned_count, tab);
        for d in &mut self.deferred_files {
            if d.before_tab >= pinned_count {
                d.before_tab += 1;
            }
        }
        if let Some(i) = self.tabs.iter().position(|t| Some(t.uid) == active_uid) {
            self.active = i;
        }
    }

    /// Moves tab `index` left (`delta < 0`) or right (`delta > 0`), keeping the active tab selected.
    pub(super) fn move_tab(&mut self, index: usize, delta: isize) {
        if self.tabs.len() < 2 || index >= self.tabs.len() {
            return;
        }
        let target = index.saturating_add_signed(delta).min(self.tabs.len() - 1);
        if target == index {
            return;
        }
        let active_uid = self.tabs.get(self.active).map(|t| t.uid);
        let tab = self.tabs.remove(index);
        self.tabs.insert(target, tab);
        if let Some(i) = self.tabs.iter().position(|t| Some(t.uid) == active_uid) {
            self.active = i;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab::Tab;

    fn window_with(dirty: &[bool]) -> EditorWindow {
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        for (n, &d) in dirty.iter().enumerate().skip(1) {
            w.tabs.push(Tab::untitled(n as u32 + 1));
            let _ = d;
        }
        for (tab, &d) in w.tabs.iter_mut().zip(dirty) {
            if d {
                tab.replace_text("unsaved");
            }
        }
        w
    }

    #[test]
    fn close_others_keeps_the_chosen_tab_and_every_tab_with_unsaved_changes() {
        let _serial = perfkit::serial();
        // [clean, dirty, clean(keep), clean, dirty]
        let mut w = window_with(&[false, true, false, false, true]);
        let keep = w.tabs[2].uid;
        w.close_other_tabs(2);
        let remaining: Vec<bool> = w.tabs.iter().map(|t| t.is_dirty()).collect();
        assert_eq!(remaining, vec![true, false, true], "the two dirty tabs and the chosen one stay");
        assert_eq!(w.tab().uid, keep, "the chosen tab becomes active");
        assert!(w.debug_status().contains("Kept 2 tabs"), "{}", w.debug_status());
    }

    #[test]
    fn close_to_the_right_only_touches_later_clean_tabs() {
        let _serial = perfkit::serial();
        let mut w = window_with(&[false, false, true, false]);
        w.close_tabs_to_the_right(1);
        assert_eq!(w.tabs.len(), 3);
        assert!(w.tabs[2].is_dirty());
        assert!(w.debug_status().contains("Kept 1 tab with"));
        w.close_tabs_to_the_right(5); // past the end: nothing to do
        assert_eq!(w.tabs.len(), 3);
    }

    #[test]
    fn close_saved_tabs_keeps_dirty_tabs_and_move_tab_reorders_preserving_active() {
        let _serial = perfkit::serial();
        let mut w = window_with(&[false, true, false]);
        let dirty_uid = w.tabs[1].uid;
        w.close_saved_tabs();
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.tabs[0].uid, dirty_uid);

        let mut w = window_with(&[false, false, false]);
        let uids: Vec<u64> = w.tabs.iter().map(|t| t.uid).collect();
        w.active = 0;
        w.move_tab(0, 1);
        assert_eq!(w.tabs[1].uid, uids[0]);
        assert_eq!(w.active, 1);
        w.move_tab(1, -1);
        assert_eq!(w.tabs[0].uid, uids[0]);
        assert_eq!(w.active, 0);

        w.toggle_pin_tab(2);
        assert!(w.tabs[0].pinned, "pinned tab moves to the left");
        assert_eq!(w.tabs[0].uid, uids[2]);
        w.close_saved_tabs();
        assert_eq!(w.tabs.len(), 1, "bulk close skips pinned tabs");
        assert_eq!(w.tabs[0].uid, uids[2]);
    }
}
