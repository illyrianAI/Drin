//! Paint individual preview rows without laying out content outside the scroll viewport.

use super::{Key, Row, ScalarEdit, TreeNode};
use crate::{i18n::tr, preview::PreviewOutcome, theme};
use egui::{
    pos2, vec2, Align, Id, Key as EKey, Label, Layout, Modifiers, PointerButton, Pos2, Rect, RichText, Role, Sense,
    Shape, Stroke, Ui, UiBuilder,
};
use formats::{indexed_json::Scalar, syntax::Kind};
use serde_json::Value;
use std::{borrow::Cow, ops::Range};

pub(super) struct Rows<'a> {
    ui: &'a mut Ui,
    origin: Pos2,
    viewport: Rect,
    row_height: f32,
    stride: f32,
    width: f32,
    source_current: bool,
    split_mode: bool,
    active_id: Option<Id>,
    top_byte: Option<usize>,
    pub outcome: PreviewOutcome,
    pub expand_more: Option<Id>,
    pub editing: &'a mut Option<ScalarEdit>,
}

impl<'a> Rows<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        ui: &'a mut Ui,
        width: f32,
        viewport: Rect,
        source_current: bool,
        split_mode: bool,
        active_id: Option<Id>,
        editing: &'a mut Option<ScalarEdit>,
    ) -> Self {
        let row_height = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Body))
            .max(ui.text_style_height(&egui::TextStyle::Monospace))
            .ceil();
        let stride = row_height + ui.spacing().item_spacing.y;
        let origin = ui.max_rect().min;
        Self {
            ui,
            origin,
            viewport,
            row_height,
            stride,
            width,
            source_current,
            split_mode,
            active_id,
            top_byte: None,
            outcome: PreviewOutcome::default(),
            expand_more: None,
            editing,
        }
    }

    pub(super) fn visible(&self) -> Range<usize> {
        let first = (self.viewport.top() / self.stride).floor() as usize;
        let last = (self.viewport.bottom() / self.stride).ceil() as usize;
        first..last.saturating_add(1)
    }

    pub(super) fn draw(&mut self, index: usize, id: Id, depth: usize, row: Row<'_>, json_path: &str) -> bool {
        if self.top_byte.is_none() {
            self.top_byte = row_source_start(&row);
        }
        let indent = depth as f32 * self.ui.spacing().indent;
        let min = self.origin + vec2(indent, index as f32 * self.stride);
        let max = pos2(self.ui.max_rect().right().max(min.x), min.y + self.row_height);
        if self.split_mode && self.active_id == Some(id) {
            let pal = theme::palette(self.ui);
            let band =
                Rect::from_min_max(pos2(self.origin.x, min.y), pos2(self.ui.max_rect().right().max(max.x), max.y));
            self.ui.painter().rect_filled(band, 2.0, pal.row);
            let bar = Rect::from_min_max(pos2(self.origin.x, min.y + 1.0), pos2(self.origin.x + 2.0, max.y - 1.0));
            self.ui.painter().rect_filled(bar, 1.0, pal.accent);
        }
        let mut ui = self.ui.new_child(
            UiBuilder::new()
                .scope_id(id)
                .max_rect(Rect::from_min_max(min, max))
                .layout(Layout::left_to_right(Align::Center)),
        );
        ui.set_min_height(self.row_height);
        let toggled = match row {
            Row::Branch { key, value, object, len, open } => {
                let source = self.source_current.then(|| branch_source(key, value)).flatten();
                let (toggle, jump) = branch(&mut ui, key, value, object, len, open, source, json_path, self.split_mode);
                if jump.is_some() {
                    self.outcome.jump = jump;
                }
                toggle
            }
            Row::Leaf { key, value } => {
                let out = leaf(&mut ui, id, key, value, self.source_current, self.split_mode, json_path, self.editing);
                if out.jump.is_some() {
                    self.outcome.jump = out.jump;
                }
                if out.patch.is_some() {
                    self.outcome.patch = out.patch;
                }
                false
            }
            Row::Omitted { parent, count } => {
                let more_label = tr("preview.tree.more_items", "… {count} more").replace("{count}", &count.to_string());
                let resp = ui
                    .add(Label::new(RichText::new(more_label).weak()).extend().sense(Sense::click()))
                    .on_hover_text(tr("preview.tree.show_more_tip", "Click to show next 500 items").as_ref());
                if resp.clicked() {
                    self.expand_more = Some(parent);
                }
                false
            }
        };
        self.width = self.width.max(ui.min_rect().right() - self.origin.x);
        toggled
    }

    pub(super) fn finish(self, rows: usize) -> (f32, PreviewOutcome, Option<Id>, Option<usize>) {
        let height = (rows as f32 * self.stride - self.ui.spacing().item_spacing.y).max(0.0);
        self.ui.set_min_size(vec2(self.width, height));
        // Font and model changes can shrink the extent while scrolled. ScrollArea clamps
        // the offset after layout, so schedule a frame at that corrected position.
        if self.viewport.top() > (height - self.viewport.height()).max(0.0) + 1.0
            || self.viewport.left() > (self.width - self.viewport.width()).max(0.0) + 1.0
        {
            self.ui.request_repaint();
        }
        (self.width, self.outcome, self.expand_more, self.top_byte)
    }
}

