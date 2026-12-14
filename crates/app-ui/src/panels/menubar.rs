use crate::{
    actions::{Action, Actions},
    commands::{self, Command, Menu},
    i18n::{self, tr},
    theme,
};
use app_io::Settings;
use egui::{
    pos2, vec2, Align, Align2, Button, CornerRadius, FontId, PointerButton, Rect, Sense, Stroke, StrokeKind, Ui,
    ViewportCommand,
};
use formats::registry;

pub struct MenuState<'a> {
    pub settings: &'a Settings,
    pub effective_editor: app_io::editor_settings::EditorOverrides,
    pub current_format: &'a str,
    pub current_view_mode: Option<app_io::editor_settings::ViewMode>,
    pub split_editor: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub search_query: &'a str,
    pub workspace_name: Option<&'a str>,
}

const WINDOW_BTN_W: f32 = 38.0;
const WINDOW_CONTROLS_W: f32 = WINDOW_BTN_W * 3.0;
const DESKTOP_BAR_H: f32 = 30.0;
const NAV_BTN_W: f32 = 22.0;
const NAV_GAP: f32 = 2.0;
const NAV_PILL_GAP: f32 = 4.0;
const NAV_STRIP_W: f32 = NAV_BTN_W + NAV_GAP + NAV_BTN_W + NAV_GAP + NAV_PILL_GAP;

/// Computes `(show_nav, leading_pad, search_w)` so Back/Forward arrows and the search pill stay centered without clipping.
fn mid_strip_layout(avail: f32) -> (bool, f32, f32) {
    let show_nav = avail >= 200.0;
    let nav_w = if show_nav { NAV_STRIP_W } else { 0.0 };
    let search_w = (avail - nav_w - 16.0).clamp(120.0, 360.0).min((avail - nav_w).max(0.0));
    let pad = ((avail - (nav_w + search_w)) * 0.5).max(0.0);
    (show_nav, pad, search_w)
}

