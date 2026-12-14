//! ABI v1 Kinds 11-14 (`Decode`, `Encode`, `ViewRender`, `ViewAction`), host import & budget boundaries,
//! malformed `.dpx` / `drin.locale-font` edges, and fuzz-target regression seeds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

#[path = "../src/testkit.rs"]
#[allow(dead_code)]
mod testkit;

use plugin_host::{
    abi::{
        self, BinaryResponse, CommandOutcome, DocumentMeta, Kind, Response, StatusResponse, StatusTone, ViewItem,
        ViewKv, ViewModel, ViewNode, MAX_CODEC_TITLE_BYTES, MAX_CODEC_WARNING_BYTES, MAX_VIEW_DEPTH, MAX_VIEW_ITEMS,
        MAX_VIEW_MARKDOWN_BYTES,
    },
    imports::{MAX_LOG_BYTES_PER_CALL, MAX_LOG_LINE},
    package::{
        self, PackageError, LOCALE_FONT_SECTION, MANIFEST_SECTION, MAX_LOCALE_FONT_BYTES, MAX_PACKAGE_BYTES,
        MAX_SECTION_NAME, SIGNATURE_SECTION,
    },
    slot::forbid_calls_on_this_thread,
    ExtensionSlot, Grants, HostServices, KvStore, Limits, Loader, LogLevel, MemoryServices, Plugin, PluginError,
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use testkit::{Reply, Script, KIND_COMMAND, KIND_DECODE, KIND_ENCODE, KIND_STATUS, KIND_VIEW_ACTION, KIND_VIEW_RENDER};

struct ScriptLoader {
    wasm: Vec<u8>,
    limits: Limits,
    grants: Grants,
    loads: Arc<AtomicUsize>,
}

impl ScriptLoader {
    fn new(wasm: Vec<u8>, limits: Limits, grants: Grants) -> (Self, Arc<AtomicUsize>) {
        let loads = Arc::new(AtomicUsize::new(0));
        (Self { wasm, limits, grants, loads: loads.clone() }, loads)
    }
}

impl Loader for ScriptLoader {
    fn load(&self) -> Result<Plugin, PluginError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Plugin::load(&self.wasm, self.limits, self.grants, Box::new(MemoryServices::default()), "t.edge", "Edge")
    }
}

#[derive(Clone, Default)]
struct SharedLog(Arc<Mutex<Vec<(LogLevel, String)>>>);

impl HostServices for SharedLog {
    fn log(&mut self, level: LogLevel, message: &str) {
        self.0.lock().unwrap().push((level, message.to_owned()));
    }
    fn storage(&mut self) -> Option<&mut KvStore> {
        None
    }
}

struct SharedKv {
    kv: KvStore,
    snapshot: Arc<Mutex<Option<KvStore>>>,
}

impl HostServices for SharedKv {
    fn log(&mut self, _level: LogLevel, _message: &str) {}
    fn storage(&mut self) -> Option<&mut KvStore> {
        Some(&mut self.kv)
    }
    fn end_call(&mut self) {
        *self.snapshot.lock().unwrap() = Some(self.kv.clone());
    }
}

fn resp(ok: bool, meta: Value, payload: &str) -> Response {
    let Value::Object(meta) = meta else { panic!("meta must be object") };
    Response { ok, meta, payload: payload.into() }
}

// ---------------------------------------------------------------------------
// 1. ABI v1 Kinds 11-14 (Decode, Encode, ViewRender, ViewAction) via Plugin & ExtensionSlot
// ---------------------------------------------------------------------------

