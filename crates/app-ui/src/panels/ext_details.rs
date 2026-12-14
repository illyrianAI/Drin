//! Extension details page: rendered in the central panel as a real non-document tab.
//! Displays header, trust badge, capability/risk summary, permissions, contributions, extension settings,
//! session metrics, actions (Disable/Enable, Roll back, two-step Uninstall, Show/Hide log), and recent logs.

#![cfg_attr(not(feature = "plugins"), allow(dead_code))]

mod builtin;

use super::extensions::ExtPanelState;
#[cfg(feature = "plugins")]
use crate::actions::{Action, ExtAction};
use crate::{actions::Actions, i18n::tr, theme};
#[cfg(feature = "plugins")]
use egui::vec2;
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};

/// Draws the Extension details page for `ext_id` (built-in or `.dpx`).
pub fn show_page(
    ui: &mut Ui,
    ext_id: &str,
    state: &mut ExtPanelState,
    settings: &app_io::Settings,
    log_open_for: Option<&str>,
    actions: &mut Actions,
) {
    if let Some(b) = crate::builtins::by_id(ext_id) {
        builtin::show(ui, b, settings, actions);
        return;
    }
    #[cfg(feature = "plugins")]
    show_runtime_page(ui, ext_id, state, settings, log_open_for, actions);
    #[cfg(not(feature = "plugins"))]
    {
        let _ = (state, log_open_for);
        ui.label(tr("ext_details.no_third_party", "This build of Drin does not include third-party extensions."));
    }
}

