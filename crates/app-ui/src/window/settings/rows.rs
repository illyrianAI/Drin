//! Individual setting rows, unified modified/hover chrome, and painted controls.

use super::{theme_cards, OptionId, OptionMeta};
use crate::{
    actions::{Action, Actions},
    commands::Command,
    i18n::{self, tr},
    theme,
};
use app_io::Settings;
use egui::{Color32, CornerRadius, DragValue, FontId, Margin, RichText, Stroke, Ui};

/// Optional inline pill badge rendered next to a setting's title.
pub(super) struct RowBadge<'a> {
    pub text: &'a str,
    pub accent: bool,
}

/// Visual metadata for one unified setting row.
pub(super) struct RowMeta<'a> {
    pub title: &'a str,
    pub help: &'a str,
    pub detail: Option<&'a str>,
    pub badge: Option<RowBadge<'a>>,
    pub modified: bool,
}

/// A painted on/off switch (30x16 track and 12px knob, no animation).
pub fn toggle(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let p = theme::palette(ui);
    let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(30.0, 16.0), egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let track = if *on { p.accent } else { p.line_strong() };
    ui.painter().rect_filled(rect, 8.0, track);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.5), 9.5, Stroke::new(1.5, p.accent), egui::StrokeKind::Outside);
    } else if resp.hovered() {
        ui.painter().rect_stroke(rect.expand(1.0), 9.0, Stroke::new(1.0, p.line_strong()), egui::StrokeKind::Outside);
    }
    let x = if *on { rect.right() - 8.0 } else { rect.left() + 8.0 };
    let knob = if *on { p.on_accent() } else { p.fg };
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 6.0, knob);
    let checked = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, checked, ""));
    resp
}

/// Compact ghost button (transparent at rest, `p.row_active()` on hover) for inline Reset / row actions.
pub(super) fn ghost_button(ui: &mut Ui, label: &str) -> egui::Response {
    let p = theme::palette(ui);
    let font = FontId::proportional(11.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, p.dim);
    let size = egui::vec2(galley.size().x + 12.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row_active());
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, p.accent), egui::StrokeKind::Inside);
    }
    let color = if resp.hovered() || resp.has_focus() { p.fg } else { p.dim };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(11.5), color);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Semantic status pill using a tinted `Palette` colour.
pub(super) fn status_pill(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().strong().color(color));
        });
}

fn title_badge(ui: &mut Ui, badge: &RowBadge<'_>) {
    let p = theme::palette(ui);
    let (fill, border, fg) = if badge.accent {
        (p.row_active(), p.accent.gamma_multiply(0.45), p.accent_text)
    } else {
        (p.surface, p.line, p.faint)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(badge.text).size(10.5).color(fg));
        });
}

fn paint_row_chrome(ui: &Ui, bg_idx: egui::layers::ShapeIdx, rect: egui::Rect, modified: bool) {
    let p = theme::palette(ui);
    if ui.rect_contains_pointer(rect) {
        ui.painter().set(bg_idx, egui::Shape::rect_filled(rect, CornerRadius::same(3), p.row));
    }
    if modified {
        let x = if i18n::is_rtl() { rect.right() - 1.0 } else { rect.left() + 1.0 };
        ui.painter().line_segment(
            [egui::pos2(x, rect.top() + 2.0), egui::pos2(x, rect.bottom() - 2.0)],
            Stroke::new(2.0, p.accent),
        );
    }
}

/// Renders one unified setting row with full-row hover fill, 2 px left `p.accent` modified gutter bar,
/// optional inline source badge, and inline `Reset` ghost button (only when modified).
pub(super) fn setting_row(ui: &mut Ui, meta: RowMeta<'_>, on_reset: Option<&mut bool>, control: impl FnOnce(&mut Ui)) {
    setting_row_with_footer(ui, meta, on_reset, control, |_| {});
}

