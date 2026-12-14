//! ABI v1 end to end: real modules (generated from WAT) through `Plugin::request` / `request_chunks`,
//! the `Format` adapter, cancellation/timeout, bounded meta, storage quotas, capability grants, and slots.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

#[path = "../src/testkit.rs"]
#[allow(dead_code)] // shared fixture helpers not every test binary uses
mod testkit;

use formats_core::{Buffer, Format, Preview};
use plugin_host::{
    abi::{self, CommandOutcome, Kind},
    ExtensionSlot, FormatSpec, Grants, HostServices, KvStore, Limits, Loader, LogLevel, MemoryServices, Plugin,
    PluginError, PluginFormat,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use testkit::{Reply, Script, KIND_COMMAND, KIND_FORMAT, KIND_PREVIEW, KIND_VALIDATE};

fn load(script: &Script, grants: Grants, services: Box<dyn HostServices>) -> Result<Plugin, PluginError> {
    Plugin::load(&script.wasm(), Limits::default(), grants, services, "t.ext", "Test")
}

fn plugin(script: &Script) -> Plugin {
    load(script, Grants::read_write(), Box::new(MemoryServices::default())).unwrap()
}

fn command(p: &mut Plugin, input: &str) -> Result<CommandOutcome, PluginError> {
    let r = p.request(Kind::Command, &abi::command_meta("cmd"), input)?;
    abi::decode_command(abi::reported(r)?.unwrap())
}

#[test]
fn commands_replace_message_or_do_nothing() {
    let mut p = plugin(&Script::new().reply(KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#)));
    assert_eq!(command(&mut p, "héllo").unwrap(), CommandOutcome::Replace("HéLLO".into()));
    let stats = p.stats();
    assert!(stats.fuel > 0 && stats.memory_bytes >= 2 * 65536 && stats.input_bytes > 5 && stats.output_bytes > 8);
    let mut p = plugin(&Script::new().reply(KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"hi"}"#)));
    assert_eq!(command(&mut p, "x").unwrap(), CommandOutcome::Message("hi".into()));
    let mut p = plugin(&Script::new().reply(KIND_COMMAND, Reply::ok("")));
    assert_eq!(command(&mut p, "x").unwrap(), CommandOutcome::Nothing);
}

#[test]
fn raw_modules_obey_the_package_size_limit_before_compilation() {
    let bytes = vec![0; plugin_host::package::MAX_PACKAGE_BYTES + 1];
    let err = plugin_host::check_module(&bytes, Grants::read_write()).unwrap_err();
    assert_eq!(err, PluginError::InputTooLarge(bytes.len()));
}

#[test]
fn translating_a_cold_function_cannot_consume_the_execution_slice() {
    // With lazy translation this helper alone costs more than one fuel slice.
    // The command itself does almost no work, as in a first call into a large codec.
    let script = Script::new()
        .import(&format!("(func $cold {})", "nop ".repeat(300_000)))
        .extra("(call $cold)")
        .reply(KIND_COMMAND, Reply::ok(""));
    let mut p = plugin(&script);
    assert_eq!(command(&mut p, "x").unwrap(), CommandOutcome::Nothing);
    assert!(p.stats().fuel > 0 && p.stats().fuel <= Kind::Command.limits().fuel);
}

#[test]
fn large_payloads_and_rope_chunks_stream_through_without_corruption() {
    let mut p = plugin(&Script::new().reply(KIND_COMMAND, Reply::echo(r#"{"action":"replace"}"#)));
    let chunks = ["alpha ", "beta ", "gamma\n", "delta!"];
    let len: usize = chunks.iter().map(|c| c.len()).sum();
    let r = p.request_chunks(Kind::Command, &abi::command_meta("cmd"), len, chunks, None).unwrap();
    assert_eq!(abi::decode_command(r).unwrap(), CommandOutcome::Replace("alpha beta gamma\ndelta!".into()));

    let big = "abc\n".repeat(500_000); // 2 MB
    assert_eq!(command(&mut p, &big).unwrap(), CommandOutcome::Replace(big));

    let buf = Buffer::from_text(&"line\n".repeat(50_000));
    let (f, _) = format_of(&Script::new().reply(KIND_FORMAT, Reply::upper("")), false);
    let mut out = String::new();
    f.format_buffer_to(&buf, &mut out).unwrap();
    assert_eq!(out, "LINE\n".repeat(50_000));
}

#[test]
fn reported_errors_do_not_disable_but_protocol_errors_do() {
    let mut p = plugin(&Script::new().reply(KIND_COMMAND, Reply::error(r#"{"message":"nope","line":2}"#)));
    let r = p.request(Kind::Command, "{}", "x").unwrap();
    assert_eq!(abi::reported(r).unwrap().unwrap_err().message, "nope");
    assert!(!p.is_disabled());
    for meta in ["[1]", "not json"] {
        let mut p = plugin(&Script::new().reply(KIND_COMMAND, Reply::ok(meta)));
        assert!(matches!(p.request(Kind::Command, "{}", "x"), Err(PluginError::BadOutput(_))), "{meta}");
        assert!(p.is_disabled());
        assert_eq!(p.request(Kind::Command, "{}", "x"), Err(PluginError::Disabled));
    }
}

#[test]
fn malformed_envelopes_and_runaway_code_disable_the_extension() {
    let cases = [
        // Status byte 7.
        "(i32.store8 (i32.const 0) (i32.const 0)) (return (i64.const 0))",
        // Infinite loop: stopped by fuel.
        "(loop $l (br $l))",
        // Output pointer outside memory.
        "(return (i64.or (i64.shl (i64.const 0x7fff0000) (i64.const 32)) (i64.const 16)))",
        // Output slice straddling past the end of linear memory.
        "(return (i64.or (i64.shl (i64.extend_i32_u (i32.sub (i32.mul (memory.size) (i32.const 65536)) (i32.const 10))) (i64.const 32)) (i64.const 100)))",
        // Larger than the command output limit.
        "(return (i64.const 0x7fffffff))",
        // Trap.
        "(unreachable)",
    ];
    let small = Limits { fuel: 2_000_000, ..Limits::default() };
    for extra in cases {
        let script = Script::new()
            .reply(KIND_COMMAND, Reply::ok(""))
            .extra(&format!("(if (i32.eq (local.get $kind) (i32.const 2)) (then {extra}))"));
        let services = Box::new(MemoryServices::default());
        let mut p = Plugin::load(&script.wasm(), small, Grants::read_write(), services, "t.ext", "Test").unwrap();
        assert!(command(&mut p, "x").is_err(), "{extra}");
        assert!(p.is_disabled(), "{extra}");
    }
}

#[test]
fn infinite_loop_cancels_cleanly_via_atomic_flag_and_enforces_wall_timeout() {
    let script = Script::new()
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#))
        .extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (loop $l (br $l))))");
    let wasm = script.wasm();

    // Mid-call cancellation: pre-armed cancel stops immediately; slot unloads without disabling.
    let slot = ExtensionSlot::new("t.cancel", Box::new(ScriptLoader(wasm.clone(), Arc::default())));
    let cancel = AtomicBool::new(true);
    let err = slot.call(|p| p.request_cancellable(Kind::Command, &abi::command_meta("cmd"), "x", &cancel));
    assert_eq!(err.unwrap_err(), PluginError::Cancelled);
    assert!(!slot.has_failure() && !slot.is_loaded());

    // Cancellation tripped partway through fuel slices by another thread also exits quickly without failing slot.
    let cancel_async = Arc::new(AtomicBool::new(false));
    let trigger = cancel_async.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(25));
        trigger.store(true, Ordering::Release);
    });
    let started = std::time::Instant::now();
    let err = slot.call(|p| p.request_cancellable(Kind::Command, &abi::command_meta("cmd"), "x", &cancel_async));
    assert_eq!(err.unwrap_err(), PluginError::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(!slot.has_failure());

    // Wall timeout disables the plugin / slot when fuel slices run past wall_timeout.
    let short_wall = Limits { wall_timeout: Some(std::time::Duration::from_millis(10)), ..Limits::default() };
    let mut p =
        Plugin::load(&wasm, short_wall, Grants::read_write(), Box::new(MemoryServices::default()), "t.wall", "W")
            .unwrap();
    let err = p.request(Kind::Command, &abi::command_meta("cmd"), "x").unwrap_err();
    assert_eq!(err, PluginError::TimedOut);
    assert!(p.is_disabled());
}

#[test]
fn capability_grants_enforce_document_read_and_replace() {
    let replace_script = Script::new()
        .reply(KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        .reply(KIND_FORMAT, Reply::upper(""))
        .reply(KIND_VALIDATE, Reply::ok(""));

    // No read capability cannot run document commands or formatters.
    let mut no_read = load(&replace_script, Grants::default(), Box::new(MemoryServices::default())).unwrap();
    assert!(matches!(no_read.request(Kind::Validate, "{}", "x"), Err(PluginError::BadOutput(_))));

    // Read-only grant can validate and emit messages, but cannot format or return replace.
    let mut read_only = load(&replace_script, Grants::read_only(), Box::new(MemoryServices::default())).unwrap();
    assert!(read_only.request(Kind::Validate, "{}", "x").is_ok());
    assert!(matches!(read_only.request(Kind::Format, "{}", "x"), Err(PluginError::BadOutput(_))));

    let mut cmd_read_only = load(&replace_script, Grants::read_only(), Box::new(MemoryServices::default())).unwrap();
    assert_eq!(
        cmd_read_only.request(Kind::Command, &abi::command_meta("cmd"), "x"),
        Err(PluginError::BadOutput("command returned replace without document:replace capability"))
    );
}

#[test]
fn oversized_input_is_refused_up_front_without_disabling() {
    let mut p = plugin(&Script::new().reply(KIND_VALIDATE, Reply::ok("")));
    let big = "x".repeat(Kind::Validate.limits().max_input);
    assert!(matches!(p.request(Kind::Validate, "{}", &big), Err(PluginError::InputTooLarge(_))));
    assert!(!p.is_disabled());
    assert!(p.request(Kind::Validate, "{}", "small").is_ok());
}

#[test]
fn abi_version_and_exports_are_checked_at_load() {
    let err = load(&Script::new().abi(2), Grants::read_write(), Box::new(MemoryServices::default())).err();
    assert_eq!(err, Some(PluginError::AbiVersion(2)));
    let v1_old = wat::parse_str(
        r#"(module (memory (export "memory") 1) (func (export "alloc") (param i32) (result i32) (i32.const 0)))"#,
    )
    .unwrap();
    let err =
        Plugin::load(&v1_old, Limits::default(), Grants::read_write(), Box::new(MemoryServices::default()), "a.b", "x");
    assert!(matches!(err, Err(PluginError::MissingExport(_))));
    let report = plugin_host::check_module(&Script::new().wasm(), Grants::read_write()).unwrap();
    assert!(report.imports.is_empty());
    assert!(plugin_host::check_module(&v1_old, Grants::read_write()).is_err());
}

/// Services whose state the test can see after the plugin took ownership of them.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<MemoryServices>>);
impl HostServices for Shared {
    fn log(&mut self, level: LogLevel, message: &str) {
        self.0.lock().unwrap().log(level, message);
    }
    fn storage(&mut self) -> Option<&mut KvStore> {
        None
    }
}
struct WithStore(Shared, KvStore, Arc<Mutex<Option<KvStore>>>);
impl HostServices for WithStore {
    fn log(&mut self, level: LogLevel, message: &str) {
        self.0.log(level, message);
    }
    fn storage(&mut self) -> Option<&mut KvStore> {
        *self.2.lock().unwrap() = Some(self.1.clone());
        Some(&mut self.1)
    }
}

const LOG: &str = r#"(import "drin" "log" (func $log (param i32 i32 i32)))"#;
const STORE: &str = r#"(import "drin" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))
(import "drin" "storage_get" (func $get (param i32 i32 i32 i32) (result i32)))"#;

#[test]
fn logs_reach_the_host_and_are_capped_per_call() {
    let shared = Shared::default();
    let script = Script::new()
        .import(LOG)
        .data(8192, b"hello\x07log")
        .reply(KIND_COMMAND, Reply::ok(""))
        .extra("(local.set $i (i32.const 0)) (block $d (loop $l (br_if $d (i32.ge_u (local.get $i) (i32.const 500)))
            (call $log (i32.const 1) (i32.const 8192) (i32.const 9)) (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $l)))
            (local.set $i (i32.const 0))");
    let mut p = load(&script, Grants::read_write(), Box::new(shared.clone())).unwrap();
    command(&mut p, "x").unwrap();
    command(&mut p, "x").unwrap();
    let log = &shared.0.lock().unwrap().log;
    assert_eq!(log.len(), 2 * plugin_host::imports::MAX_LOG_LINES_PER_CALL as usize, "capped per call, reset per call");
    assert_eq!(log[0], (LogLevel::Info, "hellolog".into()), "control characters are removed");
}

#[test]
fn storage_needs_the_grant_respects_quotas_and_caps_calls_per_invocation() {
    let script = Script::new()
        .import(STORE)
        .data(8192, b"keyvalue")
        .reply(KIND_COMMAND, Reply::ok(""))
        .extra("(drop (call $set (i32.const 8192) (i32.const 3) (i32.const 8195) (i32.const 5)))
            (if (i32.ne (call $get (i32.const 8192) (i32.const 3) (i32.const 9000) (i32.const 64)) (i32.const 5)) (then (unreachable)))");
    let none = load(&script, Grants::read_write(), Box::new(MemoryServices::default()));
    assert!(matches!(none, Err(PluginError::ForbiddenImport(_))));
    let seen = Arc::new(Mutex::new(None));
    let services = WithStore(Shared::default(), KvStore::default(), seen.clone());
    let mut p = load(&script, Grants { storage: true, ..Grants::read_write() }, Box::new(services)).unwrap();
    command(&mut p, "x").unwrap();
    assert_eq!(seen.lock().unwrap().as_ref().unwrap().get("key"), Some("value"));

    // Exceeding MAX_STORAGE_CALLS_PER_CALL traps immediately.
    let spam_calls = plugin_host::imports::MAX_STORAGE_CALLS_PER_CALL + 2;
    let spam = Script::new()
        .import(STORE)
        .data(8192, b"k")
        .reply(KIND_COMMAND, Reply::ok(""))
        .extra(&format!(
            "(if (i32.eq (local.get $kind) (i32.const 2)) (then (local.set $i (i32.const 0)) (block $d (loop $l (br_if $d (i32.ge_u (local.get $i) (i32.const {spam_calls}))) (drop (call $get (i32.const 8192) (i32.const 1) (i32.const 9000) (i32.const 8))) (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $l))) (local.set $i (i32.const 0))))"
        ));
    let seen2 = Arc::new(Mutex::new(None));
    let mut sp = load(
        &spam,
        Grants { storage: true, ..Grants::read_write() },
        Box::new(WithStore(Shared::default(), KvStore::default(), seen2)),
    )
    .unwrap();
    let err = command(&mut sp, "x").unwrap_err();
    assert!(matches!(err, PluginError::Trap(ref m) if m.contains("storage host-call quota exceeded")), "{err}");
}

fn spec(preview: bool) -> FormatSpec {
    FormatSpec {
        id: "fmt-t".into(),
        name: "Test".into(),
        extensions: vec!["tt".into()],
        format: true,
        minify: false,
        validate: true,
        preview,
    }
}

struct ScriptLoader(Vec<u8>, Arc<Mutex<u32>>);
impl Loader for ScriptLoader {
    fn load(&self) -> Result<Plugin, PluginError> {
        *self.1.lock().unwrap() += 1;
        Plugin::load(
            &self.0,
            Limits::default(),
            Grants::read_write(),
            Box::new(MemoryServices::default()),
            "t.ext",
            "Test",
        )
    }
}

fn format_of(script: &Script, preview: bool) -> (PluginFormat, Arc<Mutex<u32>>) {
    let loads = Arc::new(Mutex::new(0));
    let slot = ExtensionSlot::new("t.ext", Box::new(ScriptLoader(script.wasm(), loads.clone())));
    (PluginFormat::new(slot, spec(preview)), loads)
}

#[test]
fn formats_work_through_the_trait_and_load_lazily() {
    let script = Script::new()
        .reply(KIND_FORMAT, Reply::upper(""))
        .reply(
            KIND_VALIDATE,
            Reply::ok(r#"{"diagnostics":[{"severity":"warning","message":"w"},{"line":3,"col":2,"message":"bad"}]}"#),
        )
        .reply(KIND_PREVIEW, Reply::ok(r#"{"preview":"tree","tree":{"k":[1]}}"#));
    let (f, loads) = format_of(&script, true);
    assert_eq!(*loads.lock().unwrap(), 0, "nothing loads until first use");
    assert!(f.is_sandboxed() && f.is_available() && f.matches_extension("TT") && !f.can_minify());
    assert_eq!(f.format("abc").unwrap(), "ABC");
    let err = f.validate("x").unwrap_err();
    assert_eq!((err.message.as_str(), err.pos.unwrap().line, err.pos.unwrap().col), ("bad", 3, 2));
    assert_eq!(f.preview("x").unwrap(), Preview::Tree(serde_json::json!({"k":[1]})));
    assert_eq!(*loads.lock().unwrap(), 1);
    assert!(f.minify("x").is_err());
    assert_eq!(f.slot().status().calls, 3);
}

#[test]
fn a_malformed_preview_disables_the_format_and_revocation_makes_it_unavailable() {
    let script = Script::new().reply(KIND_PREVIEW, Reply::ok(r#"{"preview":"hologram"}"#));
    let (f, _) = format_of(&script, true);
    assert!(f.preview("x").is_err());
    assert!(f.slot().status().failure.is_some());
    assert!(f.format("x").unwrap_err().message.contains("disabled"));
    f.slot().reset();
    assert!(f.slot().status().failure.is_none());
    f.slot().revoke();
    assert!(!f.is_available());
    assert!(f.format("x").is_err());
}

#[test]
fn the_documented_minimal_example_works() {
    let wat = r#"(module
  (memory (export "memory") 1)
  (data (i32.const 0) "\00\00\00\00\23\00\00\00{\"action\":\"message\",\"message\":\"hi\"}")
  (func (export "rp_abi") (result i32) (i32.const 1))
  (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rp_call") (param i32 i32) (result i64)
    (i64.const 43)))"#;
    let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/extensions/abi.md")).unwrap();
    assert!(docs.contains("(i64.const 43)") && docs.contains(r#"\23\00\00\00{\"action\":\"message\""#));
    let mut p = Plugin::load(
        &wat::parse_str(wat).unwrap(),
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "a.b",
        "x",
    )
    .unwrap();
    assert_eq!(command(&mut p, "x").unwrap(), CommandOutcome::Message("hi".into()));
}

#[test]
fn invalid_rp_alloc_pointer_is_rejected_without_panic() {
    let wat = r#"(module
  (memory (export "memory") 1)
  (func (export "rp_abi") (result i32) (i32.const 1))
  (func (export "rp_alloc") (param i32) (result i32) (i32.const -1))
  (func (export "rp_call") (param i32 i32) (result i64) (i64.const 0)))"#;
    let mut p = Plugin::load(
        &wat::parse_str(wat).unwrap(),
        Limits::default(),
        Grants::read_write(),
        Box::new(MemoryServices::default()),
        "a.ptr",
        "Ptr",
    )
    .unwrap();
    assert_eq!(
        p.request(Kind::Command, "{}", "x"),
        Err(PluginError::BadOutput("rp_alloc returned an invalid pointer"))
    );
    assert!(p.is_disabled());
}