#[cfg(feature = "plugins")]
fn show_runtime_page(
    ui: &mut Ui,
    ext_id: &str,
    state: &mut ExtPanelState,
    settings: &app_io::Settings,
    log_open_for: Option<&str>,
    actions: &mut Actions,
) {
    let Some(runtime) = crate::ext::runtime() else {
        ui.label(tr("ext_details.unavailable", "Extensions are not available."));
        return;
    };
    let Some(ref view) = runtime.view(ext_id) else {
        ui.label(
            RichText::new(tr("ext_details.not_installed", "This extension is no longer installed."))
                .color(theme::palette(ui).dim),
        );
        return;
    };
    let p = theme::palette(ui);
    let err = p.danger();
    let (status_color, status_text) = super::extensions::status_line(view, p.dim, err, p.ok());

    egui::ScrollArea::vertical().id_salt(("ext-details", ext_id)).auto_shrink([false, false]).show(ui, |ui| {
        let full_w = ui.available_width();
        let h_pad: i8 = if full_w < 720.0 { 16 } else { 24 };
        let content_w = (full_w - f32::from(h_pad) * 2.0).clamp(240.0, 1080.0);

        // Anchored full-width hero header band.
        hero_band(ui, p, h_pad, |ui| {
            ui.set_width(content_w);
            ui.set_max_width(content_w);
            let wide_header = content_w >= 540.0;
            let header_body = |ui: &mut Ui, actions: &mut Actions| {
                ui.horizontal_top(|ui| {
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(48.0, 48.0), egui::Sense::hover());
                    ui.painter().rect_filled(icon_rect, CornerRadius::same(3), p.bg);
                    ui.painter().rect_stroke(
                        icon_rect,
                        CornerRadius::same(3),
                        Stroke::new(1.0, p.line_strong()),
                        egui::StrokeKind::Inside,
                    );
                    let c = icon_rect.center();
                    let s = Stroke::new(1.5, p.accent);
                    ui.painter().rect_stroke(
                        egui::Rect::from_center_size(c, vec2(18.0, 18.0)),
                        2.0,
                        s,
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().circle_filled(c, 2.8, p.accent);
                    ui.add_space(10.0);

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal_wrapped(|ui| {
                            bold_label(ui, &view.name, 22.0, p.fg);
                            ui.label(RichText::new(&view.version).monospace().size(12.0).color(p.dim));
                            status_badge(ui, &status_text, status_color, false);
                        });
                        ui.label(RichText::new(&view.id).monospace().small().color(p.faint));
                        if !view.description.is_empty() {
                            ui.label(RichText::new(&view.description).color(p.dim));
                        }
                        if let Some((signer, color)) = signer_label(view, p) {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(signer).small().color(color));
                                if view.signer.is_some()
                                    && matches!(view.origin, extensions::Origin::Installed | extensions::Origin::System)
                                {
                                    if !view.trusted {
                                        if ui.small_button(tr("ext_details.trust_key", "Trust publisher key")).clicked()
                                        {
                                            actions.push(Action::Ext(ExtAction::TrustKey(view.id.clone())));
                                        }
                                    } else if view.policy_trusted {
                                        ui.label(
                                            RichText::new(tr("ext_details.managed_by_policy", "(managed by policy)"))
                                                .small()
                                                .color(p.faint),
                                        );
                                    } else if ui
                                        .small_button(tr("ext_details.revoke_key", "Revoke key trust"))
                                        .clicked()
                                    {
                                        actions.push(Action::Ext(ExtAction::RevokeKey(view.id.clone())));
                                    }
                                }
                            });
                        }
                    });
                });
            };
            if wide_header {
                ui.horizontal_top(|ui| {
                    ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::TOP), |ui| {
                        action_buttons_rtl(ui, state, view, log_open_for == Some(view.id.as_str()), actions);
                        ui.with_layout(crate::i18n::horizontal(egui::Align::TOP), |ui| header_body(ui, actions));
                    });
                });
            } else {
                header_body(ui, actions);
                ui.add_space(10.0);
                action_buttons(ui, state, view, log_open_for == Some(view.id.as_str()), actions);
            }
            if let Some(failure) = view.status.as_ref().and_then(|s| s.failure.as_ref()) {
                ui.add_space(8.0);
                Frame::new()
                    .fill(err.gamma_multiply(0.10))
                    .stroke(Stroke::new(1.0, err.gamma_multiply(0.35)))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                err,
                                format!(
                                    "{}: {failure}",
                                    tr("ext_details.disabled_session", "Disabled for this session")
                                ),
                            );
                            if super::modal::plain(ui, &tr("ext_details.reenable", "Re-enable")) {
                                actions.push(Action::Ext(ExtAction::Reenable(view.id.clone())));
                            }
                        });
                    });
            }
        });

        Frame::new().inner_margin(Margin::symmetric(h_pad, 14)).show(ui, |ui| {
            ui.set_width(content_w);
            ui.set_max_width(content_w);

            let tail = runtime.log_tail(&view.id, 6);
            let has_settings = !view.settings.is_empty() || !view.format_ids.is_empty();

            // Balanced 54/46 two-column body (Settings + Session + Log + Changelog on left, Permissions + Contributes on right).
            let two_cols = content_w >= 480.0;
            let gap = 20.0;
            let left_w = if two_cols { ((content_w - gap) * 0.54).max(240.0) } else { content_w };
            let right_w = if two_cols { (content_w - gap - left_w).max(200.0) } else { content_w };
            let layout = if two_cols {
                crate::i18n::horizontal(egui::Align::Min)
            } else {
                egui::Layout::top_down(egui::Align::Min)
            };
            ui.with_layout(layout, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    if has_settings {
                        titled_card(ui, &tr("settings.title", "Settings"), left_w, p, |ui| {
                            let has_fmt = !view.format_ids.is_empty();
                            if has_fmt {
                                builtin::show_view_mode_override(ui, settings, &view.format_ids, actions);
                            }
                            super::extensions::show_ext_settings(ui, state, view, actions, !has_fmt);
                        });
                        ui.add_space(16.0);
                    }
                    if let Some(status) = view.status.as_ref().filter(|_| !view.data_only) {
                        titled_card(ui, &tr("ext_details.this_session", "This session"), left_w, p, |ui| {
                            let inner_w = ui.available_width();
                            let cols = if inner_w < 320.0 { 2 } else { 4 };
                            let tile_w = ((inner_w - 6.0 * (cols - 1) as f32) / cols as f32).max(56.0);
                            let last_ms = status
                                .last
                                .as_ref()
                                .map_or_else(|| "—".to_owned(), |l| format!("{:.1}", l.elapsed.as_secs_f64() * 1000.0));
                            let tiles = [
                                (status.calls.to_string(), tr("ext_details.calls", "calls")),
                                (status.loads.to_string(), tr("ext_details.loads", "loads")),
                                (
                                    format!("{:.1}", status.peak_memory as f64 / 1_048_576.0),
                                    tr("ext_details.peak_mib", "peak MiB"),
                                ),
                                (last_ms, tr("ext_details.last_ms", "last ms")),
                            ];
                            let total_rows = tiles.len().div_ceil(cols);
                            for (row_idx, chunk) in tiles.chunks(cols).enumerate() {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for (val, label) in chunk {
                                        Frame::new()
                                            .fill(p.surface)
                                            .stroke(Stroke::new(1.0, p.line))
                                            .corner_radius(CornerRadius::same(3))
                                            .inner_margin(Margin::symmetric(8, 6))
                                            .show(ui, |ui| {
                                                ui.vertical(|ui| {
                                                    ui.set_width((tile_w - 18.0).max(36.0));
                                                    ui.label(
                                                        RichText::new(val).monospace().size(13.0).strong().color(p.fg),
                                                    );
                                                    ui.label(RichText::new(label.as_ref()).small().color(p.dim));
                                                });
                                            });
                                    }
                                });
                                if row_idx + 1 < total_rows {
                                    ui.add_space(6.0);
                                }
                            }
                            if let Some(last) = &status.last {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{}: {}",
                                        tr("ext_details.last_call_fuel", "Last call fuel"),
                                        last.fuel
                                    ))
                                    .monospace()
                                    .small()
                                    .color(p.faint),
                                );
                            }
                        });
                        ui.add_space(16.0);
                    }
                    if !tail.is_empty() {
                        titled_card(ui, &tr("ext_details.log_newest_last", "Log · newest last"), left_w, p, |ui| {
                            for line in &tail {
                                let (tag, color) = match line.kind {
                                    extensions::log::LineKind::Log(plugin_host::LogLevel::Error) => {
                                        ("error", p.danger())
                                    }
                                    extensions::log::LineKind::Log(plugin_host::LogLevel::Warn) => ("warn ", p.warn()),
                                    extensions::log::LineKind::Log(l) => (l.label(), p.fg),
                                    extensions::log::LineKind::Call => ("call ", p.dim),
                                    extensions::log::LineKind::Host => ("host ", p.accent_text),
                                };
                                ui.label(
                                    RichText::new(format!("{tag} {}", line.text)).monospace().size(12.0).color(color),
                                );
                            }
                        });
                        ui.add_space(16.0);
                    }
                    let mut entries: Vec<(String, String)> = Vec::new();
                    let current_summary = if !view.description.is_empty() {
                        view.description.clone()
                    } else {
                        match view.origin {
                            extensions::Origin::Builtin => "Built-in release.".to_owned(),
                            extensions::Origin::Development => "Loaded from development package.".to_owned(),
                            extensions::Origin::System => "System-managed package.".to_owned(),
                            extensions::Origin::Installed => "Installed package release.".to_owned(),
                        }
                    };
                    entries.push((view.version.clone(), current_summary));
                    if let Some(prev) = &view.previous_version {
                        entries.push((prev.clone(), "Previous installed version (available for rollback).".to_owned()));
                    }
                    let borrowed: Vec<(&str, &str)> = entries.iter().map(|(v, s)| (v.as_str(), s.as_str())).collect();
                    titled_card(ui, "Changelog", left_w, p, |ui| {
                        changelog_rows(ui, &borrowed, p);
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
                    titled_card(ui, &tr("ext_details.permissions", "Permissions"), right_w, p, |ui| {
                        let permissions = if view.permissions.is_empty() {
                            tr("ext_details.none", "none").into_owned()
                        } else {
                            view.permissions.join(", ")
                        };
                        let trust_color =
                            if view.permissions.iter().any(|perm| perm == "internet") { p.warn() } else { p.accent };
                        ui.horizontal(|ui| {
                            trust_pill(
                                ui,
                                &format!("{}: {permissions}", tr("ext_details.permissions", "Permissions")),
                                trust_color,
                                p,
                            );
                            if view.permissions.iter().any(|perm| perm == "storage") {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Clear storage").small().color(p.dim))
                                                .frame(false),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        actions.push(Action::Ext(ExtAction::ClearStorage(view.id.clone())));
                                    }
                                });
                            }
                        });
                        ui.add_space(8.0);
                        for line in capability_summary(view) {
                            ui.label(RichText::new(line).small().color(p.dim));
                            ui.add_space(2.0);
                        }
                        if view.internet.is_some() {
                            ui.add_space(6.0);
                            paint_divider(ui, p.line);
                            ui.add_space(6.0);
                            internet_permissions(ui, view, actions);
                        }
                    });
                    ui.add_space(10.0);
                    titled_card(ui, &tr("ext_details.contributes", "Contributes"), right_w, p, |ui| {
                        let mut any = false;
                        let cmd_table = crate::ext::table();
                        for c in &view.commands {
                            if any {
                                ui.add_space(3.0);
                                paint_divider(ui, p.line);
                                ui.add_space(3.0);
                            }
                            let handle = view
                                .enabled
                                .then(|| {
                                    cmd_table
                                        .iter()
                                        .find(|e| {
                                            e.extension == view.id
                                                && (e.label == *c || e.label.starts_with(&format!("{c} [")))
                                        })
                                        .map(|e| e.handle)
                                })
                                .flatten();
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("{}: {c}", tr("ext_details.command", "Command")))
                                        .size(12.0)
                                        .color(p.fg),
                                );
                                if let Some(h) = handle {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(RichText::new("Run").small().color(p.accent_text))
                                                    .frame(false),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            actions.push(Action::Run(crate::commands::Command::Extension(h)));
                                        }
                                    });
                                }
                            });
                            any = true;
                        }
                        for f in &view.formats {
                            if any {
                                ui.add_space(3.0);
                                paint_divider(ui, p.line);
                                ui.add_space(3.0);
                            }
                            ui.label(
                                RichText::new(format!("{}: {f}", tr("ext_details.format", "Format")))
                                    .size(12.0)
                                    .color(p.fg),
                            );
                            any = true;
                        }
                        for line in &view.declarative {
                            if any {
                                ui.add_space(6.0);
                                paint_divider(ui, p.line);
                                ui.add_space(6.0);
                            }
                            ui.label(RichText::new(line).size(12.5).color(p.fg));
                            any = true;
                        }
                        if !any {
                            ui.label(
                                RichText::new(tr("ext_details.no_contributions", "No contributions declared."))
                                    .small()
                                    .color(p.faint),
                            );
                        }
                        for problem in crate::ext::keymap()
                            .iter()
                            .filter(|k| k.extension_name == view.name)
                            .filter_map(|k| k.problem.as_ref())
                        {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                format!("{}: {problem}", tr("ext_details.shortcut_ignored", "Shortcut ignored")),
                            );
                        }
                        for note in &view.notes {
                            ui.colored_label(ui.visuals().warn_fg_color, note);
                        }
                    });
                });
            });
        });
    });
}

