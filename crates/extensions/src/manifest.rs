//! The extension manifest (`schema` 1, `api` 1), parsed strictly: unknown fields, wrong types and out-of-range
//! values reject the package with a message naming the field. See `docs/extensions/manifest.md`.

use crate::{
    declarative::{self, KeybindingDecl, LanguageDecl, LocaleDecl, SnippetDecl, ThemeDecl},
    settings::SettingSpec,
    shortcut::Shortcut,
    ExtError,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const SCHEMA: u32 = 1;
pub const API: u32 = 1;
pub const MAX_COMMANDS: usize = 64;
pub const MAX_TOOLBAR_ACTIONS_PER_EXTENSION: usize = 3;
pub const MAX_TOOLBAR_ACTIONS_TOTAL: usize = 6;
pub const MAX_CONTEXT_MENUS_PER_COMMAND: usize = 3;
pub const MAX_VIEWS_PER_EXT: usize = 4;
pub const MAX_FORMATS: usize = 8;
pub const MAX_CODECS: usize = 8;
pub const MAX_SETTINGS: usize = 32;
pub const MAX_EXTENSIONS_PER_FORMAT: usize = 16;
pub const DEFAULT_MEMORY_MIB: u32 = 16;
pub const MAX_MEMORY_MIB: u32 = 64;
pub const PERMISSIONS: &[&str] = &["document:read", "document:replace", "storage", crate::internet::PERMISSION];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub api: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub contributes: Contributes,
    #[serde(default)]
    pub limits: ManifestLimits,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contributes {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<FormatDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codecs: Vec<CodecDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub themes: Vec<ThemeDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<LanguageDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<SnippetDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keybindings: Vec<KeybindingDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locales: Vec<LocaleDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ViewDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_control: Option<crate::source_control::Contribution>,
}

fn default_text_format() -> String {
    "markdown".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodecDecl {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    #[serde(default = "default_text_format")]
    pub text_format: String,
    #[serde(default)]
    pub decode: bool,
    #[serde(default)]
    pub encode: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Completion,
    Spelling,
    Status,
    Outline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDecl {
    pub id: String,
    pub kind: ProviderKind,
    pub title: String,
    /// File extensions it serves; empty means every file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

pub const MAX_PROVIDERS: usize = 16;

/// Where a contributed extension view docks by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewSlot {
    #[default]
    Primary,
    Secondary,
    Bottom,
}

/// Built-in vector icons an extension view may display in the sidebar / panel chrome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewIcon {
    #[default]
    List,
    Tree,
    Table,
    Info,
    Check,
    Search,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewDecl {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub default_slot: ViewSlot,
    #[serde(default)]
    pub icon: ViewIcon,
}

/// Context menus where an extension command may appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContextMenuSlot {
    Editor,
    Explorer,
    Tab,
}

impl Contributes {
    /// True when nothing needs code: no commands, formats, settings, providers or views (themes, languages,
    /// snippets and keybindings are data). Such a package must carry no code at all.
    pub fn is_declarative(&self) -> bool {
        self.commands.is_empty()
            && self.formats.is_empty()
            && self.codecs.is_empty()
            && self.settings.is_empty()
            && self.providers.is_empty()
            && self.views.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.is_declarative()
            && self.source_control.is_none()
            && self.themes.is_empty()
            && self.languages.is_empty()
            && self.snippets.is_empty()
            && self.keybindings.is_empty()
            && self.locales.is_empty()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MenuKind {
    #[default]
    None,
    Edit,
    Format,
    View,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    #[default]
    SelectionOrDocument,
    Selection,
    Document,
}

/// Built-in vector icons an extension command may request on the document toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolbarIcon {
    Minify,
    Format,
    Sort,
    Check,
    Sparkle,
    Code,
    Transform,
    Play,
    Filter,
    Copy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolbarSpec {
    pub icon: ToolbarIcon,
    /// Format ids where this icon appears (empty = every document).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub menu: MenuKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default)]
    pub input: InputKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolbar: Option<ToolbarSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_menu: Vec<ContextMenuSlot>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewKind {
    #[default]
    None,
    Tree,
    Table,
    Markdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormatDecl {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub format: bool,
    #[serde(default)]
    pub minify: bool,
    #[serde(default)]
    pub validate: bool,
    #[serde(default)]
    pub preview: PreviewKind,
}

impl FormatDecl {
    /// Whether this format declares support for `kind` (`Format`, `Minify`, `Validate`, or `Preview`).
    pub fn supports(&self, kind: plugin_host::abi::Kind) -> bool {
        use plugin_host::abi::Kind;
        match kind {
            Kind::Format => self.format,
            Kind::Minify => self.minify,
            Kind::Validate => self.validate,
            Kind::Preview => self.preview != PreviewKind::None,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestLimits {
    pub memory_mib: u32,
}

impl Default for ManifestLimits {
    fn default() -> Self {
        Self { memory_mib: DEFAULT_MEMORY_MIB }
    }
}

fn bad(message: impl Into<String>) -> ExtError {
    ExtError::Manifest(message.into())
}

/// `[a-z0-9-]{1,32}`, plus `extra` characters.
fn ident(text: &str, extra: &[char]) -> bool {
    (1..=32).contains(&text.len())
        && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || extra.contains(&c))
}

fn is_forbidden_text_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn label(text: &str, max: usize) -> bool {
    let n = text.chars().count();
    (1..=max).contains(&n) && !text.chars().any(is_forbidden_text_char) && text.trim() == text
}

/// `MAJOR.MINOR.PATCH`, each fitting in a `u32`.
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let mut next = || parts.next().filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

fn unique<'a>(what: &str, ids: impl Iterator<Item = &'a str>) -> Result<(), ExtError> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(bad(format!("{what} id `{id}` is used twice")));
        }
    }
    Ok(())
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(bytes: &[u8]) -> Result<Self, ExtError> {
        let manifest: Manifest = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
        manifest.check()?;
        Ok(manifest)
    }

    pub fn publisher(&self) -> &str {
        self.id.split('.').next().unwrap_or("")
    }

    pub fn version_triple(&self) -> (u32, u32, u32) {
        parse_version(&self.version).unwrap_or_default()
    }

    pub fn has_permission(&self, permission: &str) -> bool {
        self.permissions.iter().any(|p| p == permission)
    }

    pub fn check(&self) -> Result<(), ExtError> {
        if self.schema != SCHEMA {
            return Err(bad(format!("schema must be {SCHEMA}")));
        }
        if self.api != API {
            return Err(bad(format!("api {} is not supported (this Drin supports api {API})", self.api)));
        }
        let parts: Vec<&str> = self.id.split('.').collect();
        if parts.len() != 2 || !parts.iter().all(|p| ident(p, &[])) {
            return Err(bad("id must be `publisher.name` (each 1-32 of a-z, 0-9, -)"));
        }
        if parse_version(&self.version).is_none() {
            return Err(bad("version must be MAJOR.MINOR.PATCH"));
        }
        if !label(&self.name, 64) {
            return Err(bad("name must be 1-64 characters without control characters"));
        }
        if self.description.chars().count() > 280 || self.description.chars().any(is_forbidden_text_char) {
            return Err(bad("description must be at most 280 characters"));
        }
        if let Some(p) = self.permissions.iter().find(|p| !PERMISSIONS.contains(&p.as_str())) {
            return Err(bad(format!("unknown permission `{p}`")));
        }
        unique("permission", self.permissions.iter().map(String::as_str))?;
        if !(1..=MAX_MEMORY_MIB).contains(&self.limits.memory_mib) {
            return Err(bad(format!("limits.memory_mib must be 1-{MAX_MEMORY_MIB}")));
        }
        self.check_contributions()?;
        self.check_permissions()
    }

    fn check_permissions(&self) -> Result<(), ExtError> {
        let c = &self.contributes;
        let has_code = !c.is_declarative() || c.source_control.is_some();
        if !has_code
            && (self.has_permission("document:read")
                || self.has_permission("document:replace")
                || self.has_permission("storage"))
        {
            return Err(bad("data-only extensions cannot request document or storage permissions"));
        }
        if (!c.commands.is_empty()
            || !c.formats.is_empty()
            || !c.codecs.is_empty()
            || !c.providers.is_empty()
            || !c.views.is_empty())
            && !self.has_permission("document:read")
        {
            return Err(bad(
                "extensions with commands, formats, codecs, providers or views must declare `document:read`",
            ));
        }
        if (c.formats.iter().any(|f| f.format || f.minify) || c.codecs.iter().any(|k| k.encode))
            && !self.has_permission("document:replace")
        {
            return Err(bad("formats with format/minify and codecs with encode must declare `document:replace`"));
        }
        Ok(())
    }

    fn check_contributions(&self) -> Result<(), ExtError> {
        let c = &self.contributes;
        if c.commands.len() > MAX_COMMANDS || c.formats.len() > MAX_FORMATS || c.settings.len() > MAX_SETTINGS {
            return Err(bad(format!(
                "at most {MAX_COMMANDS} commands, {MAX_FORMATS} formats and {MAX_SETTINGS} settings"
            )));
        }
        let mut toolbar_count = 0usize;
        for cmd in &c.commands {
            if !ident(&cmd.id, &[]) || !label(&cmd.title, 64) {
                return Err(bad(format!("command `{}` needs an id (a-z, 0-9, -) and a 1-64 character title", cmd.id)));
            }
            if let Some(key) = &cmd.key {
                Shortcut::parse(key).map_err(|e| bad(format!("command `{}` key: {e}", cmd.id)))?;
            }
            if let Some(tb) = &cmd.toolbar {
                toolbar_count += 1;
                if tb.formats.len() > MAX_EXTENSIONS_PER_FORMAT || !tb.formats.iter().all(|f| ident(f, &[])) {
                    return Err(bad(format!(
                        "command `{}` toolbar.formats: up to {MAX_EXTENSIONS_PER_FORMAT} valid format ids",
                        cmd.id
                    )));
                }
            }
            if cmd.context_menu.len() > MAX_CONTEXT_MENUS_PER_COMMAND {
                return Err(bad(format!(
                    "command `{}` context_menu: at most {MAX_CONTEXT_MENUS_PER_COMMAND} slots",
                    cmd.id
                )));
            }
            let mut seen_slots = HashSet::new();
            for slot in &cmd.context_menu {
                if !seen_slots.insert(*slot) {
                    return Err(bad(format!("command `{}` context_menu lists the same slot twice", cmd.id)));
                }
            }
        }
        if toolbar_count > MAX_TOOLBAR_ACTIONS_PER_EXTENSION {
            return Err(bad(format!("at most {MAX_TOOLBAR_ACTIONS_PER_EXTENSION} toolbar actions per extension")));
        }
        unique("command", c.commands.iter().map(|x| x.id.as_str()))?;
        for f in &c.formats {
            if !ident(&f.id, &[]) || !label(&f.name, 64) {
                return Err(bad(format!("format `{}` needs an id (a-z, 0-9, -) and a 1-64 character name", f.id)));
            }
            let ext_ok = |e: &String| {
                (1..=16).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            };
            if f.extensions.len() > MAX_EXTENSIONS_PER_FORMAT || !f.extensions.iter().all(ext_ok) {
                return Err(bad(format!("format `{}`: up to 16 extensions of 1-16 lowercase letters or digits", f.id)));
            }
        }
        unique("format", c.formats.iter().map(|x| x.id.as_str()))?;
        if c.codecs.len() > MAX_CODECS {
            return Err(bad(format!("at most {MAX_CODECS} codecs")));
        }
        for k in &c.codecs {
            if !ident(&k.id, &[]) || !label(&k.name, 64) {
                return Err(bad(format!("codec `{}` needs an id (a-z, 0-9, -) and a 1-64 character name", k.id)));
            }
            if !k.decode && !k.encode {
                return Err(bad(format!("codec `{}` must enable decode, encode, or both", k.id)));
            }
            if !ident(&k.text_format, &[]) {
                return Err(bad(format!("codec `{}` has invalid text_format `{}`", k.id, k.text_format)));
            }
            let ext_ok = |e: &String| {
                (1..=16).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            };
            if k.extensions.is_empty()
                || k.extensions.len() > MAX_EXTENSIONS_PER_FORMAT
                || !k.extensions.iter().all(ext_ok)
            {
                return Err(bad(format!("codec `{}`: 1-16 extensions of 1-16 lowercase letters or digits", k.id)));
            }
            if let Some(ext) = k.extensions.iter().find(|e| formats_core::registry::is_builtin_extension(e)) {
                return Err(bad(format!("codec `{}` cannot shadow built-in format extension `.{ext}`", k.id)));
            }
        }
        unique("codec", c.codecs.iter().map(|x| x.id.as_str()))?;
        for s in &c.settings {
            if !ident(&s.id.to_ascii_lowercase(), &['_']) || !label(&s.title, 64) {
                return Err(bad(format!(
                    "setting `{}` needs an id (letters, digits, -, _) and a 1-64 character title",
                    s.id
                )));
            }
            s.check().map_err(bad)?;
        }
        unique("setting", c.settings.iter().map(|x| x.id.as_str()))?;
        if c.providers.len() > MAX_PROVIDERS {
            return Err(bad(format!("at most {MAX_PROVIDERS} providers")));
        }
        for p in &c.providers {
            let ext_ok = |e: &String| {
                (1..=16).contains(&e.len()) && e.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            };
            if !ident(&p.id, &[]) || !label(&p.title, 64) || p.extensions.len() > 16 || !p.extensions.iter().all(ext_ok)
            {
                return Err(bad(format!(
                    "provider `{}` needs an id, a 1-64 character title and up to 16 lowercase extensions",
                    p.id
                )));
            }
        }
        unique("provider", c.providers.iter().map(|x| x.id.as_str()))?;
        if c.views.len() > MAX_VIEWS_PER_EXT {
            return Err(bad(format!("at most {MAX_VIEWS_PER_EXT} views per extension")));
        }
        for v in &c.views {
            if !ident(&v.id, &[]) || !label(&v.title, 64) {
                return Err(bad(format!("view `{}` needs an id (a-z, 0-9, -) and a 1-64 character title", v.id)));
            }
        }
        unique("view", c.views.iter().map(|x| x.id.as_str()))?;
        if let Some(source_control) = c.source_control {
            source_control.check()?;
        }
        self.check_declarative()
    }

    fn check_declarative(&self) -> Result<(), ExtError> {
        let c = &self.contributes;
        if c.themes.len() > declarative::MAX_THEMES
            || c.languages.len() > declarative::MAX_LANGUAGES
            || c.snippets.len() > declarative::MAX_SNIPPETS
            || c.keybindings.len() > declarative::MAX_KEYBINDINGS
            || c.locales.len() > declarative::MAX_LOCALES
        {
            return Err(bad(format!(
                "at most {} themes, {} languages, {} snippets, {} keybindings and {} locales",
                declarative::MAX_THEMES,
                declarative::MAX_LANGUAGES,
                declarative::MAX_SNIPPETS,
                declarative::MAX_KEYBINDINGS,
                declarative::MAX_LOCALES
            )));
        }
        c.themes.iter().try_for_each(declarative::check_theme).map_err(bad)?;
        unique("theme", c.themes.iter().map(|t| t.id.as_str()))?;
        c.languages.iter().try_for_each(declarative::check_language).map_err(bad)?;
        unique("language", c.languages.iter().map(|l| l.id.as_str()))?;
        c.locales.iter().try_for_each(declarative::check_locale).map_err(bad)?;
        unique("locale", c.locales.iter().map(|l| l.id.as_str()))?;
        c.snippets.iter().try_for_each(declarative::check_snippet).map_err(bad)?;
        c.keybindings.iter().try_for_each(declarative::check_keybinding).map_err(bad)
    }
}

#[cfg(test)]
#[path = "manifest_tests.rs"]
mod tests;
