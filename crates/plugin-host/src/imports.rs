//! The only functions an ABI 1 extension may import (module `drin`), and the checks that keep it that way.
//!
//! An import is accepted only if its name, its exact signature and the extension's granted permissions all match.
//! The linker also defines only the granted functions, so a module that slipped past the check would still fail to
//! instantiate.

use crate::{storage::KvStore, PluginError};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use wasmi::{Caller, Extern, ExternType, Linker, Module, StoreLimits, ValType};

pub const MODULE: &str = "drin";
/// Per-call log caps: lines, bytes, and the longest single line kept.
pub const MAX_LOG_LINES_PER_CALL: u32 = 100;
pub const MAX_LOG_BYTES_PER_CALL: usize = 16 * 1024;
pub const MAX_LOG_LINE: usize = 1024;
/// Maximum `storage_*` host calls permitted in one extension invocation before trapping.
pub const MAX_STORAGE_CALLS_PER_CALL: u32 = 256;
/// Maximum UTF-8 byte length of a progress message reported by `drin.report_progress`.
pub const MAX_PROGRESS_MESSAGE_BYTES: usize = 128;
/// Minimum interval between stored intermediate progress updates (pct < 100).
pub const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(50);

/// Latest progress reported by an extension via `drin.report_progress`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub pct: u8,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn from_i32(level: i32) -> Self {
        match level {
            i32::MIN..=0 => Self::Debug,
            1 => Self::Info,
            2 => Self::Warn,
            _ => Self::Error,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// What the host lets an extension touch. Implemented by the extension runtime (persistent) and by
/// [`MemoryServices`] (tests, `extkit`).
pub trait HostServices: Send {
    fn log(&mut self, level: LogLevel, message: &str);
    /// The extension's storage, if it was granted the `storage` permission.
    fn storage(&mut self) -> Option<&mut KvStore>;
    /// Called when an extension reports progress (`pct` clamped to `0..=100`, message <= 128 bytes).
    fn progress(&mut self, _pct: u8, _message: &str) {}
    /// Called after every ABI 2 request, successful or not (persistence of changed storage happens here, once per
    /// call rather than once per write).
    fn end_call(&mut self) {}
}

/// Capabilities granted to one extension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Grants {
    pub document_read: bool,
    pub document_replace: bool,
    pub storage: bool,
}

impl Grants {
    pub const fn read_only() -> Self {
        Self { document_read: true, document_replace: false, storage: false }
    }

    pub const fn read_write() -> Self {
        Self { document_read: true, document_replace: true, storage: false }
    }
}

/// In-memory services: log lines are collected, storage lives for the lifetime of the value.
#[derive(Debug, Default)]
pub struct MemoryServices {
    pub log: Vec<(LogLevel, String)>,
    pub kv: Option<KvStore>,
    pub progress_events: Vec<Progress>,
}

impl HostServices for MemoryServices {
    fn log(&mut self, level: LogLevel, message: &str) {
        self.log.push((level, message.to_owned()));
    }
    fn storage(&mut self) -> Option<&mut KvStore> {
        self.kv.as_mut()
    }
    fn progress(&mut self, pct: u8, message: &str) {
        self.progress_events.push(Progress { pct, message: message.to_owned() });
    }
}

/// Store data of an ABI 1 instance.
pub struct HostState {
    pub(crate) limits: StoreLimits,
    pub(crate) services: Box<dyn HostServices>,
    pub(crate) log_lines: u32,
    pub(crate) log_bytes: usize,
    pub(crate) storage_calls: u32,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    pub(crate) cancelled: bool,
    pub(crate) progress: Option<Progress>,
    pub(crate) last_progress_at: Option<Instant>,
}

impl HostState {
    pub(crate) fn new(limits: StoreLimits, services: Box<dyn HostServices>) -> Self {
        Self {
            limits,
            services,
            log_lines: 0,
            log_bytes: 0,
            storage_calls: 0,
            cancel: None,
            cancelled: false,
            progress: None,
            last_progress_at: None,
        }
    }

    pub(crate) fn begin_call(&mut self) {
        self.log_lines = 0;
        self.log_bytes = 0;
        self.storage_calls = 0;
        self.cancelled = false;
        self.progress = None;
        self.last_progress_at = None;
    }
}

