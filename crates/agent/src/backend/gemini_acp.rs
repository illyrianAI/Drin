//! Official Gemini CLI ACP (`gemini --acp`) JSON-RPC 2.0 client over stdio for Google Account
//! subscriptions (Google AI Pro / Ultra / Gemini Code Assist).
//!
//! Contains the single reviewed process launcher boundary for starting `gemini --acp`.

use crate::{
    error::AgentError,
    types::{AgentEvent, ApprovalDecision, ApprovalMode, TodoItem, TodoStatus, ToolCallRecord, ToolCallStatus},
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Host callbacks used while driving an ACP turn (events, approval gate, and optional editor FS bridge).
pub trait AcpHost {
    fn emit(&mut self, event: AgentEvent);
    fn request_approval(
        &mut self,
        call_id: &str,
        tool_name: &str,
        summary: &str,
        diff: Option<String>,
        is_edit: bool,
        approval: ApprovalMode,
    ) -> ApprovalDecision;
    fn read_file(&mut self, path: &Path) -> Result<String, String>;
    fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String>;
}

/// Detailed setup & Google Account sign-in state for the official Gemini CLI backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoogleCliState {
    SignedIn { cli_path: PathBuf, email: Option<String> },
    InstalledNeedsLogin { cli_path: PathBuf },
    MissingCliCanInstall { npm_path: PathBuf },
    MissingNodeCanBootstrap { manager: String },
    MissingNodeManual,
}

impl GoogleCliState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::SignedIn { .. })
    }

    pub fn has_cli(&self) -> bool {
        matches!(self, Self::SignedIn { .. } | Self::InstalledNeedsLogin { .. })
    }

    pub fn short_status(&self) -> String {
        match self {
            Self::SignedIn { email: Some(e), .. } => format!("Signed in as {e}"),
            Self::SignedIn { email: None, .. } => "Signed in with Google".into(),
            Self::InstalledNeedsLogin { .. } => "Gemini CLI installed - click Sign in with Google".into(),
            Self::MissingCliCanInstall { .. } => "Ready to install Gemini CLI via npm".into(),
            Self::MissingNodeCanBootstrap { manager } => {
                format!("Ready to install Node.js & Gemini CLI via {manager}")
            }
            Self::MissingNodeManual => "Install Node.js LTS, then `npm install -g @google/gemini-cli`".into(),
        }
    }
}

/// Resolves the `gemini` CLI executable from an optional user override or `PATH` / standard install locations.
pub fn find_gemini_cli(override_path: &str) -> Option<PathBuf> {
    let trimmed = override_path.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates: &[&str] = if cfg!(windows) { &["gemini.cmd", "gemini.exe", "gemini"] } else { &["gemini"] };
    if let Some(found) = find_on_path(candidates) {
        return Some(found);
    }
    #[cfg(windows)]
    {
        for var in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                for name in ["gemini.cmd", "gemini.exe"] {
                    let candidate = PathBuf::from(&base).join("npm").join(name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let candidate = Path::new(dir).join("gemini");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let candidate = PathBuf::from(home).join(".npm-global").join("bin").join("gemini");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn find_npm() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["npm.cmd", "npm.exe", "npm"] } else { &["npm"] };
    if let Some(found) = find_on_path(names) {
        return Some(found);
    }
    #[cfg(windows)]
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let candidate = PathBuf::from(pf).join("nodejs").join("npm.cmd");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn gemini_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".gemini"))
}

/// Checks whether `~/.gemini/` already contains cached Google OAuth credentials (and optional email).
pub fn cached_google_account() -> (bool, Option<String>) {
    let Some(dir) = gemini_home_dir() else { return (false, None) };
    let oauth_path = dir.join("oauth_creds.json");
    let has_oauth = oauth_path.is_file() && std::fs::metadata(&oauth_path).is_ok_and(|m| m.len() > 10);
    let email = app_io::files::read_limited(&dir.join("google_accounts.json"), 16 * 1024)
        .ok()
        .and_then(|(bytes, _)| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.get("active").and_then(Value::as_str).map(str::to_owned))
        .filter(|s| !s.trim().is_empty());
    (has_oauth || email.is_some(), email)
}

