use super::*;

impl DrinApp {
    pub(super) fn close_finished_documents(&mut self, key: WindowKey) -> Vec<Request> {
        let Some(index) = self.index_of(key) else { return Vec::new() };
        if !self.windows[index].take_empty_document_close() || self.quitting || self.quit_prompt || self.quit_after_save
        {
            return Vec::new();
        }
        let ready = |window: &&EditorWindow| {
            window.key != key && !window.closed && !self.pending_transfers.contains_key(&window.key)
        };
        let survivor = self
            .windows
            .iter()
            .filter(ready)
            .find(|window| Some(window.key) == self.focused_window)
            .or_else(|| self.windows.iter().find(ready))
            .map(|window| window.key);
        let Some(survivor) = survivor else { return Vec::new() };
        self.windows[index].closed = true;
        self.focused_window = Some(survivor);
        vec![Request::Focus(survivor)]
    }

    /// Handles native-window removal in one place after document close or an OS close request.
    pub(super) fn finish_window_close(&mut self, key: WindowKey) -> Vec<Request> {
        let Some(index) = self.index_of(key) else { return Vec::new() };
        if !self.windows[index].confirm_window_close() {
            return Vec::new();
        }
        if self.windows.len() == 1 {
            self.begin_quit();
            return Vec::new();
        }
        let freed = self.windows[index].document_bytes().max(4 * 1024 * 1024);
        self.windows.remove(index);
        memtrim::after_work(freed);
        self.applied_style.remove(&key);
        if self.focused_window == Some(key) {
            self.focused_window = None;
        }
        for (index, window) in self.windows.iter_mut().enumerate() {
            window.is_root = index == 0;
            window.request_repaint();
        }
        vec![Request::Close(key)]
    }
}