fn setting_row_with_footer(
    ui: &mut Ui,
    meta: RowMeta<'_>,
    on_reset: Option<&mut bool>,
    control: impl FnOnce(&mut Ui),
    footer: impl FnOnce(&mut Ui),
) {
    let p = theme::palette(ui);
    let rtl = i18n::is_rtl();
    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let margin = if rtl {
        Margin { left: 8, right: 10, top: 6, bottom: 6 }
    } else {
        Margin { left: 10, right: 8, top: 6, bottom: 6 }
    };

    let draw_title = |ui: &mut Ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(meta.title).strong().color(p.fg));
            if let Some(badge) = &meta.badge {
                title_badge(ui, badge);
            }
        });
    };
    let draw_detail = |ui: &mut Ui, text: &str| {
        let resp = ui.add(egui::Label::new(RichText::new(text).monospace().small().color(p.dim)).truncate());
        if resp.hovered() {
            resp.on_hover_text(text);
        }
    };

    let inner = egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        let avail = ui.available_width().max(0.0);
        ui.set_width(avail);
        if avail < 440.0 {
            ui.vertical(|ui| {
                ui.set_min_height(40.0);
                draw_title(ui);
                if !meta.help.is_empty() {
                    ui.label(RichText::new(meta.help).small().color(p.dim));
                }
                if let Some(detail) = meta.detail {
                    draw_detail(ui, detail);
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    control(ui);
                    if meta.modified {
                        if let Some(reset_clicked) = on_reset {
                            if ghost_button(ui, &tr("settings.reset", "Reset")).clicked() {
                                *reset_clicked = true;
                            }
                        }
                    }
                });
            });
        } else {
            ui.allocate_ui_with_layout(egui::vec2(avail, 0.0), i18n::horizontal(egui::Align::Center), |ui| {
                ui.set_min_height(40.0);
                let max_text = (avail - 230.0).max(120.0);
                ui.with_layout(egui::Layout::top_down(i18n::leading()), |ui| {
                    ui.set_max_width(max_text);
                    draw_title(ui);
                    if !meta.help.is_empty() {
                        ui.label(RichText::new(meta.help).small().color(p.dim));
                    }
                    if let Some(detail) = meta.detail {
                        draw_detail(ui, detail);
                    }
                });
                ui.with_layout(i18n::opposite_horizontal(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    control(ui);
                    if meta.modified {
                        if let Some(reset_clicked) = on_reset {
                            if ghost_button(ui, &tr("settings.reset", "Reset")).clicked() {
                                *reset_clicked = true;
                            }
                        }
                    }
                });
            });
        }
        footer(ui);
    });
    paint_row_chrome(ui, bg_idx, inner.response.rect, meta.modified);
}

fn stepper_button(ui: &mut Ui, label: &str, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).monospace().size(13.0)).min_size(egui::vec2(24.0, 22.0)),
    )
}