/// Detects the exact setup/login state for Google Account subscriptions via Gemini CLI.
pub fn detect_google_cli_state(override_path: &str) -> GoogleCliState {
    if let Some(cli_path) = find_gemini_cli(override_path) {
        let (signed_in, email) = cached_google_account();
        if signed_in {
            return GoogleCliState::SignedIn { cli_path, email };
        }
        return GoogleCliState::InstalledNeedsLogin { cli_path };
    }
    if let Some(npm_path) = find_npm() {
        return GoogleCliState::MissingCliCanInstall { npm_path };
    }
    #[cfg(windows)]
    if find_on_path(&["winget.exe", "winget"]).is_some() {
        return GoogleCliState::MissingNodeCanBootstrap { manager: "winget".into() };
    }
    #[cfg(target_os = "macos")]
    if find_on_path(&["brew"]).is_some() || Path::new("/opt/homebrew/bin/brew").is_file() {
        return GoogleCliState::MissingNodeCanBootstrap { manager: "Homebrew".into() };
    }
    GoogleCliState::MissingNodeManual
}

/// Checks whether the `gemini` CLI is available and returns a short status description.
pub fn cli_status(override_path: &str) -> (bool, String) {
    let st = detect_google_cli_state(override_path);
    (st.has_cli(), st.short_status())
}

/// Launches `gemini --acp` and runs a prompt turn (used for main turns and parallel ACP swarm workers).
pub fn run_acp_turn(
    override_path: &str,
    model: &str,
    cwd: &Path,
    prompt_text: &str,
    approval: ApprovalMode,
    cancel: &AtomicBool,
    host: &mut dyn AcpHost,
) -> Result<String, AgentError> {
    if cancel.load(Ordering::Acquire) {
        return Err(AgentError::Cancelled);
    }
    let cli = find_gemini_cli(override_path).ok_or(AgentError::MissingGeminiCli)?;
    let mut child = spawn_acp_child(&cli, model, cwd)?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(AgentError::Acp("Could not open stdio pipes to `gemini --acp`".into()));
    };

    let result = drive_acp_stream(BufReader::new(stdout), &mut stdin, cwd, prompt_text, approval, cancel, host);
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// The single reviewed process launcher boundary in `gemini_acp.rs`.
fn spawn_acp_child(cli: &Path, model: &str, cwd: &Path) -> Result<Child, AgentError> {
    let mut cmd = Command::new(cli);
    cmd.arg("--acp");
    let m = model.trim();
    if !m.is_empty() && m != "auto" {
        cmd.arg("--model").arg(m);
    }
    cmd.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| AgentError::Acp(format!("Failed to start `{}`: {e}", cli.display())))
}

/// Pure stdio JSON-RPC 2.0 ACP state machine — unit-testable offline with mock streams.
pub fn drive_acp_stream<R: BufRead, W: Write>(
    mut reader: R,
    writer: &mut W,
    cwd: &Path,
    prompt_text: &str,
    approval: ApprovalMode,
    cancel: &AtomicBool,
    host: &mut dyn AcpHost,
) -> Result<String, AgentError> {
    // 1. initialize
    send_rpc(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": true, "writeTextFile": true }
                },
                "clientInfo": { "name": "drin", "version": "0.1.0" }
            }
        }),
    )?;
    let _init = wait_for_response(&mut reader, writer, 1, approval, cancel, host, &mut String::new())?;

    // 2. session/new
    send_rpc(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {
                "cwd": cwd.to_string_lossy(),
                "mcpServers": []
            }
        }),
    )?;
    let mut acc_text = String::new();
    let new_res = wait_for_response(&mut reader, writer, 2, approval, cancel, host, &mut acc_text)?;
    let session_id = new_res
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| AgentError::Acp("Missing `sessionId` in `session/new` response".into()))?
        .to_owned();

    // 3. session/prompt
    send_rpc(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt_text }]
            }
        }),
    )?;

    let res = wait_for_response(&mut reader, writer, 3, approval, cancel, host, &mut acc_text);
    if matches!(res, Err(AgentError::Cancelled)) {
        let _ = send_rpc(
            writer,
            &json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session_id }
            }),
        );
        return Err(AgentError::Cancelled);
    }
    res?;
    Ok(acc_text)
}

