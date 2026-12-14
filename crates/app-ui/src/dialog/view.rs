//! Drawing for [`FileDialog`]; all decisions live in the state machine.

use super::{breadcrumbs, places, FileDialog, Mode, Outcome};
use crate::{
    i18n::{self, tr},
    theme::Palette,
};
use egui::{
    pos2, vec2, Align, Align2, Context, Id, Key, Margin, Modal, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui,
};
use std::path::PathBuf;

const NAV_ROW_H: f32 = 28.0;
const NAV_GAP: f32 = 6.0;
const HEADER_H: f32 = 26.0;
const DESKTOP_LIST_H: f32 = 284.0;
const DESKTOP_BROWSER_H: f32 = HEADER_H + DESKTOP_LIST_H;
const MIN_COMPACT_LIST_HEIGHT: f32 = 120.0;
const MOD_COL_W: f32 = 124.0;
const SIZE_COL_W: f32 = 64.0;
const COL_GAP: f32 = 12.0;
const RIGHT_PAD: f32 = 12.0;

enum Click {
    Dir(PathBuf),
    File(PathBuf),
    OpenFile(PathBuf),
}

pub(super) fn compact_layout(available: egui::Vec2, android_open: bool) -> (bool, bool, f32) {
    let compact = available.x < 720.0 || available.y < 480.0;
    let picker_height = if android_open { 90.0 } else { 0.0 };
    let scroll_outer = compact && available.y < 420.0 + picker_height;
    let list_height = (available.y - 292.0 - picker_height).clamp(MIN_COMPACT_LIST_HEIGHT, DESKTOP_LIST_H);
    (compact, scroll_outer, list_height)
}

/// Draws the dialog above everything else (it blocks input to the windows below) and reports the outcome.
pub fn show(ctx: &Context, d: &mut FileDialog) -> Outcome {
    d.poll();
    let mut outcome = Outcome::Pending;
    let available = ctx.content_rect().size();
    let android_open = cfg!(target_os = "android") && d.mode == Mode::OpenFiles;
    let (compact, scroll_outer, compact_list_height) = compact_layout(available, android_open);
    let response = Modal::new(Id::unique("drin-file-dialog")).show(ctx, |ui| {
        ui.set_width((available.x - 32.0).clamp(280.0, 780.0));
        if scroll_outer {
            ScrollArea::vertical()
                .id_salt("compact-file-dialog")
                .max_height((available.y - 32.0).max(1.0))
                .show(ui, |ui| contents(ui, d, &mut outcome, Some(compact_list_height)));
        } else {
            contents(ui, d, &mut outcome, compact.then_some(compact_list_height));
        }
    });
    if response.should_close() {
        outcome = Outcome::Cancelled;
    }
    outcome
}

fn contents(ui: &mut Ui, d: &mut FileDialog, outcome: &mut Outcome, compact_list_height: Option<f32>) {
    if crate::panels::modal::title_bar(ui, &d.title) {
        *outcome = Outcome::Cancelled;
    }
    #[cfg(target_os = "android")]
    if d.mode == Mode::OpenFiles {
        let p = crate::theme::palette(ui);
        let label = tr("android.files.browse", "Open from device…");
        if ui
            .add_sized(
                [ui.available_width(), 48.0],
                egui::Button::new(RichText::new(label).strong().color(p.on_accent())).fill(p.accent),
            )
            .clicked()
        {
            *outcome = Outcome::BrowseDevice;
        }
        ui.label(tr("android.files.copy", "Device files open as editable copies in Drin."));
    }
    let compact = compact_list_height.is_some();
    ui.add_space(6.0);
    let (path_submitted, filter_has_focus) = nav_bar(ui, d, compact);
    handle_shortcuts(ui, d, outcome, path_submitted, filter_has_focus);
    ui.add_space(8.0);
    browser_card(ui, d, outcome, compact_list_height);
    footer(ui, d, outcome, compact);
}

