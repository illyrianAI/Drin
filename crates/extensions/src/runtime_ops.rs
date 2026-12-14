//! Runtime operations that change what is installed or registered: start-up, install, update, rollback, enable,
//! settings and development packages. Each persists through `install` before touching the registry.

use crate::{
    install::{self, InstallAction, PackageInfo},
    log::LineKind,
    policy::PolicyState,
    runtime::{lock, Inner, Origin, Runtime, StartOptions},
    services::push,
    source_control,
    state::{package_path, Pinned, State},
    trust::Trust,
    ExtError,
};
use serde_json::Value;
use std::{
    path::Path,
    sync::{atomic::AtomicU64, Arc, Mutex},
};

fn check_installed_policy(policy: &PolicyState, pin: &Pinned) -> Result<(), ExtError> {
    let trust = match &pin.signer {
        Some(key) => Trust::Signed { key: key.clone(), trusted: true },
        None => Trust::Unsigned,
    };
    install::check_policy(policy, &pin.manifest.id, &pin.sha256, &trust)
}

impl Inner {
    /// Publish only enabled, user-managed packages after a successful state commit.
    fn refresh_installed(&mut self, root: &Path, id: &str) {
        if let Some(e) = self.state.get(id).filter(|e| e.enabled && self.extensions_enabled()) {
            let path = package_path(root, id, &e.current.sha256);
            self.register(
                e.current.manifest.clone(),
                path,
                e.current.sha256.clone(),
                e.current.signer.clone(),
                Origin::Installed,
                e.settings.clone(),
            );
        } else {
            // Inactive packages have no live entry but still affect the catalog.
            self.generation += 1;
        }
    }
}

impl Runtime {
    /// Loads the policy and state and registers every enabled extension (nothing runs until first use).
    pub fn start(options: StartOptions) -> Runtime {
        let policy = options.policy.unwrap_or(PolicyState::Absent);
        let log_version = Arc::new(AtomicU64::new(0));
        let mut inner = Inner {
            root: options.root,
            developer_mode: options.developer_mode,
            safe_mode: options.safe_mode,
            builtin_git: options.builtin_git,
            policy,
            state: State::default(),
            entries: Vec::new(),
            commands: Arc::default(),
            tables: Default::default(),
            providers: Arc::default(),
            inflight: None,
            next_handle: 0,
            messages: Vec::new(),
            generation: 0,
            idle_generation: 0,
            last_dev_poll: None,
            next_idle_check: None,
            live_guests: Arc::new(()),
            has_dev: false,
            catalog: None,
            dev_reloading: false,
            parked_logs: Vec::new(),
            log_version: log_version.clone(),
        };
        if let Some(root) = inner.root.clone() {
            let (state, problems) = State::load(&root);
            inner.state = state;
            inner.messages.extend(problems);
            // A previous run that ended while an extension's code was running: turn those extensions off.
            let mut state_dirty = false;
            for id in crate::inflight::Inflight::recover(&root) {
                let name = inner.state.get(&id).map(|e| e.current.manifest.name.clone());
                match name {
                    Some(name) => {
                        if let Some(e) = inner.state.get_mut(&id) {
                            e.enabled = false;
                            state_dirty = true;
                        }
                        inner.messages.push(format!(
                            "Drin closed unexpectedly while {name} was running, so it was turned off. Enable it again in the Extensions panel if you trust it."
                        ));
                    }
                    None => inner.messages.push(format!(
                        "Drin closed unexpectedly while the extension `{id}` was running; it is not installed, so it cannot be turned off here."
                    )),
                }
            }
            if state_dirty {
                let _ = inner.state.save(&root);
            }
            inner.inflight = Some(crate::inflight::Inflight::new(&root));
        }
        source_control::provision_builtin(&mut inner);
        if let PolicyState::Broken(reason) = &inner.policy {
            inner.messages.push(format!("Extensions are disabled: the admin policy is unusable ({reason})."));
        }
        let runtime = Runtime { inner: Arc::new(Mutex::new(inner)), installs: Arc::default(), log_version };
        if runtime.inner().extensions_enabled() {
            if let Some(dir) = options.system_dir {
                runtime.register_system(&dir);
            }
            runtime.register_installed();
            for path in options.dev_paths {
                if let Err(e) = runtime.load_dev(&path) {
                    runtime.inner().messages.push(format!("{}: {e}", path.display()));
                }
            }
        }
        runtime
    }