#[cfg(feature = "plugins")]
fn action_buttons_rtl(
    ui: &mut Ui,
    state: &mut ExtPanelState,
    view: &extensions::ExtensionView,
    log_showing: bool,
    actions: &mut Actions,
) {
    use extensions::Origin;
    let id = view.id.clone();
    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
    // In right_to_left layout, rightmost item comes first so visual LTR order is: Enable/Disable, Show/Hide log, Roll back, Uninstall.
    if view.origin == Origin::Installed {
        if state.confirm_uninstall.as_deref() == Some(id.as_str()) {
            if super::modal::plain(ui, &tr("ext_details.keep", "Keep")) {
                state.confirm_uninstall = None;
            }
            if super::modal::destructive(ui, &tr("ext_details.really_uninstall", "Really uninstall")) {
                state.confirm_uninstall = None;
                actions.push(Action::Ext(ExtAction::Uninstall(id.clone())));
            }
        } else if super::modal::destructive(ui, &tr("ext_details.uninstall", "Uninstall")) {
            state.confirm_uninstall = Some(id.clone());
        }
        if let Some(previous) = &view.previous_version {
            if super::modal::plain(ui, &format!("{} {previous}", tr("ext_details.rollback_to", "Roll back to"))) {
                actions.push(Action::Ext(ExtAction::Rollback(id.clone())));
            }
        }
    }
    if view.origin != Origin::Builtin {
        let log_label =
            if log_showing { tr("ext_details.hide_log", "Hide log") } else { tr("ext_details.show_log", "Show log") };
        if super::modal::plain(ui, log_label.as_ref()) {
            let next = if log_showing { None } else { Some(id.clone()) };
            actions.push(Action::ToggleExtLog(next));
        }
    }
    if matches!(view.origin, Origin::Installed | Origin::Builtin) {
        let clicked = if view.enabled {
            super::modal::plain(ui, &tr("ext_details.disable", "Disable"))
        } else {
            super::modal::primary(ui, &tr("ext_details.enable", "Enable"))
        };
        if clicked {
            actions.push(Action::Ext(ExtAction::SetEnabled(id, !view.enabled)));
        }
    }
}

