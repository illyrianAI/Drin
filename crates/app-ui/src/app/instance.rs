use super::*;
use app_io::instance::{Instance, POLL_INTERVAL};

impl DrinApp {
    pub fn set_instance(&mut self, instance: Instance) {
        self.instance = Some(instance);
    }

    pub(super) fn poll_instance(&mut self) -> (Vec<Request>, Option<Duration>) {
        let Some(instance) = &self.instance else { return (Vec::new(), None) };
        let elapsed = self.last_instance_poll.map(|at| at.elapsed()).unwrap_or(POLL_INTERVAL);
        if elapsed < POLL_INTERVAL {
            return (Vec::new(), Some(POLL_INTERVAL - elapsed));
        }
        self.last_instance_poll = Some(Instant::now());
        let incoming = instance.receive();
        let mut requests = Vec::new();
        for message in incoming {
            let result = if self.quitting || self.quit_prompt || self.windows.is_empty() {
                Err("Drin is closing; finish or cancel closing before opening another file".into())
            } else if message.request.safe_mode && !self.safe_mode {
                Err("Drin is already running with extensions enabled; close it before starting --safe-mode".into())
            } else if message.request.development {
                Err("Close Drin before starting it with --extension-dev".into())
            } else {
                self.accept_external(&message.request.files, &mut requests)
            };
            if let Err(error) = message.respond(result) {
                if let Some(window) = self.windows.first_mut() {
                    window.toast(format!("Could not acknowledge open request: {error}"));
                }
            }
        }
        (requests, Some(POLL_INTERVAL))
    }

    pub(super) fn accept_external(&mut self, files: &[PathBuf], requests: &mut Vec<Request>) -> Result<(), String> {
        if self.drag.is_some() {
            return Err("Finish dragging before opening files".into());
        }
        let target = self.focused_window.and_then(|key| self.index_of(key)).unwrap_or(0);
        let Some(window) = self.windows.get(target) else { return Err("No open Drin window".into()) };
        if window.closed || !window.accepts_external(files.len()) {
            return Err("The active window is busy or its open queue is full; try again shortly".into());
        }
        let mut last = self.windows[target].key;
        let mut routes = Vec::with_capacity(files.len());
        for path in files {
            let canonical = app_io::files::canonicalize_or_clean(path);
            let found = self.windows.iter().enumerate().find_map(|(w, window)| {
                let tab = window.tabs.iter().position(|tab| tab.path() == Some(canonical.as_path()));
                (tab.is_some() || window.opening_path(&canonical)).then_some((w, tab))
            });
            if let Some((w, _)) = found {
                if self.windows[w].transfer_blocked() {
                    return Err("A requested document's window is busy or closing; try again shortly".into());
                }
            }
            routes.push((canonical, found));
        }
        for (canonical, found) in routes {
            if let Some((w, t)) = found {
                if let Some(t) = t {
                    self.windows[w].activate_document(t);
                }
                last = self.windows[w].key;
                requests.push(Request::Repaint(last));
            } else {
                self.windows[target].queue_open(canonical, None);
                last = self.windows[target].key;
                requests.push(Request::Repaint(last));
            }
        }
        requests.push(Request::Focus(last));
        Ok(())
    }
}
