//! Crash attribution: while an extension's code runs, its id is recorded in `inflight.json` (owner-only, cleared when
//! nothing is running). If Drin dies in the middle (an abort, an out-of-memory kill), the next start finds the file,
//! turns the named extensions off and says so, instead of letting a crash loop repeat.

use plugin_host::CallObserver;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub const FILE: &str = "inflight.json";
const MAX_IDS: usize = 64;

struct InflightState {
    /// Extension id -> number of calls running.
    running: BTreeMap<String, u32>,
    file: Option<app_io::files::PrivateMarkerFile>,
    dir_ready: bool,
    buf: Vec<u8>,
}

pub struct Inflight {
    path: PathBuf,
    state: Mutex<InflightState>,
}

impl Inflight {
    pub fn new(root: &std::path::Path) -> Arc<Self> {
        Arc::new(Self {
            path: root.join(FILE),
            state: Mutex::new(InflightState {
                running: BTreeMap::new(),
                file: None,
                dir_ready: false,
                buf: Vec::new(),
            }),
        })
    }

    fn write(&self, state: &mut InflightState) {
        if state.running.is_empty() {
            if let Some(file) = state.file.as_mut() {
                let _ = file.clear();
            }
            return;
        }
        if !state.dir_ready {
            if let Some(dir) = self.path.parent() {
                if app_io::files::ensure_private_dir(dir).is_ok() {
                    state.dir_ready = true;
                }
            } else {
                state.dir_ready = true;
            }
        }
        if state.file.is_none() {
            match app_io::files::PrivateMarkerFile::open(&self.path) {
                Ok(f) => state.file = Some(f),
                Err(_) => {
                    state.dir_ready = false;
                    return;
                }
            }
        }
        state.buf.clear();
        let ids: Vec<&str> = state.running.keys().map(String::as_str).take(MAX_IDS).collect();
        if serde_json::to_writer(&mut state.buf, &ids).is_ok() {
            if let Some(file) = state.file.as_mut() {
                if file.write_bytes(&state.buf).is_err() {
                    state.file = None;
                    state.dir_ready = false;
                }
            }
        }
    }

    /// An observer for extension `id`.
    pub fn observer(self: &Arc<Self>, id: &str) -> Arc<dyn CallObserver> {
        Arc::new(Marker { inflight: self.clone(), id: id.to_owned() })
    }

    /// The ids a previous run left behind (it ended while their code was running); removes the file.
    pub fn recover(root: &std::path::Path) -> Vec<String> {
        let path = root.join(FILE);
        match app_io::files::read_limited(&path, 16 * 1024) {
            Ok((bytes, _)) => {
                let _ = std::fs::remove_file(&path);
                if bytes.is_empty() {
                    return Vec::new();
                }
                serde_json::from_slice::<Vec<String>>(&bytes)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|i| (1..=65).contains(&i.len()))
                    .take(MAX_IDS)
                    .collect()
            }
            Err(app_io::IoError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => {
                let _ = std::fs::remove_file(&path);
                Vec::new()
            }
        }
    }
}

impl Drop for Inflight {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|p| p.into_inner());
        let empty = state.running.is_empty();
        state.file = None;
        if empty {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct Marker {
    inflight: Arc<Inflight>,
    id: String,
}

impl CallObserver for Marker {
    fn begin(&self) {
        let mut state = self.inflight.state.lock().unwrap_or_else(|p| p.into_inner());
        let first = *state.running.entry(self.id.clone()).and_modify(|n| *n += 1).or_insert(1) == 1;
        if first {
            self.inflight.write(&mut state);
        }
    }

    fn end(&self) {
        let mut state = self.inflight.state.lock().unwrap_or_else(|p| p.into_inner());
        let gone = match state.running.get_mut(&self.id) {
            Some(n) if *n > 1 => {
                *n -= 1;
                false
            }
            Some(_) => state.running.remove(&self.id).is_some(),
            None => false,
        };
        if gone {
            self.inflight.write(&mut state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_exists_exactly_while_code_runs_and_recovery_reads_then_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let inflight = Inflight::new(dir.path());
        let (a, b) = (inflight.observer("acme.a"), inflight.observer("acme.b"));
        let file = dir.path().join(FILE);
        assert!(!file.exists());
        a.begin();
        a.begin(); // nested/concurrent call of the same extension
        b.begin();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"["acme.a","acme.b"]"#);
        a.end();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"["acme.a","acme.b"]"#);
        b.end();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"["acme.a"]"#);
        a.end();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "", "nothing running, nothing recorded");
        a.end(); // an extra end is harmless
        a.begin();
        // Close handle before recovery (Windows forbids deleting an open file while held).
        drop((a, b));
        // Simulate crash: force-keep the written content by inspecting before Drop removes an empty file.
        // Because `running` is non-empty ("acme.a"), Drop will leave `inflight.json` intact.
        drop(inflight);
        assert_eq!(Inflight::recover(dir.path()), ["acme.a"]);
        assert!(!file.exists(), "recovery clears the file");
        assert!(Inflight::recover(dir.path()).is_empty());
        std::fs::write(&file, "not json").unwrap();
        assert!(Inflight::recover(dir.path()).is_empty() && !file.exists());
    }
}