#[test]
fn kind_decode_accepts_utf8_markdown_and_rejects_non_utf8_output() {
    let script = Script::new().reply(
        KIND_DECODE,
        Reply::text(
            r#"{"lossy":true,"warnings":["image skipped"],"title":"Quarterly Report"}"#,
            "# Quarterly Report\n\nBody text.\n",
        ),
    );
    let wasm = script.wasm();

    // Through Plugin directly (only document:read is needed for Decode).
    let mut plugin = Plugin::load(
        &wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "c.dec",
        "Dec",
    )
    .unwrap();
    let raw_bytes = [0x50u8, 0x4B, 0x03, 0x04, 0xFF, 0x00, 0xFE];
    let r = plugin.request_decode(&abi::codec_meta("docx", Some("q.docx")), &raw_bytes, None).unwrap();
    let decoded = abi::decode_codec_decode(abi::reported(r).unwrap().unwrap()).unwrap();
    assert_eq!(decoded.text, "# Quarterly Report\n\nBody text.\n");
    assert!(decoded.lossy);
    assert_eq!(decoded.warnings, vec!["image skipped"]);
    assert_eq!(decoded.title.as_deref(), Some("Quarterly Report"));

    // Through ExtensionSlot.
    let (loader, loads) = ScriptLoader::new(wasm, Limits::default(), Grants::read_only());
    let slot = ExtensionSlot::new("c.dec", Box::new(loader));
    let outcome = slot
        .call(|p| {
            let r = p.request_decode(&abi::codec_meta("docx", None), &raw_bytes, None)?;
            abi::decode_codec_decode(abi::reported(r)?.unwrap())
        })
        .unwrap();
    assert_eq!(outcome.text, "# Quarterly Report\n\nBody text.\n");
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    // Non-UTF-8 response payload from Decode must fail with BadOutput and disable both Plugin and Slot.
    let bad_wasm = Script::new().reply(KIND_DECODE, Reply::bytes(r#"{"lossy":false}"#, [0xFF, 0xFE, 0x80])).wasm();
    let mut bad_p = Plugin::load(
        &bad_wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "c.bad",
        "Bad",
    )
    .unwrap();
    assert_eq!(
        bad_p.request_decode(&abi::codec_meta("docx", None), b"in", None),
        Err(PluginError::BadOutput("output is not UTF-8"))
    );
    assert!(bad_p.is_disabled());

    let (bad_loader, _) = ScriptLoader::new(bad_wasm, Limits::default(), Grants::read_only());
    let bad_slot = ExtensionSlot::new("c.bad", Box::new(bad_loader));
    assert_eq!(
        bad_slot.call(|p| p.request_decode(&abi::codec_meta("docx", None), b"in", None)),
        Err(PluginError::BadOutput("output is not UTF-8"))
    );
    assert!(bad_slot.has_failure());
}

#[test]
fn kind_encode_returns_arbitrary_binary_and_enforces_replace_grant() {
    let binary_blob = vec![0x00, 0xFF, 0xFE, 0x80, 0x50, 0x4B, 0x03, 0x04, 0xC0, 0xAF];
    let wasm = Script::new().reply(KIND_ENCODE, Reply::bytes("{}", binary_blob.clone())).wasm();

    // Without document:replace -> refused.
    let mut ro = Plugin::load(
        &wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "c.enc",
        "Enc",
    )
    .unwrap();
    assert_eq!(
        ro.request_encode(&abi::codec_meta("docx", Some("out.docx")), "# Hello", None),
        Err(PluginError::BadOutput("extension lacks document:replace capability"))
    );
    assert!(ro.is_disabled());

    // With document:replace -> arbitrary non-UTF-8 binary passes cleanly through Plugin & ExtensionSlot.
    let mut rw = Plugin::load(
        &wasm,
        Limits::default(),
        Grants::read_write(),
        Box::new(MemoryServices::default()),
        "c.enc",
        "Enc",
    )
    .unwrap();
    let bin_resp = rw.request_encode(&abi::codec_meta("docx", Some("out.docx")), "# Hello", None).unwrap();
    let ok = abi::reported_binary(bin_resp).unwrap().unwrap();
    assert_eq!(ok.payload, binary_blob);
    assert!(!rw.is_disabled());

    let (loader, _) = ScriptLoader::new(wasm, Limits::default(), Grants::read_write());
    let slot = ExtensionSlot::new("c.enc", Box::new(loader));
    let out = slot
        .call(|p| {
            let r = p.request_encode(&abi::codec_meta("docx", None), "# Hello", None)?;
            Ok(abi::reported_binary(r)?.unwrap().payload)
        })
        .unwrap();
    assert_eq!(out, binary_blob);

    // Reported error (status 1) from Encode does not disable plugin.
    let err_wasm = Script::new().reply(KIND_ENCODE, Reply::error(r#"{"message":"read-only workbook"}"#)).wasm();
    let mut err_p = Plugin::load(
        &err_wasm,
        Limits::default(),
        Grants::read_write(),
        Box::new(MemoryServices::default()),
        "c.enc-err",
        "EncErr",
    )
    .unwrap();
    let r = err_p.request_encode(&abi::codec_meta("xlsx", None), "a", None).unwrap();
    let rep = abi::reported_binary(r).unwrap().unwrap_err();
    assert_eq!(rep.message, "read-only workbook");
    assert!(!err_p.is_disabled());
}

#[test]
fn kind_view_render_and_view_action_end_to_end_through_plugin_and_slot() {
    let cases = [
        (
            Reply::ok(
                r#"{"view":"tree","nodes":[{"id":"r","label":"Root","detail":"d","action":"go","children":[{"id":"c","label":"Leaf"}]}]}"#,
            ),
            ViewModel::Tree(vec![ViewNode {
                id: "r".into(),
                label: "Root".into(),
                detail: Some("d".into()),
                action: Some("go".into()),
                children: vec![ViewNode {
                    id: "c".into(),
                    label: "Leaf".into(),
                    detail: None,
                    action: None,
                    children: vec![],
                }],
            }]),
        ),
        (
            Reply::ok(
                r#"{"view":"list","items":[{"id":"i1","label":"Item","detail":"L1","badge":"[x]","action":"toggle"}]}"#,
            ),
            ViewModel::List(vec![ViewItem {
                id: "i1".into(),
                label: "Item".into(),
                detail: Some("L1".into()),
                badge: Some("[x]".into()),
                action: Some("toggle".into()),
            }]),
        ),
        (
            Reply::ok(r#"{"view":"key-value","entries":[{"key":"Count","value":"7","action":"copy"}]}"#),
            ViewModel::KeyValue(vec![ViewKv { key: "Count".into(), value: "7".into(), action: Some("copy".into()) }]),
        ),
        (Reply::text(r#"{"view":"markdown"}"#, "# Heading\n\nBody"), ViewModel::Markdown("# Heading\n\nBody".into())),
        (Reply::ok(r#"{"view":"empty","message":"No tasks"}"#), ViewModel::Empty("No tasks".into())),
    ];

    let doc = DocumentMeta { filename: Some("notes.todo".into()), caret_line: Some(2), ..DocumentMeta::default() };
    for (reply, expected) in cases {
        let wasm = Script::new().reply(KIND_VIEW_RENDER, reply).wasm();
        let (loader, _) = ScriptLoader::new(wasm, Limits::default(), Grants::read_only());
        let slot = ExtensionSlot::new("v.test", Box::new(loader));
        let model = slot
            .call(|p| {
                let r = p.request_view_render(&abi::view_render_meta("board", Some(&doc)), "[ ] task", None)?;
                abi::decode_view_model(abi::reported(r)?.unwrap())
            })
            .unwrap();
        assert_eq!(model, expected);
    }

    // ViewRender cap violation inside ExtensionSlot disables the slot.
    let bad_view_wasm = Script::new().reply(KIND_VIEW_RENDER, Reply::ok(r#"{"view":"canvas"}"#)).wasm();
    let (bad_loader, _) = ScriptLoader::new(bad_view_wasm, Limits::default(), Grants::read_only());
    let bad_slot = ExtensionSlot::new("v.bad", Box::new(bad_loader));
    let err = bad_slot
        .call(|p| {
            let r = p.request_view_render(&abi::view_render_meta("board", None), "", None)?;
            abi::decode_view_model(abi::reported(r)?.unwrap())
        })
        .unwrap_err();
    assert!(matches!(err, PluginError::BadOutput(_)));
    assert!(bad_slot.has_failure());

    // ViewAction returning replace requires document:replace; message & none succeed read-only.
    let replace_wasm = Script::new().reply(KIND_VIEW_ACTION, Reply::upper(r#"{"action":"replace"}"#)).wasm();
    let (ro_loader, _) = ScriptLoader::new(replace_wasm.clone(), Limits::default(), Grants::read_only());
    let ro_slot = ExtensionSlot::new("v.act.ro", Box::new(ro_loader));
    let ro_err = ro_slot
        .call(|p| p.request_view_action(&abi::view_action_meta("board", "toggle", Some("i1"), None), "abc", None))
        .unwrap_err();
    assert_eq!(ro_err, PluginError::BadOutput("command returned replace without document:replace capability"));
    assert!(ro_slot.has_failure());

    let (rw_loader, _) = ScriptLoader::new(replace_wasm, Limits::default(), Grants::read_write());
    let rw_slot = ExtensionSlot::new("v.act.rw", Box::new(rw_loader));
    let outcome = rw_slot
        .call(|p| {
            let r = p.request_view_action(&abi::view_action_meta("board", "toggle", Some("i1"), None), "abc", None)?;
            abi::decode_command(abi::reported(r)?.unwrap())
        })
        .unwrap();
    assert_eq!(outcome, CommandOutcome::Replace("ABC".into()));

    let msg_wasm = Script::new().reply(KIND_VIEW_ACTION, Reply::ok(r#"{"action":"message","message":"done"}"#)).wasm();
    let mut msg_p = Plugin::load(
        &msg_wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "v.msg",
        "Msg",
    )
    .unwrap();
    let r = msg_p.request_view_action(&abi::view_action_meta("board", "ping", None, None), "", None).unwrap();
    assert_eq!(abi::decode_command(r).unwrap(), CommandOutcome::Message("done".into()));
}

// ---------------------------------------------------------------------------
// 2. Host import & output budget boundaries
// ---------------------------------------------------------------------------

#[test]
fn storage_remove_requires_grant_and_deletes_key_from_kvstore() {
    let imports = r#"
        (import "drin" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))
        (import "drin" "storage_get" (func $get (param i32 i32 i32 i32) (result i32)))
        (import "drin" "storage_remove" (func $rem (param i32 i32) (result i32)))
    "#;
    let script = Script::new()
        .import(imports)
        .data(8192, b"k1v1k2v2missing")
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#))
        .extra(
            r#"(if (i32.eq (local.get $kind) (i32.const 2)) (then
                ;; set k1=v1, k2=v2
                (if (i32.ne (call $set (i32.const 8192) (i32.const 2) (i32.const 8194) (i32.const 2)) (i32.const 0)) (then (unreachable)))
                (if (i32.ne (call $set (i32.const 8196) (i32.const 2) (i32.const 8198) (i32.const 2)) (i32.const 0)) (then (unreachable)))
                ;; remove k1 -> returns 0; subsequent get returns -1
                (if (i32.ne (call $rem (i32.const 8192) (i32.const 2)) (i32.const 0)) (then (unreachable)))
                (if (i32.ne (call $get (i32.const 8192) (i32.const 2) (i32.const 9000) (i32.const 16)) (i32.const -1)) (then (unreachable)))
                ;; removing non-existent key also returns 0
                (if (i32.ne (call $rem (i32.const 8200) (i32.const 7)) (i32.const 0)) (then (unreachable)))
            ))"#,
        );
    let wasm = script.wasm();

    // Denied without storage grant.
    let denied =
        Plugin::load(&wasm, Limits::default(), Grants::read_write(), Box::new(MemoryServices::default()), "s.no", "No");
    assert!(matches!(denied, Err(PluginError::ForbiddenImport(ref m)) if m.contains("storage")));

    // Granted with storage: k1 is removed, k2 remains.
    let snapshot = Arc::new(Mutex::new(None));
    let services = SharedKv { kv: KvStore::default(), snapshot: snapshot.clone() };
    let mut p = Plugin::load(
        &wasm,
        Limits::default(),
        Grants { storage: true, ..Grants::read_write() },
        Box::new(services),
        "s.ok",
        "Ok",
    )
    .unwrap();
    p.request(Kind::Command, &abi::command_meta("cmd"), "").unwrap();
    let kv = snapshot.lock().unwrap().clone().unwrap();
    assert_eq!(kv.get("k1"), None);
    assert_eq!(kv.get("k2"), Some("v2"));
}

#[test]
fn log_enforces_line_truncation_and_per_call_byte_budget() {
    let shared = SharedLog::default();
    let msg = vec![b'A'; 2048];
    let script = Script::new()
        .import(r#"(import "drin" "log" (func $log (param i32 i32 i32)))"#)
        .data(8192, &msg)
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#))
        .extra(
            // Log 16 times * 2048 bytes = 32 KiB; budget is MAX_LOG_BYTES_PER_CALL (16 KiB) = 8 calls.
            r#"(if (i32.eq (local.get $kind) (i32.const 2)) (then
                (local.set $i (i32.const 0))
                (block $done (loop $l
                    (br_if $done (i32.ge_u (local.get $i) (i32.const 16)))
                    (call $log (i32.const 2) (i32.const 8192) (i32.const 2048))
                    (local.set $i (i32.add (local.get $i) (i32.const 1)))
                    (br $l)
                ))
                (local.set $i (i32.const 0))
            ))"#,
        );
    let mut p =
        Plugin::load(&script.wasm(), Limits::default(), Grants::read_only(), Box::new(shared.clone()), "l.cap", "Log")
            .unwrap();
    p.request(Kind::Command, &abi::command_meta("cmd"), "").unwrap();
    let lines = shared.0.lock().unwrap();
    assert_eq!(lines.len(), MAX_LOG_BYTES_PER_CALL / 2048);
    assert!(lines.iter().all(|(lvl, text)| *lvl == LogLevel::Warn && text.len() == MAX_LOG_LINE));
    drop(lines);

    // Single log argument > MAX_LOG_BYTES_PER_CALL traps cleanly.
    let over = MAX_LOG_BYTES_PER_CALL + 1;
    let trap_script = Script::new()
        .import(r#"(import "drin" "log" (func $log (param i32 i32 i32)))"#)
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#))
        .extra(&format!(
            "(if (i32.eq (local.get $kind) (i32.const 2)) (then (call $log (i32.const 1) (i32.const 8192) (i32.const {over}))))"
        ));
    let mut tp = Plugin::load(
        &trap_script.wasm(),
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "l.trap",
        "LogTrap",
    )
    .unwrap();
    let err = tp.request(Kind::Command, &abi::command_meta("cmd"), "").unwrap_err();
    assert!(matches!(err, PluginError::Trap(ref m) if m.contains("too large")), "{err}");
    assert!(tp.is_disabled());
}

#[test]
fn non_utf8_command_output_is_rejected_and_disables() {
    let wasm = Script::new().reply(KIND_COMMAND, Reply::bytes(r#"{"action":"replace"}"#, [0xC3, 0x28])).wasm();
    let mut p =
        Plugin::load(&wasm, Limits::default(), Grants::read_write(), Box::new(MemoryServices::default()), "u.bad", "U")
            .unwrap();
    assert_eq!(
        p.request(Kind::Command, &abi::command_meta("cmd"), "ok"),
        Err(PluginError::BadOutput("output is not UTF-8"))
    );
    assert!(p.is_disabled());
}

#[test]
fn exact_max_output_and_max_meta_boundaries_are_enforced() {
    // 1. Exact Limits.max_output boundary: header (8) + meta (2 = "{}") + payload.
    let cap = 64usize;
    let exact_payload = "a".repeat(cap - abi::HEADER - 2);
    let over_payload = "a".repeat(cap - abi::HEADER - 2 + 1);
    let limits = Limits { max_output: cap, ..Limits::default() };

    let ok_wasm = Script::new().reply(KIND_COMMAND, Reply::text("{}", &exact_payload)).wasm();
    let mut ok_p =
        Plugin::load(&ok_wasm, limits, Grants::read_only(), Box::new(MemoryServices::default()), "b.ok", "Ok").unwrap();
    let r = ok_p.request(Kind::Command, &abi::command_meta("cmd"), "").unwrap();
    assert_eq!(r.payload.len(), exact_payload.len());

    let over_wasm = Script::new().reply(KIND_COMMAND, Reply::text("{}", &over_payload)).wasm();
    let mut over_p =
        Plugin::load(&over_wasm, limits, Grants::read_only(), Box::new(MemoryServices::default()), "b.over", "Over")
            .unwrap();
    assert_eq!(
        over_p.request(Kind::Command, &abi::command_meta("cmd"), ""),
        Err(PluginError::BadOutput("output larger than the limit"))
    );
    assert!(over_p.is_disabled());

    // 2. Exact Kind::Status max_meta_bytes (1024) boundary using a custom WAT module so out_len can exceed 1024
    //    when testing meta = 1025 on Kind::Command (max_meta_bytes = 4096, max_output = 8 MB).
    let cmd_meta_cap = Kind::Command.limits().max_meta_bytes; // 4096
    let make_meta = |total_len: usize| {
        let prefix = r#"{"action":"none","p":""#;
        let suffix = r#""}"#;
        let pad = total_len - prefix.len() - suffix.len();
        format!("{prefix}{}{suffix}", "x".repeat(pad))
    };
    let exact_meta = make_meta(cmd_meta_cap);
    assert_eq!(exact_meta.len(), cmd_meta_cap);
    let over_meta = make_meta(cmd_meta_cap + 1);
    assert_eq!(over_meta.len(), cmd_meta_cap + 1);

    let ok_meta_wasm = Script::new().reply(KIND_COMMAND, Reply::ok(&exact_meta)).wasm();
    let mut ok_mp = Plugin::load(
        &ok_meta_wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "m.ok",
        "MOk",
    )
    .unwrap();
    assert!(ok_mp.request(Kind::Command, &abi::command_meta("cmd"), "").is_ok());

    let over_meta_wasm = Script::new().reply(KIND_COMMAND, Reply::ok(&over_meta)).wasm();
    let mut over_mp = Plugin::load(
        &over_meta_wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "m.over",
        "MOver",
    )
    .unwrap();
    assert_eq!(
        over_mp.request(Kind::Command, &abi::command_meta("cmd"), ""),
        Err(PluginError::BadOutput("response meta exceeds size limit"))
    );
    assert!(over_mp.is_disabled());

    // Also verify Kind::Status exact max_output (1024) boundary.
    let status_cap = Kind::Status.limits().max_output;
    let st_prefix = r#"{"text":"ok","p":""#;
    let st_suffix = r#""}"#;
    let st_pad = status_cap - abi::HEADER - st_prefix.len() - st_suffix.len();
    let status_exact = format!("{st_prefix}{}{st_suffix}", "z".repeat(st_pad));
    assert_eq!(abi::HEADER + status_exact.len(), status_cap);
    let st_ok_wasm = Script::new().reply(KIND_STATUS, Reply::ok(&status_exact)).wasm();
    let mut st_ok = Plugin::load(
        &st_ok_wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "st.ok",
        "StOk",
    )
    .unwrap();
    assert!(st_ok.request(Kind::Status, &abi::provider_meta("s"), "").is_ok());

    let status_over = format!("{st_prefix}{}{st_suffix}", "z".repeat(st_pad + 1));
    assert_eq!(abi::HEADER + status_over.len(), status_cap + 1);
    let st_over_wasm = Script::new().reply(KIND_STATUS, Reply::ok(&status_over)).wasm();
    let mut st_over = Plugin::load(
        &st_over_wasm,
        Limits::default(),
        Grants::read_only(),
        Box::new(MemoryServices::default()),
        "st.over",
        "StOver",
    )
    .unwrap();
    assert_eq!(
        st_over.request(Kind::Status, &abi::provider_meta("s"), ""),
        Err(PluginError::BadOutput("output larger than the limit"))
    );
}

#[test]
fn request_chunks_rejects_under_and_over_length_mismatch() {
    let wasm = Script::new().reply(KIND_COMMAND, Reply::echo(r#"{"action":"replace"}"#)).wasm();

    let mut p_short =
        Plugin::load(&wasm, Limits::default(), Grants::read_write(), Box::new(MemoryServices::default()), "c.s", "S")
            .unwrap();
    assert_eq!(
        p_short.request_chunks(Kind::Command, &abi::command_meta("cmd"), 10, ["abc", "de"], None),
        Err(PluginError::BadOutput("streamed payload length mismatch"))
    );
    assert!(p_short.is_disabled());

    let mut p_long =
        Plugin::load(&wasm, Limits::default(), Grants::read_write(), Box::new(MemoryServices::default()), "c.l", "L")
            .unwrap();
    assert_eq!(
        p_long.request_chunks(Kind::Command, &abi::command_meta("cmd"), 3, ["ab", "cdef"], None),
        Err(PluginError::BadOutput("streamed payload length mismatch"))
    );
    assert!(p_long.is_disabled());
}

#[test]
fn slot_wall_timeout_unloads_without_disabling_and_recovers_on_next_call() {
    // Loops infinitely when payload starts with 'L', returns normally otherwise.
    let script = Script::new().reply(KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"recovered"}"#)).extra(
        r#"(if (i32.and (i32.eq (local.get $kind) (i32.const 2))
                            (i32.and (i32.gt_u (local.get $plen) (i32.const 0))
                                     (i32.eq (i32.load8_u (local.get $pptr)) (i32.const 76))))
                (then (loop $l (br $l))))"#,
    );
    let limits = Limits { wall_timeout: Some(Duration::from_millis(15)), ..Limits::default() };
    let (loader, loads) = ScriptLoader::new(script.wasm(), limits, Grants::read_only());
    let slot = ExtensionSlot::new("t.wall.slot", Box::new(loader));

    let err = slot.call(|p| p.request(Kind::Command, &abi::command_meta("cmd"), "LOOP")).unwrap_err();
    assert_eq!(err, PluginError::TimedOut);
    assert!(!slot.is_loaded(), "timed-out slot must unload");
    assert!(!slot.has_failure(), "wall timeout must not permanently disable the slot");
    assert!(slot.status().failure.is_none());
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    // Next call reloads a fresh instance and succeeds.
    let r = slot.call(|p| p.request(Kind::Command, &abi::command_meta("cmd"), "ok")).unwrap();
    assert_eq!(abi::decode_command(r).unwrap(), CommandOutcome::Message("recovered".into()));
    assert!(slot.is_loaded());
    assert_eq!(loads.load(Ordering::SeqCst), 2);
}

#[test]
fn declared_initial_memory_over_limit_is_rejected_at_load() {
    let wat = r#"(module
        (memory (export "memory") 8)
        (func (export "rp_abi") (result i32) (i32.const 1))
        (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
        (func (export "rp_call") (param i32 i32) (result i64) (i64.const 0))
    )"#;
    let wasm = wat::parse_str(wat).unwrap();
    let tight = Limits { memory_bytes: 4 * 65536, ..Limits::default() };
    let err = Plugin::load(&wasm, tight, Grants::read_only(), Box::new(MemoryServices::default()), "m.big", "Big");
    assert!(matches!(err, Err(PluginError::Trap(_))), "expected memory limit failure, got: {:?}", err.err());
}

#[test]
fn ui_thread_refuses_slot_calls_without_loading_wasm() {
    let wasm = Script::new().reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#)).wasm();
    let (loader, loads) = ScriptLoader::new(wasm, Limits::default(), Grants::read_only());
    let slot = ExtensionSlot::new("t.ui", Box::new(loader));
    let slot_bg = slot.clone();
    let loads_bg = loads.clone();

    std::thread::spawn(move || {
        forbid_calls_on_this_thread();
        assert_eq!(
            slot_bg.call(|p| p.request(Kind::Command, &abi::command_meta("cmd"), "")),
            Err(PluginError::RefusedOnUiThread)
        );
        assert_eq!(
            slot_bg.call_untracked(|p| p.request(Kind::Command, &abi::command_meta("cmd"), "")),
            Err(PluginError::RefusedOnUiThread)
        );
        assert_eq!(loads_bg.load(Ordering::SeqCst), 0, "loader must never run on UI thread");
        assert!(!slot_bg.is_loaded());
        assert!(!slot_bg.has_failure());
    })
    .join()
    .unwrap();
}

// ---------------------------------------------------------------------------
// 3. Malformed .dpx package & drin.locale-font tests
// ---------------------------------------------------------------------------

#[test]
fn locale_font_section_bounds_duplicates_signing_and_display() {
    // Empty locale-font payload rejected by both build_with_font and parse.
    assert_eq!(package::build_with_font(&package::EMPTY_MODULE, b"{}", Some(b"")), Err(PackageError::BadLocaleFont));
    let mut raw_empty = package::build(&package::EMPTY_MODULE, b"{}").unwrap();
    raw_empty.extend_from_slice(&package::custom_section(LOCALE_FONT_SECTION, b""));
    assert_eq!(package::parse(&raw_empty), Err(PackageError::BadLocaleFont));

    // > MAX_LOCALE_FONT_BYTES rejected by both build_with_font and parse.
    let too_big_font = vec![0x42u8; MAX_LOCALE_FONT_BYTES + 1];
    assert_eq!(
        package::build_with_font(&package::EMPTY_MODULE, b"{}", Some(&too_big_font)),
        Err(PackageError::BadLocaleFont)
    );
    let mut raw_big = package::build(&package::EMPTY_MODULE, b"{}").unwrap();
    raw_big.extend_from_slice(&package::custom_section(LOCALE_FONT_SECTION, &too_big_font));
    assert_eq!(package::parse(&raw_big), Err(PackageError::BadLocaleFont));

    // Duplicate drin.locale-font section rejected.
    let mut dup_font = package::build_with_font(&package::EMPTY_MODULE, b"{}", Some(b"OTTO")).unwrap();
    dup_font.extend_from_slice(&package::custom_section(LOCALE_FONT_SECTION, b"OTTO"));
    assert_eq!(package::parse(&dup_font), Err(PackageError::BadLocaleFont));

    // build_with_font exceeding MAX_PACKAGE_BYTES returns TooLarge.
    let mut large_mod = package::EMPTY_MODULE.to_vec();
    large_mod.extend_from_slice(&package::custom_section("pad", &vec![0u8; MAX_PACKAGE_BYTES - 1024]));
    let font_pushes_over = vec![1u8; 4096];
    assert!(matches!(
        package::build_with_font(&large_mod, b"{}", Some(&font_pushes_over)),
        Err(PackageError::TooLarge(n)) if n > MAX_PACKAGE_BYTES
    ));

    // unsigned_part / append_signature round-trip preserves locale_font.
    let font_bytes = b"OTTOfake-font-payload";
    let unsigned = package::build_with_font(&package::EMPTY_MODULE, br#"{"id":"a.b"}"#, Some(font_bytes)).unwrap();
    let signed = package::append_signature(&unsigned, &[3u8; 32], &[5u8; 64]);
    let parsed = package::parse(&signed).unwrap();
    assert_eq!(parsed.locale_font, Some(&font_bytes[..]));
    assert_eq!(parsed.signature.as_ref().unwrap().signed, unsigned.as_slice());
    assert_eq!(package::unsigned_part(&signed).unwrap(), unsigned.as_slice());

    // PackageError::BadLocaleFont Display is non-empty and clear.
    let msg = PackageError::BadLocaleFont.to_string();
    assert!(msg.contains("locale font"), "{msg}");
}

#[test]
fn malformed_dpx_sections_names_signatures_and_overflowing_leb128() {
    // Custom section name > MAX_SECTION_NAME (256 B) -> BadName.
    let long_name = "a".repeat(MAX_SECTION_NAME + 1);
    let mut bad_name_pkg = package::EMPTY_MODULE.to_vec();
    bad_name_pkg.extend_from_slice(&package::custom_section(&long_name, b"x"));
    assert_eq!(package::walk(&bad_name_pkg), Err(PackageError::BadName));

    // Exact MAX_SECTION_NAME (256 B) succeeds.
    let max_name = "a".repeat(MAX_SECTION_NAME);
    let mut ok_name_pkg = package::EMPTY_MODULE.to_vec();
    ok_name_pkg.extend_from_slice(&package::custom_section(&max_name, b"x"));
    assert_eq!(package::walk(&ok_name_pkg).unwrap().len(), 1);

    // Oversized manifest containing invalid UTF-8 -> ManifestTooLarge.
    let mut big_bad_utf8 = package::EMPTY_MODULE.to_vec();
    big_bad_utf8
        .extend_from_slice(&package::custom_section(MANIFEST_SECTION, &vec![0xFFu8; package::MAX_MANIFEST_BYTES + 1]));
    assert_eq!(package::parse(&big_bad_utf8), Err(PackageError::ManifestTooLarge));

    // Trailing garbage bytes after drin.signature -> Malformed; trailing section -> SignatureNotLast.
    let unsigned = package::build(&package::EMPTY_MODULE, b"{}").unwrap();
    let signed = package::append_signature(&unsigned, &[1u8; 32], &[2u8; 64]);
    let mut trailing_garbage = signed.clone();
    trailing_garbage.push(0x99);
    assert_eq!(package::parse(&trailing_garbage), Err(PackageError::Malformed));

    // Duplicate drin.signature -> SignatureNotLast (the first signature is no longer last).
    let mut dup_sig = signed.clone();
    dup_sig.extend_from_slice(&package::custom_section(SIGNATURE_SECTION, &[0u8; 96]));
    assert_eq!(package::parse(&dup_sig), Err(PackageError::SignatureNotLast));

    // Valid WASM header + 0-length custom section -> Malformed (missing name_len LEB128).
    let mut zero_custom = package::EMPTY_MODULE.to_vec();
    zero_custom.extend_from_slice(&[0, 0]);
    assert_eq!(package::walk(&zero_custom), Err(PackageError::Malformed));
    // Also 0-length custom section followed by another valid custom section -> Malformed.
    zero_custom.extend_from_slice(&package::custom_section(MANIFEST_SECTION, b"{}"));
    assert_eq!(package::walk(&zero_custom), Err(PackageError::Malformed));

    // Overflowing name_len LEB128 inside custom section (> u32::MAX) -> Malformed.
    let mut overflow_name_len = package::EMPTY_MODULE.to_vec();
    // id=0, section_size=6, name_len = 5-byte LEB with high nibble set (0x7F in 5th byte)
    overflow_name_len.extend_from_slice(&[0, 6, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F, 0x00]);
    assert_eq!(package::walk(&overflow_name_len), Err(PackageError::Malformed));
}

// ---------------------------------------------------------------------------
// 4. Fuzz regression seeds (from fuzz/fuzz_targets/answers.rs & package.rs)
// ---------------------------------------------------------------------------

#[test]
fn fuzz_regression_view_model_depth_and_multi_branch_item_caps() {
    // Exact MAX_VIEW_DEPTH (depth 1..=16) succeeds; MAX_VIEW_DEPTH + 1 fails.
    let mut at_limit = json!({"id": "leaf", "label": "Leaf"});
    for i in 1..MAX_VIEW_DEPTH {
        at_limit = json!({"id": format!("n{i}"), "label": "N", "children": [at_limit]});
    }
    let ok = abi::decode_view_model(resp(true, json!({"view": "tree", "nodes": [at_limit.clone()]}), "")).unwrap();
    assert!(matches!(ok, ViewModel::Tree(_)));

    let over_limit = json!({"id": "too-deep", "label": "Deep", "children": [at_limit]});
    assert!(abi::decode_view_model(resp(true, json!({"view": "tree", "nodes": [over_limit]}), "")).is_err());

    // Exact MAX_VIEW_ITEMS spread across 4 branches (4 parents + 499 children each = 2000) succeeds; +1 fails.
    let make_branches = |extra_leaf: bool| {
        let mut roots = Vec::new();
        for b in 0..4usize {
            let child_count = (MAX_VIEW_ITEMS / 4) - 1 + usize::from(extra_leaf && b == 3);
            let kids: Vec<Value> =
                (0..child_count).map(|c| json!({"id": format!("b{b}c{c}"), "label": "leaf"})).collect();
            roots.push(json!({"id": format!("b{b}"), "label": "branch", "children": kids}));
        }
        json!({"view": "tree", "nodes": roots})
    };
    assert!(abi::decode_view_model(resp(true, make_branches(false), "")).is_ok());
    assert!(abi::decode_view_model(resp(true, make_branches(true), "")).is_err());

    // Exact MAX_VIEW_MARKDOWN_BYTES passes; +1 fails.
    assert!(
        abi::decode_view_model(resp(true, json!({"view": "markdown"}), &"m".repeat(MAX_VIEW_MARKDOWN_BYTES))).is_ok()
    );
    assert!(abi::decode_view_model(resp(true, json!({"view": "markdown"}), &"m".repeat(MAX_VIEW_MARKDOWN_BYTES + 1)))
        .is_err());
}

#[test]
fn fuzz_regression_status_rich_codec_decode_and_meta_prescanner() {
    // decode_status_rich: nested text object, control chars, multi-byte UTF-8 boundary at 64 chars.
    let exact_utf8 = "é".repeat(64);
    let exact_emoji = "😀".repeat(64); // 256 bytes == MAX_STATUS_CHARS * 4, 64 chars
    let over_emoji = "😀".repeat(65);
    assert_eq!(
        abi::decode_status_rich(&resp(
            true,
            json!({"text": {"text": exact_utf8, "tone": "warn", "tooltip": "tip", "command": "run"}}),
            ""
        ))
        .unwrap(),
        Some(StatusResponse {
            text: exact_utf8,
            tooltip: Some("tip".into()),
            tone: StatusTone::Warn,
            command: Some("run".into()),
        })
    );
    assert!(abi::decode_status_rich(&resp(true, json!({"text": {"text": exact_emoji}}), "")).unwrap().is_some());
    assert!(abi::decode_status_rich(&resp(true, json!({"text": {"text": over_emoji}}), "")).is_err());
    // Double-nested text object and control chars inside nested text object are rejected.
    assert!(abi::decode_status_rich(&resp(true, json!({"text": {"text": {"text": "x"}}}), "")).is_err());
    for bad_ctrl in ["a\0b", "a\x07b", "a\nb", "a\rb"] {
        assert!(abi::decode_status_rich(&resp(true, json!({"text": {"text": bad_ctrl}}), "")).is_err());
    }

    // decode_codec_decode: non-string warning, >256 B warning, exact 256 B warning, control chars in title.
    let ok_codec = abi::decode_codec_decode(resp(
        true,
        json!({
            "lossy": false,
            "warnings": ["w".repeat(MAX_CODEC_WARNING_BYTES)],
            "title": "Re\x00port\x07\nTitle"
        }),
        "body",
    ))
    .unwrap();
    assert_eq!(ok_codec.title.as_deref(), Some("ReportTitle"));
    assert_eq!(ok_codec.warnings[0].len(), MAX_CODEC_WARNING_BYTES);

    assert!(abi::decode_codec_decode(resp(true, json!({"warnings": [42]}), "")).is_err());
    assert!(abi::decode_codec_decode(resp(true, json!({"warnings": ["w".repeat(MAX_CODEC_WARNING_BYTES + 1)]}), ""))
        .is_err());
    assert!(abi::decode_codec_decode(resp(true, json!({"title": "t".repeat(MAX_CODEC_TITLE_BYTES + 1)}), "")).is_err());

    // reported_binary with status 0 and status 1.
    let bin_ok = BinaryResponse { ok: true, meta: serde_json::Map::new(), payload: vec![0xFF, 0x00] };
    assert_eq!(abi::reported_binary(bin_ok.clone()).unwrap().unwrap(), bin_ok);
    let bin_bad_line = BinaryResponse {
        ok: false,
        meta: serde_json::from_value(json!({"message": "err", "line": 0})).unwrap(),
        payload: vec![],
    };
    assert!(abi::reported_binary(bin_bad_line).is_err());

    // parse_meta_bounded: escaped quotes \" containing deep brackets [[[ inside string literal must pass,
    // while escaped backslash \\" closes the string so deep brackets after it are caught, and trailing garbage fails.
    let escaped_quote_brackets = format!(r#"{{"s":"prefix \"{} suffix"}}"#, "[".repeat(100));
    assert!(abi::parse_meta_bounded(escaped_quote_brackets.as_bytes(), abi::MAX_META_BYTES_DEFAULT).is_ok());

    let escaped_backslash_then_deep = format!(r#"{{"s":"\\", "a":{}{}}}"#, "[".repeat(80), "]".repeat(80));
    assert_eq!(
        abi::parse_meta_bounded(escaped_backslash_then_deep.as_bytes(), abi::MAX_META_BYTES_DEFAULT),
        Err(PluginError::BadOutput("response meta exceeds structure limit"))
    );

    assert_eq!(
        abi::parse_meta_bounded(br#"{"a":1} trailing"#, abi::MAX_META_BYTES_DEFAULT),
        Err(PluginError::BadOutput("response meta is not a JSON object"))
    );
}
