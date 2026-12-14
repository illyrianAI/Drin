//! Native Drin Pro Spreadsheet Viewer & Editor for `.xlsx` workbooks.
//!
//! Renders a virtualized multi-sheet grid with column/row headers, formula bar, formatted dates/
//! percentages/currencies, embedded media strip, cell editing, and explicit Convert/Export menu.

use super::{image_cache, DocViewEvent, NativeToolbar, UndoStack};
use crate::{commands::Command, theme};
use doc_codecs::xlsx_workbook::{
    col_index_to_letters, Cell, CellAlign, CellKind, MergeRange, Sheet, Workbook, MAX_COLS, MAX_ROWS,
};
use egui::{
    load::SizedTexture, Align, CornerRadius, FontId, Frame, Key, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui,
};

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

const ROW_HEIGHT: f32 = 24.0;
const ROW_GUTTER_W: f32 = 44.0;
const CELL_W: f32 = 128.0;

#[derive(Debug, Default)]
pub struct WorkbookUiState {
    pub active_sheet: usize,
    pub selected: Option<(usize, usize)>,
    pub formula_draft: String,
    pub draft_synced_for: Option<(usize, usize, usize)>,
    pub filter: String,
    pub show_media: bool,
    scroll_x: f32,
    filtered: Option<RowFilter>,
}

// At most one large worksheet scan is running across all windows. The worker
// owns immutable rows, and dropping its request cancels a stale query.
static FILTER_BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
struct RowFilter {
    sheet: usize,
    revision: u64,
    query: String,
    rows: Option<Vec<usize>>,
    pending: Option<mpsc::Receiver<Vec<usize>>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for RowFilter {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn scan_rows(rows: &[Arc<Vec<Cell>>], query: &str, cancelled: &AtomicBool) -> Vec<usize> {
    let needle = query.to_ascii_lowercase();
    let mut scratch = String::new();
    let mut matches = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        if row.iter().any(|cell| {
            scratch.clear();
            scratch.push_str(&cell.display);
            scratch.make_ascii_lowercase();
            scratch.contains(&needle)
        }) {
            matches.push(r);
        }
    }
    matches
}

impl WorkbookUiState {
    fn select_sheet(&mut self, index: usize) {
        if index != self.active_sheet {
            self.active_sheet = index;
            self.selected = None;
            self.formula_draft.clear();
            self.draft_synced_for = None;
            self.filtered = None;
        }
    }

    fn sync_formula_bar(&mut self, sheet: &Sheet) {
        // Undo may remove the selected row or column. Keep virtual blank cells
        // selectable, but never apply a draft to a location no longer shown.
        self.selected = self.selected.filter(|&(r, c)| r < sheet.rows.len().max(1) && c < sheet.col_count.max(6));
        let Some((r, c)) = self.selected else {
            self.draft_synced_for = None;
            self.formula_draft.clear();
            return;
        };
        let key = (self.active_sheet, r, c);
        if self.draft_synced_for != Some(key) {
            self.formula_draft = sheet.cell(r, c).map_or_else(String::new, Cell::edit_text);
            self.draft_synced_for = Some(key);
        }
    }