const I: ValType = ValType::I32;
/// `(name, params, results, needs storage)`
const IMPORTS: &[(&str, &[ValType], &[ValType], bool)] = &[
    ("log", &[I, I, I], &[], false),
    ("storage_get", &[I, I, I, I], &[I], true),
    ("storage_set", &[I, I, I, I], &[I], true),
    ("storage_remove", &[I, I], &[I], true),
    ("is_cancelled", &[], &[I], false),
    ("report_progress", &[I, I, I], &[I], false),
];

/// Refuses any import that is not one of ours, has a different signature, or needs a permission not granted.
pub fn check_imports(module: &Module, grants: Grants) -> Result<(), PluginError> {
    for import in module.imports() {
        let name = format!("{}.{}", import.module(), import.name());
        let known = IMPORTS.iter().find(|(n, ..)| import.module() == MODULE && *n == import.name());
        let Some((_, params, results, needs_storage)) = known else {
            return Err(PluginError::ForbiddenImport(name));
        };
        let matches = matches!(import.ty(), ExternType::Func(f) if f.params() == *params && f.results() == *results);
        if !matches {
            return Err(PluginError::ForbiddenImport(format!("{name} with an unexpected signature")));
        }
        if *needs_storage && !grants.storage {
            return Err(PluginError::ForbiddenImport(format!("{name} without the storage permission")));
        }
    }
    Ok(())
}

/// The `module.name` of every import, for display (`extkit inspect`, the install dialog).
pub fn import_names(module: &Module) -> Vec<String> {
    module.imports().map(|i| format!("{}.{}", i.module(), i.name())).collect()
}

fn trap(message: &str) -> wasmi::Error {
    wasmi::Error::new(message.to_owned())
}

fn memory(caller: &Caller<'_, HostState>) -> Result<wasmi::Memory, wasmi::Error> {
    caller.get_export("memory").and_then(Extern::into_memory).ok_or_else(|| trap("no exported memory"))
}

/// Borrows `len` bytes at `ptr` directly from guest memory, refusing lengths above `max`.
fn read_slice<'a>(
    mem: &'a wasmi::Memory,
    caller: &'a Caller<'_, HostState>,
    ptr: i32,
    len: i32,
    max: usize,
) -> Result<&'a [u8], wasmi::Error> {
    let len = usize::try_from(len).map_err(|_| trap("negative length"))?;
    if len > max {
        return Err(trap("host call argument too large"));
    }
    let start = ptr as u32 as usize;
    let end = start.checked_add(len).ok_or_else(|| trap("pointer outside memory"))?;
    mem.data(caller).get(start..end).ok_or_else(|| trap("pointer outside memory"))
}

fn read_key(
    mem: &wasmi::Memory,
    caller: &Caller<'_, HostState>,
    ptr: i32,
    len: i32,
) -> Result<([u8; crate::storage::MAX_KEY_BYTES], usize), wasmi::Error> {
    let slice = read_slice(mem, caller, ptr, len, crate::storage::MAX_KEY_BYTES)?;
    std::str::from_utf8(slice).map_err(|_| trap("host call argument is not UTF-8"))?;
    let mut key = [0u8; crate::storage::MAX_KEY_BYTES];
    key[..slice.len()].copy_from_slice(slice);
    Ok((key, slice.len()))
}

fn log(mut caller: Caller<'_, HostState>, level: i32, ptr: i32, len: i32) -> Result<(), wasmi::Error> {
    let state = caller.data();
    if state.log_lines >= MAX_LOG_LINES_PER_CALL || state.log_bytes >= MAX_LOG_BYTES_PER_CALL {
        return Ok(()); // over the per-call budget: dropped, the call itself continues
    }
    let mem = memory(&caller)?;
    let bytes = read_slice(&mem, &caller, ptr, len, MAX_LOG_BYTES_PER_CALL)?;
    let byte_len = bytes.len();
    let mut text = String::from_utf8_lossy(&bytes[..byte_len.min(MAX_LOG_LINE)]).into_owned();
    text.retain(|c| !c.is_control() || c == '\t');
    let state = caller.data_mut();
    state.log_lines += 1;
    state.log_bytes += byte_len;
    state.services.log(LogLevel::from_i32(level), &text);
    Ok(())
}

