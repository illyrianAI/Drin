//! Unified ABI v1 message envelopes (see `docs/extensions/abi.md`).
//!
//! Request: `kind u8, version u8 (1), 0u16, meta_len u32 LE, meta (JSON object), payload (UTF-8 text)`.
//! Response: `status u8 (0 ok, 1 error), 0u8 x3, meta_len u32 LE, meta (JSON object or empty), payload`.
//! Bulk text travels in the payload, so large documents are never JSON-escaped.

use crate::PluginError;
use formats_core::{Diagnostic, Preview, Table};
use serde_json::{Map, Value};
use std::time::Duration;

pub const VERSION: u8 = 1;
pub const HEADER: usize = 8;
pub const MAX_DIAGNOSTICS: usize = 256;
pub const MAX_MESSAGE: usize = 512;
pub const MAX_CODEC_WARNINGS: usize = 16;
pub const MAX_CODEC_WARNING_BYTES: usize = 256;
pub const MAX_CODEC_TITLE_BYTES: usize = 256;
pub const MAX_TREE_DEPTH: usize = 64;
pub const MAX_TREE_NODES: usize = 100_000;
pub const MAX_TABLE_ROWS: usize = 10_000;
pub const MAX_TABLE_COLUMNS: usize = 1024;
pub const MAX_VIEW_ITEMS: usize = 2_000;
pub const MAX_VIEW_DEPTH: usize = 16;
pub const MAX_VIEW_ID_BYTES: usize = 64;
pub const MAX_VIEW_LABEL_BYTES: usize = 256;
pub const MAX_VIEW_DETAIL_BYTES: usize = 512;
pub const MAX_VIEW_BADGE_BYTES: usize = 64;
pub const MAX_VIEW_MARKDOWN_BYTES: usize = 512 * 1024;
pub const MAX_META_BYTES_DEFAULT: usize = 1024 * 1024;
/// Structural pre-scan depth limit (bounded before allocating JSON DOM).
const MAX_META_JSON_DEPTH: usize = MAX_TREE_DEPTH + 4;
/// Structural pre-scan token limit (accommodates bounded 10k-row tables while blocking JSON bombs).
const MAX_META_STRUCTURAL: usize = 250_000;

const KB: usize = 1024;
const MB: usize = 1024 * KB;

/// Splits a packed `(pointer << 32) | len` return value into `(pointer, length)`.
pub fn unpack(packed: i64) -> (u32, u32) {
    let bits = packed as u64;
    ((bits >> 32) as u32, bits as u32)
}

/// Packs `(pointer, length)` for `rp_call` return values.
pub fn pack(ptr: u32, len: u32) -> i64 {
    ((u64::from(ptr) << 32) | u64::from(len)) as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Activate = 1,
    Command = 2,
    Format = 3,
    Minify = 4,
    Validate = 5,
    Preview = 6,
    Complete = 7,
    Spell = 8,
    Status = 9,
    Outline = 10,
    Decode = 11,
    Encode = 12,
    ViewRender = 13,
    ViewAction = 14,
}

/// Host-enforced budgets for one call kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallLimits {
    pub max_input: usize,
    pub max_output: usize,
    pub max_meta_bytes: usize,
    pub fuel: u64,
    pub wall_timeout: Duration,
}

