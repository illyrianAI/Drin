//! The guest side of ABI v1, without `unsafe`: `rp_alloc` hands the host a pointer into a buffer this module owns,
//! `rp_call` reads that buffer back, dispatches to the extension and returns a pointer into an output buffer it
//! also owns. Every malformed request is answered with an error response, never a trap.

use crate::{
    CommandResult, Completion, Context, DecodeResult, Diagnostic, DocumentMeta, Error, Extension, Json, Misspelling,
    OutlineItem, Preview, Settings, Severity, Status, StatusTone, ViewItem, ViewKv, ViewModel, ViewNode,
};
use std::{any::Any, cell::RefCell};

const KIND_ACTIVATE: u8 = 1;
const KIND_COMMAND: u8 = 2;
const KIND_FORMAT: u8 = 3;
const KIND_MINIFY: u8 = 4;
const KIND_VALIDATE: u8 = 5;
const KIND_PREVIEW: u8 = 6;
const KIND_COMPLETE: u8 = 7;
const KIND_SPELL: u8 = 8;
const KIND_STATUS: u8 = 9;
const KIND_OUTLINE: u8 = 10;
const KIND_DECODE: u8 = 11;
const KIND_ENCODE: u8 = 12;
const KIND_VIEW_RENDER: u8 = 13;
const KIND_VIEW_ACTION: u8 = 14;

#[derive(Default)]
struct Guest {
    input: Vec<u8>,
    output: Vec<u8>,
    instance: Option<Box<dyn Any>>,
}

thread_local! {
    static GUEST: RefCell<Guest> = RefCell::new(Guest::default());
}

fn address(bytes: &[u8]) -> i32 {
    bytes.as_ptr() as usize as i32
}

/// `rp_alloc`: a zeroed buffer of `len` bytes for the next request. Releases the previous output first
/// so WASM linear memory reuses freed pages instead of ratcheting to `old_output + new_input`.
pub fn alloc(len: i32) -> i32 {
    GUEST.with(|g| {
        let mut g = g.borrow_mut();
        g.output.clear();
        g.output.shrink_to_fit();
        let n = usize::try_from(len).unwrap_or(0);
        g.input.clear();
        if g.input.capacity() > n.saturating_mul(2).max(64 * 1024) {
            g.input.shrink_to(n);
        }
        g.input.resize(n, 0);
        address(&g.input)
    })
}

/// `rp_call`: handles the request the host wrote into the buffer from `alloc`.
pub fn call<T: Extension>(ptr: i32, len: i32) -> i64 {
    GUEST.with(|g| {
        let mut g = g.borrow_mut();
        let mut input = std::mem::take(&mut g.input);
        let valid = address(&input) == ptr && usize::try_from(len).ok() == Some(input.len());
        let mut instance = g.instance.take().and_then(|b| b.downcast::<T>().ok()).unwrap_or_default();
        let reply = if valid {
            #[cfg(target_arch = "wasm32")]
            let mut cx = Context::new_wasm();
            #[cfg(not(target_arch = "wasm32"))]
            let mut host = crate::FakeHost::default();
            #[cfg(not(target_arch = "wasm32"))]
            let mut cx = Context::new(&mut host);
            dispatch(&mut *instance, &input, &mut cx)
        } else {
            (false, error_meta(&Error::new("request buffer mismatch")), Vec::new())
        };
        // Release large request buffers before allocating the response envelope so peak linear memory
        // stays at `input + payload` rather than `input + payload + output`, while keeping small
        // buffers warm for frequent provider calls.
        if input.capacity() <= 64 * 1024 {
            input.clear();
            g.input = input;
        } else {
            drop(input);
        }
        g.instance = Some(instance);
        let (ok, meta, payload) = reply;
        g.output = response_bytes(ok, &meta, &payload);
        (i64::from(address(&g.output) as u32) << 32) | g.output.len() as i64
    })
}

/// Handles one request envelope and builds the response envelope (pure; tested natively).
#[cfg_attr(not(test), allow(dead_code))]
pub fn handle<T: Extension>(ext: &mut T, request: &[u8], cx: &mut Context) -> Vec<u8> {
    let (ok, meta, payload) = dispatch(ext, request, cx);
    response_bytes(ok, &meta, &payload)
}

