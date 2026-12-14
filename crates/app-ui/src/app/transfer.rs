use super::*;

impl DrinApp {
    pub(super) fn drop_tab(
        &mut self,
        source: WindowKey,
        uid: u64,
        target: Option<(WindowKey, egui::Pos2)>,
    ) -> Vec<Request> {
        if self.quitting || self.quit_prompt || self.quit_after_save {
            return Vec::new();
        }
        let Some(from) = self.index_of(source) else { return Vec::new() };
        if self.windows[from].transfer_blocked() {
            return Vec::new();
        }
        if let Some((target, pos)) = target {
            let Some(to) = self.index_of(target) else { return Vec::new() };
            let Some(before) = self.windows[to].drop_before(pos) else { return Vec::new() };
            let requests =
                if source != target { self.transfer(source, uid, target) } else { vec![Request::Repaint(source)] };
            if let Some(index) = self.index_of(target) {
                self.windows[index].reorder_dropped(uid, before);
            }
            requests
        } else {
            self.windows[from].transfers.push((uid, None));
            self.process_transfers(source)
        }
    }

    pub(super) fn process_transfers(&mut self, source: WindowKey) -> Vec<Request> {
        let Some(index) = self.index_of(source) else { return Vec::new() };
        let mut requests = Vec::new();
        for (uid, target) in std::mem::take(&mut self.windows[index].transfers) {
            if self.quitting || self.quit_prompt || self.quit_after_save {
                break;
            }
            let Some(from) = self.index_of(source) else { break };
            if self.windows[from].transfer_blocked() {
                self.windows[from].toast("Finish the current operation before moving a tab.");
                continue;
            }
            if let Some(target) = target {
                requests.extend(self.transfer(source, uid, target));
            } else if cfg!(target_os = "android") {
                continue;
            } else if self.windows.len() >= app_io::session::MAX_WINDOWS {
                self.windows[from].toast("Window limit reached; close a window first.");
            } else if self.windows[from].tabs.iter().any(|t| t.uid == uid) {
                let index = self.add_window(window_spec(None));
                let key = self.windows[index].key;
                self.pending_transfers.insert(key, (source, uid));
                requests.push(Request::Open(key, self.windows[index].spec.clone()));
            }
        }
        requests
    }

    pub(super) fn finish_transfer_window(&mut self, key: WindowKey) -> Vec<Request> {
        let Some((source, uid)) = self.pending_transfers.remove(&key) else { return Vec::new() };
        self.transfer(source, uid, key)
    }

    pub(super) fn cancel_transfer_window(&mut self, key: WindowKey, error: &str) -> bool {
        let Some((source, _)) = self.pending_transfers.remove(&key) else { return false };
        self.windows.retain(|w| w.key != key);
        if let Some(index) = self.index_of(source) {
            self.windows[index].toast(format!("Could not create a window; tab kept here: {error}"));
            self.windows[index].request_repaint();
        }
        true
    }

    pub(super) fn transfer(&mut self, source: WindowKey, uid: u64, target: WindowKey) -> Vec<Request> {
        let Some(from) = self.index_of(source) else { return Vec::new() };
        let Some(to) = self.index_of(target) else { return Vec::new() };
        if from == to {
            return Vec::new();
        }
        let moved = if from < to {
            let (left, right) = self.windows.split_at_mut(to);
            left[from].take_transferred(uid, &mut right[0])
        } else {
            let (left, right) = self.windows.split_at_mut(from);
            right[0].take_transferred(uid, &mut left[to])
        };
        if !moved {
            self.windows[from].toast("The destination is busy or full; tab kept here.");
            return Vec::new();
        }
        // The journal keys on document identity, so moving a window never deletes its recovery record.
        let mut requests = vec![Request::Repaint(target), Request::Focus(target)];
        if self.drag.is_some() {
            self.windows[from].closed = false;
            requests.retain(|r| !matches!(r, Request::Focus(_)));
            requests.push(Request::Repaint(source));
        } else if self.windows[from].closed {
            requests.extend(self.finish_window_close(source));
        } else {
            requests.push(Request::Repaint(source));
        }
        self.focused_window = Some(target);
        requests
    }
}