    /// Registers the `.dpx` packages an administrator provisioned (at most 32, regular files only). Each goes through
    /// the same inspection and policy as an install; the user cannot disable or remove them.
    fn register_system(&self, dir: &Path) {
        let (keys, policy) = {
            let inner = self.inner();
            (inner.state.trusted_keys.clone(), inner.policy.clone())
        };
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "dpx"))
            .take(crate::MAX_INSTALLED + 1)
            .collect();
        files.sort();
        let mut inner = self.inner();
        if files.len() > crate::MAX_INSTALLED {
            files.truncate(crate::MAX_INSTALLED);
            inner.messages.push(format!("Only the first {} managed extensions were loaded.", crate::MAX_INSTALLED));
        }
        let mut added = false;
        for path in files {
            if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                continue;
            }
            match install::inspect_file(&path, &keys, &policy) {
                Ok(info) if inner.reserves_git(&info.manifest.id) => continue,
                Ok(info) if inner.entries.iter().any(|e| e.id == info.manifest.id) => {
                    inner.messages.push(format!(
                        "Managed extension {} is provisioned twice; the first one is used.",
                        info.manifest.id
                    ));
                }
                Ok(info) => {
                    let signer = info.trust.key().map(str::to_owned);
                    inner.register_without_rebuild(
                        Arc::new(info.manifest),
                        path,
                        info.sha256,
                        signer,
                        Origin::System,
                        Default::default(),
                    );
                    added = true;
                }
                Err(e) => inner.messages.push(format!("Managed extension {} not loaded: {e}", path.display())),
            }
        }
        if added {
            inner.changed();
        }
    }

    fn register_installed(&self) {
        let mut inner = self.inner();
        let Some(root) = inner.root.clone() else { return };
        let count = inner.state.extensions.len();
        let mut added = false;
        for idx in 0..count {
            if !inner.state.extensions[idx].enabled {
                continue;
            }
            let id = inner.state.extensions[idx].id().to_owned();
            if inner.reserves_git(&id) {
                continue;
            }
            if inner.entries.iter().any(|x| x.id == id && x.origin == Origin::System) {
                let name = inner.state.extensions[idx].current.manifest.name.clone();
                inner
                    .messages
                    .push(format!("{name} is provisioned by your administrator; the installed copy is ignored."));
                continue;
            }
            if let Err(err) = check_installed_policy(&inner.policy, &inner.state.extensions[idx].current) {
                let name = inner.state.extensions[idx].current.manifest.name.clone();
                inner.messages.push(format!("{name} not loaded: {err}"));
                continue;
            }
            let e = &inner.state.extensions[idx];
            let path = package_path(&root, e.id(), &e.current.sha256);
            let sha = e.current.sha256.clone();
            let manifest = e.current.manifest.clone();
            let signer = e.current.signer.clone();
            let settings = e.settings.clone();
            inner.register_without_rebuild(manifest, path, sha, signer, Origin::Installed, settings);
            added = true;
        }
        if added {
            inner.changed();
        }
    }

    pub(crate) fn require_root(inner: &Inner) -> Result<std::path::PathBuf, ExtError> {
        inner.root.clone().ok_or_else(|| ExtError::Io("no configuration directory to install extensions into".into()))
    }

    /// Runs every check on a package file before the user is asked to install it.
    pub fn inspect(&self, path: &Path) -> Result<PackageInfo, ExtError> {
        let (keys, policy) = {
            let inner = self.inner();
            if inner.safe_mode {
                return Err(ExtError::Policy("extensions cannot be installed in safe mode".into()));
            }
            (inner.state.trusted_keys.clone(), inner.policy.clone())
        };
        let info = install::inspect_file(path, &keys, &policy)?;
        self.plan(&info)?;
        Ok(info)
    }

    /// What installing `info` would do right now (new, update or reinstall).
    pub fn plan(&self, info: &PackageInfo) -> Result<InstallAction, ExtError> {
        let inner = self.inner();
        inner.check_replaceable(&info.manifest.id)?;
        install::plan(&inner.state, info)
    }

    /// The permissions of the installed version of `id`, or `None` when it is not installed.
    pub fn installed_permissions(&self, id: &str) -> Option<Vec<String>> {
        self.inner().state.get(id).map(|e| e.current.manifest.permissions.clone())
    }

    /// Installs (or updates) after the user confirmed; registers it at once. Returns a message for the user.
    pub fn install(&self, info: &PackageInfo, trust_signer: bool) -> Result<String, ExtError> {
        self.install_with_internet(info, trust_signer, false)
    }

    /// Installs after the user explicitly chose whether to permit internet destination prompts.
    pub fn install_with_internet(
        &self,
        info: &PackageInfo,
        trust_signer: bool,
        allow_internet: bool,
    ) -> Result<String, ExtError> {
        let _one_at_a_time = lock(&self.installs);
        let (root, action, allow_internet) = {
            let inner = self.inner();
            inner.check_replaceable(&info.manifest.id)?;
            install::check_policy(&inner.policy, &info.manifest.id, &info.sha256, &info.trust)?;
            if inner.safe_mode {
                return Err(ExtError::Policy("extensions cannot be installed in safe mode".into()));
            }
            (
                Self::require_root(&inner)?,
                install::plan(&inner.state, info)?,
                allow_internet && inner.policy.extension_internet_allowed(),
            )
        };
        // Other UI changes can proceed while the package is being synced. Commit against
        // the current state so their settings and enablement changes are kept.
        install::write_package(&root, info)?;
        let mut inner = self.inner();
        let action = install::finish_install(&root, &mut inner.state, info, trust_signer, allow_internet, action)?;
        inner.refresh_installed(&root, &info.manifest.id);
        let name = &info.manifest.name;
        Ok(match action {
            InstallAction::New => format!("Installed {name} {}", info.manifest.version),
            InstallAction::Update { from } => format!("Updated {name} from {from} to {}", info.manifest.version),
            InstallAction::Reinstall => format!("{name} {} is already installed", info.manifest.version),
        })
    }

    pub fn uninstall(&self, id: &str) -> Result<(), ExtError> {
        let _one_at_a_time = lock(&self.installs);
        let mut inner = self.inner();
        let root = Self::require_root(&inner)?;
        inner.check_replaceable(id)?;
        install::uninstall(&root, &mut inner.state, id)?;
        inner.unregister(id);
        inner.trim_uninstalled_logs();
        Ok(())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), ExtError> {
        let mut inner = self.inner();
        let root = Self::require_root(&inner)?;
        if inner.reserves_git(id) {
            let mut next = inner.state.clone();
            let git = next.builtin_git.as_mut().ok_or_else(|| ExtError::NotInstalled(id.into()))?;
            git.enabled = enabled;
            next.save(&root)?;
            inner.state = next;
            inner.generation += 1;
            return Ok(());
        }
        inner.check_replaceable(id)?;
        if enabled {
            if let Some(e) = inner.state.get(id) {
                check_installed_policy(&inner.policy, &e.current)?;
            }
        }
        install::set_enabled(&root, &mut inner.state, id, enabled)?;
        if enabled {
            inner.refresh_installed(&root, id);
        } else {
            inner.unregister(id);
        }
        Ok(())
    }

    pub fn rollback(&self, id: &str) -> Result<String, ExtError> {
        let _one_at_a_time = lock(&self.installs);
        let mut inner = self.inner();
        let root = Self::require_root(&inner)?;
        inner.check_replaceable(id)?;
        if let Some(prev) = inner.state.get(id).and_then(|e| e.previous.as_ref()) {
            check_installed_policy(&inner.policy, prev)?;
        }
        let version = install::rollback(&root, &mut inner.state, id)?;
        inner.refresh_installed(&root, id);
        Ok(version)
    }

    /// Clears a session failure so the next use loads a fresh instance.
    pub fn reenable(&self, id: &str) {
        let mut inner = self.inner();
        if let Some(e) = inner.entries.iter().find(|e| e.id == id) {
            if let Some(slot) = &e.slot {
                slot.reset();
            }
            push(&e.log, LineKind::Host, "re-enabled by the user");
        }
        inner.generation += 1;
    }

    /// Changes one setting (validated against the manifest); the extension re-activates on its next use.
    pub fn set_setting(&self, id: &str, key: &str, value: Value) -> Result<(), ExtError> {
        let mut inner = self.inner();
        let manifest = inner.entries.iter().find(|e| e.id == id).and_then(|e| e.manifest.clone());
        let manifest = manifest.or_else(|| inner.state.get(id).map(|e| e.current.manifest.clone()));
        let spec = manifest.as_ref().and_then(|m| m.contributes.settings.iter().find(|s| s.id == key).cloned());
        let spec = spec.ok_or_else(|| ExtError::Conflict(format!("`{id}` has no setting `{key}`")))?;
        if !spec.accepts(&value) {
            return Err(ExtError::Conflict(format!("invalid value for `{}`", spec.title)));
        }
        if let (Some(root), true) = (inner.root.clone(), inner.state.get(id).is_some()) {
            let mut next = inner.state.clone();
            if let Some(e) = next.get_mut(id) {
                e.settings.insert(key.to_owned(), value.clone());
            }
            next.save(&root)?;
            inner.state = next;
        }
        if let Some(e) = inner.entries.iter().find(|e| e.id == id) {
            lock(&e.settings).insert(key.to_owned(), value);
            // Re-activated with the new values on next use; a running call keeps the old ones until it ends.
            if let Some(slot) = &e.slot {
                slot.unload_if_idle(std::time::Duration::ZERO);
            }
        }
        inner.generation += 1;
        Ok(())
    }

    /// Clears persisted key/value storage for `id` and unloads any idle slot so the next call starts empty.
    pub fn clear_storage(&self, id: &str) -> Result<(), ExtError> {
        let mut inner = self.inner();
        let exists = inner.entries.iter().any(|e| e.id == id) || inner.state.get(id).is_some();
        if !exists {
            return Err(ExtError::Conflict(format!("`{id}` is not installed.")));
        }
        if let Some(root) = inner.root.clone() {
            let path = crate::state::storage_path(&root, id);
            if path.exists() {
                app_io::files::write_atomic_with(&path, |w| std::io::Write::write_all(w, b"{}"))?;
            }
        }
        if let Some(e) = inner.entries.iter().find(|e| e.id == id) {
            if let Some(slot) = &e.slot {
                slot.unload_if_idle(std::time::Duration::ZERO);
            }
        }
        inner.generation += 1;
        Ok(())
    }

    /// Trusts the Ed25519 publisher key currently signing `id` so future installs/updates from it are marked trusted.
    pub fn trust_publisher_key(&self, id: &str) -> Result<(), ExtError> {
        let mut inner = self.inner();
        let root = Self::require_root(&inner)?;
        let signer =
            signer_for(&inner, id).ok_or_else(|| ExtError::Conflict(format!("`{id}` has no publisher signature.")))?;
        let mut next = inner.state.clone();
        next.trust_key(&signer);
        next.save(&root)?;
        inner.state = next;
        inner.generation += 1;
        Ok(())
    }

    /// Removes user trust for the Ed25519 publisher key signing `id`.
    pub fn revoke_publisher_key(&self, id: &str) -> Result<(), ExtError> {
        let mut inner = self.inner();
        let root = Self::require_root(&inner)?;
        let signer =
            signer_for(&inner, id).ok_or_else(|| ExtError::Conflict(format!("`{id}` has no publisher signature.")))?;
        if inner.policy.trusted_keys().contains(&signer) {
            return Err(ExtError::Policy(
                "This publisher key is trusted by administrator policy and cannot be revoked.".into(),
            ));
        }
        let mut next = inner.state.clone();
        next.untrust_key(&signer);
        next.save(&root)?;
        inner.state = next;
        inner.generation += 1;
        Ok(())
    }
}

fn signer_for(inner: &Inner, id: &str) -> Option<String> {
    inner
        .state
        .get(id)
        .and_then(|e| e.current.signer.clone())
        .or_else(|| inner.entries.iter().find(|e| e.id == id).and_then(|e| e.signer.clone()))
}

#[cfg(test)]
#[path = "runtime_ops_tests.rs"]
mod tests;