fn dispatch<T: Extension>(ext: &mut T, request: &[u8], cx: &mut Context) -> (bool, Json, Vec<u8>) {
    let Some((kind, meta, raw_payload)) = parse(request) else {
        return (false, error_meta(&Error::new("malformed request")), Vec::new());
    };
    cx.set_document_meta(parse_doc_meta(&meta));
    let id = |key: &str| meta.get(key).and_then(Json::as_str).unwrap_or("");
    if kind == KIND_DECODE {
        return match ext.decode(id("codec"), raw_payload, cx) {
            Ok(decoded) => {
                let (m, text) = decode_result(decoded);
                (true, m, text.into_bytes())
            }
            Err(e) => (false, error_meta(&e), Vec::new()),
        };
    }
    let Ok(payload) = std::str::from_utf8(raw_payload) else {
        return (false, error_meta(&Error::new("malformed request: payload is not UTF-8")), Vec::new());
    };
    if kind == KIND_ENCODE {
        return match ext.encode(id("codec"), payload, cx) {
            Ok(bytes) => (true, Json::Object(Vec::new()), bytes),
            Err(e) => (false, error_meta(&e), Vec::new()),
        };
    }
    let result = match kind {
        KIND_ACTIVATE => {
            let settings = Settings(meta.get("settings").cloned().unwrap_or(Json::Object(Vec::new())));
            ext.activate(&settings, cx).map(|()| (Json::Object(Vec::new()), String::new()))
        }
        KIND_COMMAND => match ext.command(id("id"), payload, cx) {
            CommandResult::Replace(text) => Ok((meta_of([("action", "replace".into())]), text)),
            CommandResult::Message(m) => {
                Ok((meta_of([("action", "message".into()), ("message", m.into())]), String::new()))
            }
            CommandResult::Nothing => Ok((meta_of([("action", "none".into())]), String::new())),
            CommandResult::Error(e) => Err(e),
        },
        KIND_FORMAT => ext.format(id("format"), payload, cx).map(|t| (Json::Object(Vec::new()), t)),
        KIND_MINIFY => ext.minify(id("format"), payload, cx).map(|t| (Json::Object(Vec::new()), t)),
        KIND_VALIDATE => {
            let list = ext.validate(id("format"), payload, cx).iter().take(256).map(diagnostic).collect();
            Ok((meta_of([("diagnostics", Json::Array(list))]), String::new()))
        }
        KIND_PREVIEW => ext.preview(id("format"), payload, cx).map(preview),
        KIND_COMPLETE => {
            let items = ext.complete(id("provider"), id("prefix"), payload, cx);
            Ok((meta_of([("items", Json::Array(items.iter().take(64).map(completion).collect()))]), String::new()))
        }
        KIND_SPELL => {
            let words: Vec<&str> = payload.split('\n').filter(|w| !w.is_empty()).take(256).collect();
            let found = ext.spell(id("provider"), &words, cx);
            Ok((
                meta_of([("misspelled", Json::Array(found.iter().take(256).map(misspelling).collect()))]),
                String::new(),
            ))
        }
        KIND_STATUS => {
            let status_json = match ext.status_rich(id("provider"), payload, cx) {
                Some(s) => status_meta(s),
                None => meta_of([("text", "".into())]),
            };
            Ok((status_json, String::new()))
        }
        KIND_OUTLINE => {
            let items = ext.outline(id("provider"), payload, cx);
            Ok((meta_of([("items", Json::Array(items.iter().take(2000).map(outline_item).collect()))]), String::new()))
        }
        KIND_VIEW_RENDER => ext.view_render(id("view"), payload, cx).map(view_model),
        KIND_VIEW_ACTION => {
            let item = meta.get("item").and_then(Json::as_str);
            match ext.view_action(id("view"), id("action"), item, payload, cx) {
                CommandResult::Replace(text) => Ok((meta_of([("action", "replace".into())]), text)),
                CommandResult::Message(m) => {
                    Ok((meta_of([("action", "message".into()), ("message", m.into())]), String::new()))
                }
                CommandResult::Nothing => Ok((meta_of([("action", "none".into())]), String::new())),
                CommandResult::Error(e) => Err(e),
            }
        }
        _ => Err(Error::new(format!("unknown request kind {kind}"))),
    };
    match result {
        Ok((meta, payload)) => (true, meta, payload.into_bytes()),
        Err(e) => (false, error_meta(&e), Vec::new()),
    }
}

fn parse(request: &[u8]) -> Option<(u8, Json, &[u8])> {
    let header = request.get(..8)?;
    if header[1] != 1 {
        return None;
    }
    let meta_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let meta_end = 8usize.checked_add(meta_len)?;
    let meta = std::str::from_utf8(request.get(8..meta_end)?).ok()?;
    let meta = if meta.is_empty() { Json::Object(Vec::new()) } else { Json::parse(meta)? };
    let payload = request.get(meta_end..)?;
    Some((header[0], meta, payload))
}