#[allow(clippy::too_many_arguments)]
fn branch(
    ui: &mut Ui,
    key: Key<'_>,
    value: TreeNode<'_>,
    object: bool,
    len: usize,
    open: bool,
    source: Option<Range<usize>>,
    json_path: &str,
    split_mode: bool,
) -> (bool, Option<Range<usize>>) {
    let summary = if object { format!("{{{len}}}") } else { format!("[{len}]") };
    let key_str = key_text(key);
    let title = match &key_str {
        Some(key) => format!("{key}  {summary}"),
        None => summary,
    };
    let (_, icon) = ui.allocate_space(vec2(ui.spacing().icon_width, ui.spacing().interact_size.y));
    let label =
        ui.add(Label::new(RichText::new(&title).strong()).extend().selectable(false).sense(source_sense(&source)));
    let control = if source.is_some() { icon } else { icon.union(label.rect) };
    let mut response = ui.interact(control, ui.scope_id().with("disclosure"), Sense::click());
    let mut jump = None;
    let mut nav_only = false;
    if let Some(range) = source.clone() {
        if label.clicked() {
            let cmd = ui.input(|i| i.modifiers.command);
            if cmd || !label.clicked_by(PointerButton::Primary) {
                jump = Some(range);
                nav_only = true;
            } else if split_mode {
                jump = Some(range.start..range.start);
            }
        }
    }
    label.context_menu(|ui| {
        if ui.button(tr("preview.tree.copy_jsonpath", "Copy JSONPath").as_ref()).clicked() {
            ui.ctx().copy_text(json_path.to_owned());
            ui.close();
        }
        if let Some(k) = &key_str {
            if ui.button(tr("preview.tree.copy_key", "Copy key").as_ref()).clicked() {
                ui.ctx().copy_text(k.to_string());
                ui.close();
            }
        }
        if ui.button(tr("preview.tree.copy_value", "Copy value").as_ref()).clicked() {
            let copied = match value {
                TreeNode::Indexed(node) => node.source_text().to_owned(),
                TreeNode::Value(v) => serde_json::to_string_pretty(v).unwrap_or_default(),
            };
            ui.ctx().copy_text(copied);
            ui.close();
        }
        if let Some(range) = source.clone() {
            if ui.button(tr("preview.go_to_source", "Go to source").as_ref()).clicked() {
                jump = Some(range);
                ui.close();
            }
        }
    });
    let clicked = response.clicked() || (label.clicked() && !nav_only);
    if clicked {
        response.mark_changed();
        ui.ctx().request_repaint();
    }
    response.widget_info(|| egui::WidgetInfo::labeled(Role::DisclosureTriangle, ui.is_enabled(), &title));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(if clicked { !open } else { open }));
    let center = icon.center();
    let points = if open {
        [vec2(-3.0, -2.0), vec2(3.0, -2.0), vec2(0.0, 2.0)]
    } else {
        [vec2(-2.0, -3.0), vec2(2.0, 0.0), vec2(-2.0, 3.0)]
    };
    ui.painter().add(Shape::convex_polygon(
        points.into_iter().map(|p| center + p).collect(),
        ui.style().interact(&response).fg_stroke.color,
        Stroke::NONE,
    ));
    (clicked, jump)
}

