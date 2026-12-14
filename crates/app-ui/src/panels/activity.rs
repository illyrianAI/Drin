//! Activity rail: one painted icon per view docked in Primary Side Bar, down the outer edge.

use super::dock_drop::{self, DockAxis, DockZone};
use crate::{
    commands::Command,
    i18n::tr,
    theme::{self, Palette},
};
use app_io::settings::DockSlot;
use egui::{pos2, vec2, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};
use std::borrow::Cow;

const RAIL_WIDTH: f32 = 44.0;
const BUTTON_HEIGHT: f32 = 40.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Click {
    View(Cow<'static, str>),
    Settings,
}

/// Draws the 44px activity rail strictly reflecting `primary_views` docked in `DockSlot::Primary`,
/// plus Settings at the bottom.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    primary_views: &[(Cow<'static, str>, Cow<'static, str>)],
    active_view: Option<&str>,
    settings_active: bool,
    ext_has_issue: bool,
    git_changes: Option<usize>,
    problem_count: usize,
) -> Option<Click> {
    let p = theme::palette(ui);
    let mut clicked = None;
    let rail_rect = ui.available_rect_before_wrap();
    let mut rail_items: Vec<(Cow<'static, str>, Rect)> = Vec::new();

    ui.vertical(|ui| {
        ui.set_width(RAIL_WIDTH);
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);
        for (view_id, fallback_name) in primary_views {
            let (rect, resp) = ui.allocate_exact_size(vec2(RAIL_WIDTH, BUTTON_HEIGHT), Sense::click_and_drag());
            dock_drop::start_drag(ui, &resp, view_id.clone(), DockSlot::Primary);
            rail_items.push((view_id.clone(), rect));
            let on = active_view == Some(view_id.as_ref());
            if resp.has_focus() {
                ui.painter().rect_stroke(rect.shrink(2.0), 3.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
            }
            if resp.hovered() && !on {
                ui.painter().rect_filled(rect, 0.0, p.row);
            }
            if on {
                let edge = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
                ui.painter().rect_filled(edge, 0.0, p.accent);
            }
            let badge_spec = view_badge(view_id.as_ref(), ext_has_issue, git_changes, problem_count, p);
            let color = if on || resp.hovered() { p.fg } else { p.faint };
            let center = if badge_spec.is_some() { rect.center() + vec2(-2.0, -2.0) } else { rect.center() };
            paint_view_icon(ui.painter(), view_id.as_ref(), center, Stroke::new(1.4, color));
            if let Some((text, fill)) = badge_spec {
                paint_badge(ui, rect, &text, fill, p);
            }
            let tooltip = view_tooltip(ui.ctx(), view_id.as_ref(), fallback_name.as_ref());
            if resp.on_hover_text(tooltip).clicked() {
                clicked = Some(Click::View(view_id.clone()));
            }
        }
        let bottom_slots = if safe_mode() { 2.0 } else { 1.0 };
        let spare = ui.available_height() - bottom_slots * BUTTON_HEIGHT - 4.0;
        ui.add_space(spare.max(0.0));
        if safe_mode() {
            let (rect, resp) = ui.allocate_exact_size(vec2(RAIL_WIDTH, BUTTON_HEIGHT), Sense::hover());
            shield(ui.painter(), rect.center(), Stroke::new(1.4, p.warn()));
            resp.on_hover_text(tr("activity.safe_mode_tip", "Safe mode: extensions are not loaded"));
        }
        let (rect, resp) = ui.allocate_exact_size(vec2(RAIL_WIDTH, BUTTON_HEIGHT), Sense::click());
        if resp.has_focus() {
            ui.painter().rect_stroke(rect.shrink(2.0), 3.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
        }
        if resp.hovered() && !settings_active {
            ui.painter().rect_filled(rect, 0.0, p.row);
        }
        if settings_active {
            let edge = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
            ui.painter().rect_filled(edge, 0.0, p.accent);
        }
        let gcolor = if settings_active || resp.hovered() { p.fg } else { p.faint };
        gear(ui.painter(), rect.center(), Stroke::new(1.4, gcolor));
        let settings_tip = crate::keybindings::replace_shortcut_hint(
            ui.ctx(),
            &tr("activity.settings_tip", "Settings (Ctrl+,)"),
            "Ctrl+,",
            Command::Settings,
        );
        if resp.on_hover_text(settings_tip).clicked() {
            clicked = Some(Click::Settings);
        }
        ui.add_space(4.0);
    });
    dock_drop::register_zone(
        ui.ctx(),
        DockZone {
            slot: DockSlot::Primary,
            rect: rail_rect,
            strip_rect: Some(rail_rect),
            axis: DockAxis::Vertical,
            items: rail_items,
            is_edge: false,
        },
    );
    clicked
}

pub(crate) fn view_badge(
    view_id: &str,
    ext_has_issue: bool,
    git_changes: Option<usize>,
    problem_count: usize,
    p: Palette,
) -> Option<(String, egui::Color32)> {
    match view_id {
        "extensions" if ext_has_issue => Some(("!".to_owned(), p.danger())),
        "source-control" => git_changes.filter(|&count| count > 0).map(|count| {
            let label = if count > 99 { "99+".to_owned() } else { count.to_string() };
            (label, p.accent)
        }),
        "problems" if problem_count > 0 => {
            let label = if problem_count > 99 { "99+".to_owned() } else { problem_count.to_string() };
            Some((label, p.danger()))
        }
        _ => None,
    }
}

pub(crate) fn view_tooltip(ctx: &egui::Context, view_id: &str, fallback: &str) -> String {
    match view_id {
        "files" => tr("activity.explorer", "Explorer").into_owned(),
        "search" => {
            let base = tr("activity.find_in_files", "Find in Files (Ctrl+Shift+H)");
            crate::keybindings::replace_shortcut_hint(ctx, base.as_ref(), "Ctrl+Shift+H", Command::FindInFiles)
        }
        "outline" => tr("activity.outline", "Outline").into_owned(),
        "extensions" => {
            let base = tr("activity.extensions", "Extensions");
            crate::keybindings::with_shortcut(ctx, base.as_ref(), Command::ShowExtensions)
        }
        "source-control" => {
            let base = tr("activity.source_control", "Source Control");
            crate::keybindings::with_shortcut(ctx, base.as_ref(), Command::GitShowChanges)
        }
        "problems" => {
            crate::keybindings::with_shortcut(ctx, tr("side.problems", "Problems").as_ref(), Command::ShowProblems)
        }
        "output" => tr("side.output", "Output").into_owned(),
        "terminal" => crate::keybindings::with_shortcut(ctx, "Terminal", Command::ToggleTerminal),
        "agent" => crate::keybindings::with_shortcut(ctx, "Gemini Agent", Command::ToggleAgent),
        _ => fallback.to_owned(),
    }
}

pub(crate) fn paint_badge(ui: &Ui, rect: Rect, text: &str, fill: egui::Color32, p: Palette) {
    let font = egui::FontId::proportional(8.5);
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), p.on_accent()).size().x);
    let h = 13.0;
    let w = (text_w + 6.0).max(h);
    let badge = Rect::from_min_size(pos2(rect.right() - w - 3.0, rect.bottom() - h - 3.0), vec2(w, h));
    let radius = h * 0.5;
    ui.painter().rect_filled(badge.expand(1.5), radius + 1.5, p.chrome());
    ui.painter().rect_filled(badge, radius, fill);
    ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, text, font, p.on_accent());
}

