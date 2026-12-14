//! Loads and runs one WASM ABI v1 extension under hard CPU (fuel + wall-clock timeout + cancellation),
//! memory, table, input/output/meta, and capability limits.
//!
//! Every extension gets its own wasmi `Engine`. wasmi keeps compiled code in an append-only map that is freed
//! only when its engine is dropped, so a per-extension engine lets unloading an idle extension return its memory.

use crate::{
    abi::{self, BinaryResponse, Kind, Response},
    imports::{self, Grants, HostServices, HostState, Progress},
    PluginError,
};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use wasmi::{Engine, Instance, Linker, Memory, Module, Store, StoreLimitsBuilder, TypedFunc, TypedResumableCall};

/// Exports every ABI v1 module must have.
const REQUIRED_EXPORTS: [&str; 4] = ["memory", "rp_abi", "rp_alloc", "rp_call"];
/// Fuel granularity between wall-clock deadline and cancellation checks (zero background timer threads).
pub const FUEL_SLICE: u64 = 2_000_000;

/// Per-extension resource limits (all enforced by the host, none negotiable by the guest).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// CPU budget per call, in wasmi fuel units (roughly one per executed instruction).
    pub fuel: u64,
    /// Largest linear memory the extension may hold.
    pub memory_bytes: usize,
    pub max_input: usize,
    pub max_output: usize,
    /// Most elements any one table may hold (growing past it fails; declaring more is refused at load).
    pub table_elements: usize,
    /// Optional override for the per-call wall-clock deadline (otherwise taken from `Kind::limits()`).
    pub wall_timeout: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 1_000_000_000,
            memory_bytes: 64 * 1024 * 1024,
            max_input: 32 * 1024 * 1024,
            max_output: 32 * 1024 * 1024,
            table_elements: 10_000,
            wall_timeout: None,
        }
    }
}

/// Extension identity attached at load time from the validated manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
}

/// Measurements of the most recent call, for the extension log and metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallStats {
    pub fuel: u64,
    pub memory_bytes: usize,
    pub input_bytes: usize,
    pub output_bytes: usize,
    pub elapsed: Duration,
}

/// What a static check of an ABI v1 module found (used by install and `extkit check`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleReport {
    pub imports: Vec<String>,
}

pub struct Plugin {
    pub(crate) store: Store<HostState>,
    pub(crate) memory: Memory,
    pub(crate) alloc: TypedFunc<i32, i32>,
    pub(crate) call: TypedFunc<(i32, i32), i64>,
    pub(crate) grants: Grants,
    pub(crate) limits: Limits,
    pub(crate) disabled: bool,
    pub(crate) stats: CallStats,
    pub manifest: Manifest,
}

fn invalid(e: impl std::fmt::Display) -> PluginError {
    PluginError::Invalid(e.to_string())
}

fn engine(mode: wasmi::CompilationMode) -> Engine {
    let mut config = wasmi::Config::default();
    config.consume_fuel(true).compilation_mode(mode).ignore_custom_sections(true);
    Engine::new(&config)
}

fn compile(engine: &Engine, wasm: &[u8]) -> Result<Module, PluginError> {
    if wasm.len() > crate::package::MAX_PACKAGE_BYTES {
        return Err(PluginError::InputTooLarge(wasm.len()));
    }
    Module::new(engine, wasm).map_err(invalid)
}

fn check_exports(module: &Module) -> Result<(), PluginError> {
    for name in REQUIRED_EXPORTS {
        if !module.exports().any(|e| e.name() == name) {
            return Err(PluginError::MissingExport(name));
        }
    }
    Ok(())
}

/// Validates `wasm` without running it: it compiles, exports the ABI v1 entry points, and imports only what `grants`
/// allows.
pub fn check_module(wasm: &[u8], grants: Grants) -> Result<ModuleReport, PluginError> {
    let engine = engine(wasmi::CompilationMode::LazyTranslation);
    let module = compile(&engine, wasm)?;
    check_exports(&module)?;
    imports::check_imports(&module, grants)?;
    Ok(ModuleReport { imports: imports::import_names(&module) })
}

struct Instantiated {
    store: Store<HostState>,
    instance: Instance,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
}

