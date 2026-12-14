//! Resizable VS Code-style terminal list: switch groups/splits, compact icon mode, inline rename, split, clear, kill.

use super::TerminalManager;
use crate::theme;
use egui::{pos2, vec2, CornerRadius, Key, Painter, Pos2, Rect, Sense, Stroke, TextEdit, Ui};

pub(super) enum SidebarAction {
    None,
    Select(usize, usize),
    Split(usize),
    Clear(usize, usize),
    Kill(usize, usize),
}

/// Renders a compact horizontal terminal tab strip for narrow vertical sidebars (< 300 px).
pub(super) fn show_compact_strip(ui: &mut Ui, mgr: &mut TerminalManager) -> SidebarAction {
    let p = theme::palette(ui);
    let mut action = SidebarAction::None;
    egui::ScrollArea::horizontal()
        .id_salt("terminal-compact-strip")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (g_idx, group) in mgr.groups.iter().enumerate() {
                let is_active_group = g_idx == mgr.active_group;
                for (p_idx, pane) in group.panes.iter().enumerate() {
                    let is_active = is_active_group && p_idx == group.active_pane;
                    let label = pane.display_title();
                    let font = egui::FontId::proportional(11.0);
                    let fg = if is_active { p.fg } else { p.dim };
                    let galley = ui.painter().layout_no_wrap(label.clone(), font, fg);
                    let w = (galley.size().x + 26.0).min(120.0);
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
                    if is_active {
                        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row_active());
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
                    }
                    paint_term_prompt_icon(
                        ui.painter(),
                        pos2(rect.left() + 9.0, rect.center().y),
                        Stroke::new(1.1, fg),
                    );
                    let text_clip = Rect::from_min_max(
                        pos2(rect.left() + 18.0, rect.top()),
                        pos2(rect.right() - 4.0, rect.bottom()),
                    );
                    ui.painter_at(text_clip).galley(
                        pos2(text_clip.left(), rect.center().y - galley.size().y * 0.5),
                        galley,
                        fg,
                    );
                    let resp = resp.on_hover_text(&label);
                    if resp.clicked() {
                        action = SidebarAction::Select(g_idx, p_idx);
                    } else if resp.middle_clicked() {
                        action = SidebarAction::Kill(g_idx, p_idx);
                    }
                }
            }
        });
    action
}

