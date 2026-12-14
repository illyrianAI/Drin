//! Built-in extension details page (works identically with or without the `plugins` feature).

use crate::{
    actions::{Action, Actions},
    builtins::{BuiltinCategory, BuiltinExt, BuiltinSettingKind},
    i18n::tr,
    theme,
};
use app_io::{
    editor_settings::{EditorScope, ViewMode},
    Settings,
};
use egui::{vec2, CornerRadius, Frame, Margin, RichText, Stroke, Ui};

pub(super) fn show(ui: &mut Ui, b: &BuiltinExt, settings: &Settings, actions: &mut Actions) {
    let p = theme::palette(ui);
    let locked = Settings::is_builtin_locked_disabled(b.id);
    let enabled = settings.is_builtin_enabled(b.id);
    let status_color = if enabled { p.ok() } else { p.dim };
    let status_text = if locked {
        "Built-in · Disabled (Locked)"
    } else if enabled {
        "Built-in · Enabled"
    } else {
        "Built-in · Disabled"
    };
    let has_settings = !b.format_ids.is_empty() || !b.settings.is_empty();

    egui::ScrollArea::vertical().id_salt(("ext-details", b.id)).auto_shrink([false, false]).show(ui, |ui| {
        let full_w = ui.available_width();
        let h_pad: i8 = if full_w < 720.0 { 16 } else { 24 };
        let content_w = (full_w - f32::from(h_pad) * 2.0).clamp(240.0, 1080.0);

        // Anchored full-width hero header band.
        super::hero_band(ui, p, h_pad, |ui| {
            ui.set_width(content_w);
            ui.set_max_width(content_w);
            let wide_header = content_w >= 540.0;
            let header_body = |ui: &mut Ui| {
                ui.horizontal_top(|ui| {
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(52.0, 52.0), egui::Sense::hover());
                    ui.painter().rect_filled(icon_rect, CornerRadius::same(4), p.bg);
                    ui.painter().rect_stroke(
                        icon_rect,
                        CornerRadius::same(4),
                        Stroke::new(1.0, p.line_strong()),
                        egui::StrokeKind::Inside,
                    );
                    super::paint_bold_centered(
                        ui.painter(),
                        icon_rect.center(),
                        b.badge,
                        egui::FontId::monospace(15.0),
                        if enabled { p.accent_text } else { p.fg },
                    );
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            super::bold_label(ui, b.name, 22.0, p.fg);
                            super::status_badge(ui, status_text, status_color, true);
                        });
                        ui.label(RichText::new(b.id).monospace().size(12.0).color(p.dim));
                        ui.label(RichText::new(b.description).size(12.5).color(p.fg));
                    });
                });
            };
            let reset_btn = |ui: &mut Ui, actions: &mut Actions| {
                if has_settings && !locked && crate::panels::modal::plain(ui, "Reset Defaults") {
                    for fid in b.format_ids {
                        actions.push(Action::SetFileTypeViewMode((*fid).to_owned(), None));
                    }
                    for spec in b.settings {
                        let default_val: serde_json::Value = match spec.kind {
                            BuiltinSettingKind::Bool(d) => d.into(),
                            BuiltinSettingKind::Int { default, .. } => default.into(),
                            BuiltinSettingKind::Choice { default, .. } => default.into(),
                            BuiltinSettingKind::Text { default, .. } => default.into(),
                        };
                        actions.push(Action::SetBuiltinSetting(b.id.to_owned(), spec.id.to_owned(), default_val));
                    }
                }
            };
            let toggle_btn = |ui: &mut Ui, actions: &mut Actions| {
                if locked {
                    ui.add_enabled(
                        false,
                        egui::Button::new(RichText::new("Locked").size(13.0).color(p.faint))
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(3)
                            .min_size(vec2(72.0, 28.0)),
                    )
                    .on_disabled_hover_text("Disabled and locked; cannot be enabled by users.");
                    return;
                }
                let clicked = if enabled {
                    crate::panels::modal::plain(ui, &tr("ext_details.disable", "Disable"))
                } else {
                    crate::panels::modal::primary(ui, &tr("ext_details.enable", "Enable"))
                };
                if clicked {
                    actions.push(Action::SetBuiltinEnabled(b.id.to_owned(), !enabled));
                }
            };
            if wide_header {
                ui.horizontal_top(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        // In right_to_left, Reset Defaults goes first so visual LTR order is: Enable | Reset Defaults.
                        reset_btn(ui, actions);
                        toggle_btn(ui, actions);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), header_body);
                    });
                });
            } else {
                header_body(ui);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    toggle_btn(ui, actions);
                    reset_btn(ui, actions);
                });
            }
        });

        Frame::new().inner_margin(Margin::symmetric(h_pad, 18)).show(ui, |ui| {
            ui.set_width(content_w);
            ui.set_max_width(content_w);

            let two_cols = content_w >= 480.0;
            let gap = 20.0;
            let left_w = if two_cols { ((content_w - gap) * 0.54).max(240.0) } else { content_w };
            let right_w = if two_cols { (content_w - gap - left_w).max(200.0) } else { content_w };
            let layout = if two_cols {
                egui::Layout::left_to_right(egui::Align::Min)
            } else {
                egui::Layout::top_down(egui::Align::Min)
            };
            ui.with_layout(layout, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    if has_settings {
                        super::titled_card(ui, &tr("settings.title", "Settings"), left_w, p, |ui| {
                            if locked {
                                ui.label(
                                    RichText::new(
                                        "This built-in extension is disabled and locked. It cannot be enabled or configured.",
                                    )
                                    .size(12.0)
                                    .color(p.dim),
                                );
                                ui.add_space(10.0);
                            }
                            ui.add_enabled_ui(!locked, |ui| {
                                let mut has_prev = false;
                                if !b.format_ids.is_empty() {
                                    let ids: Vec<String> = b.format_ids.iter().map(|s| (*s).to_owned()).collect();
                                    show_view_mode_override(ui, settings, &ids, actions);
                                    has_prev = true;
                                }
                                for spec in b.settings {
                                    if has_prev {
                                        ui.add_space(12.0);
                                        super::paint_divider(ui, p.line);
                                        ui.add_space(12.0);
                                    }
                                    show_builtin_setting(ui, b.id, spec, settings, actions);
                                    has_prev = true;
                                }
                            });
                        });
                        ui.add_space(16.0);
                    }
                    super::titled_card(ui, "Changelog", left_w, p, |ui| {
                        super::changelog_rows(ui, b.changelog, p);
                    });
                });
                if two_cols {
                    ui.add_space(gap);
                } else {
                    ui.add_space(16.0);
                }
                ui.vertical(|ui| {
                    ui.set_width(right_w);
                    ui.set_max_width(right_w);
                    super::titled_card(
                        ui,
                        &tr("ext_details.capability_summary", "Capability & Risk Summary"),
                        right_w,
                        p,
                        |ui| {
                            super::trust_pill(ui, "Zero Permissions · In-process Rust", p.accent, p);
                            ui.add_space(12.0);
                            let cat = match b.category {
                                BuiltinCategory::Format => {
                                    tr("ext_details.builtin_format", "Built-in format & preview")
                                }
                                BuiltinCategory::Tool => tr("ext_details.builtin_tool", "Built-in editor tool"),
                            };
                            super::kv_row(ui, &tr("ext_details.type", "Type"), &cat, 92.0, p);
                            ui.add_space(8.0);
                            super::paint_divider(ui, p.line);
                            ui.add_space(8.0);
                            super::kv_row(ui, "Network", "None", 92.0, p);
                            ui.add_space(8.0);
                            super::paint_divider(ui, p.line);
                            ui.add_space(8.0);
                            super::kv_row(ui, "Filesystem", "Read-only buffer access", 92.0, p);
                            if !b.capability_summary.is_empty() {
                                ui.add_space(10.0);
                                ui.label(RichText::new(b.capability_summary).size(12.0).color(p.dim));
                            }
                        },
                    );
                    ui.add_space(16.0);
                    super::titled_card(ui, &tr("ext_details.contributes", "Contributes"), right_w, p, |ui| {
                        let mut any = false;
                        if !b.format_ids.is_empty() {
                            let exts = b.file_extensions.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
                            let val = format!("{exts} ({})", b.format_ids.join(", "));
                            super::kv_row(ui, &tr("ext_details.formats", "Formats"), &val, 92.0, p);
                            any = true;
                        }
                        if !b.commands.is_empty() {
                            if any {
                                ui.add_space(8.0);
                                super::paint_divider(ui, p.line);
                                ui.add_space(8.0);
                            }
                            let cmd_names: Vec<&str> = b
                                .commands
                                .iter()
                                .map(|cmd| {
                                    crate::commands::ALL
                                        .iter()
                                        .find(|info| info.command == *cmd)
                                        .map_or("Command", |info| info.label)
                                })
                                .collect();
                            super::kv_row(ui, "Commands", &cmd_names.join(", "), 92.0, p);
                            any = true;
                        }
                        if !any {
                            ui.label(
                                RichText::new(tr("ext_details.no_extra_contributions", "No extra contributions."))
                                    .small()
                                    .color(p.faint),
                            );
                        }
                    });
                });
            });
        });
    });
}