/// Full-width top bar with leading menus, centered command search, trailing shell toggles,
/// and (on desktop) integrated window drag/maximize + minimize/maximize/close controls.
pub fn show_bar(ui: &mut Ui, state: &MenuState, focus: bool, actions: &mut Actions) {
    let p = theme::palette(ui);
    let desktop = !cfg!(target_os = "android");
    let avail_w = ui.available_width().max(1.0);
    let min_h = if desktop { DESKTOP_BAR_H } else { 24.0 };
    let height = min_h.max(ui.available_height());
    let bar_sense = if desktop { Sense::click_and_drag() } else { Sense::hover() };
    let (full, bar_resp) = ui.allocate_exact_size(vec2(avail_w, height), bar_sense);
    if desktop {
        if bar_resp.double_clicked() {
            let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if bar_resp.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
    let compact = !desktop && avail_w < 520.0;
    let show_toggles = if desktop { avail_w >= WINDOW_CONTROLS_W + 220.0 } else { !compact };
    let (left_w, right_w, scroll_menus) = if compact {
        (avail_w, 0.0, true)
    } else {
        let right = if desktop {
            let desired = if show_toggles { WINDOW_CONTROLS_W + 148.0 } else { WINDOW_CONTROLS_W };
            desired.min(avail_w)
        } else {
            144.0_f32.min((avail_w - 180.0).max(0.0))
        };
        let measured_left = measure_menu_strip_width(ui);
        let max_left = (avail_w - right).max(0.0);
        (measured_left.min(max_left).min(avail_w), right, measured_left > max_left)
    };
    let left_rect = Rect::from_min_max(full.min, pos2((full.left() + left_w).min(full.right()), full.bottom()));
    let right_rect = Rect::from_min_max(pos2((full.right() - right_w).max(left_rect.right()), full.top()), full.max);
    let mid_rect = Rect::from_min_max(pos2(left_rect.right(), full.top()), pos2(right_rect.left(), full.bottom()));

    let mirror = |rect: Rect| {
        if i18n::is_rtl() {
            Rect::from_min_max(
                pos2(full.right() - (rect.right() - full.left()), rect.top()),
                pos2(full.right() - (rect.left() - full.left()), rect.bottom()),
            )
        } else {
            rect
        }
    };
    let (left_rect, mid_rect, right_rect) = (mirror(left_rect), mirror(mid_rect), mirror(right_rect));
    ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
        ui.set_clip_rect(left_rect.intersect(ui.clip_rect()));
        ui.set_min_height(height);
        ui.with_layout(i18n::horizontal(Align::Center), |ui| {
            let (mark, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
            ui.painter().rect_filled(mark, CornerRadius::same(3), p.accent);
            super::brand::paint_d(ui.painter(), mark.center(), 1.0, Stroke::new(1.6, p.on_accent()));
            ui.add_space(4.0);
            if scroll_menus {
                egui::ScrollArea::horizontal()
                    .id_salt("phone-menu")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| show(ui, state, actions));
            } else {
                show(ui, state, actions);
            }
        });
    });
    if mid_rect.width() >= 120.0 {
        ui.scope_builder(egui::UiBuilder::new().max_rect(mid_rect), |ui| {
            ui.set_min_height(height);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = NAV_GAP;
                let avail = ui.available_width();
                let (show_nav, pad, search_w) = mid_strip_layout(avail);
                ui.add_space(pad);
                if show_nav {
                    if bar_icon_nav(
                        ui,
                        vec2(NAV_BTN_W, 22.0),
                        state.can_go_back,
                        |ctx| {
                            crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &tr("menubar.go_back", "Go Back (Alt+Left)"),
                                "Alt+Left",
                                Command::GoBack,
                            )
                            .into()
                        },
                        |g, c, st, _bg| {
                            g.line_segment([c + vec2(-4.5, 0.0), c + vec2(4.5, 0.0)], st);
                            g.line_segment([c + vec2(-4.5, 0.0), c + vec2(-1.0, -3.5)], st);
                            g.line_segment([c + vec2(-4.5, 0.0), c + vec2(-1.0, 3.5)], st);
                        },
                    ) {
                        actions.push(Action::Run(Command::GoBack));
                    }
                    if bar_icon_nav(
                        ui,
                        vec2(NAV_BTN_W, 22.0),
                        state.can_go_forward,
                        |ctx| {
                            crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &tr("menubar.go_forward", "Go Forward (Alt+Right)"),
                                "Alt+Right",
                                Command::GoForward,
                            )
                            .into()
                        },
                        |g, c, st, _bg| {
                            g.line_segment([c + vec2(-4.5, 0.0), c + vec2(4.5, 0.0)], st);
                            g.line_segment([c + vec2(4.5, 0.0), c + vec2(1.0, -3.5)], st);
                            g.line_segment([c + vec2(4.5, 0.0), c + vec2(1.0, 3.5)], st);
                        },
                    ) {
                        actions.push(Action::Run(Command::GoForward));
                    }
                    ui.add_space(NAV_PILL_GAP);
                }
                let (srect, sresp) = ui.allocate_exact_size(vec2(search_w, 22.0), Sense::click());
                let fill = if sresp.hovered() { p.row } else { p.bg };
                ui.painter().rect_filled(srect, CornerRadius::same(3), fill);
                ui.painter().rect_stroke(
                    srect,
                    CornerRadius::same(3),
                    Stroke::new(1.0, p.line_strong()),
                    StrokeKind::Inside,
                );
                let rtl = i18n::is_rtl();
                let (leading, inward, align) = if rtl {
                    (srect.right(), -1.0, Align2::RIGHT_CENTER)
                } else {
                    (srect.left(), 1.0, Align2::LEFT_CENTER)
                };
                let sc = pos2(leading + inward * 12.0, srect.center().y);
                let ss = Stroke::new(1.2, p.faint);
                ui.painter().circle_stroke(sc + vec2(-1.0, -1.0), 3.5, ss);
                ui.painter().line_segment([sc + vec2(1.5, 1.5), sc + vec2(4.2, 4.2)], ss);
                let chip_info = (search_w >= 170.0).then(|| palette_shortcut_label(ui.ctx())).flatten().map(|sc| {
                    let galley = ui.painter().layout_no_wrap(sc.to_string(), FontId::monospace(9.5), p.dim);
                    let chip_w = (galley.size().x + 10.0).max(38.0);
                    let chip_x = if rtl { srect.left() + 6.0 } else { srect.right() - chip_w - 6.0 };
                    (galley, chip_w, chip_x)
                });
                let (clip_left, clip_right) = if rtl {
                    let left = chip_info.as_ref().map_or(srect.left() + 8.0, |(_, w, x)| x + w + 6.0);
                    (left, srect.right() - 24.0)
                } else {
                    let right = chip_info.as_ref().map_or(srect.right() - 8.0, |(_, _, x)| x - 6.0);
                    (srect.left() + 24.0, right)
                };
                let text_clip =
                    Rect::from_min_max(pos2(clip_left, srect.top()), pos2(clip_right.max(clip_left), srect.bottom()));
                let truncate_36 = |s: &str| {
                    if s.chars().count() > 36 {
                        format!("{}…", s.chars().take(36).collect::<String>())
                    } else {
                        s.to_owned()
                    }
                };
                let (search_text, search_color) = if state.search_query.trim().is_empty() {
                    if let Some(ws) = state.workspace_name.map(str::trim).filter(|s| !s.is_empty()) {
                        (truncate_36(ws), p.dim)
                    } else {
                        (tr("menubar.search_commands", "Search commands").into_owned(), p.faint)
                    }
                } else {
                    (truncate_36(state.search_query.trim()), p.fg)
                };
                ui.painter_at(text_clip).text(
                    pos2(leading + inward * 24.0, srect.center().y),
                    align,
                    search_text,
                    FontId::proportional(11.5),
                    search_color,
                );
                if let Some((galley, chip_w, chip_x)) = chip_info {
                    let chip = Rect::from_min_size(pos2(chip_x, srect.center().y - 8.0), vec2(chip_w, 16.0));
                    ui.painter().rect_filled(chip, CornerRadius::same(3), p.surface);
                    ui.painter().rect_stroke(chip, CornerRadius::same(3), Stroke::new(1.0, p.line), StrokeKind::Inside);
                    ui.painter().galley(
                        pos2(chip.center().x - galley.size().x * 0.5, chip.center().y - galley.size().y * 0.5),
                        galley,
                        p.dim,
                    );
                }
                let clicked = sresp
                    .on_hover_ui(|ui| {
                        ui.label(crate::keybindings::replace_shortcut_hint(
                            ui.ctx(),
                            &tr("menubar.command_palette_tip", "Command Palette (Ctrl+P)"),
                            "Ctrl+P",
                            Command::Palette,
                        ));
                    })
                    .clicked();
                if clicked {
                    actions.push(Action::Run(Command::Palette));
                }
            });
        });
    }
    if right_rect.width() >= 24.0 {
        ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
            ui.set_min_height(height);
            ui.with_layout(i18n::opposite_horizontal(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if desktop {
                    show_window_controls(ui, height, actions);
                }
                if show_toggles {
                    if desktop {
                        ui.add_space(6.0);
                        let (sep, _) = ui.allocate_exact_size(vec2(1.0, (height - 14.0).max(10.0)), Sense::hover());
                        ui.painter().line_segment(
                            [pos2(sep.center().x, sep.top()), pos2(sep.center().x, sep.bottom())],
                            Stroke::new(1.0, p.line),
                        );
                        ui.add_space(6.0);
                    }
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if bar_icon(
                        ui,
                        false,
                        |_| tr("menubar.switch_theme", "Switch light / dark"),
                        |g, c, st, bg| {
                            if state.settings.dark_mode {
                                g.circle_stroke(c, 2.8, st);
                                for k in 0..8 {
                                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                                    g.line_segment(
                                        [
                                            c + vec2(4.6 * a.cos(), 4.6 * a.sin()),
                                            c + vec2(6.4 * a.cos(), 6.4 * a.sin()),
                                        ],
                                        st,
                                    );
                                }
                            } else {
                                g.circle_filled(c, 5.0, st.color);
                                g.circle_filled(c + vec2(2.2, -1.6), 4.2, bg);
                            }
                        },
                    ) {
                        actions.push(Action::Run(Command::ToggleTheme));
                    }
                    if bar_icon(
                        ui,
                        focus,
                        |ctx| {
                            crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &tr("menubar.focus_mode", "Focus mode (F11)"),
                                "F11",
                                Command::ToggleFocus,
                            )
                            .into()
                        },
                        |g, c, st, _bg| {
                            // Four expand-corners fullscreen/focus icon.
                            g.line(vec![c + vec2(-5.5, -2.0), c + vec2(-5.5, -4.5), c + vec2(-2.5, -4.5)], st);
                            g.line(vec![c + vec2(2.5, -4.5), c + vec2(5.5, -4.5), c + vec2(5.5, -2.0)], st);
                            g.line(vec![c + vec2(-5.5, 2.0), c + vec2(-5.5, 4.5), c + vec2(-2.5, 4.5)], st);
                            g.line(vec![c + vec2(2.5, 4.5), c + vec2(5.5, 4.5), c + vec2(5.5, 2.0)], st);
                        },
                    ) {
                        actions.push(Action::Run(Command::ToggleFocus));
                    }
                    if bar_icon(
                        ui,
                        state.settings.show_secondary_sidebar,
                        |ctx| {
                            crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &tr("menubar.toggle_secondary_sidebar", "Toggle secondary side bar (Ctrl+Alt+B)"),
                                "Ctrl+Alt+B",
                                Command::ToggleSecondarySidebar,
                            )
                            .into()
                        },
                        |g, c, st, _bg| {
                            g.rect_stroke(Rect::from_center_size(c, vec2(12.0, 10.0)), 1.0, st, StrokeKind::Inside);
                            g.line_segment([c + vec2(2.0, -5.0), c + vec2(2.0, 5.0)], st);
                        },
                    ) {
                        actions.push(Action::Run(Command::ToggleSecondarySidebar));
                    }
                    if bar_icon(
                        ui,
                        state.settings.show_bottom_panel,
                        |ctx| {
                            crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &tr("menubar.toggle_bottom_panel", "Toggle panel (Ctrl+Alt+J)"),
                                "Ctrl+Alt+J",
                                Command::ToggleBottomPanel,
                            )
                            .into()
                        },
                        |g, c, st, _bg| {
                            g.rect_stroke(Rect::from_center_size(c, vec2(12.0, 10.0)), 1.0, st, StrokeKind::Inside);
                            g.line_segment([c + vec2(-6.0, 1.5), c + vec2(6.0, 1.5)], st);
                        },
                    ) {
                        actions.push(Action::Run(Command::ToggleBottomPanel));
                    }
                    if bar_icon(
                        ui,
                        state.settings.show_sidebar,
                        |ctx| {
                            crate::keybindings::replace_shortcut_hint(
                                ctx,
                                &tr("menubar.toggle_sidebar", "Toggle sidebar (Ctrl+B)"),
                                "Ctrl+B",
                                Command::ToggleSidebar,
                            )
                            .into()
                        },
                        |g, c, st, _bg| {
                            g.rect_stroke(Rect::from_center_size(c, vec2(12.0, 10.0)), 1.0, st, StrokeKind::Inside);
                            g.line_segment([c + vec2(-2.0, -5.0), c + vec2(-2.0, 5.0)], st);
                        },
                    ) {
                        actions.push(Action::Run(Command::ToggleSidebar));
                    }
                }
            });
        });
    }
}

