use crate::{
    editor_settings::{EditorOverrides, Indentation, ViewMode, WorkspaceOverrides, DEFAULT_TAB_WIDTH},
    store::JsonStore,
};
use std::collections::BTreeMap;

const VERSION: u64 = 1;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 15;
/// Editor font size bounds (points); also the editor text size limits.
pub const MIN_FONT_SIZE: f32 = 8.0;
pub const MAX_FONT_SIZE: f32 = 40.0;
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_BOTTOM_PANEL_HEIGHT: f32 = 240.0;
pub const MIN_SIDEBAR_WIDTH: f32 = 160.0;
pub const MAX_SIDEBAR_WIDTH: f32 = 640.0;
pub const DEFAULT_SIDEBAR_WIDTH: f32 = 264.0;

fn default_bottom_panel_height() -> f32 {
    DEFAULT_BOTTOM_PANEL_HEIGHT
}

fn default_sidebar_width() -> f32 {
    DEFAULT_SIDEBAR_WIDTH
}
/// Full-app UI zoom bounds (scale factor applied via `egui::Context::set_zoom_factor`).
pub const MIN_UI_ZOOM: f32 = 0.75;
pub const MAX_UI_ZOOM: f32 = 2.0;
pub const DEFAULT_UI_ZOOM: f32 = 1.0;

fn default_ui_zoom() -> f32 {
    DEFAULT_UI_ZOOM
}

fn default_true() -> bool {
    true
}

/// Which dock container holds a workbench view (VS Code-style Left/Right/Bottom docking).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockSlot {
    #[default]
    Primary,
    Secondary,
    Bottom,
}

impl DockSlot {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Bottom => "bottom",
        }
    }
}