fn nav_bar(ui: &mut Ui, d: &mut FileDialog, compact: bool) -> (bool, bool) {
    let p = crate::theme::palette(ui);
    let rtl = i18n::is_rtl();
    let has_parent = d.dir.parent().is_some();
    let (row_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), NAV_ROW_H), Sense::hover());
    let (up_rect, path_rect, desktop_filter_rect) = if rtl {
        let up = Rect::from_min_size(pos2(row_rect.right() - NAV_ROW_H, row_rect.top()), vec2(NAV_ROW_H, NAV_ROW_H));
        let path_right = up.left() - NAV_GAP;
        if compact {
            let path = Rect::from_min_max(row_rect.min, pos2(path_right.max(row_rect.left()), row_rect.bottom()));
            (up, path, None)
        } else {
            let filter_w = 200.0_f32.min((row_rect.width() * 0.34).max(140.0));
            let path_left = (row_rect.left() + filter_w + NAV_GAP).min((path_right - 80.0).max(row_rect.left()));
            let path =
                Rect::from_min_max(pos2(path_left, row_rect.top()), pos2(path_right.max(path_left), row_rect.bottom()));
            let filter =
                Rect::from_min_max(row_rect.min, pos2((path_left - NAV_GAP).max(row_rect.left()), row_rect.bottom()));
            (up, path, Some(filter))
        }
    } else {
        let up = Rect::from_min_size(row_rect.min, vec2(NAV_ROW_H, NAV_ROW_H));
        let path_left = up.right() + NAV_GAP;
        if compact {
            let path = Rect::from_min_max(pos2(path_left.min(row_rect.right()), row_rect.top()), row_rect.max);
            (up, path, None)
        } else {
            let filter_w = 200.0_f32.min((row_rect.width() * 0.34).max(140.0));
            let path_right = (row_rect.right() - filter_w - NAV_GAP).max((path_left + 80.0).min(row_rect.right()));
            let path = Rect::from_min_max(
                pos2(path_left.min(path_right), row_rect.top()),
                pos2(path_right, row_rect.bottom()),
            );
            let filter =
                Rect::from_min_max(pos2((path_right + NAV_GAP).min(row_rect.right()), row_rect.top()), row_rect.max);
            (up, path, Some(filter))
        }
    };

    let up_resp = ui.interact(up_rect, ui.make_persistent_id("dialog-up"), Sense::click());
    let up_fill = if up_resp.hovered() && has_parent { p.row } else { p.surface };
    ui.painter().rect(up_rect, 3.0, up_fill, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    let arrow_color = if !has_parent {
        p.faint
    } else if up_resp.hovered() {
        p.fg
    } else {
        p.dim
    };
    paint_up_arrow(ui.painter(), up_rect.center(), arrow_color);
    let up_resp = up_resp.on_hover_text(tr("dialog.up", "Up"));
    if has_parent && up_resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        d.start_go_up(ui.ctx());
    }

    let path_submitted = path_field(ui, d, path_rect, p, rtl);
    let filter_rect = match desktop_filter_rect {
        Some(rect) => rect,
        None => {
            ui.add_space(4.0);
            ui.allocate_exact_size(vec2(ui.available_width(), NAV_ROW_H), Sense::hover()).0
        }
    };
    let filter_has_focus = filter_box(ui, d, filter_rect, p);
    (path_submitted, filter_has_focus)
}