impl Kind {
    pub fn limits(self) -> CallLimits {
        let (max_input, max_output, max_meta_bytes, fuel, wall_ms) = match self {
            Kind::Activate => (64 * KB, 4 * KB, 4 * KB, 50_000_000, 2_000),
            Kind::Command => (4 * MB, 8 * MB, 4 * KB, 200_000_000, 5_000),
            Kind::Format | Kind::Minify => (4 * MB, 32 * MB, 4 * KB, 200_000_000, 5_000),
            Kind::Validate => (256 * KB, 64 * KB, 64 * KB, 50_000_000, 2_000),
            Kind::Preview => (256 * KB, 4 * MB, MB, 100_000_000, 2_000),
            Kind::Complete => (4 * KB, 16 * KB, 16 * KB, 10_000_000, 500),
            Kind::Spell => (64 * KB, 64 * KB, 64 * KB, 100_000_000, 1_000),
            Kind::Status => (256 * KB, KB, KB, 50_000_000, 500),
            Kind::Outline => (256 * KB, 256 * KB, 256 * KB, 50_000_000, 1_000),
            Kind::Decode => (32 * MB, 16 * MB, 64 * KB, 500_000_000, 15_000),
            Kind::Encode => (16 * MB, 32 * MB, 64 * KB, 500_000_000, 15_000),
            Kind::ViewRender => (256 * KB, MB, 512 * KB, 100_000_000, 2_000),
            Kind::ViewAction => (64 * KB, 64 * KB, 64 * KB, 100_000_000, 2_000),
        };
        CallLimits { max_input, max_output, max_meta_bytes, fuel, wall_timeout: Duration::from_millis(wall_ms) }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Activate => "activate",
            Kind::Command => "command",
            Kind::Format => "format",
            Kind::Minify => "minify",
            Kind::Validate => "validate",
            Kind::Preview => "preview",
            Kind::Complete => "complete",
            Kind::Spell => "spell",
            Kind::Status => "status",
            Kind::Outline => "outline",
            Kind::Decode => "decode",
            Kind::Encode => "encode",
            Kind::ViewRender => "view_render",
            Kind::ViewAction => "view_action",
        }
    }
}

/// The request header for `kind` with a meta of `meta_len` bytes.
pub fn request_header(kind: Kind, meta_len: u32) -> [u8; HEADER] {
    let m = meta_len.to_le_bytes();
    [kind as u8, VERSION, 0, 0, m[0], m[1], m[2], m[3]]
}

/// Splits a response header into `(ok, meta_len)`, checking it against the total output length.
pub fn parse_response_header(header: &[u8; HEADER], out_len: usize) -> Result<(bool, usize), PluginError> {
    let ok = match header[0] {
        0 => true,
        1 => false,
        _ => return Err(PluginError::BadOutput("unknown response status")),
    };
    if header[1..4] != [0, 0, 0] {
        return Err(PluginError::BadOutput("reserved response bytes are not zero"));
    }
    let meta_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if meta_len > out_len.saturating_sub(HEADER) {
        return Err(PluginError::BadOutput("response meta is longer than the response"));
    }
    Ok((ok, meta_len))
}

/// A decoded response: `meta` is a JSON object (empty meta reads as `{}`).
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub ok: bool,
    pub meta: Map<String, Value>,
    pub payload: String,
}

/// A decoded binary response (used by `Kind::Encode`).
#[derive(Debug, Clone, PartialEq)]
pub struct BinaryResponse {
    pub ok: bool,
    pub meta: Map<String, Value>,
    pub payload: Vec<u8>,
}

/// An error the extension reported itself (status 1). It does not disable the extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reported {
    pub message: String,
    pub line: Option<usize>,
    pub col: Option<usize>,
}

impl Reported {
    pub fn to_diagnostic(&self) -> Diagnostic {
        match (self.line, self.col) {
            (Some(l), c) => Diagnostic::at(self.message.clone(), l, c.unwrap_or(1)),
            _ => Diagnostic::new(self.message.clone()),
        }
    }
}

/// Single-pass linear pre-scanner blocking deep nesting or container/element bombs before `serde_json` allocates a DOM.
fn check_json_structure(bytes: &[u8], max_depth: usize, max_nodes: usize) -> Result<(), PluginError> {
    let mut in_string = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut nodes = 0usize;
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                nodes += 1;
                if depth > max_depth || nodes > max_nodes {
                    return Err(PluginError::BadOutput("response meta exceeds structure limit"));
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' | b':' => {
                nodes += 1;
                if nodes > max_nodes {
                    return Err(PluginError::BadOutput("response meta exceeds structure limit"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn parse_meta_bounded(bytes: &[u8], max_bytes: usize) -> Result<Map<String, Value>, PluginError> {
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    if bytes.len() > max_bytes {
        return Err(PluginError::BadOutput("response meta exceeds size limit"));
    }
    check_json_structure(bytes, MAX_META_JSON_DEPTH, MAX_META_STRUCTURAL)?;
    match serde_json::from_slice(bytes) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(PluginError::BadOutput("response meta is not a JSON object")),
    }
}

pub fn parse_meta(bytes: &[u8]) -> Result<Map<String, Value>, PluginError> {
    parse_meta_bounded(bytes, MAX_META_BYTES_DEFAULT)
}

fn text(map: &Map<String, Value>, key: &str, max: usize) -> Result<Option<String>, PluginError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.len() <= max => Ok(Some(s.chars().filter(|c| !c.is_control()).collect())),
        Some(_) => Err(PluginError::BadOutput("a text field is not a string or is too long")),
    }
}

fn position(map: &Map<String, Value>, key: &str) -> Result<Option<usize>, PluginError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|n| *n >= 1 && *n <= u32::MAX as u64)
            .map(|n| Some(n as usize))
            .ok_or(PluginError::BadOutput("a line or column is not a positive integer")),
    }
}