pub(super) fn show(ui: &mut Ui, mgr: &mut TerminalManager, compact: bool) -> SidebarAction {
    let p = theme::palette(ui);
    let mut action = SidebarAction::None;
    let mut rename_commit: Option<(usize, usize, Option<String>)> = None;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical().id_salt("terminal-sidebar").auto_shrink([false, false]).show(ui, |ui| {
            for (g_idx, group) in mgr.groups.iter().enumerate() {
                let is_active_group = g_idx == mgr.active_group;
                let multi_pane = group.panes.len() > 1;
                for (p_idx, pane) in group.panes.iter().enumerate() {
                    let is_active = is_active_group && p_idx == group.active_pane;
                    let indent = if !compact && multi_pane && p_idx > 0 { 12.0 } else { 0.0 };
                    let label = pane.display_title();
                    let pane_id = pane.id;

                    // Inline rename mode (only when not compact)
                    if !compact {
                        if let Some((renaming_id, ref mut buf)) = mgr.renaming {
                            if renaming_id == pane_id {
                                let resp = ui.add(
                                    TextEdit::singleline(buf)
                                        .desired_width((ui.available_width() - 4.0).max(40.0))
                                        .font(egui::FontId::proportional(11.5)),
                                );
                                resp.request_focus();
                                let commit = ui.input(|i| i.key_pressed(Key::Enter)) || resp.lost_focus();
                                let cancel = ui.input(|i| i.key_pressed(Key::Escape));
                                if cancel {
                                    mgr.renaming = None;
                                } else if commit {
                                    let trimmed = buf.trim().to_owned();
                                    mgr.renaming = None;
                                    rename_commit = Some((g_idx, p_idx, (!trimmed.is_empty()).then_some(trimmed)));
                                }
                                continue;
                            }
                        }
                    }

                    let row_h = 24.0;
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width().max(24.0), row_h), Sense::click());
                    let hovered = ui.rect_contains_pointer(rect);
                    if is_active {
                        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row_active());
                        let bar = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
                        ui.painter().rect_filled(bar, CornerRadius::ZERO, p.accent);
                    } else if hovered {
                        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
                    }

                    let text_color = if is_active || hovered { p.fg } else { p.dim };

                    if compact {
                        paint_term_prompt_icon(ui.painter(), rect.center(), Stroke::new(1.2, text_color));
                    } else {
                        let icon_x = rect.left() + 12.0 + indent;
                        paint_term_prompt_icon(
                            ui.painter(),
                            pos2(icon_x, rect.center().y),
                            Stroke::new(1.15, if is_active { p.accent_text } else { p.dim }),
                        );
                        let show_actions = hovered || is_active;
                        let text_left = icon_x + 10.0;
                        let text_right = (rect.right() - if show_actions { 40.0 } else { 6.0 }).max(text_left + 8.0);
                        let text_clip =
                            Rect::from_min_max(pos2(text_left, rect.top()), pos2(text_right, rect.bottom()));
                        let galley =
                            ui.painter().layout_no_wrap(label.clone(), egui::FontId::proportional(11.5), text_color);
                        ui.painter_at(text_clip).galley(
                            pos2(text_left, rect.center().y - galley.size().y * 0.5),
                            galley,
                            text_color,
                        );

                        // Hover/active action icons: Split & Kill
                        if show_actions && rect.width() >= 76.0 {
                            let kill_rect =
                                Rect::from_min_size(pos2(rect.right() - 18.0, rect.top() + 3.0), vec2(16.0, 18.0));
                            let split_rect =
                                Rect::from_min_size(pos2(rect.right() - 36.0, rect.top() + 3.0), vec2(16.0, 18.0));
                            let kill_resp =
                                ui.interact(kill_rect, ui.scope_id().with(("term-kill", pane_id)), Sense::click());
                            let split_resp =
                                ui.interact(split_rect, ui.scope_id().with(("term-split", pane_id)), Sense::click());

                            let sc = split_rect.center();
                            let ss = Stroke::new(1.15, if split_resp.hovered() { p.fg } else { p.faint });
                            ui.painter().rect_stroke(
                                Rect::from_center_size(sc, vec2(8.0, 7.0)),
                                1.0,
                                ss,
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().line_segment([sc + vec2(0.0, -3.5), sc + vec2(0.0, 3.5)], ss);

                            let kc = kill_rect.center();
                            let ks = Stroke::new(1.2, if kill_resp.hovered() { p.danger() } else { p.faint });
                            ui.painter().line_segment([kc + vec2(-2.8, -2.8), kc + vec2(2.8, 2.8)], ks);
                            ui.painter().line_segment([kc + vec2(2.8, -2.8), kc + vec2(-2.8, 2.8)], ks);

                            if kill_resp.on_hover_text("Kill Terminal").clicked() {
                                action = SidebarAction::Kill(g_idx, p_idx);
                                continue;
                            }
                            if split_resp.on_hover_text("Split Terminal").clicked() {
                                action = SidebarAction::Split(g_idx);
                                continue;
                            }
                        }
                    }

                    let mut menu_rename = false;
                    resp.context_menu(|ui| {
                        if ui.button("Rename…").clicked() {
                            menu_rename = true;
                            ui.close();
                        }
                        if ui.button("Split Terminal").clicked() {
                            action = SidebarAction::Split(g_idx);
                            ui.close();
                        }
                        if ui.button("Clear Terminal").clicked() {
                            action = SidebarAction::Clear(g_idx, p_idx);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Kill Terminal").clicked() {
                            action = SidebarAction::Kill(g_idx, p_idx);
                            ui.close();
                        }
                    });
                    if menu_rename || (!compact && resp.double_clicked()) {
                        mgr.renaming = Some((pane_id, label.clone()));
                    } else if resp.middle_clicked() {
                        action = SidebarAction::Kill(g_idx, p_idx);
                    } else if resp.clicked() {
                        action = SidebarAction::Select(g_idx, p_idx);
                    }
                    if compact {
                        resp.on_hover_text(&label);
                    }
                }
            }
        });
    });

    if let Some((g_idx, p_idx, label)) = rename_commit {
        if let Some(target) = mgr.groups.get_mut(g_idx).and_then(|g| g.panes.get_mut(p_idx)) {
            target.custom_label = label;
        }
    }

    action
}

fn paint_term_prompt_icon(painter: &Painter, c: Pos2, s: Stroke) {
    painter.line(vec![c + vec2(-3.5, -2.2), c + vec2(-0.8, 0.0), c + vec2(-3.5, 2.2)], s);
    painter.line_segment([c + vec2(0.5, 2.2), c + vec2(3.8, 2.2)], s);
}
