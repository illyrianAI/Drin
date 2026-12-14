use super::{rows::ghost_button, Section};
use crate::{
    i18n::{self, tr},
    keybindings::{self, Sequence, Stroke, Table},
    panels::{modal, welcome},
    theme,
};
use app_io::Settings;
use egui::{pos2, vec2, Align2, Context, CornerRadius, Event, FontId, Key, Margin, Rect, RichText, Sense, Ui};

const MAX_BINDINGS: usize = 8;
const MAX_COMMANDS: usize = 512;
const ROW_H: f32 = 30.0;

#[derive(Default)]
pub struct ShortcutEditor {
    capture: Option<Capture>,
    error: bool,
}

struct Capture {
    row: String,
    keys: Option<Sequence>,
    confirm: bool,
    hint: Option<std::borrow::Cow<'static, str>>,
}

impl ShortcutEditor {
    pub fn recording(&self) -> bool {
        self.capture.is_some()
    }

    pub fn cancel(&mut self) {
        self.capture = None;
    }

    #[cfg(test)]
    pub(crate) fn begin_capture_for_test(&mut self, row: &str) {
        self.capture = Some(Capture { row: row.to_owned(), keys: None, confirm: false, hint: None });
    }

    pub fn capture_input(&mut self, ctx: &Context) {
        let Some(capture) = self.capture.as_mut() else { return };
        let mut cancelled = false;
        ctx.input_mut(|input| {
            if !input.focused {
                cancelled = true;
                return;
            }
            let mut right_alt = input.keys_down.contains(&Key::AltRight);
            let text = input.events.iter().any(|event| matches!(event, Event::Text(_) | Event::Ime(_)));
            input.events.retain(|event| match *event {
                Event::Key { key: Key::AltRight, pressed, .. } => {
                    right_alt = pressed;
                    false
                }
                Event::Key { key: Key::Escape, pressed: true, .. } => {
                    cancelled = true;
                    false
                }
                Event::Key { key: Key::Enter, pressed: true, repeat: false, modifiers, .. }
                    if modifiers.is_none() && capture.keys.is_some() && !cancelled =>
                {
                    capture.confirm = true;
                    false
                }
                Event::Key { key: Key::Backspace | Key::Delete, pressed: true, repeat: false, modifiers, .. }
                    if modifiers.is_none() && !cancelled =>
                {
                    capture.keys = None;
                    capture.confirm = false;
                    capture.hint = None;
                    false
                }
                Event::Key { pressed: true, key, modifiers, repeat: false, .. } => {
                    let stroke = Stroke::new(key, modifiers);
                    if stroke.can_bind()
                        && !(modifiers.alt && (right_alt && modifiers.ctrl || text && !modifiers.mac_cmd))
                        && !cancelled
                    {
                        capture.confirm = false;
                        capture.hint = None;
                        capture.keys = Some(match capture.keys {
                            Some(Sequence(first, None)) => Sequence(first, Some(stroke)),
                            _ => Sequence(stroke, None),
                        });
                    } else if !cancelled {
                        capture.hint =
                            Some(tr("shortcuts.unbindable_hint", "Use a modifier (Ctrl/Alt/Cmd) or a function key."));
                    }
                    false
                }
                Event::Key { pressed: true, .. } | Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy => false,
                _ => true,
            });
        });
        if cancelled {
            self.cancel();
        }
    }

    pub(super) fn match_count(&self, ctx: &Context, settings: &Settings, query: &str, modified_only: bool) -> usize {
        let Some(table) = keybindings::table(ctx) else { return 0 };
        let q = query.trim().to_lowercase();
        table
            .rows
            .iter()
            .enumerate()
            .filter(|&(index, row)| {
                (!modified_only || settings.shortcuts.contains_key(&row.id)) && row_matches(&table, index, row, &q)
            })
            .count()
    }

