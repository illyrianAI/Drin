//! The Outline side tab: the headings an outline provider reported for the active document. Clicking a row jumps to
//! its line. Rows are plain data, so this panel works the same with or without the extension system.

use crate::{
    actions::{Action, Actions},
    i18n::tr,
};
use egui::{RichText, Ui};

/// One row: where it is, how deep, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineRow {
    pub extension_name: String,
    pub line: usize,
    pub level: u8,
    pub title: String,
}

/// The rows whose title contains `filter` (case-insensitive); an empty filter keeps all.
pub fn filtered<'a>(rows: &'a [OutlineRow], filter: &str) -> Vec<&'a OutlineRow> {
    let needle = filter.trim().to_lowercase();
    rows.iter().filter(|r| needle.is_empty() || r.title.to_lowercase().contains(&needle)).collect()
}

#[cfg(test)]
pub fn show(ui: &mut Ui, rows: &[OutlineRow], actions: &mut Actions) {
    show_with_caret(ui, rows, None, actions);
}

pub fn show_with_caret(ui: &mut Ui, rows: &[OutlineRow], caret_line: Option<usize>, actions: &mut Actions) {
    let p = crate::theme::palette(ui);
    if rows.is_empty() {
        ui.add_space(8.0);
        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(3)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(tr("outline.empty", "No outline for this file.")).strong().color(p.fg));
                ui.label(
                    RichText::new(tr(
                        "outline.empty_hint",
                        "An installed extension with an outline provider for this file type fills this list.",
                    ))
                    .small()
                    .color(p.dim),
                );
                ui.add_space(6.0);
                if super::modal::plain(ui, tr("outline.show_extensions", "Show Extensions").as_ref()) {
                    actions.push(Action::Run(crate::commands::Command::ShowExtensions));
                }
            });
        return;
    }
    let id = egui::Id::NULL.with("outline-filter");
    let sel_id = egui::Id::NULL.with("outline-selected");
    let sort_id = egui::Id::NULL.with("outline-sort-alpha");
    let mut filter: String = ui.data_mut(|d| d.get_temp(id).unwrap_or_default());
    let mut sort_alpha: bool = ui.data_mut(|d| d.get_temp(sort_id).unwrap_or(false));
    let filter_resp = ui
        .horizontal(|ui| {
            let btn_w = 34.0;
            let resp = ui.add(
                egui::TextEdit::singleline(&mut filter)
                    .hint_text(tr("outline.filter_hint", "Filter headings").as_ref())
                    .desired_width((ui.available_width() - btn_w - 6.0).max(60.0)),
            );
            let label = if sort_alpha { "A-Z" } else { "Pos" };
            let sort_btn = ui
                .add_sized(
                    egui::vec2(btn_w, 20.0),
                    egui::Button::new(RichText::new(label).small().color(if sort_alpha { p.accent } else { p.dim }))
                        .frame(true),
                )
                .on_hover_text(if sort_alpha {
                    "Sorted alphabetically (click for document order)"
                } else {
                    "Sorted by position (click for A-Z)"
                });
            if sort_btn.clicked() {
                sort_alpha = !sort_alpha;
            }
            resp
        })
        .inner;
    ui.data_mut(|d| {
        d.insert_temp(id, filter.clone());
        d.insert_temp(sort_id, sort_alpha);
    });
    let active_line = caret_line.and_then(|cl| rows.iter().rfind(|r| r.line <= cl).map(|r| r.line));
    let mut shown = filtered(rows, &filter);
    if sort_alpha {
        shown.sort_by_cached_key(|row| (row.title.to_lowercase(), row.line));
    }
    let mut selected: usize = ui.data_mut(|d| d.get_temp(sel_id).unwrap_or(0));
    selected = selected.min(shown.len().saturating_sub(1));
    let mut selection_moved = false;
    if (filter_resp.has_focus() || filter_resp.lost_focus())
        && ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        actions.push(Action::FocusEditor);
    } else if (filter_resp.has_focus() || filter_resp.lost_focus())
        && !shown.is_empty()
        && ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
    {
        if let Some(row) = shown.get(selected) {
            actions.push(Action::GoToLine(row.line));
            actions.push(Action::FocusEditor);
        }
    } else if filter_resp.has_focus() && !shown.is_empty() {
        let prev = selected;
        let (down, up) = ui.ctx().input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            )
        });
        if down {
            selected = (selected + 1).min(shown.len() - 1);
        }
        if up {
            selected = selected.saturating_sub(1);
        }
        selection_moved = (down || up) && selected != prev;
    }
    ui.data_mut(|d| d.insert_temp(sel_id, selected));
    if shown.is_empty() {
        ui.label(RichText::new(tr("outline.no_matches", "No heading matches.")).color(p.dim));
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 22.0, shown.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for i in range {
            let row = shown[i];
            let indent = f32::from(row.level.saturating_sub(1)) * 12.0;
            let level_tag = format!("H{}", row.level.clamp(1, 6));
            let is_sel = filter_resp.has_focus() && i == selected;
            let is_active = active_line.is_some_and(|l| l == row.line);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
            if is_sel || is_active {
                ui.painter().rect_filled(rect, 3.0, if is_sel { p.row_active() } else { p.row });
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
                    0.0,
                    p.accent,
                );
                if is_sel && selection_moved {
                    resp.scroll_to_me(None);
                }
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 3.0, p.row);
            }
            let x = rect.left() + 6.0 + indent;
            ui.painter().text(
                egui::pos2(x, rect.center().y),
                egui::Align2::LEFT_CENTER,
                &level_tag,
                egui::FontId::monospace(11.0),
                p.faint,
            );
            let line_galley = ui.painter().layout_no_wrap(row.line.to_string(), egui::FontId::monospace(12.0), p.faint);
            let line_w = line_galley.size().x;
            let title_left = (x + 22.0).min(rect.right());
            let title_right = (rect.right() - line_w - 12.0).max(title_left);
            let title_clip =
                egui::Rect::from_min_max(egui::pos2(title_left, rect.top()), egui::pos2(title_right, rect.bottom()));
            ui.painter_at(title_clip).text(
                egui::pos2(title_left, rect.center().y),
                egui::Align2::LEFT_CENTER,
                &row.title,
                egui::FontId::proportional(if row.level <= 1 { 12.5 } else { 12.0 }),
                p.fg,
            );
            ui.painter().galley(
                egui::pos2(rect.right() - 6.0 - line_w, rect.center().y - line_galley.size().y * 0.5),
                line_galley,
                p.faint,
            );
            let resp =
                resp.on_hover_text(format!("{} {} · {}", tr("outline.line", "Line"), row.line, row.extension_name));
            if resp.clicked() {
                ui.data_mut(|d| d.insert_temp(sel_id, i));
                actions.push(Action::GoToLine(row.line));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(title: &str) -> OutlineRow {
        OutlineRow { extension_name: "x".into(), line: 1, level: 1, title: title.into() }
    }

    #[test]
    fn the_filter_matches_titles_without_regard_to_case() {
        let rows = [row("Install"), row("Usage"), row("Uninstall")];
        assert_eq!(filtered(&rows, "").len(), 3);
        assert_eq!(filtered(&rows, " INSTALL ").len(), 2);
        assert!(filtered(&rows, "zzz").is_empty());
    }

    #[test]
    fn outline_virtualizes_large_lists_with_show_rows() {
        let rows: Vec<OutlineRow> = (1..=5000)
            .map(|i| OutlineRow { extension_name: "md".into(), line: i, level: 1, title: format!("Heading {i}") })
            .collect();
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut shapes = 0;
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                    ..Default::default()
                },
                |ui| show(ui, &rows, &mut actions),
            );
            out.textures_delta.clear();
            shapes = out.shapes.len();
        }
        assert!(shapes > 0 && shapes < 180, "expected virtualized outline shapes, got {shapes}");
    }

    #[test]
    fn outline_handles_escape_when_filter_has_no_matches() {
        let rows = [row("Intro"), row("Details")];
        let ctx = egui::Context::default();
        let filter_id = egui::Id::NULL.with("outline-filter");
        let mut actions = Actions::new();

        // Pre-populate a non-matching filter and focus the filter box.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                focused: true,
                ..Default::default()
            },
            |ui| {
                ui.data_mut(|d| d.insert_temp(filter_id, "zzz-no-match".to_owned()));
                show(ui, &rows, &mut actions);
            },
        );
        out.textures_delta.clear();
        // Focus the filter input widget (first text edit created in the UI).
        let text_edit_pos = out
            .shapes
            .iter()
            .find_map(|s| {
                fn find_text(shape: &egui::epaint::Shape) -> Option<egui::Pos2> {
                    match shape {
                        egui::epaint::Shape::Text(t) if t.galley.text() == "zzz-no-match" => {
                            Some(t.pos + t.galley.size() * 0.5)
                        }
                        egui::epaint::Shape::Vec(v) => v.iter().find_map(find_text),
                        _ => None,
                    }
                }
                find_text(&s.shape)
            })
            .expect("filter text rendered");
        let click = |pressed| egui::Event::PointerButton {
            pos: text_edit_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                focused: true,
                events: vec![egui::Event::PointerMoved(text_edit_pos), click(true), click(false)],
                ..Default::default()
            },
            |ui| show(ui, &rows, &mut actions),
        );
        out.textures_delta.clear();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                focused: true,
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| show(ui, &rows, &mut actions),
        );
        out.textures_delta.clear();
        assert!(actions.contains(&Action::FocusEditor), "Esc on empty filtered outline must focus editor: {actions:?}");
    }

    #[test]
    fn outline_with_caret_and_alpha_sort_renders_cleanly() {
        let rows = [
            OutlineRow { extension_name: "Built-in".into(), line: 1, level: 1, title: "Zebra".into() },
            OutlineRow { extension_name: "Built-in".into(), line: 10, level: 2, title: "Alpha".into() },
        ];
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let sort_id = egui::Id::NULL.with("outline-sort-alpha");
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                ui.data_mut(|d| d.insert_temp(sort_id, true));
                show_with_caret(ui, &rows, Some(12), &mut actions);
            },
        );
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }
}