pub(super) fn show_view_mode_override(ui: &mut Ui, settings: &Settings, format_ids: &[String], actions: &mut Actions) {
    let Some(primary_fmt) = format_ids.first().map(String::as_str) else { return };
    let p = theme::palette(ui);
    let current = settings.editor_at(EditorScope::FileType, None, Some(primary_fmt)).view_mode;
    let label = |v: Option<ViewMode>| match v {
        None => format!("{} ({})", tr("ext_details.default", "Default"), view_mode_name(settings.default_view_mode)),
        Some(m) => view_mode_name(m).into_owned(),
    };
    let title = tr("ext_details.default_view_mode", "Default view mode");
    let help = tr("ext_details.default_view_mode_help", "Overrides how files handled by this format open by default.");
    super::setting_row(ui, &title, &help, |ui| {
        ui.scope(|ui| {
            let v = ui.visuals_mut();
            v.widgets.inactive.weak_bg_fill = p.bg;
            v.widgets.inactive.bg_fill = p.bg;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.line_strong());
            v.widgets.hovered.weak_bg_fill = p.surface;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
            egui::ComboBox::from_id_salt(("builtin-view-mode", primary_fmt)).selected_text(label(current)).show_ui(
                ui,
                |ui| {
                    for option in [None, Some(ViewMode::Preview), Some(ViewMode::Split), Some(ViewMode::Edit)] {
                        if ui.selectable_label(current == option, label(option)).clicked() && current != option {
                            for fid in format_ids {
                                actions.push(Action::SetFileTypeViewMode(fid.clone(), option));
                            }
                        }
                    }
                },
            );
        });
    });
}

