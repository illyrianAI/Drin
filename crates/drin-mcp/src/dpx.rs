//! Inspecting and running `.dpx` extension packages inside the Wasm sandbox via MCP.

use crate::sandbox::Sandbox;
use extensions::{
    manifest::{Manifest, ProviderKind},
    settings, PolicyState,
};
use plugin_host::{
    abi::{self, CommandOutcome, Kind, Severity},
    package, HostServices, KvStore, Limits, LogLevel, Plugin, PluginError,
};
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};

const MAX_INPUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct LogSink {
    lines: Arc<Mutex<Vec<(LogLevel, String)>>>,
    kv: Option<KvStore>,
}

impl HostServices for LogSink {
    fn log(&mut self, level: LogLevel, message: &str) {
        self.lines.lock().unwrap_or_else(|p| p.into_inner()).push((level, message.to_owned()));
    }

    fn storage(&mut self) -> Option<&mut KvStore> {
        self.kv.as_mut()
    }
}

/// Inspects a `.dpx` package inside the sandbox (manifest, trust, permissions, imports, limits).
pub fn inspect(sandbox: &Sandbox, path_arg: &str) -> Result<Value, String> {
    let path = sandbox.resolve(path_arg)?;
    let info = extensions::inspect_file(&path, &[], &PolicyState::Absent).map_err(|e| e.to_string())?;
    let m = &info.manifest;
    let commands: Vec<Value> =
        m.contributes.commands.iter().map(|c| json!({ "id": c.id, "title": c.title, "key": c.key })).collect();
    let formats: Vec<Value> = m
        .contributes
        .formats
        .iter()
        .map(|f| json!({ "id": f.id, "name": f.name, "extensions": f.extensions }))
        .collect();
    let providers: Vec<Value> = m
        .contributes
        .providers
        .iter()
        .map(|p| json!({ "id": p.id, "kind": p.kind, "title": p.title, "extensions": p.extensions }))
        .collect();
    Ok(json!({
        "id": m.id,
        "name": m.name,
        "version": m.version,
        "description": m.description,
        "api": m.api,
        "sha256": info.sha256,
        "size": info.size,
        "memory_mib": m.limits.memory_mib,
        "signature": info.trust.describe(),
        "public_key": info.trust.key(),
        "permissions": m.permissions,
        "imports": info.imports,
        "data_only": m.contributes.is_declarative(),
        "commands": commands,
        "formats": formats,
        "providers": providers,
    }))
}

fn call_kind(name: &str) -> Result<Kind, String> {
    match name {
        "command" => Ok(Kind::Command),
        "format" => Ok(Kind::Format),
        "minify" => Ok(Kind::Minify),
        "validate" => Ok(Kind::Validate),
        "preview" => Ok(Kind::Preview),
        "complete" => Ok(Kind::Complete),
        "spell" => Ok(Kind::Spell),
        "status" => Ok(Kind::Status),
        "outline" => Ok(Kind::Outline),
        _ => Err(format!("unknown dpx call kind `{name}`")),
    }
}

