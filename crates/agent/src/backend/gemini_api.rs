//! Native pure-Rust HTTPS Gemini API backend (`ureq` + `rustls`), supporting SSE streaming,
//! function calling, thinking/thought blocks, Google Search grounding, and live model discovery.

use super::{AgentBackend, ModelToolCall, StreamDelta, TurnMessage, TurnRequest, TurnResponse};
use crate::{
    error::AgentError,
    types::{GroundingSource, ModelInfo, TokenUsage},
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: u64 = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

pub struct GeminiApiBackend {
    api_key: String,
    base_url: String,
    http: ureq::Agent,
    next_call_seq: u64,
}

impl GeminiApiBackend {
    pub fn new(api_key: String) -> Self {
        Self::with_base_url(api_key, DEFAULT_BASE_URL.to_owned())
    }

    pub fn with_base_url(api_key: String, base_url: String) -> Self {
        let config = ureq::config::Config::builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            .build();
        Self { api_key, base_url, http: ureq::Agent::new_with_config(config), next_call_seq: 1 }
    }

    fn alloc_call_id(&mut self) -> String {
        let seq = self.next_call_seq;
        self.next_call_seq = self.next_call_seq.saturating_add(1);
        format!("call-{seq}")
    }
}

impl AgentBackend for GeminiApiBackend {
    fn stream_turn(
        &mut self,
        req: &TurnRequest,
        cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<TurnResponse, AgentError> {
        if self.api_key.trim().is_empty() {
            return Err(AgentError::MissingApiKey);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }

        let model = normalize_model_id(&req.model)?;
        let url = format!("{}/models/{model}:streamGenerateContent?alt=sse", self.base_url.trim_end_matches('/'));
        let body = build_generate_request_body(req);
        let payload = serde_json::to_vec(&body).map_err(|e| AgentError::Config(e.to_string()))?;

        let response = self
            .http
            .post(&url)
            .header("x-goog-api-key", &self.api_key)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .send(payload.as_slice())
            .map_err(|e| AgentError::Transport(sanitize_error(&e.to_string(), &self.api_key)))?;

        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let text = read_capped_string(response.into_body().into_reader(), MAX_ERROR_BODY_BYTES);
            return Err(classify_http_error(status, &text, &self.api_key));
        }

        let reader = BufReader::new(response.into_body().into_reader());
        parse_sse_stream(reader, cancel, &mut || self.alloc_call_id(), on_delta)
    }

    fn list_models(&mut self, cancel: &AtomicBool) -> Result<Vec<ModelInfo>, AgentError> {
        if self.api_key.trim().is_empty() {
            return Err(AgentError::MissingApiKey);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        let url = format!("{}/models?pageSize=100", self.base_url.trim_end_matches('/'));
        let response = self
            .http
            .get(&url)
            .header("x-goog-api-key", &self.api_key)
            .call()
            .map_err(|e| AgentError::Transport(sanitize_error(&e.to_string(), &self.api_key)))?;

        let status = response.status().as_u16();
        let text = read_capped_string(response.into_body().into_reader(), 1024 * 1024);
        if !(200..300).contains(&status) {
            return Err(classify_http_error(status, &text, &self.api_key));
        }
        parse_models_list(&text)
    }
}

pub fn normalize_model_id(raw: &str) -> Result<String, AgentError> {
    let trimmed = raw.trim().strip_prefix("models/").unwrap_or(raw.trim());
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(AgentError::Config(format!("invalid Gemini model id `{raw}`")));
    }
    Ok(trimmed.to_owned())
}

pub fn build_generate_request_body(req: &TurnRequest) -> Value {
    let mut contents = Vec::with_capacity(req.messages.len());
    for msg in &req.messages {
        match msg {
            TurnMessage::User(text) => {
                contents.push(json!({ "role": "user", "parts": [{ "text": text }] }));
            }
            TurnMessage::Model { text, thought, tool_calls } => {
                let mut parts = Vec::new();
                if !thought.is_empty() {
                    parts.push(json!({ "text": thought, "thought": true }));
                }
                if !text.is_empty() {
                    parts.push(json!({ "text": text }));
                }
                for call in tool_calls {
                    let mut part = json!({
                        "functionCall": { "name": call.name, "args": call.args }
                    });
                    if let (Some(sig), Some(obj)) = (&call.thought_signature, part.as_object_mut()) {
                        obj.insert("thoughtSignature".into(), Value::String(sig.clone()));
                    }
                    parts.push(part);
                }
                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            TurnMessage::ToolResponses(outputs) => {
                let parts: Vec<Value> = outputs
                    .iter()
                    .map(|out| {
                        let response = if out.is_error {
                            json!({ "error": out.content })
                        } else {
                            json!({ "output": out.content })
                        };
                        json!({
                            "functionResponse": {
                                "name": out.name,
                                "response": response,
                            }
                        })
                    })
                    .collect();
                if !parts.is_empty() {
                    contents.push(json!({ "role": "user", "parts": parts }));
                }
            }
        }
    }

    let mut body = json!({ "contents": contents });
    let Some(root) = body.as_object_mut() else {
        return body;
    };

    if !req.system_prompt.trim().is_empty() {
        root.insert("systemInstruction".into(), json!({ "parts": [{ "text": req.system_prompt }] }));
    }

    let mut tools = Vec::new();
    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| json!({ "name": t.name, "description": t.description, "parameters": t.parameters }))
            .collect();
        tools.push(json!({ "functionDeclarations": decls }));
    }
    if req.search_grounding {
        tools.push(json!({ "googleSearch": {} }));
    }
    if !tools.is_empty() {
        root.insert("tools".into(), Value::Array(tools));
    }

    let mut gen_cfg = serde_json::Map::new();
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".into(), json!(temp));
    }
    if req.thinking {
        gen_cfg.insert("thinkingConfig".into(), json!({ "includeThoughts": true }));
    }
    if !gen_cfg.is_empty() {
        root.insert("generationConfig".into(), Value::Object(gen_cfg));
    }
    body
}