    /// Renders the framed VS Code-style single-row shortcuts table with fixed-height `show_rows` virtualization.
    /// Returns `true` when at least one row matched.
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings, query: &str, modified_only: bool) -> bool {
        let Some(table) = keybindings::table(ui.ctx()) else { return false };
        let p = theme::palette(ui);
        if self.error {
            ui.label(
                RichText::new(tr("shortcuts.limit", "Shortcut limit reached. Remove a binding and try again."))
                    .color(p.danger()),
            );
            ui.add_space(4.0);
        }
        let q = query.trim().to_lowercase();
        let matched: Vec<usize> = table
            .rows
            .iter()
            .enumerate()
            .filter(|&(index, row)| {
                (!modified_only || settings.shortcuts.contains_key(&row.id)) && row_matches(&table, index, row, &q)
            })
            .map(|(index, _)| index)
            .collect();

        if matched.is_empty() {
            self.show_capture(ui, &table, settings);
            return false;
        }

        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                let avail = ui.available_width().max(200.0);
                ui.set_width(avail);
                let cols = TableCols::for_width(avail);
                draw_table_header(ui, &cols);
                ui.spacing_mut().scroll.floating = false;
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::ScrollArea::vertical().id_salt("shortcuts-table").auto_shrink([false, false]).show_rows(
                    ui,
                    ROW_H,
                    matched.len(),
                    |ui, range| {
                        let inner_w = ui.available_width().max(200.0);
                        let row_cols = TableCols::for_width(inner_w);
                        for &index in &matched[range] {
                            self.draw_table_row(ui, &table, index, settings, &row_cols);
                        }
                    },
                );
            });
        self.show_capture(ui, &table, settings);
        true
    }

    /// Renders matching keyboard shortcuts (or a section hit) inside Settings search results.
    /// Returns `true` when anything was shown.
    pub(super) fn show_search_matches(
        &mut self,
        ui: &mut Ui,
        settings: &mut Settings,
        query: &str,
        modified_only: bool,
        mut open_section: impl FnMut(),
    ) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() && !modified_only {
            return false;
        }
        let section_hit = !q.is_empty()
            && (Section::KeyboardShortcuts.label().to_lowercase().contains(&q)
                || Section::KeyboardShortcuts.title().to_lowercase().contains(&q));
        let table = keybindings::table(ui.ctx());
        let matches: Vec<usize> = table
            .as_ref()
            .map(|table| {
                table
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|&(index, row)| {
                        (!modified_only || settings.shortcuts.contains_key(&row.id))
                            && (row_matches(table, index, row, &q) || (section_hit && modified_only))
                    })
                    .map(|(index, _)| index)
                    .collect()
            })
            .unwrap_or_default();
        let show_section_link = section_hit && (!modified_only || !matches.is_empty());
        if matches.is_empty() && !show_section_link {
            return false;
        }
        let p = theme::palette(ui);
        let title = Section::KeyboardShortcuts.title();
        ui.label(RichText::new(title.to_uppercase()).size(10.5).strong().color(p.dim));
        ui.add_space(4.0);
        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                let avail = ui.available_width().max(200.0);
                ui.set_width(avail);
                if show_section_link {
                    egui::Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(
                                    "settings.shortcuts_section_hint",
                                    "View and rebind keyboard shortcuts.",
                                ))
                                .small()
                                .color(p.dim),
                            );
                            if ui.small_button(tr("settings.open_shortcuts", "Open keyboard shortcuts")).clicked() {
                                open_section();
                            }
                        });
                    });
                }
                if let Some(table) = &table {
                    if self.error {
                        egui::Frame::new().inner_margin(Margin::symmetric(12, 4)).show(ui, |ui| {
                            ui.label(
                                RichText::new(tr(
                                    "shortcuts.limit",
                                    "Shortcut limit reached. Remove a binding and try again.",
                                ))
                                .color(p.danger()),
                            );
                        });
                    }
                    if !matches.is_empty() {
                        let cols = TableCols::for_width(avail);
                        draw_table_header(ui, &cols);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for index in matches {
                            self.draw_table_row(ui, table, index, settings, &cols);
                        }
                    }
                }
            });
        if let Some(table) = &table {
            self.show_capture(ui, table, settings);
        }
        true
    }

    fn draw_table_row(&mut self, ui: &mut Ui, table: &Table, index: usize, settings: &mut Settings, cols: &TableCols) {
        let p = theme::palette(ui);
        let row = &table.rows[index];
        let title = row.title();
        let customized = settings.shortcuts.contains_key(&row.id);
        let bindings = visible_bindings(table, index);

        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let (rect, row_resp) = ui.allocate_exact_size(vec2(cols.total, ROW_H), Sense::click());
        if ui.rect_contains_pointer(rect) {
            ui.painter().set(bg_idx, egui::Shape::rect_filled(rect, CornerRadius::ZERO, p.row));
        }
        ui.painter().line_segment(
            [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
            egui::Stroke::new(1.0, p.line.gamma_multiply(0.55)),
        );
        if customized {
            let x = if i18n::is_rtl() { rect.right() - 1.0 } else { rect.left() + 1.0 };
            ui.painter().line_segment(
                [pos2(x, rect.top() + 2.0), pos2(x, rect.bottom() - 2.0)],
                egui::Stroke::new(2.0, p.accent),
            );
        }
        if row_resp.double_clicked() {
            self.capture = Some(Capture { row: row.id.clone(), keys: None, confirm: false, hint: None });
        }

        // Column 1: Command title.
        let cmd_rect =
            Rect::from_min_size(pos2(rect.left() + 10.0, rect.top()), vec2((cols.cmd - 14.0).max(40.0), ROW_H));
        ui.painter_at(cmd_rect).text(
            pos2(cmd_rect.left(), cmd_rect.center().y),
            Align2::LEFT_CENTER,
            title.as_ref(),
            FontId::proportional(12.5),
            if customized { p.fg } else { p.fg.gamma_multiply(0.92) },
        );

        // Column 2: Keybinding keycaps.
        let key_left = rect.left() + cols.cmd;
        let key_rect = Rect::from_min_size(pos2(key_left, rect.top()), vec2((cols.keys - 8.0).max(40.0), ROW_H));
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(key_rect).layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.set_clip_rect(key_rect);
                ui.spacing_mut().item_spacing.x = 3.0;
                if let Some(first) = bindings.first() {
                    welcome::keycaps(ui, &first.keys.to_string());
                    if bindings.len() > 1 {
                        let extra = format!("+{}", bindings.len() - 1);
                        let all_text = bindings.iter().map(|b| b.keys.to_string()).collect::<Vec<_>>().join(", ");
                        ui.label(RichText::new(extra).small().color(p.faint)).on_hover_text(all_text);
                    }
                } else {
                    ui.label(RichText::new(tr("shortcuts.unbound", "Unbound")).small().color(p.faint));
                }
            },
        );

        // Column 3: Source (hidden on narrow widths).
        if cols.source > 0.0 {
            let src_left = key_left + cols.keys;
            let src_rect = Rect::from_min_size(pos2(src_left, rect.top()), vec2((cols.source - 6.0).max(20.0), ROW_H));
            let (src_text, src_color) = match bindings.first() {
                Some(b) => {
                    let color = match b.source {
                        keybindings::Source::User => p.accent_text,
                        keybindings::Source::Default => p.faint,
                        keybindings::Source::Extension(_) => p.dim,
                    };
                    (b.source.label(), color)
                }
                None if customized => (tr("settings.scope.user", "User"), p.accent_text),
                None => (std::borrow::Cow::Borrowed("—"), p.faint),
            };
            ui.painter_at(src_rect).text(
                pos2(src_rect.left(), src_rect.center().y),
                Align2::LEFT_CENTER,
                src_text.as_ref(),
                FontId::proportional(11.5),
                src_color,
            );
        }

        // Column 4: Row actions (Edit/Add, Remove, Reset).
        let act_rect = Rect::from_min_max(pos2(rect.right() - cols.actions, rect.top()), rect.max);
        ui.push_id(&row.id, |ui| {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(act_rect.shrink2(vec2(6.0, 0.0)))
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if customized && ghost_button(ui, &tr("settings.reset", "Reset")).clicked() {
                        settings.shortcuts.remove(&row.id);
                        self.error = false;
                    }
                    if let Some(primary) = bindings.first() {
                        if remove_icon_button(ui).on_hover_text(tr("shortcuts.remove", "Remove")).clicked() {
                            let keep = bindings
                                .iter()
                                .filter(|entry| entry.keys != primary.keys)
                                .map(|entry| entry.keys.to_string())
                                .collect();
                            self.error = !store(settings, &row.id, keep);
                        }
                    }
                    if ghost_button(ui, "+").on_hover_text(tr("shortcuts.add", "Add shortcut")).clicked() {
                        self.capture = Some(Capture { row: row.id.clone(), keys: None, confirm: false, hint: None });
                    }
                },
            );
        });
    }

    fn show_capture(&mut self, ui: &mut Ui, table: &Table, settings: &mut Settings) {
        let Some(capture) = self.capture.as_mut() else { return };
        let Some(index) = table.rows.iter().position(|row| row.id == capture.row) else {
            self.cancel();
            return;
        };
        let row = &table.rows[index];
        let conflicts = |keys: Sequence| {
            table.bindings.iter().filter(move |binding| binding.row != index && keys.conflicts(binding.keys))
        };
        let mut accept = None;
        let mut close = false;
        if std::mem::take(&mut capture.confirm)
            || (capture.keys.is_some() && ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)))
        {
            accept = capture.keys;
        }
        let response = egui::Modal::new(egui::Id::unique("shortcut-recording")).show(ui.ctx(), |ui| {
            let p = theme::palette(ui);
            ui.set_width((ui.ctx().content_rect().width() - 32.0).clamp(260.0, 440.0));
            if modal::title_bar(ui, &row.title()) {
                close = true;
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr("shortcuts.record", "Press one key combination or two in sequence."))
                    .small()
                    .color(p.dim),
            );
            ui.add_space(8.0);

            // Bordered keycap recording well.
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0, p.accent))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(12, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(0.0));
                    ui.set_min_height(32.0);
                    ui.vertical_centered(|ui| {
                        if let Some(keys) = capture.keys {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                welcome::keycaps(ui, &keys.to_string());
                            });
                        } else {
                            ui.label(
                                RichText::new(tr("shortcuts.waiting", "Press desired key combination…"))
                                    .small()
                                    .color(p.faint),
                            );
                        }
                    });
                });

            if let Some(hint) = &capture.hint {
                ui.add_space(4.0);
                ui.label(RichText::new(hint.as_ref()).small().color(p.warn()));
            }
            if let Some(keys) = capture.keys {
                if table.bindings_for(index).any(|binding| binding.keys == keys) {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr("shortcuts.already_assigned", "Already assigned to this command"))
                            .small()
                            .color(p.dim),
                    );
                }
                for binding in conflicts(keys) {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(RichText::new(tr("shortcuts.conflict", "Conflicts with")).small().color(p.warn()));
                        ui.label(RichText::new(table.rows[binding.row].title()).small().strong().color(p.fg));
                        welcome::keycaps(ui, &binding.keys.to_string());
                    });
                }
            }
            let hint = tr("app.esc_cancels", "Esc cancels");
            modal::footer(ui, &hint, |ui| {
                if let Some(keys) = capture.keys {
                    let label = if conflicts(keys).next().is_some() {
                        tr("shortcuts.replace", "Replace conflicting shortcuts")
                    } else {
                        tr("shortcuts.assign", "Assign shortcut")
                    };
                    if modal::primary(ui, &label) {
                        accept = Some(keys);
                    }
                    if modal::plain(ui, &tr("shortcuts.clear", "Clear recording")) {
                        capture.keys = None;
                        capture.confirm = false;
                        capture.hint = None;
                    }
                }
                if modal::plain(ui, &tr("shortcuts.cancel", "Cancel")) {
                    close = true;
                }
            });
        });
        if response.should_close() {
            close = true;
        }
        if let Some(keys) = accept {
            let mut updated: Vec<_> = table
                .bindings_for(index)
                .filter(|binding| !keys.conflicts(binding.keys))
                .map(|binding| binding.keys.to_string())
                .collect();
            updated.push(keys.to_string());
            self.error = !store(settings, &row.id, updated);
            if !self.error {
                for binding in conflicts(keys).filter(|binding| binding.row != index) {
                    if let Some(existing) = settings.shortcuts.get_mut(&table.rows[binding.row].id) {
                        existing
                            .retain(|existing| Sequence::parse(existing).is_none_or(|value| !keys.conflicts(value)));
                    }
                }
            }
            close = true;
        }
        if close {
            self.cancel();
        }
    }
}

