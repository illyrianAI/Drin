//! What the Extensions panel shows: one view per registered or installed extension.

use crate::{
    manifest::Manifest,
    policy::PolicyState,
    runtime::{lock, Entry, Inner, Origin, Runtime},
    settings::SettingSpec,
    source_control::GIT_ID,
    state, trust,
};
use plugin_host::SlotStatus;
use serde_json::{Map, Value};
use std::{collections::HashSet, sync::Arc};

/// Everything the Extensions panel shows about one extension.
#[derive(Debug, Clone)]
pub struct ExtensionView {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub origin: Origin,
    pub enabled: bool,
    /// `None` when unsigned.
    pub signer: Option<String>,
    pub trusted: bool,
    pub policy_trusted: bool,
    pub permissions: Vec<String>,
    /// Consent can only be changed for the exact extension version rendered here.
    pub internet: Option<InternetView>,
    pub commands: Vec<String>,
    pub formats: Vec<String>,
    /// Ids of the formats it contributes (to find the extension behind a tab's format).
    pub format_ids: Vec<String>,
    /// Carries no code: themes, languages, snippets and keybindings only.
    pub data_only: bool,
    /// One line per declarative contribution (`Theme: Paper (light)`, `Language: Python (.py)`, …).
    pub declarative: Vec<String>,
    pub settings: Vec<(SettingSpec, Value)>,
    pub previous_version: Option<String>,
    pub status: Option<SlotStatus>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct InternetView {
    pub pin: String,
    pub grant: crate::internet::InternetGrant,
    pub available: bool,
}

impl Runtime {
    /// Fast check whether any loaded/registered extension has failed this session (for UI activity badges).
    pub fn has_failure(&self) -> bool {
        self.inner().entries.iter().any(|e| e.slot.as_ref().is_some_and(|s| s.has_failure()))
    }

    /// Returns the display name for `id` without materializing full [`ExtensionView`] clones.
    pub fn display_name(&self, id: &str) -> Option<String> {
        let inner = self.inner();
        if let Some(git) = inner.state.builtin_git.as_ref().filter(|g| inner.builtin_git && g.id() == id) {
            return Some(git.current.manifest.name.clone());
        }
        if let Some(entry) = inner.entries.iter().find(|e| e.id == id) {
            return Some(entry.manifest.as_ref().map_or_else(|| entry.id.clone(), |m| m.name.clone()));
        }
        inner
            .state
            .extensions
            .iter()
            .find(|i| !inner.reserves_git(i.id()) && i.id() == id)
            .map(|i| i.current.manifest.name.clone())
    }

    /// Builds the view for a single extension `id` without cloning every other extension's metadata.
    pub fn view(&self, id: &str) -> Option<ExtensionView> {
        let inner = self.inner();
        if let Some(git) = inner.state.builtin_git.as_ref().filter(|g| inner.builtin_git && g.id() == id) {
            return Some(build_builtin_view(&inner, git, true));
        }
        if let Some(entry) = inner.entries.iter().find(|e| e.id == id) {
            return Some(build_entry_view(&inner, entry, true));
        }
        inner
            .state
            .extensions
            .iter()
            .find(|i| !inner.reserves_git(i.id()) && i.id() == id)
            .map(|i| build_installed_view(&inner, i, true))
    }

    pub fn views(&self) -> Vec<ExtensionView> {
        build_views(&self.inner(), true)
    }

    /// Shared, display-only rows for the sidebar. Settings, grants and command details are
    /// deliberately omitted. Query `view` for live counters and before opening a details page.
    pub fn catalog(&self) -> Arc<Vec<ExtensionView>> {
        let mut inner = self.inner();
        if let Some((generation, cached)) = &inner.catalog {
            // Activations and format failures can occur without changing registrations.
            let skip_git = usize::from(inner.builtin_git && inner.state.builtin_git.is_some());
            if *generation == inner.generation
                && inner.entries.iter().zip(cached.iter().skip(skip_git)).all(|(e, v)| match (&e.slot, &v.status) {
                    (None, None) => true,
                    (Some(slot), Some(state)) => {
                        slot.is_loaded() == state.loaded
                            && slot.has_failure() == state.failure.is_some()
                            && slot.is_revoked() == state.revoked
                    }
                    _ => false,
                })
            {
                return cached.clone();
            }
        }
        let rows = Arc::new(build_views(&inner, false));
        inner.catalog = Some((inner.generation, rows.clone()));
        rows
    }

