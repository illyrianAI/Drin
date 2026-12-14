//! Integration & stress tests for `drin-mcp` (MCP protocol, security sandbox, Wasm `.dpx` tools,
//! multi-CPU search, large files, and 500-request memory-bounded stress loop).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use drin_mcp::{protocol::Server, sandbox::Sandbox};
use plugin_host::{
    package,
    testkit::{Reply, Script, KIND_COMMAND, KIND_PREVIEW, KIND_VALIDATE},
};
use serde_json::{json, Value};
use std::fmt::Write as _;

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

#[test]
fn protocol_handshake_tools_list_and_error_codes() {
    let dir = tempfile::tempdir().unwrap();
    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());

    let list_str = srv.handle_line(r#"{"jsonrpc":"2.0","id":10,"method":"tools/list"}"#).unwrap();
    let list: Value = serde_json::from_str(&list_str).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 8);
    for t in tools {
        assert!(!t["name"].as_str().unwrap().is_empty());
        assert!(!t["description"].as_str().unwrap().is_empty());
        assert!(t["inputSchema"].is_object());
    }

    let (is_err, fmts) = call_tool(&mut srv, 11, "drin_list_formats", json!({}));
    assert!(!is_err);
    assert!(fmts["formats"].as_array().unwrap().len() >= 10);
}

#[test]
fn security_sandbox_blocks_traversal_symlinks_and_hostile_inputs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("good.json"), "{\"ok\":true}").unwrap();
    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());

    for bad in ["../etc/passwd", "/etc/passwd", "", "bad\0path"] {
        let (is_err, msg) = call_tool(&mut srv, 1, "drin_read_file", json!({ "path": bad }));
        assert!(is_err, "expected sandbox rejection for {bad:?}, got {msg:?}");
    }

    #[cfg(unix)]
    {
        let link = dir.path().join("escape.txt");
        std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
        let (is_err, _) = call_tool(&mut srv, 2, "drin_read_file", json!({ "path": "escape.txt" }));
        assert!(is_err, "symlink outside root must be denied");
    }

    // Malformed formats & bad regex return graceful diagnostics/errors without panicking.
    let (is_err, v) = call_tool(&mut srv, 3, "drin_validate", json!({ "text": "{bad", "format": "json" }));
    assert!(!is_err);
    assert_eq!(v["valid"], false);

    let (is_err, _) =
        call_tool(&mut srv, 4, "drin_search_folder", json!({ "pattern": "[unclosed(", "use_regex": true }));
    assert!(is_err);

    std::fs::write(dir.path().join("corrupt.dpx"), b"NOT_A_DPX_PACKAGE\x00\xFF").unwrap();
    let (is_err, _) = call_tool(&mut srv, 5, "drin_inspect_dpx", json!({ "path": "corrupt.dpx" }));
    assert!(is_err);

    let (is_err, read_res) = call_tool(
        &mut srv,
        6,
        "drin_read_file",
        json!({ "path": "good.json", "start_line": u64::MAX, "end_line": u64::MAX }),
    );
    assert!(!is_err && read_res["text"] == "");
}