/// Parses a Gemini `streamGenerateContent?alt=sse` stream into incremental [`StreamDelta`] events.
pub fn parse_sse_stream<R: BufRead>(
    mut reader: R,
    cancel: &AtomicBool,
    alloc_id: &mut dyn FnMut() -> String,
    on_delta: &mut dyn FnMut(StreamDelta),
) -> Result<TurnResponse, AgentError> {
    let mut response = TurnResponse::default();
    let mut raw_buf = Vec::new();
    let mut data_buf = String::new();

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        let read = read_bounded_line(&mut reader, &mut raw_buf, MAX_SSE_LINE_BYTES)?;
        if read == 0 {
            if !data_buf.trim().is_empty() {
                apply_sse_json(&data_buf, alloc_id, &mut response, on_delta)?;
            }
            break;
        }
        let line = String::from_utf8_lossy(&raw_buf);
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data_buf.trim().is_empty() {
                apply_sse_json(&data_buf, alloc_id, &mut response, on_delta)?;
                data_buf.clear();
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("data:") {
            let chunk = rest.trim_start();
            if chunk == "[DONE]" {
                data_buf.clear();
                break;
            }
            if data_buf.len().saturating_add(chunk.len()).saturating_add(1) > MAX_SSE_LINE_BYTES {
                return Err(AgentError::Transport("SSE frame exceeded size limit".into()));
            }
            if !data_buf.is_empty() {
                data_buf.push('\n');
            }
            data_buf.push_str(chunk);
        }
    }

    Ok(response)
}

fn read_bounded_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, max_bytes: usize) -> Result<usize, AgentError> {
    buf.clear();
    loop {
        let avail = reader.fill_buf().map_err(|e| AgentError::Transport(e.to_string()))?;
        if avail.is_empty() {
            return Ok(buf.len());
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if buf.len().saturating_add(chunk_len) > max_bytes {
                reader.consume(chunk_len);
                return Err(AgentError::Transport("SSE frame exceeded size limit".into()));
            }
            buf.extend_from_slice(&avail[..chunk_len]);
            reader.consume(chunk_len);
            return Ok(buf.len());
        }
        let len = avail.len();
        if buf.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            return Err(AgentError::Transport("SSE frame exceeded size limit".into()));
        }
        buf.extend_from_slice(avail);
        reader.consume(len);
    }
}

