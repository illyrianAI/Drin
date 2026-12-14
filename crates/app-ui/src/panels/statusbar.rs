use crate::{
    actions::{Action, Actions},
    commands::Command,
    i18n::{self, tr},
    tab::Tab,
    theme::{self, Palette},
};
use egui::{Button, Popup, RectAlign, RichText, Ui};
use formats::registry;
use std::borrow::Cow;

/// Show the undo-memory hint above this many pinned bytes.
pub const HISTORY_WARN_BYTES: usize = 32 * 1024 * 1024;

/// A background job shown at the left of the status bar: a spinner (or determinate progress bar when
/// `(done, total)` is known), a label and, when it can be stopped, Cancel.
pub struct Job {
    pub label: Cow<'static, str>,
    pub cancel: Option<Action>,
    pub progress: Option<(usize, usize)>,
}

/// Visual tone for an extension-contributed status-bar segment.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExtStatusTone {
    #[default]
    Normal,
    Warn,
    Error,
    Accent,
}

/// One status-bar segment contributed by an extension status provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtStatusItem {
    pub text: String,
    pub tooltip: String,
    pub tone: ExtStatusTone,
    pub command: Option<Command>,
}

/// An entry displayed in the status-bar Notification Center popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationItem {
    pub text: String,
    pub is_error: bool,
}

/// Optional extra status-bar state for the Notification Center bell, multi-key chord hint, and indentation picker.
pub struct StatusExtras<'a> {
    pub notifications: &'a [NotificationItem],
    pub chord_hint: Option<&'a str>,
    pub clear_notifications: &'a mut bool,
    pub indentation: Option<(app_io::editor_settings::Indentation, u8)>,
    pub problems: usize,
}

/// User-selected action from the status-bar indentation picker popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndentAction {
    UseSpaces,
    UseTabs,
    SetTabWidth(u8),
    ConvertToSpaces,
    ConvertToTabs,
}

/// Compact status-bar label for the active indentation mode and tab width (e.g. `"Spaces: 4"` or `"Tab Size: 4"`).
pub fn indent_label(indent: app_io::editor_settings::Indentation, tab_width: u8) -> String {
    let width = tab_width.clamp(1, app_io::editor_settings::MAX_TAB_WIDTH);
    match indent {
        app_io::editor_settings::Indentation::Tabs => format!("Tab Size: {width}"),
        app_io::editor_settings::Indentation::Spaces | app_io::editor_settings::Indentation::Default => {
            format!("Spaces: {width}")
        }
    }
}

