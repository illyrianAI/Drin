//! MCP tool schema definitions and dispatch for Drin's offline formatting, search, document, and extension engine.

use crate::{dpx, sandbox::Sandbox};
use editor_core::{Buffer, SearchQuery};
use formats::{
    check_format_size, json_sort,
    registry::{self, FormatHandle},
};
use serde_json::{json, Map, Value};
use std::{borrow::Cow, fmt, path::Path, sync::atomic::AtomicBool};
use workspace::search::{search_folder, SearchOptions};

const MAX_TOOL_INPUT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STATS_INPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_READ_LINES: usize = 500;
const MAX_SEARCH_RESULTS: usize = 500;

struct BoundedString {
    buf: String,
    remaining: usize,
}

impl BoundedString {
    fn new(limit: usize) -> Self {
        Self { buf: String::new(), remaining: limit }
    }
}

impl fmt::Write for BoundedString {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let Some(rem) = self.remaining.checked_sub(s.len()) else {
            return Err(fmt::Error);
        };
        self.remaining = rem;
        self.buf.push_str(s);
        Ok(())
    }
}

pub use crate::schema::definitions;

/// Dispatches an MCP `tools/call`. Returns `Err((rpc_code, message))` only for invalid tool name;
/// tool-level execution failures are wrapped by the caller with `isError: true`.
pub fn call(sandbox: &Sandbox, name: &str, args: &Map<String, Value>) -> Result<Result<Value, String>, (i64, String)> {
    let out = match name {
        "drin_list_formats" => Ok(list_formats()),
        "drin_validate" => validate(sandbox, args),
        "drin_format" => format_doc(sandbox, args),
        "drin_doc_stats" => doc_stats(sandbox, args),
        "drin_read_file" => read_file(sandbox, args),
        "drin_search_folder" => search(sandbox, args),
        "drin_inspect_dpx" => match args.get("path").and_then(Value::as_str) {
            Some(p) => dpx::inspect(sandbox, p),
            None => Err("missing required string argument `path`".into()),
        },
        "drin_run_dpx" => dpx::run(sandbox, args),
        other => return Err((-32602, format!("unknown tool `{other}`"))),
    };
    Ok(out)
}

fn list_formats() -> Value {
    let items: Vec<Value> = registry::all()
        .into_iter()
        .map(|f| {
            let lim = f.limits();
            json!({
                "id": f.id(),
                "name": f.name(),
                "extensions": f.extensions().as_ref(),
                "can_minify": f.can_minify(),
                "max_format_bytes": lim.max_format_bytes,
                "max_preview_bytes": lim.max_preview_bytes,
            })
        })
        .collect();
    json!({ "formats": items })
}

struct LoadedInput<'a> {
    path: Option<String>,
    text: Cow<'a, str>,
    encoding: &'static str,
    line_ending: &'static str,
    lossy: bool,
}

fn load_input<'a>(sandbox: &Sandbox, args: &'a Map<String, Value>, max_bytes: u64) -> Result<LoadedInput<'a>, String> {
    if let Some(text) = args.get("text").and_then(Value::as_str) {
        if text.len() as u64 > max_bytes {
            return Err(format!("text exceeds {} MiB limit", max_bytes / (1024 * 1024)));
        }
        return Ok(LoadedInput {
            path: args.get("path").and_then(Value::as_str).map(str::to_owned),
            text: Cow::Borrowed(text),
            encoding: "UTF-8",
            line_ending: "LF",
            lossy: false,
        });
    }
    if let Some(raw) = args.get("path").and_then(Value::as_str) {
        let (canon, decoded) = sandbox.read_text(raw, max_bytes)?;
        return Ok(LoadedInput {
            path: Some(canon.display().to_string()),
            text: Cow::Owned(decoded.text.into_owned()),
            encoding: decoded.encoding.label(),
            line_ending: decoded.line_ending.label(),
            lossy: decoded.lossy,
        });
    }
    Err("provide either `text` or `path`".into())
}

