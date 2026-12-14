//! The administrator's policy file: read-only, outside the user's control, and failing closed. A policy file that
//! exists but cannot be read or understood disables every extension instead of being ignored.

use crate::trust;
use serde::Deserialize;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub const MAX_POLICY_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Switch {
    #[default]
    Allow,
    Deny,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    pub extensions: Switch,
    #[serde(default)]
    pub require_signature: bool,
    #[serde(default)]
    pub trusted_keys: Vec<String>,
    #[serde(default)]
    pub blocked: Vec<String>,
    #[serde(default)]
    pub developer_mode: Switch,
    #[serde(default)]
    pub extension_internet: Switch,
}

/// The policy in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyState {
    /// No policy file: users decide.
    Absent,
    Active(Policy),
    /// A policy file exists but is unusable: extensions are disabled (fail closed). Holds the reason.
    Broken(String),
}

impl PolicyState {
    pub fn extensions_allowed(&self) -> bool {
        match self {
            PolicyState::Absent => true,
            PolicyState::Active(p) => p.extensions == Switch::Allow,
            PolicyState::Broken(_) => false,
        }
    }

    pub fn developer_mode_allowed(&self) -> bool {
        match self {
            PolicyState::Absent => true,
            PolicyState::Active(p) => p.developer_mode == Switch::Allow && p.extensions == Switch::Allow,
            PolicyState::Broken(_) => false,
        }
    }

    pub fn extension_internet_allowed(&self) -> bool {
        self.extensions_allowed() && !matches!(self, PolicyState::Active(p) if p.extension_internet == Switch::Deny)
    }

    pub fn require_signature(&self) -> bool {
        matches!(self, PolicyState::Active(p) if p.require_signature)
    }

    /// Keys the administrator trusts (canonical hex).
    pub fn trusted_keys(&self) -> &[String] {
        match self {
            PolicyState::Active(p) => &p.trusted_keys,
            _ => &[],
        }
    }

    /// Whether the extension `id` or the package `sha256` is blocked.
    pub fn is_blocked(&self, id: &str, sha256: &str) -> bool {
        matches!(self, PolicyState::Active(p) if p.blocked.iter().any(|b| b == id || b.eq_ignore_ascii_case(sha256)))
    }

    /// One line for the Extensions panel describing the rules in force.
    pub fn summary(&self) -> Option<String> {
        match self {
            PolicyState::Absent => None,
            PolicyState::Broken(reason) => {
                Some(format!("Extensions are disabled: the admin policy is unusable ({reason})."))
            }
            PolicyState::Active(p) if p.extensions == Switch::Deny => {
                Some("Extensions are disabled by the admin policy.".into())
            }
            PolicyState::Active(p) => {
                let mut rules = Vec::new();
                if p.require_signature {
                    rules.push("only packages signed by an approved publisher");
                }
                if !p.blocked.is_empty() {
                    rules.push("some extensions are blocked");
                }
                if p.extension_internet == Switch::Deny {
                    rules.push("extension internet access is off");
                }
                if p.developer_mode == Switch::Deny {
                    rules.push("developer mode is off");
                }
                (!rules.is_empty()).then(|| format!("Admin policy: {}.", rules.join("; ")))
            }
        }
    }
}

/// Parses policy JSON; every key must be valid or the whole policy is reported unusable.
pub fn parse(bytes: &[u8]) -> PolicyState {
    if bytes.len() as u64 > MAX_POLICY_BYTES {
        return PolicyState::Broken(format!("the policy exceeds {MAX_POLICY_BYTES} bytes"));
    }
    // Only a JSON object is a policy (serde would also accept an array for a struct).
    let value = match serde_json::from_slice::<serde_json::Value>(bytes) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        Ok(_) => return PolicyState::Broken("the policy must be a JSON object".into()),
        Err(e) => return PolicyState::Broken(e.to_string()),
    };
    let mut policy: Policy = match serde_json::from_value(value) {
        Ok(p) => p,
        Err(e) => return PolicyState::Broken(e.to_string()),
    };
    let mut keys = Vec::new();
    for key in &policy.trusted_keys {
        match trust::normalize_key(key) {
            Some(k) => keys.push(k),
            None => return PolicyState::Broken(format!("`{key}` is not a 64-hex-character public key")),
        }
    }
    policy.trusted_keys = keys;
    PolicyState::Active(policy)
}

/// Reads the policy at `path`: absent when there is no file at all, broken for anything unusable.
pub fn load(path: &Path) -> PolicyState {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PolicyState::Absent,
        Err(e) => return PolicyState::Broken(e.to_string()),
        Ok(_) => {}
    }
    match app_io::files::read_limited(path, MAX_POLICY_BYTES) {
        Ok((bytes, _)) => parse(&bytes),
        Err(e) => PolicyState::Broken(e.to_string()),
    }
}

