//! A small key/value store with hard quotas, the only state an extension keeps between sessions.
//!
//! Keys and values are UTF-8 so the store persists as plain JSON. Quotas are checked before any change, so a refused
//! write leaves the store exactly as it was.

use std::collections::BTreeMap;

pub const MAX_KEYS: usize = 256;
pub const MAX_KEY_BYTES: usize = 128;
/// Total of all key and value bytes.
pub const MAX_TOTAL_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KvStore {
    entries: BTreeMap<String, String>,
    total: usize,
    dirty: bool,
}

impl KvStore {
    /// Builds a store from persisted pairs, keeping pairs in key order until a quota would be exceeded.
    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut store = Self::default();
        for (k, v) in pairs {
            store.set(&k, &v);
        }
        store.dirty = false;
        store
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Checks whether `key` and a value of `value_len` bytes would satisfy every quota without allocating.
    pub fn can_set(&self, key: &str, value_len: usize) -> bool {
        if key.is_empty() || key.len() > MAX_KEY_BYTES || key.chars().any(char::is_control) {
            return false;
        }
        let old = self.entries.get(key).map_or(0, |v| key.len() + v.len());
        let Some(added) = key.len().checked_add(value_len) else {
            return false;
        };
        let Some(total) = (self.total - old).checked_add(added) else {
            return false;
        };
        total <= MAX_TOTAL_BYTES && (old > 0 || self.entries.len() < MAX_KEYS)
    }

    /// Stores `value` under `key`; false (and no change) when the key is invalid or a quota would be exceeded.
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        if key.is_empty() || key.len() > MAX_KEY_BYTES || key.chars().any(char::is_control) {
            return false;
        }
        if self.entries.get(key).map(String::as_str) == Some(value) {
            return true;
        }
        let old = self.entries.get(key).map_or(0, |v| key.len() + v.len());
        let total = self.total - old + key.len() + value.len();
        if total > MAX_TOTAL_BYTES || (old == 0 && self.entries.len() >= MAX_KEYS) {
            return false;
        }
        self.entries.insert(key.to_owned(), value.to_owned());
        self.total = total;
        self.dirty = true;
        true
    }

    pub fn remove(&mut self, key: &str) {
        if let Some(v) = self.entries.remove(key) {
            self.total -= key.len() + v.len();
            self.dirty = true;
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total
    }

    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// True once after a change: persistence uses it to write only when something changed.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_remove_and_dirty_tracking() {
        let mut s = KvStore::default();
        assert!(s.set("a", "1") && s.set("a", "22"));
        assert_eq!(s.get("a"), Some("22"));
        assert_eq!((s.len(), s.total_bytes()), (1, 3));
        assert!(s.take_dirty() && !s.take_dirty());
        assert!(s.set("a", "22"), "unchanged write is idempotent");
        assert!(!s.take_dirty(), "unchanged write must not mark store dirty");
        s.remove("a");
        s.remove("missing");
        assert!(s.is_empty() && s.total_bytes() == 0 && s.take_dirty());
        assert_eq!(s.pairs().count(), 0);
    }

    #[test]
    fn invalid_keys_and_quota_overflows_change_nothing() {
        let mut s = KvStore::default();
        for bad in ["", "a\nb", &"k".repeat(MAX_KEY_BYTES + 1)] {
            assert!(!s.set(bad, "v"), "{bad:?}");
        }
        assert!(!s.set("big", &"x".repeat(MAX_TOTAL_BYTES)));
        assert!(!s.can_set("big", MAX_TOTAL_BYTES));
        assert!(!s.can_set("", 1));
        assert!(s.can_set("small", 10));
        for i in 0..MAX_KEYS {
            assert!(s.set(&format!("k{i}"), ""));
        }
        assert!(!s.set("one-more", ""), "key count quota");
        assert!(s.set("k0", "replacing an existing key is allowed"));
        assert_eq!(s.len(), MAX_KEYS);
    }

    #[test]
    fn loading_keeps_what_fits_and_starts_clean() {
        let pairs = (0..MAX_KEYS + 10).map(|i| (format!("k{i:04}"), "v".to_owned()));
        let mut s = KvStore::from_pairs(pairs);
        assert_eq!(s.len(), MAX_KEYS);
        assert!(!s.take_dirty());
    }
}