/// Draws the control row for `meta`, mutating `s` directly or emitting an `Action`.
/// Returns `true` when the user clicked the inline Reset button.
pub(super) fn draw_option(
    ui: &mut Ui,
    meta: &OptionMeta,
    s: &mut Settings,
    actions: &mut Actions,
    modified: bool,
    journal_unavailable: bool,
) -> bool {
    let p = theme::palette(ui);
    let title = meta.display_title();
    let help = meta.display_help_for(ui.ctx());
    let mut reset_clicked = false;
    match meta.id {
        OptionId::Theme => {
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let rtl = i18n::is_rtl();
            let margin = if rtl {
                Margin { left: 8, right: 10, top: 6, bottom: 8 }
            } else {
                Margin { left: 10, right: 8, top: 6, bottom: 8 }
            };
            let inner = egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                ui.set_width(ui.available_width().max(0.0));
                ui.with_layout(egui::Layout::top_down(i18n::leading()), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title.as_ref()).strong().color(p.fg));
                        if modified {
                            ui.with_layout(i18n::opposite_horizontal(egui::Align::Center), |ui| {
                                if ghost_button(ui, &tr("settings.reset", "Reset")).clicked() {
                                    reset_clicked = true;
                                }
                            });
                        }
                    });
                    ui.label(RichText::new(help.as_ref()).small().color(p.dim));
                    ui.add_space(6.0);
                    theme_cards::show(ui, s, actions);
                });
            });
            paint_row_chrome(ui, bg_idx, inner.response.rect, modified);
        }
        OptionId::Language => language_row(ui, &title, &help, s, actions, modified, &mut reset_clicked),
        OptionId::UiZoom => {
            use app_io::settings::{DEFAULT_UI_ZOOM, MAX_UI_ZOOM, MIN_UI_ZOOM};
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                ui.with_layout(i18n::horizontal(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if stepper_button(ui, "−", s.ui_zoom > MIN_UI_ZOOM + 0.001).clicked() {
                        s.ui_zoom = (((s.ui_zoom - 0.10) * 100.0).round() / 100.0).clamp(MIN_UI_ZOOM, MAX_UI_ZOOM);
                    }
                    let pct = format!("{}%", (s.ui_zoom * 100.0).round() as i32);
                    if ui
                        .add(
                            egui::Button::new(RichText::new(pct).monospace().size(12.0))
                                .min_size(egui::vec2(52.0, 22.0)),
                        )
                        .on_hover_text(tr("settings.ui_zoom_reset", "Reset to 100%"))
                        .clicked()
                    {
                        s.ui_zoom = DEFAULT_UI_ZOOM;
                    }
                    if stepper_button(ui, "+", s.ui_zoom < MAX_UI_ZOOM - 0.001).clicked() {
                        s.ui_zoom = (((s.ui_zoom + 0.10) * 100.0).round() / 100.0).clamp(MIN_UI_ZOOM, MAX_UI_ZOOM);
                    }
                });
            });
        }
        OptionId::FontSize => {
            let preview_size = s.font_size;
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row_with_footer(
                ui,
                row,
                Some(&mut reset_clicked),
                |ui| {
                    ui.with_layout(i18n::horizontal(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if stepper_button(ui, "−", s.font_size > theme::MIN_FONT + 0.01).clicked() {
                            s.font_size = (s.font_size - 1.0).clamp(theme::MIN_FONT, theme::MAX_FONT);
                        }
                        ui.add(
                            DragValue::new(&mut s.font_size)
                                .range(theme::MIN_FONT..=theme::MAX_FONT)
                                .speed(0.5)
                                .suffix(" px"),
                        );
                        if stepper_button(ui, "+", s.font_size < theme::MAX_FONT - 0.01).clicked() {
                            s.font_size = (s.font_size + 1.0).clamp(theme::MIN_FONT, theme::MAX_FONT);
                        }
                    });
                },
                |ui| {
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width().max(0.0));
                            ui.add(
                                egui::Label::new(
                                    RichText::new("fn main() { println!(\"Drin\"); }")
                                        .font(FontId::monospace(preview_size))
                                        .color(p.fg),
                                )
                                .truncate(),
                            );
                        });
                },
            );
        }
        OptionId::WordWrap
        | OptionId::LineNumbers
        | OptionId::SmartTyping
        | OptionId::SpellCheck
        | OptionId::ShowWhitespace
        | OptionId::TrimTrailingWhitespaceOnSave
        | OptionId::InsertFinalNewline
        | OptionId::FormatOnSave
        | OptionId::Indentation
        | OptionId::TabWidth => {}
        OptionId::StickyScroll => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.sticky_scroll);
            });
        }
        OptionId::CenteredLayout => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.centered_layout);
            });
        }
        OptionId::Rulers => rulers_row(ui, &title, &help, s, modified, &mut reset_clicked),
        OptionId::DefaultViewMode => {
            use app_io::editor_settings::ViewMode;
            let label = |mode: ViewMode| match mode {
                ViewMode::Preview => tr("settings.view_mode.preview", "Preview"),
                ViewMode::Split => tr("settings.view_mode.split", "Split"),
                ViewMode::Edit => tr("settings.view_mode.edit", "Edit"),
            };
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                egui::ComboBox::from_id_salt("settings-default-view-mode")
                    .selected_text(label(s.default_view_mode))
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for mode in [ViewMode::Preview, ViewMode::Split, ViewMode::Edit] {
                            ui.selectable_value(&mut s.default_view_mode, mode, label(mode));
                        }
                    });
            });
        }
        OptionId::ShowSidebar => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_sidebar);
            });
        }
        OptionId::SidebarSide => {
            use app_io::settings::SidebarSide;
            let label = |side: SidebarSide| match side {
                SidebarSide::Left => "Left",
                SidebarSide::Right => "Right",
            };
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                egui::ComboBox::from_id_salt("settings-sidebar-side")
                    .selected_text(label(s.sidebar_side))
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for side in [SidebarSide::Left, SidebarSide::Right] {
                            ui.selectable_value(&mut s.sidebar_side, side, label(side));
                        }
                    });
            });
        }
        OptionId::ShowSecondarySidebar => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_secondary_sidebar);
            });
        }
        OptionId::ShowBottomPanel => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_bottom_panel);
            });
        }
        OptionId::ShowBreadcrumbs => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_breadcrumbs);
            });
        }
        OptionId::ShowActivityBar => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_activity_bar);
            });
        }
        OptionId::ShowStatusBar => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_status_bar);
            });
        }
        OptionId::ShowResourceUsage => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified };
            setting_row(ui, row, Some(&mut reset_clicked), |ui| {
                toggle(ui, &mut s.show_resource_usage);
            });
        }
        OptionId::WorkspaceFolder => {
            let folder = s
                .workspace_root
                .as_ref()
                .map_or_else(|| tr("settings.none", "None").into_owned(), |r| r.display().to_string());
            let row = RowMeta { title: &title, help: &help, detail: Some(&folder), badge: None, modified: false };
            setting_row(ui, row, None, |ui| {
                if ui.button(tr("settings.change", "Change…")).clicked() {
                    actions.push(Action::Run(Command::OpenFolder));
                }
            });
        }
        OptionId::RecentFiles => {
            let n = s.recent_files.len();
            let noun = if n == 1 { tr("settings.file_one", "file") } else { tr("settings.file_many", "files") };
            let count = format!("{n} {noun}");
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified: false };
            setting_row(ui, row, None, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(count).small().color(p.dim));
                    if ui
                        .add_enabled(!s.recent_files.is_empty(), egui::Button::new(tr("settings.clear", "Clear")))
                        .clicked()
                    {
                        s.recent_files.clear();
                    }
                });
            });
        }
        OptionId::DeveloperMode => developer_mode_row(ui, &title, &help, s, actions, modified, &mut reset_clicked),
        OptionId::InstalledExtensions => installed_extensions_row(ui, &title, &help, actions),
        OptionId::Network => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified: false };
            setting_row(ui, row, None, |ui| {
                status_pill(ui, &tr("settings.never_used", "Never used"), p.ok());
            });
        }
        OptionId::RecoveryJournal => {
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified: false };
            setting_row(ui, row, None, |ui| {
                if journal_unavailable {
                    status_pill(ui, &tr("settings.unavailable", "Unavailable"), p.warn());
                } else {
                    status_pill(ui, &tr("settings.on", "On"), p.ok());
                }
            });
        }
        OptionId::SafeMode => {
            let on = crate::panels::activity::safe_mode();
            let (label, color) =
                if on { (tr("settings.on", "On"), p.warn()) } else { (tr("settings.off", "Off"), p.dim) };
            let row = RowMeta { title: &title, help: &help, detail: None, badge: None, modified: false };
            setting_row(ui, row, None, |ui| {
                status_pill(ui, &label, color);
            });
        }
        OptionId::About => about_row(ui, &help, actions),
    }
    reset_clicked
}

