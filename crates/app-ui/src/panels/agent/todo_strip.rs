//! Collapsible live Todo checklist strip pinned above the Agent composer.
//!
//! Uses only `Painter` geometric shapes for status indicators (zero missing font glyphs).

use super::AgentPanelState;
use crate::theme::Palette;
use agent::TodoStatus;
use egui::{pos2, vec2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui};

pub fn show(ui: &mut Ui, state: &mut AgentPanelState, p: Palette) {
    let total = state.thread.todos.len();
    if total == 0 {
        return;
    }
    let done = state.thread.todos.iter().filter(|t| t.status == TodoStatus::Done).count();

    ui.horizontal(|ui| {
        let toggle_lbl = if state.show_todos {
            format!("Tasks  {done}/{total}  [-]")
        } else {
            format!("Tasks  {done}/{total}  [+]")
        };
        if ui.add(egui::Button::new(RichText::new(toggle_lbl).strong().size(11.0).color(p.fg)).frame(false)).clicked() {
            state.show_todos = !state.show_todos;
        }
        let bar_w = ui.available_width().clamp(40.0, 140.0);
        let (bar_rect, _) = ui.allocate_exact_size(vec2(bar_w, 6.0), Sense::hover());
        ui.painter().rect_filled(bar_rect, 3.0, p.line);
        let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
        if frac > 0.0 {
            let filled = Rect::from_min_size(bar_rect.min, vec2(bar_rect.width() * frac, bar_rect.height()));
            ui.painter().rect_filled(filled, 3.0, p.accent);
        }
    });

    if !state.show_todos {
        return;
    }

    ScrollArea::vertical().id_salt("agent-todo-strip").max_height(124.0).auto_shrink([false, true]).show(ui, |ui| {
        for item in &state.thread.todos {
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
                paint_todo_icon(ui, icon_rect.center(), item.status, p);
                let col = match item.status {
                    TodoStatus::Done => p.dim,
                    TodoStatus::InProgress => p.fg,
                    TodoStatus::Blocked => p.danger(),
                    TodoStatus::Pending => p.dim,
                };
                let mut text = RichText::new(&item.title).size(11.0).color(col);
                if item.status == TodoStatus::InProgress {
                    text = text.strong();
                }
                ui.label(text);
                if let Some(owner) = &item.owner {
                    ui.label(RichText::new(format!("[{owner}]")).monospace().size(10.0).color(p.accent_text));
                }
            });
        }
    });
}

fn paint_todo_icon(ui: &Ui, c: egui::Pos2, status: TodoStatus, p: Palette) {
    let g = ui.painter();
    match status {
        TodoStatus::Pending => {
            g.circle_stroke(c, 4.0, Stroke::new(1.2, p.faint));
        }
        TodoStatus::InProgress => {
            g.circle_stroke(c, 4.5, Stroke::new(1.3, p.accent));
            g.circle_filled(c, 2.0, p.accent);
        }
        TodoStatus::Done => {
            g.rect_stroke(Rect::from_center_size(c, vec2(9.0, 9.0)), 2.0, Stroke::new(1.2, p.ok()), StrokeKind::Inside);
            g.line_segment([pos2(c.x - 2.5, c.y + 0.2), pos2(c.x - 0.5, c.y + 2.3)], Stroke::new(1.4, p.ok()));
            g.line_segment([pos2(c.x - 0.5, c.y + 2.3), pos2(c.x + 2.8, c.y - 2.2)], Stroke::new(1.4, p.ok()));
        }
        TodoStatus::Blocked => {
            g.circle_stroke(c, 4.5, Stroke::new(1.2, p.danger()));
            g.line_segment([pos2(c.x - 2.0, c.y - 2.0), pos2(c.x + 2.0, c.y + 2.0)], Stroke::new(1.2, p.danger()));
            g.line_segment([pos2(c.x + 2.0, c.y - 2.0), pos2(c.x - 2.0, c.y + 2.0)], Stroke::new(1.2, p.danger()));
        }
    }
}