/// Splits an error response off: `Ok(Err(reported))` for status 1, `Ok(Ok(response))` otherwise.
pub fn reported(response: Response) -> Result<Result<Response, Reported>, PluginError> {
    if response.ok {
        return Ok(Ok(response));
    }
    Ok(Err(parse_reported(&response.meta)?))
}

/// Splits an error binary response off: `Ok(Err(reported))` for status 1, `Ok(Ok(response))` otherwise.
pub fn reported_binary(response: BinaryResponse) -> Result<Result<BinaryResponse, Reported>, PluginError> {
    if response.ok {
        return Ok(Ok(response));
    }
    Ok(Err(parse_reported(&response.meta)?))
}

fn parse_reported(m: &Map<String, Value>) -> Result<Reported, PluginError> {
    let message = text(m, "message", MAX_MESSAGE)?.unwrap_or_else(|| "the extension reported an error".into());
    Ok(Reported { message, line: position(m, "line")?, col: position(m, "col")? })
}

/// Decoded output from a binary document codec (`Kind::Decode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecDecodeOutcome {
    pub text: String,
    pub lossy: bool,
    pub warnings: Vec<String>,
    pub title: Option<String>,
}

pub fn decode_codec_decode(r: Response) -> Result<CodecDecodeOutcome, PluginError> {
    let lossy = match r.meta.get("lossy") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(PluginError::BadOutput("codec lossy flag is not a boolean")),
    };
    let warnings = match r.meta.get("warnings") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) if list.len() <= MAX_CODEC_WARNINGS => list
            .iter()
            .map(|item| match item {
                Value::String(s) if s.len() <= MAX_CODEC_WARNING_BYTES => {
                    Ok(s.chars().filter(|c| !c.is_control()).collect())
                }
                _ => Err(PluginError::BadOutput("codec warning is not a bounded string")),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(PluginError::BadOutput("codec warnings must be a bounded list")),
    };
    let title = text(&r.meta, "title", MAX_CODEC_TITLE_BYTES)?;
    Ok(CodecDecodeOutcome { text: r.payload, lossy, warnings, title })
}

/// What a command asked the host to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    Replace(String),
    Message(String),
    Nothing,
}

