//! JSON-RPC 2.0 / MCP (2024-11-05) stdio protocol handler.

use crate::{sandbox::Sandbox, tools};
use serde_json::{json, Map, Value};

pub const PROTOCOL_VERSION: &str = "2024-11-05";

pub struct Server {
    sandbox: Sandbox,
}

impl Server {
    pub fn new(sandbox: Sandbox) -> Self {
        Self { sandbox }
    }

    /// Processes one newline-delimited JSON-RPC 2.0 message. Returns `None` for notifications.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => return Some(error_line(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        let Some(obj) = parsed.as_object() else {
            return Some(error_line(Value::Null, -32600, "invalid request: expected JSON object"));
        };
        let id = obj.get("id").cloned();
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return id.map(|i| error_line(i, -32600, "invalid request: jsonrpc must be \"2.0\""));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return id.map(|i| error_line(i, -32600, "invalid request: missing method"));
        };
        let params = obj.get("params");

        // JSON-RPC notifications have no id and never emit a response.
        let req_id = id?;

        let line_out = match method {
            "initialize" => ok_line(
                req_id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "drin-mcp", "version": env!("CARGO_PKG_VERSION") },
                }),
            ),
            "ping" => ok_line(req_id, json!({})),
            "tools/list" => ok_line(req_id, json!({ "tools": tools::definitions() })),
            "tools/call" => self.handle_tool_call(req_id, params),
            _ if method.starts_with("notifications/") => return None,
            other => error_line(req_id, -32601, &format!("method not found: {other}")),
        };

        if memtrim::take_requested() {
            memtrim::trim();
        }
        Some(line_out)
    }

    fn handle_tool_call(&self, req_id: Value, params: Option<&Value>) -> String {
        let Some(map) = params.and_then(Value::as_object) else {
            return error_line(req_id, -32602, "tools/call requires an object params");
        };
        let Some(name) = map.get("name").and_then(Value::as_str) else {
            return error_line(req_id, -32602, "tools/call requires string params.name");
        };
        let args: Map<String, Value> = match map.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(obj)) => obj.clone(),
            Some(_) => return error_line(req_id, -32602, "tools/call params.arguments must be an object"),
        };
        match tools::call(&self.sandbox, name, &args) {
            Ok(Ok(val)) => {
                let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
                ok_line(req_id, json!({ "content": [{ "type": "text", "text": text }], "isError": false }))
            }
            Ok(Err(msg)) => ok_line(req_id, json!({ "content": [{ "type": "text", "text": msg }], "isError": true })),
            Err((code, msg)) => error_line(req_id, code, &msg),
        }
    }
}

pub fn ok_line(id: Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

pub fn error_line(id: Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_server() -> (tempfile::TempDir, Server) {
        let dir = tempfile::tempdir().unwrap();
        let sb = Sandbox::new(dir.path()).unwrap();
        (dir, Server::new(sb))
    }

    #[test]
    fn handshake_notifications_and_error_codes_work() {
        let (_dir, mut srv) = test_server();
        let init: Value = serde_json::from_str(
            &srv.handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], "drin-mcp");

        assert!(srv.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        let ping: Value =
            serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#).unwrap()).unwrap();
        assert_eq!(ping["result"], json!({}));

        let bad_json: Value = serde_json::from_str(&srv.handle_line("{not json").unwrap()).unwrap();
        assert_eq!(bad_json["error"]["code"], -32700);

        let unknown_m: Value =
            serde_json::from_str(&srv.handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#).unwrap()).unwrap();
        assert_eq!(unknown_m["error"]["code"], -32601);

        let unknown_t: Value = serde_json::from_str(
            &srv.handle_line(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"nope"}}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(unknown_t["error"]["code"], -32602);

        let bad_args: Value = serde_json::from_str(
            &srv.handle_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"drin_list_formats","arguments":"bad"}}"#,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(bad_args["error"]["code"], -32602);
    }
}