/// The folder an administrator provisions read-only extensions in, next to the policy file.
pub fn system_extensions_dir(
    env: impl Fn(&str) -> Option<OsString>,
    platform: app_io::paths::Platform,
) -> Option<PathBuf> {
    system_path(env, platform).and_then(|p| p.parent().map(|d| d.join("extensions")))
}

/// The system-wide policy location for `platform`; `None` where it cannot be determined (no policy then).
pub fn system_path(env: impl Fn(&str) -> Option<OsString>, platform: app_io::paths::Platform) -> Option<PathBuf> {
    use app_io::paths::Platform;
    match platform {
        Platform::Unix => Some(PathBuf::from("/etc/drin/policy.json")),
        Platform::Mac => Some(PathBuf::from("/Library/Application Support/drin/policy.json")),
        Platform::Windows => env("ProgramData")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("drin").join("policy.json")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_io::paths::Platform;

    #[test]
    fn absent_policy_allows_everything() {
        let dir = tempfile::tempdir().unwrap();
        let state = load(&dir.path().join("policy.json"));
        assert_eq!(state, PolicyState::Absent);
        assert!(state.extensions_allowed() && state.developer_mode_allowed() && !state.require_signature());
        assert!(state.summary().is_none() && state.trusted_keys().is_empty() && !state.is_blocked("a.b", "00"));
    }

    #[test]
    fn active_policy_rules_apply() {
        let key = "AB".repeat(32);
        let json = format!(
            r#"{{"require_signature":true,"trusted_keys":["{key}"],"blocked":["a.bad","FF00"],"developer_mode":"deny"}}"#
        );
        let state = parse(json.as_bytes());
        assert!(state.extensions_allowed() && !state.developer_mode_allowed() && state.require_signature());
        assert_eq!(state.trusted_keys(), ["ab".repeat(32)]);
        assert!(
            state.is_blocked("a.bad", "x") && state.is_blocked("a.ok", "ff00") && !state.is_blocked("a.ok", "ff01")
        );
        assert!(state.summary().unwrap().contains("signed"));
        let off = parse(br#"{"extensions":"deny"}"#);
        assert!(!off.extensions_allowed() && !off.developer_mode_allowed());
        assert!(off.summary().unwrap().contains("disabled"));
        assert_eq!(parse(b"{}").summary(), None);
    }

    #[test]
    fn anything_unusable_fails_closed() {
        for bad in [
            &b"not json"[..],
            b"[]",
            br#"{"extensions":"maybe"}"#,
            br#"{"unknown":1}"#,
            br#"{"trusted_keys":["short"]}"#,
        ] {
            let state = parse(bad);
            assert!(matches!(state, PolicyState::Broken(_)), "{:?}", String::from_utf8_lossy(bad));
            assert!(!state.extensions_allowed() && !state.developer_mode_allowed());
            assert!(state.summary().unwrap().contains("unusable"));
        }
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("policy.json");
        std::fs::write(&big, vec![b' '; MAX_POLICY_BYTES as usize + 1]).unwrap();
        assert!(matches!(load(&big), PolicyState::Broken(_)));
        let as_dir = dir.path().join("dir.json");
        std::fs::create_dir(&as_dir).unwrap();
        assert!(matches!(load(&as_dir), PolicyState::Broken(_)), "a directory is not a policy");
    }

    #[test]
    fn the_managed_folder_sits_next_to_the_policy() {
        let none = |_: &str| None;
        assert_eq!(system_extensions_dir(none, Platform::Unix), Some(PathBuf::from("/etc/drin/extensions")));
        assert!(system_extensions_dir(none, Platform::Mac).unwrap().ends_with("drin/extensions"));
        assert_eq!(system_extensions_dir(none, Platform::Windows), None);
    }

    #[test]
    fn system_paths_per_platform() {
        let env = |k: &str| {
            (k == "ProgramData").then(|| OsString::from(if cfg!(windows) { r"C:\ProgramData" } else { "/pd" }))
        };
        assert_eq!(system_path(env, Platform::Unix), Some(PathBuf::from("/etc/drin/policy.json")));
        assert!(system_path(env, Platform::Mac).unwrap().starts_with("/Library"));
        assert!(system_path(env, Platform::Windows).unwrap().ends_with("drin/policy.json") || cfg!(windows));
        assert_eq!(system_path(|_| Some("relative".into()), Platform::Windows), None);
        assert_eq!(system_path(|_| None, Platform::Windows), None);
    }
}