pub fn decode_command(r: Response) -> Result<CommandOutcome, PluginError> {
    match r.meta.get("action").and_then(Value::as_str) {
        Some("replace") => Ok(CommandOutcome::Replace(r.payload)),
        Some("message") => Ok(CommandOutcome::Message(text(&r.meta, "message", MAX_MESSAGE)?.unwrap_or_default())),
        Some("none") | None => Ok(CommandOutcome::Nothing),
        Some(_) => Err(PluginError::BadOutput("unknown command action")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub line: usize,
    pub col: usize,
    pub message: String,
}

pub fn decode_diagnostics(r: &Response) -> Result<Vec<Finding>, PluginError> {
    let Some(list) = r.meta.get("diagnostics") else { return Ok(Vec::new()) };
    let list = list.as_array().ok_or(PluginError::BadOutput("diagnostics is not a list"))?;
    if list.len() > MAX_DIAGNOSTICS {
        return Err(PluginError::BadOutput("more diagnostics than allowed"));
    }
    list.iter()
        .map(|d| {
            let d = d.as_object().ok_or(PluginError::BadOutput("a diagnostic is not an object"))?;
            let severity = match d.get("severity").and_then(Value::as_str) {
                Some("error") | None => Severity::Error,
                Some("warning") => Severity::Warning,
                Some("info") => Severity::Info,
                Some(_) => return Err(PluginError::BadOutput("unknown diagnostic severity")),
            };
            Ok(Finding {
                severity,
                line: position(d, "line")?.unwrap_or(1),
                col: position(d, "col")?.unwrap_or(1),
                message: text(d, "message", MAX_MESSAGE)?.unwrap_or_default(),
            })
        })
        .collect()
}

pub fn decode_preview(mut r: Response) -> Result<Preview, PluginError> {
    match r.meta.get("preview").and_then(Value::as_str) {
        None | Some("none") => Ok(Preview::None),
        Some("markdown") => Ok(Preview::Markdown(r.payload)),
        Some("tree") => {
            let tree = r.meta.remove("tree").unwrap_or(Value::Null);
            let mut nodes = 0;
            if !bounded(&tree, 0, &mut nodes) {
                return Err(PluginError::BadOutput("preview tree is too deep or too large"));
            }
            Ok(Preview::Tree(tree))
        }
        Some("table") => decode_table(r.meta).map(Preview::Table),
        Some(_) => Err(PluginError::BadOutput("unknown preview kind")),
    }
}

fn bounded(value: &Value, depth: usize, nodes: &mut usize) -> bool {
    *nodes += 1;
    if depth > MAX_TREE_DEPTH || *nodes > MAX_TREE_NODES {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().all(|v| bounded(v, depth + 1, nodes)),
        Value::Object(map) => map.values().all(|v| bounded(v, depth + 1, nodes)),
        _ => true,
    }
}

fn take_strings(value: Option<Value>) -> Result<Vec<String>, PluginError> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let Value::Array(list) = value else {
        return Err(PluginError::BadOutput("table row is not a list"));
    };
    if list.len() > MAX_TABLE_COLUMNS {
        return Err(PluginError::BadOutput("table has too many columns"));
    }
    list.into_iter()
        .map(|c| match c {
            Value::String(s) => Ok(s),
            _ => Err(PluginError::BadOutput("table cell is not text")),
        })
        .collect()
}

fn decode_table(mut meta: Map<String, Value>) -> Result<Table, PluginError> {
    let headers = take_strings(meta.remove("headers"))?;
    let rows = match meta.remove("rows") {
        None => Vec::new(),
        Some(Value::Array(rows)) if rows.len() <= MAX_TABLE_ROWS => {
            rows.into_iter().map(|r| take_strings(Some(r))).collect::<Result<Vec<_>, _>>()?
        }
        Some(_) => return Err(PluginError::BadOutput("table rows are not a list or are too many")),
    };
    let truncated = meta.get("truncated").and_then(Value::as_bool).unwrap_or(false);
    let columns = rows.iter().map(Vec::len).chain([headers.len()]).max().unwrap_or(0);
    Ok(Table { headers, rows, truncated, columns })
}

/// Optional document context serialized into request `meta` (omitting `None` fields so existing
/// ABI 1 guests ignore them transparently).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentMeta {
    pub filename: Option<String>,
    pub extension: Option<String>,
    pub language_id: Option<String>,
    pub caret_line: Option<u32>,
    pub caret_col: Option<u32>,
    pub selection_len: Option<u32>,
}

impl DocumentMeta {
    pub fn insert_into(&self, map: &mut Map<String, Value>) {
        if let Some(v) = &self.filename {
            map.insert("filename".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.extension {
            map.insert("extension".into(), Value::String(v.clone()));
        }
        if let Some(v) = &self.language_id {
            map.insert("language_id".into(), Value::String(v.clone()));
        }
        if let Some(v) = self.caret_line {
            map.insert("caret_line".into(), Value::from(v));
        }
        if let Some(v) = self.caret_col {
            map.insert("caret_col".into(), Value::from(v));
        }
        if let Some(v) = self.selection_len {
            map.insert("selection_len".into(), Value::from(v));
        }
    }
}

/// One node in a sandboxed extension [`ViewModel::Tree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewNode {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub action: Option<String>,
    pub children: Vec<ViewNode>,
}

/// One item in a sandboxed extension [`ViewModel::List`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewItem {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub badge: Option<String>,
    pub action: Option<String>,
}

/// One key/value row in a sandboxed extension [`ViewModel::KeyValue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewKv {
    pub key: String,
    pub value: String,
    pub action: Option<String>,
}

/// Declarative, host-rendered model returned by `Kind::ViewRender`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewModel {
    Tree(Vec<ViewNode>),
    List(Vec<ViewItem>),
    KeyValue(Vec<ViewKv>),
    Markdown(String),
    Empty(String),
}