/// Multi-window cue ("Window 2 of 3"), shown only when more than one window is open.
pub fn window_cue(index: usize, total: usize) -> Option<String> {
    if total <= 1 {
        return None;
    }
    if i18n::is_english() {
        Some(format!("Window {index} of {total}"))
    } else {
        Some(format!("{} {index} {} {total}", tr("status.window", "Window"), tr("find.of", "of")))
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    tab: &Tab,
    job: Option<Job>,
    usage: Option<crate::usage::Usage>,
    extra: &[(String, String)],
    font_size: f32,
    window_pos: (usize, usize),
    workspace_name: Option<&str>,
    page_status: Option<&str>,
    git_branch: Option<(&str, bool)>,
    actions: &mut Actions,
) {
    let items: Vec<ExtStatusItem> = extra
        .iter()
        .map(|(text, tooltip)| ExtStatusItem {
            text: text.clone(),
            tooltip: tooltip.clone(),
            tone: ExtStatusTone::Normal,
            command: None,
        })
        .collect();
    show_extended(
        ui,
        tab,
        job,
        usage,
        &items,
        font_size,
        window_pos,
        workspace_name,
        page_status,
        git_branch,
        None,
        actions,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn show_extended(
    ui: &mut Ui,
    tab: &Tab,
    job: Option<Job>,
    usage: Option<crate::usage::Usage>,
    extra: &[ExtStatusItem],
    font_size: f32,
    window_pos: (usize, usize),
    workspace_name: Option<&str>,
    page_status: Option<&str>,
    git_branch: Option<(&str, bool)>,
    extras: Option<StatusExtras<'_>>,
    actions: &mut Actions,
) {
    let (notifications, chord_hint, clear_notifications, indentation, problems) = match extras {
        Some(e) => (Some(e.notifications), e.chord_hint, Some(e.clear_notifications), e.indentation, e.problems),
        None => (None, None, None, None, 0),
    };
    let p = theme::palette(ui);
    let avail_w = ui.available_width();
    let show_usage = avail_w >= 860.0;
    let show_details = avail_w >= 760.0;
    let show_text_format = avail_w >= 640.0;
    let show_extra = avail_w >= 580.0;
    let show_language = avail_w >= 480.0;
    let show_selection = avail_w >= 420.0;
    let show_window_cue = avail_w >= 680.0;
    let max_ws_w = if avail_w < 800.0 { 110.0 } else { 180.0 };
    ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.style_mut().override_text_style = Some(egui::TextStyle::Small);
        ui.visuals_mut().override_text_color = Some(p.dim);
        // Right side first: progressively drop low-priority items on narrow widths so left & right never collide.
        if let (Some(notifications), Some(clear_notifications)) = (notifications, clear_notifications) {
            notification_bell(ui, notifications, clear_notifications, p);
        }
        if show_usage {
            if let Some(u) = usage {
                ui.label(RichText::new(crate::usage::label(u)).monospace().size(12.0))
                    .on_hover_text(tr("status.usage_tip", "Drin's resident memory and CPU (share of one core)"));
            }
        }
        if page_status.is_none() {
            let is_native = tab.native_doc.is_some();
            if show_details && !is_native {
                details(ui, tab);
            }
            if show_text_format && !is_native {
                text_format_segments(ui, tab, actions);
                if let Some((indent, tab_width)) = indentation {
                    let mut chosen_indent = None;
                    indent_segment(ui, indent, tab_width, &mut chosen_indent);
                    if let Some(choice) = chosen_indent {
                        actions.push(match choice {
                            IndentAction::UseSpaces => {
                                Action::SetIndentation(app_io::editor_settings::Indentation::Spaces)
                            }
                            IndentAction::UseTabs => Action::SetIndentation(app_io::editor_settings::Indentation::Tabs),
                            IndentAction::SetTabWidth(w) => Action::SetTabWidth(w),
                            IndentAction::ConvertToSpaces => Action::ConvertIndentation { to_spaces: true },
                            IndentAction::ConvertToTabs => Action::ConvertIndentation { to_spaces: false },
                        });
                    }
                }
            }
            if show_language {
                language_segment(ui, tab, actions);
            }
            zoom_segment(ui, ui.ctx().zoom_factor(), font_size, actions);
            if show_extra {
                for item in extra.iter().rev() {
                    let color = match item.tone {
                        ExtStatusTone::Normal => p.dim,
                        ExtStatusTone::Warn => p.warn(),
                        ExtStatusTone::Error => p.danger(),
                        ExtStatusTone::Accent => p.accent_text,
                    };
                    let label = RichText::new(&item.text).color(color);
                    if let Some(cmd) = item.command {
                        if ui
                            .add(Button::new(label).frame(false))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(&item.tooltip)
                            .clicked()
                        {
                            actions.push(Action::Run(cmd));
                        }
                    } else {
                        ui.label(label).on_hover_text(&item.tooltip);
                    }
                }
            }
            if !is_native {
                let pos = tab.caret_pos();
                let sel = if show_selection { selection_summary(tab) } else { String::new() };
                let ln_col =
                    format!("{} {}, {} {}{sel}", tr("status.ln", "Ln"), pos.line, tr("status.col", "Col"), pos.col);
                let goto_resp = ui.add(Button::new(ln_col).frame(false)).on_hover_ui(|ui| {
                    ui.label(crate::keybindings::replace_shortcut_hint(
                        ui.ctx(),
                        &tr("status.goto_tip", "Go to position… (Ctrl+G)"),
                        "Ctrl+G",
                        Command::GotoLine,
                    ));
                });
                if goto_resp.clicked() {
                    actions.push(Action::Run(Command::GotoLine));
                }
            }
        }

        // Left side takes the remaining space, clipped so it never paints over right-side segments.
        let left_rect = ui.available_rect_before_wrap();
        ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
            ui.set_clip_rect(left_rect.intersect(ui.clip_rect()));
            ui.with_layout(crate::i18n::horizontal(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if super::activity::safe_mode() {
                    egui::Frame::new()
                        .fill(p.warn().gamma_multiply(0.16))
                        .corner_radius(3)
                        .inner_margin(egui::Margin::symmetric(6, 1))
                        .show(ui, |ui| {
                            ui.label(RichText::new(tr("status.safe_mode", "Safe mode")).strong().color(p.warn()))
                        });
                }
                if let Some(hint) = chord_hint {
                    egui::Frame::new()
                        .fill(p.accent.gamma_multiply(0.16))
                        .corner_radius(3)
                        .inner_margin(egui::Margin::symmetric(6, 1))
                        .show(ui, |ui| {
                            ui.label(RichText::new(hint).strong().color(p.accent_text));
                        });
                }
                if let Some(folder) = workspace_name {
                    ui.scope(|ui| {
                        ui.set_max_width(max_ws_w);
                        if ui
                            .add(Button::new(folder).frame(false).truncate())
                            .on_hover_text(tr("status.change_workspace", "Change workspace folder"))
                            .clicked()
                        {
                            actions.push(Action::Run(Command::OpenFolder));
                        }
                    });
                }
                if let Some((branch, dirty)) = git_branch {
                    let label = if dirty { format!("{branch}*") } else { branch.to_owned() };
                    ui.scope(|ui| {
                        ui.set_max_width(max_ws_w);
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let (icon_rect, icon_resp) =
                            ui.allocate_exact_size(egui::vec2(12.0, 14.0), egui::Sense::click());
                        let c = icon_rect.center();
                        let stroke = egui::Stroke::new(1.2, if dirty { p.accent_text } else { p.dim });
                        let g = ui.painter();
                        g.line_segment([c + egui::vec2(-2.5, -4.0), c + egui::vec2(-2.5, 4.0)], stroke);
                        g.line_segment([c + egui::vec2(-2.5, 0.5), c + egui::vec2(2.5, -2.5)], stroke);
                        g.circle_filled(c + egui::vec2(-2.5, -4.0), 1.5, stroke.color);
                        g.circle_filled(c + egui::vec2(-2.5, 4.0), 1.5, stroke.color);
                        g.circle_filled(c + egui::vec2(2.5, -2.5), 1.5, stroke.color);
                        let btn = ui
                            .add(Button::new(RichText::new(label).monospace().size(12.0)).frame(false).truncate())
                            .on_hover_text(tr("activity.source_control", "Source Control"));
                        if icon_resp.on_hover_text(tr("activity.source_control", "Source Control")).clicked()
                            || btn.clicked()
                        {
                            actions.push(Action::OpenSourceControl);
                        }
                    });
                }
                if problems > 0 {
                    let (prect, presp) = ui.allocate_exact_size(egui::vec2(34.0, 16.0), egui::Sense::click());
                    let pg = ui.painter();
                    if presp.hovered() {
                        pg.rect_filled(prect, 3.0, p.row);
                    }
                    let c = egui::pos2(prect.left() + 7.0, prect.center().y);
                    pg.circle_stroke(c, 4.2, egui::Stroke::new(1.2, p.danger()));
                    pg.line_segment(
                        [c + egui::vec2(-1.6, -1.6), c + egui::vec2(1.6, 1.6)],
                        egui::Stroke::new(1.1, p.danger()),
                    );
                    pg.line_segment(
                        [c + egui::vec2(1.6, -1.6), c + egui::vec2(-1.6, 1.6)],
                        egui::Stroke::new(1.1, p.danger()),
                    );
                    pg.text(
                        egui::pos2(prect.left() + 15.0, prect.center().y),
                        egui::Align2::LEFT_CENTER,
                        problems.to_string(),
                        egui::FontId::monospace(10.5),
                        p.danger(),
                    );
                    if presp.on_hover_text(tr("side.problems", "PROBLEMS")).clicked() {
                        actions.push(Action::Run(Command::ShowProblems));
                    }
                }
                if show_window_cue {
                    if let Some(cue) = window_cue(window_pos.0, window_pos.1) {
                        ui.label(RichText::new(cue).color(p.dim));
                    }
                }
                if let Some(job) = job {
                    if let Some((done, total)) = job.progress.filter(|&(_, t)| t > 0) {
                        progress_bar(ui, done as f32 / total as f32, p);
                        ui.label(RichText::new(format!("{} ({done}/{total})", job.label)).color(p.fg));
                    } else {
                        ui.add(egui::Spinner::new().size(11.0));
                        ui.label(RichText::new(job.label.as_ref()).color(p.fg));
                    }
                    if let Some(cancel) = job.cancel {
                        if ui.small_button(tr("status.cancel", "Cancel")).clicked() {
                            actions.push(cancel);
                        }
                    }
                }
                if let Some(status_text) = page_status {
                    ui.label(RichText::new(status_text).color(p.dim));
                } else {
                    let pinned = tab.doc.history.pinned_bytes();
                    if pinned > HISTORY_WARN_BYTES {
                        ui.label(
                            RichText::new(format!(
                                "{} {} MB",
                                tr("status.undo_holds", "undo holds"),
                                pinned / (1024 * 1024)
                            ))
                            .color(p.warn()),
                        )
                        .on_hover_text(tr(
                            "status.undo_holds_tip",
                            "Edit ▸ Clear Undo History releases this memory (undo is lost)",
                        ));
                    }
                    if !tab.is_large() {
                        validity(ui, tab, p, actions);
                    }
                }
            });
        });
    });
}