    /// Zero-view-clone lookup: returns `(id, name)` of the first installed-but-disabled `.dpx` extension
    /// declaring a format or language for `ext` (lowercase, without leading dot).
    pub fn disabled_ext_for_file_ext(&self, ext: &str) -> Option<(String, String)> {
        let inner = self.inner();
        for i in &inner.state.extensions {
            if i.enabled || inner.policy.is_blocked(i.id(), &i.current.sha256) {
                continue;
            }
            let c = &i.current.manifest.contributes;
            let handles = c.formats.iter().any(|f| f.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
                || c.languages.iter().any(|l| l.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)));
            if handles {
                return Some((i.id().to_owned(), i.current.manifest.name.clone()));
            }
        }
        None
    }
}

fn build_views(inner: &Inner, details: bool) -> Vec<ExtensionView> {
    let mut views =
        Vec::with_capacity(inner.entries.len().max(inner.state.extensions.len()) + usize::from(inner.builtin_git));
    if let Some(git) = inner.state.builtin_git.as_ref().filter(|_| inner.builtin_git) {
        views.push(build_builtin_view(inner, git, details));
    }
    let mut registered = HashSet::with_capacity(inner.entries.len());
    for e in &inner.entries {
        registered.insert(e.id.as_str());
        views.push(build_entry_view(inner, e, details));
    }
    for i in &inner.state.extensions {
        if !inner.reserves_git(i.id()) && !registered.contains(i.id()) {
            views.push(build_installed_view(inner, i, details));
        }
    }
    views
}

fn build_builtin_view(inner: &Inner, git: &state::Installed, details: bool) -> ExtensionView {
    let mut view = view_of(
        git.id().to_owned(),
        Some(&git.current.manifest),
        Origin::Builtin,
        inner.builtin_git_active().is_some(),
        details,
    );
    view.trusted = true;
    if details {
        fill_internet(&mut view, git, inner.internet_enabled(git));
    }
    if inner.policy.is_blocked(git.id(), &git.current.sha256) {
        view.notes.push("Blocked by the administrator.".into());
    }
    view
}

fn build_entry_view(inner: &Inner, e: &Entry, details: bool) -> ExtensionView {
    let installed = inner.state.get(&e.id);
    let mut v = view_of(e.id.clone(), e.manifest.as_deref(), e.origin, true, details);
    v.status = e.slot.as_ref().map(|s| s.status());
    if details {
        v.notes.extend(e.notes.iter().cloned());
    }
    if let Some(i) = installed.filter(|_| e.origin == Origin::Installed) {
        fill_installed(&mut v, i, &inner.state.trusted_keys, &inner.policy);
        if details {
            fill_internet(&mut v, i, inner.internet_enabled(i));
        }
    } else if let Some(signer) = &e.signer {
        v.signer = Some(trust::fingerprint(signer));
        v.policy_trusted = inner.policy.trusted_keys().contains(signer);
        v.trusted = v.policy_trusted || inner.state.trusted_keys.contains(signer);
    }
    if let Some(m) = e.manifest.as_ref().filter(|_| details) {
        v.settings = settings_view(m, &lock(&e.settings));
    }
    v
}

fn build_installed_view(inner: &Inner, i: &state::Installed, details: bool) -> ExtensionView {
    let mut v = view_of(i.id().to_owned(), Some(&i.current.manifest), Origin::Installed, false, details);
    fill_installed(&mut v, i, &inner.state.trusted_keys, &inner.policy);
    if details {
        fill_internet(&mut v, i, inner.internet_enabled(i));
    }
    if details {
        v.settings = settings_view(&i.current.manifest, &i.settings);
    }
    if inner.policy.is_blocked(i.id(), &i.current.sha256) {
        v.notes.push("Blocked by the administrator.".into());
    }
    if inner.reserves_git(i.id()) {
        debug_assert_eq!(i.id(), GIT_ID);
    }
    v
}

