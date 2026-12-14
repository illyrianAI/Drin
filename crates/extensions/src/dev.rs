//! Development packages: loaded without installing (Developer mode), unsigned allowed, storage in memory,
//! reloaded automatically when the file changes.

use crate::{
    install,
    log::LineKind,
    runtime::{Origin, Runtime},
    services::push,
    ExtError,
};
use plugin_host::package;
use serde_json::Map;
use std::{path::Path, time::Instant};

struct DevWatch {
    path: std::path::PathBuf,
    stamp: Option<app_io::FileStamp>,
    // Each registration has its own settings allocation. Keep that identity across asynchronous validation.
    settings: std::sync::Arc<std::sync::Mutex<Map<String, serde_json::Value>>>,
}

impl Runtime {
    pub fn set_developer_mode(&self, on: bool) {
        let mut inner = self.inner();
        if inner.developer_mode == on {
            return;
        }
        inner.developer_mode = on;
        if !on && inner.has_dev {
            let ids: Vec<_> =
                inner.entries.iter().filter(|e| e.origin == Origin::Development).map(|e| e.id.clone()).collect();
            for id in ids {
                inner.remove_entry(&id);
                inner.parked_logs.retain(|(key, _)| key != &id);
            }
            inner.changed();
        } else {
            inner.generation += 1;
        }
    }

    pub fn developer_mode_available(&self) -> bool {
        let inner = self.inner();
        inner.policy.developer_mode_allowed() && !inner.safe_mode
    }

    /// Loads a package for development: not installed, unsigned allowed (unless policy requires signatures),
    /// in-memory storage, reloaded on change.
    pub fn load_dev(&self, path: &Path) -> Result<String, ExtError> {
        self.load_dev_checked(path, None)
    }

    fn load_dev_checked(&self, path: &Path, expected: Option<&DevWatch>) -> Result<String, ExtError> {
        let policy = {
            let inner = self.inner();
            if !inner.policy.developer_mode_allowed() || inner.safe_mode {
                return Err(ExtError::Policy("developer mode is not allowed here".into()));
            }
            if !inner.developer_mode {
                return Err(ExtError::Policy("turn on Developer mode first".into()));
            }
            inner.policy.clone()
        };
        let (bytes, stamp) = app_io::files::read_limited(path, package::MAX_PACKAGE_BYTES as u64)?;
        let info = install::inspect_bytes(bytes, &[], &policy)?;
        let signer = info.trust.key().map(str::to_owned);
        let id = info.manifest.id.clone();
        let mut inner = self.inner();
        if !inner.developer_mode || !inner.policy.developer_mode_allowed() || inner.safe_mode {
            return Err(ExtError::Policy("Developer mode is no longer available".into()));
        }
        if let Some(watch) = expected {
            if !inner.entries.iter().any(|e| e.id == id && std::sync::Arc::ptr_eq(&e.settings, &watch.settings)) {
                return Err(ExtError::Conflict("Development package changed during reload".into()));
            }
        }
        inner.check_replaceable(&id)?;
        if inner.entries.iter().any(|e| e.id == id && e.origin != Origin::Development) {
            return Err(ExtError::Conflict(format!(
                "`{id}` is installed; disable it before loading a development copy"
            )));
        }
        // Pin this exact verified build until a subsequent reload has passed all checks.
        inner.register(
            std::sync::Arc::new(info.manifest),
            path.to_owned(),
            info.sha256,
            signer,
            Origin::Development,
            Map::new(),
        );
        if let Some(e) = inner.entries.iter_mut().find(|e| e.id == id) {
            e.dev = Some((path.to_owned(), stamp));
            push(&e.log, LineKind::Host, format!("development package loaded from {}", path.display()));
        }
        Ok(id)
    }

    /// Reloads every development package now ("Developer: Reload Extensions").
    pub fn reload_dev(&self) -> Vec<String> {
        let paths: Vec<_> =
            self.inner().entries.iter().filter_map(|e| e.dev.as_ref().map(|(p, _)| p.clone())).collect();
        paths.iter().filter_map(|p| self.load_dev(p).ok()).collect()
    }

    /// Reloads development packages whose file changed (checked at most once per second). Only the file stamps are
    /// read here; reading and validating the package happens on a worker, never on the caller's (UI) thread.
    pub(crate) fn poll_dev(&self) {
        let mut changed: Vec<_> = {
            let mut inner = self.inner();
            if inner.dev_reloading
                || !inner.developer_mode
                || inner.last_dev_poll.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))
            {
                return;
            }
            inner.last_dev_poll = Some(Instant::now());
            inner.dev_reloading = true;
            inner
                .entries
                .iter()
                .filter_map(|e| {
                    let (path, stamp) = e.dev.as_ref()?;
                    Some(DevWatch { path: path.clone(), stamp: *stamp, settings: e.settings.clone() })
                })
                .collect()
        };
        // A slow metadata probe must never hold the runtime lock.
        changed.retain_mut(|watch| {
            let observed = app_io::FileStamp::of(&watch.path);
            std::mem::replace(&mut watch.stamp, observed) != observed
        });
        if changed.is_empty() {
            self.inner().dev_reloading = false;
            return;
        }
        let runtime = self.clone();
        let work = move || {
            for watch in changed {
                let path = &watch.path;
                let message = match runtime.load_dev_checked(path, Some(&watch)) {
                    Ok(id) => format!("Reloaded {id} from {}", path.display()),
                    Err(e) => {
                        // Keep the last verified guest. Retry on the next file change
                        // or explicit Reload, without reporting the same failure every second.
                        let mut inner = runtime.inner();
                        let Some(entry) =
                            inner.entries.iter_mut().find(|e| std::sync::Arc::ptr_eq(&e.settings, &watch.settings))
                        else {
                            continue;
                        };
                        if let Some((_, stamp)) = &mut entry.dev {
                            *stamp = watch.stamp;
                        }
                        format!("Could not reload {}: {e}", path.display())
                    }
                };
                runtime.inner().messages.push(message);
            }
            runtime.inner().dev_reloading = false;
        };
        if let Err(e) = std::thread::Builder::new().name("drin-ext-reload".into()).spawn(work) {
            let mut inner = self.inner();
            inner.dev_reloading = false;
            inner.messages.push(format!("Could not start a reload: {e}"));
        }
    }
}