fn view_mode_name(mode: ViewMode) -> std::borrow::Cow<'static, str> {
    match mode {
        ViewMode::Preview => tr("doc_toolbar.mode_preview", "Preview"),
        ViewMode::Split => tr("doc_toolbar.mode_split", "Split"),
        ViewMode::Edit => tr("doc_toolbar.mode_edit", "Edit"),
    }
}

fn show_builtin_setting(
    ui: &mut Ui,
    ext_id: &str,
    spec: &crate::builtins::BuiltinSetting,
    settings: &Settings,
    actions: &mut Actions,
) {
    let p = theme::palette(ui);
    let stored = settings.builtin_setting(ext_id, spec.id);
    super::setting_row(ui, spec.title, spec.help, |ui| match spec.kind {
        BuiltinSettingKind::Bool(default) => {
            let mut on = stored.and_then(|v| v.as_bool()).unwrap_or(default);
            if crate::window::settings::toggle(ui, &mut on).changed() {
                actions.push(Action::SetBuiltinSetting(ext_id.to_owned(), spec.id.to_owned(), on.into()));
            }
        }
        BuiltinSettingKind::Int { default, min, max } => {
            let mut val = stored.and_then(|v| v.as_i64()).unwrap_or(default).clamp(min, max);
            if super::int_stepper(ui, &mut val, min, max, p) {
                actions.push(Action::SetBuiltinSetting(ext_id.to_owned(), spec.id.to_owned(), val.into()));
            }
        }
        BuiltinSettingKind::Choice { default, options } => {
            let current = stored.and_then(|v| v.as_str()).filter(|s| options.contains(s)).unwrap_or(default);
            ui.scope(|ui| {
                let v = ui.visuals_mut();
                v.widgets.inactive.weak_bg_fill = p.bg;
                v.widgets.inactive.bg_fill = p.bg;
                v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.line_strong());
                v.widgets.hovered.weak_bg_fill = p.surface;
                v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
                egui::ComboBox::from_id_salt(("builtin-choice", ext_id, spec.id)).selected_text(current).show_ui(
                    ui,
                    |ui| {
                        for &opt in options {
                            if ui.selectable_label(current == opt, opt).clicked() && current != opt {
                                actions.push(Action::SetBuiltinSetting(
                                    ext_id.to_owned(),
                                    spec.id.to_owned(),
                                    opt.into(),
                                ));
                            }
                        }
                    },
                );
            });
        }
        BuiltinSettingKind::Text { default, hint } => {
            let mut val = stored.and_then(|v| v.as_str()).unwrap_or(default).to_owned();
            let resp =
                ui.add(egui::TextEdit::singleline(&mut val).desired_width(220.0).hint_text(hint).char_limit(256));
            if resp.changed() {
                actions.push(Action::SetBuiltinSetting(ext_id.to_owned(), spec.id.to_owned(), val.into()));
            }
        }
    });
}
