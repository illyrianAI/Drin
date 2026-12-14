//! What an extension may ask of Drin: logging and (with the `storage` permission) a small key/value store.

use crate::DocumentMeta;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

/// The host's services. In Drin these are the `drin.*` imports; in tests, [`FakeHost`].
pub trait Host {
    fn log(&mut self, level: Level, message: &str);
    fn storage_get(&mut self, key: &str) -> Option<String>;
    /// False when refused (no `storage` permission, invalid key or quota).
    fn storage_set(&mut self, key: &str, value: &str) -> bool;
    fn storage_remove(&mut self, key: &str);
    fn is_cancelled(&mut self) -> bool {
        false
    }
    fn report_progress(&mut self, _pct: u8, _message: &str) {}
}

/// Passed to every handler: log, use storage, check cancellation, report progress, and read document metadata.
enum HostRef<'a> {
    #[cfg(target_arch = "wasm32")]
    Wasm,
    Dynamic(&'a mut dyn Host),
}

pub struct Context<'a> {
    host: HostRef<'a>,
    doc_meta: DocumentMeta,
}

impl<'a> Context<'a> {
    pub fn new(host: &'a mut dyn Host) -> Self {
        Self { host: HostRef::Dynamic(host), doc_meta: DocumentMeta::default() }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn new_wasm() -> Self {
        Self { host: HostRef::Wasm, doc_meta: DocumentMeta::default() }
    }

    pub(crate) fn set_document_meta(&mut self, meta: DocumentMeta) {
        self.doc_meta = meta;
    }

    pub fn document_meta(&self) -> &DocumentMeta {
        &self.doc_meta
    }

    pub fn log(&mut self, level: Level, message: &str) {
        match &mut self.host {
            #[cfg(target_arch = "wasm32")]
            HostRef::Wasm => <crate::ffi::WasmHost as Host>::log(&mut crate::ffi::WasmHost, level, message),
            HostRef::Dynamic(h) => h.log(level, message),
        }
    }
    pub fn debug(&mut self, message: &str) {
        self.log(Level::Debug, message);
    }
    pub fn info(&mut self, message: &str) {
        self.log(Level::Info, message);
    }
    pub fn warn(&mut self, message: &str) {
        self.log(Level::Warn, message);
    }
    pub fn error(&mut self, message: &str) {
        self.log(Level::Error, message);
    }

    pub fn get(&mut self, key: &str) -> Option<String> {
        match &mut self.host {
            #[cfg(target_arch = "wasm32")]
            HostRef::Wasm => <crate::ffi::WasmHost as Host>::storage_get(&mut crate::ffi::WasmHost, key),
            HostRef::Dynamic(h) => h.storage_get(key),
        }
    }
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        match &mut self.host {
            #[cfg(target_arch = "wasm32")]
            HostRef::Wasm => <crate::ffi::WasmHost as Host>::storage_set(&mut crate::ffi::WasmHost, key, value),
            HostRef::Dynamic(h) => h.storage_set(key, value),
        }
    }
    pub fn remove(&mut self, key: &str) {
        match &mut self.host {
            #[cfg(target_arch = "wasm32")]
            HostRef::Wasm => <crate::ffi::WasmHost as Host>::storage_remove(&mut crate::ffi::WasmHost, key),
            HostRef::Dynamic(h) => h.storage_remove(key),
        }
    }

    pub fn is_cancelled(&mut self) -> bool {
        match &mut self.host {
            #[cfg(target_arch = "wasm32")]
            HostRef::Wasm => <crate::ffi::WasmHost as Host>::is_cancelled(&mut crate::ffi::WasmHost),
            HostRef::Dynamic(h) => h.is_cancelled(),
        }
    }

    pub fn report_progress(&mut self, pct: u8, message: &str) {
        let pct = pct.min(100);
        match &mut self.host {
            #[cfg(target_arch = "wasm32")]
            HostRef::Wasm => <crate::ffi::WasmHost as Host>::report_progress(&mut crate::ffi::WasmHost, pct, message),
            HostRef::Dynamic(h) => h.report_progress(pct, message),
        }
    }
}

/// An in-memory host for native unit tests: collects log lines, keeps storage in a map.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FakeHost {
    pub logs: Vec<(Level, String)>,
    pub storage: BTreeMap<String, String>,
    /// Simulates an extension without the `storage` permission.
    pub deny_storage: bool,
    pub cancelled: bool,
    pub progress: Vec<(u8, String)>,
}

impl Host for FakeHost {
    fn log(&mut self, level: Level, message: &str) {
        self.logs.push((level, message.to_owned()));
    }
    fn storage_get(&mut self, key: &str) -> Option<String> {
        self.storage.get(key).cloned()
    }
    fn storage_set(&mut self, key: &str, value: &str) -> bool {
        if self.deny_storage {
            return false;
        }
        self.storage.insert(key.to_owned(), value.to_owned());
        true
    }
    fn storage_remove(&mut self, key: &str) {
        self.storage.remove(key);
    }
    fn is_cancelled(&mut self) -> bool {
        self.cancelled
    }
    fn report_progress(&mut self, pct: u8, message: &str) {
        self.progress.push((pct.min(100), message.to_owned()));
    }
}

/// `drin_ext::log!(cx, "parsed {} lines", n)` logs at info level; `log!(cx, warn, "...")` picks the level.
#[macro_export]
macro_rules! log {
    ($cx:expr, debug, $($arg:tt)+) => { $cx.log($crate::Level::Debug, &format!($($arg)+)) };
    ($cx:expr, info, $($arg:tt)+) => { $cx.log($crate::Level::Info, &format!($($arg)+)) };
    ($cx:expr, warn, $($arg:tt)+) => { $cx.log($crate::Level::Warn, &format!($($arg)+)) };
    ($cx:expr, error, $($arg:tt)+) => { $cx.log($crate::Level::Error, &format!($($arg)+)) };
    ($cx:expr, $($arg:tt)+) => { $cx.log($crate::Level::Info, &format!($($arg)+)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fake_host_records_logs_and_storage() {
        let mut host = FakeHost::default();
        let mut cx = Context::new(&mut host);
        cx.info("a");
        crate::log!(cx, warn, "b {}", 1);
        crate::log!(cx, "c");
        assert!(cx.set("k", "v"));
        assert_eq!(cx.get("k").as_deref(), Some("v"));
        cx.remove("k");
        assert_eq!(cx.get("k"), None);
        cx.debug("d");
        cx.error("e");
        assert_eq!(host.logs.len(), 5);
        assert_eq!(host.logs[1], (Level::Warn, "b 1".into()));
        let mut denied = FakeHost { deny_storage: true, ..FakeHost::default() };
        assert!(!Context::new(&mut denied).set("k", "v"));
    }
}