fn pick_format(id: Option<&str>, path: Option<&str>, text: &str) -> Result<FormatHandle, String> {
    if let Some(id) = id {
        return registry::by_id(id).ok_or_else(|| format!("unknown or disabled format `{id}`"));
    }
    let head_len = text.floor_char_boundary(4096.min(text.len()));
    Ok(registry::detect(path.map(Path::new), &text[..head_len]))
}

fn validate(sandbox: &Sandbox, args: &Map<String, Value>) -> Result<Value, String> {
    let loaded = load_input(sandbox, args, MAX_TOOL_INPUT_BYTES)?;
    let fmt = pick_format(args.get("format").and_then(Value::as_str), loaded.path.as_deref(), &loaded.text)?;
    match fmt.validate(&loaded.text) {
        Ok(()) => Ok(json!({ "valid": true, "format": fmt.id() })),
        Err(d) => Ok(json!({
            "valid": false,
            "format": fmt.id(),
            "diagnostic": {
                "message": d.message,
                "line": d.pos.map(|p| p.line),
                "col": d.pos.map(|p| p.col),
            }
        })),
    }
}

fn format_doc(sandbox: &Sandbox, args: &Map<String, Value>) -> Result<Value, String> {
    let loaded = load_input(sandbox, args, MAX_TOOL_INPUT_BYTES)?;
    let fmt = pick_format(args.get("format").and_then(Value::as_str), loaded.path.as_deref(), &loaded.text)?;
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("format");
    if mode == "minify" && !fmt.can_minify() {
        return Err(format!("format `{}` does not support minify", fmt.id()));
    }
    if mode == "sort_keys" {
        if fmt.id() != "json" {
            return Err("`sort_keys` mode requires `json` format".into());
        }
        if loaded.text.len() > json_sort::MAX_INPUT {
            return Err("JSON key sorting is limited to 1 MiB".into());
        }
    }
    check_format_size(fmt.as_ref(), loaded.text.len()).map_err(|d| d.message)?;
    let mut out = BoundedString::new(MAX_OUTPUT_BYTES);
    let res = match mode {
        "format" => fmt.format_to(&loaded.text, &mut out),
        "minify" => fmt.minify_to(&loaded.text, &mut out),
        "sort_keys" => json_sort::sort_keys_to(&loaded.text, &mut out),
        other => return Err(format!("unknown mode `{other}` (expected format, minify, or sort_keys)")),
    };
    res.map_err(|d| d.message)?;
    memtrim::after_work(loaded.text.len() + out.buf.len());
    Ok(json!({ "format": fmt.id(), "mode": mode, "bytes": out.buf.len(), "output": out.buf }))
}

fn doc_stats(sandbox: &Sandbox, args: &Map<String, Value>) -> Result<Value, String> {
    let loaded = load_input(sandbox, args, MAX_STATS_INPUT_BYTES)?;
    let fmt = pick_format(None, loaded.path.as_deref(), &loaded.text)?;
    let buf = Buffer::from_text(&loaded.text);
    let stats = json!({
        "bytes": buf.len(),
        "chars": buf.len_chars(),
        "lines": buf.len_lines(),
        "words": buf.word_count(),
        "encoding": loaded.encoding,
        "line_ending": loaded.line_ending,
        "lossy": loaded.lossy,
        "detected_format": fmt.id(),
    });
    memtrim::after_work(loaded.text.len());
    Ok(stats)
}

fn read_file(sandbox: &Sandbox, args: &Map<String, Value>) -> Result<Value, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("missing required string argument `path`")?;
    let (canon, decoded) = sandbox.read_text(raw, MAX_TOOL_INPUT_BYTES)?;
    let start =
        args.get("start_line").and_then(Value::as_u64).map_or(1, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1);
    let requested_end =
        args.get("end_line").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
    let (total_lines, end, slice) = line_window(&decoded.text, start, requested_end);
    Ok(json!({
        "path": canon.display().to_string(),
        "total_lines": total_lines,
        "start_line": start,
        "end_line": end,
        "encoding": decoded.encoding.label(),
        "line_ending": decoded.line_ending.label(),
        "lossy": decoded.lossy,
        "text": slice,
    }))
}