fn path_field(ui: &mut Ui, d: &mut FileDialog, path_rect: Rect, p: Palette, rtl: bool) -> bool {
    let path_id = ui.make_persistent_id("dialog-path-edit-input");
    let focused = d.editing_path && ui.ctx().memory(|m| m.focused() == Some(path_id));
    let stroke = if focused || d.editing_path { p.accent } else { p.line_strong() };
    ui.painter().rect(path_rect, 3.0, p.bg, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);

    if d.editing_path {
        let mut submitted = false;
        let inner_rect = path_rect.shrink2(vec2(8.0, 3.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect).layout(i18n::horizontal(Align::Center)), |ui| {
            let field = ui.add(
                TextEdit::singleline(&mut d.path_text)
                    .id(path_id)
                    .frame(egui::Frame::NONE)
                    .desired_width(inner_rect.width().max(40.0)),
            );
            if std::mem::take(&mut d.focus_path_edit) {
                field.request_focus();
            }
            if field.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                d.path_text = d.dir.display().to_string();
                d.editing_path = false;
            } else if field.lost_focus() {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                    d.submit_path_text_async(ui.ctx());
                    d.editing_path = false;
                    submitted = true;
                } else {
                    d.path_text = d.dir.display().to_string();
                    d.editing_path = false;
                }
            }
        });
        return submitted;
    }

    let (body_rect, edit_btn_rect) = if rtl {
        let btn = Rect::from_min_max(
            pos2(path_rect.left() + 4.0, path_rect.top() + 3.0),
            pos2((path_rect.left() + 26.0).min(path_rect.right()), path_rect.bottom() - 3.0),
        );
        let body = Rect::from_min_max(
            pos2((btn.right() + 2.0).min(path_rect.right() - 6.0), path_rect.top() + 3.0),
            pos2((path_rect.right() - 6.0).max(btn.right() + 2.0), path_rect.bottom() - 3.0),
        );
        (body, btn)
    } else {
        let btn = Rect::from_min_max(
            pos2((path_rect.right() - 26.0).max(path_rect.left()), path_rect.top() + 3.0),
            pos2(path_rect.right() - 4.0, path_rect.bottom() - 3.0),
        );
        let body = Rect::from_min_max(
            pos2(path_rect.left() + 6.0, path_rect.top() + 3.0),
            pos2((btn.left() - 2.0).max(path_rect.left() + 6.0), path_rect.bottom() - 3.0),
        );
        (body, btn)
    };

    let bg_resp = ui
        .interact(body_rect, ui.make_persistent_id("dialog-path-bg"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::Text);
    let edit_resp = ui
        .interact(edit_btn_rect, ui.make_persistent_id("dialog-path-edit-btn"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr("dialog.edit_path_tip", "Edit path"));
    if edit_resp.hovered() {
        ui.painter().rect_filled(edit_btn_rect, 3.0, p.row);
    }
    paint_edit_icon(ui.painter(), edit_btn_rect.center(), if edit_resp.hovered() { p.fg } else { p.dim });

    let crumbs = breadcrumbs(&d.dir);
    let seg_font = egui::FontId::proportional(12.5);
    let widths: Vec<f32> = crumbs
        .iter()
        .map(|(name, _)| {
            ui.fonts_mut(|f| f.layout_no_wrap(name.clone(), seg_font.clone(), p.fg).size().x).ceil() + 10.0
        })
        .collect();
    let sep = std::path::MAIN_SEPARATOR_STR;
    let sep_w = 10.0;
    let avail = body_rect.width().max(24.0);
    let mut start = crumbs.len().saturating_sub(1);
    let mut used = widths.get(start).copied().unwrap_or(0.0);
    for i in (0..start).rev() {
        let need_sep = !crumbs[i].0.ends_with('/') && !crumbs[i].0.ends_with('\\');
        let add = widths[i] + if need_sep { sep_w } else { 2.0 };
        let ellipsis = if i > 0 { 16.0 } else { 0.0 };
        if used + add + ellipsis <= avail {
            used += add;
            start = i;
        } else {
            break;
        }
    }

    let mut target = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(body_rect).layout(i18n::horizontal(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 1.0;
        if start > 0 {
            ui.label(RichText::new("…").small().color(p.faint));
        }
        for (idx, (name, path)) in crumbs.iter().enumerate().skip(start) {
            if idx > start && !crumbs[idx - 1].0.ends_with('/') && !crumbs[idx - 1].0.ends_with('\\') {
                ui.label(RichText::new(sep).small().color(p.faint));
            }
            let is_last = idx + 1 == crumbs.len();
            let pill_w = widths[idx].min(ui.available_width().max(24.0));
            let (pill_rect, pill_resp) = ui.allocate_exact_size(vec2(pill_w, 22.0), Sense::click());
            if pill_resp.hovered() {
                ui.painter().rect_filled(pill_rect, 3.0, p.row);
            }
            let color = if is_last || pill_resp.hovered() { p.fg } else { p.dim };
            ui.painter_at(pill_rect.shrink2(vec2(4.0, 0.0))).text(
                pill_rect.center(),
                Align2::CENTER_CENTER,
                name.as_str(),
                seg_font.clone(),
                color,
            );
            if pill_resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                target = Some(path.clone());
            }
        }
    });

    if let Some(path) = target {
        d.start_go_to(path, ui.ctx());
    } else if edit_resp.clicked() || bg_resp.clicked() {
        d.path_text = d.dir.display().to_string();
        d.editing_path = true;
        d.focus_path_edit = true;
    }
    false
}

fn filter_box(ui: &mut Ui, d: &mut FileDialog, filter_rect: Rect, p: Palette) -> bool {
    let filter_id = ui.make_persistent_id("dialog-filter-input");
    let has_focus = ui.ctx().memory(|m| m.focused() == Some(filter_id));
    let stroke = if has_focus { p.accent } else { p.line_strong() };
    ui.painter().rect(filter_rect, 3.0, p.bg, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);

    let hint = if d.mode == Mode::Folder {
        tr("dialog.filter_folders_hint", "Filter subfolders…")
    } else {
        tr("dialog.filter_hint", "Filter files in folder…")
    };
    let inner_rect = filter_rect.shrink2(vec2(8.0, 3.0));
    let mut now_focused = has_focus;
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect).layout(i18n::horizontal(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (icon_rect, _) = ui.allocate_exact_size(vec2(14.0, inner_rect.height().max(16.0)), Sense::hover());
        paint_search_icon(ui.painter(), icon_rect.center(), p.faint);
        let clear_w = if d.filter.is_empty() { 0.0 } else { 20.0 };
        let edit_w = (ui.available_width() - clear_w).max(32.0);
        let resp = ui.add(
            TextEdit::singleline(&mut d.filter)
                .id(filter_id)
                .frame(egui::Frame::NONE)
                .hint_text(hint.as_ref())
                .desired_width(edit_w),
        );
        if d.mode == Mode::OpenFiles && std::mem::take(&mut d.just_opened) && !cfg!(target_os = "android") {
            resp.request_focus();
        }
        if resp.changed() {
            d.focused_row = None;
            d.scroll_to_focused = false;
        }
        now_focused = resp.has_focus();
        if !d.filter.is_empty()
            && ui
                .add(egui::Button::new(RichText::new("×").size(13.0).color(p.dim)).frame(false))
                .on_hover_text(tr("dialog.clear_filter_tip", "Clear filter"))
                .clicked()
        {
            d.filter.clear();
            d.focused_row = None;
            d.scroll_to_focused = false;
        }
    });
    now_focused
}