fn rulers_row(ui: &mut Ui, title: &str, help: &str, s: &mut Settings, modified: bool, reset_clicked: &mut bool) {
    const PRESETS: &[(&str, &[usize])] = &[("Off", &[]), ("80", &[80]), ("100", &[100]), ("80, 120", &[80, 120])];
    let p = theme::palette(ui);
    let row = RowMeta { title, help, detail: None, badge: None, modified };
    setting_row(ui, row, Some(reset_clicked), |ui| {
        ui.with_layout(i18n::horizontal(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for &(label, cols) in PRESETS {
                let active = s.rulers.as_slice() == cols;
                let (fill, border, fg) =
                    if active { (p.row_active(), p.accent, p.accent_text) } else { (p.surface, p.line, p.dim) };
                let text = if cols.is_empty() {
                    RichText::new(tr("settings.value.off", "Off")).small().color(fg)
                } else {
                    RichText::new(label).monospace().small().color(fg)
                };
                let btn = egui::Button::new(text)
                    .fill(fill)
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(3))
                    .min_size(egui::vec2(28.0, 22.0));
                if ui.add(btn).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    s.rulers = cols.to_vec();
                }
            }
        });
    });
}

fn about_row(ui: &mut Ui, help: &str, actions: &mut Actions) {
    let version = env!("CARGO_PKG_VERSION");
    let title = format!("{} {version}", tr("settings.about_drin", "Drin"));
    let os_arch = format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH);
    let sub = format!("{os_arch} · {} · {help}", tr("settings.mit_license", "MIT licence"));
    let settings_path = app_io::paths::config_dir().ok().map(|d| d.join(Settings::FILE));
    let path_str = settings_path.as_ref().map(|p| p.display().to_string());
    let badge_text = tr("settings.about_cpu_only", "CPU-only · 0 GPU");
    let row = RowMeta {
        title: &title,
        help: &sub,
        detail: path_str.as_deref(),
        badge: Some(RowBadge { text: &badge_text, accent: true }),
        modified: false,
    };
    setting_row(ui, row, None, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(path) = &settings_path {
                if ui.button(tr("settings.open_settings_json", "Open settings.json")).clicked() {
                    actions.push(Action::OpenPath(path.clone()));
                }
            }
            if ui.button(tr("settings.copy_info", "Copy info")).clicked() {
                let info = match &path_str {
                    Some(p) => format!("Drin {version} ({os_arch}, CPU-only · 0 GPU)\nsettings.json: {p}"),
                    None => format!("Drin {version} ({os_arch}, CPU-only · 0 GPU)"),
                };
                ui.ctx().copy_text(info);
            }
        });
    });
}