fn meta_of<const N: usize>(pairs: [(&str, Json); N]) -> Json {
    Json::object(pairs)
}

fn error_meta(e: &Error) -> Json {
    let mut pairs = vec![("message".to_owned(), Json::from(e.message.as_str()))];
    if let Some(line) = e.line {
        pairs.push(("line".to_owned(), Json::from(i64::from(line))));
    }
    if let Some(col) = e.col {
        pairs.push(("col".to_owned(), Json::from(i64::from(col))));
    }
    Json::Object(pairs)
}

fn diagnostic(d: &Diagnostic) -> Json {
    let severity = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    };
    meta_of([
        ("severity", severity.into()),
        ("line", i64::from(d.line.max(1)).into()),
        ("col", i64::from(d.col.max(1)).into()),
        ("message", d.message.as_str().into()),
    ])
}

/// A single line of at most `max` bytes (the host refuses anything else).
fn clean(s: &str, max: usize) -> String {
    let mut out: String = s.chars().filter(|c| !c.is_control()).collect();
    while out.len() > max {
        out.pop();
    }
    out
}

fn completion(c: &Completion) -> Json {
    let mut pairs = vec![("label".to_owned(), Json::from(clean(&c.label, 256)))];
    if let Some(d) = c.detail.as_deref().map(|d| clean(d, 256)).filter(|d| !d.is_empty()) {
        pairs.push(("detail".to_owned(), Json::from(d)));
    }
    Json::Object(pairs)
}

fn misspelling(m: &Misspelling) -> Json {
    let suggestions = m.suggestions.iter().take(8).map(|s| Json::from(clean(s, 64))).collect();
    meta_of([("word", clean(&m.word, 64).into()), ("suggestions", Json::Array(suggestions))])
}

fn outline_item(o: &OutlineItem) -> Json {
    meta_of([
        ("line", i64::from(o.line.max(1)).into()),
        ("level", i64::from(o.level.clamp(1, 6)).into()),
        ("title", clean(&o.title, 200).into()),
    ])
}

fn preview(p: Preview) -> (Json, String) {
    let strings = |v: Vec<String>| Json::Array(v.into_iter().map(Json::String).collect());
    match p {
        Preview::None => (meta_of([("preview", "none".into())]), String::new()),
        Preview::Markdown(text) => (meta_of([("preview", "markdown".into())]), text),
        Preview::Tree(tree) => (meta_of([("preview", "tree".into()), ("tree", tree)]), String::new()),
        Preview::Table { headers, rows, truncated } => (
            meta_of([
                ("preview", "table".into()),
                ("headers", strings(headers)),
                ("rows", Json::Array(rows.into_iter().map(strings).collect())),
                ("truncated", truncated.into()),
            ]),
            String::new(),
        ),
    }
}

fn parse_doc_meta(meta: &Json) -> DocumentMeta {
    let opt_str = |k: &str| meta.get(k).and_then(Json::as_str).map(str::to_owned);
    let opt_u32 = |k: &str| meta.get(k).and_then(Json::as_i64).and_then(|v| u32::try_from(v).ok());
    DocumentMeta {
        filename: opt_str("filename"),
        extension: opt_str("extension"),
        language_id: opt_str("language_id"),
        caret_line: opt_u32("caret_line"),
        caret_col: opt_u32("caret_col"),
        selection_len: opt_u32("selection_len"),
    }
}

fn status_meta(s: Status) -> Json {
    let text: String = s.text.chars().filter(|c| !c.is_control()).take(64).collect();
    let mut pairs = vec![("text".to_owned(), Json::from(text))];
    if let Some(tooltip) = s.tooltip {
        let t: String = tooltip.chars().filter(|c| !c.is_control()).take(256).collect();
        if !t.is_empty() {
            pairs.push(("tooltip".to_owned(), Json::from(t)));
        }
    }
    if s.tone != StatusTone::Normal {
        let tone = match s.tone {
            StatusTone::Normal => "normal",
            StatusTone::Warn => "warn",
            StatusTone::Error => "error",
            StatusTone::Accent => "accent",
        };
        pairs.push(("tone".to_owned(), Json::from(tone)));
    }
    if let Some(cmd) = s.command {
        let c = clean(&cmd, 64);
        if !c.is_empty() {
            pairs.push(("command".to_owned(), Json::from(c)));
        }
    }
    Json::Object(pairs)
}