    fn refresh_filter(&mut self, ctx: &egui::Context, sheet: &Sheet, revision: u64) {
        let query = self.filter.trim();
        if query.is_empty() {
            self.filtered = None;
            return;
        }
        if self
            .filtered
            .as_ref()
            .is_none_or(|f| f.sheet != self.active_sheet || f.revision != revision || f.query != query)
        {
            self.filtered = Some(RowFilter {
                sheet: self.active_sheet,
                revision,
                query: query.to_owned(),
                rows: None,
                pending: None,
                cancelled: Arc::default(),
            });
        }
        let Some(f) = self.filtered.as_mut() else { return };
        if let Some(rx) = &f.pending {
            match rx.try_recv() {
                Ok(rows) => f.rows = Some(rows),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
            f.pending = None;
        }
        if f.rows.is_some() {
            return;
        }
        if sheet.rows.len().saturating_mul(sheet.col_count) >= 4096 {
            if FILTER_BUSY.swap(true, Ordering::Acquire) {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
                return;
            }
            let (tx, rx) = mpsc::sync_channel(1);
            let rows = sheet.rows.clone();
            let query = query.to_owned();
            let cancel = f.cancelled.clone();
            let ctx = ctx.clone();
            if std::thread::Builder::new()
                .name("sheet-filter".into())
                .spawn(move || {
                    let matches = scan_rows(&rows, &query, &cancel);
                    FILTER_BUSY.store(false, Ordering::Release);
                    if tx.send(matches).is_ok() {
                        ctx.request_repaint();
                    }
                })
                .is_ok()
            {
                f.pending = Some(rx);
                return;
            }
            FILTER_BUSY.store(false, Ordering::Release);
        }
        f.rows = Some(scan_rows(&sheet.rows, query, &f.cancelled));
    }
}

fn compute_col_widths(sheet: &Sheet, cols: usize) -> Vec<f32> {
    let mut widths = vec![CELL_W; cols];
    for (c, w) in widths.iter_mut().enumerate() {
        if let Some(&px) = sheet.col_widths.get(c).filter(|&&v| v > 0) {
            *w = f32::from(px);
        } else {
            let mut max_chars = 6usize;
            for row in sheet.rows.iter().take(64) {
                if let Some(cell) = row.get(c) {
                    max_chars = max_chars.max(cell.display.chars().count().min(32));
                }
            }
            *w = ((max_chars as f32) * 7.6 + 18.0).clamp(88.0, 260.0);
        }
    }
    widths
}

fn col_offsets(widths: &[f32]) -> Vec<f32> {
    let mut offs = Vec::with_capacity(widths.len() + 1);
    let mut acc = 0.0f32;
    offs.push(acc);
    for &w in widths {
        acc += w;
        offs.push(acc);
    }
    offs
}

fn visible_columns_var(left: f32, right: f32, offsets: &[f32]) -> std::ops::Range<usize> {
    let cols = offsets.len().saturating_sub(1);
    if cols == 0 {
        return 0..0;
    }
    let l = (left - ROW_GUTTER_W).max(0.0);
    let r = (right - ROW_GUTTER_W).max(0.0);
    let start = offsets.partition_point(|&x| x <= l).saturating_sub(1).min(cols);
    let end = offsets.partition_point(|&x| x < r).min(cols);
    start..end.max(start)
}

fn find_merge(merges: &[MergeRange], r: usize, c: usize) -> Option<&MergeRange> {
    merges.iter().find(|m| r >= m.r1 && r <= m.r2 && c >= m.c1 && c <= m.c2)
}

pub(super) fn show(
    ui: &mut Ui,
    uid: u64,
    revision: u64,
    wb: &mut Workbook,
    st: &mut WorkbookUiState,
    undo: &mut UndoStack,
    toolbar: &mut NativeToolbar<'_>,
) -> bool {
    let p = theme::palette(ui);
    let mut mutated = false;

    if wb.sheets.is_empty() {
        wb.sheets.push(Sheet::empty("Sheet1", "xl/worksheets/sheet1.xml"));
    }
    st.select_sheet(st.active_sheet.min(wb.sheets.len() - 1));
    st.sync_formula_bar(&wb.sheets[st.active_sheet]);

    // Top formula & toolbar strip
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.add_enabled(undo.can_undo(), egui::Button::new("Undo")).clicked() {
                    toolbar.events.push(DocViewEvent::RunCommand(Command::Undo));
                }
                if ui.add_enabled(undo.can_redo(), egui::Button::new("Redo")).clicked() {
                    toolbar.events.push(DocViewEvent::RunCommand(Command::Redo));
                }
                ui.separator();

                let cell_ref = st
                    .selected
                    .map(|(r, c)| format!("{}{}", col_index_to_letters(c), r + 1))
                    .unwrap_or_else(|| "Cell".to_owned());
                Frame::new()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new(cell_ref).monospace().strong().color(p.accent_text));
                    });

                let f_edit = ui.add_enabled(
                    st.selected.is_some(),
                    TextEdit::singleline(&mut st.formula_draft).desired_width(240.0).hint_text("Value or =FORMULA"),
                );
                let commit = ui.add_enabled(st.selected.is_some(), egui::Button::new("Apply")).clicked()
                    || (f_edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
                if commit {
                    if let Some((r, c)) = st.selected.filter(|&(r, c)| {
                        let previous = wb.sheets[st.active_sheet].cell(r, c);
                        previous.map_or_else(String::new, Cell::edit_text) != st.formula_draft
                    }) {
                        undo.push_workbook(wb);
                        wb.sheets[st.active_sheet].set_cell(r, c, &st.formula_draft);
                        mutated = true;
                    }
                }

                ui.separator();
                if ui
                    .add_enabled(wb.sheets[st.active_sheet].rows.len() < MAX_ROWS, egui::Button::new("+ Row"))
                    .clicked()
                {
                    undo.push_workbook(wb);
                    wb.sheets[st.active_sheet].add_row();
                    mutated = true;
                }
                if ui.add_enabled(wb.sheets[st.active_sheet].col_count < MAX_COLS, egui::Button::new("+ Col")).clicked()
                {
                    undo.push_workbook(wb);
                    wb.sheets[st.active_sheet].add_col();
                    mutated = true;
                }

                ui.add(TextEdit::singleline(&mut st.filter).desired_width(130.0).hint_text("Filter rows..."));

                if !wb.media.is_empty() {
                    let lbl = format!("Images ({})", wb.media.len());
                    if ui.selectable_label(st.show_media, lbl).clicked() {
                        st.show_media = !st.show_media;
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toolbar
                        .export_menu(ui, &[Command::ExportMarkdown, Command::ExportPdf, Command::ConvertToMarkdownTab]);
                });
            });
        });

    if st.show_media && !wb.media.is_empty() {
        ui.add_space(4.0);
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ScrollArea::horizontal().id_salt(("xlsx-media-strip", uid)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for asset in &wb.media {
                            if let Some(tex) = image_cache::get_or_load_encoded(ui.ctx(), uid, &asset.id, &asset.bytes)
                            {
                                let sz = tex.size_vec2();
                                let h = 110.0f32;
                                let w = if sz.y > 0.0 { (sz.x / sz.y * h).clamp(40.0, 220.0) } else { 110.0 };
                                ui.image(SizedTexture::new(tex.id(), egui::vec2(w, h)));
                            }
                        }
                    });
                });
            });
    }

    ui.add_space(4.0);

    // Bottom sheet tabs bar reserved first so the virtualized grid fills remaining vertical space cleanly.
    let grid_h = (ui.available_height() - 36.0 - ROW_HEIGHT).max(120.0);
    let sheet = &wb.sheets[st.active_sheet];
    let cols = sheet.col_count.max(6);
    let widths = compute_col_widths(sheet, cols);
    let offsets = col_offsets(&widths);
    st.refresh_filter(ui.ctx(), sheet, revision.wrapping_add(u64::from(mutated)));
    let filtered = st.filtered.as_ref().and_then(|f| f.rows.as_deref());
    let row_count = if st.filtered.is_some() {
        if filtered.is_none() {
            ui.label("Filtering rows…");
        }
        filtered.map_or(0, <[usize]>::len)
    } else {
        sheet.rows.len().max(1)
    };
    let grid_width = ROW_GUTTER_W + offsets.last().copied().unwrap_or(0.0);

    // Keyboard arrow-key navigation when a cell is selected and no TextEdit is focused.
    if let Some((r, c)) = st.selected {
        if !ui.ctx().egui_wants_keyboard_input() {
            let max_r = sheet.rows.len().saturating_sub(1);
            let max_c = cols.saturating_sub(1);
            let next = ui.input(|i| {
                if i.key_pressed(Key::ArrowUp) {
                    Some((r.saturating_sub(1), c))
                } else if i.key_pressed(Key::ArrowDown) {
                    Some(((r + 1).min(max_r), c))
                } else if i.key_pressed(Key::ArrowLeft) {
                    Some((r, c.saturating_sub(1)))
                } else if i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::Tab) {
                    Some((r, (c + 1).min(max_c)))
                } else {
                    None
                }
            });
            if let Some(pos) = next {
                st.selected = Some(pos);
            }
        }
    }

    // Sticky column header strip pinned above the vertical scroll area, synced with horizontal scroll.
    {
        let avail_w = ui.available_width();
        let (hdr_rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, ROW_HEIGHT), Sense::hover());
        let painter = ui.painter().with_clip_rect(hdr_rect);
        let gutter = egui::Rect::from_min_size(hdr_rect.min, egui::vec2(ROW_GUTTER_W, ROW_HEIGHT));
        paint_cell_rect(&painter, gutter, "#", p.raised(), p.line, p.dim, true, CellAlign::Center);
        let cols_clip =
            egui::Rect::from_min_max(egui::pos2(hdr_rect.left() + ROW_GUTTER_W, hdr_rect.top()), hdr_rect.max);
        let cols_painter = ui.painter().with_clip_rect(cols_clip);
        let vis = visible_columns_var(st.scroll_x + ROW_GUTTER_W, st.scroll_x + avail_w, &offsets);
        for c in vis {
            let x = hdr_rect.left() + ROW_GUTTER_W + offsets[c] - st.scroll_x;
            let rect = egui::Rect::from_min_size(egui::pos2(x, hdr_rect.top()), egui::vec2(widths[c], ROW_HEIGHT));
            paint_cell_rect(
                &cols_painter,
                rect,
                &col_index_to_letters(c),
                p.raised(),
                p.line,
                p.fg,
                true,
                CellAlign::Center,
            );
        }
    }

    let scroll_out = ScrollArea::both()
        .id_salt(("xlsx-grid", uid, st.active_sheet))
        .max_height(grid_h)
        .auto_shrink(false)
        .show_rows(ui, ROW_HEIGHT, row_count, |ui, range| {
            ui.set_min_width(grid_width);
            let left = ui.max_rect().left();
            let clip = ui.clip_rect();
            let visible = visible_columns_var(clip.left() - left, clip.right() - left, &offsets);
            for vis_idx in range {
                let r_idx = filtered.and_then(|rows| rows.get(vis_idx)).copied().unwrap_or(vis_idx);
                let (row_rect, _) = ui.allocate_exact_size(egui::vec2(grid_width, ROW_HEIGHT), Sense::hover());
                let painter = ui.painter();
                let gutter = egui::Rect::from_min_size(row_rect.min, egui::vec2(ROW_GUTTER_W, ROW_HEIGHT));
                paint_cell_rect(
                    painter,
                    gutter,
                    &(r_idx + 1).to_string(),
                    p.surface,
                    p.line,
                    p.dim,
                    false,
                    CellAlign::Center,
                );
                let mut c = visible.start;
                while c < visible.end {
                    let merge = find_merge(&sheet.merges, r_idx, c);
                    if let Some(m) = merge {
                        if r_idx != m.r1 || c != m.c1 {
                            c += 1;
                            continue;
                        }
                    }
                    let span_end = merge.map_or(c, |m| m.c2.min(cols - 1));
                    let x = row_rect.left() + ROW_GUTTER_W + offsets[c];
                    let w = offsets[span_end + 1] - offsets[c];
                    let cell_rect = egui::Rect::from_min_size(egui::pos2(x, row_rect.top()), egui::vec2(w, ROW_HEIGHT));

                    let is_sel = st.selected == Some((r_idx, c));
                    let cell = sheet.cell(r_idx, c);
                    let txt = cell.map_or("", |ce| ce.display.as_str());
                    let fg = match cell.map(|ce| ce.kind) {
                        Some(CellKind::Error) => p.danger(),
                        Some(CellKind::Formula) => p.accent_text,
                        Some(CellKind::Date) => p.info(),
                        _ => p.fg,
                    };
                    let fill = if is_sel {
                        p.accent.gamma_multiply(0.18)
                    } else if merge.is_some() {
                        p.raised()
                    } else if r_idx % 2 == 1 {
                        p.surface
                    } else {
                        p.bg
                    };
                    let stroke = if is_sel { p.accent } else { p.line };
                    let bold = cell.is_some_and(|ce| ce.bold);
                    let align = match cell.map(|ce| ce.align).unwrap_or(CellAlign::Auto) {
                        CellAlign::Auto => match cell.map(|ce| ce.kind) {
                            Some(CellKind::Number | CellKind::Date | CellKind::Formula) => CellAlign::Right,
                            _ => CellAlign::Left,
                        },
                        explicit => explicit,
                    };
                    paint_cell_rect(painter, cell_rect, txt, fill, stroke, fg, bold, align);
                    let resp = ui.interact(cell_rect, ui.scope_id().with(("xlsx-cell", r_idx, c)), Sense::click());
                    if resp.clicked() {
                        st.selected = Some((r_idx, c));
                    }
                    if !txt.is_empty() && (txt.chars().count() as f32 * 7.4 + 10.0) > w {
                        resp.on_hover_text(txt);
                    }
                    c = span_end + 1;
                }
            }
        });
    st.scroll_x = scroll_out.state.clamped_offset().x;

    ui.add_space(4.0);

    // Sheet switcher tabs at bottom
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                for (i, s) in wb.sheets.iter().enumerate() {
                    let active = i == st.active_sheet;
                    if ui.selectable_label(active, &s.name).clicked() {
                        st.select_sheet(i);
                    }
                }
                if wb.sheets.len() < doc_codecs::xlsx_workbook::MAX_SHEETS && ui.small_button("+ Sheet").clicked() {
                    undo.push_workbook(wb);
                    let mut n = wb.sheets.len() + 1;
                    while wb.sheets.iter().any(|s| s.name.eq_ignore_ascii_case(&format!("Sheet{n}"))) {
                        n += 1;
                    }
                    wb.sheets.push(Sheet::empty(format!("Sheet{n}"), format!("xl/worksheets/sheet{n}.xml")));
                    st.select_sheet(wb.sheets.len() - 1);
                    mutated = true;
                }
            });
        });

    mutated
}