fn charge_storage_call(caller: &mut Caller<'_, HostState>) -> Result<(), wasmi::Error> {
    let calls = &mut caller.data_mut().storage_calls;
    *calls = calls.saturating_add(1);
    if *calls > MAX_STORAGE_CALLS_PER_CALL {
        return Err(trap("storage host-call quota exceeded"));
    }
    Ok(())
}

fn storage_get(mut caller: Caller<'_, HostState>, k: i32, klen: i32, v: i32, vcap: i32) -> Result<i32, wasmi::Error> {
    charge_storage_call(&mut caller)?;
    let mem = memory(&caller)?;
    let (key_buf, key_len) = read_key(&mem, &caller, k, klen)?;
    let key = std::str::from_utf8(&key_buf[..key_len]).map_err(|_| trap("host call argument is not UTF-8"))?;
    let Some(value) = caller.data_mut().services.storage().and_then(|s| s.get(key).map(str::to_owned)) else {
        return Ok(-1);
    };
    let len = i32::try_from(value.len()).map_err(|_| trap("value too large"))?;
    if len <= vcap {
        mem.write(&mut caller, v as u32 as usize, value.as_bytes()).map_err(|_| trap("bad pointer"))?;
    }
    Ok(len)
}

fn storage_set(mut caller: Caller<'_, HostState>, k: i32, klen: i32, v: i32, vlen: i32) -> Result<i32, wasmi::Error> {
    charge_storage_call(&mut caller)?;
    let Ok(val_len) = usize::try_from(vlen) else {
        return Ok(-1);
    };
    let mem = memory(&caller)?;
    let (key_buf, key_len) = read_key(&mem, &caller, k, klen)?;
    let key = std::str::from_utf8(&key_buf[..key_len]).map_err(|_| trap("host call argument is not UTF-8"))?;
    // Validate storage quotas before copying or allocating the value string from guest memory.
    if !caller.data_mut().services.storage().is_some_and(|s| s.can_set(key, val_len)) {
        return Ok(-1);
    }
    let Ok(val_slice) = read_slice(&mem, &caller, v, vlen, crate::storage::MAX_TOTAL_BYTES) else {
        return Ok(-1);
    };
    let Ok(value) = std::str::from_utf8(val_slice).map(str::to_owned) else {
        return Ok(-1);
    };
    let stored = caller.data_mut().services.storage().is_some_and(|s| s.set(key, &value));
    Ok(if stored { 0 } else { -1 })
}

fn storage_remove(mut caller: Caller<'_, HostState>, k: i32, klen: i32) -> Result<i32, wasmi::Error> {
    charge_storage_call(&mut caller)?;
    let mem = memory(&caller)?;
    let (key_buf, key_len) = read_key(&mem, &caller, k, klen)?;
    let key = std::str::from_utf8(&key_buf[..key_len]).map_err(|_| trap("host call argument is not UTF-8"))?;
    if let Some(s) = caller.data_mut().services.storage() {
        s.remove(key);
    }
    Ok(0)
}

fn is_cancelled(caller: Caller<'_, HostState>) -> i32 {
    let state = caller.data();
    let cancelled = state.cancelled || state.cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire));
    i32::from(cancelled)
}

fn report_progress(mut caller: Caller<'_, HostState>, pct: i32, ptr: i32, len: i32) -> Result<i32, wasmi::Error> {
    let clamped = pct.clamp(0, 100) as u8;
    let Ok(msg_len) = usize::try_from(len) else {
        return Ok(-1);
    };
    if msg_len > MAX_PROGRESS_MESSAGE_BYTES {
        return Ok(-1);
    }
    let now = Instant::now();
    if clamped < 100 && caller.data().last_progress_at.is_some_and(|t| now.duration_since(t) < PROGRESS_MIN_INTERVAL) {
        return Ok(0);
    }
    let message = if msg_len == 0 {
        String::new()
    } else {
        let mem = memory(&caller)?;
        let Ok(slice) = read_slice(&mem, &caller, ptr, len, MAX_PROGRESS_MESSAGE_BYTES) else {
            return Ok(-1);
        };
        let Ok(s) = std::str::from_utf8(slice) else {
            return Ok(-1);
        };
        s.chars().filter(|c| !c.is_control()).collect()
    };
    let state = caller.data_mut();
    state.last_progress_at = Some(now);
    state.services.progress(clamped, &message);
    state.progress = Some(Progress { pct: clamped, message });
    Ok(0)
}