fn view_node(n: &ViewNode, depth: usize, budget: &mut usize) -> Option<Json> {
    if depth > 16 || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let mut pairs =
        vec![("id".to_owned(), Json::from(clean(&n.id, 64))), ("label".to_owned(), Json::from(clean(&n.label, 256)))];
    if let Some(d) = n.detail.as_deref().map(|s| clean(s, 512)).filter(|s| !s.is_empty()) {
        pairs.push(("detail".to_owned(), Json::from(d)));
    }
    if let Some(a) = n.action.as_deref().map(|s| clean(s, 64)).filter(|s| !s.is_empty()) {
        pairs.push(("action".to_owned(), Json::from(a)));
    }
    if !n.children.is_empty() && depth < 16 {
        let mut kids = Vec::new();
        for c in &n.children {
            if let Some(j) = view_node(c, depth + 1, budget) {
                kids.push(j);
            }
        }
        if !kids.is_empty() {
            pairs.push(("children".to_owned(), Json::Array(kids)));
        }
    }
    Some(Json::Object(pairs))
}

fn view_item(i: &ViewItem) -> Json {
    let mut pairs =
        vec![("id".to_owned(), Json::from(clean(&i.id, 64))), ("label".to_owned(), Json::from(clean(&i.label, 256)))];
    if let Some(d) = i.detail.as_deref().map(|s| clean(s, 512)).filter(|s| !s.is_empty()) {
        pairs.push(("detail".to_owned(), Json::from(d)));
    }
    if let Some(b) = i.badge.as_deref().map(|s| clean(s, 64)).filter(|s| !s.is_empty()) {
        pairs.push(("badge".to_owned(), Json::from(b)));
    }
    if let Some(a) = i.action.as_deref().map(|s| clean(s, 64)).filter(|s| !s.is_empty()) {
        pairs.push(("action".to_owned(), Json::from(a)));
    }
    Json::Object(pairs)
}

fn view_kv(kv: &ViewKv) -> Json {
    let mut pairs = vec![
        ("key".to_owned(), Json::from(clean(&kv.key, 256))),
        ("value".to_owned(), Json::from(clean(&kv.value, 512))),
    ];
    if let Some(a) = kv.action.as_deref().map(|s| clean(s, 64)).filter(|s| !s.is_empty()) {
        pairs.push(("action".to_owned(), Json::from(a)));
    }
    Json::Object(pairs)
}

fn view_model(m: ViewModel) -> (Json, String) {
    match m {
        ViewModel::Empty(msg) => {
            (meta_of([("view", "empty".into()), ("message", clean(&msg, 512).into())]), String::new())
        }
        ViewModel::Markdown(text) => (meta_of([("view", "markdown".into())]), text),
        ViewModel::Tree(nodes) => {
            let mut budget = 2000usize;
            let encoded = nodes.iter().filter_map(|n| view_node(n, 1, &mut budget)).collect();
            (meta_of([("view", "tree".into()), ("nodes", Json::Array(encoded))]), String::new())
        }
        ViewModel::List(items) => {
            let encoded = items.iter().take(2000).map(view_item).collect();
            (meta_of([("view", "list".into()), ("items", Json::Array(encoded))]), String::new())
        }
        ViewModel::KeyValue(entries) => {
            let encoded = entries.iter().take(2000).map(view_kv).collect();
            (meta_of([("view", "key-value".into()), ("entries", Json::Array(encoded))]), String::new())
        }
    }
}

fn decode_result(d: DecodeResult) -> (Json, String) {
    let mut pairs = vec![("lossy".to_owned(), Json::Bool(d.lossy))];
    if !d.warnings.is_empty() {
        let items = d.warnings.iter().take(16).map(|w| Json::from(clean(w, 256))).collect();
        pairs.push(("warnings".to_owned(), Json::Array(items)));
    }
    if let Some(title) = d.title.as_deref().map(|t| clean(t, 256)).filter(|t| !t.is_empty()) {
        pairs.push(("title".to_owned(), Json::from(title)));
    }
    (Json::Object(pairs), d.text)
}

fn response_bytes(ok: bool, meta: &Json, payload: &[u8]) -> Vec<u8> {
    let mut head = String::with_capacity(64);
    meta.write(&mut head);
    let meta_bytes = head.as_bytes();
    let meta_len = meta_bytes.len() as u32;
    let mut bytes = Vec::with_capacity(8 + meta_bytes.len() + payload.len());
    bytes.extend_from_slice(&[u8::from(!ok), 0, 0, 0]);
    bytes.extend_from_slice(&meta_len.to_le_bytes());
    bytes.extend_from_slice(meta_bytes);
    bytes.extend_from_slice(payload);
    bytes
}

#[cfg(test)]
#[path = "guest_tests.rs"]
mod tests;