/// Paints the geometric icon for any dockable workbench view (scaled ~16x16 around `c`).
pub(crate) fn paint_view_icon(g: &Painter, view_id: &str, c: Pos2, s: Stroke) {
    let at = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    match view_id {
        "files" => {
            g.rect_stroke(Rect::from_two_pos(at(-6.0, -8.0), at(6.0, 8.0)), 2.0, s, StrokeKind::Inside);
            g.line_segment([at(-3.0, -3.0), at(3.0, -3.0)], s);
            g.line_segment([at(-3.0, 1.0), at(3.0, 1.0)], s);
        }
        "search" => {
            g.circle_stroke(at(-2.0, -2.0), 5.5, s);
            g.line_segment([at(2.0, 2.0), at(8.0, 8.0)], s);
        }
        "outline" => {
            for (i, indent) in [0.0, 4.0, 4.0, 0.0].into_iter().enumerate() {
                let y = -7.0 + i as f32 * 4.7;
                g.line_segment([at(-8.0 + indent, y), at(8.0, y)], s);
            }
        }
        "source-control" => {
            g.line_segment([at(-4.0, -5.0), at(-4.0, 5.0)], s);
            g.line_segment([at(-4.0, 3.0), at(5.0, -3.0)], s);
            for (x, y) in [(-4.0, -7.0), (-4.0, 7.0), (5.0, -5.0)] {
                g.circle_stroke(at(x, y), 2.0, s);
            }
        }
        "extensions" => {
            for (x, y) in [(-7.0, -7.0), (1.0, -7.0), (-7.0, 1.0)] {
                g.rect_stroke(Rect::from_min_size(at(x, y), vec2(6.0, 6.0)), 1.0, s, StrokeKind::Inside);
            }
            g.line_segment([at(4.0, 2.0), at(4.0, 8.0)], s);
            g.line_segment([at(1.0, 5.0), at(7.0, 5.0)], s);
        }
        "terminal" => {
            g.rect_stroke(Rect::from_two_pos(at(-7.5, -6.0), at(7.5, 6.0)), 1.5, s, StrokeKind::Inside);
            g.line(vec![at(-4.5, -2.5), at(-1.5, 0.0), at(-4.5, 2.5)], s);
            g.line_segment([at(0.5, 2.5), at(4.5, 2.5)], s);
        }
        "agent" => {
            // Geometric four-point sparkle drawn strictly with egui painter (zero icon font glyphs).
            let pts = [
                at(0.0, -7.5),
                at(2.1, -2.1),
                at(7.5, 0.0),
                at(2.1, 2.1),
                at(0.0, 7.5),
                at(-2.1, 2.1),
                at(-7.5, 0.0),
                at(-2.1, -2.1),
                at(0.0, -7.5),
            ];
            g.line(pts.to_vec(), s);
        }
        "problems" => {
            g.circle_stroke(c, 6.5, s);
            g.line_segment([at(-2.5, -2.5), at(2.5, 2.5)], s);
            g.line_segment([at(2.5, -2.5), at(-2.5, 2.5)], s);
        }
        "output" => {
            g.rect_stroke(Rect::from_two_pos(at(-7.0, -6.5), at(7.0, 6.5)), 1.5, s, StrokeKind::Inside);
            g.line_segment([at(-4.0, -2.5), at(4.0, -2.5)], s);
            g.line_segment([at(-4.0, 0.5), at(4.0, 0.5)], s);
            g.line_segment([at(-4.0, 3.5), at(1.5, 3.5)], s);
        }
        #[cfg(feature = "plugins")]
        id if id.starts_with("ext:") => {
            use extensions::manifest::ViewIcon;
            let icon = id
                .strip_prefix("ext:")
                .and_then(|rest| {
                    crate::ext::views().iter().find(|v| format!("{}/{}", v.ext_id, v.view_id) == rest).map(|v| v.icon)
                })
                .unwrap_or_default();
            match icon {
                ViewIcon::List => {
                    for y in [-4.5, 0.0, 4.5] {
                        g.circle_filled(at(-5.5, y), 1.2, s.color);
                        g.line_segment([at(-2.5, y), at(6.5, y)], s);
                    }
                }
                ViewIcon::Tree => {
                    g.line_segment([at(-5.0, -5.0), at(5.5, -5.0)], s);
                    g.line_segment([at(-2.5, 0.0), at(5.5, 0.0)], s);
                    g.line_segment([at(0.0, 5.0), at(5.5, 5.0)], s);
                    g.line_segment([at(-5.0, -5.0), at(-5.0, 5.0)], s);
                }
                ViewIcon::Table => {
                    g.rect_stroke(Rect::from_center_size(c, vec2(13.0, 11.0)), 1.5, s, StrokeKind::Inside);
                    g.line_segment([at(-6.5, -1.5), at(6.5, -1.5)], s);
                    g.line_segment([at(-1.0, -5.5), at(-1.0, 5.5)], s);
                }
                ViewIcon::Info => {
                    g.circle_stroke(c, 6.5, s);
                    g.circle_filled(at(0.0, -3.0), 1.1, s.color);
                    g.line_segment([at(0.0, -0.5), at(0.0, 3.8)], s);
                }
                ViewIcon::Check => {
                    g.rect_stroke(Rect::from_center_size(c, vec2(12.0, 12.0)), 2.0, s, StrokeKind::Inside);
                    g.line_segment([at(-3.2, 0.2), at(-0.8, 2.8)], s);
                    g.line_segment([at(-0.8, 2.8), at(3.6, -2.6)], s);
                }
                ViewIcon::Search => {
                    g.circle_stroke(at(-1.5, -1.5), 4.5, s);
                    g.line_segment([at(2.0, 2.0), at(6.0, 6.0)], s);
                }
            }
        }
        _ => {
            g.rect_stroke(Rect::from_two_pos(at(-6.0, -6.0), at(6.0, 6.0)), 1.5, s, StrokeKind::Inside);
        }
    }
}

