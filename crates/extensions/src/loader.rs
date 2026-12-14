//! Loads an instance of an extension from its package file: re-reads it, checks it is still exactly the package
//! that was installed (hash and manifest), instantiates it under its limits and activates it with its settings.

use crate::{
    install,
    log::{LineKind, LogRing},
    manifest::Manifest,
    services::{push, Services},
    settings,
};
use plugin_host::{
    abi::{self, Kind},
    package, sha256, Limits, Loader, Plugin, PluginError,
};
use serde_json::{Map, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) struct PackageLoader {
    pub live_guests: std::sync::Weak<()>,
    pub path: PathBuf,
    /// Hash of the bytes that passed validation, including the most recent development reload.
    pub sha256: String,
    pub manifest: Arc<Manifest>,
    pub settings: Arc<Mutex<Map<String, Value>>>,
    pub log: Arc<Mutex<LogRing>>,
    /// Persistent storage location; `None` keeps storage in memory.
    pub storage_path: Option<PathBuf>,
    /// Shared live progress slot for the currently executing call.
    pub progress: Arc<Mutex<Option<plugin_host::Progress>>>,
}

fn load_error(message: impl Into<String>) -> PluginError {
    PluginError::Load(message.into())
}

impl PackageLoader {
    fn read(&self) -> Result<Vec<u8>, PluginError> {
        let (bytes, _) = app_io::files::read_limited(&self.path, package::MAX_PACKAGE_BYTES as u64)
            .map_err(|e| load_error(e.to_string()))?;
        if sha256::hex(&bytes) != self.sha256 {
            return Err(load_error("the package changed on disk after verification; reload or reinstall it"));
        }
        let parsed = package::parse(&bytes).map_err(|e| load_error(e.to_string()))?;
        let manifest = Manifest::parse(parsed.manifest).map_err(|e| load_error(e.to_string()))?;
        if manifest != *self.manifest {
            return Err(load_error("the package's manifest no longer matches the registered one; reload it"));
        }
        Ok(bytes)
    }
}

impl Loader for PackageLoader {
    fn load(&self) -> Result<Plugin, PluginError> {
        let bytes = self.read()?;
        let grants = install::grants(&self.manifest);
        let kv = grants.storage.then(|| self.storage_path.as_deref().map(crate::storage::load).unwrap_or_default());
        let services = Services {
            _instance: self.live_guests.upgrade(),
            log: self.log.clone(),
            kv,
            storage_path: self.storage_path.clone(),
            progress: self.progress.clone(),
        };
        let limits =
            Limits { memory_bytes: self.manifest.limits.memory_mib as usize * 1024 * 1024, ..Limits::default() };
        let m = &self.manifest;
        let size_kib = bytes.len() / 1024;
        let mut plugin = Plugin::load(&bytes, limits, grants, Box::new(services), &m.id, &m.name)?;
        // Drop the raw `.dpx` buffer (up to 8 MiB) before `Activate` allocates guest memory.
        drop(bytes);
        let values =
            settings::effective(&m.contributes.settings, &self.settings.lock().unwrap_or_else(|p| p.into_inner()));
        let response = plugin.request(Kind::Activate, &abi::activate_meta(&values), "")?;
        if let Err(reported) = abi::reported(response)? {
            return Err(load_error(format!("activation failed: {}", reported.message)));
        }
        push(&self.log, LineKind::Host, format!("loaded {} {} ({size_kib} KiB)", m.id, m.version));
        Ok(plugin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_host::testkit::{self, Reply, Script};

    fn setup(script: &Script) -> (tempfile::TempDir, PackageLoader) {
        let dir = tempfile::tempdir().unwrap();
        let manifest_text = testkit::manifest("acme.load", "1.0.0");
        let bytes = package::build(&script.wasm(), manifest_text.as_bytes()).unwrap();
        let path = dir.path().join("p.dpx");
        std::fs::write(&path, &bytes).unwrap();
        let loader = PackageLoader {
            live_guests: std::sync::Weak::new(),
            path,
            sha256: sha256::hex(&bytes),
            manifest: Arc::new(Manifest::parse(manifest_text.as_bytes()).unwrap()),
            settings: Arc::default(),
            log: Arc::default(),
            storage_path: None,
            progress: Arc::default(),
        };
        (dir, loader)
    }

    #[test]
    fn loads_activates_and_logs() {
        let (_dir, loader) = setup(&Script::new());
        assert!(loader.load().is_ok());
        assert!(loader.log.lock().unwrap().lines().any(|l| l.text.starts_with("loaded acme.load 1.0.0")));
    }

    #[test]
    fn refuses_tampered_files_changed_manifests_and_failed_activation() {
        let (_dir, loader) = setup(&Script::new());
        let mut bytes = std::fs::read(&loader.path).unwrap();
        bytes.push(0);
        std::fs::write(&loader.path, &bytes).unwrap();
        assert!(matches!(loader.load(), Err(PluginError::Load(m)) if m.contains("changed on disk")));
        let (_dir, mut loader) = setup(&Script::new());
        Arc::make_mut(&mut loader.manifest).name = "Different".into();
        assert!(matches!(loader.load(), Err(PluginError::Load(m)) if m.contains("no longer matches")));
        let (_dir, loader) =
            setup(&Script::new().reply(testkit::KIND_ACTIVATE, Reply::error(r#"{"message":"no config"}"#)));
        assert!(matches!(loader.load(), Err(PluginError::Load(m)) if m.contains("no config")));
        let (_dir, mut loader) = setup(&Script::new());
        loader.path = loader.path.with_extension("missing");
        assert!(loader.load().is_err());
    }
}