/// Paints a compact 12x12 notification bell button with an optional indicator dot and popup list.
fn notification_bell(
    ui: &mut Ui,
    notifications: &[NotificationItem],
    clear_notifications: &mut bool,
    p: Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(18.0, 16.0), egui::Sense::click());
    let hover_tip = if notifications.is_empty() {
        Cow::Borrowed("Notifications")
    } else {
        Cow::Owned(format!("Notifications ({})", notifications.len()))
    };
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hover_tip);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(rect, 3.0, p.row);
        }
        let c = rect.center();
        let color = if resp.hovered() { p.fg } else { p.dim };
        let stroke = egui::Stroke::new(1.2, color);
        painter.line_segment([c + egui::vec2(0.0, -5.2), c + egui::vec2(0.0, -4.0)], stroke);
        let pts = vec![
            c + egui::vec2(-3.0, -1.2),
            c + egui::vec2(-2.4, -3.4),
            c + egui::vec2(0.0, -4.1),
            c + egui::vec2(2.4, -3.4),
            c + egui::vec2(3.0, -1.2),
            c + egui::vec2(4.4, 2.6),
            c + egui::vec2(-4.4, 2.6),
            c + egui::vec2(-3.0, -1.2),
        ];
        painter.line(pts, stroke);
        painter.line_segment([c + egui::vec2(-1.2, 4.3), c + egui::vec2(1.2, 4.3)], stroke);
        if !notifications.is_empty() {
            let dot_color = if notifications.iter().any(|n| n.is_error) { p.danger() } else { p.accent };
            painter.circle_filled(c + egui::vec2(4.2, -3.8), 2.3, dot_color);
        }
    }
    Popup::from_toggle_button_response(&resp).align(RectAlign::TOP_END).show(|ui| {
        ui.set_min_width(240.0);
        ui.set_max_width(360.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Notifications").strong().color(p.fg));
            if !notifications.is_empty() {
                ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                    if ui.small_button("Clear All").clicked() {
                        *clear_notifications = true;
                        ui.close();
                    }
                });
            }
        });
        ui.separator();
        if notifications.is_empty() {
            ui.label(RichText::new("No recent notifications.").color(p.dim));
        } else {
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for (idx, item) in notifications.iter().rev().enumerate() {
                    if idx > 0 {
                        ui.add_space(4.0);
                    }
                    let color = if item.is_error { p.danger() } else { p.fg };
                    ui.add(egui::Label::new(RichText::new(&item.text).color(color)).wrap());
                }
            });
        }
    });
    resp
}

