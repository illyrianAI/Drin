use crate::{IoError, IoResult};
use std::{ffi::OsString, path::PathBuf};

pub const APP_DIR: &str = "drin";

#[cfg(target_os = "android")]
static ANDROID_CONFIG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Bind configuration and recovery to the private directory supplied by the Android activity.
#[cfg(target_os = "android")]
pub fn init_android_config(private_dir: PathBuf) -> IoResult<()> {
    bind_android_config(&ANDROID_CONFIG, private_dir)
}

#[cfg(any(target_os = "android", test))]
fn bind_android_config(store: &std::sync::OnceLock<PathBuf>, private_dir: PathBuf) -> IoResult<()> {
    if !private_dir.is_absolute() {
        return Err(IoError::NoConfigDir);
    }
    let root = private_dir.join(APP_DIR);
    if store.get_or_init(|| root.clone()) != &root {
        return Err(IoError::NoConfigDir);
    }
    Ok(())
}

/// Which platform's conventions to follow (a value, so every platform is testable on any machine).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Unix,
    Mac,
    Windows,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Unix
        }
    }
}

/// The per-user configuration directory, computed from an environment lookup:
/// `$XDG_CONFIG_HOME` or `~/.config` (Linux and other Unix), `~/Library/Application Support` (macOS),
/// `%APPDATA%` (Windows). Relative or empty values are ignored, so a hostile environment cannot redirect it into
/// the working directory.
pub fn config_base(env: impl Fn(&str) -> Option<OsString>, platform: Platform) -> Option<PathBuf> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    match platform {
        Platform::Windows => absolute("APPDATA"),
        Platform::Mac => absolute("HOME").map(|h| h.join("Library").join("Application Support")),
        Platform::Unix => absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|h| h.join(".config"))),
    }
}

/// App-private Android configuration directory, available after the activity initializes it.
#[cfg(target_os = "android")]
pub fn config_dir() -> IoResult<PathBuf> {
    ANDROID_CONFIG.get().cloned().ok_or(IoError::NoConfigDir)
}

/// Local documents live beside the private configuration and recovery directory.
#[cfg(target_os = "android")]
pub fn android_documents_dir() -> IoResult<PathBuf> {
    config_dir().map(|root| root.with_file_name("documents"))
}

/// Per-user configuration according to desktop platform conventions.
#[cfg(not(target_os = "android"))]
pub fn config_dir() -> IoResult<PathBuf> {
    #[cfg(feature = "dev-tools")]
    if let Some(root) = std::env::var_os("DRIN_DEV_CONFIG_HOME").map(PathBuf::from) {
        return root.is_absolute().then(|| root.join(APP_DIR)).ok_or(IoError::NoConfigDir);
    }
    config_base(|k| std::env::var_os(k), Platform::current()).map(|d| d.join(APP_DIR)).ok_or(IoError::NoConfigDir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).into())).collect();
        move |k| map.get(k).cloned()
    }

    fn abs(parts: &[&str]) -> PathBuf {
        let mut p = if cfg!(windows) { PathBuf::from(r"C:\") } else { PathBuf::from("/") };
        for part in parts {
            p.push(part);
        }
        p
    }

    fn abs_str(parts: &[&str]) -> String {
        abs(parts).to_string_lossy().into_owned()
    }

    #[test]
    fn unix_prefers_xdg_then_home_dot_config() {
        let p = Platform::Unix;
        let x = abs_str(&["x"]);
        let h = abs_str(&["h"]);
        assert_eq!(config_base(env(&[("XDG_CONFIG_HOME", &x), ("HOME", &h)]), p), Some(abs(&["x"])));
        assert_eq!(config_base(env(&[("HOME", &h)]), p), Some(abs(&["h", ".config"])));
        assert_eq!(config_base(env(&[]), p), None);
    }

    #[test]
    fn android_config_stays_bound_to_the_first_private_directory() {
        let parent = tempfile::tempdir().unwrap();
        let store = std::sync::OnceLock::new();
        let private = parent.path().join("files");
        assert!(bind_android_config(&store, "relative".into()).is_err());
        assert!(store.get().is_none());
        assert!(bind_android_config(&store, private.clone()).is_ok());
        assert!(bind_android_config(&store, private.clone()).is_ok());
        assert!(bind_android_config(&store, parent.path().join("other")).is_err());
        assert_eq!(store.get(), Some(&private.join(APP_DIR)));
    }

    #[test]
    fn relative_and_empty_values_are_ignored() {
        let p = Platform::Unix;
        let h = abs_str(&["h"]);
        let want = Some(abs(&["h", ".config"]));
        assert_eq!(config_base(env(&[("XDG_CONFIG_HOME", "rel/dir"), ("HOME", &h)]), p), want);
        assert_eq!(config_base(env(&[("XDG_CONFIG_HOME", ""), ("HOME", &h)]), p), want);
        assert_eq!(config_base(env(&[("HOME", "relative")]), p), None);
        assert_eq!(config_base(env(&[("HOME", "")]), p), None);
    }

    #[test]
    fn mac_uses_application_support() {
        let home = abs_str(&["Users", "u"]);
        let ignored = abs_str(&["ignored"]);
        assert_eq!(
            config_base(env(&[("HOME", &home), ("XDG_CONFIG_HOME", &ignored)]), Platform::Mac),
            Some(abs(&["Users", "u", "Library", "Application Support"]))
        );
        assert_eq!(config_base(env(&[]), Platform::Mac), None);
    }

    #[test]
    fn windows_uses_appdata_only() {
        let ad = abs_str(&["ad"]);
        let h = abs_str(&["h"]);
        assert_eq!(config_base(env(&[("APPDATA", &ad), ("HOME", &h)]), Platform::Windows), Some(abs(&["ad"])));
        assert_eq!(config_base(env(&[("HOME", &h)]), Platform::Windows), None);
    }

    #[test]
    fn the_real_environment_yields_a_drin_directory_when_home_is_set() {
        if let Ok(dir) = config_dir() {
            assert!(dir.is_absolute() && dir.ends_with(APP_DIR));
        }
        assert_eq!(Platform::current() == Platform::Windows, cfg!(windows));
    }
}
