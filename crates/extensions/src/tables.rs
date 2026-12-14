//! The declarative contributions of every registered extension, as tables the UI reads (themes, snippets,
//! keybindings), plus the languages they put in `formats::languages`. Rebuilt whenever registrations change.

use crate::{
    declarative::{KeybindingDecl, ThemeDecl},
    manifest::{ContextMenuSlot, ViewIcon, ViewSlot},
    runtime::{Entry, Runtime},
    shortcut::Shortcut,
};
use formats_core::languages::{self, Language};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeEntry {
    /// `<extension id>/<theme id>`: what the `theme` setting stores.
    pub key: String,
    pub extension_name: String,
    pub theme: ThemeDecl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetEntry {
    pub handle: u32,
    pub extension: String,
    pub extension_name: String,
    pub prefix: String,
    pub title: String,
    pub body: String,
    pub extensions: Vec<String>,
}

impl SnippetEntry {
    /// Whether the snippet applies to a file with extension `ext` (none = untitled).
    pub fn applies_to(&self, ext: Option<&str>) -> bool {
        self.extensions.is_empty() || ext.is_some_and(|e| self.extensions.iter().any(|x| x.eq_ignore_ascii_case(e)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEntry {
    pub extension_name: String,
    pub command: String,
    pub shortcut: Shortcut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleEntry {
    pub language_tag: String,
    pub rtl: bool,
    pub font: Option<(crate::locale_font::LocaleFont, std::path::PathBuf)>,
    /// `<extension id>/<locale id>`: what the `language` setting stores.
    pub key: String,
    pub id: String,
    pub name: String,
    pub extension_name: String,
    pub strings: Arc<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecEntry {
    pub handle: u32,
    pub extension: String,
    pub extension_name: String,
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub text_format: String,
    pub decode: bool,
    pub encode: bool,
}

impl CodecEntry {
    pub fn matches_extension(&self, ext: &str) -> bool {
        self.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionViewContribution {
    pub handle: u32,
    pub ext_id: String,
    pub ext_name: String,
    pub view_id: String,
    pub title: String,
    pub default_slot: ViewSlot,
    pub icon: ViewIcon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuCommand {
    pub ext_id: String,
    pub ext_name: String,
    pub command_id: String,
    pub title: String,
    pub slot: ContextMenuSlot,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Tables {
    pub themes: Arc<Vec<ThemeEntry>>,
    pub snippets: Arc<Vec<SnippetEntry>>,
    pub keys: Arc<Vec<KeyEntry>>,
    pub locales: Arc<Vec<LocaleEntry>>,
    pub codecs: Arc<Vec<CodecEntry>>,
    pub views: Arc<Vec<ExtensionViewContribution>>,
    pub context_menu_commands: Arc<Vec<ContextMenuCommand>>,
}

/// Rebuilds the tables; snippet, codec and view handles are kept for entries that still exist.
pub(crate) fn build(entries: &[Entry], previous: &Tables, next_handle: &mut u32) -> Tables {
    let (mut themes, mut snippets, mut keys, mut locales, mut codecs, mut views, mut context_menu_commands) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut claimed_codec_exts = std::collections::HashSet::new();
    for e in entries {
        let Some(m) = &e.manifest else { continue };
        let c = &m.contributes;
        themes.extend(c.themes.iter().map(|t| ThemeEntry {
            key: format!("{}/{}", e.id, t.id),
            extension_name: m.name.clone(),
            theme: t.clone(),
        }));
        locales.extend(c.locales.iter().map(|l| LocaleEntry {
            key: format!("{}/{}", e.id, l.id),
            id: l.id.clone(),
            language_tag: l.language_tag.clone().unwrap_or_else(|| l.id.clone()),
            rtl: l.direction == crate::declarative::LocaleDirection::Rtl,
            font: l.font.zip(e.package_path.clone()),
            name: l.name.clone(),
            extension_name: m.name.clone(),
            strings: l.strings.clone(),
        }));
        for s in &c.snippets {
            let same = |x: &&SnippetEntry| x.extension == e.id && x.prefix == s.prefix && x.title == s.title;
            let handle = previous.snippets.iter().find(same).map_or_else(
                || {
                    *next_handle += 1;
                    *next_handle
                },
                |x| x.handle,
            );
            snippets.push(SnippetEntry {
                handle,
                extension: e.id.clone(),
                extension_name: m.name.clone(),
                prefix: s.prefix.clone(),
                title: s.title.clone(),
                body: s.body.clone(),
                extensions: s.extensions.clone(),
            });
        }
        keys.extend(c.keybindings.iter().filter_map(|KeybindingDecl { command, key, .. }| {
            Some(KeyEntry {
                extension_name: m.name.clone(),
                command: command.clone(),
                shortcut: Shortcut::parse(key).ok()?,
            })
        }));
        for k in &c.codecs {
            let exts: Vec<String> = k
                .extensions
                .iter()
                .filter(|ext| claimed_codec_exts.insert(ext.to_ascii_lowercase()))
                .cloned()
                .collect();
            if exts.is_empty() {
                continue;
            }
            let same = |x: &&CodecEntry| x.extension == e.id && x.id == k.id;
            let handle = previous.codecs.iter().find(same).map_or_else(
                || {
                    *next_handle += 1;
                    *next_handle
                },
                |x| x.handle,
            );
            codecs.push(CodecEntry {
                handle,
                extension: e.id.clone(),
                extension_name: m.name.clone(),
                id: k.id.clone(),
                name: k.name.clone(),
                extensions: exts,
                text_format: k.text_format.clone(),
                decode: k.decode,
                encode: k.encode,
            });
        }
        for v in &c.views {
            let same = |x: &&ExtensionViewContribution| x.ext_id == e.id && x.view_id == v.id;
            let handle = previous.views.iter().find(same).map_or_else(
                || {
                    *next_handle += 1;
                    *next_handle
                },
                |x| x.handle,
            );
            views.push(ExtensionViewContribution {
                handle,
                ext_id: e.id.clone(),
                ext_name: m.name.clone(),
                view_id: v.id.clone(),
                title: v.title.clone(),
                default_slot: v.default_slot,
                icon: v.icon,
            });
        }
        for cmd in &c.commands {
            for &slot in &cmd.context_menu {
                context_menu_commands.push(ContextMenuCommand {
                    ext_id: e.id.clone(),
                    ext_name: m.name.clone(),
                    command_id: cmd.id.clone(),
                    title: cmd.title.clone(),
                    slot,
                });
            }
        }
    }
    Tables {
        themes: Arc::new(themes),
        snippets: Arc::new(snippets),
        keys: Arc::new(keys),
        locales: Arc::new(locales),
        codecs: Arc::new(codecs),
        views: Arc::new(views),
        context_menu_commands: Arc::new(context_menu_commands),
    }
}

/// Puts an extension's languages into the language registry; returns notes for the ones refused.
pub(crate) fn register_languages(id: &str, manifest: &crate::Manifest) -> Vec<String> {
    let mut notes = Vec::new();
    for l in &manifest.contributes.languages {
        let grammar = match l.compile_grammar() {
            Ok(g) => g,
            Err(e) => {
                notes.push(format!("language `{}`: {e}", l.id));
                continue;
            }
        };
        let language = Language {
            key: format!("{id}/{}", l.id),
            name: l.name.clone(),
            extensions: l.extensions.clone(),
            line_comment: l.line_comment.clone(),
            grammar,
        };
        if let Err(e) = languages::register(language) {
            notes.push(e);
        }
    }
    notes
}

pub(crate) fn unregister_languages(id: &str) {
    languages::unregister_prefix(&format!("{id}/"));
}

impl Runtime {
    /// Themes of every registered extension.
    pub fn themes(&self) -> Arc<Vec<ThemeEntry>> {
        self.inner().tables.themes.clone()
    }

    pub fn snippets(&self) -> Arc<Vec<SnippetEntry>> {
        self.inner().tables.snippets.clone()
    }

    /// Extra shortcuts for built-in commands (the UI drops any that clash with a shortcut already in use).
    pub fn keybindings(&self) -> Arc<Vec<KeyEntry>> {
        self.inner().tables.keys.clone()
    }

    /// UI translations contributed by registered extensions.
    pub fn locales(&self) -> Arc<Vec<LocaleEntry>> {
        self.inner().tables.locales.clone()
    }

    /// Binary document codecs contributed by registered extensions.
    pub fn codecs(&self) -> Arc<Vec<CodecEntry>> {
        self.inner().tables.codecs.clone()
    }

    /// Returns the registered codec matching `path`'s file extension, if any.
    pub fn codec_for_path(&self, path: &std::path::Path) -> Option<CodecEntry> {
        let ext = path.extension()?.to_str()?;
        self.inner().tables.codecs.iter().find(|c| c.matches_extension(ext)).cloned()
    }

    /// Sandboxed extension views contributed by registered extensions.
    pub fn contributed_views(&self) -> Arc<Vec<ExtensionViewContribution>> {
        self.inner().tables.views.clone()
    }

    /// Extension commands contributed to a specific context menu slot (`Editor`, `Explorer`, or `Tab`).
    pub fn context_menu_commands(&self, slot: ContextMenuSlot) -> Vec<ContextMenuCommand> {
        self.inner().tables.context_menu_commands.iter().filter(|c| c.slot == slot).cloned().collect()
    }

    /// Every context-menu command contribution across all slots.
    pub fn all_context_menu_commands(&self) -> Arc<Vec<ContextMenuCommand>> {
        self.inner().tables.context_menu_commands.clone()
    }
}

#[cfg(test)]
#[path = "tables_tests.rs"]
mod tests;