/// The UI zoom as a percentage of the default scale (`1.0`); only shown when it differs, click resets it.
pub fn zoom_percent(ui_zoom: f32) -> u32 {
    (ui_zoom * 100.0).round().max(0.0) as u32
}

fn zoom_segment(ui: &mut Ui, ui_zoom: f32, font_size: f32, actions: &mut Actions) {
    if (ui_zoom - 1.0).abs() > 0.005 {
        let percent = zoom_percent(ui_zoom);
        if ui
            .add(Button::new(format!("{percent}%")).frame(false))
            .on_hover_ui(|ui| {
                ui.label(crate::keybindings::replace_shortcut_hint(
                    ui.ctx(),
                    &tr("status.reset_zoom_tip", "Reset zoom (Ctrl+0)"),
                    "Ctrl+0",
                    Command::ZoomReset,
                ));
            })
            .clicked()
        {
            actions.push(Action::Run(Command::ZoomReset));
        }
    }
    if (font_size - theme::DEFAULT_FONT).abs() > 0.05 {
        let px = font_size.round().max(1.0) as u32;
        if ui
            .add(Button::new(format!("{px} px")).frame(false))
            .on_hover_ui(|ui| {
                ui.label(crate::keybindings::replace_shortcut_hint(
                    ui.ctx(),
                    "Editor font size · Click or press Ctrl+0 to reset",
                    "Ctrl+0",
                    Command::ZoomReset,
                ));
            })
            .clicked()
        {
            actions.push(Action::Run(Command::ZoomReset));
        }
    }
}

/// A status-bar segment that opens a list of `(label, is_current, action)` choices upwards.
fn choice_segment(
    ui: &mut Ui,
    current: &str,
    hover: &str,
    options: impl FnOnce() -> Vec<(String, bool, Action)>,
    actions: &mut Actions,
) {
    let resp = ui.add(Button::new(current).frame(false)).on_hover_text(hover);
    Popup::from_toggle_button_response(&resp).align(RectAlign::TOP_START).show(|ui| {
        ui.set_min_width(140.0);
        for (label, on, action) in options() {
            if ui.selectable_label(on, label).clicked() {
                actions.push(action);
                ui.close();
            }
        }
    });
}

/// The language of the tab; choosing one switches the tab to that format.
fn language_segment(ui: &mut Ui, tab: &Tab, actions: &mut Actions) {
    if let Some(native) = &tab.native_doc {
        let codec_name = tab.codec.as_ref().map_or("Document", |c| c.codec_name.as_str());
        let label = native.kind_label(codec_name);
        let p = theme::palette(ui);
        ui.label(RichText::new(label).color(p.accent_text)).on_hover_text("Native document view");
        return;
    }
    let current_id = tab.format.id();
    choice_segment(
        ui,
        tab.format.name(),
        &tr("status.language", "Language"),
        || {
            registry::all()
                .into_iter()
                .map(|f| (f.name().to_owned(), f.id() == current_id, Action::SetFormat(f.id().to_owned())))
                .collect()
        },
        actions,
    );
}