/// Loads a `.dpx` package inside `wasmi` with full fuel/memory/API enforcement and executes one call.
pub fn run(sandbox: &Sandbox, args: &Map<String, Value>) -> Result<Value, String> {
    let path_arg = args.get("path").and_then(Value::as_str).ok_or("missing required string argument `path`")?;
    let call_name = args.get("call").and_then(Value::as_str).ok_or("missing required string argument `call`")?;
    let kind = call_kind(call_name)?;
    let id = args.get("id").and_then(Value::as_str);
    let input = args.get("input").and_then(Value::as_str).unwrap_or("");
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {} MiB limit", MAX_INPUT_BYTES / (1024 * 1024)));
    }
    let overrides = args.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();

    let (_, bytes) = sandbox.read_bytes(path_arg, package::MAX_PACKAGE_BYTES as u64)?;
    let parsed = package::parse(&bytes).map_err(|e| e.to_string())?;
    let manifest = Manifest::parse(parsed.manifest).map_err(|e| e.to_string())?;
    extensions::install::check_code(&bytes, &manifest).map_err(|e| e.to_string())?;
    let grants = extensions::install::grants(&manifest);
    let lines = Arc::new(Mutex::new(Vec::new()));
    let services = LogSink { lines: lines.clone(), kv: grants.storage.then(KvStore::default) };
    let limits = Limits { memory_bytes: manifest.limits.memory_mib as usize * 1024 * 1024, ..Limits::default() };
    let mut plugin = Plugin::load(&bytes, limits, grants, Box::new(services), &manifest.id, &manifest.name)
        .map_err(|e| e.to_string())?;

    let effective = settings::effective(&manifest.contributes.settings, &overrides);
    let act_resp = plugin.request(Kind::Activate, &abi::activate_meta(&effective), "").map_err(|e| e.to_string())?;
    if let Err(rep) = abi::reported(act_resp).map_err(|e| e.to_string())? {
        return Err(format!("activation failed: {}", rep.message));
    }

    let format_call = matches!(kind, Kind::Format | Kind::Minify | Kind::Validate | Kind::Preview);
    let format_id = if format_call {
        let declaration = match id {
            Some(requested) => manifest
                .contributes
                .formats
                .iter()
                .find(|f| f.id == requested)
                .ok_or_else(|| format!("unknown format id `{requested}`"))?,
            None => match manifest.contributes.formats.as_slice() {
                [format] => format,
                [] => return Err("package declares no format capability".into()),
                _ => return Err("format id is required when package declares multiple formats".into()),
            },
        };
        if !declaration.supports(kind) {
            return Err(format!("format `{}` does not support {}", declaration.id, kind.label()));
        }
        declaration.id.as_str()
    } else {
        ""
    };
    let meta = match kind {
        Kind::Command => {
            let cmd_id = id.ok_or("`command` call requires argument `id`")?;
            if !manifest.contributes.commands.iter().any(|c| c.id == cmd_id) {
                return Err(format!("unknown command id `{cmd_id}`"));
            }
            abi::command_meta(cmd_id)
        }
        Kind::Complete | Kind::Spell | Kind::Status | Kind::Outline => {
            let pid = id.ok_or("provider call requires argument `id`")?;
            let expected_kind = match kind {
                Kind::Complete => ProviderKind::Completion,
                Kind::Spell => ProviderKind::Spelling,
                Kind::Status => ProviderKind::Status,
                Kind::Outline => ProviderKind::Outline,
                _ => unreachable!(),
            };
            if !manifest.contributes.providers.iter().any(|p| p.id == pid && p.kind == expected_kind) {
                return Err(format!("unknown {} provider id `{pid}`", kind.label()));
            }
            if kind == Kind::Complete {
                let prefix: String = input
                    .chars()
                    .rev()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                abi::complete_meta(pid, &prefix)
            } else {
                abi::provider_meta(pid)
            }
        }
        _ => abi::format_meta(format_id),
    };

    let response = plugin.request(kind, &meta, input).map_err(|e| e.to_string())?;
    let stats = plugin.stats();
    let collected_logs: Vec<Value> = lines
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .drain(..)
        .map(|(lvl, msg)| json!({ "level": lvl.label(), "message": msg }))
        .collect();
    memtrim::after_work(1024 * 1024);

    let stats_json = json!({
        "fuel": stats.fuel,
        "memory_bytes": stats.memory_bytes,
        "input_bytes": stats.input_bytes,
        "output_bytes": stats.output_bytes,
        "elapsed_us": stats.elapsed.as_micros() as u64,
    });

    let bad = |e: PluginError| e.to_string();
    let payload = match abi::reported(response).map_err(bad)? {
        Ok(resp) => decode_ok(kind, resp).map_err(bad)?,
        Err(rep) => {
            return Ok(json!({
                "ok": false,
                "reported": { "message": rep.message, "line": rep.line, "col": rep.col },
                "stats": stats_json,
                "logs": collected_logs,
            }));
        }
    };

    Ok(json!({ "ok": true, "result": payload, "stats": stats_json, "logs": collected_logs }))
}

fn decode_ok(kind: Kind, resp: abi::Response) -> Result<Value, PluginError> {
    Ok(match kind {
        Kind::Command => match abi::decode_command(resp)? {
            CommandOutcome::Replace(text) => json!({ "action": "replace", "text": text }),
            CommandOutcome::Message(message) => json!({ "action": "message", "message": message }),
            CommandOutcome::Nothing => json!({ "action": "none" }),
        },
        Kind::Validate => {
            let items: Vec<Value> = abi::decode_diagnostics(&resp)?
                .into_iter()
                .map(|f| {
                    let sev = match f.severity {
                        Severity::Error => "error",
                        Severity::Warning => "warning",
                        Severity::Info => "info",
                    };
                    json!({ "severity": sev, "line": f.line, "col": f.col, "message": f.message })
                })
                .collect();
            json!({ "diagnostics": items })
        }
        Kind::Complete => {
            let items: Vec<Value> = abi::decode_completions(&resp)?
                .into_iter()
                .map(|c| json!({ "label": c.label, "detail": c.detail }))
                .collect();
            json!({ "items": items })
        }
        Kind::Spell => {
            let items: Vec<Value> = abi::decode_spelling(&resp)?
                .into_iter()
                .map(|m| json!({ "word": m.word, "suggestions": m.suggestions }))
                .collect();
            json!({ "misspelled": items })
        }
        Kind::Status => json!({ "text": abi::decode_status(&resp)? }),
        Kind::Outline => {
            let items: Vec<Value> = abi::decode_outline(&resp)?
                .into_iter()
                .map(|o| json!({ "line": o.line, "level": o.level, "title": o.title }))
                .collect();
            json!({ "items": items })
        }
        Kind::Preview => match abi::decode_preview(resp)? {
            formats::Preview::None => json!({ "kind": "none" }),
            formats::Preview::Markdown(markdown) => json!({ "kind": "markdown", "markdown": markdown }),
            formats::Preview::Tree(tree) => json!({ "kind": "tree", "tree": tree }),
            formats::Preview::Table(table) => json!({
                "kind": "table",
                "headers": table.headers,
                "rows": table.rows,
                "truncated": table.truncated,
                "columns": table.columns,
            }),
            formats::Preview::TooLarge { limit_bytes } => {
                json!({ "kind": "too_large", "limit_bytes": limit_bytes })
            }
            formats::Preview::IndexedCsv(csv) => {
                let table = csv.to_table();
                json!({
                    "kind": "table",
                    "headers": table.headers,
                    "rows": table.rows,
                    "truncated": table.truncated,
                    "columns": table.columns,
                })
            }
            formats::Preview::IndexedJson(_) | formats::Preview::Pages(_) => {
                return Err(PluginError::BadOutput("unsupported preview kind"));
            }
        },
        _ => json!({ "text": resp.payload }),
    })
}
