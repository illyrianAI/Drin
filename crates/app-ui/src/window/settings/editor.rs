use super::{
    rows::{self, RowBadge, RowMeta},
    OptionId, OptionMeta,
};
use crate::{i18n::tr, theme};
use app_io::{
    editor_settings::{EditorOverrides, EditorScope, Indentation, MAX_TAB_WIDTH},
    Settings,
};
use egui::{vec2, Align2, CornerRadius, FontId, RichText, Sense, Stroke, Ui};
use std::{borrow::Cow, path::Path};

const EDITOR_OPTIONS: [OptionId; 10] = [
    OptionId::WordWrap,
    OptionId::LineNumbers,
    OptionId::SmartTyping,
    OptionId::SpellCheck,
    OptionId::ShowWhitespace,
    OptionId::TrimTrailingWhitespaceOnSave,
    OptionId::InsertFinalNewline,
    OptionId::FormatOnSave,
    OptionId::Indentation,
    OptionId::TabWidth,
];

#[derive(Default)]
pub struct DocumentScope<'a> {
    pub file_type: Option<Cow<'a, str>>,
    pub path: Option<&'a Path>,
}

impl<'a> DocumentScope<'a> {
    pub fn from_tab(tab: &'a crate::tab::Tab) -> Self {
        Self { file_type: Some(tab.settings_type()), path: tab.path() }
    }

    fn supports(&self, s: &Settings, scope: EditorScope) -> bool {
        match scope {
            EditorScope::User => true,
            EditorScope::FileType => self.file_type.is_some(),
            EditorScope::Workspace => s.workspace_root.is_some(),
            EditorScope::WorkspaceFileType => s.workspace_root.is_some() && self.file_type.is_some(),
        }
    }
}

pub fn label(scope: EditorScope) -> Cow<'static, str> {
    match scope {
        EditorScope::User => tr("settings.scope.user", "User"),
        EditorScope::FileType => tr("settings.scope.file_type", "File type"),
        EditorScope::Workspace => tr("settings.scope.workspace", "Workspace"),
        EditorScope::WorkspaceFileType => tr("settings.scope.workspace_file_type", "Workspace file type"),
    }
}

fn disabled_reason(scope: EditorScope) -> Cow<'static, str> {
    match scope {
        EditorScope::User => Cow::Borrowed(""),
        EditorScope::Workspace => {
            tr("settings.scope.need_workspace", "Open a folder to configure workspace overrides.")
        }
        EditorScope::FileType => tr("settings.scope.need_file_type", "Open a file to configure file-type overrides."),
        EditorScope::WorkspaceFileType => tr(
            "settings.scope.need_workspace_file_type",
            "Open a folder and a file to configure workspace file-type overrides.",
        ),
    }
}

pub fn modified_count(s: &Settings, doc: &DocumentScope, scope: EditorScope) -> usize {
    if !doc.supports(s, scope) {
        return 0;
    }
    EDITOR_OPTIONS.iter().filter(|&&id| modified(s, doc, scope, id)).count()
}

pub fn reset_scope(s: &mut Settings, doc: &DocumentScope, scope: EditorScope) -> bool {
    if !doc.supports(s, scope) {
        return true;
    }
    let root = s.workspace_root.clone();
    let file_type = doc.file_type.as_deref();
    let mut entry = s.editor_at(scope, root.as_deref(), file_type);
    for id in EDITOR_OPTIONS {
        set(&mut entry, id, None);
    }
    s.set_editor_at(scope, root.as_deref(), file_type, entry)
}