#[allow(clippy::too_many_arguments)]
fn leaf(
    ui: &mut Ui,
    id: Id,
    key: Key<'_>,
    value: TreeNode<'_>,
    source_current: bool,
    split_mode: bool,
    json_path: &str,
    editing: &mut Option<ScalarEdit>,
) -> PreviewOutcome {
    let (text, kind): (Cow<'_, str>, _) = match value {
        TreeNode::Value(Value::String(s)) => (format!("\"{}\"", one_line(s)).into(), Some(Kind::String)),
        TreeNode::Value(Value::Number(n)) => (n.to_string().into(), Some(Kind::Number)),
        TreeNode::Value(Value::Bool(b)) => ((if *b { "true" } else { "false" }).into(), Some(Kind::Keyword)),
        TreeNode::Indexed(indexed) => match indexed.scalar() {
            Some(Scalar::String(s)) => (format!("\"{}\"", one_line(&s)).into(), Some(Kind::String)),
            Some(Scalar::Number(n)) => (n, Some(Kind::Number)),
            Some(Scalar::Bool(b)) => (b.into(), Some(Kind::Keyword)),
            _ => ("null".into(), None),
        },
        _ => ("null".into(), None),
    };
    let color =
        kind.map_or_else(|| ui.visuals().weak_text_color(), |k| crate::highlight::color(k, ui.visuals().dark_mode));
    let value_source = match value {
        TreeNode::Indexed(node) if source_current && !node.is_synthetic() => Some(node.source_range()),
        _ => None,
    };
    let raw_slice = match value {
        TreeNode::Indexed(node) if source_current && !node.is_synthetic() => Some(node.source_text()),
        _ => None,
    };
    let mut outcome = PreviewOutcome::default();
    let key_str = key_text(key);
    if let Some(ktext) = &key_str {
        let source = match key {
            Key::IndexedObject(key) if source_current => Some(key.source_range()),
            Key::Array(_) => value_source.clone(),
            _ => None,
        };
        let label =
            ui.add(Label::new(RichText::new(format!("{ktext}:")).strong()).extend().sense(source_sense(&source)));
        if let Some(range) = source {
            if label.clicked() {
                let cmd = ui.input(|i| i.modifiers.command);
                if cmd || !label.clicked_by(PointerButton::Primary) {
                    outcome.jump = Some(range);
                } else if split_mode {
                    outcome.jump = Some(range.start..range.start);
                }
            }
        }
    }

    if editing.as_ref().is_some_and(|e| e.node_id == id) {
        draw_scalar_editor(ui, editing, &mut outcome);
        return outcome;
    }

    let label = ui.add(
        Label::new(RichText::new(text.as_ref()).color(color).monospace()).extend().sense(source_sense(&value_source)),
    );
    if let Some(range) = value_source.clone() {
        if label.double_clicked() {
            if let Some(raw) = raw_slice {
                *editing =
                    Some(ScalarEdit { node_id: id, range, draft: raw.to_owned(), error: None, focus_needed: true });
            }
        } else if label.clicked() {
            let cmd = ui.input(|i| i.modifiers.command);
            if cmd || !label.clicked_by(PointerButton::Primary) {
                outcome.jump = Some(range);
            } else if split_mode {
                outcome.jump = Some(range.start..range.start);
            }
        }
    }
    label.context_menu(|ui| {
        if ui.button(tr("preview.tree.copy_jsonpath", "Copy JSONPath").as_ref()).clicked() {
            ui.ctx().copy_text(json_path.to_owned());
            ui.close();
        }
        if let Some(k) = &key_str {
            if ui.button(tr("preview.tree.copy_key", "Copy key").as_ref()).clicked() {
                ui.ctx().copy_text(k.to_string());
                ui.close();
            }
        }
        if ui.button(tr("preview.tree.copy_value", "Copy value").as_ref()).clicked() {
            ui.ctx().copy_text(text.to_string());
            ui.close();
        }
        if let (Some(range), Some(raw)) = (value_source.clone(), raw_slice) {
            if ui.button(tr("preview.tree.edit_value", "Edit value").as_ref()).clicked() {
                *editing = Some(ScalarEdit {
                    node_id: id,
                    range: range.clone(),
                    draft: raw.to_owned(),
                    error: None,
                    focus_needed: true,
                });
                ui.close();
            }
            if ui.button(tr("preview.go_to_source", "Go to source").as_ref()).clicked() {
                outcome.jump = Some(range);
                ui.close();
            }
        }
    });
    outcome
}