fn handle_shortcuts(
    ui: &mut Ui,
    d: &mut FileDialog,
    outcome: &mut Outcome,
    path_submitted: bool,
    filter_has_focus: bool,
) {
    let any_focused = ui.ctx().memory(|m| m.focused().is_some());
    let ctrl_l = ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::L));
    if ctrl_l {
        d.path_text = d.dir.display().to_string();
        d.editing_path = true;
        d.focus_path_edit = true;
    }
    let alt_up = ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::ArrowUp));
    let bare_backspace = !any_focused && ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Backspace));
    if alt_up || bare_backspace {
        d.start_go_up(ui.ctx());
    }
    let typing_elsewhere = !filter_has_focus && any_focused;
    if !typing_elsewhere && !path_submitted {
        let (down, up, enter) = ui.ctx().input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, Key::Enter),
            )
        });
        if down {
            d.step_focus(1);
        }
        if up {
            d.step_focus(-1);
        }
        if enter {
            if d.focused_row.is_some() {
                *outcome = d.activate_focused_async(ui.ctx());
            } else if d.mode == Mode::Folder || !d.selected.is_empty() {
                *outcome = d.confirm();
            }
        }
    }
}

fn browser_card(ui: &mut Ui, d: &mut FileDialog, outcome: &mut Outcome, compact_list_height: Option<f32>) {
    let p = crate::theme::palette(ui);
    egui::Frame::new().fill(p.bg).stroke(Stroke::new(1.0, p.line)).corner_radius(3).inner_margin(Margin::ZERO).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            if let Some(list_h) = compact_list_height {
                let w = ui.available_width();
                ui.allocate_ui_with_layout(vec2(w, HEADER_H + list_h), egui::Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    list_pane(ui, d, outcome, w, list_h, true);
                });
            } else {
                let total_w = ui.available_width();
                let places_w = 152.0_f32.min((total_w * 0.25).max(120.0));
                let right_w = (total_w - places_w - 1.0).max(160.0);
                ui.allocate_ui_with_layout(vec2(total_w, DESKTOP_BROWSER_H), i18n::horizontal(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                    let card_top = ui.cursor().top();
                    let places_x = if i18n::is_rtl() { ui.cursor().max.x - places_w } else { ui.cursor().min.x };
                    let places_rect = Rect::from_min_size(pos2(places_x, card_top), vec2(places_w, DESKTOP_BROWSER_H));
                    ui.painter().rect_filled(places_rect, 0.0, p.surface);
                    place_column(ui, d, places_w, DESKTOP_BROWSER_H);
                    let div_x = if i18n::is_rtl() { places_rect.left() } else { places_rect.right() };
                    ui.painter().line_segment(
                        [pos2(div_x, card_top), pos2(div_x, card_top + DESKTOP_BROWSER_H)],
                        Stroke::new(1.0, p.line),
                    );
                    ui.add_space(1.0);
                    ui.allocate_ui_with_layout(
                        vec2(right_w, DESKTOP_BROWSER_H),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            list_pane(ui, d, outcome, right_w, DESKTOP_LIST_H, false);
                        },
                    );
                });
            }
        },
    );
}

/// Shortcuts to the home folder, user folders, and root/drives.
fn place_column(ui: &mut Ui, d: &mut FileDialog, width: f32, height: f32) {
    let p = crate::theme::palette(ui);
    let rtl = i18n::is_rtl();
    let home = places::home_dir();
    let mut target = None;
    ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let (hdr, _) = ui.allocate_exact_size(vec2(width, HEADER_H), Sense::hover());
        let hdr_pos =
            if rtl { pos2(hdr.right() - 12.0, hdr.center().y) } else { pos2(hdr.left() + 12.0, hdr.center().y) };
        let hdr_align = if rtl { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
        ui.painter().text(hdr_pos, hdr_align, tr("dialog.places", "PLACES"), egui::FontId::proportional(12.0), p.faint);
        for (name, path) in &d.places {
            let active = d.dir == *path;
            let row_rect_outer = ui.available_rect_before_wrap();
            let item_w = (row_rect_outer.width() - 8.0).max(40.0);
            let (_, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
            let rect = Rect::from_center_size(resp.rect.center(), vec2(item_w, 24.0));
            if active {
                ui.painter().rect_filled(rect, 3.0, p.row_active());
                let bar_x = if rtl { rect.right() - 2.0 } else { rect.left() };
                ui.painter().rect_filled(
                    Rect::from_min_size(pos2(bar_x, rect.top()), vec2(2.0, rect.height())),
                    0.0,
                    p.accent,
                );
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 3.0, p.row);
            }
            let icon_color = if active { p.accent_text } else { p.dim };
            let (icon_c, text_pos, align) = if rtl {
                (
                    pos2(rect.right() - 14.0, rect.center().y),
                    pos2(rect.right() - 28.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                )
            } else {
                (
                    pos2(rect.left() + 14.0, rect.center().y),
                    pos2(rect.left() + 28.0, rect.center().y),
                    Align2::LEFT_CENTER,
                )
            };
            if home.as_deref() == Some(path.as_path()) {
                paint_home_icon(ui.painter(), icon_c, icon_color);
            } else if path.parent().is_none() {
                paint_drive_icon(ui.painter(), icon_c, icon_color);
            } else {
                paint_folder_icon(ui.painter(), icon_c, icon_color);
            }
            ui.painter_at(rect).text(
                text_pos,
                align,
                name.as_str(),
                egui::FontId::proportional(12.5),
                if active { p.fg } else { p.dim },
            );
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                target = Some(path.clone());
            }
        }
    });
    if let Some(path) = target {
        d.start_go_to(path, ui.ctx());
    }
}

