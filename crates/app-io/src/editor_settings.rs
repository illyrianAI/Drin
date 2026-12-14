//! Private editor overrides, resolved against the document's current path and file type.

use crate::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub const DEFAULT_TAB_WIDTH: u8 = 4;
pub const MAX_TAB_WIDTH: u8 = 16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Indentation {
    #[default]
    Default,
    Spaces,
    Tabs,
}

impl Indentation {
    pub fn unit(self, width: u8) -> &'static str {
        const SPACES: &str = "                ";
        match self {
            Self::Default | Self::Spaces => &SPACES[..usize::from(width.clamp(1, MAX_TAB_WIDTH))],
            Self::Tabs => "\t",
        }
    }

    pub fn tab_key(self, width: u8) -> &'static str {
        match self {
            Self::Default => "\t",
            other => other.unit(width),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    Edit,
    Split,
    #[default]
    Preview,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorOverrides {
    pub word_wrap: Option<bool>,
    pub line_numbers: Option<bool>,
    pub show_whitespace: Option<bool>,
    pub smart_typing: Option<bool>,
    pub spell_check: Option<bool>,
    pub indentation: Option<Indentation>,
    pub tab_width: Option<u8>,
    pub view_mode: Option<ViewMode>,
    pub trim_trailing_whitespace_on_save: Option<bool>,
    pub insert_final_newline: Option<bool>,
    pub format_on_save: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceOverrides {
    pub editor: EditorOverrides,
    pub file_types: BTreeMap<String, EditorOverrides>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EditorScope {
    #[default]
    User,
    FileType,
    Workspace,
    WorkspaceFileType,
}

impl EditorScope {
    pub const ALL: [Self; 4] = [Self::User, Self::FileType, Self::Workspace, Self::WorkspaceFileType];
}

impl EditorOverrides {
    pub fn merge(self, higher: Self) -> Self {
        Self {
            word_wrap: higher.word_wrap.or(self.word_wrap),
            line_numbers: higher.line_numbers.or(self.line_numbers),
            show_whitespace: higher.show_whitespace.or(self.show_whitespace),
            smart_typing: higher.smart_typing.or(self.smart_typing),
            spell_check: higher.spell_check.or(self.spell_check),
            indentation: higher.indentation.or(self.indentation),
            tab_width: higher.tab_width.or(self.tab_width),
            view_mode: higher.view_mode.or(self.view_mode),
            trim_trailing_whitespace_on_save: higher
                .trim_trailing_whitespace_on_save
                .or(self.trim_trailing_whitespace_on_save),
            insert_final_newline: higher.insert_final_newline.or(self.insert_final_newline),
            format_on_save: higher.format_on_save.or(self.format_on_save),
        }
    }

    fn from_json(value: &Value) -> Self {
        use serde::de::DeserializeOwned;
        fn read<T: DeserializeOwned>(object: &Value, name: &str) -> Option<T> {
            T::deserialize(object.get(name)?).ok()
        }
        let mut editor = Self {
            word_wrap: read(value, "word_wrap"),
            line_numbers: read(value, "line_numbers"),
            show_whitespace: read(value, "show_whitespace"),
            smart_typing: read(value, "smart_typing"),
            spell_check: read(value, "spell_check"),
            indentation: read(value, "indentation"),
            tab_width: read(value, "tab_width"),
            view_mode: read(value, "view_mode"),
            trim_trailing_whitespace_on_save: read(value, "trim_trailing_whitespace_on_save"),
            insert_final_newline: read(value, "insert_final_newline"),
            format_on_save: read(value, "format_on_save"),
        };
        editor.sanitize();
        editor
    }

    fn sanitize(&mut self) {
        self.tab_width = self.tab_width.filter(|width| (1..=MAX_TAB_WIDTH).contains(width));
    }
}

const MAX_WORKSPACES: usize = 64;
const MAX_FILE_TYPES: usize = 128;

fn valid_type(key: &str) -> bool {
    (1..=96).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-/".contains(&b))
}

fn prune_types(types: &mut BTreeMap<String, EditorOverrides>) {
    let mut count = 0;
    types.retain(|key, value| {
        value.sanitize();
        if count < MAX_FILE_TYPES && valid_type(key) && *value != EditorOverrides::default() {
            count += 1;
            true
        } else {
            false
        }
    });
}

impl Settings {
    pub fn editor_defaults() -> EditorOverrides {
        Self::default().user_editor()
    }

    pub fn user_editor(&self) -> EditorOverrides {
        EditorOverrides {
            word_wrap: Some(self.word_wrap),
            line_numbers: Some(self.line_numbers),
            show_whitespace: Some(self.show_whitespace),
            smart_typing: Some(self.smart_typing),
            spell_check: Some(self.spell_check),
            indentation: Some(self.indentation),
            tab_width: Some(self.tab_width),
            view_mode: Some(self.default_view_mode),
            trim_trailing_whitespace_on_save: Some(self.trim_trailing_whitespace_on_save),
            insert_final_newline: Some(self.insert_final_newline),
            format_on_save: Some(self.format_on_save),
        }
    }

    pub fn workspace_for(&self, path: Option<&Path>) -> Option<&Path> {
        self.workspace_root.as_deref().filter(|root| path.is_some_and(|path| path != *root && path.starts_with(root)))
    }

    pub fn editor_at(&self, scope: EditorScope, root: Option<&Path>, file_type: Option<&str>) -> EditorOverrides {
        let workspace = root.and_then(|root| self.workspace_editor.get(root));
        match scope {
            EditorScope::User => return self.user_editor(),
            EditorScope::FileType => file_type.and_then(|key| self.file_type_editor.get(key)),
            EditorScope::Workspace => workspace.map(|entry| &entry.editor),
            EditorScope::WorkspaceFileType => workspace.and_then(|entry| entry.file_types.get(file_type?)),
        }
        .copied()
        .unwrap_or_default()
    }

    pub fn effective_editor(&self, path: Option<&Path>, file_type: &str) -> EditorOverrides {
        let root = self.workspace_for(path);
        EditorScope::ALL
            .into_iter()
            .fold(EditorOverrides::default(), |value, scope| value.merge(self.editor_at(scope, root, Some(file_type))))
    }

    pub fn set_editor_at(
        &mut self,
        scope: EditorScope,
        root: Option<&Path>,
        file_type: Option<&str>,
        mut value: EditorOverrides,
    ) -> bool {
        value.sanitize();
        let root = root.filter(|path| path.is_absolute());
        let file_type = file_type.filter(|key| valid_type(key));
        match scope {
            EditorScope::User => {
                let value = Self::editor_defaults().merge(value);
                self.word_wrap = value.word_wrap.unwrap_or_default();
                self.line_numbers = value.line_numbers.unwrap_or(true);
                self.show_whitespace = value.show_whitespace.unwrap_or_default();
                self.smart_typing = value.smart_typing.unwrap_or_default();
                self.spell_check = value.spell_check.unwrap_or(true);
                self.indentation = value.indentation.unwrap_or_default();
                self.tab_width = value.tab_width.unwrap_or(DEFAULT_TAB_WIDTH);
                self.default_view_mode = value.view_mode.unwrap_or_default();
                self.trim_trailing_whitespace_on_save = value.trim_trailing_whitespace_on_save.unwrap_or_default();
                self.insert_final_newline = value.insert_final_newline.unwrap_or_default();
                self.format_on_save = value.format_on_save.unwrap_or_default();
            }
            EditorScope::FileType => {
                let Some(key) = file_type else { return false };
                return set_type(&mut self.file_type_editor, key, value);
            }
            EditorScope::Workspace | EditorScope::WorkspaceFileType => {
                let Some(root) = root else { return false };
                if (!self.workspace_editor.contains_key(root) && self.workspace_editor.len() >= MAX_WORKSPACES)
                    || (scope == EditorScope::WorkspaceFileType && file_type.is_none())
                {
                    return false;
                }
                let entry = self.workspace_editor.entry(root.to_owned()).or_default();
                if let Some(key) = file_type.filter(|_| scope == EditorScope::WorkspaceFileType) {
                    if !set_type(&mut entry.file_types, key, value) {
                        return false;
                    }
                } else {
                    entry.editor = value;
                }
                if *entry == WorkspaceOverrides::default() {
                    self.workspace_editor.remove(root);
                }
            }
        }
        true
    }

    pub(super) fn load_editor_overrides(&mut self, value: &Value) {
        fn types(value: Option<&Value>) -> BTreeMap<String, EditorOverrides> {
            value
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter(|(key, _)| valid_type(key))
                .map(|(key, value)| (key, EditorOverrides::from_json(value)))
                .filter(|(_, value)| *value != EditorOverrides::default())
                .take(MAX_FILE_TYPES)
                .map(|(key, value)| (key.clone(), value))
                .collect()
        }

        self.file_type_editor = types(value.get("file_type_editor"));
        self.workspace_editor = value
            .get("workspace_editor")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(root, _)| Path::new(root).is_absolute())
            .map(|(root, value)| {
                let editor = value.get("editor").map(EditorOverrides::from_json).unwrap_or_default();
                let file_types = types(value.get("file_types"));
                (root, WorkspaceOverrides { editor, file_types })
            })
            .filter(|(_, value)| *value != WorkspaceOverrides::default())
            .take(MAX_WORKSPACES)
            .map(|(root, value)| (root.into(), value))
            .collect();
    }

    pub(super) fn sanitize_editor(&mut self) {
        self.tab_width = self.tab_width.clamp(1, MAX_TAB_WIDTH);
        prune_types(&mut self.file_type_editor);
        let mut count = 0;
        self.workspace_editor.retain(|root, entry| {
            entry.editor.sanitize();
            prune_types(&mut entry.file_types);
            if root.is_absolute() && count < MAX_WORKSPACES && *entry != WorkspaceOverrides::default() {
                count += 1;
                true
            } else {
                false
            }
        });
    }
}

fn set_type(types: &mut BTreeMap<String, EditorOverrides>, key: &str, value: EditorOverrides) -> bool {
    if value == EditorOverrides::default() {
        types.remove(key);
    } else {
        if types.len() >= MAX_FILE_TYPES && !types.contains_key(key) {
            return false;
        }
        types.insert(key.to_owned(), value);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_precedence_and_reset_are_per_field_and_contained() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut settings = Settings { workspace_root: Some(root.clone()), ..Settings::default() };
        for (scope, width) in EditorScope::ALL.into_iter().zip(2..=5) {
            assert!(settings.set_editor_at(
                scope,
                Some(&root),
                Some("json"),
                EditorOverrides { tab_width: Some(width), ..EditorOverrides::default() }
            ));
        }
        let path = root.join("a.json");
        assert_eq!(settings.effective_editor(Some(&path), "json").tab_width, Some(5));
        assert_eq!(settings.effective_editor(Some(&path), "yaml").tab_width, Some(4));
        assert_eq!(settings.effective_editor(None, "json").tab_width, Some(3));
        assert_eq!(
            settings.effective_editor(Some(&root.with_extension("other").join("a.json")), "json").tab_width,
            Some(3)
        );
        assert!(settings.set_editor_at(
            EditorScope::WorkspaceFileType,
            Some(&root),
            Some("json"),
            EditorOverrides::default()
        ));
        assert_eq!(settings.effective_editor(Some(&path), "json").tab_width, Some(4));
        assert_eq!(settings.effective_editor(Some(&path), "json").line_numbers, Some(true));

        assert!(settings.set_editor_at(
            EditorScope::FileType,
            None,
            Some("markdown"),
            EditorOverrides { view_mode: Some(ViewMode::Edit), ..EditorOverrides::default() }
        ));
        assert_eq!(settings.effective_editor(None, "markdown").view_mode, Some(ViewMode::Edit));
        assert_eq!(settings.effective_editor(None, "json").view_mode, Some(ViewMode::Preview));
    }

    #[test]
    fn indentation_units_are_bounded() {
        assert_eq!(Indentation::Tabs.unit(4), "\t");
        assert_eq!(Indentation::Default.unit(4), "    ");
        assert_eq!(Indentation::Default.tab_key(4), "\t");
        assert_eq!(Indentation::Spaces.tab_key(2), "  ");
        assert_eq!(Indentation::Spaces.unit(3), "   ");
        assert_eq!(Indentation::Spaces.unit(u8::MAX).len(), usize::from(MAX_TAB_WIDTH));
    }
}