fn gear(g: &Painter, c: Pos2, s: Stroke) {
    g.circle_stroke(c, 5.0, s);
    g.circle_stroke(c, 2.2, s);
    let tooth = Stroke::new(1.8, s.color);
    for k in 0..8 {
        let a = k as f32 * std::f32::consts::FRAC_PI_4;
        let dir = vec2(a.cos(), a.sin());
        g.line_segment([c + dir * 5.0, c + dir * 7.3], tooth);
    }
}

fn shield(g: &Painter, c: Pos2, s: Stroke) {
    let pts = [(-7.0, -7.0), (0.0, -9.0), (7.0, -7.0), (7.0, 1.0), (0.0, 9.0), (-7.0, 1.0), (-7.0, -7.0)];
    for pair in pts.windows(2) {
        g.line_segment([c + vec2(pair[0].0, pair[0].1), c + vec2(pair[1].0, pair[1].1)], s);
    }
}

/// Extensions are compiled in but disabled by safe mode (or not started). A build without extensions is not "safe mode".
#[cfg(feature = "plugins")]
pub(crate) fn safe_mode() -> bool {
    crate::ext::runtime().is_none_or(|rt| rt.disabled_reason().is_some_and(|r| r.starts_with("Safe mode")))
}

#[cfg(not(feature = "plugins"))]
pub(crate) fn safe_mode() -> bool {
    false
}