fn show_window_controls(ui: &mut Ui, height: f32, actions: &mut Actions) {
    // `opposite_horizontal` lays out from the trailing edge inward, so Close sits at the corner.
    if window_control_button(ui, height, true, tr("menubar.window_close", "Close"), |g, c, st| {
        let d = 4.2;
        g.line_segment([c + vec2(-d, -d), c + vec2(d, d)], st);
        g.line_segment([c + vec2(-d, d), c + vec2(d, -d)], st);
    }) {
        actions.push(Action::Run(Command::CloseWindow));
    }
    let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
    let max_tip =
        if maximized { tr("menubar.window_restore", "Restore") } else { tr("menubar.window_maximize", "Maximize") };
    if window_control_button(ui, height, false, max_tip, |g, c, st| {
        if maximized {
            let front = Rect::from_center_size(c + vec2(-1.0, 1.0), vec2(7.5, 7.5));
            g.rect_stroke(front, 0.0, st, StrokeKind::Inside);
            let back = front.translate(vec2(2.0, -2.0));
            g.line_segment([pos2(back.left(), back.top()), pos2(back.right(), back.top())], st);
            g.line_segment([pos2(back.right(), back.top()), pos2(back.right(), back.bottom())], st);
        } else {
            g.rect_stroke(Rect::from_center_size(c, vec2(9.0, 9.0)), 0.0, st, StrokeKind::Inside);
        }
    }) {
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }
    if window_control_button(ui, height, false, tr("menubar.window_minimize", "Minimize"), |g, c, st| {
        g.line_segment([c + vec2(-4.5, 0.5), c + vec2(4.5, 0.5)], st);
    }) {
        ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

fn window_control_button(
    ui: &mut Ui,
    height: f32,
    danger: bool,
    tip: std::borrow::Cow<'static, str>,
    draw: impl FnOnce(&egui::Painter, egui::Pos2, Stroke),
) -> bool {
    let p = theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(WINDOW_BTN_W, height), Sense::click());
    if resp.hovered() || resp.is_pointer_button_down_on() {
        let fill = if danger { p.danger() } else { p.row };
        ui.painter().rect_filled(rect, 0.0, fill);
    }
    let color = if danger && (resp.hovered() || resp.is_pointer_button_down_on()) {
        p.bg
    } else if resp.hovered() {
        p.fg
    } else {
        p.dim
    };
    draw(ui.painter(), rect.center(), Stroke::new(1.15, color));
    resp.on_hover_text(tip.as_ref()).clicked()
}

fn measure_menu_strip_width(ui: &Ui) -> f32 {
    let font =
        ui.style().text_styles.get(&egui::TextStyle::Button).cloned().unwrap_or_else(|| FontId::proportional(13.0));
    let spacing = ui.spacing().item_spacing.x;
    let key = (i18n::generation(), font.size.to_bits(), spacing.to_bits(), theme::font_atlas_key(ui));
    let cache_id = egui::Id::unique("drin-menubar-strip-width");
    if let Some((cached_key, cached_w)) = ui.ctx().data(|d| d.get_temp::<((u64, u32, u32, u64), f32)>(cache_id)) {
        if cached_key == key {
            return cached_w;
        }
    }
    let labels_w: f32 = ui.fonts_mut(|f| {
        Menu::ALL
            .iter()
            .map(|&menu| {
                let text = i18n::menu_label(menu);
                f.layout_no_wrap(text.into_owned(), font.clone(), egui::Color32::WHITE).size().x + 16.0 + spacing
            })
            .sum()
    });
    // 20px brand icon + 4px gap + menu buttons + slight slack so menus never clip on wide windows.
    let width = (28.0 + labels_w + 12.0).ceil();
    ui.ctx().data_mut(|d| d.insert_temp(cache_id, (key, width)));
    width
}

fn palette_shortcut_label(ctx: &egui::Context) -> Option<std::sync::Arc<str>> {
    use std::sync::{Arc, Weak};
    type Cache = (Option<Weak<crate::keybindings::Table>>, Option<Arc<str>>);
    let id = egui::Id::unique("drin-menubar-palette-shortcut");
    let table = crate::keybindings::table(ctx);
    let hit = ctx.data(|d| {
        d.get_temp::<Cache>(id).and_then(|(cached_table, label)| {
            let same = match (&table, cached_table) {
                (Some(cur), Some(weak)) => weak.upgrade().is_some_and(|w| Arc::ptr_eq(&w, cur)),
                (None, None) => true,
                _ => false,
            };
            same.then_some(label)
        })
    });
    if let Some(label) = hit {
        return label;
    }
    let label = crate::keybindings::command_label(ctx, Command::Palette).map(Arc::<str>::from);
    let entry: Cache = (table.as_ref().map(Arc::downgrade), label.clone());
    ctx.data_mut(|d| d.insert_temp(id, entry));
    label
}

fn bar_icon(
    ui: &mut Ui,
    on: bool,
    tip: impl FnOnce(&egui::Context) -> std::borrow::Cow<'static, str>,
    draw: impl FnOnce(&egui::Painter, egui::Pos2, Stroke, egui::Color32),
) -> bool {
    bar_icon_sized(ui, vec2(24.0, 22.0), on, tip, draw)
}

fn bar_icon_nav(
    ui: &mut Ui,
    size: egui::Vec2,
    enabled: bool,
    tip: impl FnOnce(&egui::Context) -> std::borrow::Cow<'static, str>,
    draw: impl FnOnce(&egui::Painter, egui::Pos2, Stroke, egui::Color32),
) -> bool {
    let p = theme::palette(ui);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let bg = if enabled && resp.hovered() { p.row } else { p.chrome() };
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, bg);
    }
    let color = if !enabled {
        p.faint
    } else if resp.hovered() {
        p.fg
    } else {
        p.dim
    };
    draw(ui.painter(), rect.center(), Stroke::new(1.3, color), bg);
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.on_hover_ui(|ui| {
        ui.label(tip(ui.ctx()).as_ref());
    })
    .clicked()
        && enabled
}