/// A linker that defines exactly the functions `grants` allows.
pub(crate) fn linker(engine: &wasmi::Engine, grants: Grants) -> Result<Linker<HostState>, PluginError> {
    let mut linker = Linker::<HostState>::new(engine);
    let invalid = |e: wasmi::errors::LinkerError| PluginError::Invalid(e.to_string());
    linker.func_wrap(MODULE, "log", log).map_err(invalid)?;
    linker.func_wrap(MODULE, "is_cancelled", is_cancelled).map_err(invalid)?;
    linker.func_wrap(MODULE, "report_progress", report_progress).map_err(invalid)?;
    if grants.storage {
        linker.func_wrap(MODULE, "storage_get", storage_get).map_err(invalid)?;
        linker.func_wrap(MODULE, "storage_set", storage_set).map_err(invalid)?;
        linker.func_wrap(MODULE, "storage_remove", storage_remove).map_err(invalid)?;
    }
    Ok(linker)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(imports: &str) -> Module {
        let wasm = wat::parse_str(format!("(module {imports})")).unwrap();
        Module::new(&wasmi::Engine::default(), &wasm).unwrap()
    }

    #[test]
    fn only_known_imports_with_exact_signatures_and_permissions_pass() {
        let storage = Grants { storage: true, ..Grants::default() };
        let log = r#"(import "drin" "log" (func (param i32 i32 i32)))"#;
        assert!(check_imports(&module(log), Grants::default()).is_ok());
        let get = r#"(import "drin" "storage_get" (func (param i32 i32 i32 i32) (result i32)))"#;
        assert!(check_imports(&module(get), storage).is_ok());
        let err = check_imports(&module(get), Grants::default()).unwrap_err();
        assert!(err.to_string().contains("storage permission"), "{err}");
        for bad in [
            r#"(import "env" "log" (func (param i32 i32 i32)))"#,
            r#"(import "drin" "log" (func (param i32 i32)))"#,
            r#"(import "drin" "exec" (func))"#,
            r#"(import "drin" "log" (memory 1))"#,
        ] {
            assert!(matches!(check_imports(&module(bad), storage), Err(PluginError::ForbiddenImport(_))), "{bad}");
        }
        assert_eq!(import_names(&module(log)), ["drin.log"]);
        let cancel_and_progress = r#"
            (import "drin" "is_cancelled" (func (result i32)))
            (import "drin" "report_progress" (func (param i32 i32 i32) (result i32)))
        "#;
        assert!(check_imports(&module(cancel_and_progress), Grants::default()).is_ok());
        let bad_progress = r#"(import "drin" "report_progress" (func (param i32 i32)))"#;
        assert!(matches!(
            check_imports(&module(bad_progress), Grants::default()),
            Err(PluginError::ForbiddenImport(_))
        ));
    }

    #[test]
    fn log_levels_map_and_label() {
        assert_eq!(LogLevel::from_i32(-5), LogLevel::Debug);
        assert_eq!(LogLevel::from_i32(1).label(), "info");
        assert_eq!(LogLevel::from_i32(2), LogLevel::Warn);
        assert_eq!(LogLevel::from_i32(99).label(), "error");
    }

    #[test]
    fn memory_services_collect_logs_and_expose_storage_only_when_present() {
        let mut s = MemoryServices::default();
        s.log(LogLevel::Info, "hi");
        assert!(s.storage().is_none());
        s.kv = Some(KvStore::default());
        assert!(s.storage().is_some_and(|kv| kv.set("a", "b")));
        assert_eq!(s.log, [(LogLevel::Info, "hi".to_owned())]);
    }
}