struct TableCols {
    total: f32,
    cmd: f32,
    keys: f32,
    source: f32,
    actions: f32,
}

impl TableCols {
    fn for_width(total: f32) -> Self {
        let actions = 104.0_f32.min(total * 0.28);
        let rest = (total - actions).max(120.0);
        if total < 420.0 {
            let cmd = (rest * 0.56).max(80.0);
            let keys = (rest - cmd).max(40.0);
            Self { total, cmd, keys, source: 0.0, actions }
        } else {
            let source = 78.0;
            let body = (rest - source).max(100.0);
            let cmd = (body * 0.54).max(100.0);
            let keys = (body - cmd).max(60.0);
            Self { total, cmd, keys, source, actions }
        }
    }
}

fn draw_table_header(ui: &mut Ui, cols: &TableCols) {
    let p = theme::palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(cols.total, 24.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, p.surface);
    ui.painter().line_segment(
        [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
        egui::Stroke::new(1.0, p.line),
    );
    let font = FontId::proportional(10.5);
    let cmd_title = tr("shortcuts.col.command", "Command").to_uppercase();
    let key_title = tr("shortcuts.col.keybinding", "Keybinding").to_uppercase();
    ui.painter().text(pos2(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, cmd_title, font.clone(), p.dim);
    ui.painter().text(
        pos2(rect.left() + cols.cmd, rect.center().y),
        Align2::LEFT_CENTER,
        key_title,
        font.clone(),
        p.dim,
    );
    if cols.source > 0.0 {
        let src_title = tr("shortcuts.col.source", "Source").to_uppercase();
        ui.painter().text(
            pos2(rect.left() + cols.cmd + cols.keys, rect.center().y),
            Align2::LEFT_CENTER,
            src_title,
            font,
            p.dim,
        );
    }
}

fn remove_icon_button(ui: &mut Ui) -> egui::Response {
    let p = theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row_active());
    }
    let c = rect.center();
    let s = egui::Stroke::new(1.2, if resp.hovered() { p.fg } else { p.dim });
    ui.painter().line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], s);
    ui.painter().line_segment([c + vec2(3.0, -3.0), c + vec2(-3.0, 3.0)], s);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Remove"));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn visible_bindings(table: &Table, index: usize) -> Vec<&keybindings::Binding> {
    let row = &table.rows[index];
    let primary_default = match row.command {
        keybindings::Target::Command(
            cmd @ (crate::commands::Command::ZoomIn
            | crate::commands::Command::ZoomOut
            | crate::commands::Command::ZoomReset),
        ) => crate::commands::shortcut(cmd).map(|s| Sequence(Stroke::new(s.logical_key, s.modifiers), None)),
        _ => None,
    };
    let has_primary_default = primary_default.is_some_and(|primary| {
        table.bindings_for(index).any(|b| matches!(b.source, keybindings::Source::Default) && b.keys == primary)
    });
    table
        .bindings_for(index)
        .filter(|b| {
            !has_primary_default || !matches!(b.source, keybindings::Source::Default) || Some(b.keys) == primary_default
        })
        .collect()
}

