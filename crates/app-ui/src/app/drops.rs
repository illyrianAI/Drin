//! Process-wide deduplication with an explicit receiving window and new-tab disposition.
use super::*;
impl DrinApp {
    pub(super) fn accept_drop(&mut self, key: WindowKey, paths: Vec<PathBuf>) -> Vec<Request> {
        let mut requests = Vec::new();
        let Some(target) = self.index_of(key) else { return requests };
        if self.drag.is_some()
            || self.quitting
            || self.quit_prompt
            || paths.len() > 128
            || !self.windows[target].accepts_external(paths.len())
        {
            self.windows[target].toast("Could not accept drop: window is busy or file limit reached.");
            return vec![Request::Repaint(key)];
        }
        if paths.len() == 1 && paths[0].is_absolute() && paths[0].is_dir() {
            let dir = app_io::files::canonicalize_or_clean(&paths[0]);
            self.windows[target].open_workspace_dir(dir, &mut self.settings);
            requests.push(Request::Focus(key));
            requests.push(Request::Repaint(key));
            return requests;
        }
        for path in paths {
            if !path.is_absolute() || path.is_dir() {
                self.windows[target].toast("Drop local files or a single folder to open as workspace.");
                continue;
            }
            let canonical = app_io::files::canonicalize_or_clean(&path);
            #[cfg(feature = "plugins")]
            if canonical.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("dpx")) {
                self.windows[target].ext_file_chosen(false, canonical);
                continue;
            }
            let existing = self.windows.iter().enumerate().find_map(|(w, win)| {
                let tab = win.tabs.iter().position(|t| t.path() == Some(canonical.as_path()));
                (tab.is_some() || win.opening_path(&canonical)).then_some((w, tab))
            });
            if let Some((w, tab)) = existing {
                if let Some(t) = tab {
                    self.windows[w].activate_document(t);
                }
                requests.push(Request::Focus(self.windows[w].key));
                requests.push(Request::Repaint(self.windows[w].key));
            } else {
                self.windows[target].queue_drop(canonical);
            }
        }
        requests.push(Request::Repaint(key));
        requests
    }
}