/// Which side of the window holds the Primary Side Bar (Secondary Side Bar sits opposite).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarSide {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[doc(hidden)]
    pub version: u64,
    pub dark_mode: bool,
    pub word_wrap: bool,
    pub line_numbers: bool,
    pub default_view_mode: ViewMode,
    pub show_sidebar: bool,
    #[serde(default)]
    pub sidebar_side: SidebarSide,
    #[serde(default)]
    pub show_secondary_sidebar: bool,
    #[serde(default = "default_sidebar_width")]
    pub primary_sidebar_width: f32,
    #[serde(default = "default_sidebar_width")]
    pub secondary_sidebar_width: f32,
    #[serde(default)]
    pub show_bottom_panel: bool,
    #[serde(default = "default_bottom_panel_height")]
    pub bottom_panel_height: f32,
    #[serde(default)]
    pub bottom_panel_maximized: bool,
    #[serde(default = "default_true")]
    pub show_breadcrumbs: bool,
    #[serde(default = "default_true")]
    pub show_activity_bar: bool,
    #[serde(default = "default_true")]
    pub show_status_bar: bool,
    /// Center the editor column with horizontal margins on wide windows.
    #[serde(default)]
    pub centered_layout: bool,
    /// Vertical column guide lines drawn in the editor (columns in `1..=500`, sorted, at most 8).
    #[serde(default)]
    pub rulers: Vec<usize>,
    /// Per-view dock overrides (`"files" | "search" | "outline" | "source-control" | "extensions" | "problems" | "output" | "terminal"`).
    #[serde(default)]
    pub view_locations: BTreeMap<String, DockSlot>,
    /// Per-slot view ordering (`"primary" | "secondary" | "bottom"` -> ordered view ids).
    #[serde(default)]
    pub dock_order: BTreeMap<String, Vec<String>>,
    pub smart_typing: bool,
    pub workspace_root: Option<PathBuf>,
    pub font_size: f32,
    #[serde(default = "default_ui_zoom")]
    pub ui_zoom: f32,
    pub recent_files: Vec<PathBuf>,
    /// Extension developer mode: loading unsigned development packages (an admin policy can forbid it).
    pub developer_mode: bool,
    /// Selected extension theme (`<extension id>/<theme id>`); `None` or an unavailable theme uses the built-in one.
    pub theme: Option<String>,
    /// Underline misspelled words when a spelling extension serves the file type.
    pub spell_check: bool,
    /// Render subtle space/tab whitespace indicators in the editor.
    pub show_whitespace: bool,
    /// Pin enclosing heading / scope headers at the top of the editor while scrolling.
    pub sticky_scroll: bool,
    /// Strip trailing spaces and tabs from every line on explicit Save.
    pub trim_trailing_whitespace_on_save: bool,
    /// Ensure non-empty files end with a trailing newline on explicit Save.
    pub insert_final_newline: bool,
    /// Run built-in document formatting on explicit Save when the format supports it.
    pub format_on_save: bool,
    /// Built-in extensions explicitly enabled by the user (opt-in built-ins start disabled).
    pub enabled_builtins: Vec<String>,
    /// Default-enabled built-in extensions explicitly disabled by the user.
    pub disabled_builtins: Vec<String>,
    /// Per-built-in extension settings (`<builtin id>` -> `<setting key>` -> scalar JSON value).
    pub builtin_settings: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// Extension ids (built-in or `.dpx`) for which the user clicked "Don't ask again".
    pub dismissed_suggestions: Vec<String>,
    /// Show live RAM and CPU usage in the status bar (`true` polls `/proc` every 5 s on Linux).
    pub show_resource_usage: bool,
    /// Display language. `None` follows the OS. Other values are built-in codes or `<ext>/<locale>`.
    pub language: Option<String>,
    pub indentation: Indentation,
    pub tab_width: u8,
    pub file_type_editor: BTreeMap<String, EditorOverrides>,
    pub workspace_editor: BTreeMap<PathBuf, WorkspaceOverrides>,
    /// A missing command inherits its bindings. An empty list unbinds it.
    pub shortcuts: BTreeMap<String, Vec<String>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            dark_mode: true,
            word_wrap: false,
            line_numbers: true,
            default_view_mode: ViewMode::Preview,
            show_sidebar: false,
            sidebar_side: SidebarSide::Left,
            show_secondary_sidebar: false,
            primary_sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            secondary_sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            show_bottom_panel: false,
            bottom_panel_height: DEFAULT_BOTTOM_PANEL_HEIGHT,
            bottom_panel_maximized: false,
            show_breadcrumbs: true,
            show_activity_bar: true,
            show_status_bar: true,
            centered_layout: false,
            rulers: Vec::new(),
            view_locations: BTreeMap::new(),
            dock_order: BTreeMap::new(),
            smart_typing: false,
            workspace_root: None,
            font_size: DEFAULT_FONT_SIZE,
            ui_zoom: DEFAULT_UI_ZOOM,
            recent_files: Vec::new(),
            developer_mode: false,
            theme: None,
            spell_check: true,
            show_whitespace: false,
            sticky_scroll: true,
            trim_trailing_whitespace_on_save: false,
            insert_final_newline: false,
            format_on_save: false,
            enabled_builtins: Vec::new(),
            disabled_builtins: Vec::new(),
            builtin_settings: BTreeMap::new(),
            dismissed_suggestions: Vec::new(),
            show_resource_usage: true,
            language: None,
            indentation: Indentation::default(),
            tab_width: DEFAULT_TAB_WIDTH,
            file_type_editor: BTreeMap::new(),
            workspace_editor: BTreeMap::new(),
            shortcuts: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub const FILE: &'static str = "settings.json";

    /// Moves `path` to the front of the recent list.
    pub fn add_recent(&mut self, path: &Path) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_owned());
        self.recent_files.truncate(MAX_RECENT);
    }

    /// Builds settings from untrusted JSON: every field that has the right type is kept, every other one keeps its
    /// default, and the result is sanitised.
    pub fn from_value(value: &serde_json::Value) -> Self {
        use serde::Deserialize;
        let mut s = Self::default();
        let Some(map) = value.as_object() else { return s };
        macro_rules! field {
            ($($name:ident),*) => {$(
                if let Some(v) = map.get(stringify!($name)).and_then(|v| Deserialize::deserialize(v).ok()) {
                    s.$name = v;
                }
            )*};
        }
        field!(
            dark_mode,
            word_wrap,
            line_numbers,
            default_view_mode,
            show_sidebar,
            sidebar_side,
            show_secondary_sidebar,
            primary_sidebar_width,
            secondary_sidebar_width,
            show_bottom_panel,
            bottom_panel_height,
            bottom_panel_maximized,
            show_breadcrumbs,
            show_activity_bar,
            show_status_bar,
            centered_layout,
            view_locations,
            dock_order,
            smart_typing,
            workspace_root,
            font_size,
            ui_zoom,
            recent_files,
            developer_mode,
            theme,
            spell_check,
            show_whitespace,
            sticky_scroll,
            trim_trailing_whitespace_on_save,
            insert_final_newline,
            format_on_save,
            enabled_builtins,
            disabled_builtins,
            builtin_settings,
            dismissed_suggestions,
            show_resource_usage,
            language,
            indentation,
            tab_width
        );
        s.load_editor_overrides(value);
        if let Some(rulers) = map.get("rulers").and_then(serde_json::Value::as_array) {
            let raw = rulers.iter().filter_map(|v| v.as_u64().and_then(|n| usize::try_from(n).ok())).collect();
            s.rulers = sanitize_rulers(raw);
        }
        if let Some(shortcuts) = map.get("shortcuts").and_then(serde_json::Value::as_object) {
            s.shortcuts = shortcuts
                .iter()
                .filter_map(|(id, sequence)| {
                    let sequence = sequence.as_array()?;
                    let bindings: Vec<_> = sequence
                        .iter()
                        .filter_map(|key| key.as_str())
                        .filter(|key| valid_key(key))
                        .take(8)
                        .map(str::to_owned)
                        .collect();
                    (valid_command_id(id) && (sequence.is_empty() || !bindings.is_empty()))
                        .then(|| (id.clone(), bindings))
                })
                .take(512)
                .collect();
        }
        if !map.contains_key("version") && s.language.is_none() {
            s.language = Some("en".into());
        }
        s.sanitize();
        s
    }

    /// Makes hostile or stale values safe: finite in-range font size, at most `MAX_RECENT` distinct absolute recent
    /// files, an absolute workspace root.
    pub fn sanitize(&mut self) {
        if !self.font_size.is_finite() {
            self.font_size = DEFAULT_FONT_SIZE;
        }
        self.font_size = self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if !self.bottom_panel_height.is_finite() {
            self.bottom_panel_height = DEFAULT_BOTTOM_PANEL_HEIGHT;
        }
        self.bottom_panel_height = self.bottom_panel_height.clamp(110.0, 1200.0);
        if !self.primary_sidebar_width.is_finite() {
            self.primary_sidebar_width = DEFAULT_SIDEBAR_WIDTH;
        }
        self.primary_sidebar_width = self.primary_sidebar_width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        if !self.secondary_sidebar_width.is_finite() {
            self.secondary_sidebar_width = DEFAULT_SIDEBAR_WIDTH;
        }
        self.secondary_sidebar_width = self.secondary_sidebar_width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        if !self.ui_zoom.is_finite() {
            self.ui_zoom = DEFAULT_UI_ZOOM;
        }
        self.ui_zoom = self.ui_zoom.clamp(MIN_UI_ZOOM, MAX_UI_ZOOM);
        let mut recent: Vec<PathBuf> = Vec::new();
        for raw in std::mem::take(&mut self.recent_files) {
            if recent.len() == MAX_RECENT {
                break;
            }
            let p = crate::files::strip_verbatim(raw);
            if p.is_absolute() && !recent.contains(&p) {
                recent.push(p);
            }
        }
        self.recent_files = recent;
        self.workspace_root = self.workspace_root.take().map(crate::files::strip_verbatim).filter(|p| p.is_absolute());
        if self.theme.as_ref().is_some_and(|t| t.is_empty() || t.len() > 128 || t.chars().any(char::is_control)) {
            self.theme = None;
        }
        if self.language.as_ref().is_some_and(|l| l.is_empty() || l.len() > 128 || l.chars().any(char::is_control)) {
            self.language = None;
        }
        self.sanitize_editor();
        self.rulers = sanitize_rulers(std::mem::take(&mut self.rulers));
        let mut count = 0;
        self.shortcuts.retain(|id, keys| {
            let disabled = keys.is_empty();
            keys.retain(|key| valid_key(key));
            keys.truncate(8);
            let valid = (disabled || !keys.is_empty()) && count < 512 && valid_command_id(id);
            count += usize::from(valid);
            valid
        });
        sanitize_id_list(&mut self.enabled_builtins);
        self.enabled_builtins.retain(|id| !Self::is_builtin_locked_disabled(id));
        sanitize_id_list(&mut self.disabled_builtins);
        sanitize_builtin_settings(&mut self.builtin_settings);
        sanitize_id_list(&mut self.dismissed_suggestions);
        self.view_locations.retain(|k, _| is_valid_dock_view(k));
        self.dock_order.retain(|slot_key, ids| {
            if !matches!(slot_key.as_str(), "primary" | "secondary" | "bottom") {
                return false;
            }
            let mut clean = Vec::new();
            for id in std::mem::take(ids) {
                if clean.len() == 16 {
                    break;
                }
                if is_valid_dock_view(&id) && !clean.contains(&id) {
                    clean.push(id);
                }
            }
            *ids = clean;
            !ids.is_empty()
        });
    }

    /// Returns the effective dock slot for a workbench view id, falling back to `default_slot`.
    pub fn dock_slot_for_with_default(&self, view_id: &str, default_slot: DockSlot) -> DockSlot {
        self.view_locations.get(view_id).copied().unwrap_or(default_slot)
    }

    /// Returns the effective dock slot for a built-in workbench view id.
    pub fn dock_slot_for(&self, view_id: &str) -> DockSlot {
        let default_slot = match view_id {
            "problems" | "output" | "terminal" => DockSlot::Bottom,
            "agent" => DockSlot::Secondary,
            _ => DockSlot::Primary,
        };
        self.dock_slot_for_with_default(view_id, default_slot)
    }

    /// Returns dynamic/built-in `candidates` `(id, label, default_slot)` docked in `slot`, ordered by `dock_order`.
    pub fn ordered_cow_views_in(
        &self,
        slot: DockSlot,
        candidates: &[(std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>, DockSlot)],
    ) -> Vec<(std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>)> {
        let mut in_slot: Vec<(std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>)> = candidates
            .iter()
            .filter(|(id, _, def)| self.dock_slot_for_with_default(id.as_ref(), *def) == slot)
            .map(|(id, label, _)| (id.clone(), label.clone()))
            .collect();
        let Some(order) = self.dock_order.get(slot.key()) else {
            return in_slot;
        };
        let mut out = Vec::with_capacity(in_slot.len());
        for wanted in order {
            if let Some(pos) = in_slot.iter().position(|(id, _)| id.as_ref() == wanted.as_str()) {
                out.push(in_slot.remove(pos));
            }
        }
        out.extend(in_slot);
        out
    }

    /// Returns `candidates` docked in `slot`, ordered by `dock_order` with remaining candidates in default order.
    pub fn ordered_views_in(
        &self,
        slot: DockSlot,
        candidates: &[(&'static str, &'static str)],
    ) -> Vec<(&'static str, &'static str)> {
        let mut in_slot: Vec<(&'static str, &'static str)> =
            candidates.iter().copied().filter(|(id, _)| self.dock_slot_for(id) == slot).collect();
        let Some(order) = self.dock_order.get(slot.key()) else {
            return in_slot;
        };
        let mut out = Vec::with_capacity(in_slot.len());
        for wanted in order {
            if let Some(pos) = in_slot.iter().position(|(id, _)| *id == wanted.as_str()) {
                out.push(in_slot.remove(pos));
            }
        }
        out.extend(in_slot);
        out
    }

    /// Moves `view` into `slot` and optionally inserts it at `insert_index` within that slot's `dock_order`.
    pub fn move_view_to_slot(
        &mut self,
        view: &str,
        slot: DockSlot,
        insert_index: Option<usize>,
        all_view_ids: &[&str],
    ) {
        if !is_valid_dock_view(view) {
            return;
        }
        self.view_locations.insert(view.to_owned(), slot);
        for (k, list) in &mut self.dock_order {
            if k != slot.key() {
                list.retain(|id| id != view);
            }
        }
        let mut ordered: Vec<String> = Vec::new();
        if let Some(existing) = self.dock_order.get(slot.key()) {
            for id in existing {
                if self.dock_slot_for(id) == slot && id != view && !ordered.contains(id) {
                    ordered.push(id.clone());
                }
            }
        }
        for &id in all_view_ids {
            if self.dock_slot_for(id) == slot && id != view && !ordered.iter().any(|x| x == id) {
                ordered.push(id.to_owned());
            }
        }
        let idx = insert_index.map_or(ordered.len(), |i| i.min(ordered.len()));
        ordered.insert(idx, view.to_owned());
        self.dock_order.insert(slot.key().to_owned(), ordered);
        self.dock_order.retain(|_, list| !list.is_empty());
    }

    /// Reorders `view` inside `slot` to `insert_index`.
    pub fn reorder_view_in_slot(&mut self, slot: DockSlot, view: &str, insert_index: usize, all_view_ids: &[&str]) {
        self.move_view_to_slot(view, slot, Some(insert_index), all_view_ids);
    }

    pub fn builtin_setting(&self, ext_id: &str, key: &str) -> Option<&serde_json::Value> {
        self.builtin_settings.get(ext_id)?.get(key)
    }

    pub fn set_builtin_setting(&mut self, ext_id: &str, key: &str, value: serde_json::Value) {
        if !valid_builtin_key(ext_id) || !valid_builtin_key(key) || !valid_builtin_value(&value) {
            return;
        }
        if !self.builtin_settings.contains_key(ext_id) && self.builtin_settings.len() >= 32 {
            return;
        }
        let map = self.builtin_settings.entry(ext_id.to_owned()).or_default();
        if !map.contains_key(key) && map.len() >= 16 {
            return;
        }
        map.insert(key.to_owned(), value);
    }

    /// Returns whether a built-in extension is permanently disabled and cannot be enabled by users.
    pub fn is_builtin_locked_disabled(id: &str) -> bool {
        LOCKED_DISABLED_BUILTINS.contains(&id)
    }

    pub fn is_builtin_enabled(&self, id: &str) -> bool {
        if Self::is_builtin_locked_disabled(id) {
            return false;
        }
        if DEFAULT_ENABLED_BUILTINS.contains(&id) {
            !self.disabled_builtins.iter().any(|x| x == id)
        } else {
            self.enabled_builtins.iter().any(|x| x == id)
        }
    }

    pub fn set_builtin_enabled(&mut self, id: &str, on: bool) {
        if Self::is_builtin_locked_disabled(id) {
            self.enabled_builtins.retain(|x| x != id);
            return;
        }
        if DEFAULT_ENABLED_BUILTINS.contains(&id) {
            self.disabled_builtins.retain(|x| x != id);
            if !on && self.disabled_builtins.len() < 64 {
                self.disabled_builtins.push(id.to_owned());
            }
            return;
        }
        self.enabled_builtins.retain(|x| x != id);
        if on && self.enabled_builtins.len() < 64 {
            self.enabled_builtins.push(id.to_owned());
        }
    }

    pub fn is_suggestion_dismissed(&self, id: &str) -> bool {
        self.dismissed_suggestions.iter().any(|x| x == id)
    }

    pub fn dismiss_suggestion(&mut self, id: &str) {
        if !self.is_suggestion_dismissed(id) && self.dismissed_suggestions.len() < 64 {
            self.dismissed_suggestions.push(id.to_owned());
        }
    }

    pub fn load_from(store: &JsonStore) -> Self {
        store.load_value().map(|v| Self::from_value(&v)).unwrap_or_default()
    }

    pub fn load() -> Self {
        JsonStore::in_config_dir(Self::FILE).map(|s| Self::load_from(&s)).unwrap_or_default()
    }

    pub fn save_to(&self, store: &JsonStore) -> crate::IoResult<()> {
        if let Some(version) = store.load_value().and_then(|value| value.get("version")?.as_u64()) {
            if version > VERSION {
                return Err(crate::IoError::SettingsVersion(version));
            }
        }
        store.save(self)
    }

    pub fn save(&self) -> crate::IoResult<()> {
        self.save_to(&JsonStore::in_config_dir(Self::FILE)?)
    }
}

