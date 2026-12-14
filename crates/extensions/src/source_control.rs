//! First-party source control contributions use an exact package pin.
//! A package cannot opt into a native backend by copying an id or a declaration.

use crate::{
    internet::{Access, Destination, InternetGrant},
    runtime::{lock, Inner, Origin},
    state::{Installed, Pinned},
    ExtError, Manifest, Runtime,
};
use plugin_host::{package, sha256};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const GIT_MANIFEST: &[u8] = include_bytes!("../../../examples/extensions/git/extension.json");
pub(crate) const GIT_ID: &str = "drin.git";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Git,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    pub version: u32,
    pub backend: Backend,
}

impl Contribution {
    pub(crate) fn check(self) -> Result<(), ExtError> {
        if self.version == 1 {
            Ok(())
        } else {
            Err(ExtError::Manifest("source_control requires version 1".into()))
        }
    }
}

fn git_pin() -> Option<&'static str> {
    static PIN: OnceLock<Option<String>> = OnceLock::new();
    PIN.get_or_init(|| package::build(&package::EMPTY_MODULE, GIT_MANIFEST).ok().map(|p| sha256::hex(&p))).as_deref()
}

pub(crate) fn check_package(manifest: &crate::Manifest, bytes: &[u8]) -> Result<(), ExtError> {
    if manifest.contributes.source_control.is_some() && (manifest.id != GIT_ID || !known_git_package(bytes)?) {
        return Err(ExtError::Policy("source control requires a first-party Drin package".into()));
    }
    Ok(())
}

fn known_git_package(bytes: &[u8]) -> Result<bool, ExtError> {
    let parsed = package::parse(bytes)?;
    let unsigned = parsed.signature.as_ref().map_or(bytes, |sig| sig.signed);
    Ok(git_pin() == Some(sha256::hex(unsigned).as_str()))
}

pub(crate) fn provision_builtin(inner: &mut Inner) {
    if !inner.builtin_git {
        return;
    }
    let (Some(pin), Ok(manifest)) = (git_pin(), Manifest::parse(GIT_MANIFEST)) else {
        return;
    };
    let stored = inner.state.builtin_git.take();
    let enabled = stored.as_ref().is_none_or(|git| git.enabled);
    let internet = stored
        .filter(|git| git.current.sha256 == pin && *git.current.manifest == manifest)
        .map_or_else(InternetGrant::default, |git| git.current.internet);
    inner.state.builtin_git = Some(Installed {
        current: Pinned { sha256: pin.to_owned(), signer: None, manifest: std::sync::Arc::new(manifest), internet },
        enabled,
        settings: Default::default(),
        previous: None,
    });
}

impl Inner {
    pub(crate) fn reserves_git(&self, id: &str) -> bool {
        self.builtin_git && id == GIT_ID
    }

    pub(crate) fn check_replaceable(&self, id: &str) -> Result<(), ExtError> {
        if self.reserves_git(id) {
            return Err(ExtError::Policy("Drin Git is built in".into()));
        }
        if self.entries.iter().any(|e| e.id == id && e.origin == Origin::System) {
            return Err(ExtError::Policy("This extension is managed by your administrator".into()));
        }
        Ok(())
    }

    pub(crate) fn builtin_git_active(&self) -> Option<&Installed> {
        self.state.builtin_git.as_ref().filter(|git| {
            self.builtin_git
                && self.extensions_enabled()
                && git.enabled
                && !self.policy.is_blocked(GIT_ID, &git.current.sha256)
        })
    }
}

impl Runtime {
    /// Whether the desktop can use its own executable as the companion.
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    pub fn git_is_builtin(&self) -> bool {
        self.inner().builtin_git
    }

    /// Returns whether Allow is available when the built-in first-open prompt is due.
    pub fn git_first_internet_prompt(&self) -> Option<bool> {
        let inner = self.inner();
        let git = inner.builtin_git_active()?;
        (!git.current.internet.decided()).then(|| inner.internet_enabled(git) && inner.root.is_some())
    }

    /// Checks an exact destination against the current built-in Git pin and administrator policy.
    pub fn git_destination_access(&self, destination: &Destination) -> Access {
        if self.inner().builtin_git {
            return git_pin().map_or(Access::Denied, |pin| self.internet_access(GIT_ID, pin, destination));
        }
        Access::Denied
    }