fn required_text(map: &Map<String, Value>, key: &str, max: usize, what: &'static str) -> Result<String, PluginError> {
    match text(map, key, max)? {
        Some(s) if !s.is_empty() => Ok(s),
        _ => Err(PluginError::BadOutput(what)),
    }
}

fn decode_view_nodes(value: Option<&Value>, depth: usize, total: &mut usize) -> Result<Vec<ViewNode>, PluginError> {
    let Some(value) = value else { return Ok(Vec::new()) };
    if depth > MAX_VIEW_DEPTH {
        return Err(PluginError::BadOutput("view tree exceeds maximum depth"));
    }
    let list = value.as_array().ok_or(PluginError::BadOutput("view tree nodes must be a list"))?;
    let mut out = Vec::with_capacity(list.len().min(MAX_VIEW_ITEMS));
    for item in list {
        *total += 1;
        if *total > MAX_VIEW_ITEMS {
            return Err(PluginError::BadOutput("view tree exceeds maximum item count"));
        }
        let obj = item.as_object().ok_or(PluginError::BadOutput("view tree node is not an object"))?;
        let id = required_text(obj, "id", MAX_VIEW_ID_BYTES, "view node id is missing or too long")?;
        let label = required_text(obj, "label", MAX_VIEW_LABEL_BYTES, "view node label is missing or too long")?;
        let detail = text(obj, "detail", MAX_VIEW_DETAIL_BYTES)?;
        let action = text(obj, "action", MAX_VIEW_ID_BYTES)?;
        let children = decode_view_nodes(obj.get("children"), depth + 1, total)?;
        out.push(ViewNode { id, label, detail, action, children });
    }
    Ok(out)
}

