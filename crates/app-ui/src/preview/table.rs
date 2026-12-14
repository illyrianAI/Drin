//! Interactive virtualised table for CSV/TSV (`IndexedCsv`) and extension `Table` previews:
//! column sorting, global & per-column filtering, draggable widths, quick stats, jump-to-source,
//! and lossless inline cell editing.

mod state;

use super::PreviewOutcome;
use crate::{i18n::tr, theme};
use egui::{
    pos2, vec2, Align2, CursorIcon, FontId, Key, Modifiers, Rect, RichText, ScrollArea, Sense, Shape, Stroke,
    TextStyle, Ui, UiBuilder,
};
use formats::{indexed_csv::IndexedCsv, Table};
use state::{parse_number, state_id, CellEdit, TableData, TableViewState};

const NUM_COL_W: f32 = 44.0;
const HEADER_H: f32 = 24.0;
const ROW_H: f32 = 22.0;

#[derive(Clone, Copy, Default)]
pub(super) struct TableSync {
    pub split_mode: bool,
    pub active_row: Option<usize>,
    pub scroll_to_row: Option<(usize, bool)>,
    pub scroll_ratio: Option<f32>,
}

pub(super) struct TableShowResult {
    pub outcome: PreviewOutcome,
    pub scroll_y: f32,
    pub max_y: f32,
    pub top_byte: Option<usize>,
}

pub(super) fn forget(ctx: &egui::Context, uid: u64) {
    state::forget(ctx, uid);
}

pub(super) fn release_cached_in(data: &mut egui::util::IdTypeMap, uid: u64) -> usize {
    state::release_cached_in(data, uid)
}

#[cfg(test)]
pub(super) fn has_visible_rows(ctx: &egui::Context, uid: u64) -> bool {
    ctx.data(|d| d.get_temp::<TableViewState>(state_id(uid)).is_some_and(|st| st.visible_rows.is_some()))
}

#[cfg(test)]
pub(super) fn seed_filter_and_sort(ctx: &egui::Context, uid: u64, filter: &str, sort: (usize, bool)) {
    let id = state_id(uid);
    ctx.data_mut(|d| {
        let mut st = d.remove_temp::<TableViewState>(id).unwrap_or_default();
        st.filter_text = filter.to_owned();
        st.sort = Some(sort);
        d.insert_temp(id, st);
    });
}

#[cfg(test)]
fn show_indexed(
    ui: &mut Ui,
    uid: u64,
    revision: u64,
    csv: &IndexedCsv,
    source_current: bool,
    max_rows: Option<usize>,
) -> PreviewOutcome {
    show_indexed_synced(ui, uid, revision, csv, source_current, max_rows, TableSync::default()).outcome
}

pub(super) fn show_indexed_synced(
    ui: &mut Ui,
    uid: u64,
    revision: u64,
    csv: &IndexedCsv,
    source_current: bool,
    max_rows: Option<usize>,
    sync: TableSync,
) -> TableShowResult {
    show_data(ui, uid, revision, TableData::Indexed(csv), source_current, max_rows, sync)
}

#[cfg(test)]
fn show_table(ui: &mut Ui, uid: u64, revision: u64, table: &Table) -> PreviewOutcome {
    show_table_synced(ui, uid, revision, table, TableSync::default()).outcome
}

pub(super) fn show_table_synced(
    ui: &mut Ui,
    uid: u64,
    revision: u64,
    table: &Table,
    sync: TableSync,
) -> TableShowResult {
    show_data(ui, uid, revision, TableData::Owned(table), false, None, sync)
}