    /// Persists the user's explicit choice for a single built-in Git destination.
    pub fn set_git_destination_access(&self, destination: Destination, allow: bool) -> Result<(), ExtError> {
        let unavailable = || ExtError::Policy("Built-in Git is unavailable".into());
        if !self.inner().builtin_git {
            return Err(unavailable());
        }
        if allow {
            self.approve_internet(GIT_ID, git_pin().ok_or_else(unavailable)?, destination)
        } else {
            self.revoke_internet(GIT_ID, Some(&destination))
        }
    }

    /// Persist the first choice. Concurrent windows cannot overwrite the original decision.
    pub fn decide_git_internet(&self, allow: bool) -> Result<(), ExtError> {
        let _install = lock(&self.installs);
        let mut inner = self.inner();
        let unavailable = || ExtError::Policy("Git source control is not enabled".into());
        let git = inner.builtin_git_active().ok_or_else(unavailable)?;
        if git.current.internet.decided() {
            return Ok(());
        }
        if allow && !inner.internet_enabled(git) {
            return Err(ExtError::Policy("Git internet access is blocked by the administrator".into()));
        }
        let mut next = inner.state.clone();
        next.builtin_git.as_mut().ok_or_else(unavailable)?.current.internet = InternetGrant::decision(allow);
        if let Some(root) = &inner.root {
            next.save(root)?;
        } else if allow {
            return Err(ExtError::Io("no configuration directory to save Git internet consent".into()));
        }
        inner.state = next;
        inner.generation += 1;
        Ok(())
    }
    /// Checks whether the first-party provider is registered and enabled. No disk I/O.
    pub fn has_git_provider(&self) -> bool {
        let inner = self.inner();
        if inner.builtin_git {
            return inner.builtin_git_active().is_some();
        }
        inner.extensions_enabled()
            && inner.state.get(GIT_ID).is_some_and(|e| {
                e.enabled
                    && e.current.manifest.contributes.source_control.is_some()
                    && !inner.policy.is_blocked(GIT_ID, &e.current.sha256)
                    && inner.entries.iter().any(|e| e.id == GIT_ID && e.origin == Origin::Installed)
            })
    }