fn instantiate(
    engine: &Engine,
    module: &Module,
    linker: &Linker<HostState>,
    limits: Limits,
    services: Box<dyn HostServices>,
) -> Result<Instantiated, PluginError> {
    let store_limits = StoreLimitsBuilder::new()
        .memory_size(limits.memory_bytes)
        .table_elements(limits.table_elements)
        .instances(1)
        .memories(1)
        .tables(1)
        .build();
    let mut store = Store::new(engine, HostState::new(store_limits, services));
    store.limiter(|s| &mut s.limits);
    store.set_fuel(limits.fuel).map_err(invalid)?;
    let instance = linker.instantiate_and_start(&mut store, module).map_err(|e| PluginError::Trap(e.to_string()))?;
    let memory = instance.get_memory(&store, "memory").ok_or(PluginError::MissingExport("memory"))?;
    let alloc = instance.get_typed_func(&store, "rp_alloc").map_err(|_| PluginError::MissingExport("rp_alloc"))?;
    Ok(Instantiated { store, instance, memory, alloc })
}

fn call_resumable_budgeted<P, R>(
    store: &mut Store<HostState>,
    func: &TypedFunc<P, R>,
    params: P,
    fuel_budget: u64,
    wall_timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(R, u64), PluginError>
where
    P: wasmi::WasmParams,
    R: wasmi::WasmResults,
{
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(PluginError::Cancelled);
    }
    let deadline = Instant::now() + wall_timeout;
    let mut remaining = fuel_budget;
    let mut last_slice = remaining.min(FUEL_SLICE);
    let mut spent = 0u64;
    let trap = |e: wasmi::Error| PluginError::Trap(e.to_string());
    store.set_fuel(last_slice).map_err(invalid)?;
    let mut res = func.call_resumable(&mut *store, params).map_err(trap)?;
    loop {
        match res {
            TypedResumableCall::Finished(value) => {
                let unused = store.get_fuel().unwrap_or(0);
                spent = spent.saturating_add(last_slice.saturating_sub(unused));
                return Ok((value, spent.min(fuel_budget)));
            }
            TypedResumableCall::OutOfFuel(next) => {
                spent = spent.saturating_add(last_slice);
                remaining = remaining.saturating_sub(last_slice);
                if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    return Err(PluginError::Cancelled);
                }
                if remaining == 0 {
                    return Err(PluginError::Trap("out of fuel".into()));
                }
                if Instant::now() >= deadline {
                    return Err(PluginError::TimedOut);
                }
                last_slice = remaining.min(FUEL_SLICE);
                store.set_fuel(last_slice).map_err(invalid)?;
                res = next.resume(&mut *store).map_err(trap)?;
            }
            TypedResumableCall::HostTrap(err) => {
                return Err(PluginError::Trap(err.host_error().to_string()));
            }
        }
    }
}

impl Plugin {
    /// Compiles and instantiates an ABI v1 module. `id` and `name` come from the (already validated) manifest.
    pub fn load(
        wasm: &[u8],
        limits: Limits,
        grants: Grants,
        services: Box<dyn HostServices>,
        id: &str,
        name: &str,
    ) -> Result<Self, PluginError> {
        // wasmi can trap instead of yielding when a cold function needs more
        // translation fuel than remains in a slice. Translate once on the loader
        // worker so every execution slice stays available for metered guest code.
        let engine = engine(wasmi::CompilationMode::Eager);
        let module = compile(&engine, wasm)?;
        check_exports(&module)?;
        imports::check_imports(&module, grants)?;
        let linker = imports::linker(&engine, grants)?;
        let Instantiated { mut store, instance, memory, alloc } =
            instantiate(&engine, &module, &linker, limits, services)?;
        let abi_fn =
            instance.get_typed_func::<(), i32>(&store, "rp_abi").map_err(|_| PluginError::MissingExport("rp_abi"))?;
        let (version, _) = call_resumable_budgeted(&mut store, &abi_fn, (), 1_000_000, Duration::from_secs(1), None)?;
        if version != i32::from(abi::VERSION) {
            return Err(PluginError::AbiVersion(version));
        }
        let call = instance.get_typed_func(&store, "rp_call").map_err(|_| PluginError::MissingExport("rp_call"))?;
        Ok(Self {
            store,
            memory,
            alloc,
            call,
            grants,
            limits,
            disabled: false,
            stats: CallStats::default(),
            manifest: Manifest { id: id.to_owned(), name: name.to_owned() },
        })
    }