pub fn scope_bar(ui: &mut Ui, scope: &mut EditorScope, s: &Settings, doc: &DocumentScope) {
    if !doc.supports(s, *scope) {
        *scope = EditorScope::User;
    }
    let p = theme::palette(ui);
    let strip = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for candidate in EditorScope::ALL {
            let enabled = doc.supports(s, candidate);
            let active = *scope == candidate;
            let count = if enabled { modified_count(s, doc, candidate) } else { 0 };
            let text = label(candidate);
            let count_str = (count > 0).then(|| count.to_string());

            let tab_resp = ui.add_enabled_ui(enabled, |ui| {
                let font = FontId::proportional(12.0);
                let label_w = ui.painter().layout_no_wrap(text.clone().into_owned(), font.clone(), p.fg).size().x;
                let badge_w = count_str.as_ref().map_or(0.0, |c| {
                    ui.painter().layout_no_wrap(c.clone(), FontId::proportional(10.0), p.dim).size().x + 14.0
                });
                let w = label_w + badge_w + 18.0;
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
                if enabled && !active && resp.hovered() {
                    ui.painter().rect_filled(rect, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, p.row);
                }
                let text_color = if !enabled {
                    p.faint
                } else if active || resp.hovered() {
                    p.fg
                } else {
                    p.dim
                };
                let label_x = rect.left() + 9.0;
                ui.painter().text(
                    egui::pos2(label_x, rect.center().y),
                    Align2::LEFT_CENTER,
                    text.as_ref(),
                    font,
                    text_color,
                );
                if let Some(c) = &count_str {
                    let pill_w = (badge_w - 6.0).max(16.0);
                    let pill = egui::Rect::from_center_size(
                        egui::pos2(rect.right() - 9.0 - pill_w * 0.5, rect.center().y),
                        vec2(pill_w, 15.0),
                    );
                    let fill = if active { p.row_active() } else { p.surface };
                    let fg = if active { p.accent_text } else { p.dim };
                    ui.painter().rect_filled(pill, CornerRadius::same(3), fill);
                    ui.painter().text(pill.center(), Align2::CENTER_CENTER, c, FontId::proportional(10.0), fg);
                }
                if active {
                    ui.painter().line_segment(
                        [
                            egui::pos2(rect.left() + 2.0, rect.bottom() - 1.0),
                            egui::pos2(rect.right() - 2.0, rect.bottom() - 1.0),
                        ],
                        Stroke::new(2.0, p.accent),
                    );
                }
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, enabled, active, text.as_ref()));
                if enabled {
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                } else {
                    resp.on_disabled_hover_text(disabled_reason(candidate))
                }
            });
            if tab_resp.inner.clicked() {
                *scope = candidate;
            }
        }
    });
    let y = strip.response.rect.bottom();
    ui.painter().line_segment(
        [egui::pos2(strip.response.rect.left(), y), egui::pos2(strip.response.rect.right(), y)],
        Stroke::new(1.0, p.line),
    );

    if *scope != EditorScope::User {
        let show_ft =
            matches!(*scope, EditorScope::FileType | EditorScope::WorkspaceFileType) && doc.file_type.is_some();
        let show_ws =
            matches!(*scope, EditorScope::Workspace | EditorScope::WorkspaceFileType) && s.workspace_root.is_some();
        if show_ft || show_ws {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if show_ft {
                    if let Some(file_type) = doc.file_type.as_ref() {
                        rows::status_pill(ui, file_type.as_ref(), p.accent_text);
                    }
                }
                if show_ws {
                    if let Some(root) = &s.workspace_root {
                        let path_text = root.display().to_string();
                        let resp = ui.add(
                            egui::Label::new(RichText::new(&path_text).monospace().small().color(p.dim)).truncate(),
                        );
                        if resp.hovered() {
                            resp.on_hover_text(path_text);
                        }
                    }
                }
            });
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Toggle(bool),
    Indent(Indentation),
    Width(u8),
}

impl Value {
    fn label(self) -> Cow<'static, str> {
        match self {
            Self::Toggle(true) => tr("settings.value.on", "On"),
            Self::Toggle(false) => tr("settings.value.off", "Off"),
            Self::Indent(Indentation::Default) => tr("settings.scope.default", "Default"),
            Self::Indent(Indentation::Spaces) => tr("settings.value.spaces", "Spaces"),
            Self::Indent(Indentation::Tabs) => tr("settings.value.tabs", "Tabs"),
            Self::Width(width) => Cow::Owned(width.to_string()),
        }
    }

    fn show(self, ui: &mut Ui, id: OptionId) -> Option<Self> {
        match self {
            Self::Toggle(mut on) => rows::toggle(ui, &mut on).changed().then_some(Self::Toggle(on)),
            Self::Width(original) => {
                let p = theme::palette(ui);
                let mut width = original;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for preset in [2u8, 4, 8] {
                        let active = width == preset;
                        let (fill, border, fg) =
                            if active { (p.row_active(), p.accent, p.accent_text) } else { (p.surface, p.line, p.dim) };
                        let btn = egui::Button::new(RichText::new(preset.to_string()).monospace().small().color(fg))
                            .fill(fill)
                            .stroke(Stroke::new(1.0, border))
                            .corner_radius(CornerRadius::same(3))
                            .min_size(vec2(24.0, 22.0));
                        if ui.add(btn).clicked() {
                            width = preset;
                        }
                    }
                    ui.add_space(3.0);
                    ui.add(egui::DragValue::new(&mut width).range(1..=MAX_TAB_WIDTH));
                });
                (width != original).then_some(Self::Width(width))
            }
            Self::Indent(mut indent) => {
                egui::ComboBox::from_id_salt(id.i18n_keys().0).selected_text(self.label()).show_ui(ui, |ui| {
                    for style in [Indentation::Default, Indentation::Spaces, Indentation::Tabs] {
                        ui.selectable_value(&mut indent, style, Self::Indent(style).label());
                    }
                });
                (self != Self::Indent(indent)).then_some(Self::Indent(indent))
            }
        }
    }
}