fn apply_sse_json(
    raw: &str,
    alloc_id: &mut dyn FnMut() -> String,
    out: &mut TurnResponse,
    on_delta: &mut dyn FnMut(StreamDelta),
) -> Result<(), AgentError> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| AgentError::Transport(format!("Invalid Gemini JSON chunk: {e}")))?;

    if let Some(err) = val.get("error") {
        let code = err.get("code").and_then(Value::as_u64).unwrap_or(500) as u16;
        let msg = err.get("message").and_then(Value::as_str).unwrap_or("Unknown Gemini error").to_owned();
        return Err(AgentError::Api { status: code, message: msg });
    }

    if let Some(usage) = val.get("usageMetadata") {
        let parsed = TokenUsage {
            prompt_tokens: usage.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0),
            output_tokens: usage.get("candidatesTokenCount").and_then(Value::as_u64).unwrap_or(0),
            thinking_tokens: usage.get("thoughtsTokenCount").and_then(Value::as_u64).unwrap_or(0),
        };
        if parsed.prompt_tokens > 0 || parsed.output_tokens > 0 || parsed.thinking_tokens > 0 {
            out.usage = parsed;
            on_delta(StreamDelta::Usage(parsed));
        }
    }

    let Some(candidates) = val.get("candidates").and_then(Value::as_array) else {
        return Ok(());
    };
    let Some(first) = candidates.first() else {
        return Ok(());
    };

    if let Some(parts) = first.pointer("/content/parts").and_then(Value::as_array) {
        for part in parts {
            let is_thought = part.get("thought").and_then(Value::as_bool).unwrap_or(false);
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    if is_thought {
                        out.thought.push_str(text);
                        on_delta(StreamDelta::Thought(text.to_owned()));
                    } else {
                        out.text.push_str(text);
                        on_delta(StreamDelta::Text(text.to_owned()));
                    }
                }
            }
            if let Some(fc) = part.get("functionCall") {
                if let Some(name) = fc.get("name").and_then(Value::as_str) {
                    let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                    let thought_signature = part.get("thoughtSignature").and_then(Value::as_str).map(str::to_owned);
                    let call = ModelToolCall { id: alloc_id(), name: name.to_owned(), args, thought_signature };
                    out.tool_calls.push(call.clone());
                    on_delta(StreamDelta::ToolCall(call));
                }
            }
        }
    }

    if let Some(chunks) = first.pointer("/groundingMetadata/groundingChunks").and_then(Value::as_array) {
        let mut new_sources = Vec::new();
        for chunk in chunks {
            if let Some(web) = chunk.get("web") {
                let uri = web.get("uri").and_then(Value::as_str).unwrap_or("").trim();
                if uri.is_empty() {
                    continue;
                }
                let title = web.get("title").and_then(Value::as_str).unwrap_or(uri).trim();
                let src = GroundingSource { title: title.to_owned(), uri: uri.to_owned() };
                if !out.sources.contains(&src) {
                    out.sources.push(src.clone());
                    new_sources.push(src);
                }
            }
        }
        if !new_sources.is_empty() {
            on_delta(StreamDelta::Sources(new_sources));
        }
    }

    Ok(())
}

pub fn parse_models_list(raw: &str) -> Result<Vec<ModelInfo>, AgentError> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| AgentError::Transport(format!("Invalid models JSON: {e}")))?;
    let Some(arr) = val.get("models").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in arr {
        let supports_gen = item
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .is_some_and(|m| m.iter().any(|v| v.as_str() == Some("generateContent")));
        if !supports_gen {
            continue;
        }
        let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
        let id = name.strip_prefix("models/").unwrap_or(name).to_owned();
        if !id.starts_with("gemini-")
            || id.starts_with("gemini-1.")
            || id.starts_with("gemini-2.")
            || id == "gemini-4-argon"
        {
            continue;
        }
        let display_name = item.get("displayName").and_then(Value::as_str).unwrap_or(&id).to_owned();
        let description = item.get("description").and_then(Value::as_str).unwrap_or("").chars().take(120).collect();
        out.push(ModelInfo { id, display_name, description });
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(out)
}