fn list_pane(ui: &mut Ui, d: &mut FileDialog, outcome: &mut Outcome, pane_w: f32, list_height: f32, compact: bool) {
    let p = crate::theme::palette(ui);
    let mut clicked = None;
    let show_size_col = !compact && d.mode != Mode::Folder;
    column_header(ui, pane_w, compact, show_size_col, p);
    let visible = d.visible_indices();
    let rows = visible.len();
    let row_h = if cfg!(target_os = "android") { 40.0 } else { 26.0 };
    if rows == 0 {
        empty_list(ui, d, pane_w, list_height, p);
        return;
    }
    let scroll_to_focused = std::mem::take(&mut d.scroll_to_focused);
    let mut missing_meta = Vec::new();
    ui.allocate_ui_with_layout(vec2(pane_w, list_height), egui::Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .id_salt("dialog-entries")
            .max_height(list_height)
            .min_scrolled_height(list_height)
            .auto_shrink([false, false])
            .show_rows(ui, row_h, rows, |ui, range| {
                let mut scrolled = false;
                let range_start = range.start;
                let first_row_top = ui.cursor().top();
                let stride = row_h + ui.spacing().item_spacing.y;
                for vis_idx in range {
                    let Some(&entry_idx) = visible.get(vis_idx) else { continue };
                    let Some(entry) = d.listing.entries.get(entry_idx) else { continue };
                    let meta = if compact {
                        places::Meta::default()
                    } else if let Some(cached) = d.meta.get(&entry.path).copied() {
                        cached
                    } else {
                        missing_meta.push(entry.path.clone());
                        places::Meta::default()
                    };
                    let focused = d.focused_row == Some(vis_idx);
                    if entry.is_dir {
                        let resp = row(
                            ui,
                            pane_w,
                            focused,
                            false,
                            true,
                            &format!("{}/", entry.name),
                            meta,
                            row_h,
                            compact,
                            show_size_col,
                            p,
                        );
                        if scroll_to_focused && focused {
                            resp.scroll_to_me(None);
                            scrolled = true;
                        }
                        if resp.clicked() {
                            clicked = Some(Click::Dir(entry.path.clone()));
                        }
                    } else if d.mode != Mode::Folder {
                        let picked =
                            d.selected.contains(&entry.path) || (d.mode == Mode::SaveFile && d.name == entry.name);
                        let resp = row(
                            ui,
                            pane_w,
                            focused,
                            picked,
                            false,
                            &entry.name,
                            meta,
                            row_h,
                            compact,
                            show_size_col,
                            p,
                        );
                        if scroll_to_focused && focused {
                            resp.scroll_to_me(None);
                            scrolled = true;
                        }
                        if resp.double_clicked() {
                            if !(d.mode == Mode::OpenFiles && d.selected.len() > 1 && !d.single_select) {
                                clicked = Some(Click::OpenFile(entry.path.clone()));
                            }
                        } else if resp.clicked() {
                            d.focused_row = Some(vis_idx);
                            clicked = Some(Click::File(entry.path.clone()));
                        }
                    }
                }
                if scroll_to_focused && !scrolled {
                    if let Some(target) = d.focused_row {
                        let y = first_row_top + (target as isize - range_start as isize) as f32 * stride;
                        let target_rect =
                            Rect::from_min_size(pos2(ui.min_rect().left(), y), vec2(pane_w.max(1.0), row_h));
                        ui.scroll_to_rect(target_rect, None);
                    }
                }
            });
    });
    if !compact {
        d.request_meta(missing_meta, ui.ctx());
    }
    match clicked {
        Some(Click::Dir(path)) => d.start_go_to(path, ui.ctx()),
        Some(Click::File(path)) => d.click_file(&path),
        Some(Click::OpenFile(path)) => {
            if d.mode == Mode::OpenFiles && (d.single_select || d.selected.len() <= 1) {
                d.selected = vec![path];
                *outcome = d.confirm();
            } else if d.mode != Mode::OpenFiles {
                d.click_file(&path);
            }
        }
        None => {}
    }
}