fn get(editor: EditorOverrides, id: OptionId) -> Option<Value> {
    match id {
        OptionId::WordWrap => editor.word_wrap.map(Value::Toggle),
        OptionId::LineNumbers => editor.line_numbers.map(Value::Toggle),
        OptionId::SmartTyping => editor.smart_typing.map(Value::Toggle),
        OptionId::ShowWhitespace => editor.show_whitespace.map(Value::Toggle),
        OptionId::TrimTrailingWhitespaceOnSave => editor.trim_trailing_whitespace_on_save.map(Value::Toggle),
        OptionId::InsertFinalNewline => editor.insert_final_newline.map(Value::Toggle),
        OptionId::FormatOnSave => editor.format_on_save.map(Value::Toggle),
        OptionId::SpellCheck => editor.spell_check.map(Value::Toggle),
        OptionId::Indentation => editor.indentation.map(Value::Indent),
        OptionId::TabWidth => editor.tab_width.map(Value::Width),
        _ => None,
    }
}

fn set(editor: &mut EditorOverrides, id: OptionId, value: Option<Value>) {
    let toggle = if let Some(Value::Toggle(value)) = value { Some(value) } else { None };
    match id {
        OptionId::WordWrap => editor.word_wrap = toggle,
        OptionId::LineNumbers => editor.line_numbers = toggle,
        OptionId::SmartTyping => editor.smart_typing = toggle,
        OptionId::ShowWhitespace => editor.show_whitespace = toggle,
        OptionId::TrimTrailingWhitespaceOnSave => editor.trim_trailing_whitespace_on_save = toggle,
        OptionId::InsertFinalNewline => editor.insert_final_newline = toggle,
        OptionId::FormatOnSave => editor.format_on_save = toggle,
        OptionId::SpellCheck => editor.spell_check = toggle,
        OptionId::Indentation => {
            editor.indentation = if let Some(Value::Indent(value)) = value { Some(value) } else { None }
        }
        OptionId::TabWidth => editor.tab_width = if let Some(Value::Width(value)) = value { Some(value) } else { None },
        _ => {}
    }
}

pub fn modified(s: &Settings, doc: &DocumentScope, scope: EditorScope, id: OptionId) -> bool {
    let value = get(s.editor_at(scope, s.workspace_root.as_deref(), doc.file_type.as_deref()), id);
    if scope == EditorScope::User {
        value != get(Settings::editor_defaults(), id)
    } else {
        value.is_some()
    }
}

pub fn show(ui: &mut Ui, s: &mut Settings, doc: &DocumentScope, scope: EditorScope, meta: &OptionMeta) -> Option<bool> {
    let id = meta.id;
    let default = get(Settings::editor_defaults(), id)?;
    let editing_root = s.workspace_root.clone();
    let root = s.workspace_for(doc.path);
    let file_type = doc.file_type.as_deref();

    let mut effective_source = None;
    for layer in EditorScope::ALL {
        if let Some(value) = get(s.editor_at(layer, root, file_type), id) {
            if layer != EditorScope::User || value != default {
                effective_source = Some(layer);
            }
        }
    }

    let mut inherited = default;
    let mut inherited_source = tr("settings.scope.default", "Default");
    for layer in EditorScope::ALL {
        if layer == scope {
            break;
        }
        if let Some(value) = get(s.editor_at(layer, editing_root.as_deref(), file_type), id) {
            inherited = value;
            if layer != EditorScope::User || value != default {
                inherited_source = label(layer);
            } else {
                inherited_source = label(EditorScope::User);
            }
        }
    }

    let mut entry = s.editor_at(scope, editing_root.as_deref(), file_type);
    let current = get(entry, id);
    let is_mod = modified(s, doc, scope, id);

    let badge_owned: Option<(String, bool)> = if current.is_none() {
        Some((format!("{}: {inherited_source}", tr("settings.inherited", "Inherited")), false))
    } else if scope != EditorScope::User {
        Some((label(scope).into_owned(), true))
    } else if let Some(layer) = effective_source {
        (layer != EditorScope::User).then(|| (label(layer).into_owned(), true))
    } else {
        None
    };

    let mut change = None;
    let mut reset_clicked = false;
    let title = meta.display_title();
    let help = meta.display_help_for(ui.ctx());
    let row = RowMeta {
        title: &title,
        help: &help,
        detail: None,
        badge: badge_owned.as_ref().map(|(text, accent)| RowBadge { text, accent: *accent }),
        modified: is_mod,
    };
    rows::setting_row(ui, row, Some(&mut reset_clicked), |ui| {
        if let Some(value) = current.unwrap_or(inherited).show(ui, id) {
            change = Some(Some(value));
        }
        if current.is_none() && rows::ghost_button(ui, &tr("settings.override", "Override")).clicked() {
            change = Some(Some(inherited));
        }
    });
    if reset_clicked {
        change = Some(None);
    }
    change.map(|value| {
        set(&mut entry, id, value);
        s.set_editor_at(scope, editing_root.as_deref(), file_type, entry)
    })
}
