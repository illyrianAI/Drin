//! What is installed (`extensions/state.json`): each extension's pinned package hash, signer, cached manifest,
//! settings, enabled flag and one previous version for rollback. Re-validated on every load: the file is input too.

use crate::{
    internet::{InternetGrant, PERMISSION},
    manifest::Manifest,
    trust, MAX_INSTALLED,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

mod arc_manifest {
    use crate::manifest::Manifest;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(v: &Arc<Manifest>, s: S) -> Result<S::Ok, S::Error> {
        v.as_ref().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<Manifest>, D::Error> {
        Manifest::deserialize(d).map(Arc::new)
    }
}

pub const STATE_FILE: &str = "state.json";
pub const MAX_TRUSTED_KEYS: usize = 64;

/// One pinned package version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pinned {
    pub sha256: String,
    /// Public key (hex) the package was signed with, if any.
    pub signer: Option<String>,
    #[serde(with = "arc_manifest")]
    pub manifest: Arc<Manifest>,
    #[serde(default, skip_serializing_if = "InternetGrant::is_default")]
    pub internet: InternetGrant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub current: Pinned,
    pub enabled: bool,
    #[serde(default)]
    pub settings: Map<String, Value>,
    #[serde(default)]
    pub previous: Option<Pinned>,
}

impl Installed {
    pub fn id(&self) -> &str {
        &self.current.manifest.id
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub trusted_keys: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<Installed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) builtin_git: Option<Installed>,
}

pub fn package_path(root: &Path, id: &str, sha256: &str) -> PathBuf {
    root.join("packages").join(id).join(format!("{sha256}.dpx"))
}

pub fn storage_path(root: &Path, id: &str) -> PathBuf {
    root.join("storage").join(format!("{id}.json"))
}

fn valid_pin(p: &Pinned) -> bool {
    p.sha256.len() == 64
        && p.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && p.signer.as_deref().is_none_or(|k| trust::normalize_key(k).as_deref() == Some(k))
        && p.manifest.check().is_ok()
}

impl State {
    /// Loads and re-validates the state; invalid entries are dropped and reported (their files stay on disk).
    pub fn load(root: &Path) -> (Self, Vec<String>) {
        let store = app_io::store::JsonStore::at(root.join(STATE_FILE));
        let mut state = match store.load_deserialized_checked::<State>() {
            Ok(Some(state)) => state,
            Ok(None) => return (Self::default(), Vec::new()),
            Err(()) => {
                return (
                    Self::default(),
                    vec!["The extension list was unreadable; extensions were not loaded.".into()],
                );
            }
        };
        if let Some(git) = &mut state.builtin_git {
            git.current.internet.validate(git.current.manifest.has_permission(PERMISSION));
        }
        let mut problems = Vec::new();
        let mut seen = HashSet::new();
        state.extensions.retain_mut(|e| {
            for pin in std::iter::once(&mut e.current).chain(&mut e.previous) {
                pin.internet.validate(pin.manifest.has_permission(PERMISSION));
            }
            let ok =
                valid_pin(&e.current) && e.previous.as_ref().is_none_or(valid_pin) && seen.insert(e.id().to_owned());
            if !ok {
                problems.push(format!("Ignored an invalid entry for `{}` in the extension list.", e.id()));
            }
            ok
        });
        if state.extensions.len() > MAX_INSTALLED {
            state.extensions.truncate(MAX_INSTALLED);
            problems.push(format!("Only the first {MAX_INSTALLED} extensions were loaded."));
        }
        let mut keys: Vec<String> = state.trusted_keys.iter().filter_map(|k| trust::normalize_key(k)).collect();
        keys.dedup();
        keys.truncate(MAX_TRUSTED_KEYS);
        state.trusted_keys = keys;
        (state, problems)
    }

    pub fn save(&self, root: &Path) -> app_io::IoResult<()> {
        app_io::store::JsonStore::at(root.join(STATE_FILE)).save_compact(self)
    }

    pub fn get(&self, id: &str) -> Option<&Installed> {
        self.extensions.iter().find(|e| e.id() == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Installed> {
        self.extensions.iter_mut().find(|e| e.id() == id)
    }

    pub fn trust_key(&mut self, key: &str) {
        if let Some(k) = trust::normalize_key(key) {
            if !self.trusted_keys.contains(&k) && self.trusted_keys.len() < MAX_TRUSTED_KEYS {
                self.trusted_keys.push(k);
            }
        }
    }

    pub fn untrust_key(&mut self, key: &str) -> bool {
        let Some(k) = trust::normalize_key(key) else {
            return false;
        };
        let before = self.trusted_keys.len();
        self.trusted_keys.retain(|existing| existing != &k);
        self.trusted_keys.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str) -> Manifest {
        Manifest::parse(format!(r#"{{"schema":1,"id":"{id}","version":"1.0.0","name":"N","api":1}}"#).as_bytes())
            .unwrap()
    }

    fn entry(id: &str) -> Installed {
        let current = Pinned {
            sha256: "a".repeat(64),
            signer: None,
            manifest: Arc::new(manifest(id)),
            internet: InternetGrant::default(),
        };
        Installed { current, enabled: true, settings: Map::new(), previous: None }
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        state.extensions.push(entry("a.one"));
        state.trust_key(&"AB".repeat(32));
        state.trust_key(&"ab".repeat(32));
        state.trust_key("junk");
        state.save(dir.path()).unwrap();
        let (loaded, problems) = State::load(dir.path());
        assert!(problems.is_empty());
        assert_eq!(loaded, state);
        assert_eq!(loaded.trusted_keys.len(), 1);
        assert!(loaded.get("a.one").is_some() && loaded.get("a.two").is_none());
        assert!(state.untrust_key(&"ab".repeat(32)));
        assert!(!state.untrust_key(&"ab".repeat(32)));
        assert!(state.trusted_keys.is_empty());
    }

    #[test]
    fn missing_or_corrupt_files_give_an_empty_state() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(State::load(dir.path()), (State::default(), vec![]));
        std::fs::write(dir.path().join(STATE_FILE), r#"{"extensions": 5}"#).unwrap();
        let (state, problems) = State::load(dir.path());
        assert!(state.extensions.is_empty() && problems.len() == 1);
    }

    #[test]
    fn invalid_entries_are_dropped_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut bad_hash = entry("a.hash");
        bad_hash.current.sha256 = "XYZ".into();
        let mut bad_signer = entry("a.signer");
        bad_signer.current.signer = Some("nothex".into());
        let mut bad_manifest = entry("a.manifest");
        Arc::make_mut(&mut bad_manifest.current.manifest).api = 9;
        let state = State {
            trusted_keys: vec!["short".into()],
            extensions: vec![entry("a.ok"), bad_hash, bad_signer, bad_manifest, entry("a.ok")],
            ..State::default()
        };
        std::fs::write(dir.path().join(STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let (loaded, problems) = State::load(dir.path());
        assert_eq!(loaded.extensions.len(), 1);
        assert_eq!(problems.len(), 4);
        assert!(loaded.trusted_keys.is_empty());
    }

    #[test]
    fn the_installed_count_is_capped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let state = State {
            trusted_keys: vec![],
            extensions: (0..MAX_INSTALLED + 3).map(|i| entry(&format!("a.e{i}"))).collect(),
            ..State::default()
        };
        std::fs::write(dir.path().join(STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let (loaded, problems) = State::load(dir.path());
        assert_eq!(loaded.extensions.len(), MAX_INSTALLED);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn paths_are_namespaced_by_id() {
        let root = Path::new("/r");
        assert_eq!(package_path(root, "a.b", "ff"), Path::new("/r/packages/a.b/ff.dpx"));
        assert_eq!(storage_path(root, "a.b"), Path::new("/r/storage/a.b.json"));
    }
}