fn read_capped_string(reader: impl Read, cap: u64) -> String {
    let mut buf = Vec::new();
    let _ = reader.take(cap).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn classify_http_error(status: u16, body: &str, api_key: &str) -> AgentError {
    let parsed_msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| {
            let trimmed = body.trim();
            if trimmed.is_empty() {
                format!("HTTP {status}")
            } else {
                trimmed.chars().take(240).collect()
            }
        });
    let message = sanitize_error(&parsed_msg, api_key);
    match status {
        401 | 403 => AgentError::Auth { status, message },
        429 => AgentError::RateLimited { status, message },
        _ => AgentError::Api { status, message },
    }
}

fn sanitize_error(msg: &str, api_key: &str) -> String {
    if api_key.is_empty() {
        msg.to_owned()
    } else {
        msg.replace(api_key, "[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::ToolDeclaration;

    #[test]
    fn parses_sse_thinking_text_tool_calls_grounding_and_usage() {
        let sse = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Thinking...\",\"thought\":true}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hello \"},{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"README.md\"}},\"thoughtSignature\":\"sig-1\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"world!\"}]},\"groundingMetadata\":{\"groundingChunks\":[{\"web\":{\"title\":\"Docs\",\"uri\":\"https://example.com\"}}]}}],\"usageMetadata\":{\"promptTokenCount\":120,\"candidatesTokenCount\":45,\"thoughtsTokenCount\":30}}\n\n",
        );
        let cancel = AtomicBool::new(false);
        let mut seq = 0u64;
        let mut deltas = Vec::new();
        let res = parse_sse_stream(
            BufReader::new(sse.as_bytes()),
            &cancel,
            &mut || {
                seq += 1;
                format!("c-{seq}")
            },
            &mut |d| deltas.push(d),
        )
        .unwrap();

        assert_eq!(res.thought, "Thinking...");
        assert_eq!(res.text, "Hello world!");
        assert_eq!(res.tool_calls.len(), 1);
        assert_eq!(res.tool_calls[0].name, "read_file");
        assert_eq!(res.tool_calls[0].thought_signature.as_deref(), Some("sig-1"));
        assert_eq!(res.sources.len(), 1);
        assert_eq!(res.sources[0].title, "Docs");
        assert_eq!(res.usage.prompt_tokens, 120);
        assert_eq!(res.usage.output_tokens, 45);
        assert_eq!(res.usage.thinking_tokens, 30);
        assert!(deltas.len() >= 5);
    }

    #[test]
    fn builds_request_preserving_thought_signature_and_grounding() {
        let req = TurnRequest {
            model: "gemini-2.5-pro".into(),
            system_prompt: "Be helpful.".into(),
            messages: vec![
                TurnMessage::User("Check README".into()),
                TurnMessage::Model {
                    text: String::new(),
                    thought: "Checking file".into(),
                    tool_calls: vec![ModelToolCall {
                        id: "c1".into(),
                        name: "read_file".into(),
                        args: json!({"path": "README.md"}),
                        thought_signature: Some("opaque-sig".into()),
                    }],
                },
            ],
            tools: vec![ToolDeclaration {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({"type": "OBJECT", "properties": {}}),
            }],
            thinking: true,
            search_grounding: true,
            temperature: Some(0.2),
        };
        let body = build_generate_request_body(&req);
        assert_eq!(body.pointer("/contents/1/parts/1/thoughtSignature").and_then(Value::as_str), Some("opaque-sig"));
        assert_eq!(
            body.pointer("/generationConfig/thinkingConfig/includeThoughts").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(body.pointer("/tools").and_then(Value::as_array).map(Vec::len), Some(2));
    }

    #[test]
    fn parses_models_list_and_sanitizes_api_key() {
        let raw = r#"{"models":[
            {"name":"models/gemini-4-hydrogen","displayName":"Gemini 4 Hydrogen","supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-2.5-pro","displayName":"Legacy 2.5","supportedGenerationMethods":["generateContent"]},
            {"name":"models/embedding-001","displayName":"Embed","supportedGenerationMethods":["embedContent"]}
        ]}"#;
        let models = parse_models_list(raw).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gemini-4-hydrogen");

        let err = classify_http_error(401, r#"{"error":{"message":"bad key AIzaSecret123"}}"#, "AIzaSecret123");
        assert!(matches!(err, AgentError::Auth { status: 401, .. }));
        assert!(!err.to_string().contains("AIzaSecret123"));
        assert!(err.to_string().contains("[REDACTED]"));
    }

    #[test]
    fn cancels_mid_stream() {
        let sse = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]}}]}\n\n";
        let cancel = AtomicBool::new(true);
        let res = parse_sse_stream(BufReader::new(sse.as_bytes()), &cancel, &mut || "c1".into(), &mut |_| {});
        assert!(matches!(res, Err(AgentError::Cancelled)));
    }

    #[test]
    fn normalize_model_id_rejects_injection_and_invalid_characters() {
        assert_eq!(normalize_model_id("gemini-4-hydrogen").unwrap(), "gemini-4-hydrogen");
        assert_eq!(normalize_model_id("  models/gemini-3.8-flash  ").unwrap(), "gemini-3.8-flash");
        let too_long = "a".repeat(129);
        for bad in [
            "",
            "   ",
            "models/",
            "../other",
            "gemini?key=leak",
            "gemini#frag",
            "gemini/sub",
            "gemini space",
            "gemini\nheader: x",
            &too_long,
        ] {
            assert!(normalize_model_id(bad).is_err(), "expected normalize_model_id to reject {bad:?}");
        }
    }

    #[test]
    fn sse_and_models_parser_handle_malformed_overflow_errors_done_and_redaction() {
        let cancel = AtomicBool::new(false);

        // Malformed / truncated JSON chunk returns Transport error.
        let bad_sse = "data: {\"candidates\":[{\"content\":\n\n";
        let err = parse_sse_stream(BufReader::new(bad_sse.as_bytes()), &cancel, &mut || "c1".into(), &mut |_| {})
            .unwrap_err();
        assert!(matches!(err, AgentError::Transport(_)), "{err:?}");

        // Oversized SSE line (> MAX_SSE_LINE_BYTES) rejected without unbounded allocation.
        let mut oversized = b"data: ".to_vec();
        oversized.extend(std::iter::repeat_n(b'x', MAX_SSE_LINE_BYTES + 32));
        oversized.push(b'\n');
        let err = parse_sse_stream(BufReader::new(oversized.as_slice()), &cancel, &mut || "c1".into(), &mut |_| {})
            .unwrap_err();
        assert!(matches!(err, AgentError::Transport(ref m) if m.contains("size limit")), "{err:?}");

        // Embedded SSE error object propagates as AgentError::Api.
        let api_err_sse = "data: {\"error\":{\"code\":503,\"message\":\"overloaded\"}}\n\n";
        let err = parse_sse_stream(BufReader::new(api_err_sse.as_bytes()), &cancel, &mut || "c1".into(), &mut |_| {})
            .unwrap_err();
        assert!(matches!(err, AgentError::Api { status: 503, ref message } if message == "overloaded"));

        // `data: [DONE]` terminates cleanly even if garbage follows.
        let done_sse =
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]}}]}\n\ndata: [DONE]\ndata: {bad\n\n";
        let res =
            parse_sse_stream(BufReader::new(done_sse.as_bytes()), &cancel, &mut || "c1".into(), &mut |_| {}).unwrap();
        assert_eq!(res.text, "ok");

        // HTTP error classification & API key redaction across 403 / 429 / 500 plain-text bodies.
        let key = "AIzaSuperSecretKey999";
        let e429 = classify_http_error(429, &format!("Quota exceeded for key={key}"), key);
        assert!(matches!(e429, AgentError::RateLimited { status: 429, .. }));
        assert!(!e429.to_string().contains(key) && e429.to_string().contains("[REDACTED]"));

        let e500 = classify_http_error(500, "", key);
        assert!(matches!(e500, AgentError::Api { status: 500, ref message } if message == "HTTP 500"));

        // Malformed JSON in parse_models_list returns Transport error; argon/legacy filtered out.
        assert!(matches!(parse_models_list("{not-json"), Err(AgentError::Transport(_))));
        let filtered = parse_models_list(
            r#"{"models":[
                {"name":"models/gemini-4-argon","supportedGenerationMethods":["generateContent"]},
                {"name":"models/gemini-1.5-pro","supportedGenerationMethods":["generateContent"]},
                {"name":"models/gemini-4-carbon","displayName":"Carbon","supportedGenerationMethods":["generateContent"]}
            ]}"#,
        )
        .unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "gemini-4-carbon");
    }
}