fn view_of(id: String, m: Option<&Manifest>, origin: Origin, enabled: bool, details: bool) -> ExtensionView {
    let full = m.filter(|_| details);
    ExtensionView {
        name: m.map_or_else(|| id.clone(), |m| m.name.clone()),
        id,
        version: m.map_or_else(String::new, |m| m.version.clone()),
        description: m.map_or_else(String::new, |m| m.description.clone()),
        origin,
        enabled,
        signer: None,
        trusted: false,
        policy_trusted: false,
        permissions: m.map_or_else(Vec::new, |m| m.permissions.clone()),
        internet: None,
        commands: full.map_or_else(Vec::new, |m| m.contributes.commands.iter().map(|c| c.title.clone()).collect()),
        formats: full.map_or_else(Vec::new, |m| {
            m.contributes.formats.iter().map(|f| format!("{} (.{})", f.name, f.extensions.join(", ."))).collect()
        }),
        format_ids: full.map_or_else(Vec::new, |m| m.contributes.formats.iter().map(|f| f.id.clone()).collect()),
        data_only: m.is_some_and(|m| m.contributes.is_declarative()),
        declarative: m.map_or_else(Vec::new, declarative_lines),
        settings: Vec::new(),
        previous_version: None,
        status: None,
        notes: Vec::new(),
    }
}

fn fill_installed(v: &mut ExtensionView, i: &state::Installed, user_keys: &[String], policy: &PolicyState) {
    v.enabled = i.enabled && v.enabled;
    v.signer = i.current.signer.as_deref().map(trust::fingerprint);
    v.policy_trusted = i.current.signer.as_ref().is_some_and(|k| policy.trusted_keys().contains(k));
    v.trusted = v.policy_trusted || i.current.signer.as_ref().is_some_and(|k| user_keys.contains(k));
    v.previous_version = i.previous.as_ref().map(|p| p.manifest.version.clone());
}

fn fill_internet(v: &mut ExtensionView, i: &state::Installed, available: bool) {
    if i.current.manifest.has_permission(crate::internet::PERMISSION) {
        v.internet = Some(InternetView { pin: i.current.sha256.clone(), grant: i.current.internet.clone(), available });
    }
}

fn settings_view(m: &Manifest, stored: &Map<String, Value>) -> Vec<(SettingSpec, Value)> {
    let values = crate::settings::effective(&m.contributes.settings, stored);
    m.contributes.settings.iter().map(|s| (s.clone(), values.get(&s.id).cloned().unwrap_or(Value::Null))).collect()
}

fn declarative_lines(m: &Manifest) -> Vec<String> {
    let c = &m.contributes;
    let mut lines: Vec<String> =
        c.themes.iter().map(|t| format!("Theme: {} ({})", t.name, if t.dark { "dark" } else { "light" })).collect();
    lines.extend(c.languages.iter().map(|l| {
        let grammar = if l.grammar.is_some() { ", syntax colours" } else { "" };
        format!("Language: {} (.{}){grammar}", l.name, l.extensions.join(", ."))
    }));
    if !c.snippets.is_empty() {
        lines.push(format!("Snippets: {}", c.snippets.len()));
    }
    lines.extend(c.locales.iter().map(|l| format!("Locale: {} ({} strings)", l.name, l.strings.len())));
    lines.extend(c.codecs.iter().map(|co| format!("Codec: {} (.{})", co.name, co.extensions.join(", ."))));
    lines.extend(c.providers.iter().map(|pr| format!("Provider: {}", pr.title)));
    lines.extend(c.views.iter().map(|vw| format!("View: {}", vw.title)));
    lines.extend(c.keybindings.iter().map(|k| format!("Shortcut: {} for {}", k.key, k.command)));
    if c.source_control.is_some() {
        lines.push("Source Control: Git".into());
    }
    lines
}