#[cfg(feature = "plugins")]
fn action_buttons(
    ui: &mut Ui,
    state: &mut ExtPanelState,
    view: &extensions::ExtensionView,
    log_showing: bool,
    actions: &mut Actions,
) {
    use extensions::Origin;
    let id = view.id.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        if matches!(view.origin, Origin::Installed | Origin::Builtin) {
            let clicked = if view.enabled {
                super::modal::plain(ui, &tr("ext_details.disable", "Disable"))
            } else {
                super::modal::primary(ui, &tr("ext_details.enable", "Enable"))
            };
            if clicked {
                actions.push(Action::Ext(ExtAction::SetEnabled(id.clone(), !view.enabled)));
            }
        }
        if view.origin != Origin::Builtin {
            let log_label = if log_showing {
                tr("ext_details.hide_log", "Hide log")
            } else {
                tr("ext_details.show_log", "Show log")
            };
            if super::modal::plain(ui, log_label.as_ref()) {
                let next = if log_showing { None } else { Some(id.clone()) };
                actions.push(Action::ToggleExtLog(next));
            }
        }
        if view.origin == Origin::Installed {
            if let Some(previous) = &view.previous_version {
                if super::modal::plain(ui, &format!("{} {previous}", tr("ext_details.rollback_to", "Roll back to"))) {
                    actions.push(Action::Ext(ExtAction::Rollback(id.clone())));
                }
            }
            if state.confirm_uninstall.as_deref() == Some(id.as_str()) {
                if super::modal::destructive(ui, &tr("ext_details.really_uninstall", "Really uninstall")) {
                    state.confirm_uninstall = None;
                    actions.push(Action::Ext(ExtAction::Uninstall(id.clone())));
                }
                if super::modal::plain(ui, &tr("ext_details.keep", "Keep")) {
                    state.confirm_uninstall = None;
                }
            } else if super::modal::destructive(ui, &tr("ext_details.uninstall", "Uninstall")) {
                state.confirm_uninstall = Some(id);
            }
        }
    });
}