#[allow(clippy::too_many_arguments)]
fn paint_cell_rect(
    painter: &egui::Painter,
    rect: egui::Rect,
    text: &str,
    fill: egui::Color32,
    border: egui::Color32,
    fg: egui::Color32,
    strong: bool,
    align: CellAlign,
) {
    painter.rect_filled(rect, 0.0, fill);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border), egui::StrokeKind::Inside);
    if !text.is_empty() {
        let clipped = painter.with_clip_rect(rect.shrink2(egui::vec2(4.0, 2.0)));
        let font = if strong { FontId::proportional(12.0) } else { FontId::monospace(12.0) };
        let (pos, anchor) = match align {
            CellAlign::Center => (rect.center(), egui::Align2::CENTER_CENTER),
            CellAlign::Right => (egui::pos2(rect.right() - 5.0, rect.center().y), egui::Align2::RIGHT_CENTER),
            CellAlign::Left | CellAlign::Auto => {
                (egui::pos2(rect.left() + 5.0, rect.center().y), egui::Align2::LEFT_CENTER)
            }
        };
        clipped.text(pos, anchor, text, font.clone(), fg);
        if strong {
            clipped.text(pos + egui::vec2(0.5, 0.0), anchor, text, font, fg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reselecting_a_cell_keeps_its_draft_but_removed_targets_are_cleared() {
        let mut st = WorkbookUiState { selected: Some((0, 0)), ..Default::default() };
        let mut sheet = Sheet::empty("test", "sheet.xml");
        sheet.set_cell(0, 0, "original");
        st.sync_formula_bar(&sheet);
        st.formula_draft = "typing".into();
        st.select_sheet(0);
        st.sync_formula_bar(&sheet);
        assert_eq!(st.formula_draft, "typing");
        st.select_sheet(1);
        assert!(st.selected.is_none());
        assert!(st.formula_draft.is_empty());
        st.selected = Some((sheet.rows.len(), 0));
        st.sync_formula_bar(&sheet);
        assert!(st.selected.is_none());
    }

    #[test]
    fn xlsx_filter_survives_redraw_but_not_revision_or_sheet_change() {
        let ctx = egui::Context::default();
        let mut st = WorkbookUiState { filter: " Foo ".into(), ..Default::default() };
        let mut sheet = Sheet::empty("test", "sheet.xml");
        sheet.set_cell(0, 1, "FOObar");
        st.refresh_filter(&ctx, &sheet, 1);
        let first = st.filtered.as_ref().unwrap().cancelled.clone();
        assert_eq!(st.filtered.as_ref().unwrap().rows.as_deref(), Some([0].as_slice()));
        st.refresh_filter(&ctx, &sheet, 1);
        assert!(!first.load(Ordering::Relaxed));
        sheet.set_cell(0, 1, "other");
        st.refresh_filter(&ctx, &sheet, 2);
        assert!(first.load(Ordering::Relaxed));
        assert!(st.filtered.as_ref().unwrap().rows.as_ref().unwrap().is_empty());
        st.active_sheet = 1;
        sheet.set_cell(1, 2, "foo");
        st.refresh_filter(&ctx, &sheet, 2);
        assert_eq!(st.filtered.as_ref().unwrap().rows.as_deref(), Some([1].as_slice()));
        st.filter.clear();
        st.refresh_filter(&ctx, &sheet, 2);
        assert!(st.filtered.is_none());
    }
    #[test]
    fn xlsx_horizontal_viewport_accounts_for_gutter_and_partial_columns() {
        let offs_128 = col_offsets(&[CELL_W; 128]);
        let offs_4 = col_offsets(&[CELL_W; 4]);
        assert_eq!(visible_columns_var(0., ROW_GUTTER_W + CELL_W, &offs_128), 0..1);
        assert_eq!(visible_columns_var(ROW_GUTTER_W + CELL_W, ROW_GUTTER_W + 2. * CELL_W + 0.5, &offs_128), 1..3);
        assert_eq!(visible_columns_var(-5., 1000., &offs_4), 0..4);
    }
}