fn bar_icon_sized(
    ui: &mut Ui,
    size: egui::Vec2,
    on: bool,
    tip: impl FnOnce(&egui::Context) -> std::borrow::Cow<'static, str>,
    draw: impl FnOnce(&egui::Painter, egui::Pos2, Stroke, egui::Color32),
) -> bool {
    let p = theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if on {
        p.row_active()
    } else if resp.hovered() {
        p.row
    } else {
        p.chrome()
    };
    if on || resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, bg);
    }
    let color = if on || resp.hovered() { p.fg } else { p.dim };
    draw(ui.painter(), rect.center(), Stroke::new(1.3, color), bg);
    resp.on_hover_ui(|ui| {
        ui.label(tip(ui.ctx()).as_ref());
    })
    .clicked()
}

fn is_checked(command: Command, state: &MenuState) -> Option<bool> {
    let s = state.settings;
    match command {
        Command::ToggleSidebar => Some(s.show_sidebar),
        Command::ToggleSecondarySidebar => Some(s.show_secondary_sidebar),
        Command::ToggleBottomPanel => Some(s.show_bottom_panel),
        Command::ToggleBreadcrumbs => Some(s.show_breadcrumbs),
        Command::ToggleActivityBar => Some(s.show_activity_bar),
        Command::ToggleStatusBar => Some(s.show_status_bar),
        Command::TogglePreview => state.current_view_mode.map(|m| m != app_io::editor_settings::ViewMode::Edit),
        Command::ToggleSplitEditor => Some(state.split_editor),
        Command::ToggleWrap => Some(s.word_wrap),
        Command::ToggleLineNumbers => Some(s.line_numbers),
        Command::ToggleWhitespace => Some(s.show_whitespace),
        Command::ToggleTheme => Some(s.dark_mode),
        Command::ToggleSpellCheck => Some(s.spell_check),
        Command::ToggleSmartTyping => Some(s.smart_typing),
        _ => None,
    }
}