#[cfg(feature = "plugins")]
fn capability_summary(view: &extensions::ExtensionView) -> Vec<std::borrow::Cow<'static, str>> {
    if view.origin == extensions::Origin::Builtin {
        return vec![tr(
            "ext_details.cap_git",
            "Built-in native Git integration; runs inside a Linux bubblewrap sandbox.",
        )];
    }
    let mut lines = Vec::new();
    if view.data_only {
        lines.push(tr(
            "ext_details.cap_data_only",
            "Data-only pack: contains no executable WASM code (themes, grammars, locales, or shortcuts only).",
        ));
    } else if !view.permissions.iter().any(|p| p == "internet") {
        lines.push(tr(
            "ext_details.cap_wasm_offline",
            "Sandboxed WASM: cannot access the network, spawn processes, or read arbitrary files.",
        ));
    } else {
        lines
            .push(tr("ext_details.cap_wasm_online", "Sandboxed WASM: cannot spawn processes or read arbitrary files."));
    }
    if view.permissions.iter().any(|p| p == "document:read") {
        lines.push(tr("ext_details.cap_read", "Read document: reads the open document or selection when invoked."));
    }
    if view.permissions.iter().any(|p| p == "document:replace") {
        lines.push(tr(
            "ext_details.cap_edit",
            "Edit document: can replace text in the open document (as one undo step).",
        ));
    }
    if view.permissions.iter().any(|p| p == "storage") {
        lines
            .push(tr("ext_details.cap_storage", "Storage: reads and writes this extension's private key-value store."));
    }
    if view.permissions.iter().any(|p| p == "internet") {
        lines.push(tr(
            "ext_details.cap_internet",
            "Internet: may request user-approved remote hosts pinned to this version.",
        ));
    }
    lines
}

/// True-weight faux-bold proportional label (0.55 px horizontal double-stroke over bundled Inter-Regular).
pub(crate) fn bold_label(ui: &mut Ui, text: &str, size: f32, color: egui::Color32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), egui::FontId::proportional(size), color);
    let desired = galley.size() + egui::vec2(0.6, 0.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::empty());
    ui.painter().galley(rect.min, galley.clone(), color);
    ui.painter().galley(rect.min + egui::vec2(0.55, 0.0), galley, color);
    resp
}

/// Single-line truncated true-weight faux-bold label.
#[allow(dead_code)]
pub(crate) fn bold_label_truncated(
    ui: &mut Ui,
    text: &str,
    size: f32,
    color: egui::Color32,
    max_w: f32,
) -> egui::Response {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(egui::FontId::proportional(size), color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_w.max(12.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let desired = galley.size() + egui::vec2(0.6, 0.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::empty());
    ui.painter().galley(rect.min, galley.clone(), color);
    ui.painter().galley(rect.min + egui::vec2(0.55, 0.0), galley, color);
    resp
}

/// Paints crisp bold centered text (e.g. monospace icon badges `{ }`, `MD`, `CSV`).
pub(crate) fn paint_bold_centered(
    painter: &egui::Painter,
    center: egui::Pos2,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
) {
    painter.text(center, egui::Align2::CENTER_CENTER, text, font.clone(), color);
    painter.text(center + egui::vec2(0.5, 0.0), egui::Align2::CENTER_CENTER, text, font, color);
}

/// Paints a crisp 12x12 vector shield outline with an inner checkmark.
pub(crate) fn paint_shield_check(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let cx = rect.center().x;
    let l = rect.left() + 1.5;
    let r = rect.right() - 1.5;
    let t = rect.top() + 1.0;
    let mid = rect.top() + rect.height() * 0.52;
    let b = rect.bottom() - 1.0;
    let stroke = Stroke::new(1.2, color);
    painter.add(egui::Shape::closed_line(
        vec![
            egui::pos2(cx, t),
            egui::pos2(r, t + 2.2),
            egui::pos2(r, mid),
            egui::pos2(cx, b),
            egui::pos2(l, mid),
            egui::pos2(l, t + 2.2),
        ],
        stroke,
    ));
    let cy = rect.center().y + 0.5;
    painter.line_segment([egui::pos2(cx - 2.3, cy), egui::pos2(cx - 0.6, cy + 1.8)], stroke);
    painter.line_segment([egui::pos2(cx - 0.6, cy + 1.8), egui::pos2(cx + 2.5, cy - 1.8)], stroke);
}

/// Full-width 1 px horizontal hairline divider.
pub(crate) fn paint_divider(ui: &mut Ui, color: egui::Color32) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 1.0), egui::Sense::hover());
    ui.painter().line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0, color));
}

