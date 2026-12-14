//! Protocol framing, CLI E2E, sandbox escape, and read-only security boundary tests for `drin-mcp`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use drin_mcp::{protocol::Server, sandbox::Sandbox};
use plugin_host::{
    package,
    testkit::{Reply, Script, KIND_COMMAND},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MCP_BIN: &str = env!("CARGO_BIN_EXE_drin-mcp");
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOOL_INPUT_BYTES: usize = 4 * 1024 * 1024;

fn call_tool(srv: &mut Server, id: u64, name: &str, args: Value) -> (bool, Value) {
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let resp_str = srv.handle_line(&req.to_string()).expect("tools/call always responds");
    let resp: Value = serde_json::from_str(&resp_str).unwrap();
    let res = &resp["result"];
    let is_err = res["isError"].as_bool().unwrap_or(false);
    let text = res["content"][0]["text"].as_str().unwrap_or("");
    let parsed = if is_err { Value::String(text.to_owned()) } else { serde_json::from_str(text).unwrap() };
    (is_err, parsed)
}

fn spawn_mcp_with_stdin(root: &Path, stdin_bytes: &[u8]) -> (std::process::ExitStatus, String, String) {
    let mut child = Command::new(MCP_BIN)
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn drin-mcp");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_bytes).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_path_buf();
            if path.is_dir() {
                out.insert(rel, Vec::new());
                walk(base, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn protocol_edge_cases_jsonrpc_validation_and_params() {
    let dir = tempfile::tempdir().unwrap();
    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());

    // Empty and whitespace-only lines produce no reply.
    assert!(srv.handle_line("").is_none());
    assert!(srv.handle_line("   \t\r\n  ").is_none());

    // Non-object JSON values emit -32600 Invalid Request.
    for non_obj in ["[]", "\"str\"", "123", "true", "null"] {
        let resp: Value = serde_json::from_str(&srv.handle_line(non_obj).unwrap()).unwrap();
        assert_eq!(resp["error"]["code"], -32600, "non-object {non_obj} must be -32600");
        assert!(resp["id"].is_null());
    }

    // Wrong or missing jsonrpc version: with id -> -32600, without id -> no reply.
    let bad_ver_with_id: Value =
        serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"1.0","id":7,"method":"ping"}"#).unwrap()).unwrap();
    assert_eq!(bad_ver_with_id["id"], 7);
    assert_eq!(bad_ver_with_id["error"]["code"], -32600);

    let missing_ver_with_id: Value =
        serde_json::from_str(&srv.handle_line(r#"{"id":"req-1","method":"ping"}"#).unwrap()).unwrap();
    assert_eq!(missing_ver_with_id["id"], "req-1");
    assert_eq!(missing_ver_with_id["error"]["code"], -32600);

    assert!(srv.handle_line(r#"{"jsonrpc":"1.0","method":"ping"}"#).is_none());
    assert!(srv.handle_line(r#"{"method":"ping"}"#).is_none());

    // Missing or non-string method: with id -> -32600, without id -> no reply.
    let no_method: Value = serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":8}"#).unwrap()).unwrap();
    assert_eq!(no_method["id"], 8);
    assert_eq!(no_method["error"]["code"], -32600);

    let non_str_method: Value =
        serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":9,"method":42}"#).unwrap()).unwrap();
    assert_eq!(non_str_method["error"]["code"], -32600);
    assert!(srv.handle_line(r#"{"jsonrpc":"2.0"}"#).is_none());

    // String id and null id are echoed faithfully.
    let str_id: Value =
        serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":"abc-123","method":"ping"}"#).unwrap()).unwrap();
    assert_eq!(str_id["id"], "abc-123");
    assert_eq!(str_id["result"], json!({}));

    let null_id: Value =
        serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#).unwrap()).unwrap();
    assert!(null_id["id"].is_null());
    assert_eq!(null_id["result"], json!({}));

    // notifications/* even with an id produces no response.
    assert!(srv.handle_line(r#"{"jsonrpc":"2.0","id":99,"method":"notifications/cancelled"}"#).is_none());
    assert!(srv.handle_line(r#"{"jsonrpc":"2.0","id":"n1","method":"notifications/initialized"}"#).is_none());

    // tools/call parameter validation: missing params, non-object params, missing name, arguments: null.
    let missing_params: Value =
        serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":10,"method":"tools/call"}"#).unwrap()).unwrap();
    assert_eq!(missing_params["error"]["code"], -32602);

    let non_obj_params: Value = serde_json::from_str(
        &srv.handle_line(r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":[]}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(non_obj_params["error"]["code"], -32602);

    let missing_name: Value = serde_json::from_str(
        &srv.handle_line(r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{}}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(missing_name["error"]["code"], -32602);

    let null_args: Value = serde_json::from_str(
        &srv.handle_line(
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"drin_list_formats","arguments":null}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(null_args["id"], 13);
    assert_eq!(null_args["result"]["isError"], false);
}

#[test]
fn cli_binary_e2e_framing_crlf_utf8_oversized_and_eof() {
    let dir = tempfile::tempdir().unwrap();

    // 1. CRLF framing, empty lines, invalid UTF-8 line, and clean EOF.
    let mut input = Vec::new();
    input.extend_from_slice(b"\r\n   \r\n");
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":\"c1\",\"method\":\"ping\"}\r\n");
    input.extend_from_slice(&[0xff, 0xfe, b'{', b'\n']);
    input.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}"); // no trailing newline

    let (status, stdout, stderr) = spawn_mcp_with_stdin(dir.path(), &input);
    assert!(status.success(), "expected clean exit, stderr: {stderr}");
    let lines: Vec<Value> = stdout.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 3, "got stdout: {stdout}");
    assert_eq!(lines[0]["id"], "c1");
    assert_eq!(lines[0]["result"], json!({}));
    assert_eq!(lines[1]["error"]["code"], -32700, "invalid UTF-8 line must return parse error cleanly");
    assert_eq!(lines[2]["id"], 2);
    assert_eq!(lines[2]["result"], json!({}));

    // 2. Oversized line WITH '\n' followed by a valid request, AND oversized line ending at EOF WITHOUT '\n'.
    let mut oversized_nl = vec![b'a'; MAX_LINE_BYTES + 16];
    oversized_nl.push(b'\n');
    oversized_nl.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":100,\"method\":\"ping\"}\n");
    oversized_nl.extend(std::iter::repeat_n(b'b', MAX_LINE_BYTES + 32)); // EOF without '\n'

    let (status, stdout, stderr) = spawn_mcp_with_stdin(dir.path(), &oversized_nl);
    assert!(status.success(), "expected clean exit after oversized lines, stderr: {stderr}");
    let lines: Vec<Value> = stdout.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 3, "expected -32600, ping ok, and -32600 at EOF; got {lines:?}");
    assert_eq!(lines[0]["error"]["code"], -32600);
    assert_eq!(lines[1]["id"], 100);
    assert_eq!(lines[1]["result"], json!({}));
    assert_eq!(lines[2]["error"]["code"], -32600);
}

#[test]
fn cli_binary_flags_help_version_and_invalid_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("not_a_dir.txt");
    fs::write(&file_path, "hello").unwrap();

    let help = Command::new(MCP_BIN).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stderr).contains("drin-mcp"));

    let version = Command::new(MCP_BIN).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stderr).contains("drin-mcp "));

    let missing_root = Command::new(MCP_BIN).arg("--root").output().unwrap();
    assert!(!missing_root.status.success(), "--root without value must fail");

    let unknown_flag = Command::new(MCP_BIN).arg("--unknown-flag").output().unwrap();
    assert!(!unknown_flag.status.success(), "unknown flag must fail");

    let missing_dir = Command::new(MCP_BIN).arg("--root").arg(dir.path().join("does_not_exist")).output().unwrap();
    assert!(!missing_dir.status.success(), "missing --root directory must fail");

    let file_root = Command::new(MCP_BIN).arg("--root").arg(&file_path).output().unwrap();
    assert!(!file_root.status.success(), "regular file as --root must fail");
}

#[test]
fn sandbox_blocks_real_sibling_and_prefix_collision_escapes() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("workspace");
    let sibling = parent.path().join("sibling");
    let prefix_collision = parent.path().join("workspace-evil");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    fs::create_dir_all(&prefix_collision).unwrap();

    let inside_file = root.join("ok.json");
    let sibling_secret = sibling.join("secret.txt");
    let prefix_secret = prefix_collision.join("secret.txt");
    fs::write(&inside_file, r#"{"safe":true}"#).unwrap();
    fs::write(&sibling_secret, "TOP_SECRET_SIBLING").unwrap();
    fs::write(&prefix_secret, "TOP_SECRET_PREFIX").unwrap();

    // Sandbox::new rejects missing path and regular file.
    assert!(Sandbox::new(&parent.path().join("no_such_dir")).is_err());
    assert!(Sandbox::new(&inside_file).is_err());

    let mut srv = Server::new(Sandbox::new(&root).unwrap());
    let escape_paths = [
        "../sibling/secret.txt".to_owned(),
        "../workspace-evil/secret.txt".to_owned(),
        sibling_secret.display().to_string(),
        prefix_secret.display().to_string(),
    ];

    for escape in &escape_paths {
        let (is_err, msg) = call_tool(&mut srv, 1, "drin_read_file", json!({ "path": escape }));
        assert!(is_err, "drin_read_file must reject {escape:?}, got {msg:?}");

        let (is_err, msg) = call_tool(&mut srv, 2, "drin_format", json!({ "path": escape, "format": "plain" }));
        assert!(is_err, "drin_format must reject {escape:?}, got {msg:?}");

        let (is_err, msg) = call_tool(&mut srv, 3, "drin_validate", json!({ "path": escape, "format": "plain" }));
        assert!(is_err, "drin_validate must reject {escape:?}, got {msg:?}");
    }

    for escape_dir in [
        "..",
        "../sibling",
        "../workspace-evil",
        &sibling.display().to_string(),
        &prefix_collision.display().to_string(),
    ] {
        let (is_err, msg) =
            call_tool(&mut srv, 4, "drin_search_folder", json!({ "pattern": "TOP_SECRET", "subpath": escape_dir }));
        assert!(is_err, "drin_search_folder must reject {escape_dir:?}, got {msg:?}");
    }
}

#[test]
fn tool_validation_bounds_clamping_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let mut lines = String::new();
    for i in 1..=650 {
        lines.push_str(&format!("line {i}\n"));
    }
    fs::write(dir.path().join("many.txt"), &lines).unwrap();
    fs::write(dir.path().join("sample.toml"), "key = \"value\"\n").unwrap();

    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());

    // drin_read_file: start_line: 0 clamps to 1; >MAX_READ_LINES (500) clamps to 500 lines.
    let (is_err, res) =
        call_tool(&mut srv, 1, "drin_read_file", json!({ "path": "many.txt", "start_line": 0, "end_line": 1000 }));
    assert!(!is_err, "{res:?}");
    assert_eq!(res["start_line"], 1);
    assert_eq!(res["end_line"], 500);
    assert_eq!(res["text"].as_str().unwrap().lines().count(), 500);

    // drin_read_file missing path, and drin_validate/drin_format/drin_doc_stats missing both text & path.
    let (is_err, _) = call_tool(&mut srv, 2, "drin_read_file", json!({}));
    assert!(is_err);
    for tool in ["drin_validate", "drin_format", "drin_doc_stats"] {
        let (is_err, msg) = call_tool(&mut srv, 3, tool, json!({}));
        assert!(is_err, "{tool} without text or path must fail, got {msg:?}");
    }

    // drin_format: minify on non-minifiable format, sort_keys on non-JSON, unknown mode, unknown format, >4 MiB input.
    let (is_err, msg) =
        call_tool(&mut srv, 4, "drin_format", json!({ "text": "hello", "format": "plain", "mode": "minify" }));
    assert!(is_err && msg.as_str().unwrap().contains("minify"), "{msg:?}");

    let (is_err, msg) =
        call_tool(&mut srv, 5, "drin_format", json!({ "text": "a = 1\n", "format": "toml", "mode": "sort_keys" }));
    assert!(is_err && msg.as_str().unwrap().contains("json"), "{msg:?}");

    let (is_err, msg) =
        call_tool(&mut srv, 6, "drin_format", json!({ "text": "{}", "format": "json", "mode": "bogus_mode" }));
    assert!(is_err && msg.as_str().unwrap().contains("unknown mode"), "{msg:?}");

    let (is_err, msg) = call_tool(&mut srv, 7, "drin_format", json!({ "text": "{}", "format": "nonexistent_fmt" }));
    assert!(is_err && msg.as_str().unwrap().contains("unknown"), "{msg:?}");

    let oversized = "a".repeat(MAX_TOOL_INPUT_BYTES + 1);
    let (is_err, msg) = call_tool(&mut srv, 8, "drin_format", json!({ "text": oversized, "format": "plain" }));
    assert!(is_err && msg.as_str().unwrap().contains("limit"), "{msg:?}");

    // drin_search_folder: non-directory subpath rejected.
    let (is_err, msg) =
        call_tool(&mut srv, 9, "drin_search_folder", json!({ "pattern": "value", "subpath": "sample.toml" }));
    assert!(is_err && msg.as_str().unwrap().contains("not a directory"), "{msg:?}");
}

#[test]
fn dpx_adversarial_packages_and_strict_read_only_root_invariant() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Package with valid zip container but invalid manifest JSON.
    let valid_wasm = Script::new().wasm();
    let bad_manifest_dpx = package::build(&valid_wasm, br#"{"schema":999,"id":"bad"}"#).unwrap();
    fs::write(dir.path().join("bad_manifest.dpx"), &bad_manifest_dpx).unwrap();

    // 2. Oversized `.dpx` (> package::MAX_PACKAGE_BYTES).
    let oversized = vec![0u8; package::MAX_PACKAGE_BYTES + 1];
    fs::write(dir.path().join("oversized.dpx"), &oversized).unwrap();

    // 3. Fuel-exhausting WASM extension (infinite loop on KIND_COMMAND).
    let spin_wasm = Script::new()
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#))
        .extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (loop $spin (br $spin))))")
        .wasm();
    let spin_manifest = br#"{
        "schema": 1,
        "id": "test.spin",
        "version": "1.0.0",
        "name": "Spin Test",
        "api": 1,
        "permissions": ["document:read"],
        "contributes": {
            "commands": [{ "id": "spin", "title": "Spin Forever" }]
        }
    }"#;
    let spin_dpx = package::build(&spin_wasm, spin_manifest).unwrap();
    fs::write(dir.path().join("spin.dpx"), &spin_dpx).unwrap();

    // 4. Normal file for format/validate/read/search checks.
    fs::write(dir.path().join("data.json"), "{\"b\":1,\"a\":2}\n").unwrap();

    let before = snapshot_tree(dir.path());
    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());

    let (is_err, _) = call_tool(&mut srv, 1, "drin_inspect_dpx", json!({ "path": "bad_manifest.dpx" }));
    assert!(is_err, "invalid manifest must be rejected by drin_inspect_dpx");

    let (is_err, _) =
        call_tool(&mut srv, 2, "drin_run_dpx", json!({ "path": "bad_manifest.dpx", "call": "command", "id": "x" }));
    assert!(is_err, "invalid manifest must be rejected by drin_run_dpx");

    let (is_err, _) = call_tool(&mut srv, 3, "drin_inspect_dpx", json!({ "path": "oversized.dpx" }));
    assert!(is_err, "oversized .dpx must be rejected by drin_inspect_dpx");

    let (is_err, _) =
        call_tool(&mut srv, 4, "drin_run_dpx", json!({ "path": "oversized.dpx", "call": "command", "id": "x" }));
    assert!(is_err, "oversized .dpx must be rejected by drin_run_dpx");

    let (is_err, msg) = call_tool(
        &mut srv,
        5,
        "drin_run_dpx",
        json!({ "path": "spin.dpx", "call": "command", "id": "spin", "input": "hello" }),
    );
    assert!(is_err, "fuel-exhausted WASM must trap safely, got {msg:?}");

    // Exercise read-only tools across the workspace as well.
    let (is_err, _) = call_tool(&mut srv, 6, "drin_read_file", json!({ "path": "data.json" }));
    assert!(!is_err);
    let (is_err, _) =
        call_tool(&mut srv, 7, "drin_format", json!({ "path": "data.json", "format": "json", "mode": "sort_keys" }));
    assert!(!is_err);
    let (is_err, _) = call_tool(&mut srv, 8, "drin_validate", json!({ "path": "data.json", "format": "json" }));
    assert!(!is_err);
    let (is_err, _) = call_tool(&mut srv, 9, "drin_doc_stats", json!({ "path": "data.json" }));
    assert!(!is_err);
    let (is_err, _) = call_tool(&mut srv, 10, "drin_search_folder", json!({ "pattern": "a" }));
    assert!(!is_err);

    // Zero files created, modified, or deleted anywhere inside --root.
    let after = snapshot_tree(dir.path());
    assert_eq!(before, after, "drin-mcp must remain strictly read-only across all tool calls");
}