fn menu_group(command: Command) -> u8 {
    use Command as C;
    match command {
        // File
        C::NewTab | C::NewWindow => 0,
        C::Open | C::OpenFolder | C::OpenReadOnly => 1,
        C::Save | C::SaveAs | C::SaveAll | C::ReloadFile => 2,
        C::CompareDisk
        | C::CompareTab
        | C::ExportHtml
        | C::ExportPdf
        | C::ExportDocx
        | C::ExportMarkdown
        | C::ConvertToMarkdownTab => 3,
        C::Settings => 4,
        C::CloseTab | C::CloseFolder | C::CloseWindow | C::Quit => 5,
        // Edit
        C::Undo | C::Redo | C::ClearUndo => 0,
        C::Cut | C::Copy | C::Paste => 1,
        C::Find | C::Replace | C::FindNext | C::FindPrev | C::FindInFiles => 2,
        C::ToggleComment | C::Indent | C::Unindent => 3,
        C::FormatDoc | C::MinifyDoc | C::SortJsonKeys => 4,
        C::ToggleSmartTyping | C::InsertSnippet | C::Complete | C::SpellSuggest | C::ToggleSpellCheck => 5,
        C::GitStageFile | C::GitUnstageFile => 6,
        // Selection
        C::SelectAll | C::SelectNextOccurrence => 0,
        C::DuplicateLine
        | C::MoveLineUp
        | C::MoveLineDown
        | C::DeleteLine
        | C::InsertLineBelow
        | C::InsertLineAbove
        | C::JoinLines => 1,
        // View
        C::Palette => 0,
        C::ShowExplorer
        | C::ShowOutline
        | C::ShowProblems
        | C::GitShowChanges
        | C::ShowExtensions
        | C::ShowExtensionLog => 1,
        C::InstallExtension | C::LoadDevExtension | C::ReloadDevExtensions => 2,
        C::ToggleFocus
        | C::ToggleSidebar
        | C::ToggleSecondarySidebar
        | C::ToggleBottomPanel
        | C::ToggleSidebarSide
        | C::ToggleBreadcrumbs
        | C::ToggleActivityBar
        | C::ToggleStatusBar
        | C::ResetWorkbenchLayout
        | C::ToggleSplitEditor
        | C::TogglePreview => 3,
        C::ToggleWrap | C::ToggleLineNumbers | C::ToggleWhitespace | C::ToggleTheme | C::ToggleCenteredLayout => 4,
        C::ToggleFold | C::FoldAll | C::UnfoldAll => 4,
        C::ExpandSelection | C::ShrinkSelection => 0,
        C::ZoomIn | C::ZoomOut | C::ZoomReset => 5,
        C::TogglePinTab | C::MoveTabLeft | C::MoveTabRight => 6,
        C::GitRefresh | C::GitBlameLine => 7,
        C::ToggleTerminal
        | C::NewTerminal
        | C::SplitTerminal
        | C::KillTerminal
        | C::ClearTerminal
        | C::NextTerminal
        | C::PrevTerminal
        | C::FocusTerminal
        | C::ToggleBottomPanelMaximize
        | C::ToggleAgent
        | C::AgentNewThread => 8,
        C::AgentInlineEdit
        | C::AgentSummarize
        | C::AgentRewriteSelection
        | C::AgentExplainSelection
        | C::AgentDraft => 7,
        // Go
        C::QuickOpen | C::GoToSymbol | C::GoBack | C::GoForward | C::GotoLine | C::GotoBracket => 0,
        C::NextTab | C::PrevTab | C::ReopenClosedTab => 1,
        C::ToggleBookmark | C::NextBookmark | C::PrevBookmark => 2,
        C::GitNextHunk | C::GitPrevHunk => 3,
        C::Extension(_) | C::Snippet(_) => 9,
    }
}