pub(super) fn hero_band(ui: &mut Ui, p: theme::Palette, h_pad: i8, body: impl FnOnce(&mut Ui)) {
    let resp = Frame::new()
        .fill(p.surface)
        .inner_margin(Margin::symmetric(h_pad, 14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        })
        .response;
    let r = resp.rect;
    ui.painter().line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, p.line));
}

pub(super) fn status_badge(ui: &mut Ui, label: &str, color: egui::Color32, shield: bool) {
    Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.28)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if shield {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), egui::Sense::hover());
                    paint_shield_check(ui.painter(), r, color);
                } else {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.0, color);
                }
                ui.label(RichText::new(label).size(11.0).color(color));
            });
        });
}

/// Wrapped true-weight faux-bold label for banners/cards where text may span multiple lines.
pub(crate) fn bold_label_wrapped(ui: &mut Ui, text: &str, size: f32, color: egui::Color32) -> egui::Response {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(egui::FontId::proportional(size), color),
    );
    job.wrap.max_width = ui.available_width().max(40.0);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let desired = galley.size() + egui::vec2(0.6, 0.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::hover());
    ui.painter().galley(rect.min, galley.clone(), color);
    ui.painter().galley(rect.min + egui::vec2(0.55, 0.0), galley, color);
    resp
}

pub(super) fn trust_pill(ui: &mut Ui, label: &str, color: egui::Color32, p: theme::Palette) {
    Frame::new()
        .fill(color.gamma_multiply(0.13))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                let (r, _) = ui.allocate_exact_size(egui::vec2(13.0, 15.0), egui::Sense::hover());
                paint_shield_check(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), egui::vec2(13.0, 13.0)),
                    color,
                );
                let text_color = if color == p.warn() || color == p.danger() { color } else { p.fg };
                bold_label_wrapped(ui, label, 12.5, text_color);
            });
        });
}

/// Variant 1 card: uppercase bold title inside the top of the card above a 1 px divider.
pub(super) fn titled_card(ui: &mut Ui, title: &str, width: f32, p: theme::Palette, body: impl FnOnce(&mut Ui)) {
    let inner_w = (width - 34.0).max(140.0);
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(16, 13))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(inner_w);
                ui.set_width(inner_w);
                bold_label(ui, &title.to_uppercase(), 12.0, p.fg);
                ui.add_space(8.0);
                paint_divider(ui, p.line);
                ui.add_space(10.0);
                body(ui);
            });
        });
}

/// Structured 2-column key-value table row (`bold key` on left, value on right).
pub(super) fn kv_row(ui: &mut Ui, key: &str, value: &str, key_w: f32, p: theme::Palette) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(key_w, 0.0), crate::i18n::horizontal(egui::Align::Min), |ui| {
            ui.set_min_width(key_w);
            bold_label(ui, key, 12.5, p.fg);
        });
        ui.vertical(|ui| {
            ui.label(RichText::new(value).size(12.5).color(p.fg));
        });
    });
}

/// Renders versioned changelog rows (`v0.1.0` badge + release summary) separated by 1 px dividers.
pub(super) fn changelog_rows(ui: &mut Ui, entries: &[(&str, &str)], p: theme::Palette) {
    for (idx, (version, summary)) in entries.iter().enumerate() {
        if idx > 0 {
            ui.add_space(8.0);
            paint_divider(ui, p.line);
            ui.add_space(8.0);
        }
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(66.0, 0.0), crate::i18n::horizontal(egui::Align::Min), |ui| {
                ui.set_min_width(66.0);
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(Margin::symmetric(6, 1))
                    .show(ui, |ui| {
                        ui.label(RichText::new(format!("v{version}")).monospace().size(11.0).color(p.accent_text));
                    });
            });
            ui.vertical(|ui| {
                ui.label(RichText::new(*summary).size(12.0).color(p.fg));
            });
        });
    }
}