fn draw_scalar_editor(ui: &mut Ui, editing: &mut Option<ScalarEdit>, outcome: &mut PreviewOutcome) {
    let p = theme::palette(ui);
    let Some(edit) = editing.as_mut() else {
        return;
    };
    let mut commit = false;
    let mut cancel = false;
    let resp =
        ui.add(egui::TextEdit::singleline(&mut edit.draft).font(egui::TextStyle::Monospace).desired_width(180.0));
    if resp.changed() {
        edit.error = None;
    }
    if std::mem::take(&mut edit.focus_needed) {
        resp.request_focus();
    }
    // Single-line TextEdit surrenders focus on Enter before returning, so check Enter/Escape on
    // `has_focus() || lost_focus()` before treating `lost_focus()` as an outside-click cancel.
    let active = resp.has_focus() || resp.lost_focus();
    let enter_pressed = ui.input(|i| i.key_pressed(EKey::Enter) && i.modifiers == Modifiers::NONE);
    let esc_pressed = active && ui.input_mut(|i| i.consume_key(Modifiers::NONE, EKey::Escape));
    if active && enter_pressed {
        commit = true;
    } else if esc_pressed || (resp.lost_focus() && edit.error.is_none()) {
        cancel = true;
    }
    if let Some(err) = &edit.error {
        ui.label(RichText::new(err).small().color(p.danger()));
    }
    if commit {
        let trimmed = edit.draft.trim();
        match serde_json::from_str::<Value>(trimmed) {
            Ok(_) => {
                let edit = editing.take();
                if let Some(edit) = edit {
                    outcome.patch = Some((edit.range, edit.draft.trim().to_owned()));
                }
            }
            Err(_) => {
                edit.error = Some(tr("preview.tree.invalid_json", "Invalid JSON literal").into_owned());
                resp.request_focus();
            }
        }
    } else if cancel {
        *editing = None;
    }
}

fn branch_source(key: Key<'_>, value: TreeNode<'_>) -> Option<Range<usize>> {
    match (key, value) {
        (Key::IndexedObject(key), _) => Some(key.source_range()),
        (_, TreeNode::Indexed(node)) if !node.is_synthetic() => {
            let start = node.source_range().start;
            Some(start..start + 1)
        }
        _ => None,
    }
}

fn row_source_start(row: &Row<'_>) -> Option<usize> {
    match row {
        Row::Branch { key, value, .. } => branch_source(*key, *value).map(|r| r.start),
        Row::Leaf { key: Key::IndexedObject(k), .. } => Some(k.source_range().start),
        Row::Leaf { value: TreeNode::Indexed(node), .. } if !node.is_synthetic() => Some(node.source_range().start),
        _ => None,
    }
}

fn source_sense(source: &Option<Range<usize>>) -> Sense {
    if source.is_some() {
        Sense::click()
    } else {
        Sense::hover()
    }
}

pub(super) fn key_text(key: Key<'_>) -> Option<Cow<'_, str>> {
    match key {
        Key::Root => None,
        Key::Object(name) => Some(one_line(name)),
        Key::IndexedObject(key) => Some(one_line(key.text())),
        Key::Array(index) => Some(index.to_string().into()),
    }
}

/// Keep values on one line and distinguish literal backslashes from escaped characters.
pub(super) fn one_line(text: &str) -> Cow<'_, str> {
    let escape = |c: char| c.is_control() || matches!(c, '\\' | '"' | '\u{2028}' | '\u{2029}');
    let Some(at) = text.find(escape) else { return text.into() };
    let mut line = String::with_capacity(text.len() + 4);
    line.push_str(&text[..at]);
    for c in text[at..].chars() {
        if escape(c) {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line.into()
}