#[test]
fn dpx_inspect_and_sandboxed_run_via_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new()
        .reply(KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        .reply(
            KIND_VALIDATE,
            Reply::ok(r#"{"diagnostics":[{"severity":"warning","line":2,"col":1,"message":"check me"}]}"#),
        )
        .reply(KIND_PREVIEW, Reply::ok(r#"{"preview":"tree","tree":{"ok":[1,2]}}"#));
    let wasm = script.wasm();
    let manifest = br#"{
        "schema": 1,
        "id": "test.mcp-demo",
        "version": "1.0.0",
        "name": "MCP Demo",
        "api": 1,
        "permissions": ["document:read", "document:replace"],
        "contributes": {
            "commands": [{ "id": "up", "title": "Upper" }],
            "formats": [{ "id": "demo-fmt", "name": "Demo", "extensions": ["demo"], "validate": true, "preview": "tree" }],
            "providers": [{ "id": "words", "kind": "status", "title": "Words" }]
        }
    }"#;
    let dpx_bytes = package::build(&wasm, manifest).unwrap();
    std::fs::write(dir.path().join("demo.dpx"), &dpx_bytes).unwrap();

    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());
    let (is_err, info) = call_tool(&mut srv, 1, "drin_inspect_dpx", json!({ "path": "demo.dpx" }));
    assert!(!is_err, "{info:?}");
    assert_eq!(info["id"], "test.mcp-demo");

    let (is_err, cmd_res) = call_tool(
        &mut srv,
        2,
        "drin_run_dpx",
        json!({ "path": "demo.dpx", "call": "command", "id": "up", "input": "hello darin" }),
    );
    assert!(!is_err, "{cmd_res:?}");
    assert_eq!(cmd_res["ok"], true);
    assert_eq!(cmd_res["result"]["text"], "HELLO DARIN");

    let (is_err, val_res) =
        call_tool(&mut srv, 3, "drin_run_dpx", json!({ "path": "demo.dpx", "call": "validate", "input": "a\nb" }));
    assert!(!is_err, "{val_res:?}");
    assert_eq!(val_res["result"]["diagnostics"][0]["severity"], "warning");
    let (is_err, message) = call_tool(
        &mut srv,
        4,
        "drin_run_dpx",
        json!({ "path": "demo.dpx", "call": "validate", "id": "undeclared", "input": "a" }),
    );
    assert!(is_err && message.as_str().is_some_and(|text| text.contains("unknown format")));
    let (is_err, message) = call_tool(
        &mut srv,
        5,
        "drin_run_dpx",
        json!({ "path": "demo.dpx", "call": "minify", "id": "demo-fmt", "input": "a" }),
    );
    assert!(is_err && message.as_str().is_some_and(|text| text.contains("does not support minify")));

    let (is_err, preview_res) =
        call_tool(&mut srv, 6, "drin_run_dpx", json!({ "path": "demo.dpx", "call": "preview", "input": "a" }));
    assert!(!is_err, "{preview_res:?}");
    assert_eq!(preview_res["result"]["kind"], "tree");
    assert_eq!(preview_res["result"]["tree"], json!({ "ok": [1, 2] }));

    let (is_err, msg) = call_tool(
        &mut srv,
        7,
        "drin_run_dpx",
        json!({ "path": "demo.dpx", "call": "command", "id": "undeclared", "input": "a" }),
    );
    assert!(is_err && msg.as_str().is_some_and(|text| text.contains("unknown command")));

    let (is_err, msg) = call_tool(
        &mut srv,
        8,
        "drin_run_dpx",
        json!({ "path": "demo.dpx", "call": "outline", "id": "words", "input": "a" }),
    );
    assert!(is_err && msg.as_str().is_some_and(|text| text.contains("unknown outline provider")));
}

#[test]
fn stress_500_requests_large_files_and_multi_cpu_search() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for i in 0..80 {
        std::fs::write(repo.join(format!("mod_{i:02}.rs")), format!("// needle_token_{i}\nfn f{i}() {{}}\n")).unwrap();
    }
    let mut big_json = String::from("[");
    for i in 0..20_000 {
        if i > 0 {
            big_json.push(',');
        }
        let _ = write!(big_json, "{{\"k\":\"v_{i}\",\"b\":{i},\"a\":true}}");
    }
    big_json.push(']');
    std::fs::write(dir.path().join("big.json"), &big_json).unwrap();

    let mut srv = Server::new(Sandbox::new(dir.path()).unwrap());
    // Warm up allocator before measuring steady-state stress heap.
    let _ = call_tool(&mut srv, 0, "drin_doc_stats", json!({ "path": "big.json" }));

    let ((), stats) = perfkit::measure(|| {
        for i in 1..=500u64 {
            match i % 5 {
                0 => {
                    let (is_err, res) = call_tool(&mut srv, i, "drin_doc_stats", json!({ "path": "big.json" }));
                    assert!(!is_err && res["lines"] == 1);
                }
                1 => {
                    let (is_err, res) = call_tool(
                        &mut srv,
                        i,
                        "drin_format",
                        json!({ "text": "{\"z\":1,\"a\":2}", "format": "json", "mode": "sort_keys" }),
                    );
                    assert!(!is_err);
                    assert!(res["output"].as_str().unwrap().contains("\"a\": 2"));
                }
                2 => {
                    let (is_err, res) =
                        call_tool(&mut srv, i, "drin_validate", json!({ "path": "big.json", "format": "json" }));
                    assert!(!is_err && res["valid"] == true);
                }
                3 => {
                    let (is_err, res) = call_tool(
                        &mut srv,
                        i,
                        "drin_read_file",
                        json!({ "path": format!("repo/mod_{:02}.rs", i % 80), "start_line": 1, "end_line": 2 }),
                    );
                    assert!(!is_err && res["total_lines"] == 3);
                }
                _ => {
                    let (is_err, res) = call_tool(
                        &mut srv,
                        i,
                        "drin_search_folder",
                        json!({ "pattern": "needle_token_", "subpath": "repo", "max_results": 100 }),
                    );
                    assert!(!is_err && res["files_matched"] == 80 && res["total_hits"] == 80);
                }
            }
        }
    });
    assert!(stats.retained < 4 * 1024 * 1024, "500 MCP stress requests retained {} bytes", stats.retained);
}