fn column_header(ui: &mut Ui, pane_w: f32, compact: bool, show_size_col: bool, p: Palette) {
    let rtl = i18n::is_rtl();
    let (hdr, _) = ui.allocate_exact_size(vec2(pane_w, HEADER_H), Sense::hover());
    ui.painter().rect_filled(hdr, 0.0, p.surface);
    ui.painter().line_segment([hdr.left_bottom(), hdr.right_bottom()], Stroke::new(1.0, p.line));
    let font = egui::FontId::proportional(12.0);
    let (name_pos, name_align) = if rtl {
        (pos2(hdr.right() - 32.0, hdr.center().y), Align2::RIGHT_CENTER)
    } else {
        (pos2(hdr.left() + 32.0, hdr.center().y), Align2::LEFT_CENTER)
    };
    ui.painter().text(name_pos, name_align, tr("dialog.col_name", "Name"), font.clone(), p.dim);
    if !compact {
        let (mod_pos, mod_align, size_pos, size_align) = if rtl {
            (
                pos2(hdr.left() + RIGHT_PAD, hdr.center().y),
                Align2::LEFT_CENTER,
                pos2(hdr.left() + RIGHT_PAD + MOD_COL_W + COL_GAP, hdr.center().y),
                Align2::LEFT_CENTER,
            )
        } else {
            (
                pos2(hdr.right() - RIGHT_PAD, hdr.center().y),
                Align2::RIGHT_CENTER,
                pos2(hdr.right() - RIGHT_PAD - MOD_COL_W - COL_GAP, hdr.center().y),
                Align2::RIGHT_CENTER,
            )
        };
        if show_size_col {
            ui.painter().text(size_pos, size_align, tr("dialog.col_size", "Size"), font.clone(), p.dim);
        }
        ui.painter().text(mod_pos, mod_align, tr("dialog.col_modified", "Modified (UTC)"), font, p.dim);
    }
}

fn empty_list(ui: &mut Ui, d: &FileDialog, pane_w: f32, list_height: f32, p: Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(pane_w, list_height), Sense::hover());
    let msg = if !d.filter.trim().is_empty() {
        tr("dialog.no_matches", "No matching entries.")
    } else if d.mode == Mode::Folder {
        tr("dialog.empty_subfolders", "No subfolders here.")
    } else {
        tr("dialog.empty_folder", "This folder is empty.")
    };
    let center = rect.center();
    paint_folder_icon(ui.painter(), pos2(center.x, center.y - 14.0), p.faint);
    ui.painter().text(
        pos2(center.x, center.y + 8.0),
        Align2::CENTER_CENTER,
        msg,
        egui::FontId::proportional(12.5),
        p.dim,
    );
}

fn footer(ui: &mut Ui, d: &mut FileDialog, outcome: &mut Outcome, compact: bool) {
    let p = crate::theme::palette(ui);
    if d.mode == Mode::SaveFile {
        ui.add_space(6.0);
        let invalid = !d.name.trim().is_empty() && super::validate_file_name(&d.name).is_err();
        let stroke = if d.overwrite.is_some() {
            p.warn()
        } else if invalid {
            p.danger()
        } else {
            p.line_strong()
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("dialog.name", "Name")).color(p.dim));
            egui::Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, stroke))
                .corner_radius(3)
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    let field =
                        ui.add(TextEdit::singleline(&mut d.name).frame(egui::Frame::NONE).desired_width(f32::INFINITY));
                    if std::mem::take(&mut d.just_opened) {
                        field.request_focus();
                    }
                    if field.changed() {
                        d.overwrite = None;
                        d.message = None;
                    }
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        *outcome = d.confirm();
                        if *outcome == Outcome::Pending {
                            field.request_focus();
                        }
                    }
                });
        });
        if !d.name.trim().is_empty() {
            if let Err(e) = super::validate_file_name(&d.name) {
                ui.label(RichText::new(e.message()).small().color(p.danger()));
            }
        }
    }
    ui.add_space(6.0);
    let mut hidden = d.show_hidden;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 22.0), i18n::horizontal(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        crate::window::settings::toggle(ui, &mut hidden);
        ui.label(RichText::new(tr("dialog.show_hidden", "Show hidden files")).small().color(p.dim));
        if let Some(ext) = d.extension_filter.as_deref() {
            let label = if d.extension_filter_active {
                tr("dialog.filter_ext_only", "{ext} only").replace("{ext}", &format!(".{ext}"))
            } else {
                tr("dialog.filter_all_files", "All files").into_owned()
            };
            let fill = if d.extension_filter_active { p.row_active() } else { p.surface };
            let stroke = if d.extension_filter_active { p.accent } else { p.line };
            let color = if d.extension_filter_active { p.accent_text } else { p.dim };
            if ui
                .add(
                    egui::Button::new(RichText::new(label).small().color(color))
                        .fill(fill)
                        .stroke(Stroke::new(1.0, stroke))
                        .corner_radius(3),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                d.extension_filter_active = !d.extension_filter_active;
                d.focused_row = None;
            }
        }
        if !compact {
            ui.with_layout(i18n::opposite_horizontal(Align::Center), |ui| {
                footer_summary(ui, d, p);
            });
        }
    });
    d.set_show_hidden_async(hidden, ui.ctx());
    if let Some((path, _)) = &d.overwrite {
        let prompt =
            tr("dialog.exists_replace", "{path} exists. Replace it?").replace("{path}", &path.display().to_string());
        crate::panels::banner::notice(ui, crate::panels::banner::Tone::Warn, &prompt, |_| {});
    }
    if let Some(message) = &d.message {
        ui.add_space(4.0);
        ui.label(RichText::new(message.clone()).small().color(p.dim));
    }
    let hint =
        if compact { std::borrow::Cow::Borrowed("") } else { tr("dialog.hint", "Double-click opens · Esc cancels") };
    crate::panels::modal::footer(ui, &hint, |ui| {
        let open_multi = tr("dialog.open_count", "Open {count}").replace("{count}", &d.selected.len().to_string());
        let ok = if d.overwrite.is_some() {
            tr("dialog.replace", "Replace")
        } else if let Some(custom) = &d.confirm_label {
            std::borrow::Cow::Borrowed(custom.as_str())
        } else {
            match d.mode {
                Mode::OpenFiles if d.selected.len() > 1 => std::borrow::Cow::Owned(open_multi),
                Mode::OpenFiles => tr("dialog.open", "Open"),
                Mode::SaveFile => tr("dialog.save", "Save"),
                Mode::Folder => tr("dialog.choose_folder", "Choose this folder"),
            }
        };
        use crate::panels::modal::{destructive, plain, primary};
        let confirmed = if d.overwrite.is_some() { destructive(ui, &ok) } else { primary(ui, &ok) };
        if confirmed {
            *outcome = d.confirm();
        }
        if plain(ui, &tr("dialog.cancel", "Cancel")) {
            *outcome = Outcome::Cancelled;
        }
    });
}

