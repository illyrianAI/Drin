//! Inspecting a package (every check runs before the user is asked) and the file operations of installing,
//! updating, rolling back and uninstalling. Packages are written owner-only and atomically; the state file is
//! committed after the package, and old files are removed only after the state no longer refers to them.

use crate::{
    internet::{InternetGrant, PERMISSION},
    manifest::Manifest,
    policy::PolicyState,
    state::{package_path, storage_path, Installed, Pinned, State},
    trust::{self, Trust},
    ExtError, MAX_INSTALLED,
};
use plugin_host::{package, sha256, Grants};
use std::{path::Path, sync::Arc};

/// A package that passed every static check, with what the install dialog shows.
#[derive(Debug, Clone)]
pub struct PackageInfo {
    pub manifest: Manifest,
    pub sha256: String,
    pub size: usize,
    pub trust: Trust,
    pub imports: Vec<String>,
    pub(crate) bytes: Arc<Vec<u8>>,
}

impl PackageInfo {
    /// The exact package inspected by the host, including any signature.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// What installing a package would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallAction {
    New,
    Update {
        from: String,
    },
    /// The identical package is already installed.
    Reinstall,
}

pub fn grants(manifest: &Manifest) -> Grants {
    Grants {
        document_read: manifest.has_permission("document:read"),
        document_replace: manifest.has_permission("document:replace"),
        storage: manifest.has_permission("storage"),
    }
}

/// Reads and inspects a package file (regular files of at most 8 MiB only).
pub fn inspect_file(path: &Path, user_keys: &[String], policy: &PolicyState) -> Result<PackageInfo, ExtError> {
    let (bytes, _) = app_io::files::read_limited(path, package::MAX_PACKAGE_BYTES as u64)?;
    inspect_bytes(bytes, user_keys, policy)
}

/// Every check Drin makes before asking the user: layout, manifest, signature, policy, imports, compilation.
pub fn inspect_bytes(bytes: Vec<u8>, user_keys: &[String], policy: &PolicyState) -> Result<PackageInfo, ExtError> {
    if !policy.extensions_allowed() {
        return Err(ExtError::Policy("extensions are disabled on this computer".into()));
    }
    let parsed = package::parse(&bytes)?;
    let manifest = Manifest::parse(parsed.manifest)?;
    crate::locale_font::validate(parsed.locale_font, &manifest)?;
    let sha256 = sha256::hex(&bytes);
    let mut keys = user_keys.to_vec();
    keys.extend_from_slice(policy.trusted_keys());
    let trust = trust::verify(&parsed, &keys)?;
    crate::source_control::check_package(&manifest, &bytes)?;
    check_policy(policy, &manifest.id, &sha256, &trust)?;
    let imports = check_code(&bytes, &manifest)?;
    Ok(PackageInfo { manifest, sha256, size: bytes.len(), trust, imports, bytes: Arc::new(bytes) })
}

/// A declarative-only package must carry no code at all; any other must be a valid ABI v1 module importing only
/// what its permissions allow. Returns the imports.
pub fn check_code(bytes: &[u8], manifest: &Manifest) -> Result<Vec<String>, ExtError> {
    let c = &manifest.contributes;
    if c.is_empty() {
        return Err(ExtError::Manifest("the extension contributes nothing".into()));
    }
    if c.is_declarative() {
        if !package::is_data_only(bytes)? {
            return Err(ExtError::Manifest(
                "a data-only extension must carry no code (pack it with `extkit pack --data-only`)".into(),
            ));
        }
        return Ok(Vec::new());
    }
    Ok(plugin_host::check_module(bytes, grants(manifest))?.imports)
}

/// The admin policy's say on one package (used at install and again at every load).
pub fn check_policy(policy: &PolicyState, id: &str, sha256: &str, trust: &Trust) -> Result<(), ExtError> {
    if !policy.extensions_allowed() {
        return Err(ExtError::Policy("extensions are disabled on this computer".into()));
    }
    if policy.is_blocked(id, sha256) {
        return Err(ExtError::Policy(format!("`{id}` is blocked by the administrator")));
    }
    if policy.require_signature() && !trust.key().is_some_and(|k| policy.trusted_keys().iter().any(|t| t == k)) {
        return Err(ExtError::Policy("only packages signed by an approved publisher may be installed".into()));
    }
    Ok(())
}

/// Format ids already taken by built-in formats or other installed extensions.
fn check_format_ids(state: &State, manifest: &Manifest) -> Result<(), ExtError> {
    for f in &manifest.contributes.formats {
        let builtin = formats_core::registry::is_builtin_id(&f.id);
        let other = state
            .extensions
            .iter()
            .filter(|e| e.id() != manifest.id)
            .any(|e| e.current.manifest.contributes.formats.iter().any(|o| o.id == f.id));
        if builtin || other {
            return Err(ExtError::Conflict(format!("format id `{}` is already used", f.id)));
        }
    }
    Ok(())
}

