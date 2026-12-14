//! Which windows and files were open, so they can be restored on next launch.

use crate::store::JsonStore;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Most windows and most files per window restored from a session file (a hostile file may list millions).
pub const MAX_WINDOWS: usize = 32;
pub const MAX_FILES_PER_WINDOW: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    pub files: Vec<PathBuf>,
    pub active: usize,
    /// Outer position and inner size, if known.
    pub position: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub windows: Vec<WindowState>,
}

impl WindowState {
    /// Absolute paths only, bounded count, finite geometry.
    pub fn sanitize(&mut self) {
        self.files.retain(|p| p.is_absolute());
        self.files.truncate(MAX_FILES_PER_WINDOW);
        self.active = self.active.min(self.files.len().saturating_sub(1));
        let finite = |v: &Option<[f32; 2]>| v.is_some_and(|a| a.iter().all(|x| x.is_finite()));
        if !finite(&self.position) {
            self.position = None;
        }
        if !finite(&self.size) {
            self.size = None;
        }
    }
}

impl Session {
    pub const FILE: &'static str = "session.json";

    /// Drops files that no longer exist and windows left with nothing to show.
    pub fn prune_missing(&mut self) {
        for w in &mut self.windows {
            w.files.retain(|p| p.is_file());
            w.active = w.active.min(w.files.len().saturating_sub(1));
        }
        self.windows.retain(|w| !w.files.is_empty());
    }

    /// Builds a session from untrusted JSON: windows that do not parse are dropped (the others survive), counts are
    /// capped and every window is sanitised.
    pub fn from_value(value: &serde_json::Value) -> Self {
        use serde::Deserialize;
        let windows = value.get("windows").and_then(serde_json::Value::as_array).map_or_else(Vec::new, |list| {
            list.iter()
                .take(MAX_WINDOWS)
                .filter_map(|w| WindowState::deserialize(w).ok())
                .map(|mut w| {
                    w.sanitize();
                    w
                })
                .collect()
        });
        Self { windows }
    }

    pub fn load_from(store: &JsonStore) -> Self {
        let mut s = store.load_value().map(|v| Self::from_value(&v)).unwrap_or_default();
        s.prune_missing();
        s
    }

    pub fn load() -> Self {
        JsonStore::in_config_dir(Self::FILE).map(|s| Self::load_from(&s)).unwrap_or_default()
    }

    pub fn save_to(&self, store: &JsonStore) -> crate::IoResult<()> {
        store.save(self)
    }

    pub fn save(&self) -> crate::IoResult<()> {
        self.save_to(&JsonStore::in_config_dir(Self::FILE)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_roundtrip_and_prune() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.md");
        std::fs::write(&real, "x").unwrap();
        let session = Session {
            windows: vec![
                WindowState { files: vec![real.clone(), dir.path().join("gone.md")], active: 1, ..Default::default() },
                WindowState { files: vec![dir.path().join("gone2.md")], ..Default::default() },
            ],
        };
        let store = JsonStore::at(dir.path().join("sub/session.json"));
        store.save(&session).unwrap();
        let mut loaded: Session = store.load_or_default();
        assert_eq!(loaded, session);
        loaded.prune_missing();
        assert_eq!(loaded.windows.len(), 1);
        assert_eq!(loaded.windows[0].files, vec![real]);
        assert_eq!(loaded.windows[0].active, 0);
    }

    #[test]
    fn corrupt_file_gives_default() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        std::fs::write(&p, "{not json").unwrap();
        assert_eq!(JsonStore::at(p).load_or_default::<Session>(), Session::default());
    }

    fn abs_file(name: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\").join(name)
        } else {
            PathBuf::from("/").join(name)
        }
    }

    #[test]
    fn hostile_counts_are_capped_and_bad_windows_dropped_without_losing_the_rest() {
        let files: Vec<String> =
            (0..10_000).map(|i| abs_file(&format!("f{i}")).to_string_lossy().into_owned()).collect();
        let mut windows: Vec<serde_json::Value> = (0..500).map(|_| serde_json::json!({ "files": files })).collect();
        windows.insert(1, serde_json::json!({ "files": "not a list" }));
        windows.insert(2, serde_json::json!(42));
        let s = Session::from_value(&serde_json::json!({ "windows": windows }));
        assert_eq!(s.windows.len(), MAX_WINDOWS - 2, "the cap applies before parsing; two bad entries were dropped");
        assert!(s.windows.iter().all(|w| w.files.len() == MAX_FILES_PER_WINDOW));
    }

    #[test]
    fn non_object_and_missing_windows_give_an_empty_session() {
        for v in
            [serde_json::json!([]), serde_json::json!(null), serde_json::json!({ "windows": 3 }), serde_json::json!({})]
        {
            assert_eq!(Session::from_value(&v), Session::default());
        }
    }

    #[test]
    fn a_window_state_is_made_safe() {
        let abs = abs_file("abs.txt");
        let mut w = WindowState {
            files: vec!["rel.txt".into(), abs.clone()],
            active: 99,
            position: Some([f32::NAN, 0.0]),
            size: Some([800.0, f32::INFINITY]),
        };
        w.sanitize();
        assert_eq!(w.files, [abs]);
        assert_eq!((w.active, w.position, w.size), (0, None, None));
        let mut ok = WindowState { position: Some([1.0, 2.0]), size: Some([800.0, 600.0]), ..Default::default() };
        ok.sanitize();
        assert_eq!((ok.position, ok.size), (Some([1.0, 2.0]), Some([800.0, 600.0])));
    }

    #[test]
    fn session_round_trips_through_a_store_and_prunes_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.md");
        std::fs::write(&real, "x").unwrap();
        let session = Session {
            windows: vec![WindowState {
                files: vec![real.clone(), dir.path().join("gone")],
                size: Some([900.0, 700.0]),
                ..Default::default()
            }],
        };
        let store = JsonStore::at(dir.path().join("s/session.json"));
        session.save_to(&store).unwrap();
        let back = Session::load_from(&store);
        assert_eq!(back.windows.len(), 1);
        assert_eq!(back.windows[0].files, [real]);
        assert_eq!(back.windows[0].size, Some([900.0, 700.0]));
    }
}