fn send_rpc<W: Write>(writer: &mut W, payload: &Value) -> Result<(), AgentError> {
    let line = serde_json::to_string(payload).map_err(|e| AgentError::Acp(e.to_string()))?;
    writer.write_all(line.as_bytes()).map_err(|e| AgentError::Acp(e.to_string()))?;
    writer.write_all(b"\n").map_err(|e| AgentError::Acp(e.to_string()))?;
    writer.flush().map_err(|e| AgentError::Acp(e.to_string()))
}

fn wait_for_response<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    expected_id: u64,
    approval: ApprovalMode,
    cancel: &AtomicBool,
    host: &mut dyn AcpHost,
    acc_text: &mut String,
) -> Result<Value, AgentError> {
    let mut raw_buf = Vec::new();
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        let n = read_bounded_rpc_line(reader, &mut raw_buf, MAX_RPC_LINE_BYTES)?;
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        if n == 0 {
            return Err(AgentError::Acp(
                "Gemini CLI closed unexpectedly. Run `gemini` in a terminal to verify your Google sign-in.".into(),
            ));
        }
        let line = String::from_utf8_lossy(&raw_buf);
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        // Incoming notification (`session/update`)
        if msg.get("id").is_none() {
            if msg.get("method").and_then(Value::as_str) == Some("session/update") {
                if let Some(params) = msg.get("params") {
                    handle_session_update(params, host, acc_text);
                }
            }
            continue;
        }

        // Incoming server -> client request (`session/request_permission`, `fs/read_text_file`, `fs/write_text_file`)
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            let req_id = msg.get("id").cloned().unwrap_or(Value::Null);
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
            handle_server_request(writer, req_id, method, &params, approval, host)?;
            continue;
        }

        // Matching response to our request
        if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
            if let Some(err) = msg.get("error") {
                let text = err.get("message").and_then(Value::as_str).unwrap_or("ACP error");
                return Err(AgentError::Acp(text.to_owned()));
            }
            return Ok(msg.get("result").cloned().unwrap_or_else(|| json!({})));
        }
    }
}

fn handle_session_update(params: &Value, host: &mut dyn AcpHost, acc_text: &mut String) {
    let update = params.get("update").unwrap_or(params);
    let kind = update.get("sessionUpdate").or_else(|| update.get("type")).and_then(Value::as_str).unwrap_or("");

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_content_text(update) {
                acc_text.push_str(&text);
                host.emit(AgentEvent::TextDelta(text));
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = extract_content_text(update) {
                host.emit(AgentEvent::ThoughtDelta(text));
            }
        }
        "tool_call" | "tool_call_update" => {
            let id = update.get("toolCallId").and_then(Value::as_str).unwrap_or("acp-tool").to_owned();
            let title = update.get("title").and_then(Value::as_str).unwrap_or("Tool").to_owned();
            let status_str = update.get("status").and_then(Value::as_str).unwrap_or("in_progress");
            let status = match status_str {
                "completed" | "done" => ToolCallStatus::Completed,
                "failed" | "error" => ToolCallStatus::Failed,
                "cancelled" | "rejected" => ToolCallStatus::Rejected,
                _ => ToolCallStatus::Running,
            };
            let output = extract_content_text(update).unwrap_or_default();
            let rec = ToolCallRecord {
                id,
                name: update.get("kind").and_then(Value::as_str).unwrap_or("cli_tool").to_owned(),
                summary: title,
                args_preview: String::new(),
                output,
                diff: None,
                status,
            };
            if kind == "tool_call" {
                host.emit(AgentEvent::ToolCallStarted(rec));
            } else {
                host.emit(AgentEvent::ToolCallUpdated(rec));
            }
        }
        "plan" => {
            if let Some(entries) = update.get("entries").and_then(Value::as_array) {
                let todos: Vec<TodoItem> = entries
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, e)| {
                        let title = e.get("content").and_then(Value::as_str)?.trim().to_owned();
                        if title.is_empty() {
                            return None;
                        }
                        let status = match e.get("status").and_then(Value::as_str).unwrap_or("pending") {
                            "in_progress" => TodoStatus::InProgress,
                            "completed" | "done" => TodoStatus::Done,
                            "blocked" | "failed" => TodoStatus::Blocked,
                            _ => TodoStatus::Pending,
                        };
                        Some(TodoItem { id: format!("acp-{}", idx + 1), title, status, owner: None })
                    })
                    .collect();
                host.emit(AgentEvent::TodosUpdated(todos));
            }
        }
        _ => {}
    }
}

