//! ABI 1 provider calls: completion, spelling, status-bar text and outlines. Small, strictly bounded answers.

use crate::{abi::Response, PluginError};
use serde_json::{Map, Value};

pub const MAX_COMPLETIONS: usize = 64;
pub const MAX_LABEL: usize = 256;
pub const MAX_MISSPELLED: usize = 256;
pub const MAX_SUGGESTIONS: usize = 8;
pub const MAX_WORD: usize = 64;
pub const MAX_STATUS_CHARS: usize = 64;
pub const MAX_STATUS_TOOLTIP_CHARS: usize = 256;
pub const MAX_STATUS_COMMAND_BYTES: usize = 64;
pub const MAX_OUTLINE: usize = 2000;
pub const MAX_TITLE: usize = 200;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusTone {
    #[default]
    Normal,
    Warn,
    Error,
    Accent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusResponse {
    pub text: String,
    pub tooltip: Option<String>,
    pub tone: StatusTone,
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misspelling {
    pub word: String,
    pub suggestions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub line: usize,
    pub level: u8,
    pub title: String,
}

fn bad(what: &'static str) -> PluginError {
    PluginError::BadOutput(what)
}

fn list<'a>(
    meta: &'a Map<String, Value>,
    key: &str,
    max: usize,
    what: &'static str,
) -> Result<&'a [Value], PluginError> {
    match meta.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) if items.len() <= max => Ok(items),
        Some(_) => Err(bad(what)),
    }
}

/// A single-line, control-free string of at most `max` bytes.
fn text(value: Option<&Value>, max: usize, what: &'static str) -> Result<String, PluginError> {
    match value {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control) => Ok(s.clone()),
        _ => Err(bad(what)),
    }
}

pub fn decode_completions(r: &Response) -> Result<Vec<Completion>, PluginError> {
    list(&r.meta, "items", MAX_COMPLETIONS, "completions are not a list or too many")?
        .iter()
        .map(|item| {
            let o = item.as_object().ok_or(bad("a completion is not an object"))?;
            let detail = o.get("detail").map(|d| text(Some(d), MAX_LABEL, "completion detail")).transpose()?;
            Ok(Completion { label: text(o.get("label"), MAX_LABEL, "completion label")?, detail })
        })
        .collect()
}

pub fn decode_spelling(r: &Response) -> Result<Vec<Misspelling>, PluginError> {
    list(&r.meta, "misspelled", MAX_MISSPELLED, "misspellings are not a list or too many")?
        .iter()
        .map(|item| {
            let o = item.as_object().ok_or(bad("a misspelling is not an object"))?;
            let suggestions = list(o, "suggestions", MAX_SUGGESTIONS, "too many suggestions")?
                .iter()
                .map(|s| text(Some(s), MAX_WORD, "suggestion"))
                .collect::<Result<_, _>>()?;
            Ok(Misspelling { word: text(o.get("word"), MAX_WORD, "misspelled word")?, suggestions })
        })
        .collect()
}

fn optional_text(
    map: &Map<String, Value>,
    key: &str,
    max_bytes: usize,
    max_chars: usize,
    what: &'static str,
) -> Result<Option<String>, PluginError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(v) => {
            let s = text(Some(v), max_bytes, what)?;
            if s.chars().count() > max_chars {
                return Err(bad(what));
            }
            Ok(Some(s))
        }
    }
}

fn parse_status_tone(map: &Map<String, Value>) -> Result<StatusTone, PluginError> {
    match map.get("tone") {
        None | Some(Value::Null) => Ok(StatusTone::Normal),
        Some(Value::String(s)) => match s.as_str() {
            "normal" => Ok(StatusTone::Normal),
            "warn" => Ok(StatusTone::Warn),
            "error" => Ok(StatusTone::Error),
            "accent" => Ok(StatusTone::Accent),
            _ => Err(bad("unknown status tone")),
        },
        Some(_) => Err(bad("status tone is not a string")),
    }
}

fn decode_status_object(obj: &Map<String, Value>) -> Result<Option<StatusResponse>, PluginError> {
    let Some(text_val) = optional_text(obj, "text", MAX_STATUS_CHARS * 4, MAX_STATUS_CHARS, "status text")? else {
        return Ok(None);
    };
    let tooltip =
        optional_text(obj, "tooltip", MAX_STATUS_TOOLTIP_CHARS * 4, MAX_STATUS_TOOLTIP_CHARS, "status tooltip")?;
    let tone = parse_status_tone(obj)?;
    let command = optional_text(obj, "command", MAX_STATUS_COMMAND_BYTES, MAX_STATUS_COMMAND_BYTES, "status command")?;
    Ok(Some(StatusResponse { text: text_val, tooltip, tone, command }))
}

/// Decodes a status-bar response: accepts either a plain string `"text"` (optionally alongside
/// `"tooltip"`, `"tone"`, `"command"` at top level) or an object `{ "text", "tooltip", "tone", "command" }`.
/// Returns `None` when the provider has nothing to show for this document.
pub fn decode_status_rich(r: &Response) -> Result<Option<StatusResponse>, PluginError> {
    match r.meta.get("text") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(obj)) => decode_status_object(obj),
        Some(Value::String(_)) => decode_status_object(&r.meta),
        Some(_) => Err(bad("status text")),
    }
}

/// `None` when the provider has nothing to show for this document.
pub fn decode_status(r: &Response) -> Result<Option<String>, PluginError> {
    decode_status_rich(r).map(|opt| opt.map(|s| s.text))
}