fn language_row(
    ui: &mut Ui,
    title: &str,
    help: &str,
    s: &Settings,
    actions: &mut Actions,
    modified: bool,
    reset_clicked: &mut bool,
) {
    let system = tr("settings.system_default", "System default");
    let selected = s
        .language
        .as_deref()
        .map_or_else(|| system.clone().into_owned(), |language| i18n::display_name(Some(language)));
    let row = RowMeta { title, help, detail: None, badge: None, modified };
    setting_row(ui, row, Some(reset_clicked), |ui| {
        egui::ComboBox::from_id_salt("settings-language").selected_text(selected).width(190.0).show_ui(ui, |ui| {
            if ui.selectable_label(s.language.is_none(), system).clicked() {
                actions.push(Action::SetLanguage(None));
            }
            for b in i18n::BUILTINS {
                let target = Some(b.code.to_owned());
                let active = s.language == target;
                if ui.selectable_label(active, b.name).clicked() {
                    actions.push(Action::SetLanguage(target));
                }
            }
            #[cfg(feature = "plugins")]
            {
                let ext = crate::ext::locales();
                if !ext.is_empty() {
                    ui.separator();
                }
                for loc in ext.iter() {
                    let active = s.language.as_deref() == Some(loc.key.as_str());
                    let label = format!("{} [{}]", loc.name, loc.extension_name);
                    if ui.selectable_label(active, label).clicked() {
                        actions.push(Action::SetLanguage(Some(loc.key.clone())));
                    }
                }
            }
        });
    });
}

#[cfg(feature = "plugins")]
fn developer_mode_row(
    ui: &mut Ui,
    title: &str,
    help: &str,
    s: &Settings,
    actions: &mut Actions,
    modified: bool,
    reset_clicked: &mut bool,
) {
    let available = crate::ext::runtime().is_some_and(|r| r.developer_mode_available());
    if available {
        let mut on = s.developer_mode;
        let row = RowMeta { title, help, detail: None, badge: None, modified };
        setting_row(ui, row, Some(reset_clicked), |ui| {
            if toggle(ui, &mut on).changed() {
                actions.push(Action::Ext(crate::actions::ExtAction::SetDeveloperMode(on)));
            }
        });
    } else {
        let p = theme::palette(ui);
        let locked_help = tr("settings.dev_locked_help", "Developer mode is not allowed on this computer.");
        let row = RowMeta { title, help: &locked_help, detail: None, badge: None, modified: false };
        setting_row(ui, row, None, |ui| {
            status_pill(ui, &tr("settings.locked", "Locked"), p.dim);
        });
    }
}

#[cfg(not(feature = "plugins"))]
fn developer_mode_row(
    ui: &mut Ui,
    title: &str,
    _help: &str,
    _s: &Settings,
    _actions: &mut Actions,
    _modified: bool,
    _reset_clicked: &mut bool,
) {
    let p = theme::palette(ui);
    let disabled_help = tr("settings.ext_disabled_help", "Extensions are disabled in this build.");
    let row = RowMeta { title, help: &disabled_help, detail: None, badge: None, modified: false };
    setting_row(ui, row, None, |ui| {
        status_pill(ui, &tr("settings.unavailable", "Unavailable"), p.dim);
    });
}

#[cfg(feature = "plugins")]
fn installed_extensions_row(ui: &mut Ui, title: &str, help: &str, actions: &mut Actions) {
    let count = crate::ext::runtime().map_or(0, |r| r.views().len());
    let noun = if count == 1 { tr("settings.ext_one", "extension") } else { tr("settings.ext_many", "extensions") };
    let label = format!("{count} {noun}");
    let row = RowMeta { title, help, detail: None, badge: None, modified: false };
    setting_row(ui, row, None, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).small().color(theme::palette(ui).dim));
            if ui.button(tr("settings.manage", "Manage…")).clicked() {
                actions.push(Action::Run(Command::ShowExtensions));
            }
        });
    });
}

#[cfg(not(feature = "plugins"))]
fn installed_extensions_row(ui: &mut Ui, title: &str, help: &str, _actions: &mut Actions) {
    let row = RowMeta { title, help, detail: None, badge: None, modified: false };
    setting_row(ui, row, None, |ui| {
        let label = format!("0 {}", tr("settings.ext_many", "extensions"));
        ui.label(RichText::new(label).small().color(theme::palette(ui).dim));
    });
}