fn footer_summary(ui: &mut Ui, d: &FileDialog, p: Palette) {
    if d.is_loading() {
        ui.label(RichText::new(tr("dialog.loading", "Loading…")).small().color(p.dim));
    } else if d.mode == Mode::Folder {
        let folder_name =
            d.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.dir.display().to_string());
        if i18n::is_rtl() {
            ui.label(RichText::new(tr("dialog.folder_selected", "Folder:")).small().color(p.faint));
            ui.label(RichText::new(folder_name).small().strong().color(p.fg));
        } else {
            ui.label(RichText::new(folder_name).small().strong().color(p.fg));
            ui.label(RichText::new(tr("dialog.folder_selected", "Folder:")).small().color(p.faint));
        }
    } else if d.mode == Mode::OpenFiles && !d.selected.is_empty() {
        let text = if d.selected.len() == 1 {
            d.selected[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| d.selected[0].display().to_string())
        } else {
            tr("dialog.selected_count", "{count} selected").replace("{count}", &d.selected.len().to_string())
        };
        ui.label(RichText::new(text).small().color(p.dim));
    }
}

/// One list row: painted icon, full-width flat selection highlight, and pixel-aligned size/modified columns.
#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut Ui,
    pane_w: f32,
    focused: bool,
    picked: bool,
    is_dir: bool,
    name: &str,
    meta: places::Meta,
    row_h: f32,
    compact: bool,
    show_size_col: bool,
    p: Palette,
) -> egui::Response {
    let rtl = i18n::is_rtl();
    let (rect, resp) = ui.allocate_exact_size(vec2(pane_w, row_h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if picked {
        ui.painter().rect_filled(rect, 0.0, p.row_active());
        let bar_x = if rtl { rect.right() - 2.0 } else { rect.left() };
        ui.painter().rect_filled(Rect::from_min_size(pos2(bar_x, rect.top()), vec2(2.0, rect.height())), 0.0, p.accent);
    } else if focused {
        ui.painter().rect_filled(rect, 0.0, p.row);
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, p.accent), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, p.row);
    }
    let icon_c =
        if rtl { pos2(rect.right() - 16.0, rect.center().y) } else { pos2(rect.left() + 16.0, rect.center().y) };
    if is_dir {
        paint_folder_icon(ui.painter(), icon_c, if picked || focused { p.accent_text } else { p.info() });
    } else if name.to_ascii_lowercase().ends_with(".dpx") {
        ui.painter().text(icon_c, Align2::CENTER_CENTER, "DPX", egui::FontId::monospace(11.0), p.accent_text);
    } else {
        paint_file_icon(ui.painter(), icon_c, if picked || focused { p.fg } else { p.faint });
    }
    let cols_w = if compact {
        0.0
    } else {
        RIGHT_PAD + MOD_COL_W + if show_size_col { COL_GAP + SIZE_COL_W } else { 0.0 } + 8.0
    };
    let (name_clip, name_pos, name_align) = if rtl {
        let left = (rect.left() + cols_w).min(rect.right() - 32.0);
        (
            Rect::from_min_max(pos2(left, rect.top()), rect.max),
            pos2(rect.right() - 32.0, rect.center().y),
            Align2::RIGHT_CENTER,
        )
    } else {
        let right = (rect.right() - cols_w).max(rect.left() + 32.0);
        (
            Rect::from_min_max(rect.min, pos2(right, rect.bottom())),
            pos2(rect.left() + 32.0, rect.center().y),
            Align2::LEFT_CENTER,
        )
    };
    ui.painter_at(name_clip).text(
        name_pos,
        name_align,
        name,
        egui::FontId::proportional(12.5),
        if picked || focused { p.fg } else { p.dim },
    );
    if !compact {
        let meta_font = egui::FontId::monospace(12.0);
        if show_size_col {
            if let Some(bytes) = meta.size {
                let (pos, align) = if rtl {
                    (pos2(rect.left() + RIGHT_PAD + MOD_COL_W + COL_GAP, rect.center().y), Align2::LEFT_CENTER)
                } else {
                    (pos2(rect.right() - RIGHT_PAD - MOD_COL_W - COL_GAP, rect.center().y), Align2::RIGHT_CENTER)
                };
                ui.painter().text(pos, align, places::format_size(bytes), meta_font.clone(), p.faint);
            }
        }
        if let Some(secs) = meta.modified {
            let (pos, align) = if rtl {
                (pos2(rect.left() + RIGHT_PAD, rect.center().y), Align2::LEFT_CENTER)
            } else {
                (pos2(rect.right() - RIGHT_PAD, rect.center().y), Align2::RIGHT_CENTER)
            };
            ui.painter().text(pos, align, places::format_modified(secs), meta_font, p.faint);
        }
    }
    resp
}