/// Status-bar indentation button (`Spaces: 4` / `Tab Size: 4`) opening a picker popup with mode,
/// width presets (`2`, `4`, `8`), and whole-document conversion actions.
pub fn indent_segment(
    ui: &mut Ui,
    indent: app_io::editor_settings::Indentation,
    tab_width: u8,
    chosen: &mut Option<IndentAction>,
) {
    use app_io::editor_settings::{Indentation, MAX_TAB_WIDTH};
    let p = theme::palette(ui);
    let width = tab_width.clamp(1, MAX_TAB_WIDTH);
    let uses_tabs = indent == Indentation::Tabs;
    let resp = ui.add(Button::new(indent_label(indent, width)).frame(false)).on_hover_text("Select Indentation");
    Popup::from_toggle_button_response(&resp).align(RectAlign::TOP_START).show(|ui| {
        ui.set_min_width(210.0);
        for (active, label, action) in [
            (!uses_tabs, "Indent Using Spaces", IndentAction::UseSpaces),
            (uses_tabs, "Indent Using Tabs", IndentAction::UseTabs),
        ] {
            if indent_mode_row(ui, active, label, p) {
                *chosen = Some(action);
                ui.close();
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new("Tab Size").color(p.dim));
            for preset in [2u8, 4, 8] {
                let active = width == preset;
                let mut text = RichText::new(preset.to_string()).color(if active { p.accent_text } else { p.fg });
                if active {
                    text = text.strong();
                }
                if ui.selectable_label(active, text).clicked() {
                    *chosen = Some(IndentAction::SetTabWidth(preset));
                    ui.close();
                }
            }
        });
        ui.separator();
        for (label, action) in [
            ("Convert Indentation to Spaces", IndentAction::ConvertToSpaces),
            ("Convert Indentation to Tabs", IndentAction::ConvertToTabs),
        ] {
            if ui.selectable_label(false, RichText::new(label).color(p.fg)).clicked() {
                *chosen = Some(action);
                ui.close();
            }
        }
    });
}

fn indent_mode_row(ui: &mut Ui, active: bool, label: &str, p: Palette) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (icon, icon_resp) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::click());
        if active {
            let c = icon.center();
            let stroke = egui::Stroke::new(1.5, p.accent);
            ui.painter().line_segment([c + egui::vec2(-3.5, 0.0), c + egui::vec2(-1.0, 2.5)], stroke);
            ui.painter().line_segment([c + egui::vec2(-1.0, 2.5), c + egui::vec2(3.5, -2.5)], stroke);
        }
        let color = if active { p.accent_text } else { p.fg };
        ui.selectable_label(active, RichText::new(label).color(color)).clicked() || icon_resp.clicked()
    })
    .inner
}

/// Encoding and line endings are kept when saving; these let you change them (the document then counts as modified).
/// Laid out right-to-left in the status bar so EOL appears to the right of Encoding (`UTF-8  LF`).
fn text_format_segments(ui: &mut Ui, tab: &Tab, actions: &mut Actions) {
    use editor_core::{LineEnding, TextEncoding};
    let current_eol = tab.doc.line_ending;
    choice_segment(
        ui,
        current_eol.label(),
        &tr("status.eol_tip", "Line endings used when saving"),
        || {
            [LineEnding::Lf, LineEnding::CrLf]
                .map(|l| (l.label().to_owned(), l == current_eol, Action::SetLineEnding(l)))
                .to_vec()
        },
        actions,
    );
    let current_enc = tab.doc.encoding;
    choice_segment(
        ui,
        current_enc.label(),
        &tr("status.encoding_tip", "Encoding used when saving"),
        || {
            [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be]
                .map(|e| (e.label().to_owned(), e == current_enc, Action::SetEncoding(e)))
                .to_vec()
        },
        actions,
    );
}

/// Selection summary appended to `Ln, Col`: `(3 lines, 42 chars selected)` or `(12 selected)`.
fn selection_summary(tab: &Tab) -> String {
    let buf = tab.doc.buffer();
    let chars = buf.chars_in(tab.caret.clone());
    if chars == 0 {
        return String::new();
    }
    let start_line = buf.line_of(tab.caret.start);
    let end_line = buf.line_of(tab.caret.end.saturating_sub(1).max(tab.caret.start));
    let lines = end_line.saturating_sub(start_line) + 1;
    if lines > 1 {
        format!(
            " ({lines} {}, {chars} {})",
            tr("status.lines_selected", "lines"),
            tr("status.chars_selected", "chars selected"),
        )
    } else {
        format!(" ({chars} {})", tr("status.selected", "selected"))
    }
}

/// File facts & document statistics on demand: one quiet button, the full list in a popup.
fn details(ui: &mut Ui, tab: &Tab) {
    let buf = tab.doc.buffer();
    let bytes = buf.len();
    let size = format_size(bytes);
    let resp = ui
        .add(Button::new(size.clone()).frame(false))
        .on_hover_text(tr("status.details_tip", "Document statistics & file details"));
    Popup::from_toggle_button_response(&resp).align(RectAlign::TOP_START).show(|ui| {
        ui.set_min_width(280.0);
        ui.set_max_width(420.0);
        let dim = ui.visuals().weak_text_color();
        egui::Grid::new("file_details").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
            let location = tab
                .path()
                .map_or_else(|| tr("status.not_saved", "Not saved yet").into_owned(), app_io::files::display_path);
            let (words, chars) = if bytes <= 4 * 1024 * 1024 {
                (buf.word_count().to_string(), buf.len_chars().to_string())
            } else {
                (tr("status.large_file", "— (large file)").into_owned(), buf.len_chars().to_string())
            };
            ui.label(RichText::new(tr("status.location", "Location")).color(dim));
            ui.scope(|ui| {
                ui.set_max_width(280.0);
                ui.add(egui::Label::new(&location).wrap());
            });
            ui.end_row();
            let lang_label = if let Some(native) = &tab.native_doc {
                let codec_name = tab.codec.as_ref().map_or("Document", |c| c.codec_name.as_str());
                native.kind_label(codec_name)
            } else {
                tab.format.name().to_owned()
            };
            for (k, v) in [
                (tr("status.lines", "Lines"), buf.len_lines().to_string()),
                (tr("status.words", "Words"), words),
                (tr("status.characters", "Characters"), chars),
                (tr("status.bytes", "Bytes"), format!("{bytes} ({size})")),
                (tr("status.encoding", "Encoding"), tab.doc.encoding.label().to_owned()),
                (tr("status.line_endings", "Line endings"), tab.doc.line_ending.label().to_owned()),
                (tr("status.language", "Language"), lang_label),
            ] {
                ui.label(RichText::new(k).color(dim));
                ui.label(v);
                ui.end_row();
            }
        });
    });
}