    /// Checks the on-disk package on a worker before a first-party provider can run.
    pub fn verify_git_provider(&self) -> Result<(), ExtError> {
        let unavailable = || ExtError::Policy("Git source control is not enabled".into());
        if !self.has_git_provider() {
            return Err(unavailable());
        }
        let (root, pin) = {
            let inner = self.inner();
            if inner.builtin_git {
                return inner.builtin_git_active().map(|_| ()).ok_or_else(unavailable);
            }
            let entry = inner.state.get(GIT_ID).ok_or_else(unavailable)?;
            (Self::require_root(&inner)?, entry.current.sha256.clone())
        };
        let path = crate::state::package_path(&root, GIT_ID, &pin);
        let (bytes, _) = app_io::files::read_limited(&path, package::MAX_MANIFEST_BYTES as u64)?;
        if sha256::hex(&bytes) != pin || !known_git_package(&bytes)? || !self.has_git_provider() {
            return Err(unavailable());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inspect_bytes, PolicyState, StartOptions};

    fn builtin(root: &std::path::Path, policy: Option<PolicyState>, safe_mode: bool) -> Runtime {
        Runtime::start(StartOptions {
            root: Some(root.to_owned()),
            builtin_git: true,
            policy,
            safe_mode,
            ..StartOptions::default()
        })
    }

    #[test]
    fn built_in_git_is_available_without_a_package_and_remembers_deny() {
        use crate::internet::{Access, Destination, Transport};
        let root = tempfile::tempdir().unwrap();
        let rt = builtin(root.path(), None, false);
        assert!(rt.has_git_provider());
        rt.verify_git_provider().unwrap();
        assert!(!root.path().join("packages").exists());
        let view = rt.views().remove(0);
        assert_eq!(view.origin, Origin::Builtin);
        assert!(view.enabled);
        let pin = view.internet.unwrap().pin;
        let remote = Destination::new(Transport::Https, "git.example", 443).unwrap();
        assert_eq!(rt.git_first_internet_prompt(), Some(true));
        assert_eq!(rt.internet_access(GIT_ID, &pin, &remote), Access::Denied);
        assert!(rt.allow_internet(GIT_ID, &pin).is_err());
        rt.decide_git_internet(false).unwrap();
        rt.decide_git_internet(true).unwrap();
        assert_eq!(rt.git_first_internet_prompt(), None);
        assert!(rt.uninstall(GIT_ID).is_err());
        assert!(rt.rollback(GIT_ID).is_err());
        drop(rt);
        let rt = builtin(root.path(), None, false);
        assert_eq!(rt.git_first_internet_prompt(), None);
        assert_eq!(rt.internet_access(GIT_ID, &pin, &remote), Access::Denied);
        assert!(rt.has_git_provider());
        rt.set_enabled(GIT_ID, false).unwrap();
        assert!(!builtin(root.path(), None, false).has_git_provider());
        rt.set_enabled(GIT_ID, true).unwrap();
        assert!(rt.has_git_provider());
    }

    #[test]
    fn built_in_git_allow_is_host_scoped_and_honors_policy_and_safe_mode() {
        use crate::internet::{Access, Destination, Transport};
        let root = tempfile::tempdir().unwrap();
        let rt = builtin(root.path(), None, false);
        let pin = rt.views().remove(0).internet.unwrap().pin;
        let origin = Destination::new(Transport::Ssh, "git.example", 22).unwrap();
        let other = Destination::new(Transport::Https, "git.example", 443).unwrap();
        let other_port = Destination::new(Transport::Ssh, "git.example", 2222).unwrap();
        assert!(rt.set_git_destination_access(origin.clone(), true).is_err());
        rt.decide_git_internet(true).unwrap();
        assert_eq!(rt.git_destination_access(&origin), Access::Ask);
        rt.set_git_destination_access(origin.clone(), true).unwrap();
        assert_eq!(rt.git_destination_access(&origin), Access::Allowed);
        assert_eq!(rt.git_destination_access(&other), Access::Ask);
        assert_eq!(rt.git_destination_access(&other_port), Access::Ask);
        let no_network = crate::policy::parse(br#"{"extension_internet":"deny"}"#);
        let restricted = builtin(root.path(), Some(no_network.clone()), false);
        assert!(restricted.has_git_provider());
        assert_eq!(restricted.internet_access(GIT_ID, &pin, &origin), Access::Denied);
        let safe = builtin(root.path(), None, true);
        assert!(!safe.has_git_provider());
        assert_eq!(safe.git_first_internet_prompt(), None);
        let fresh = tempfile::tempdir().unwrap();
        let restricted = builtin(fresh.path(), Some(no_network), false);
        assert_eq!(restricted.git_first_internet_prompt(), Some(false));
        assert!(restricted.decide_git_internet(true).is_err());
        restricted.decide_git_internet(false).unwrap();
        assert_eq!(restricted.git_first_internet_prompt(), None);
        rt.set_git_destination_access(other.clone(), true).unwrap();
        rt.set_git_destination_access(origin.clone(), false).unwrap();
        let restarted = builtin(root.path(), None, false);
        assert_eq!(restarted.git_destination_access(&origin), Access::Ask);
        assert_eq!(restarted.git_destination_access(&other), Access::Allowed);
        rt.revoke_internet(GIT_ID, None).unwrap();
        assert_eq!(rt.git_first_internet_prompt(), None);
        assert_eq!(rt.internet_access(GIT_ID, &pin, &origin), Access::Denied);
    }

    #[test]
    fn native_provider_requires_the_exact_installed_package() {
        let root = tempfile::tempdir().unwrap();
        let rt = Runtime::start(StartOptions { root: Some(root.path().to_owned()), ..StartOptions::default() });
        assert!(!rt.has_git_provider());
        let invalid = String::from_utf8_lossy(GIT_MANIFEST).replace("Drin Git", "Other Git");
        let forged = package::build(&package::EMPTY_MODULE, invalid.as_bytes()).unwrap();
        assert!(inspect_bytes(forged, &[], &PolicyState::Absent).is_err());
        let bytes = package::build(&package::EMPTY_MODULE, GIT_MANIFEST).unwrap();
        let info = inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
        rt.install(&info, false).unwrap();
        assert!(rt.has_git_provider());
        rt.verify_git_provider().unwrap();
        rt.set_enabled(GIT_ID, false).unwrap();
        assert!(rt.verify_git_provider().is_err());
        rt.set_enabled(GIT_ID, true).unwrap();
        let path = crate::state::package_path(root.path(), GIT_ID, &info.sha256);
        std::fs::write(path, b"changed").unwrap();
        assert!(rt.verify_git_provider().is_err());
    }
}
