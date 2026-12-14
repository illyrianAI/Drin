//! The built-in INI format as a sandboxed extension: thin wrapper over `formats::ini`, plus section outline and
//! per-section key sorting.

use drin_ext::{CommandResult, Context, Diagnostic, Error, Extension, Json, OutlineItem, Preview};
use formats::{Diagnostic as Native, Format, Preview as NativePreview};

fn error(d: Native) -> Error {
    match d.pos {
        Some(p) => Error::at(d.message, p.line as u32, p.col as u32),
        None => Error::new(d.message),
    }
}

fn json(v: &serde_json::Value) -> Json {
    use serde_json::Value;
    match v {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Number(n) => Json::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => Json::String(s.clone()),
        Value::Array(a) => Json::Array(a.iter().map(json).collect()),
        Value::Object(o) => Json::Object(o.iter().map(|(k, v)| (k.clone(), json(v))).collect()),
    }
}

fn sort_ini_keys(text: &str) -> String {
    let trailing_nl = text.ends_with('\n');
    let mut out: Vec<String> = Vec::new();
    let mut kv_block: Vec<String> = Vec::new();
    let flush = |out: &mut Vec<String>, kv: &mut Vec<String>| {
        kv.sort_by_key(|l| l.split('=').next().unwrap_or("").trim().to_ascii_lowercase());
        out.append(kv);
    };
    for line in text.lines() {
        let t = line.trim();
        let is_kv = !t.is_empty() && !t.starts_with(';') && !t.starts_with('#') && !t.starts_with('[') && t.contains('=');
        if is_kv {
            kv_block.push(line.to_owned());
        } else {
            flush(&mut out, &mut kv_block);
            out.push(line.to_owned());
        }
    }
    flush(&mut out, &mut kv_block);
    let mut res = out.join("\n");
    if trailing_nl && !res.is_empty() {
        res.push('\n');
    }
    res
}

#[derive(Default)]
pub struct IniPilot;

impl Extension for IniPilot {
    fn command(&mut self, id: &str, input: &str, _cx: &mut Context) -> CommandResult {
        match id {
            "sort-keys" => CommandResult::Replace(sort_ini_keys(input)),
            _ => CommandResult::Error(Error::new(format!("unknown command `{id}`"))),
        }
    }

    fn format(&mut self, _format: &str, text: &str, _cx: &mut Context) -> Result<String, Error> {
        formats::ini::Ini.format(text).map_err(error)
    }

    fn validate(&mut self, _format: &str, text: &str, _cx: &mut Context) -> Vec<Diagnostic> {
        match formats::ini::Ini.validate(text) {
            Ok(()) => Vec::new(),
            Err(d) => {
                let (line, col) = d.pos.map_or((1, 1), |p| (p.line as u32, p.col as u32));
                vec![Diagnostic::error(line, col, d.message)]
            }
        }
    }

    fn preview(&mut self, _format: &str, text: &str, _cx: &mut Context) -> Result<Preview, Error> {
        match formats::ini::Ini.preview(text).map_err(error)? {
            NativePreview::Tree(v) => Ok(Preview::Tree(json(&v))),
            _ => Ok(Preview::None),
        }
    }

    fn outline(&mut self, _provider: &str, text: &str, _cx: &mut Context) -> Vec<OutlineItem> {
        text.lines()
            .enumerate()
            .filter_map(|(i, line)| {
                let t = line.trim();
                let inner = t.strip_prefix('[')?.strip_suffix(']')?.trim();
                (!inner.is_empty()).then(|| OutlineItem { line: i as u32 + 1, level: 1, title: inner.to_owned() })
            })
            .collect()
    }
}

drin_ext::export!(IniPilot);

#[cfg(test)]
mod tests {
    use super::*;
    use drin_ext::testing;

    #[test]
    fn outline_and_sort_keys_work() {
        let mut host = testing::host();
        let mut ext = IniPilot;
        let ini = "[db]\nport = 5432\nhost = localhost\n\n[app]\nz = 1\na = 2\n";
        let outline = ext.outline("inix-outline", ini, &mut host.context());
        assert_eq!(outline.len(), 2);
        assert_eq!((outline[0].title.as_str(), outline[1].title.as_str()), ("db", "app"));
        let sorted = ext.command("sort-keys", ini, &mut host.context());
        assert_eq!(
            sorted,
            CommandResult::Replace("[db]\nhost = localhost\nport = 5432\n\n[app]\na = 2\nz = 1\n".into())
        );
    }

    #[test]
    fn format_validate_preview_and_unknown_command_work() {
        let mut host = testing::host();
        let mut ext = IniPilot;
        let valid = "[db]\nhost = localhost\nport = 5432\n";
        assert_eq!(ext.format("ini-sandboxed", valid, &mut host.context()).unwrap(), valid);
        assert!(ext.validate("ini-sandboxed", valid, &mut host.context()).is_empty());

        let bad = "[db\nhost = localhost\n";
        let diags = ext.validate("ini-sandboxed", bad, &mut host.context());
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].line, 1);
        assert!(diags[0].message.contains("missing `]`"));
        assert!(ext.format("ini-sandboxed", bad, &mut host.context()).is_err());

        let Preview::Tree(tree) = ext.preview("ini-sandboxed", valid, &mut host.context()).unwrap() else {
            panic!("expected tree preview");
        };
        assert_eq!(tree.get("db").and_then(|d| d.get("host")).and_then(Json::as_str), Some("localhost"));
        assert_eq!(tree.get("db").and_then(|d| d.get("port")).and_then(Json::as_str), Some("5432"));

        let unknown = ext.command("nonexistent", valid, &mut host.context());
        assert!(matches!(unknown, CommandResult::Error(ref e) if e.message.contains("unknown command")));
    }
}