fn row_matches(table: &Table, index: usize, row: &keybindings::Row, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    row.title().to_lowercase().contains(query)
        || row.id.contains(query)
        || table.bindings_for(index).any(|binding| binding.keys.to_string().to_lowercase().contains(query))
}

fn store(settings: &mut Settings, id: &str, keys: Vec<String>) -> bool {
    if keys.len() > MAX_BINDINGS || (!settings.shortcuts.contains_key(id) && settings.shortcuts.len() >= MAX_COMMANDS) {
        return false;
    }
    settings.shortcuts.insert(id.to_owned(), keys);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, Pos2, RawInput, Vec2};

    #[test]
    fn bare_enter_confirms_recorded_shortcut() {
        let ctx = Context::default();
        let mut settings = Settings::default();
        let mut keybindings = keybindings::State::default();
        keybindings.sync(&ctx, &settings);

        let mut editor = ShortcutEditor {
            capture: Some(Capture { row: "toggle-sidebar".into(), keys: None, confirm: false, hint: None }),
            ..Default::default()
        };
        let key_event =
            |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 500.0))),
            focused: true,
            events: vec![
                key_event(Key::K, Modifiers { ctrl: true, alt: true, ..Modifiers::NONE }),
                key_event(Key::Enter, Modifiers::NONE),
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            editor.capture_input(ui.ctx());
            editor.show(ui, &mut settings, "", false);
        });
        out.textures_delta.clear();
        assert!(!editor.recording(), "bare Enter should confirm and close capture modal");
        assert!(
            settings.shortcuts.get("toggle-sidebar").is_some_and(|v| v.iter().any(|k| k == "Ctrl+Alt+K")),
            "expected Ctrl+Alt+K saved: {:?}",
            settings.shortcuts
        );
    }
}