fn handle_server_request<W: Write>(
    writer: &mut W,
    id: Value,
    method: &str,
    params: &Value,
    approval: ApprovalMode,
    host: &mut dyn AcpHost,
) -> Result<(), AgentError> {
    match method {
        "session/request_permission" => {
            let tool_call = params.get("toolCall").unwrap_or(params);
            let call_id = tool_call.get("toolCallId").and_then(Value::as_str).unwrap_or("perm").to_owned();
            let title = tool_call.get("title").and_then(Value::as_str).unwrap_or("Gemini CLI action").to_owned();
            let kind = tool_call.get("kind").and_then(Value::as_str).unwrap_or("other");
            let is_edit = matches!(kind, "edit" | "write" | "read");

            let options = params.get("options").and_then(Value::as_array);
            let allow_id = options.and_then(|arr| {
                arr.iter()
                    .find(|o| o.get("kind").and_then(Value::as_str) == Some("allow_once"))
                    .and_then(|o| o.get("optionId").and_then(Value::as_str))
                    .map(str::to_owned)
            });

            let decision = host.request_approval(&call_id, kind, &title, None, is_edit, approval);
            let outcome = match (decision, allow_id) {
                (ApprovalDecision::Approve, Some(option_id)) => {
                    json!({ "outcome": "selected", "optionId": option_id })
                }
                _ => json!({ "outcome": "cancelled" }),
            };
            send_rpc(writer, &json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }))
        }
        "fs/read_text_file" => {
            let path = params.get("path").and_then(Value::as_str).unwrap_or("");
            match host.read_file(Path::new(path)) {
                Ok(content) => {
                    send_rpc(writer, &json!({ "jsonrpc": "2.0", "id": id, "result": { "content": content } }))
                }
                Err(msg) => send_rpc(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": msg } }),
                ),
            }
        }
        "fs/write_text_file" => {
            let path = params.get("path").and_then(Value::as_str).unwrap_or("");
            let result = params
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| "Missing write content".to_owned())
                .and_then(|content| host.write_file(Path::new(path), content));
            match result {
                Ok(()) => send_rpc(writer, &json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                Err(msg) => send_rpc(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": msg } }),
                ),
            }
        }
        _ => send_rpc(
            writer,
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("Unsupported method {method}") } }),
        ),
    }
}

fn read_bounded_rpc_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, max_bytes: usize) -> Result<usize, AgentError> {
    buf.clear();
    loop {
        let avail = reader.fill_buf().map_err(|e| AgentError::Acp(e.to_string()))?;
        if avail.is_empty() {
            return Ok(buf.len());
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if buf.len().saturating_add(chunk_len) > max_bytes {
                reader.consume(chunk_len);
                return Err(AgentError::Acp("ACP message exceeded size limit".into()));
            }
            buf.extend_from_slice(&avail[..chunk_len]);
            reader.consume(chunk_len);
            return Ok(buf.len());
        }
        let len = avail.len();
        if buf.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            return Err(AgentError::Acp("ACP message exceeded size limit".into()));
        }
        buf.extend_from_slice(avail);
        reader.consume(len);
    }
}