pub fn decode_view_model(r: Response) -> Result<ViewModel, PluginError> {
    match r.meta.get("view").and_then(Value::as_str) {
        None | Some("empty") => Ok(ViewModel::Empty(text(&r.meta, "message", MAX_MESSAGE)?.unwrap_or_default())),
        Some("markdown") => {
            if r.payload.len() > MAX_VIEW_MARKDOWN_BYTES {
                return Err(PluginError::BadOutput("view markdown exceeds size limit"));
            }
            Ok(ViewModel::Markdown(r.payload))
        }
        Some("tree") => {
            let mut total = 0usize;
            let nodes = decode_view_nodes(r.meta.get("nodes"), 1, &mut total)?;
            Ok(ViewModel::Tree(nodes))
        }
        Some("list") => {
            let list = match r.meta.get("items") {
                None => &[][..],
                Some(Value::Array(items)) if items.len() <= MAX_VIEW_ITEMS => items.as_slice(),
                Some(_) => return Err(PluginError::BadOutput("view list is not a list or exceeds item limit")),
            };
            let items = list
                .iter()
                .map(|item| {
                    let obj = item.as_object().ok_or(PluginError::BadOutput("view list item is not an object"))?;
                    Ok(ViewItem {
                        id: required_text(obj, "id", MAX_VIEW_ID_BYTES, "view item id is missing or too long")?,
                        label: required_text(
                            obj,
                            "label",
                            MAX_VIEW_LABEL_BYTES,
                            "view item label is missing or too long",
                        )?,
                        detail: text(obj, "detail", MAX_VIEW_DETAIL_BYTES)?,
                        badge: text(obj, "badge", MAX_VIEW_BADGE_BYTES)?,
                        action: text(obj, "action", MAX_VIEW_ID_BYTES)?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ViewModel::List(items))
        }
        Some("key-value") => {
            let list = match r.meta.get("entries") {
                None => &[][..],
                Some(Value::Array(entries)) if entries.len() <= MAX_VIEW_ITEMS => entries.as_slice(),
                Some(_) => return Err(PluginError::BadOutput("view key-value entries exceed limit")),
            };
            let entries = list
                .iter()
                .map(|entry| {
                    let obj =
                        entry.as_object().ok_or(PluginError::BadOutput("view key-value entry is not an object"))?;
                    Ok(ViewKv {
                        key: required_text(obj, "key", MAX_VIEW_LABEL_BYTES, "view kv key is missing or too long")?,
                        value: text(obj, "value", MAX_VIEW_DETAIL_BYTES)?.unwrap_or_default(),
                        action: text(obj, "action", MAX_VIEW_ID_BYTES)?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ViewModel::KeyValue(entries))
        }
        Some(_) => Err(PluginError::BadOutput("unknown view model kind")),
    }
}

fn meta_with_doc(mut map: Map<String, Value>, doc: Option<&DocumentMeta>) -> String {
    if let Some(d) = doc {
        d.insert_into(&mut map);
    }
    Value::Object(map).to_string()
}

/// Request metas.
pub fn command_meta(id: &str) -> String {
    command_meta_with_doc(id, None)
}
pub fn command_meta_with_doc(id: &str, doc: Option<&DocumentMeta>) -> String {
    let mut map = Map::new();
    map.insert("id".into(), Value::String(id.to_owned()));
    meta_with_doc(map, doc)
}
pub fn format_meta(format: &str) -> String {
    format_meta_with_doc(format, None)
}
pub fn format_meta_with_doc(format: &str, doc: Option<&DocumentMeta>) -> String {
    let mut map = Map::new();
    map.insert("format".into(), Value::String(format.to_owned()));
    meta_with_doc(map, doc)
}
pub fn provider_meta(provider: &str) -> String {
    provider_meta_with_doc(provider, None)
}
pub fn provider_meta_with_doc(provider: &str, doc: Option<&DocumentMeta>) -> String {
    let mut map = Map::new();
    map.insert("provider".into(), Value::String(provider.to_owned()));
    meta_with_doc(map, doc)
}
pub fn complete_meta(provider: &str, prefix: &str) -> String {
    complete_meta_with_doc(provider, prefix, None)
}
pub fn complete_meta_with_doc(provider: &str, prefix: &str, doc: Option<&DocumentMeta>) -> String {
    let mut map = Map::new();
    map.insert("provider".into(), Value::String(provider.to_owned()));
    map.insert("prefix".into(), Value::String(prefix.to_owned()));
    meta_with_doc(map, doc)
}
pub fn activate_meta(settings: &Map<String, Value>) -> String {
    serde_json::json!({ "settings": settings }).to_string()
}
pub fn codec_meta(codec: &str, filename: Option<&str>) -> String {
    match filename {
        Some(name) => serde_json::json!({ "codec": codec, "filename": name }).to_string(),
        None => serde_json::json!({ "codec": codec }).to_string(),
    }
}
pub fn view_render_meta(view_id: &str, doc: Option<&DocumentMeta>) -> String {
    let mut map = Map::new();
    map.insert("view".into(), Value::String(view_id.to_owned()));
    meta_with_doc(map, doc)
}
pub fn view_action_meta(view_id: &str, action_id: &str, item_id: Option<&str>, doc: Option<&DocumentMeta>) -> String {
    let mut map = Map::new();
    map.insert("view".into(), Value::String(view_id.to_owned()));
    map.insert("action".into(), Value::String(action_id.to_owned()));
    if let Some(item) = item_id {
        map.insert("item".into(), Value::String(item.to_owned()));
    }
    meta_with_doc(map, doc)
}

pub use crate::abi_providers::{
    decode_completions, decode_outline, decode_spelling, decode_status, decode_status_rich, Completion, Misspelling,
    OutlineItem, StatusResponse, StatusTone,
};

#[cfg(test)]
#[path = "abi_tests.rs"]
mod tests;

#[cfg(test)]
mod view_and_meta_tests {
    use super::*;
    use serde_json::json;

    fn resp(meta: Value, payload: &str) -> Response {
        let Value::Object(meta) = meta else { panic!("meta must be object") };
        Response { ok: true, meta, payload: payload.into() }
    }

    #[test]
    fn document_meta_omits_none_fields_and_merges_cleanly() {
        assert_eq!(command_meta_with_doc("fmt", Some(&DocumentMeta::default())), r#"{"id":"fmt"}"#);
        let doc = DocumentMeta {
            filename: Some("main.rs".into()),
            extension: Some("rs".into()),
            language_id: Some("rust".into()),
            caret_line: Some(12),
            caret_col: Some(4),
            selection_len: Some(18),
        };
        let encoded = command_meta_with_doc("fmt", Some(&doc));
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(parsed["id"], "fmt");
        assert_eq!(parsed["filename"], "main.rs");
        assert_eq!(parsed["extension"], "rs");
        assert_eq!(parsed["language_id"], "rust");
        assert_eq!(parsed["caret_line"], 12);
        assert_eq!(parsed["caret_col"], 4);
        assert_eq!(parsed["selection_len"], 18);

        let vr = view_render_meta("todos", Some(&doc));
        let vr_parsed: Value = serde_json::from_str(&vr).unwrap();
        assert_eq!(vr_parsed["view"], "todos");
        assert_eq!(vr_parsed["filename"], "main.rs");

        let va = view_action_meta("todos", "jump", Some("item-1"), None);
        let va_parsed: Value = serde_json::from_str(&va).unwrap();
        assert_eq!(va_parsed["view"], "todos");
        assert_eq!(va_parsed["action"], "jump");
        assert_eq!(va_parsed["item"], "item-1");
        assert!(va_parsed.get("filename").is_none());
    }

    #[test]
    fn view_model_decodes_all_variants_and_enforces_bounds() {
        assert_eq!(decode_view_model(resp(json!({}), "")).unwrap(), ViewModel::Empty(String::new()));
        assert_eq!(
            decode_view_model(resp(json!({"view": "empty", "message": "Nothing here"}), "")).unwrap(),
            ViewModel::Empty("Nothing here".into())
        );
        assert_eq!(
            decode_view_model(resp(json!({"view": "markdown"}), "# Title")).unwrap(),
            ViewModel::Markdown("# Title".into())
        );
        let tree = decode_view_model(resp(
            json!({
                "view": "tree",
                "nodes": [{
                    "id": "root",
                    "label": "Root",
                    "detail": "1 child",
                    "action": "open",
                    "children": [{"id": "c1", "label": "Child"}]
                }]
            }),
            "",
        ))
        .unwrap();
        assert_eq!(
            tree,
            ViewModel::Tree(vec![ViewNode {
                id: "root".into(),
                label: "Root".into(),
                detail: Some("1 child".into()),
                action: Some("open".into()),
                children: vec![ViewNode {
                    id: "c1".into(),
                    label: "Child".into(),
                    detail: None,
                    action: None,
                    children: vec![],
                }],
            }])
        );
        let list = decode_view_model(resp(
            json!({
                "view": "list",
                "items": [{"id": "i1", "label": "TODO", "detail": "line 5", "badge": "warn", "action": "goto"}]
            }),
            "",
        ))
        .unwrap();
        assert_eq!(
            list,
            ViewModel::List(vec![ViewItem {
                id: "i1".into(),
                label: "TODO".into(),
                detail: Some("line 5".into()),
                badge: Some("warn".into()),
                action: Some("goto".into()),
            }])
        );
        let kv = decode_view_model(resp(
            json!({
                "view": "key-value",
                "entries": [{"key": "Words", "value": "42", "action": "copy"}]
            }),
            "",
        ))
        .unwrap();
        assert_eq!(
            kv,
            ViewModel::KeyValue(vec![ViewKv { key: "Words".into(), value: "42".into(), action: Some("copy".into()) }])
        );

        // Depth limit: MAX_VIEW_DEPTH + 1 fails
        let mut deep = json!({"id": "leaf", "label": "Leaf"});
        for i in 0..MAX_VIEW_DEPTH {
            deep = json!({"id": format!("n{i}"), "label": "N", "children": [deep]});
        }
        assert!(decode_view_model(resp(json!({"view": "tree", "nodes": [deep]}), "")).is_err());

        // Item count limit: MAX_VIEW_ITEMS + 1 fails
        let too_many_list: Vec<Value> =
            (0..=MAX_VIEW_ITEMS).map(|i| json!({"id": format!("i{i}"), "label": "x"})).collect();
        assert!(decode_view_model(resp(json!({"view": "list", "items": too_many_list}), "")).is_err());

        let too_many_tree: Vec<Value> =
            (0..=MAX_VIEW_ITEMS).map(|i| json!({"id": format!("n{i}"), "label": "x"})).collect();
        assert!(decode_view_model(resp(json!({"view": "tree", "nodes": too_many_tree}), "")).is_err());

        // Unknown kind & oversized markdown fail
        assert!(decode_view_model(resp(json!({"view": "canvas"}), "")).is_err());
        assert!(decode_view_model(resp(json!({"view": "markdown"}), &"x".repeat(MAX_VIEW_MARKDOWN_BYTES + 1))).is_err());
    }
}
