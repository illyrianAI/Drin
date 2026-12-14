//! Generic JSON persistence for settings and session; one implementation for both.

use crate::{files, paths, IoError, IoResult};
use serde::{de::DeserializeOwned, Serialize};
use std::path::PathBuf;

/// Settings and session files larger than this are ignored (they are never legitimately that big).
pub const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

/// A JSON file in the config dir, or an explicit location (used by tests).
pub struct JsonStore {
    path: PathBuf,
}

impl JsonStore {
    pub fn in_config_dir(file_name: &str) -> IoResult<Self> {
        Ok(Self { path: paths::config_dir()?.join(file_name) })
    }

    /// Uses an explicit private store. A non-empty parent must be application-owned: saving makes it private.
    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    /// Loads the value, or `T::default()` if the file is missing or unreadable (never blocks startup).
    pub fn load_or_default<T: DeserializeOwned + Default>(&self) -> T {
        crate::files::read_limited(&self.path, MAX_CONFIG_BYTES)
            .ok()
            .and_then(|(b, _)| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// The parsed JSON document (size-capped), or `None` if the file is missing, too big or not JSON. Callers pick the
    /// fields they understand, so one wrong-typed field never discards the rest.
    pub fn load_value(&self) -> Option<serde_json::Value> {
        crate::files::read_limited(&self.path, MAX_CONFIG_BYTES).ok().and_then(|(b, _)| serde_json::from_slice(&b).ok())
    }

    /// Deserializes directly from the file bytes without building an intermediate `serde_json::Value` DOM.
    /// Returns `Ok(None)` when the file does not exist, `Err(())` when it exists but is unreadable or invalid.
    #[allow(clippy::result_unit_err)]
    pub fn load_deserialized_checked<T: DeserializeOwned>(&self) -> Result<Option<T>, ()> {
        match crate::files::read_limited(&self.path, MAX_CONFIG_BYTES) {
            Ok((bytes, _)) => serde_json::from_slice(&bytes).map(Some).map_err(|_| ()),
            Err(IoError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(()),
        }
    }

    pub fn save<T: Serialize>(&self, value: &T) -> IoResult<()> {
        if let Some(dir) = self.path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            // Settings and session files contain private state. Keep their containing
            // directory private as well: a 0600 file still leaks names and metadata
            // through a world-searchable 0755 directory.
            files::ensure_private_dir(dir)?;
        }
        let json =
            serde_json::to_vec_pretty(value).map_err(|e| IoError::Json { path: self.path.clone(), source: e })?;
        if json.len() as u64 > MAX_CONFIG_BYTES {
            return Err(IoError::TooLarge { path: self.path.clone(), len: json.len() as u64, limit: MAX_CONFIG_BYTES });
        }
        files::write_private_bytes(&self.path, &json)
    }

    /// Saves compact JSON (no pretty whitespace) for machine-owned private stores such as `extensions/state.json`.
    pub fn save_compact<T: Serialize>(&self, value: &T) -> IoResult<()> {
        if let Some(dir) = self.path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            files::ensure_private_dir(dir)?;
        }
        let json = serde_json::to_vec(value).map_err(|e| IoError::Json { path: self.path.clone(), source: e })?;
        if json.len() as u64 > MAX_CONFIG_BYTES {
            return Err(IoError::TooLarge { path: self.path.clone(), len: json.len() as u64, limit: MAX_CONFIG_BYTES });
        }
        files::write_private_bytes(&self.path, &json)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn saving_private_json_tightens_the_containing_directory() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        std::fs::create_dir(&config).unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o755)).unwrap();

        JsonStore::at(config.join("settings.json")).save(&serde_json::json!({"private": true})).unwrap();

        assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(config.join("settings.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