/// Renders one setting row with bold title + muted help on the left and its control right-aligned.
pub(crate) fn setting_row(ui: &mut Ui, title: &str, help: &str, control: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui);
    let avail = ui.available_width();
    if avail < 320.0 {
        ui.vertical(|ui| {
            bold_label(ui, title, 13.0, p.fg);
            if !help.is_empty() {
                ui.add_space(2.0);
                ui.label(RichText::new(help).size(12.0).color(p.dim));
            }
            ui.add_space(8.0);
            ui.horizontal(control);
        });
    } else {
        ui.allocate_ui_with_layout(egui::vec2(avail, 0.0), crate::i18n::horizontal(egui::Align::Center), |ui| {
            let max_text = (avail - 185.0).max(120.0);
            ui.vertical(|ui| {
                ui.set_max_width(max_text);
                bold_label(ui, title, 13.0, p.fg);
                if !help.is_empty() {
                    ui.add_space(2.0);
                    ui.label(RichText::new(help).size(12.0).color(p.dim));
                }
            });
            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), control);
        });
    }
}

/// Crisp segmented white numeric stepper `[ - | N | + ]` with 1 px vertical hairlines.
pub(crate) fn int_stepper(ui: &mut Ui, val: &mut i64, min: i64, max: i64, p: theme::Palette) -> bool {
    let mut changed = false;
    ui.allocate_ui(egui::vec2(94.0, 28.0), |ui| {
        Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0, p.line_strong()))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.with_layout(crate::i18n::horizontal(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let dec = ui
                        .add_enabled(
                            *val > min,
                            egui::Button::new(RichText::new("-").monospace().size(13.0).color(p.fg))
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(egui::vec2(28.0, 26.0)),
                        )
                        .clicked();
                    if dec {
                        *val = (*val - 1).clamp(min, max);
                        changed = true;
                    }
                    let (d1, _) = ui.allocate_exact_size(egui::vec2(1.0, 20.0), egui::Sense::hover());
                    ui.painter().line_segment([d1.center_top(), d1.center_bottom()], Stroke::new(1.0, p.line));
                    ui.scope(|ui| {
                        let v = ui.visuals_mut();
                        v.widgets.inactive.weak_bg_fill = p.bg;
                        v.widgets.inactive.bg_fill = p.bg;
                        v.widgets.inactive.bg_stroke = Stroke::NONE;
                        v.widgets.hovered.weak_bg_fill = p.surface;
                        v.widgets.hovered.bg_stroke = Stroke::NONE;
                        let resp = ui.add_sized(egui::vec2(34.0, 26.0), egui::DragValue::new(val).range(min..=max));
                        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                            changed = true;
                        }
                    });
                    let (d2, _) = ui.allocate_exact_size(egui::vec2(1.0, 20.0), egui::Sense::hover());
                    ui.painter().line_segment([d2.center_top(), d2.center_bottom()], Stroke::new(1.0, p.line));
                    let inc = ui
                        .add_enabled(
                            *val < max,
                            egui::Button::new(RichText::new("+").monospace().size(13.0).color(p.fg))
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(egui::vec2(28.0, 26.0)),
                        )
                        .clicked();
                    if inc {
                        *val = (*val + 1).clamp(min, max);
                        changed = true;
                    }
                });
            });
    });
    changed
}

#[cfg(feature = "plugins")]
fn internet_permissions(ui: &mut Ui, view: &extensions::ExtensionView, actions: &mut Actions) {
    let Some(internet) = &view.internet else { return };
    if view.origin == extensions::Origin::Builtin && !internet.grant.decided() {
        ui.label(tr("scm.internet_first_open", "Choose internet access the first time you open Source Control."));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(if !internet.available {
            tr("ext_details.internet_unavailable", "Internet unavailable")
        } else if internet.grant.allowed() {
            tr("ext_details.internet_enabled", "Internet enabled")
        } else {
            tr("ext_details.internet_denied", "Internet denied")
        });
        if internet.grant.allowed() {
            if ui.small_button(tr("ext_details.revoke_internet", "Revoke internet access")).clicked() {
                actions.push(Action::Ext(ExtAction::RevokeInternet(view.id.clone(), None)));
            }
        } else if internet.available
            && ui.small_button(tr("ext_details.allow_internet", "Allow internet access")).clicked()
        {
            actions.push(Action::Ext(ExtAction::AllowInternet(view.id.clone(), internet.pin.clone())));
        }
    });
    for destination in internet.grant.destinations() {
        ui.horizontal_wrapped(|ui| {
            ui.monospace(destination.to_string());
            if ui.small_button(tr("ext_details.revoke", "Revoke")).clicked() {
                actions.push(Action::Ext(ExtAction::RevokeInternet(view.id.clone(), Some(destination.clone()))));
            }
        });
    }
}