pub fn decode_outline(r: &Response) -> Result<Vec<OutlineItem>, PluginError> {
    list(&r.meta, "items", MAX_OUTLINE, "outline is not a list or too long")?
        .iter()
        .map(|item| {
            let o = item.as_object().ok_or(bad("an outline item is not an object"))?;
            let line = o.get("line").and_then(Value::as_u64).filter(|l| *l >= 1 && *l <= u32::MAX as u64);
            let level = o.get("level").and_then(Value::as_u64).unwrap_or(1);
            Ok(OutlineItem {
                line: line.ok_or(bad("an outline line is not a positive integer"))? as usize,
                level: u8::try_from(level)
                    .ok()
                    .filter(|l| (1..=6).contains(l))
                    .ok_or(bad("outline level must be 1-6"))?,
                title: text(o.get("title"), MAX_TITLE, "outline title")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn r(meta: Value) -> Response {
        let Value::Object(meta) = meta else { panic!("object") };
        Response { ok: true, meta, payload: String::new() }
    }

    #[test]
    fn completions_decode_and_are_bounded() {
        let got =
            decode_completions(&r(json!({"items":[{"label":"println!","detail":"macro"},{"label":"print"}]}))).unwrap();
        assert_eq!(got[0], Completion { label: "println!".into(), detail: Some("macro".into()) });
        assert_eq!(got[1].detail, None);
        assert!(decode_completions(&r(json!({}))).unwrap().is_empty());
        for bad in [
            json!({"items": vec![json!({"label":"x"}); MAX_COMPLETIONS + 1]}),
            json!({"items":[{"label":""}]}),
            json!({"items":[{"label":"a\nb"}]}),
            json!({"items":[{"label":"x".repeat(MAX_LABEL + 1)}]}),
            json!({"items":[{"detail":"no label"}]}),
            json!({"items":"x"}),
        ] {
            assert!(decode_completions(&r(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn spelling_status_and_outline_decode_and_are_bounded() {
        let s = decode_spelling(&r(json!({"misspelled":[{"word":"teh","suggestions":["the","tech"]}]}))).unwrap();
        assert_eq!(s, [Misspelling { word: "teh".into(), suggestions: vec!["the".into(), "tech".into()] }]);
        assert!(decode_spelling(&r(
            json!({"misspelled":[{"word":"x","suggestions": vec!["y"; MAX_SUGGESTIONS + 1]}]})
        ))
        .is_err());
        assert_eq!(decode_status(&r(json!({"text":"312 words"}))).unwrap().as_deref(), Some("312 words"));
        assert_eq!(decode_status(&r(json!({"text":""}))).unwrap(), None);
        assert_eq!(decode_status(&r(json!({}))).unwrap(), None);
        assert!(decode_status(&r(json!({"text":"é".repeat(MAX_STATUS_CHARS + 1)}))).is_err());
        let o = decode_outline(&r(json!({"items":[{"line":3,"level":2,"title":"Intro"},{"line":9,"title":"End"}]})))
            .unwrap();
        assert_eq!((o[0].line, o[0].level, o[1].level), (3, 2, 1));
        for bad in [
            json!({"items":[{"line":0,"title":"x"}]}),
            json!({"items":[{"line":1,"level":7,"title":"x"}]}),
            json!({"items":[{"line":1}]}),
        ] {
            assert!(decode_outline(&r(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn rich_status_decodes_plain_string_and_object_with_bounds() {
        // Plain string (backwards-compatible)
        let plain = decode_status_rich(&r(json!({"text": "312 words"}))).unwrap().unwrap();
        assert_eq!(
            plain,
            StatusResponse { text: "312 words".into(), tooltip: None, tone: StatusTone::Normal, command: None }
        );
        // Top-level rich fields
        let top = decode_status_rich(&r(json!({
            "text": "2 errors",
            "tooltip": "Click to inspect",
            "tone": "error",
            "command": "lint-show"
        })))
        .unwrap()
        .unwrap();
        assert_eq!(
            top,
            StatusResponse {
                text: "2 errors".into(),
                tooltip: Some("Click to inspect".into()),
                tone: StatusTone::Error,
                command: Some("lint-show".into()),
            }
        );
        // Nested object under "text"
        let nested = decode_status_rich(&r(json!({
            "text": {"text": "Ready", "tooltip": "All clear", "tone": "accent", "command": "refresh"}
        })))
        .unwrap()
        .unwrap();
        assert_eq!(nested.text, "Ready");
        assert_eq!(nested.tooltip.as_deref(), Some("All clear"));
        assert_eq!(nested.tone, StatusTone::Accent);
        assert_eq!(nested.command.as_deref(), Some("refresh"));
        // Warn tone and empty object -> None
        assert_eq!(
            decode_status_rich(&r(json!({"text": "Low", "tone": "warn"}))).unwrap().unwrap().tone,
            StatusTone::Warn
        );
        assert_eq!(decode_status_rich(&r(json!({"text": {"text": ""}}))).unwrap(), None);
        // Hostile / out-of-bounds rejected
        for bad in [
            json!({"text": "ok", "tone": "blinking"}),
            json!({"text": "ok", "tone": 42}),
            json!({"text": "ok", "tooltip": "a".repeat(MAX_STATUS_TOOLTIP_CHARS + 1)}),
            json!({"text": "ok", "command": "c".repeat(MAX_STATUS_COMMAND_BYTES + 1)}),
            json!({"text": "ok", "tooltip": "bad\nline"}),
            json!({"text": 123}),
        ] {
            assert!(decode_status_rich(&r(bad.clone())).is_err(), "{bad}");
        }
    }
}