fn sanitize_rulers(raw: Vec<usize>) -> Vec<usize> {
    let mut seen = [false; 500];
    for col in raw {
        if let Some(slot) = col.checked_sub(1).and_then(|idx| seen.get_mut(idx)) {
            *slot = true;
        }
    }
    let mut out = Vec::new();
    for (idx, &present) in seen.iter().enumerate() {
        if present {
            out.push(idx + 1);
            if out.len() == 8 {
                break;
            }
        }
    }
    out
}

const DEFAULT_ENABLED_BUILTINS: &[&str] = &[];
const LOCKED_DISABLED_BUILTINS: &[&str] = &["drin.agent"];

fn is_valid_dock_view(id: &str) -> bool {
    matches!(
        id,
        "files" | "search" | "outline" | "source-control" | "extensions" | "problems" | "output" | "terminal" | "agent"
    ) || id.strip_prefix("ext:").is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 100
            && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'/'))
    })
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 80 && key.is_ascii() && !key.chars().any(char::is_control)
}

fn valid_command_id(id: &str) -> bool {
    (1..=160).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
}

fn valid_builtin_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 64 && !key.chars().any(char::is_control)
}

fn valid_builtin_value(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Bool(_) | serde_json::Value::Number(_) => true,
        serde_json::Value::String(s) => s.len() <= 256 && !s.chars().any(char::is_control),
        _ => false,
    }
}