fn menu_label(label: &str, has_checkbox: bool) -> &str {
    let label = if has_checkbox { label.strip_prefix("Toggle ").unwrap_or(label) } else { label };
    label.strip_prefix("Extensions: ").unwrap_or(label)
}

fn native_shortcut_hint(command: Command) -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        match command {
            Command::Cut => Some("⌘X"),
            Command::Copy => Some("⌘C"),
            Command::Paste => Some("⌘V"),
            Command::SelectAll => Some("⌘A"),
            _ => None,
        }
    } else {
        match command {
            Command::Cut => Some("Ctrl+X"),
            Command::Copy => Some("Ctrl+C"),
            Command::Paste => Some("Ctrl+V"),
            Command::SelectAll => Some("Ctrl+A"),
            _ => None,
        }
    }
}

pub fn show(ui: &mut Ui, state: &MenuState, actions: &mut Actions) {
    let p = theme::palette(ui);
    egui::MenuBar::new().ui(ui, |ui| {
        ui.spacing_mut().button_padding = egui::vec2(8.0, 2.0);
        let max_menu_h = (ui.ctx().content_rect().height() - 60.0).max(160.0);
        let btn_font =
            ui.style().text_styles.get(&egui::TextStyle::Button).cloned().unwrap_or_else(|| FontId::proportional(13.0));
        for menu in Menu::ALL {
            ui.menu_button(i18n::menu_label(menu), |ui| {
                egui::ScrollArea::vertical().max_height(max_menu_h).show(ui, |ui| {
                    let mut items: Vec<_> = commands::in_menu(menu)
                        .filter(|info| {
                            info.command != Command::ToggleTheme
                                && crate::builtins::command_enabled(info.command, state.settings)
                        })
                        .collect();
                    items.sort_by_key(|info| menu_group(info.command));
                    let has_checks = items.iter().any(|info| is_checked(info.command, state).is_some());
                    let mut prev_group = None;
                    for info in items {
                        let group = menu_group(info.command);
                        if let Some(prev) = prev_group {
                            if prev != group {
                                if menu == Menu::File && prev == 1 {
                                    recent_menu(ui, state.settings, actions);
                                }
                                if menu == Menu::File && prev == 4 {
                                    theme_menu(ui, state.settings, actions);
                                }
                                ui.separator();
                            }
                        }
                        prev_group = Some(group);
                        let enabled = !matches!(info.command, Command::LoadDevExtension | Command::ReloadDevExtensions)
                            || state.settings.developer_mode;
                        let checked = is_checked(info.command, state);
                        let translated = i18n::command_label(info.command, info.label);
                        let label = if i18n::is_english() {
                            menu_label(translated.as_ref(), checked.is_some()).to_owned()
                        } else {
                            translated.into_owned()
                        };
                        let mut button = if has_checks {
                            let mut job = egui::text::LayoutJob::default();
                            let color = if enabled { p.fg } else { p.faint };
                            job.append(
                                &label,
                                16.0,
                                egui::TextFormat { font_id: btn_font.clone(), color, ..Default::default() },
                            );
                            Button::new(job)
                        } else {
                            Button::new(label)
                        };
                        let shortcut = crate::keybindings::label(ui.ctx(), info.command, info.shortcut)
                            .or_else(|| native_shortcut_hint(info.command).map(str::to_owned));
                        if let Some(shortcut) = shortcut {
                            button = button.shortcut_text(shortcut);
                        }
                        let mut result = ui.add_enabled(enabled, button);
                        if checked == Some(true) {
                            let cx =
                                if i18n::is_rtl() { result.rect.right() - 12.0 } else { result.rect.left() + 12.0 };
                            let c = pos2(cx, result.rect.center().y);
                            let s = Stroke::new(1.5, p.accent_text);
                            ui.painter().line_segment([c + vec2(-3.5, 0.0), c + vec2(-1.0, 2.5)], s);
                            ui.painter().line_segment([c + vec2(-1.0, 2.5), c + vec2(3.5, -2.5)], s);
                        }
                        let effective = match info.command {
                            Command::ToggleWrap => state.effective_editor.word_wrap,
                            Command::ToggleLineNumbers => state.effective_editor.line_numbers,
                            Command::ToggleWhitespace => state.effective_editor.show_whitespace,
                            Command::ToggleSmartTyping => state.effective_editor.smart_typing,
                            Command::ToggleSpellCheck => state.effective_editor.spell_check,
                            _ => None,
                        };
                        if effective.is_some() && effective != checked {
                            result = result.on_hover_text(tr(
                                "settings.menu_override",
                                "This document uses an override. This command changes the user setting.",
                            ));
                        }
                        if result.clicked() {
                            actions.push(Action::Run(info.command));
                            ui.close();
                        }
                    }
                    extension_commands(ui, menu, actions);
                    if menu == Menu::Edit {
                        language_menu(ui, state.current_format, actions);
                    }
                });
            });
        }
    });
}