fn paint_up_arrow(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.5, color);
    painter.line_segment([pos2(c.x, c.y + 4.5), pos2(c.x, c.y - 4.5)], s);
    painter.line_segment([pos2(c.x - 4.0, c.y - 0.5), pos2(c.x, c.y - 4.5)], s);
    painter.line_segment([pos2(c.x + 4.0, c.y - 0.5), pos2(c.x, c.y - 4.5)], s);
}

fn paint_search_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.2, color);
    painter.circle_stroke(pos2(c.x - 1.5, c.y - 1.5), 3.8, s);
    painter.line_segment([pos2(c.x + 1.3, c.y + 1.3), pos2(c.x + 4.5, c.y + 4.5)], s);
}

fn paint_edit_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.2, color);
    painter.line_segment([pos2(c.x - 4.0, c.y + 4.0), pos2(c.x + 2.5, c.y - 2.5)], s);
    painter.line_segment([pos2(c.x + 2.5, c.y - 2.5), pos2(c.x + 4.0, c.y - 1.0)], s);
    painter.line_segment([pos2(c.x + 4.0, c.y - 1.0), pos2(c.x - 2.5, c.y + 5.0)], s);
    painter.line_segment([pos2(c.x - 4.0, c.y + 4.0), pos2(c.x - 2.5, c.y + 5.0)], s);
}

fn paint_home_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.2, color);
    painter.line_segment([pos2(c.x - 5.0, c.y), pos2(c.x, c.y - 4.5)], s);
    painter.line_segment([pos2(c.x, c.y - 4.5), pos2(c.x + 5.0, c.y)], s);
    painter.rect_stroke(
        Rect::from_min_max(pos2(c.x - 3.5, c.y), pos2(c.x + 3.5, c.y + 5.0)),
        0.0,
        s,
        egui::StrokeKind::Inside,
    );
}

fn paint_drive_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.2, color);
    painter.rect_stroke(Rect::from_center_size(c, vec2(11.0, 8.0)), 1.5, s, egui::StrokeKind::Inside);
    painter.line_segment([pos2(c.x - 2.5, c.y + 1.5), pos2(c.x + 2.5, c.y + 1.5)], s);
}

fn paint_folder_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.2, color);
    painter.rect_stroke(
        Rect::from_min_max(pos2(c.x - 5.5, c.y - 2.0), pos2(c.x + 5.5, c.y + 4.5)),
        1.0,
        s,
        egui::StrokeKind::Inside,
    );
    painter.line_segment([pos2(c.x - 5.0, c.y - 2.0), pos2(c.x - 4.0, c.y - 4.5)], s);
    painter.line_segment([pos2(c.x - 4.0, c.y - 4.5), pos2(c.x - 0.5, c.y - 4.5)], s);
    painter.line_segment([pos2(c.x - 0.5, c.y - 4.5), pos2(c.x + 1.0, c.y - 2.0)], s);
}

fn paint_file_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let s = Stroke::new(1.1, color);
    painter.rect_stroke(Rect::from_center_size(c, vec2(8.5, 10.5)), 1.0, s, egui::StrokeKind::Inside);
    painter.line_segment([pos2(c.x - 2.2, c.y - 1.5), pos2(c.x + 2.2, c.y - 1.5)], s);
    painter.line_segment([pos2(c.x - 2.2, c.y + 1.5), pos2(c.x + 2.2, c.y + 1.5)], s);
}
