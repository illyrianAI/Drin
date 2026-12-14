//! Provisional ownership transfer: the original window survives until commit or rollback.
use super::*;
pub(super) struct Transaction {
    source: WindowKey,
    uid: u64,
    before: Option<u64>,
    floating: Option<WindowKey>,
    scroll: (egui::Vec2, egui::Vec2),
}
impl DrinApp {
    pub(super) fn begin_drag(&mut self, source: WindowKey, uid: u64) {
        if self.drag.is_some() || self.quitting {
            return;
        }
        let Some(i) = self.index_of(source) else { return };
        if !self.windows[i].can_begin_drag() {
            return;
        }
        let Some(t) = self.windows[i].tabs.iter().position(|t| t.uid == uid) else { return };
        let before = self.windows[i].tabs.get(t + 1).map(|t| t.uid);
        let tab = &self.windows[i].tabs[t];
        self.drag =
            Some(Transaction { source, uid, before, floating: None, scroll: (tab.editor_scroll, tab.view.offset) });
    }
    pub(super) fn drag_motion(&mut self, target: Option<(WindowKey, egui::Pos2)>, live: bool) -> Vec<Request> {
        let Some(d) = &self.drag else { return Vec::new() };
        if !live || d.floating.is_some() {
            return Vec::new();
        }
        // Moving within any tab strip remains a local gesture until the pointer leaves it.
        if target.is_some_and(|(key, p)| self.index_of(key).is_some_and(|i| self.windows[i].drop_before(p).is_some())) {
            return Vec::new();
        }
        let (source, uid) = (d.source, d.uid);
        let Some(i) = self.index_of(source) else { return Vec::new() };
        if self.windows[i].can_drag_window() {
            if let Some(d) = &mut self.drag {
                d.floating = Some(source);
            }
            self.windows[i].drag_window = true;
            self.windows[i].request_repaint();
            return vec![Request::AttachDrag(source)];
        }
        if self.windows.len() >= app_io::session::MAX_WINDOWS {
            return Vec::new();
        }
        let index = self.add_window(window_spec(None));
        let key = self.windows[index].key;
        self.windows[index].drag_window = true;
        if let Some(d) = &mut self.drag {
            d.floating = Some(key);
        }
        self.pending_transfers.insert(key, (source, uid));
        vec![Request::Open(key, self.windows[index].spec.clone()), Request::AttachDrag(key)]
    }
    pub(super) fn end_drag(&mut self, cancelled: bool, target: Option<(WindowKey, egui::Pos2)>) -> Vec<Request> {
        let Some(d) = self.drag.take() else { return Vec::new() };
        for window in &mut self.windows {
            window.drag_guard = false;
            if window.drag_window {
                window.drag_window = false;
                window.request_repaint();
            }
            if let Some(tab) = window.tabs.iter_mut().find(|t| t.uid == d.uid) {
                (tab.editor_scroll, tab.view.offset) = d.scroll;
            }
        }
        let current = d.floating.unwrap_or(d.source);
        if cancelled {
            let mut requests = if current != d.source {
                if self.pending_transfers.remove(&current).is_some() {
                    if let Some(i) = self.index_of(current) {
                        self.windows[i].closed = true;
                    }
                    self.finish_window_close(current)
                } else {
                    self.transfer(current, d.uid, d.source)
                }
            } else {
                Vec::new()
            };
            if let Some(i) = self.index_of(d.source) {
                self.windows[i].reorder_dropped(d.uid, d.before);
                requests.push(Request::Focus(d.source));
                requests.push(Request::Repaint(d.source));
            }
            return requests;
        }
        if let Some((key, pos)) = target {
            if key != current && self.index_of(key).is_some_and(|i| self.windows[i].drop_before(pos).is_some()) {
                let requests = self.drop_tab(current, d.uid, Some((key, pos)));
                return self.retire_drag_source(d.source, requests);
            }
            if key == current && self.index_of(key).is_some_and(|i| self.windows[i].drop_before(pos).is_some()) {
                return self.drop_tab(current, d.uid, target);
            }
        }
        if d.floating.is_none() {
            let strip = target
                .filter(|(key, p)| self.index_of(*key).is_some_and(|i| self.windows[i].drop_before(*p).is_some()));
            return self.drop_tab(d.source, d.uid, strip);
        }
        self.retire_drag_source(d.source, vec![Request::Focus(current), Request::Repaint(current)])
    }
    fn retire_drag_source(&mut self, source: WindowKey, mut requests: Vec<Request>) -> Vec<Request> {
        if let Some(i) = self.index_of(source) {
            if self.windows[i].welcome_is_only_tab() {
                self.windows[i].closed = true;
                requests.extend(self.finish_window_close(source));
            }
        }
        requests
    }
}
