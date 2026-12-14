//! Persistence of an extension's key/value store (`storage/<id>.json`, owner-only, written atomically).

use plugin_host::KvStore;
use std::{collections::BTreeMap, path::Path};

/// Loads a store; a missing, oversized or corrupt file gives an empty store (never blocks loading the extension).
pub fn load(path: &Path) -> KvStore {
    let store = app_io::store::JsonStore::at(path.to_owned());
    let pairs: BTreeMap<String, String> = store.load_or_default();
    KvStore::from_pairs(pairs)
}

/// Writes the store if it changed since the last save.
pub fn save_if_dirty(path: &Path, kv: &mut KvStore) -> app_io::IoResult<()> {
    if !kv.take_dirty() {
        return Ok(());
    }
    let pairs: BTreeMap<&str, &str> = kv.pairs().collect();
    app_io::store::JsonStore::at(path.to_owned()).save(&pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_writes_only_when_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage").join("a.b.json");
        let mut kv = load(&path);
        assert!(kv.is_empty());
        save_if_dirty(&path, &mut kv).unwrap();
        assert!(!path.exists(), "nothing to write");
        kv.set("k", "v");
        save_if_dirty(&path, &mut kv).unwrap();
        assert_eq!(load(&path).get("k"), Some("v"));
        std::fs::write(&path, "{corrupt").unwrap();
        assert!(load(&path).is_empty());
    }
}