fn format_size(bytes: usize) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// Paints a compact determinate progress bar (fraction clamped to 0..=1).
pub fn progress_bar(ui: &mut Ui, fraction: f32, p: Palette) {
    let frac = fraction.clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(64.0, 4.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.0, p.row);
    let fill = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * frac, rect.height()));
    ui.painter().rect_filled(fill, 2.0, p.accent);
}

fn validity(ui: &mut Ui, tab: &Tab, p: Palette, actions: &mut Actions) {
    if tab.native_doc.is_some() {
        return;
    }
    match tab.diagnostic() {
        Some(d) => {
            let err = p.danger();
            let at =
                d.pos.map(|pos| format!(" {} {}:{}", tr("status.at", "at"), pos.line, pos.col)).unwrap_or_default();
            let frame = egui::Frame::new()
                .fill(err.gamma_multiply(0.14))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let (icon, _) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), egui::Sense::hover());
                        let c = icon.center();
                        ui.painter().circle_stroke(c, 4.5, egui::Stroke::new(1.2, err));
                        ui.painter().line_segment(
                            [c + egui::vec2(-2.0, -2.0), c + egui::vec2(2.0, 2.0)],
                            egui::Stroke::new(1.2, err),
                        );
                        ui.painter().line_segment(
                            [c + egui::vec2(2.0, -2.0), c + egui::vec2(-2.0, 2.0)],
                            egui::Stroke::new(1.2, err),
                        );
                        let label = format!("1 {} {}", tab.format.name(), tr("status.error", "error"));
                        ui.add(egui::Label::new(RichText::new(label).color(err)).selectable(false));
                    });
                });
            let tip = format!("{}{at} — {}", d.message, tr("status.jump_error_tip", "Click to jump to the error"));
            let resp = ui
                .interact(frame.response.rect, ui.make_persistent_id("status-validity-pill"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip);
            if resp.clicked() {
                actions.push(Action::JumpToDiagnostic);
            }
        }
        None if tab.format.id() != "plain" && tab.validation_is_current() => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (icon, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                let c = icon.center();
                let s = egui::Stroke::new(1.3, p.dim);
                ui.painter().line_segment([c + egui::vec2(-3.5, 0.0), c + egui::vec2(-1.0, 2.5)], s);
                ui.painter().line_segment([c + egui::vec2(-1.0, 2.5), c + egui::vec2(3.5, -2.5)], s);
                ui.label(RichText::new(format!("{} {}", tr("status.valid", "Valid"), tab.format.name())).color(p.dim));
            });
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, RawInput};

    fn texts(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            _ => {}
        }
    }

    fn drawn(mut job: Option<Job>, window_pos: (usize, usize)) -> Vec<String> {
        let tab = Tab::untitled(1);
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            show(ui, &tab, job.take(), None, &[], theme::DEFAULT_FONT, window_pos, None, None, None, &mut actions)
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        found
    }

    #[test]
    fn a_background_job_shows_its_label_and_a_cancel_button_only_when_it_can_be_stopped() {
        let cancellable = drawn(
            Some(Job { label: "Formatting…".into(), cancel: Some(Action::CancelFormatting), progress: None }),
            (1, 1),
        );
        assert!(cancellable.iter().any(|t| t == "Formatting…"));
        assert!(cancellable.iter().any(|t| t == "Cancel"));
        let saving = drawn(Some(Job { label: "Saving…".into(), cancel: None, progress: None }), (1, 1));
        assert!(saving.iter().any(|t| t == "Saving…"));
        assert!(!saving.iter().any(|t| t == "Cancel"));
        let determinate =
            drawn(Some(Job { label: "Loading files…".into(), cancel: None, progress: Some((2, 5)) }), (1, 1));
        assert!(determinate.iter().any(|t| t.contains("2/5")), "{determinate:?}");
        assert!(!drawn(None, (1, 1)).iter().any(|t| t.ends_with('…')));
    }

    #[test]
    fn multi_window_cue_appears_only_when_several_windows_exist() {
        assert_eq!(window_cue(1, 1), None);
        assert_eq!(window_cue(2, 3).as_deref(), Some("Window 2 of 3"));
        let shown = drawn(None, (2, 3));
        assert!(shown.iter().any(|t| t == "Window 2 of 3"), "{shown:?}");
    }

    #[test]
    fn diagnostic_shows_count_and_format_name() {
        let _serial = perfkit::serial();
        formats::registry::set_disabled([]);
        let mut tab = Tab::untitled(1);
        tab.format = registry::by_id("json").unwrap();
        tab.replace_text("{invalid");
        tab.refresh_diagnostic_in(false, None);
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            show(ui, &tab, None, None, &[], theme::DEFAULT_FONT, (1, 1), None, None, None, &mut actions)
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        assert!(found.iter().any(|t| t == "1 JSON error"), "{found:?}");
    }

    fn click_input(pos: egui::Pos2) -> RawInput {
        RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..RawInput::default()
        }
    }

    #[test]
    fn chord_hint_renders_only_when_present() {
        let tab = Tab::untitled(1);
        let hint = "(Ctrl+K) was pressed. Waiting for second key of chord…";
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut clear = false;
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            show_extended(
                ui,
                &tab,
                None,
                None,
                &[],
                theme::DEFAULT_FONT,
                (1, 1),
                None,
                None,
                None,
                Some(StatusExtras {
                    notifications: &[],
                    chord_hint: Some(hint),
                    clear_notifications: &mut clear,
                    indentation: None,
                    problems: 0,
                }),
                &mut actions,
            );
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        assert!(found.iter().any(|t| t == hint), "{found:?}");

        let mut out_none = ctx.run_ui(RawInput::default(), |ui| {
            show_extended(
                ui,
                &tab,
                None,
                None,
                &[],
                theme::DEFAULT_FONT,
                (1, 1),
                None,
                None,
                None,
                Some(StatusExtras {
                    notifications: &[],
                    chord_hint: None,
                    clear_notifications: &mut clear,
                    indentation: None,
                    problems: 0,
                }),
                &mut actions,
            );
        });
        out_none.textures_delta.clear();
        let mut found_none = Vec::new();
        out_none.shapes.iter().for_each(|s| texts(&s.shape, &mut found_none));
        assert!(!found_none.iter().any(|t| t == hint), "{found_none:?}");
    }

    #[test]
    fn notification_bell_popup_shows_empty_and_recent_items_without_panic() {
        let ctx_empty = egui::Context::default();
        let mut clear = false;
        let mut bell_pos = egui::Pos2::ZERO;
        ctx_empty
            .run_ui(RawInput::default(), |ui| {
                bell_pos = notification_bell(ui, &[], &mut clear, theme::palette(ui)).rect.center();
            })
            .textures_delta
            .clear();
        let mut out_click = ctx_empty.run_ui(click_input(bell_pos), |ui| {
            notification_bell(ui, &[], &mut clear, theme::palette(ui));
        });
        out_click.textures_delta.clear();
        let mut out_open = ctx_empty.run_ui(RawInput::default(), |ui| {
            notification_bell(ui, &[], &mut clear, theme::palette(ui));
        });
        out_open.textures_delta.clear();
        let mut found_empty = Vec::new();
        out_click.shapes.iter().for_each(|s| texts(&s.shape, &mut found_empty));
        out_open.shapes.iter().for_each(|s| texts(&s.shape, &mut found_empty));
        assert!(found_empty.iter().any(|t| t == "No recent notifications."), "{found_empty:?}");
        assert!(!clear);

        let items = vec![
            NotificationItem { text: "Saved file".into(), is_error: false },
            NotificationItem { text: "Failed to load".into(), is_error: true },
        ];
        let ctx_items = egui::Context::default();
        let mut bell_pos = egui::Pos2::ZERO;
        ctx_items
            .run_ui(RawInput::default(), |ui| {
                bell_pos = notification_bell(ui, &items, &mut clear, theme::palette(ui)).rect.center();
            })
            .textures_delta
            .clear();
        ctx_items
            .run_ui(click_input(bell_pos), |ui| {
                notification_bell(ui, &items, &mut clear, theme::palette(ui));
            })
            .textures_delta
            .clear();
        let mut out_items = ctx_items.run_ui(RawInput::default(), |ui| {
            notification_bell(ui, &items, &mut clear, theme::palette(ui));
        });
        out_items.textures_delta.clear();
        let mut found_items = Vec::new();
        out_items.shapes.iter().for_each(|s| texts(&s.shape, &mut found_items));
        let err_idx = found_items.iter().position(|t| t == "Failed to load");
        let ok_idx = found_items.iter().position(|t| t == "Saved file");
        assert!(err_idx.is_some() && ok_idx.is_some(), "{found_items:?}");
        assert!(err_idx < ok_idx, "most recent notification should appear first: {found_items:?}");
        assert!(found_items.iter().any(|t| t == "Clear All"), "{found_items:?}");
    }

    fn text_center(shape: &Shape, text: &str) -> Option<egui::Pos2> {
        match shape {
            Shape::Text(label) if label.galley.text() == text => {
                Some(label.galley.rect.translate(label.pos.to_vec2()).center())
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_center(shape, text)),
            _ => None,
        }
    }

    #[test]
    fn indent_label_formats_spaces_tabs_and_default() {
        use app_io::editor_settings::Indentation;
        assert_eq!(indent_label(Indentation::Spaces, 4), "Spaces: 4");
        assert_eq!(indent_label(Indentation::Spaces, 2), "Spaces: 2");
        assert_eq!(indent_label(Indentation::Tabs, 4), "Tab Size: 4");
        assert_eq!(indent_label(Indentation::Tabs, 8), "Tab Size: 8");
        assert_eq!(indent_label(Indentation::Default, 4), "Spaces: 4");
        assert_eq!(indent_label(Indentation::Spaces, 0), "Spaces: 1");
        assert_eq!(indent_label(Indentation::Tabs, 99), "Tab Size: 16");
    }

    #[test]
    fn indent_segment_popup_renders_and_emits_selected_actions() {
        use app_io::editor_settings::Indentation;

        let click_item =
            |indent: Indentation, width: u8, button_label: &str, item_label: &str| -> Option<IndentAction> {
                let ctx = egui::Context::default();
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
                let mut time = 0.0;
                let mut run = |events: Vec<egui::Event>| {
                    time += 0.5;
                    let mut chosen = None;
                    let mut out = ctx.run_ui(
                        RawInput { time: Some(time), screen_rect: Some(screen), events, ..RawInput::default() },
                        |ui| {
                            egui::Panel::bottom("test-indent-status").show(ui, |ui| {
                                indent_segment(ui, indent, width, &mut chosen);
                            });
                        },
                    );
                    out.textures_delta.clear();
                    (out.shapes, chosen)
                };

                let (shapes, chosen) = run(Vec::new());
                assert_eq!(chosen, None);
                let btn = shapes.iter().find_map(|s| text_center(&s.shape, button_label)).unwrap();

                let (_, chosen) = run(click_input(btn).events);
                assert_eq!(chosen, None);
                let (open_shapes, chosen) = run(Vec::new());
                assert_eq!(chosen, None);

                let mut visible = Vec::new();
                open_shapes.iter().for_each(|s| texts(&s.shape, &mut visible));
                assert!(visible.iter().any(|t| t == "Indent Using Spaces"), "{visible:?}");
                assert!(visible.iter().any(|t| t == "Indent Using Tabs"), "{visible:?}");
                assert!(visible.iter().any(|t| t == "Convert Indentation to Spaces"), "{visible:?}");
                assert!(visible.iter().any(|t| t == "Convert Indentation to Tabs"), "{visible:?}");

                let item = open_shapes.iter().find_map(|s| text_center(&s.shape, item_label)).unwrap();
                let (_, chosen) = run(click_input(item).events);

                // Popup should close on selection.
                let (closed_shapes, _) = run(Vec::new());
                let mut after = Vec::new();
                closed_shapes.iter().for_each(|s| texts(&s.shape, &mut after));
                assert!(!after.iter().any(|t| t == "Convert Indentation to Spaces"), "{after:?}");

                chosen
            };

        let to_spaces = click_item(Indentation::Tabs, 4, "Tab Size: 4", "Convert Indentation to Spaces");
        assert_eq!(to_spaces, Some(IndentAction::ConvertToSpaces));

        let width_two = click_item(Indentation::Spaces, 4, "Spaces: 4", "2");
        assert_eq!(width_two, Some(IndentAction::SetTabWidth(2)));

        let use_tabs = click_item(Indentation::Spaces, 4, "Spaces: 4", "Indent Using Tabs");
        assert_eq!(use_tabs, Some(IndentAction::UseTabs));

        let use_spaces = click_item(Indentation::Tabs, 4, "Tab Size: 4", "Indent Using Spaces");
        assert_eq!(use_spaces, Some(IndentAction::UseSpaces));

        let to_tabs = click_item(Indentation::Spaces, 4, "Spaces: 4", "Convert Indentation to Tabs");
        assert_eq!(to_tabs, Some(IndentAction::ConvertToTabs));
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::*;

    #[test]
    fn zoom_is_a_percentage_of_the_default_scale() {
        assert_eq!(zoom_percent(app_io::settings::DEFAULT_UI_ZOOM), 100);
        assert_eq!(zoom_percent(1.1), 110);
        assert_eq!(zoom_percent(1.5), 150);
        assert_eq!(zoom_percent(0.75), 75);
    }

    #[test]
    fn non_default_font_size_renders_in_status_bar_and_hides_at_default() {
        use egui::{epaint::Shape, RawInput};
        fn texts(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let tab = Tab::untitled(1);
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            show_extended(ui, &tab, None, None, &[], 8.0, (1, 1), None, None, None, None, &mut actions);
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        assert!(found.iter().any(|t| t == "8 px"), "expected 8 px pill in {found:?}");

        let mut out_default = ctx.run_ui(RawInput::default(), |ui| {
            show_extended(ui, &tab, None, None, &[], theme::DEFAULT_FONT, (1, 1), None, None, None, None, &mut actions);
        });
        out_default.textures_delta.clear();
        let mut found_default = Vec::new();
        out_default.shapes.iter().for_each(|s| texts(&s.shape, &mut found_default));
        assert!(
            !found_default.iter().any(|t| t == "14 px"),
            "default font size should not clutter status bar: {found_default:?}"
        );
    }
}