fn sanitize_builtin_settings(settings: &mut BTreeMap<String, BTreeMap<String, serde_json::Value>>) {
    let mut clean = BTreeMap::new();
    for (ext_id, entries) in std::mem::take(settings) {
        if clean.len() == 32 {
            break;
        }
        if !valid_builtin_key(&ext_id) {
            continue;
        }
        let mut inner = BTreeMap::new();
        for (key, value) in entries {
            if inner.len() == 16 {
                break;
            }
            if valid_builtin_key(&key) && valid_builtin_value(&value) {
                inner.insert(key, value);
            }
        }
        if !inner.is_empty() {
            clean.insert(ext_id, inner);
        }
    }
    *settings = clean;
}

fn sanitize_id_list(list: &mut Vec<String>) {
    let mut clean = Vec::new();
    for id in std::mem::take(list) {
        if clean.len() == 64 {
            break;
        }
        if !id.is_empty() && id.len() <= 64 && !id.chars().any(char::is_control) && !clean.contains(&id) {
            clean.push(id);
        }
    }
    *list = clean;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_language_migrates_and_future_versions_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        store.save(&serde_json::json!({"word_wrap": true, "language": null})).unwrap();
        let legacy = Settings::load_from(&store);
        assert!(legacy.word_wrap);
        assert_eq!(legacy.language.as_deref(), Some("en"));
        legacy.save_to(&store).unwrap();
        assert_eq!(store.load_value().unwrap()["version"], VERSION);

        let future = serde_json::json!({"version": VERSION + 1, "advanced": {"keep": true}});
        store.save(&future).unwrap();
        assert!(matches!(legacy.save_to(&store), Err(crate::IoError::SettingsVersion(_))));
        assert_eq!(store.load_value(), Some(future));
    }

    #[test]
    fn malformed_scoped_fields_and_shortcuts_preserve_valid_neighbors() {
        let value = serde_json::json!({
            "version": VERSION,
            "file_type_editor": {
                "txt": "broken",
                "json": { "tab_width": "oops", "word_wrap": true },
                "toml": { "indentation": "tabs" },
            },
            "shortcuts": { "undo": 12, "redo": [true, "Primary+J"], "open": [], "save": [false] }
        });
        let settings = Settings::from_value(&value);
        assert!(!settings.file_type_editor.contains_key("txt"));
        assert_eq!(settings.effective_editor(None, "json").word_wrap, Some(true));
        assert_eq!(settings.effective_editor(None, "json").tab_width, Some(DEFAULT_TAB_WIDTH));
        assert_eq!(settings.effective_editor(None, "toml").indentation, Some(Indentation::Tabs));
        assert_eq!(settings.shortcuts["redo"], ["Primary+J"]);
        assert!(settings.shortcuts["open"].is_empty());
        assert!(!settings.shortcuts.contains_key("save"));
        assert!(!settings.shortcuts.contains_key("undo"));
    }

    #[test]
    fn recent_is_deduped_and_capped() {
        let mut s = Settings::default();
        for i in 0..20 {
            s.add_recent(Path::new(&format!("/f{i}")));
        }
        s.add_recent(Path::new("/f5"));
        assert_eq!(s.recent_files.len(), MAX_RECENT);
        assert_eq!(s.recent_files[0], Path::new("/f5"));
        assert_eq!(s.recent_files.iter().filter(|p| *p == Path::new("/f5")).count(), 1);
    }

    #[test]
    fn partial_json_fills_defaults() {
        let s: Settings = serde_json::from_str(r#"{"dark_mode": false}"#).unwrap();
        assert!(!s.dark_mode && s.line_numbers);
    }

    fn store_in(dir: &tempfile::TempDir) -> JsonStore {
        JsonStore::at(dir.path().join("cfg/settings.json"))
    }

    #[test]
    fn every_field_round_trips_through_a_store() {
        let dir = tempfile::tempdir().unwrap();
        let wanted = Settings {
            dark_mode: false,
            word_wrap: true,
            line_numbers: false,
            default_view_mode: ViewMode::Split,
            show_sidebar: true,
            centered_layout: true,
            rulers: vec![80, 120],
            smart_typing: true,
            workspace_root: Some(dir.path().to_owned()),
            font_size: 21.5,
            ui_zoom: 1.25,
            recent_files: vec![dir.path().join("a.txt"), dir.path().join("b.md")],
            developer_mode: true,
            theme: Some("acme.paper/paper".into()),
            spell_check: false,
            show_whitespace: true,
            enabled_builtins: vec!["drin.csv".into(), "drin.yaml".into()],
            disabled_builtins: vec!["drin.agent".into()],
            builtin_settings: BTreeMap::from([(
                "drin.csv".into(),
                BTreeMap::from([("preview_rows".into(), serde_json::json!(10_000))]),
            )]),
            dismissed_suggestions: vec!["drin.toml".into()],
            show_resource_usage: false,
            language: Some("sq".into()),
            ..Settings::default()
        };
        let store = store_in(&dir);
        wanted.save_to(&store).unwrap();
        assert_eq!(Settings::load_from(&store), wanted);
    }

    #[test]
    fn a_missing_file_gives_defaults_and_each_field_has_a_distinct_default() {
        let dir = tempfile::tempdir().unwrap();
        let d = Settings::default();
        assert_eq!(Settings::load_from(&store_in(&dir)), d);
        assert!(
            d.dark_mode
                && d.line_numbers
                && !d.word_wrap
                && d.default_view_mode == ViewMode::Preview
                && !d.show_sidebar
        );
        assert!(!d.developer_mode, "developer mode is opt-in");
        assert!(d.spell_check, "spell check is on, and does nothing until an extension serves the file type");
        assert_eq!(
            (d.font_size, d.ui_zoom, d.workspace_root, d.recent_files.len()),
            (DEFAULT_FONT_SIZE, DEFAULT_UI_ZOOM, None, 0)
        );
    }

    #[test]
    fn a_wrong_typed_field_loses_only_itself() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"dark_mode": "yes", "word_wrap": true, "font_size": "big", "show_sidebar": true}"#,
        )
        .unwrap();
        let s = Settings::from_value(&v);
        assert!(s.dark_mode, "the default survives a bad value");
        assert!(s.word_wrap && s.show_sidebar, "valid neighbours are kept");
        assert_eq!(s.font_size, DEFAULT_FONT_SIZE);
    }

    #[test]
    fn non_object_documents_give_defaults() {
        for text in ["[]", "42", "\"x\"", "null", "true"] {
            let v: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(Settings::from_value(&v), Settings::default(), "{text}");
        }
    }

    fn abs_test_path(name: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\").join(name)
        } else {
            PathBuf::from("/").join(name)
        }
    }

    #[test]
    fn hostile_values_are_sanitised() {
        let many: Vec<String> =
            (0..200_000).map(|i| abs_test_path(&format!("f{i}")).to_string_lossy().into_owned()).collect();
        let v = serde_json::json!({
            "font_size": 9999.0,
            "ui_zoom": 99.0,
            "recent_files": many,
            "workspace_root": "relative/dir",
        });
        let s = Settings::from_value(&v);
        assert_eq!(s.font_size, MAX_FONT_SIZE);
        assert_eq!(s.ui_zoom, MAX_UI_ZOOM);
        assert_eq!(s.recent_files.len(), MAX_RECENT);
        assert_eq!(s.workspace_root, None, "a relative workspace root is dropped");
        let t = Settings::from_value(&serde_json::json!({ "theme": "x".repeat(200), "language": "bad\nlang" }));
        assert_eq!(t.theme, None, "an implausible theme key is dropped");
        assert_eq!(t.language, None, "a control character language value is dropped");
        let t2 = Settings::from_value(&serde_json::json!({ "language": "x".repeat(200) }));
        assert_eq!(t2.language, None, "an overlong language value is dropped");
        let mut t = Settings { font_size: f32::NAN, ..Default::default() };
        t.sanitize();
        assert_eq!(t.font_size, DEFAULT_FONT_SIZE);
        for (given, want) in [(-5.0, MIN_FONT_SIZE), (0.0, MIN_FONT_SIZE), (f32::INFINITY, DEFAULT_FONT_SIZE)] {
            let mut u = Settings { font_size: given, ..Default::default() };
            u.sanitize();
            assert_eq!(u.font_size, want, "{given}");
        }
        for (given, want) in
            [(0.1, MIN_UI_ZOOM), (9.0, MAX_UI_ZOOM), (f32::NAN, DEFAULT_UI_ZOOM), (f32::INFINITY, DEFAULT_UI_ZOOM)]
        {
            let mut u = Settings { ui_zoom: given, ..Default::default() };
            u.sanitize();
            assert_eq!(u.ui_zoom, want, "ui_zoom {given}");
        }
    }

    #[test]
    fn relative_empty_and_duplicate_recent_files_are_dropped() {
        let a = abs_test_path("a");
        let b = abs_test_path("b");
        let mut s = Settings {
            recent_files: vec!["rel/x".into(), a.clone(), "".into(), a.clone(), b.clone()],
            ..Default::default()
        };
        s.sanitize();
        assert_eq!(s.recent_files, [a, b]);
    }

    #[test]
    fn oversized_deeply_nested_and_garbage_files_give_defaults_without_crashing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        std::fs::create_dir_all(dir.path().join("cfg")).unwrap();
        let path = dir.path().join("cfg/settings.json");
        std::fs::write(&path, format!("{}{{}}", " ".repeat(crate::store::MAX_CONFIG_BYTES as usize + 1))).unwrap();
        assert_eq!(Settings::load_from(&store), Settings::default(), "over the size cap");
        std::fs::write(&path, "[".repeat(200_000)).unwrap();
        assert_eq!(Settings::load_from(&store), Settings::default(), "nesting beyond the parser's depth limit");
        std::fs::write(&path, [0xFFu8, 0xFE, 0x00, 0x01]).unwrap();
        assert_eq!(Settings::load_from(&store), Settings::default(), "binary garbage");
    }

    #[test]
    fn hostile_builtin_and_suggestion_lists_are_sanitized_deduped_and_capped() {
        let mut many: Vec<String> = (0..200).map(|i| format!("drin.ext{i}")).collect();
        many.insert(0, String::new());
        many.insert(1, "bad\nid".into());
        many.insert(2, "x".repeat(100));
        many.insert(3, "drin.ext0".into());
        let v = serde_json::json!({
            "enabled_builtins": many,
            "dismissed_suggestions": ["drin.csv", "", "bad\x07id", "drin.csv", "a".repeat(80)],
        });
        let s = Settings::from_value(&v);
        assert_eq!(s.enabled_builtins.len(), 64, "capped at 64 entries");
        assert!(!s.enabled_builtins.iter().any(|x| x.is_empty() || x.len() > 64 || x.chars().any(char::is_control)));
        assert_eq!(s.dismissed_suggestions, vec!["drin.csv".to_owned()]);

        let mut fresh = Settings::default();
        assert!(!fresh.is_builtin_enabled("drin.json"));
        fresh.set_builtin_enabled("drin.json", true);
        assert!(fresh.is_builtin_enabled("drin.json"));
        fresh.set_builtin_enabled("drin.json", false);
        assert!(!fresh.is_builtin_enabled("drin.json"));
        assert!(s.is_suggestion_dismissed("drin.csv"));
        fresh.dismiss_suggestion("drin.json");
        fresh.dismiss_suggestion("drin.json");
        assert_eq!(fresh.dismissed_suggestions.iter().filter(|x| x.as_str() == "drin.json").count(), 1);

        let hostile_builtin = Settings::from_value(&serde_json::json!({
            "builtin_settings": {
                "drin.csv": {
                    "ok_bool": true,
                    "ok_int": 42,
                    "ok_str": "hello",
                    "bad_obj": {"nested": 1},
                    "bad_ctrl": "bad\nval",
                    "bad_len": "x".repeat(300)
                },
                "bad\nid": {"k": 1}
            }
        }));
        assert_eq!(hostile_builtin.builtin_setting("drin.csv", "ok_bool"), Some(&serde_json::json!(true)));
        assert_eq!(hostile_builtin.builtin_setting("drin.csv", "ok_int"), Some(&serde_json::json!(42)));
        assert_eq!(hostile_builtin.builtin_setting("drin.csv", "ok_str"), Some(&serde_json::json!("hello")));
        assert!(hostile_builtin.builtin_setting("drin.csv", "bad_obj").is_none());
        assert!(hostile_builtin.builtin_setting("drin.csv", "bad_ctrl").is_none());
        assert!(hostile_builtin.builtin_setting("drin.csv", "bad_len").is_none());
        assert!(hostile_builtin.builtin_setting("bad\nid", "k").is_none());
    }

    #[test]
    fn dock_layout_widths_and_order_persist_and_sanitize() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let all: &[(&str, &str)] = &[
            ("files", "Explorer"),
            ("search", "Search"),
            ("outline", "Outline"),
            ("problems", "Problems"),
            ("output", "Output"),
            ("terminal", "Terminal"),
        ];
        let all_ids: Vec<&str> = all.iter().map(|(id, _)| *id).collect();
        let mut s = Settings::default();
        assert_eq!(s.primary_sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(s.secondary_sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        s.primary_sidebar_width = 320.0;
        s.secondary_sidebar_width = 410.0;
        s.move_view_to_slot("terminal", DockSlot::Primary, Some(1), &all_ids);
        s.reorder_view_in_slot(DockSlot::Bottom, "output", 0, &all_ids);
        s.save_to(&store).unwrap();

        let loaded = Settings::load_from(&store);
        assert_eq!(loaded.primary_sidebar_width, 320.0);
        assert_eq!(loaded.secondary_sidebar_width, 410.0);
        assert_eq!(loaded.dock_slot_for("terminal"), DockSlot::Primary);
        let primary: Vec<&str> =
            loaded.ordered_views_in(DockSlot::Primary, all).into_iter().map(|(id, _)| id).collect();
        assert_eq!(primary, vec!["files", "terminal", "search", "outline"]);
        let bottom: Vec<&str> = loaded.ordered_views_in(DockSlot::Bottom, all).into_iter().map(|(id, _)| id).collect();
        assert_eq!(bottom, vec!["output", "problems"]);

        let hostile = Settings::from_value(&serde_json::json!({
            "primary_sidebar_width": 9999.0,
            "secondary_sidebar_width": 10.0,
            "view_locations": { "terminal": "secondary", "bogus": "primary" },
            "dock_order": {
                "primary": ["search", "bogus", "search", "files"],
                "bogus_slot": ["files"]
            }
        }));
        assert_eq!(hostile.primary_sidebar_width, MAX_SIDEBAR_WIDTH);
        assert_eq!(hostile.secondary_sidebar_width, MIN_SIDEBAR_WIDTH);
        assert_eq!(hostile.dock_slot_for("terminal"), DockSlot::Secondary);
        assert!(!hostile.view_locations.contains_key("bogus"));
        assert!(!hostile.dock_order.contains_key("bogus_slot"));
        assert_eq!(hostile.dock_order.get("primary").unwrap(), &vec!["search".to_owned(), "files".to_owned()]);
    }

    #[test]
    fn centered_layout_defaults_to_false_and_round_trips() {
        let d = Settings::default();
        assert!(!d.centered_layout);

        let partial: Settings = serde_json::from_str("{}").unwrap();
        assert!(!partial.centered_layout);

        let enabled = Settings { centered_layout: true, ..Settings::default() };
        let json = serde_json::to_string(&enabled).unwrap();
        let decoded: Settings = serde_json::from_str(&json).unwrap();
        assert!(decoded.centered_layout);

        let from_val = Settings::from_value(&serde_json::json!({ "centered_layout": true }));
        assert!(from_val.centered_layout);
        let bad_val = Settings::from_value(&serde_json::json!({ "centered_layout": "yes" }));
        assert!(!bad_val.centered_layout);
    }

    #[test]
    fn rulers_default_empty_round_trip_and_sanitize() {
        let d = Settings::default();
        assert!(d.rulers.is_empty());

        let partial: Settings = serde_json::from_str("{}").unwrap();
        assert!(partial.rulers.is_empty());

        let configured = Settings { rulers: vec![80, 120], ..Settings::default() };
        let json = serde_json::to_string(&configured).unwrap();
        let decoded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.rulers, vec![80, 120]);

        let from_val = Settings::from_value(&serde_json::json!({ "rulers": [120, 0, 80, 9999, 80, 1, 500, 501] }));
        assert_eq!(from_val.rulers, vec![1, 80, 120, 500]);

        let bad_type = Settings::from_value(&serde_json::json!({ "rulers": "80" }));
        assert!(bad_type.rulers.is_empty());

        let mixed = Settings::from_value(&serde_json::json!({ "rulers": [100, -5, "bad", 80] }));
        assert_eq!(mixed.rulers, vec![80, 100]);

        let mut capped =
            Settings { rulers: vec![200, 180, 160, 140, 120, 100, 90, 80, 72, 60, 80, 0, 9999], ..Settings::default() };
        capped.sanitize();
        assert_eq!(capped.rulers, vec![60, 72, 80, 90, 100, 120, 140, 160]);
        assert_eq!(capped.rulers.len(), 8);
    }

    #[test]
    fn agent_builtin_is_locked_disabled_and_cannot_be_enabled() {
        let mut s = Settings::default();
        assert!(Settings::is_builtin_locked_disabled("drin.agent"));
        assert!(!s.is_builtin_enabled("drin.agent"));
        assert_eq!(s.dock_slot_for("agent"), DockSlot::Secondary);
        s.set_builtin_enabled("drin.agent", true);
        assert!(!s.is_builtin_enabled("drin.agent"));
        assert!(s.enabled_builtins.is_empty());

        let from_json = Settings::from_value(&serde_json::json!({
            "enabled_builtins": ["drin.agent", "drin.csv"]
        }));
        assert!(!from_json.is_builtin_enabled("drin.agent"));
        assert!(!from_json.enabled_builtins.iter().any(|x| x == "drin.agent"));
        assert!(from_json.is_builtin_enabled("drin.csv"));
    }
}