// Keep just the requested byte offsets. Even a 4 MiB file made entirely of
// newlines needs no auxiliary per-line allocations. A final LF adds an empty line.
fn line_window(text: &str, start: usize, requested_end: usize) -> (usize, usize, &str) {
    let start = start.max(1);
    let limit = requested_end.clamp(start, start.saturating_add(MAX_READ_LINES - 1));
    let mut total = 1;
    let mut first = if start == 1 { 0 } else { text.len() };
    let mut last = text.len();
    for (offset, _) in text.match_indices('\n') {
        if total == limit {
            last = offset;
        }
        total += 1;
        if total == start {
            first = offset + 1;
        }
    }
    (total, limit.min(total), &text[first..last])
}

fn search(sandbox: &Sandbox, args: &Map<String, Value>) -> Result<Value, String> {
    let pattern = args.get("pattern").and_then(Value::as_str).ok_or("missing required string argument `pattern`")?;
    let subpath = args.get("subpath").and_then(Value::as_str).unwrap_or(".");
    let dir = sandbox.resolve(subpath)?;
    if !dir.is_dir() {
        return Err(format!("`{subpath}` is not a directory"));
    }
    let query = SearchQuery {
        pattern: pattern.to_owned(),
        use_regex: args.get("use_regex").and_then(Value::as_bool).unwrap_or(false),
        case_sensitive: args.get("case_sensitive").and_then(Value::as_bool).unwrap_or(false),
        whole_word: args.get("whole_word").and_then(Value::as_bool).unwrap_or(false),
    };
    let extensions = args
        .get("extensions")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let max_results =
        args.get("max_results").and_then(Value::as_u64).unwrap_or(200).clamp(1, MAX_SEARCH_RESULTS as u64);
    let opts = SearchOptions {
        max_results: max_results as usize,
        include_hidden: args.get("include_hidden").and_then(Value::as_bool).unwrap_or(false),
        extensions,
        ..SearchOptions::default()
    };
    let cancel = AtomicBool::new(false);
    let files = search_folder(&dir, &query, &opts, &cancel).map_err(|e| e.to_string())?;
    let total_hits: usize = files.iter().map(|f| f.hits.len()).sum();
    let results: Vec<Value> = files
        .into_iter()
        .map(|fh| {
            let rel = fh.path.strip_prefix(sandbox.root()).unwrap_or(&fh.path).display().to_string();
            let hits: Vec<Value> = fh
                .hits
                .into_iter()
                .map(|h| json!({ "line": h.pos.line, "col": h.pos.col, "text": h.line_text }))
                .collect();
            json!({ "path": rel, "hits": hits })
        })
        .collect();
    memtrim::after_work(1024 * 1024);
    Ok(json!({ "files_matched": results.len(), "total_hits": total_hits, "results": results }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_window_preserves_trailing_lines_and_handles_extreme_bounds() {
        assert_eq!(line_window("a\nb", 0, 1), (2, 1, "a"));
        assert_eq!(line_window("α\nβ\n", 2, usize::MAX), (3, 3, "β\n"));
        assert_eq!(line_window("", 1, usize::MAX), (1, 1, ""));
        assert_eq!(line_window("a\nb", usize::MAX, 0), (2, 2, ""));
        assert_eq!(line_window("a\nb\nc", 2, 1), (3, 2, "b"));
        let data = "\n".repeat(4096);
        let (count, end, range) = line_window(&data, 1, 4097);
        assert_eq!((count, end, range.len()), (4097, 500, 499));
    }
}