#[cfg(feature = "plugins")]
fn signer_label(view: &extensions::ExtensionView, p: theme::Palette) -> Option<(String, egui::Color32)> {
    if !matches!(view.origin, extensions::Origin::Installed | extensions::Origin::System) {
        return None;
    }
    Some(match &view.signer {
        Some(fp) if view.trusted => {
            (format!("{} ({fp})", tr("ext_details.signed_trusted", "Signed by a trusted publisher")), p.dim)
        }
        Some(fp) => (format!("{} ({fp})", tr("ext_details.signed_unknown", "Signed by an unknown key")), p.warn()),
        None => (tr("ext_details.unsigned", "Unsigned (pinned by hash)").into_owned(), p.dim),
    })
}

#[cfg(all(test, feature = "plugins"))]
mod tests {
    use super::*;

    fn view_with(origin: extensions::Origin, signer: Option<&str>, trusted: bool) -> extensions::ExtensionView {
        extensions::ExtensionView {
            id: "acme.ext".into(),
            name: "Acme".into(),
            version: "1.0.0".into(),
            description: String::new(),
            origin,
            data_only: false,
            enabled: true,
            signer: signer.map(str::to_owned),
            trusted,
            policy_trusted: false,
            previous_version: None,
            permissions: Vec::new(),
            commands: Vec::new(),
            formats: Vec::new(),
            format_ids: Vec::new(),
            declarative: Vec::new(),
            notes: Vec::new(),
            settings: Vec::new(),
            internet: None,
            status: None,
        }
    }

    #[test]
    fn untrusted_signer_shows_unknown_key_warning_for_installed_and_system() {
        let p = theme::DARK;
        for origin in [extensions::Origin::Installed, extensions::Origin::System] {
            let (text, color) = signer_label(&view_with(origin, Some("abcd:1234"), false), p).unwrap();
            assert!(text.contains("unknown key"), "{text}");
            assert_eq!(color, p.warn());

            let (trusted_text, trusted_color) = signer_label(&view_with(origin, Some("abcd:1234"), true), p).unwrap();
            assert!(trusted_text.contains("trusted publisher"), "{trusted_text}");
            assert_eq!(trusted_color, p.dim);
        }
    }

    #[test]
    fn session_calls_metric_does_not_duplicate_the_calls_word() {
        struct ClearRuntime;
        impl Drop for ClearRuntime {
            fn drop(&mut self) {
                crate::ext::set_runtime(None);
            }
        }
        let _serial = perfkit::serial();
        let _clear = ClearRuntime;
        let dir = tempfile::tempdir().unwrap();
        let rt = extensions::Runtime::start(extensions::StartOptions {
            root: Some(dir.path().to_owned()),
            ..Default::default()
        });
        let manifest = plugin_host::testkit::manifest("acme.metrics", "1.0.0");
        let script = plugin_host::testkit::Script::new()
            .reply(plugin_host::testkit::KIND_COMMAND, plugin_host::testkit::Reply::ok(r#"{"action":"none"}"#));
        let bytes = plugin_host::package::build(&script.wasm(), manifest.as_bytes()).unwrap();
        let info = extensions::inspect_bytes(bytes, &[], &extensions::policy::PolicyState::Absent).unwrap();
        rt.install(&info, false).unwrap();
        let handle = rt.commands()[0].handle;
        for _ in 0..5 {
            let _ = rt.run_command(handle, "");
        }
        crate::ext::set_runtime(Some(rt));

        let ctx = egui::Context::default();
        let mut state = ExtPanelState::default();
        let settings = app_io::Settings::default();
        let mut actions = Actions::new();
        let mut found = Vec::new();
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show_page(ui, "acme.metrics", &mut state, &settings, None, &mut actions);
                });
            },
        );
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut found));
        out.textures_delta.clear();
        assert!(found.iter().any(|t| t == "5"), "expected bare call count '5' in {found:?}");
        assert!(found.iter().any(|t| t == "calls"), "expected metric label 'calls' in {found:?}");
        assert!(!found.iter().any(|t| t == "5 calls"), "must not duplicate 'calls' in metric value: {found:?}");
    }
}