/// Commands extensions placed in `menu`, after a separator.
fn extension_commands(ui: &mut Ui, menu: Menu, actions: &mut Actions) {
    let table = crate::ext::table();
    let mut items = table.iter().filter(|c| c.menu == Some(menu)).peekable();
    if items.peek().is_some() {
        ui.separator();
    }
    for c in items {
        let mut button = Button::new(&c.label);
        if let Some(label) = crate::keybindings::label(ui.ctx(), Command::Extension(c.handle), c.shortcut) {
            button = button.shortcut_text(label);
        }
        if ui.add(button).clicked() {
            actions.push(Action::Run(Command::Extension(c.handle)));
            ui.close();
        }
    }
}

/// Built-in themes and every extension theme; the current one is checked.
fn theme_menu(ui: &mut Ui, settings: &Settings, actions: &mut Actions) {
    ui.menu_button(tr("menubar.theme", "Theme"), |ui| {
        let themes = crate::ext::themes();
        let custom = settings.theme.as_deref().filter(|k| themes.iter().any(|t| t.key == *k));
        for (label, dark) in
            [(tr("menubar.theme_dark", "Drin Dark"), true), (tr("menubar.theme_light", "Drin Light"), false)]
        {
            if ui.selectable_label(custom.is_none() && settings.dark_mode == dark, label).clicked() {
                actions.push(Action::SetTheme(None, dark));
                ui.close();
            }
        }
        if !themes.is_empty() {
            ui.separator();
        }
        for t in themes.iter() {
            let on = custom == Some(t.key.as_str()) && settings.dark_mode == t.dark;
            if ui.selectable_label(on, format!("{} [{}]", t.name, t.extension_name)).clicked() {
                actions.push(Action::SetTheme(Some(t.key.clone()), t.dark));
                ui.close();
            }
        }
    });
}

fn recent_menu(ui: &mut Ui, settings: &Settings, actions: &mut Actions) {
    ui.add_enabled_ui(!settings.recent_files.is_empty(), |ui| {
        ui.menu_button(tr("menubar.open_recent", "Open Recent"), |ui| {
            let tip_hint = tr("menubar.open_new_window_hint", "Right-click: open in new window");
            for path in &settings.recent_files {
                let display = app_io::files::display_path(path);
                let name = path.file_name().map_or_else(|| display.clone(), |n| n.to_string_lossy().into_owned());
                let resp = ui.button(name).on_hover_text(format!("{display}\n{tip_hint}"));
                if resp.clicked() {
                    actions.push(Action::OpenPath(path.clone()));
                    ui.close();
                } else if resp.secondary_clicked() {
                    actions.push(Action::OpenPathInNewWindow(path.clone()));
                    ui.close();
                }
            }
        });
    });
}

