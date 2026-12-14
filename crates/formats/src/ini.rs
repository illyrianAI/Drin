//! Basic INI preview: sections, key/value pairs, and comments. Not an environment or Java properties parser.

use crate::{write_failed, Diagnostic, Format, FormatLimits, FormatResult, Preview};
use serde_json::{Map, Value};
use std::fmt::Write;

pub struct Ini;

fn parse(text: &str) -> FormatResult<Value> {
    if text.len() > 512 * 1024 {
        return Err(Diagnostic::new("INI preview exceeds the byte budget"));
    }
    let mut root = Map::new();
    let mut section: Option<String> = None;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else {
                return Err(Diagnostic::at("section header is missing `]`", i + 1, raw.len().max(1)));
            };
            let name = name.trim().to_owned();
            if name.is_empty() || root.get(&name).is_some_and(|v| !v.is_object()) {
                return Err(Diagnostic::at("invalid or conflicting section name", i + 1, 1));
            }
            root.entry(name.clone()).or_insert_with(|| Value::Object(Map::new()));
            section = Some(name);
            continue;
        }
        let Some(at) = line.find(['=', ':']) else {
            return Err(Diagnostic::at("expected `key = value`", i + 1, 1));
        };
        let key = line[..at].trim();
        if key.is_empty() {
            return Err(Diagnostic::at("empty key", i + 1, 1));
        }
        let key = key.to_owned();
        let value = Value::String(line[at + 1..].trim().to_owned());
        let target = match &section {
            Some(s) => root.get_mut(s).and_then(Value::as_object_mut),
            None => Some(&mut root),
        };
        if let Some(t) = target {
            if t.contains_key(&key) {
                return Err(Diagnostic::at("duplicate INI key", i + 1, 1));
            }
            t.insert(key, value);
        }
    }
    Ok(Value::Object(root))
}

impl Format for Ini {
    fn id(&self) -> &str {
        "ini"
    }
    fn name(&self) -> &str {
        "Basic INI"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["ini"])
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        parse(text)?;
        out.write_str(text).map_err(write_failed)
    }
    fn preview(&self, text: &str) -> FormatResult<Preview> {
        parse(text).map(Preview::Tree)
    }
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 512 * 1024, ..FormatLimits::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keys_and_comments() {
        let Preview::Tree(v) = Ini.preview("; c\nname = x\n[db]\nhost: \"h\"\nPORT=1\n").unwrap() else { panic!() };
        assert_eq!(v["name"], "x");
        assert_eq!(v["db"]["host"], "\"h\"");
        assert_eq!(v["db"]["PORT"], "1");
    }

    #[test]
    fn errors_have_lines() {
        assert_eq!(Ini.validate("a=1\n[oops\n").unwrap_err().pos.unwrap().line, 2);
        assert_eq!(Ini.validate("a=1\nnovalue\n").unwrap_err().pos.unwrap().line, 2);
        assert!(Ini.validate("=1").is_err());
    }

    #[test]
    fn format_keeps_comments_and_trims() {
        let source = "# c\na = 1   \n\n\n";
        assert_eq!(Ini.format(source).unwrap(), source);
        assert!(Ini.validate("x=1\nx=2").is_err());
        assert!(!Ini.matches_extension("env"));
    }
}