/// Decides what installing `info` would do, refusing downgrades, key changes, conflicts and the install cap.
pub fn plan(state: &State, info: &PackageInfo) -> Result<InstallAction, ExtError> {
    check_format_ids(state, &info.manifest)?;
    let Some(existing) = state.get(&info.manifest.id) else {
        if state.extensions.len() >= MAX_INSTALLED {
            return Err(ExtError::Limit(format!("at most {MAX_INSTALLED} extensions can be installed")));
        }
        return Ok(InstallAction::New);
    };
    if existing.current.sha256 == info.sha256 {
        return Ok(InstallAction::Reinstall);
    }
    let old = &existing.current.manifest;
    if info.manifest.version_triple() <= old.version_triple() {
        return Err(ExtError::NotNewer { installed: old.version.clone(), offered: info.manifest.version.clone() });
    }
    if let Some(signer) = &existing.current.signer {
        if info.trust.key() != Some(signer.as_str()) {
            return Err(ExtError::KeyChanged);
        }
    }
    Ok(InstallAction::Update { from: old.version.clone() })
}

/// Installs or updates. `trust_signer` adds the package's (valid) signing key to the user's trusted keys.
pub fn install(
    root: &Path,
    state: &mut State,
    info: &PackageInfo,
    trust_signer: bool,
) -> Result<InstallAction, ExtError> {
    install_with_internet(root, state, info, trust_signer, false)
}

/// Installs with a decision from the trusted install dialog. The CLI default is offline.
pub fn install_with_internet(
    root: &Path,
    state: &mut State,
    info: &PackageInfo,
    trust_signer: bool,
    allow_internet: bool,
) -> Result<InstallAction, ExtError> {
    let action = plan(state, info)?;
    write_package(root, info)?;
    finish_install(root, state, info, trust_signer, allow_internet, action)
}

pub(crate) fn write_package(root: &Path, info: &PackageInfo) -> Result<(), ExtError> {
    let path = package_path(root, &info.manifest.id, &info.sha256);
    // Every level owner-only: the root, packages, and the extension's own folder.
    app_io::files::ensure_private_dir(root)?;
    app_io::files::ensure_private_dir(&root.join("packages"))?;
    if let Some(dir) = path.parent() {
        app_io::files::ensure_private_dir(dir)?;
    }
    app_io::files::write_private_with(&path, |w| w.write_all(&info.bytes))?;
    Ok(())
}

pub(crate) fn finish_install(
    root: &Path,
    state: &mut State,
    info: &PackageInfo,
    trust_signer: bool,
    allow_internet: bool,
    action: InstallAction,
) -> Result<InstallAction, ExtError> {
    let id = &info.manifest.id;
    let pin = Pinned {
        sha256: info.sha256.clone(),
        signer: info.trust.key().map(str::to_owned),
        manifest: std::sync::Arc::new(info.manifest.clone()),
        internet: InternetGrant::for_install(allow_internet && info.manifest.has_permission(PERMISSION)),
    };
    let mut next = state.clone();
    match next.get_mut(id) {
        Some(existing) if action != InstallAction::Reinstall => {
            let mut old = std::mem::replace(&mut existing.current, pin);
            old.internet = InternetGrant::default();
            existing.previous = Some(old);
        }
        Some(_) => {}
        None => next.extensions.push(Installed {
            current: pin,
            enabled: true,
            settings: Default::default(),
            previous: None,
        }),
    }
    if trust_signer {
        if let Some(key) = info.trust.key() {
            next.trust_key(key);
        }
    }
    next.save(root)?;
    *state = next;
    remove_unreferenced(root, state, id);
    Ok(action)
}

/// Removes package files of `id` that the state no longer refers to (best effort).
fn remove_unreferenced(root: &Path, state: &State, id: &str) {
    let keep: Vec<&str> = state.get(id).map_or(Vec::new(), |e| {
        std::iter::once(e.current.sha256.as_str()).chain(e.previous.as_ref().map(|p| p.sha256.as_str())).collect()
    });
    let dir = root.join("packages").join(id);
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let referenced = name.strip_suffix(".dpx").is_some_and(|sha| keep.contains(&sha));
        if !referenced && name.ends_with(".dpx") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    if keep.is_empty() {
        let _ = std::fs::remove_dir(&dir);
    }
}

pub fn uninstall(root: &Path, state: &mut State, id: &str) -> Result<(), ExtError> {
    let mut next = state.clone();
    let before = next.extensions.len();
    next.extensions.retain(|e| e.id() != id);
    if next.extensions.len() == before {
        return Err(ExtError::NotInstalled(id.into()));
    }
    next.save(root)?;
    *state = next;
    remove_unreferenced(root, state, id);
    let _ = std::fs::remove_file(storage_path(root, id));
    Ok(())
}

/// Swaps the current and previous versions (an explicit user action, so it may go back in version).
pub fn rollback(root: &Path, state: &mut State, id: &str) -> Result<String, ExtError> {
    let mut next = state.clone();
    let entry = next.get_mut(id).ok_or_else(|| ExtError::NotInstalled(id.into()))?;
    let mut previous = entry
        .previous
        .take()
        .ok_or_else(|| ExtError::Conflict("there is no previous version to roll back to".into()))?;
    check_format_ids(state, &previous.manifest)?;
    let version = previous.manifest.version.clone();
    previous.internet = InternetGrant::default();
    let mut outgoing = std::mem::replace(&mut entry.current, previous);
    outgoing.internet = InternetGrant::default();
    entry.previous = Some(outgoing);
    next.save(root)?;
    *state = next;
    Ok(version)
}

pub fn set_enabled(root: &Path, state: &mut State, id: &str, enabled: bool) -> Result<(), ExtError> {
    let mut next = state.clone();
    next.get_mut(id).ok_or_else(|| ExtError::NotInstalled(id.into()))?.enabled = enabled;
    next.save(root)?;
    *state = next;
    Ok(())
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
