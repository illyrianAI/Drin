//! Declarative contributions: themes, languages (with grammars), snippets and keybindings. They are data: no
//! extension code runs for them, and a package that contributes only these carries no code at all.

use crate::shortcut::Shortcut;
use formats_core::{
    grammar::{Grammar, RuleSpec},
    syntax::Kind,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_THEMES: usize = 8;
pub const MAX_LANGUAGES: usize = 8;
pub const MAX_SNIPPETS: usize = 256;
pub const MAX_SNIPPET_BODY: usize = 4096;
pub const MAX_KEYBINDINGS: usize = 64;
pub const MAX_LOCALES: usize = 8;
pub const MAX_LOCALE_STRINGS: usize = 4096;
pub const MAX_LOCALE_VALUE_BYTES: usize = 512;
/// Every UI colour a theme must define.
pub const THEME_COLORS: [&str; 9] = ["bg", "surface", "row", "line", "fg", "dim", "faint", "accent", "accent_text"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeDecl {
    pub id: String,
    pub name: String,
    pub dark: bool,
    pub colors: BTreeMap<String, String>,
    /// Optional syntax colours by token kind (`comment`, `string`, …).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub syntax: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleDecl {
    pub kind: String,
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub case_insensitive: bool,
}

impl RuleDecl {
    pub fn spec(&self) -> RuleSpec {
        RuleSpec {
            kind: self.kind.clone(),
            pattern: self.pattern.clone(),
            begin: self.begin.clone(),
            end: self.end.clone(),
            words: self.words.clone(),
            case_insensitive: self.case_insensitive,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageDecl {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grammar: Option<Vec<RuleDecl>>,
}

impl LanguageDecl {
    pub fn compile_grammar(&self) -> Result<Option<Grammar>, String> {
        self.grammar
            .as_ref()
            .map(|rules| Grammar::compile(&rules.iter().map(RuleDecl::spec).collect::<Vec<_>>()))
            .transpose()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnippetDecl {
    pub prefix: String,
    pub title: String,
    pub body: String,
    /// File extensions it applies to; empty means every file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeybindingDecl {
    /// A built-in command id, e.g. `format.document`.
    pub command: String,
    pub key: String,
    /// Optional file extensions this binding applies to; empty means every file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocaleDirection {
    #[default]
    Ltr,
    Rtl,
}

impl LocaleDirection {
    fn is_default(&self) -> bool {
        *self == Self::Ltr
    }
}

mod arc_strings {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::{collections::BTreeMap, sync::Arc};

    pub fn serialize<S: Serializer>(v: &Arc<BTreeMap<String, String>>, s: S) -> Result<S::Ok, S::Error> {
        v.as_ref().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<BTreeMap<String, String>>, D::Error> {
        BTreeMap::<String, String>::deserialize(d).map(Arc::new)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocaleDecl {
    pub id: String,
    /// Language tag for system matching. Legacy packs match their id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_tag: Option<String>,
    #[serde(default, skip_serializing_if = "LocaleDirection::is_default")]
    pub direction: LocaleDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<crate::locale_font::LocaleFont>,
    pub name: String,
    #[serde(with = "arc_strings")]
    pub strings: std::sync::Arc<BTreeMap<String, String>>,
}

/// `#rrggbb` as bytes.
pub fn rgb(hex: &str) -> Option<[u8; 3]> {
    let h = hex.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// WCAG contrast ratio of two colours (1.0–21.0).
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let lum = |c: [u8; 3]| {
        let ch = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn ident(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_forbidden_text_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn label(s: &str) -> bool {
    (1..=64).contains(&s.chars().count()) && !s.chars().any(is_forbidden_text_char) && s.trim() == s
}

fn ext_ok(e: &str) -> bool {
    (1..=16).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub fn check_theme(t: &ThemeDecl) -> Result<(), String> {
    if !ident(&t.id) || !label(&t.name) {
        return Err(format!("theme `{}` needs an id (a-z, 0-9, -) and a 1-64 character name", t.id));
    }
    if let Some(k) = t.colors.keys().find(|k| !THEME_COLORS.contains(&k.as_str())) {
        return Err(format!("theme `{}`: unknown colour `{k}`", t.id));
    }
    let color = |name: &str| -> Result<[u8; 3], String> {
        let v = t.colors.get(name).ok_or_else(|| format!("theme `{}` must define `{name}`", t.id))?;
        rgb(v).ok_or_else(|| format!("theme `{}`: `{name}` must be #rrggbb", t.id))
    };
    let mut parsed = BTreeMap::new();
    for name in THEME_COLORS {
        parsed.insert(name, color(name)?);
    }
    let bg = parsed["bg"];
    for (name, minimum) in [("fg", 4.5), ("dim", 3.0), ("faint", 3.0), ("accent_text", 3.0)] {
        let ratio = contrast(parsed[name], bg);
        if ratio < minimum {
            return Err(format!(
                "theme `{}`: `{name}` on `bg` has contrast {ratio:.1}, needs {minimum} for readability",
                t.id
            ));
        }
    }
    for (kind, value) in &t.syntax {
        if Kind::from_name(kind).is_none() {
            return Err(format!("theme `{}`: unknown syntax kind `{kind}`", t.id));
        }
        let c = rgb(value).ok_or_else(|| format!("theme `{}`: syntax `{kind}` must be #rrggbb", t.id))?;
        if contrast(c, bg) < 3.0 {
            return Err(format!("theme `{}`: syntax `{kind}` is unreadable on `bg`", t.id));
        }
    }
    Ok(())
}

pub fn check_language(l: &LanguageDecl) -> Result<(), String> {
    if !ident(&l.id) || !label(&l.name) {
        return Err(format!("language `{}` needs an id (a-z, 0-9, -) and a 1-64 character name", l.id));
    }
    if l.extensions.is_empty() || l.extensions.len() > 16 || !l.extensions.iter().all(|e| ext_ok(e)) {
        return Err(format!("language `{}`: 1-16 extensions of 1-16 lowercase letters or digits", l.id));
    }
    if l.line_comment
        .as_ref()
        .is_some_and(|c| !(1..=8).contains(&c.len()) || c.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
    {
        return Err(format!("language `{}`: line_comment must be 1-8 characters without spaces", l.id));
    }
    l.compile_grammar().map(|_| ()).map_err(|e| format!("language `{}` grammar: {e}", l.id))
}

pub fn check_snippet(s: &SnippetDecl) -> Result<(), String> {
    let prefix_ok =
        (1..=32).contains(&s.prefix.len()) && !s.prefix.chars().any(|c| c.is_whitespace() || c.is_control());
    if !prefix_ok || !label(&s.title) {
        return Err(format!(
            "snippet `{}` needs a 1-32 character prefix without spaces and a 1-64 character title",
            s.prefix
        ));
    }
    if s.body.is_empty()
        || s.body.len() > MAX_SNIPPET_BODY
        || s.body.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(format!("snippet `{}`: the body must be 1-{MAX_SNIPPET_BODY} bytes of text", s.prefix));
    }
    if s.extensions.len() > 16 || !s.extensions.iter().all(|e| ext_ok(e)) {
        return Err(format!("snippet `{}`: up to 16 lowercase extensions", s.prefix));
    }
    Ok(())
}

pub fn check_keybinding(k: &KeybindingDecl) -> Result<(), String> {
    let id_ok = (1..=64).contains(&k.command.len())
        && k.command.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    if !id_ok {
        return Err(format!("keybinding: `{}` is not a command id", k.command));
    }
    if k.extensions.len() > 16 || !k.extensions.iter().all(|e| ext_ok(e)) {
        return Err(format!("keybinding for `{}`: up to 16 lowercase extensions", k.command));
    }
    Shortcut::parse(&k.key).map(|_| ()).map_err(|e| format!("keybinding for `{}`: {e}", k.command))
}

pub fn check_locale(l: &LocaleDecl) -> Result<(), String> {
    if !ident(&l.id) || !label(&l.name) {
        return Err(format!("locale `{}` needs an id (a-z, 0-9, -) and a 1-64 character name", l.id));
    }
    if let Some(tag) = &l.language_tag {
        let mut parts = tag.split('-');
        let base = parts.next().unwrap_or_default();
        if tag.len() > 63
            || !(2..=8).contains(&base.len())
            || !base.bytes().all(|b| b.is_ascii_alphabetic())
            || !parts.all(|part| (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(format!("locale `{}`: invalid language tag", l.id));
        }
    }
    if l.strings.is_empty() || l.strings.len() > MAX_LOCALE_STRINGS {
        return Err(format!("locale `{}`: expected 1-{MAX_LOCALE_STRINGS} translated strings", l.id));
    }
    for (key, value) in l.strings.iter() {
        let key_ok = (1..=64).contains(&key.len())
            && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
        if !key_ok {
            return Err(format!("locale `{}`: invalid translation key `{key}`", l.id));
        }
        if value.is_empty() || value.len() > MAX_LOCALE_VALUE_BYTES || value.chars().any(char::is_control) {
            return Err(format!(
                "locale `{}`: translation for `{key}` must be 1-{MAX_LOCALE_VALUE_BYTES} bytes without control characters",
                l.id
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "declarative_tests.rs"]
mod tests;