fn extract_content_text(update: &Value) -> Option<String> {
    if let Some(t) = update.pointer("/content/text").and_then(Value::as_str) {
        return Some(t.to_owned());
    }
    if let Some(arr) = update.get("content").and_then(Value::as_array) {
        let mut combined = String::new();
        for item in arr {
            if let Some(t) = item.pointer("/content/text").or_else(|| item.get("text")).and_then(Value::as_str) {
                combined.push_str(t);
            }
        }
        if !combined.is_empty() {
            return Some(combined);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHost {
        events: Vec<AgentEvent>,
        written: Vec<(PathBuf, String)>,
        approve: bool,
    }

    impl AcpHost for MockHost {
        fn emit(&mut self, event: AgentEvent) {
            self.events.push(event);
        }
        fn request_approval(
            &mut self,
            _call_id: &str,
            _tool_name: &str,
            _summary: &str,
            _diff: Option<String>,
            _is_edit: bool,
            _approval: ApprovalMode,
        ) -> ApprovalDecision {
            if self.approve {
                ApprovalDecision::Approve
            } else {
                ApprovalDecision::Reject { reason: Some("no".into()) }
            }
        }
        fn read_file(&mut self, _path: &Path) -> Result<String, String> {
            Ok("hello from editor".into())
        }
        fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String> {
            self.written.push((path.to_path_buf(), content.to_owned()));
            Ok(())
        }
    }

    #[test]
    fn drives_acp_handshake_streaming_plan_permission_and_fs() {
        let stream = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"sess-9\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"plan\",\"entries\":[{\"content\":\"Read file\",\"status\":\"in_progress\"}]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_thought_chunk\",\"content\":{\"type\":\"text\",\"text\":\"Analyzing...\"}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"session/request_permission\",\"params\":{\"toolCall\":{\"toolCallId\":\"tc-1\",\"title\":\"Edit note\",\"kind\":\"edit\"},\"options\":[{\"optionId\":\"allow_once\",\"kind\":\"allow_once\"}]}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":100,\"method\":\"fs/write_text_file\",\"params\":{\"path\":\"note.md\",\"content\":\"Updated\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"Done!\"}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}}\n",
        );

        let mut out = Vec::new();
        let cancel = AtomicBool::new(false);
        let mut host = MockHost { events: Vec::new(), written: Vec::new(), approve: true };
        let text = drive_acp_stream(
            BufReader::new(stream.as_bytes()),
            &mut out,
            Path::new("."),
            "Summarize",
            ApprovalMode::Ask,
            &cancel,
            &mut host,
        )
        .unwrap();

        assert_eq!(text, "Done!");
        assert_eq!(host.written.len(), 1);
        assert_eq!(host.written[0].1, "Updated");
        let sent = String::from_utf8(out).unwrap();
        assert!(sent.contains("\"method\":\"initialize\""));
        assert!(sent.contains("\"method\":\"session/new\""));
        assert!(sent.contains("\"optionId\":\"allow_once\""));
        assert!(host.events.iter().any(|e| matches!(e, AgentEvent::TodosUpdated(t) if t.len() == 1)));
        assert!(host.events.iter().any(|e| matches!(e, AgentEvent::ThoughtDelta(t) if t == "Analyzing...")));
    }

    #[test]
    fn acp_handles_malformed_lines_oversized_rejected_perm_fs_errors_eof_and_cancel() {
        struct ErrorHost {
            cancel_on_emit: Option<std::sync::Arc<AtomicBool>>,
        }
        impl AcpHost for ErrorHost {
            fn emit(&mut self, _: AgentEvent) {
                if let Some(flag) = &self.cancel_on_emit {
                    flag.store(true, Ordering::Release);
                }
            }
            fn request_approval(
                &mut self,
                _: &str,
                _: &str,
                _: &str,
                _: Option<String>,
                _: bool,
                _: ApprovalMode,
            ) -> ApprovalDecision {
                ApprovalDecision::Reject { reason: Some("denied".into()) }
            }
            fn read_file(&mut self, _: &Path) -> Result<String, String> {
                Err("read blocked".into())
            }
            fn write_file(&mut self, _: &Path, _: &str) -> Result<(), String> {
                Err("write blocked".into())
            }
        }

        // 1. Malformed / non-JSON chatter skipped, rejected permission sends cancelled, fs errors send -32000,
        // unknown method sends -32601.
        let stream = concat!(
            "CLI banner chatter not JSON\n",
            "{broken json line\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"s-2\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":50,\"method\":\"session/request_permission\",\"params\":{\"toolCall\":{\"toolCallId\":\"p1\",\"title\":\"Run\",\"kind\":\"shell\"},\"options\":[{\"optionId\":\"allow\",\"kind\":\"allow_once\"}]}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":51,\"method\":\"fs/read_text_file\",\"params\":{\"path\":\"a.txt\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":52,\"method\":\"fs/write_text_file\",\"params\":{\"path\":\"a.txt\",\"content\":\"x\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":53,\"method\":\"unknown/method\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}}\n",
        );
        let mut out = Vec::new();
        let cancel = AtomicBool::new(false);
        let mut host = ErrorHost { cancel_on_emit: None };
        let res = drive_acp_stream(
            BufReader::new(stream.as_bytes()),
            &mut out,
            Path::new("."),
            "go",
            ApprovalMode::Ask,
            &cancel,
            &mut host,
        )
        .unwrap();
        assert_eq!(res, "");
        let sent = String::from_utf8(out).unwrap();
        assert!(sent.contains("\"outcome\":\"cancelled\""), "{sent}");
        assert!(sent.contains("read blocked"), "{sent}");
        assert!(sent.contains("write blocked"), "{sent}");
        assert!(sent.contains("-32601"), "{sent}");

        // 2. Oversized RPC line (> MAX_RPC_LINE_BYTES) returns Acp size-limit error.
        let mut huge = vec![b'{'; MAX_RPC_LINE_BYTES + 16];
        huge.push(b'\n');
        let mut out = Vec::new();
        let err = drive_acp_stream(
            BufReader::new(huge.as_slice()),
            &mut out,
            Path::new("."),
            "go",
            ApprovalMode::Ask,
            &cancel,
            &mut host,
        )
        .unwrap_err();
        assert!(matches!(err, AgentError::Acp(ref m) if m.contains("size limit")), "{err:?}");

        // 3. Mid-stream EOF before response returns Acp error.
        let eof_stream = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n";
        let mut out = Vec::new();
        let err = drive_acp_stream(
            BufReader::new(eof_stream.as_bytes()),
            &mut out,
            Path::new("."),
            "go",
            ApprovalMode::Ask,
            &cancel,
            &mut host,
        )
        .unwrap_err();
        assert!(matches!(err, AgentError::Acp(ref m) if m.contains("closed unexpectedly")), "{err:?}");

        // 4. Mid-stream cancel during session/prompt sends `session/cancel` notification & returns Cancelled.
        let cancel_flag = std::sync::Arc::new(AtomicBool::new(false));
        let mut cancel_host = ErrorHost { cancel_on_emit: Some(std::sync::Arc::clone(&cancel_flag)) };
        let cancel_stream = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"sess-cancel\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"text\":\"partial\"}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{}}\n",
        );
        let mut out = Vec::new();
        let err = drive_acp_stream(
            BufReader::new(cancel_stream.as_bytes()),
            &mut out,
            Path::new("."),
            "go",
            ApprovalMode::Ask,
            &cancel_flag,
            &mut cancel_host,
        )
        .unwrap_err();
        assert!(matches!(err, AgentError::Cancelled));
        let sent = String::from_utf8(out).unwrap();
        assert!(sent.contains("\"method\":\"session/cancel\"") && sent.contains("sess-cancel"), "{sent}");
    }
}