fn language_menu(ui: &mut Ui, current: &str, actions: &mut Actions) {
    ui.separator();
    ui.menu_button(tr("menubar.language", "Language"), |ui| {
        for format in registry::all() {
            if ui.selectable_label(format.id() == current, format.name()).clicked() {
                actions.push(Action::SetFormat(format.id().to_owned()));
                ui.close();
            }
        }
    });
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, Pos2, RawInput, ViewportId};

    fn click_at(ctx: &egui::Context, width: f32, pos: Pos2, settings: &Settings) -> (Actions, Vec<ViewportCommand>) {
        let mut actions = Actions::new();
        let mut cmds = Vec::new();
        let state = MenuState {
            settings,
            effective_editor: app_io::editor_settings::EditorOverrides::default(),
            current_format: "plain",
            current_view_mode: None,
            split_editor: false,
            can_go_back: true,
            can_go_forward: true,
            search_query: "",
            workspace_name: None,
        };
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0));
        for events in [
            vec![Event::PointerMoved(pos)],
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        ] {
            let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                egui::Panel::top("menubar")
                    .frame(egui::Frame::new().inner_margin(egui::Margin { left: 8, right: 0, top: 0, bottom: 0 }))
                    .show(ui, |ui| show_bar(ui, &state, false, &mut actions));
            });
            out.textures_delta.clear();
            if let Some(vp) = out.viewport_output.get(&ViewportId::ROOT) {
                cmds.extend(vp.commands.iter().cloned());
            }
        }
        (actions, cmds)
    }

    #[test]
    fn desktop_window_controls_trigger_close_maximize_and_minimize() {
        let settings = Settings::default();
        let w = 1100.0;
        // Close button occupies [w - 38, w], Maximize [w - 76, w - 38], Minimize [w - 114, w - 76].
        let ctx = egui::Context::default();
        let (actions, _) = click_at(&ctx, w, pos2(w - 19.0, 15.0), &settings);
        assert!(matches!(actions.as_slice(), [Action::Run(Command::CloseWindow)]));

        let ctx = egui::Context::default();
        let (_, cmds) = click_at(&ctx, w, pos2(w - 57.0, 15.0), &settings);
        assert!(cmds.iter().any(|c| matches!(c, ViewportCommand::Maximized(true))), "cmds={cmds:?}");

        let ctx = egui::Context::default();
        let (_, cmds) = click_at(&ctx, w, pos2(w - 95.0, 15.0), &settings);
        assert!(cmds.iter().any(|c| matches!(c, ViewportCommand::Minimized(true))), "cmds={cmds:?}");

        // Narrow window (MIN_SIZE width = 320): Close button still works at trailing edge.
        let ctx = egui::Context::default();
        let (actions, _) = click_at(&ctx, 320.0, pos2(320.0 - 19.0, 15.0), &settings);
        assert!(matches!(actions.as_slice(), [Action::Run(Command::CloseWindow)]));
    }

    #[test]
    fn title_bar_nav_buttons_emit_go_back_and_go_forward() {
        let settings = Settings::default();
        let w = 1100.0;
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, 600.0));
        let mut mid_left = 0.0_f32;
        let mut mid_w = 0.0_f32;
        let probe_ctx = egui::Context::default();
        let mut out = probe_ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::Panel::top("menubar")
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 8, right: 0, top: 0, bottom: 0 }))
                .show(ui, |ui| {
                    let avail_w = ui.available_width().max(1.0);
                    let right_w = (WINDOW_CONTROLS_W + 148.0).min(avail_w);
                    let left_w = measure_menu_strip_width(ui).min((avail_w - right_w).max(0.0)).min(avail_w);
                    mid_left = ui.max_rect().left() + left_w;
                    mid_w = (avail_w - left_w - right_w).max(0.0);
                });
        });
        out.textures_delta.clear();
        let (show_nav, pad, search_w) = mid_strip_layout(mid_w);
        assert!(show_nav, "expected nav buttons at mid_w={mid_w}");
        assert!(NAV_STRIP_W + search_w <= mid_w, "nav strip + search pill must fit inside mid_rect");

        let back_x = mid_left + pad + NAV_BTN_W * 0.5;
        let fwd_x = mid_left + pad + NAV_BTN_W + NAV_GAP + NAV_BTN_W * 0.5;

        let ctx = egui::Context::default();
        let (actions, _) = click_at(&ctx, w, pos2(back_x, DESKTOP_BAR_H * 0.5), &settings);
        assert!(
            matches!(actions.as_slice(), [Action::Run(Command::GoBack)]),
            "expected GoBack at x={back_x}, got {actions:?}"
        );

        let ctx = egui::Context::default();
        let (actions, _) = click_at(&ctx, w, pos2(fwd_x, DESKTOP_BAR_H * 0.5), &settings);
        assert!(
            matches!(actions.as_slice(), [Action::Run(Command::GoForward)]),
            "expected GoForward at x={fwd_x}, got {actions:?}"
        );

        // Narrow mid_rect (< 200px) omits nav arrows and keeps the search pill within bounds.
        let (narrow_nav, narrow_pad, narrow_search) = mid_strip_layout(160.0);
        assert!(!narrow_nav);
        assert!(narrow_pad >= 0.0 && narrow_search <= 160.0);
    }
}