    pub fn stats(&self) -> CallStats {
        self.stats
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Attaches or clears an optional shared cancellation flag observed by `drin.is_cancelled()`.
    pub fn set_cancel(&mut self, cancel: Option<Arc<AtomicBool>>) {
        self.store.data_mut().cancel = cancel;
    }

    /// Returns the most recent progress reported by the guest via `drin.report_progress()`, if any.
    pub fn progress(&self) -> Option<&Progress> {
        self.store.data().progress.as_ref()
    }

    /// Sends one request with an in-memory payload.
    pub fn request(&mut self, kind: Kind, meta: &str, payload: &str) -> Result<Response, PluginError> {
        self.request_chunks(kind, meta, payload.len(), [payload], None)
    }

    /// Sends one cancellable request with an in-memory payload.
    pub fn request_cancellable(
        &mut self,
        kind: Kind,
        meta: &str,
        payload: &str,
        cancel: &AtomicBool,
    ) -> Result<Response, PluginError> {
        self.request_chunks(kind, meta, payload.len(), [payload], Some(cancel))
    }

    /// Streams `chunks` (whose byte lengths must sum to `payload_len`) straight into WASM linear memory without
    /// allocating an intermediate host buffer. Oversized inputs are refused before calling without disabling.
    pub fn request_chunks<'a>(
        &mut self,
        kind: Kind,
        meta: &str,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, PluginError> {
        let raw = self.request_raw_chunks(kind, meta, payload_len, chunks.into_iter().map(str::as_bytes), cancel)?;
        self.decode_utf8_response(raw)
    }

    /// Sends raw binary bytes to a codec `Decode` call and validates that the response payload is UTF-8 text.
    pub fn request_decode(
        &mut self,
        meta: &str,
        bytes: &[u8],
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, PluginError> {
        let raw = self.request_raw_chunks(Kind::Decode, meta, bytes.len(), [bytes], cancel)?;
        self.decode_utf8_response(raw)
    }

    /// Sends UTF-8 text to a codec `Encode` call and returns raw binary response bytes.
    pub fn request_encode(
        &mut self,
        meta: &str,
        text: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<BinaryResponse, PluginError> {
        self.request_raw_chunks(Kind::Encode, meta, text.len(), [text.as_bytes()], cancel)
    }

    /// Requests a declarative [`abi::ViewModel`] snapshot from a contributed extension view.
    pub fn request_view_render(
        &mut self,
        meta: &str,
        payload: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, PluginError> {
        self.request_chunks(Kind::ViewRender, meta, payload.len(), [payload], cancel)
    }

    /// Invokes a user action triggered inside a contributed extension view.
    pub fn request_view_action(
        &mut self,
        meta: &str,
        payload: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, PluginError> {
        self.request_chunks(Kind::ViewAction, meta, payload.len(), [payload], cancel)
    }

    fn decode_utf8_response(&mut self, raw: BinaryResponse) -> Result<Response, PluginError> {
        match String::from_utf8(raw.payload) {
            Ok(payload) => Ok(Response { ok: raw.ok, meta: raw.meta, payload }),
            Err(_) => {
                self.disabled = true;
                Err(PluginError::BadOutput("output is not UTF-8"))
            }
        }
    }

    fn request_raw_chunks<'a>(
        &mut self,
        kind: Kind,
        meta: &str,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a [u8]>,
        cancel: Option<&AtomicBool>,
    ) -> Result<BinaryResponse, PluginError> {
        if self.disabled {
            return Err(PluginError::Disabled);
        }
        let limits = kind.limits();
        let total = abi::HEADER.saturating_add(meta.len()).saturating_add(payload_len);
        if total > limits.max_input.min(self.limits.max_input) {
            return Err(PluginError::InputTooLarge(total));
        }
        let result = self.request_inner(kind, meta, payload_len, chunks, total, cancel);
        self.store.data_mut().services.end_call();
        if result.is_err() {
            self.disabled = true;
        }
        result
    }

    fn request_inner<'a>(
        &mut self,
        kind: Kind,
        meta: &str,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a [u8]>,
        total: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<BinaryResponse, PluginError> {
        if kind != Kind::Activate && !self.grants.document_read {
            return Err(PluginError::BadOutput("extension lacks document:read capability"));
        }
        if matches!(kind, Kind::Format | Kind::Minify | Kind::Encode) && !self.grants.document_replace {
            return Err(PluginError::BadOutput("extension lacks document:replace capability"));
        }
        let limits = kind.limits();
        let fuel = limits.fuel.min(self.limits.fuel);
        let wall = self.limits.wall_timeout.unwrap_or(limits.wall_timeout);
        let started = Instant::now();
        self.store.data_mut().begin_call();
        let len = i32::try_from(total).map_err(|_| PluginError::InputTooLarge(total))?;
        let meta_len = u32::try_from(meta.len()).map_err(|_| PluginError::InputTooLarge(total))?;
        let (raw_ptr, alloc_fuel) = call_resumable_budgeted(&mut self.store, &self.alloc, len, fuel, wall, cancel)?;
        let fuel_left = fuel.saturating_sub(alloc_fuel);
        let ptr = raw_ptr as u32 as usize;
        let invalid_ptr = PluginError::BadOutput("rp_alloc returned an invalid pointer");
        let meta_at = ptr.checked_add(abi::HEADER).ok_or_else(|| invalid_ptr.clone())?;
        let payload_at = meta_at.checked_add(meta.len()).ok_or_else(|| invalid_ptr.clone())?;
        let payload_end = payload_at.checked_add(payload_len).ok_or_else(|| invalid_ptr.clone())?;
        if payload_end > self.memory.data_size(&self.store) {
            return Err(invalid_ptr);
        }
        let bad_ptr = |_| invalid_ptr.clone();
        let header = abi::request_header(kind, meta_len);
        self.memory.write(&mut self.store, ptr, &header).map_err(bad_ptr)?;
        self.memory.write(&mut self.store, meta_at, meta.as_bytes()).map_err(bad_ptr)?;
        let mut cursor = payload_at;
        for bytes in chunks {
            if bytes.is_empty() {
                continue;
            }
            let next = cursor
                .checked_add(bytes.len())
                .filter(|&n| n <= payload_end)
                .ok_or(PluginError::BadOutput("streamed payload length mismatch"))?;
            self.memory.write(&mut self.store, cursor, bytes).map_err(bad_ptr)?;
            cursor = next;
        }
        if cursor != payload_end {
            return Err(PluginError::BadOutput("streamed payload length mismatch"));
        }
        let (packed, call_fuel) =
            call_resumable_budgeted(&mut self.store, &self.call, (ptr as i32, len), fuel_left, wall, cancel)?;
        let (out_ptr, out_len) = abi::unpack(packed);
        let (out_ptr, out_len) = (out_ptr as usize, out_len as usize);
        if out_len > limits.max_output.min(self.limits.max_output) {
            return Err(PluginError::BadOutput("output larger than the limit"));
        }
        if out_len < abi::HEADER {
            return Err(PluginError::BadOutput("response is shorter than its header"));
        }
        let slice = out_ptr
            .checked_add(out_len)
            .and_then(|end| self.memory.data(&self.store).get(out_ptr..end))
            .ok_or(PluginError::BadOutput("output outside plugin memory"))?;
        let (head, rest) = slice.split_at(abi::HEADER);
        let head: &[u8; abi::HEADER] =
            head.try_into().map_err(|_| PluginError::BadOutput("response is shorter than its header"))?;
        let (ok, out_meta_len) = abi::parse_response_header(head, out_len)?;
        if out_meta_len > limits.max_meta_bytes {
            return Err(PluginError::BadOutput("response meta exceeds size limit"));
        }
        let (meta_bytes, body) = rest.split_at(out_meta_len);
        let payload = body.to_vec();
        let meta = abi::parse_meta_bounded(meta_bytes, limits.max_meta_bytes)?;
        if matches!(kind, Kind::Command | Kind::ViewAction)
            && ok
            && meta.get("action").and_then(Value::as_str) == Some("replace")
            && !self.grants.document_replace
        {
            return Err(PluginError::BadOutput("command returned replace without document:replace capability"));
        }
        self.stats = CallStats {
            fuel: alloc_fuel.saturating_add(call_fuel),
            memory_bytes: self.memory.data_size(&self.store),
            input_bytes: total,
            output_bytes: out_len,
            elapsed: started.elapsed(),
        };
        Ok(BinaryResponse { ok, meta, payload })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::MemoryServices;

    #[test]
    fn default_limits_are_bounded() {
        let l = Limits::default();
        assert!(l.fuel > 0 && l.memory_bytes <= 256 * 1024 * 1024 && l.max_input <= l.max_output);
    }

    #[test]
    fn host_imports_is_cancelled_and_report_progress_work_and_clamp() {
        // Guest calls report_progress(150, 0, 7) -> clamped to 100 ("working"),
        // then checks is_cancelled() and returns {"action":"message","message":"0"} or "1".
        let wat = r#"(module
            (import "drin" "is_cancelled" (func $is_cancelled (result i32)))
            (import "drin" "report_progress" (func $report_progress (param i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "working")
            (data (i32.const 64) "\00\00\00\00\22\00\00\00{\"action\":\"message\",\"message\":\"0\"}")
            (data (i32.const 128) "\00\00\00\00\22\00\00\00{\"action\":\"message\",\"message\":\"1\"}")
            (func (export "rp_abi") (result i32) (i32.const 1))
            (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
            (func (export "rp_call") (param i32 i32) (result i64)
                (drop (call $report_progress (i32.const 150) (i32.const 0) (i32.const 7)))
                (if (result i64) (call $is_cancelled)
                    (then (i64.const 549755813930)) ;; (128 << 32) | 42
                    (else (i64.const 274877906986)) ;; (64 << 32) | 42
                )
            )
        )"#;
        let wasm = wat::parse_str(wat).unwrap();
        let mut p = Plugin::load(
            &wasm,
            Limits::default(),
            Grants::read_only(),
            Box::new(MemoryServices::default()),
            "a.prog",
            "Prog",
        )
        .unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        p.set_cancel(Some(flag.clone()));
        let r0 = p.request(Kind::Command, r#"{"id":"x"}"#, "").unwrap();
        assert_eq!(abi::decode_command(r0).unwrap(), abi::CommandOutcome::Message("0".into()));
        assert_eq!(p.progress(), Some(&Progress { pct: 100, message: "working".into() }));

        flag.store(true, Ordering::Release);
        let r1 = p.request(Kind::Command, r#"{"id":"x"}"#, "").unwrap();
        assert_eq!(abi::decode_command(r1).unwrap(), abi::CommandOutcome::Message("1".into()));
    }

    #[test]
    fn report_progress_rejects_oversized_messages_without_trapping() {
        let wat = r#"(module
            (import "drin" "report_progress" (func $report_progress (param i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 64) "\00\00\00\00\11\00\00\00{\"action\":\"none\"}")
            (func (export "rp_abi") (result i32) (i32.const 1))
            (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
            (func (export "rp_call") (param i32 i32) (result i64)
                ;; 200 > MAX_PROGRESS_MESSAGE_BYTES (128) -> returns -1, does not trap
                (if (i32.ne (call $report_progress (i32.const 50) (i32.const 0) (i32.const 200)) (i32.const -1))
                    (then (unreachable))
                )
                (i64.const 274877906969) ;; (64 << 32) | 25
            )
        )"#;
        let wasm = wat::parse_str(wat).unwrap();
        let mut p = Plugin::load(
            &wasm,
            Limits::default(),
            Grants::read_only(),
            Box::new(MemoryServices::default()),
            "a.prog2",
            "Prog2",
        )
        .unwrap();
        let r = p.request(Kind::Command, r#"{"id":"x"}"#, "").unwrap();
        assert_eq!(abi::decode_command(r).unwrap(), abi::CommandOutcome::Nothing);
        assert_eq!(p.progress(), None);
    }
}