fn show_data(
    ui: &mut Ui,
    uid: u64,
    revision: u64,
    data: TableData<'_>,
    source_current: bool,
    max_rows: Option<usize>,
    sync: TableSync,
) -> TableShowResult {
    let p = theme::palette(ui);
    let cols = data.columns();
    if cols == 0 {
        ui.label(RichText::new(tr("preview.table.empty", "Empty table")).color(p.dim));
        return TableShowResult { outcome: PreviewOutcome::default(), scroll_y: 0.0, max_y: 0.0, top_byte: None };
    }
    let total_rows = data.total_rows();
    let row_cap = max_rows.map_or(total_rows, |m| total_rows.min(m));

    if data.truncated() || row_cap < total_rows {
        let notice = if data.truncated() {
            tr("preview.table.truncated_bytes", "Showing the first {count} rows (read from the first 4 MB).")
                .replace("{count}", &row_cap.to_string())
        } else {
            tr("preview.table.truncated_rows", "Showing the first {count} of {total} rows.")
                .replace("{count}", &row_cap.to_string())
                .replace("{total}", &total_rows.to_string())
        };
        egui::Frame::new()
            .fill(p.info().gamma_multiply(0.14))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(notice).small().color(p.info()));
            });
        ui.add_space(4.0);
    }

    let id = state_id(uid);
    let mut st = ui.data_mut(|d| d.remove_temp::<TableViewState>(id)).unwrap_or_default();
    st.prepare(revision, data, row_cap);
    if !source_current {
        // The last good model can still be displayed during debounce, with its old revision.
        // Pending edits point at byte ranges in that old document.
        st.editing = None;
    }

    let shown_rows = st.display_len(row_cap);
    draw_toolbar(ui, uid, data, cols, row_cap, shown_rows, &mut st, &p);
    ui.add_space(4.0);

    let body_font = TextStyle::Body.resolve(ui.style());
    let mono_font = FontId::monospace(body_font.size);
    let small_mono = FontId::monospace(12.0);
    let row_h = (ui.text_style_height(&TextStyle::Body) + 6.0).max(ROW_H).ceil();
    let header_h = (row_h + 2.0).max(HEADER_H);
    let num_color = crate::highlight::color(formats::syntax::Kind::Number, p.is_dark());
    let total_w = st.total_width(NUM_COL_W).max(ui.available_width());
    let mut outcome = PreviewOutcome::default();

    let empty_notice_h = 32.0;
    let content_h = header_h + if shown_rows == 0 { empty_notice_h } else { shown_rows as f32 * row_h };
    let avail_h = ui.available_height();
    let max_y = (content_h - avail_h).max(0.0);
    let mut area = ScrollArea::both().id_salt(("csv-table-scroll", uid)).auto_shrink([false, false]);
    if let Some((target_row, ensure_visible)) = sync.scroll_to_row {
        if let Some(display_idx) = st.display_idx_of(target_row, row_cap) {
            let row_y = display_idx as f32 * row_h;
            let body_h = (avail_h - header_h).max(row_h);
            if ensure_visible {
                let cur_y = st
                    .scroll_id
                    .and_then(|sid| egui::scroll_area::State::load(ui.ctx(), sid))
                    .map_or(0.0, |s| s.clamped_offset().y);
                if row_y < cur_y || row_y + row_h > cur_y + body_h {
                    area = area.vertical_scroll_offset(((row_y - body_h * 0.35).max(0.0)).min(max_y));
                }
            } else {
                area = area.vertical_scroll_offset(row_y.min(max_y));
            }
        }
    } else if let Some(ratio) = sync.scroll_ratio {
        if max_y > 0.0 {
            area = area.vertical_scroll_offset(ratio.clamp(0.0, 1.0) * max_y);
        }
    }

    let scroll = area.show_viewport(ui, |ui, viewport| {
        let origin = ui.max_rect().min;
        ui.set_min_size(vec2(total_w, content_h));

        let visible_cols = st.visible_cols(viewport.left() - NUM_COL_W, viewport.right() - NUM_COL_W);
        let header_rect = Rect::from_min_size(pos2(origin.x, origin.y + viewport.top()), vec2(total_w, header_h));
        let mut body_clip = ui.clip_rect();
        body_clip.min.y = body_clip.min.y.max(header_rect.bottom());

        if shown_rows == 0 {
            let notice = if row_cap == 0 {
                tr("preview.table.header_only", "Empty table · header only")
            } else {
                tr("preview.table.no_matches", "No matching rows")
            };
            let notice_pos = pos2(origin.x + viewport.left() + 8.0, header_rect.bottom() + 8.0);
            ui.painter_at(body_clip).text(
                notice_pos,
                Align2::LEFT_TOP,
                notice.as_ref(),
                FontId::proportional(12.0),
                p.faint,
            );
        } else {
            let first_row = (viewport.top() / row_h).floor() as usize;
            let last_row = (((viewport.bottom() - header_h).max(0.0)) / row_h).ceil() as usize;
            let last_row = last_row.min(shown_rows);

            let visible_rows = first_row..last_row;
            let offscreen_row = st
                .editing
                .as_ref()
                .and_then(|edit| st.display_idx_of(edit.data_row, row_cap))
                .filter(|idx| !visible_rows.contains(idx));
            for display_idx in visible_rows.chain(offscreen_row) {
                let data_row = st.data_row_at(display_idx);
                let row_top = origin.y + header_h + display_idx as f32 * row_h;
                let row_rect = Rect::from_min_size(pos2(origin.x, row_top), vec2(total_w, row_h));
                if offscreen_row == Some(display_idx) {
                    if let Some(edit) = &st.editing {
                        let x = row_rect.left() + NUM_COL_W + st.col_offset(edit.col);
                        let width = st.col_widths.get(edit.col).copied().unwrap_or(130.);
                        let cell = Rect::from_min_size(pos2(x, row_top), vec2(width, row_h));
                        draw_cell_editor(ui, cell, body_clip, data, &mut st, &mut outcome, &p);
                    }
                    continue;
                }
                if sync.split_mode && sync.active_row == Some(data_row) {
                    ui.painter_at(body_clip).rect_filled(row_rect, 0.0, p.row);
                    let bar = Rect::from_min_size(pos2(row_rect.left(), row_rect.top() + 1.0), vec2(2.0, row_h - 2.0));
                    let bar_clip = bar.intersect(body_clip);
                    if bar_clip.is_positive() {
                        ui.painter_at(bar_clip).rect_filled(bar, 1.0, p.accent);
                    }
                } else if display_idx % 2 == 1 {
                    ui.painter_at(body_clip).rect_filled(row_rect, 0.0, p.surface);
                }
                let nr_full = Rect::from_min_size(row_rect.min, vec2(NUM_COL_W, row_h));
                let nr = nr_full.shrink2(vec2(6.0, 0.0));
                let nr_clip = nr.intersect(body_clip);
                if nr_clip.is_positive() {
                    ui.painter_at(nr_clip).text(
                        pos2(nr.right(), nr.center().y),
                        Align2::RIGHT_CENTER,
                        (data_row + 1).to_string(),
                        small_mono.clone(),
                        p.faint,
                    );
                }
                let nr_hit = nr_full.intersect(body_clip);
                if sync.split_mode && source_current && nr_hit.width() > 2.0 && nr_hit.height() > 2.0 {
                    if let Some(csv) = data.indexed() {
                        let row_resp = ui.interact(nr_hit, ui.scope_id().with(("row-num", data_row)), Sense::click());
                        if row_resp.clicked() {
                            if let Some(r) = csv.row_source_range(data_row) {
                                outcome.jump =
                                    Some(if ui.input(|i| i.modifiers.command) { r } else { r.start..r.start });
                            }
                        }
                    }
                }

                // Keep the focused draft participating even if its column scrolls offscreen.
                let offscreen_editor = st
                    .editing
                    .as_ref()
                    .and_then(|e| (e.data_row == data_row && !visible_cols.contains(&e.col)).then_some(e.col));
                for col in visible_cols.clone().chain(offscreen_editor) {
                    let x = row_rect.left() + NUM_COL_W + st.col_offset(col);
                    let col_w = st.col_widths.get(col).copied().unwrap_or(130.0);
                    let cell_rect = Rect::from_min_size(pos2(x, row_rect.top()), vec2(col_w, row_h));
                    let cr = cell_rect.shrink2(vec2(6.0, 0.0));
                    let visible_cell = cell_rect.intersect(body_clip);

                    let editing_this = st.editing.as_ref().is_some_and(|e| e.data_row == data_row && e.col == col);
                    if editing_this {
                        draw_cell_editor(ui, cell_rect, body_clip, data, &mut st, &mut outcome, &p);
                        continue;
                    }

                    if !visible_cell.is_positive() {
                        continue;
                    }
                    let val = data.cell(data_row, col);
                    let cr_clip = cr.intersect(body_clip);
                    if !val.is_empty() && cr_clip.is_positive() {
                        let display = single_line_cell(val);
                        if parse_number(val).is_some() {
                            ui.painter_at(cr_clip).text(
                                pos2(cr.right(), cr.center().y),
                                Align2::RIGHT_CENTER,
                                display.as_ref(),
                                mono_font.clone(),
                                num_color,
                            );
                        } else {
                            ui.painter_at(cr_clip).text(
                                pos2(cr.left(), cr.center().y),
                                Align2::LEFT_CENTER,
                                display.as_ref(),
                                body_font.clone(),
                                p.fg,
                            );
                        }
                    }

                    if visible_cell.width() <= 2.0 || visible_cell.height() <= 2.0 {
                        continue;
                    }
                    let resp = ui.interact(visible_cell, ui.scope_id().with(("cell", data_row, col)), Sense::click());
                    if resp.hovered() && source_current && data.indexed().is_some() {
                        ui.painter_at(body_clip).rect_stroke(
                            cell_rect.shrink(0.5),
                            0.0,
                            Stroke::new(1.0, p.line),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if resp.double_clicked() && source_current && data.indexed().is_some() {
                        st.editing = Some(CellEdit { data_row, col, draft: val.to_owned(), focus_needed: true });
                    } else if resp.clicked() {
                        st.selected_col = Some(col);
                        if source_current {
                            if let Some(csv) = data.indexed() {
                                if ui.input(|i| i.modifiers.command) {
                                    outcome.jump = csv.cell_source_range(data_row, col);
                                } else if sync.split_mode {
                                    outcome.jump = csv
                                        .cell_source_range(data_row, col)
                                        .or_else(|| csv.row_source_range(data_row))
                                        .map(|r| r.start..r.start);
                                }
                            }
                        }
                    }
                    resp.context_menu(|ui| {
                        if ui.button(tr("preview.table.copy_cell", "Copy cell").as_ref()).clicked() {
                            ui.ctx().copy_text(val.to_owned());
                            ui.close();
                        }
                        if ui.button(tr("preview.table.copy_row", "Copy row").as_ref()).clicked() {
                            let sep = data.indexed().map_or(',', |c| char::from(c.delimiter()));
                            let row_text: String =
                                (0..cols).map(|c| data.cell(data_row, c)).collect::<Vec<_>>().join(&sep.to_string());
                            ui.ctx().copy_text(row_text);
                            ui.close();
                        }
                        if source_current {
                            if let Some(csv) = data.indexed() {
                                if ui.button(tr("preview.table.edit_cell", "Edit cell").as_ref()).clicked() {
                                    st.editing =
                                        Some(CellEdit { data_row, col, draft: val.to_owned(), focus_needed: true });
                                    ui.close();
                                }
                                if let Some(range) = csv.cell_source_range(data_row, col) {
                                    if ui.button(tr("preview.go_to_source", "Go to source").as_ref()).clicked() {
                                        outcome.jump = Some(range);
                                        ui.close();
                                    }
                                }
                            }
                        }
                    });
                }
            }
        }

        let mut hdr_ui =
            ui.new_child(UiBuilder::new().scope_id(ui.scope_id().with("csv-table-header")).max_rect(header_rect));
        hdr_ui.painter().rect_filled(header_rect, 0.0, p.bg);
        draw_header(&mut hdr_ui, header_rect, header_h, data, visible_cols, &body_font, &small_mono, &mut st, &p);

        if viewport.top() > (content_h - viewport.height()).max(0.0) + 1.0
            || viewport.left() > (total_w - viewport.width()).max(0.0) + 1.0
        {
            ui.request_repaint();
        }
    });
    st.scroll_id = Some(scroll.id);
    let scroll_y = scroll.state.clamped_offset().y;
    let actual_max_y = (scroll.content_size.y - scroll.inner_rect.height()).max(0.0);
    let top_byte = if shown_rows == 0 {
        None
    } else {
        let top_display = ((scroll_y / row_h).floor() as usize).min(shown_rows - 1);
        let top_data_row = st.data_row_at(top_display);
        data.indexed().and_then(|csv| csv.row_source_range(top_data_row)).map(|r| r.start)
    };
    // Move the state back only after looking up the source byte. Cloning here copies every sorted row.
    ui.data_mut(|d| d.insert_temp(id, st));
    TableShowResult { outcome, scroll_y, max_y: actual_max_y, top_byte }
}

#[allow(clippy::too_many_arguments)]
fn draw_toolbar(
    ui: &mut Ui,
    uid: u64,
    data: TableData<'_>,
    cols: usize,
    row_cap: usize,
    shown_rows: usize,
    st: &mut TableViewState,
    p: &theme::Palette,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add(
            egui::TextEdit::singleline(&mut st.filter_text)
                .hint_text(tr("preview.table.filter_hint", "Filter rows…").as_ref())
                .desired_width(140.0),
        );
        let all_cols = tr("preview.table.all_columns", "All columns");
        let col_label = |c: usize| {
            let h = data.header(c);
            if h.is_empty() {
                tr("preview.table.col_num", "Col {n}").replace("{n}", &(c + 1).to_string())
            } else {
                h.to_owned()
            }
        };
        let scope_label = match st.filter_col {
            None => all_cols.clone().into_owned(),
            Some(c) => col_label(c),
        };
        egui::ComboBox::from_id_salt(("csv-filter-col", uid)).width(110.0).selected_text(scope_label).show_ui(
            ui,
            |ui| {
                ui.selectable_value(&mut st.filter_col, None, all_cols.as_ref());
                for c in 0..cols.min(256) {
                    ui.selectable_value(&mut st.filter_col, Some(c), col_label(c));
                }
            },
        );
        if (!st.filter_text.is_empty() || st.sort.is_some())
            && ui.small_button(tr("preview.table.reset", "Reset").as_ref()).clicked()
        {
            st.filter_text.clear();
            st.filter_col = None;
            st.sort = None;
        }
        let count_label = if shown_rows == row_cap {
            tr("preview.table.rows_count", "{count} rows").replace("{count}", &row_cap.to_string())
        } else {
            tr("preview.table.rows_filtered", "{shown} / {total} rows")
                .replace("{shown}", &shown_rows.to_string())
                .replace("{total}", &row_cap.to_string())
        };
        ui.label(RichText::new(count_label).small().monospace().color(p.dim));
        if !st.stats_text.is_empty() {
            ui.label(RichText::new(&st.stats_text).small().color(p.faint));
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_header(
    ui: &mut Ui,
    hdr_rect: Rect,
    header_h: f32,
    data: TableData<'_>,
    visible_cols: std::ops::Range<usize>,
    body_font: &FontId,
    small_mono: &FontId,
    st: &mut TableViewState,
    p: &theme::Palette,
) {
    let nr = Rect::from_min_size(hdr_rect.min, vec2(NUM_COL_W, header_h)).shrink2(vec2(6.0, 0.0));
    ui.painter_at(nr).text(pos2(nr.right(), nr.center().y), Align2::RIGHT_CENTER, "#", small_mono.clone(), p.faint);

    let mut x = hdr_rect.left() + NUM_COL_W + st.col_offset(visible_cols.start);
    for col in visible_cols {
        let col_w = st.col_widths.get(col).copied().unwrap_or(130.0);
        let cell_rect = Rect::from_min_size(pos2(x, hdr_rect.top()), vec2(col_w, header_h));
        x += col_w;

        let resize_rect = Rect::from_min_max(
            pos2(cell_rect.right() - 4.0, cell_rect.top()),
            pos2(cell_rect.right() + 2.0, cell_rect.bottom()),
        );
        let resize_resp = ui.interact(resize_rect, ui.scope_id().with(("col-resize", col)), Sense::drag());
        if resize_resp.hovered() || resize_resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resize_resp.dragged() {
            st.clamp_col_width(col, col_w + resize_resp.drag_delta().x);
        }

        let hit_rect = Rect::from_min_max(
            cell_rect.min,
            pos2((cell_rect.right() - 4.0).max(cell_rect.left()), cell_rect.bottom()),
        );
        let resp = ui.interact(hit_rect, ui.scope_id().with(("col-hdr", col)), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(cell_rect, 2.0, p.row);
        }
        if resp.clicked() {
            st.selected_col = Some(col);
            st.sort = match st.sort {
                Some((c, true)) if c == col => Some((col, false)),
                Some((c, false)) if c == col => None,
                _ => Some((col, true)),
            };
        }

        let sorted = st.sort.filter(|(c, _)| *c == col).map(|(_, asc)| asc);
        let text_pad_right = if sorted.is_some() { 16.0 } else { 6.0 };
        let cr = Rect::from_min_max(
            pos2(cell_rect.left() + 6.0, cell_rect.top()),
            pos2((cell_rect.right() - text_pad_right).max(cell_rect.left() + 8.0), cell_rect.bottom()),
        );
        let text = data.header(col);
        if !text.is_empty() {
            let display = single_line_cell(text);
            ui.painter_at(cr).text(
                pos2(cr.left(), cr.center().y),
                Align2::LEFT_CENTER,
                display.as_ref(),
                body_font.clone(),
                if sorted.is_some() { p.accent_text } else { p.fg },
            );
        }
        if let Some(asc) = sorted {
            let tc = pos2(cell_rect.right() - 10.0, cell_rect.center().y);
            let pts = if asc {
                [tc + vec2(-3.5, 2.0), tc + vec2(3.5, 2.0), tc + vec2(0.0, -2.5)]
            } else {
                [tc + vec2(-3.5, -2.0), tc + vec2(3.5, -2.0), tc + vec2(0.0, 2.5)]
            };
            ui.painter().add(Shape::convex_polygon(pts.to_vec(), p.accent_text, Stroke::NONE));
        }
        ui.painter().line_segment(
            [pos2(cell_rect.right(), cell_rect.top() + 4.0), pos2(cell_rect.right(), cell_rect.bottom() - 4.0)],
            Stroke::new(1.0, p.line),
        );
    }
    ui.painter().line_segment([hdr_rect.left_bottom(), hdr_rect.right_bottom()], Stroke::new(1.0, p.line));
}

#[allow(clippy::too_many_arguments)]
fn draw_cell_editor(
    ui: &mut Ui,
    cell_rect: Rect,
    body_clip: Rect,
    data: TableData<'_>,
    st: &mut TableViewState,
    outcome: &mut PreviewOutcome,
    p: &theme::Palette,
) {
    let Some(edit) = st.editing.as_mut() else {
        return;
    };
    let mut commit = false;
    let mut cancel = false;
    let mut child = ui.new_child(UiBuilder::new().max_rect(cell_rect.shrink(1.0)));
    child.set_clip_rect(child.clip_rect().intersect(body_clip));
    let resp = child.add(
        egui::TextEdit::singleline(&mut edit.draft)
            .id(ui.scope_id().with(("csv-edit", edit.data_row, edit.col)))
            .desired_width(cell_rect.width() - 4.0)
            .text_color(p.fg),
    );
    if std::mem::take(&mut edit.focus_needed) {
        resp.request_focus();
    }
    // Single-line TextEdit surrenders focus on Enter before returning, so check Enter/Escape on
    // `has_focus() || lost_focus()` before treating `lost_focus()` as an outside-click cancel.
    let active = resp.has_focus() || resp.lost_focus();
    let enter_pressed = child.input(|i| i.key_pressed(Key::Enter) && i.modifiers == Modifiers::NONE);
    let esc_pressed = active && child.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    if active && enter_pressed {
        commit = true;
    } else if resp.lost_focus() || esc_pressed {
        cancel = true;
    }
    if commit {
        let edit = st.editing.take();
        if let (Some(edit), Some(csv)) = (edit, data.indexed()) {
            outcome.patch = csv.edit_cell_patch(edit.data_row, edit.col, &edit.draft);
        }
    } else if cancel {
        st.editing = None;
    }
}

fn single_line_cell(val: &str) -> std::borrow::Cow<'_, str> {
    if !val.contains(['\r', '\n']) {
        return std::borrow::Cow::Borrowed(val);
    }
    let mut out = String::with_capacity(val.len());
    let mut chars = val.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\\n");
            }
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Pos2, RawInput};

    #[test]
    fn fifty_thousand_row_table_virtualizes_only_visible_rows_within_tight_heap() {
        let _serial = perfkit::serial();
        let headers = vec!["id".into(), "name".into(), "score".into()];
        let rows: Vec<Vec<String>> = (0..50_000).map(|i| vec![i.to_string(), "row".into(), "42.5".into()]).collect();
        let table = Table { headers, rows, truncated: true, columns: 3 };
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let run_frame = || {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show_table(ui, 1, 1, &table);
            });
            out.textures_delta.clear();
        };
        run_frame();
        let ((), stats) = perfkit::measure(run_frame);
        assert!(stats.peak_extra < 2 * 1024 * 1024, "50k table frame peaked at {} bytes", stats.peak_extra);
    }

    #[test]
    fn indexed_csv_sort_filter_and_double_click_cell_edit_patch_correct_source_row() {
        let src = "name,score\nalice,10\nbob,30\ncarol,20\n";
        let csv = formats::indexed_csv::build(src, b',').unwrap();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);

        let id = state_id(7);
        ctx.data_mut(|d| {
            let mut st = TableViewState::default();
            st.sort = Some((1, false)); // descending by score: bob(30), carol(20), alice(10)
            st.filter_text = "a".into(); // matches alice and carol
            d.insert_temp(id, st);
        });

        let mut outcome = PreviewOutcome::default();
        let input =
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 300.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            outcome = show_indexed(ui, 7, 1, &csv, true, None);
        });
        out.textures_delta.clear();

        let st = ctx.data(|d| d.get_temp::<TableViewState>(id)).unwrap();
        assert_eq!(st.display_len(csv.row_count()), 2);
        // Descending score: carol (data_row 2) comes before alice (data_row 0).
        assert_eq!(st.data_row_at(0), 2);
        assert_eq!(st.data_row_at(1), 0);

        let (range, patch) = csv.edit_cell_patch(st.data_row_at(0), 1, "99").unwrap();
        assert_eq!(&src[range], "20");
        assert_eq!(patch, "99");
    }

    #[test]
    fn forget_removes_scroll_area_state() {
        let src = "a,b,c,d,e,f\n1,2,3,4,5,6\n7,8,9,10,11,12\n";
        let csv = formats::indexed_csv::build(src, b',').unwrap();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);

        let uid = 42;
        let input =
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();

        let st = ctx.data(|d| d.get_temp::<TableViewState>(state_id(uid))).expect("table state");
        let scroll_id = st.scroll_id.expect("scroll id");
        assert!(egui::scroll_area::State::load(&ctx, scroll_id).is_some());

        forget(&ctx, uid);
        assert!(ctx.data(|d| d.get_temp::<TableViewState>(state_id(uid))).is_none());
        assert!(egui::scroll_area::State::load(&ctx, scroll_id).is_none(), "scroll state leaked");
    }

    #[test]
    fn release_cached_state_drops_visible_rows_but_keeps_filter_sort_and_col_widths() {
        let src = "name,score\nalice,10\nbob,30\ncarol,20\n";
        let csv = formats::indexed_csv::build(src, b',').unwrap();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);

        let uid = 43;
        seed_filter_and_sort(&ctx, uid, "a", (1, false));
        let input =
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))), ..Default::default() };
        let mut out = ctx.run_ui(input.clone(), |ui| {
            let _ = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();
        ctx.data_mut(|d| {
            let mut st = d.remove_temp::<TableViewState>(state_id(uid)).unwrap();
            st.clamp_col_width(0, 222.0);
            d.insert_temp(state_id(uid), st);
        });
        assert!(has_visible_rows(&ctx, uid));

        crate::preview::release_cached_state(&ctx, uid);
        let st = ctx.data(|d| d.get_temp::<TableViewState>(state_id(uid))).unwrap();
        assert!(st.visible_rows.is_none(), "derived visible_rows must be dropped");
        assert_eq!(st.filter_text, "a");
        assert_eq!(st.sort, Some((1, false)));
        assert_eq!(st.col_widths[0], 222.0);

        // Re-showing rebuilds visible_rows from the preserved filter & sort.
        let mut out = ctx.run_ui(input, |ui| {
            let _ = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();
        let rebuilt = ctx.data(|d| d.get_temp::<TableViewState>(state_id(uid))).unwrap();
        assert_eq!(rebuilt.display_len(csv.row_count()), 2);
        assert_eq!(rebuilt.data_row_at(0), 2);
        assert_eq!(rebuilt.data_row_at(1), 0);
    }

    fn collect_texts(shape: &Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            Shape::Text(t) => out.push((t.galley.text().to_owned(), Rect::from_min_size(t.pos, t.galley.size()))),
            Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
            _ => {}
        }
    }

    #[test]
    fn stale_csv_cannot_commit_a_pending_edit_during_debounce() {
        let csv = formats::indexed_csv::build("name,score\nalice,10\n", b',').unwrap();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let uid = 77;
        let id = state_id(uid);
        let mut st = TableViewState::default();
        st.revision = 3;
        st.editing = Some(CellEdit { data_row: 0, col: 1, draft: "99".into(), focus_needed: true });
        ctx.data_mut(|d| d.insert_temp(id, st));
        let mut frame = ctx.run_ui(RawInput::default(), |ui| {
            assert!(show_indexed(ui, uid, 3, &csv, false, None).patch.is_none());
        });
        frame.textures_delta.clear();
        assert!(ctx.data(|d| d.get_temp::<TableViewState>(id)).unwrap().editing.is_none());
    }

    #[test]
    fn inline_cell_editor_commits_on_enter_and_cancels_on_escape() {
        let src = "name,score\nalice,10\nbob,30\n";
        let csv = formats::indexed_csv::build(src, b',').unwrap();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(500.0, 260.0));
        let uid = 50;
        let id = state_id(uid);

        // Start editing row 0, col 1 ("10") and focus it.
        ctx.data_mut(|d| {
            let mut st = TableViewState::default();
            st.revision = 1;
            st.editing = Some(CellEdit { data_row: 0, col: 1, draft: "10".into(), focus_needed: true });
            d.insert_temp(id, st);
        });
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();

        // Type "5" (draft becomes "105") and press Enter (singleline TextEdit surrenders focus on Enter).
        let mut outcome = PreviewOutcome::default();
        let events = vec![
            egui::Event::Text("5".into()),
            egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ];
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
            outcome = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();

        let (range, patch) = outcome.patch.expect("Enter must commit inline CSV cell edit");
        assert_eq!(&src[range], "10");
        assert_eq!(patch, "105");
        let st = ctx.data(|d| d.get_temp::<TableViewState>(id)).unwrap();
        assert!(st.editing.is_none());

        // Open edit again and press Escape -> cancels without patch.
        ctx.data_mut(|d| {
            let mut st = d.remove_temp::<TableViewState>(id).unwrap_or_default();
            st.editing = Some(CellEdit { data_row: 1, col: 1, draft: "999".into(), focus_needed: true });
            d.insert_temp(id, st);
        });
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();

        let mut esc_outcome = PreviewOutcome::default();
        let esc = vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }];
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), events: esc, ..Default::default() }, |ui| {
            esc_outcome = show_indexed(ui, uid, 1, &csv, true, None);
        });
        out.textures_delta.clear();
        assert!(esc_outcome.patch.is_none(), "Esc must cancel inline CSV cell edit");
        let st = ctx.data(|d| d.get_temp::<TableViewState>(id)).unwrap();
        assert!(st.editing.is_none());
    }

    #[test]
    fn empty_and_no_matches_notices_render_in_viewport_and_row_cap_message_is_accurate() {
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(460.0, 220.0));

        // Header-only table renders notice inside visible area.
        let header_only = formats::indexed_csv::build("a,b\n", b',').unwrap();
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = show_indexed(ui, 60, 1, &header_only, true, None);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|s| collect_texts(&s.shape, &mut texts));
        let (_, notice_rect) =
            texts.iter().find(|(t, _)| t == "Empty table · header only").expect("header-only notice visible");
        assert!(notice_rect.top() < screen.bottom(), "notice must be inside visible pane: {notice_rect:?}");

        // Filtered-to-empty table renders "No matching rows" inside visible area.
        let sample = formats::indexed_csv::build("a,b\n1,2\n3,4\n5,6\n", b',').unwrap();
        seed_filter_and_sort(&ctx, 61, "zzzzz", (0, true));
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = show_indexed(ui, 61, 1, &sample, true, None);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|s| collect_texts(&s.shape, &mut texts));
        let (_, no_match_rect) =
            texts.iter().find(|(t, _)| t == "No matching rows").expect("no-matches notice visible");
        assert!(no_match_rect.top() < screen.bottom(), "no-matches notice must be inside visible pane");

        // Row-capped small file (not byte-truncated) must not falsely mention "4 MB".
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let _ = show_indexed(ui, 62, 1, &sample, true, Some(2));
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|s| collect_texts(&s.shape, &mut texts));
        assert!(texts.iter().any(|(t, _)| t == "Showing the first 2 of 3 rows."), "{texts:?}");
        assert!(!texts.iter().any(|(t, _)| t.contains("4 MB")), "small capped file must not mention 4 MB: {texts:?}");
    }
}
