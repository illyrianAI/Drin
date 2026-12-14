//! Compact Source Control header actions, branch pill, and single-row view switcher.

use super::View;
use crate::{i18n::tr, theme};
use egui::{pos2, vec2, CornerRadius, FontId, Popup, Role, Sense, Stroke, Ui, WidgetInfo};

/// Painted refresh button and subtle non-shifting loading indicator for the panel header.
pub(super) fn show_header_actions(ui: &mut Ui, available: bool, loading: bool) -> bool {
    let p = theme::palette(ui);
    ui.spacing_mut().item_spacing.x = 4.0;
    let title = tr("scm.refresh", "Refresh");
    let (rect, response) =
        ui.allocate_exact_size(vec2(22.0, 22.0), if available { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, available, title.as_ref()));
    if response.hovered() && available {
        ui.painter().rect_filled(rect, 3.0, p.row);
    }
    let c = rect.center();
    let stroke = Stroke::new(1.3, if available { p.dim } else { p.faint });
    let arc = (0..=15)
        .map(|i| {
            let angle = -0.4 + i as f32 * 0.355;
            c + vec2(angle.cos(), angle.sin()) * 4.8
        })
        .collect();
    ui.painter().line(arc, stroke);
    ui.painter().line(vec![c + vec2(1.0, -2.0), c + vec2(4.8, -2.0), c + vec2(4.8, -5.8)], stroke);
    let clicked = response.on_hover_text(title).clicked();
    if loading {
        let (dot_rect, dot_resp) = ui.allocate_exact_size(vec2(12.0, 22.0), Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 3.0, p.accent);
        dot_resp.on_hover_text(tr("scm.loading", "Reading Git repository…"));
    }
    clicked
}

pub(super) fn show(ui: &mut Ui, view: &mut View, branch: Option<&str>, dirty: bool, ahead: u32, behind: u32) {
    let p = theme::palette(ui);
    if let Some(branch) = branch {
        let row_w = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(row_w, 24.0), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, branch));
        let fill = if response.hovered() { p.row } else { p.surface };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, fill);
        painter.rect_stroke(rect, 3.0, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);

        // Painted branch icon on the left.
        let ix = rect.left() + 10.0;
        let cy = rect.center().y;
        let icon_stroke = Stroke::new(1.2, p.accent);
        painter.line_segment([pos2(ix, cy - 4.5), pos2(ix, cy + 4.5)], icon_stroke);
        painter.line(vec![pos2(ix, cy + 1.0), pos2(ix + 4.5, cy - 1.5), pos2(ix + 4.5, cy - 4.0)], icon_stroke);
        painter.circle_filled(pos2(ix, cy - 4.5), 1.6, p.accent);
        painter.circle_filled(pos2(ix, cy + 4.5), 1.6, p.accent);
        painter.circle_filled(pos2(ix + 4.5, cy - 4.0), 1.6, p.accent);

        let mut right_edge = if dirty { rect.right() - 18.0 } else { rect.right() - 6.0 };
        let ab_text = match (ahead, behind) {
            (0, 0) => None,
            (a, 0) => Some(format!("↑{a}")),
            (0, b) => Some(format!("↓{b}")),
            (a, b) => Some(format!("↑{a} ↓{b}")),
        };
        if let Some(ab) = &ab_text {
            let ab_galley = painter.layout_no_wrap(ab.clone(), FontId::monospace(10.5), p.accent_text);
            let pill_w = ab_galley.size().x + 8.0;
            let pill_rect = egui::Rect::from_center_size(pos2(right_edge - pill_w * 0.5, cy), vec2(pill_w, 16.0));
            if pill_rect.left() > rect.left() + 48.0 {
                painter.rect_filled(pill_rect, CornerRadius::same(3), p.bg);
                painter.rect_stroke(
                    pill_rect,
                    CornerRadius::same(3),
                    Stroke::new(1.0, p.line),
                    egui::StrokeKind::Inside,
                );
                painter.galley(pill_rect.center() - ab_galley.size() * 0.5, ab_galley, p.accent_text);
                right_edge = pill_rect.left() - 6.0;
            }
        }

        let text_left = rect.left() + 21.0;
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = (right_edge - text_left).max(0.0);
        job.wrap.max_rows = 1;
        job.append(branch, 0.0, egui::TextFormat::simple(FontId::monospace(11.5), p.fg));
        let galley = painter.layout_job(job);
        painter.galley(pos2(text_left, cy - galley.size().y * 0.5), galley, p.fg);

        if dirty {
            painter.circle_filled(pos2(rect.right() - 10.0, cy), 3.0, p.warn());
        }
        let mut tip = branch.to_owned();
        if let Some(ab) = ab_text {
            tip.push_str(" · ");
            tip.push_str(&ab);
        }
        if dirty {
            tip.push_str(" · ");
            tip.push_str(&tr("scm.dirty_branch", "Uncommitted changes"));
        }
        if response.on_hover_text(tip).clicked() {
            *view = View::References;
        }
        ui.add_space(4.0);
    }

    // Compact view switcher: Changes | Graph | Branches | Stashes | More (dropdown), wrapping cleanly on narrow panels.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(3.0, 3.0);
        for (option, label) in [
            (View::Changes, tr("scm.changes", "Changes")),
            (View::History, tr("scm.graph_tab", "Graph")),
            (View::References, tr("scm.branches_short", "Branches")),
            (View::Stashes, tr("scm.stashes", "Stashes")),
        ] {
            let active = *view == option;
            let resp = tab_chip(ui, label.as_ref(), active, false, p);
            resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, label.as_ref()));
            if resp.clicked() {
                *view = option;
            }
        }
        let more_active = matches!(*view, View::Worktrees | View::Remotes);
        let more_label = tr("scm.more", "More");
        let more_resp = tab_chip(ui, more_label.as_ref(), more_active, true, p);
        more_resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, more_active, more_label.as_ref()));
        Popup::menu(&more_resp).show(|ui| {
            ui.set_min_width(120.0);
            for (option, label) in
                [(View::Worktrees, tr("scm.worktrees", "Worktrees")), (View::Remotes, tr("scm.remotes", "Remotes"))]
            {
                let selected = *view == option;
                if ui.selectable_label(selected, label.as_ref()).clicked() {
                    *view = option;
                    ui.close();
                }
            }
        });
    });
    ui.separator();
}

fn tab_chip(ui: &mut Ui, label: &str, active: bool, dropdown: bool, p: theme::Palette) -> egui::Response {
    let font = FontId::proportional(11.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, if active { p.fg } else { p.dim });
    let chevron_w = if dropdown { 10.0 } else { 0.0 };
    let size = vec2(galley.size().x + 10.0 + chevron_w, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if active {
        p.row_active()
    } else if resp.hovered() {
        p.row
    } else {
        p.bg
    };
    let border = if active { p.accent } else { p.line };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), fill);
    painter.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, border), egui::StrokeKind::Inside);
    let text_x = rect.left() + 5.0;
    painter.galley(pos2(text_x, rect.center().y - galley.size().y * 0.5), galley, if active { p.fg } else { p.dim });
    if dropdown {
        let c = pos2(rect.right() - 7.0, rect.center().y + 0.5);
        painter.line(
            vec![c + vec2(-2.5, -1.5), c + vec2(0.0, 1.5), c + vec2(2.5, -1.5)],
            Stroke::new(1.2, if active { p.fg } else { p.dim }),
        );
    }
    resp
}
