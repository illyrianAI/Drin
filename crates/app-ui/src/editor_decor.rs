//! Lightweight editor decorations: matching-bracket highlight, 1px indentation guides,
//! inline hex color swatches, vertical column rulers, scrollbar overview ticks, and inline diagnostic hints.

use crate::theme::Palette;
use editor_core::Buffer;
use egui::{
    pos2,
    text::{CCursor, CharIndex},
    Color32, FontId, Pos2, Rect, Stroke, Ui,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
};

const MAX_OVERVIEW_TICKS: usize = 400;
const MAX_OCCURRENCE_LEN: usize = 128;
const MAX_STICKY_SCAN_LINES: usize = 400;
const MAX_FOLD_SCAN_BYTES: usize = 256 * 1024;
const MAX_COLOR_SWATCHES: usize = 64;
const MAX_DIFF_PEEK_LINES: usize = 64;
const MAX_DIFF_PEEK_LINE_CHARS: usize = 160;
pub(crate) const MAX_GUTTER_DIFF_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// Preview of a single diff hunk with exact document byte range and original text for atomic revert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunkPreview {
    /// 1-based starting line in the current buffer.
    pub start_line: usize,
    pub removed: Vec<String>,
    pub added: Vec<String>,
    /// Byte range in the current buffer covering this hunk's added/modified lines (empty for pure deletions).
    pub doc_byte_range: Range<usize>,
    /// Exact baseline text that reverts this hunk when substituted into `doc_byte_range`.
    pub original_text: String,
}

/// Computes per-line (1-based) unsaved change markers comparing `saved` against `current`.
/// Returns an empty map for very large buffers to keep every frame instantaneous.
pub fn diff_marks(saved: &Buffer, current: &Buffer) -> HashMap<usize, ChangeKind> {
    let mut out = HashMap::new();
    if saved.len() > MAX_GUTTER_DIFF_BYTES || current.len() > MAX_GUTTER_DIFF_BYTES {
        return out;
    }
    let Ok(hunks) = editor_core::diff::diff(saved, current) else { return out };
    for h in hunks {
        if h.new.is_empty() {
            let at = (h.new.start + 1).min(current.len_lines().max(1));
            out.entry(at).or_insert(ChangeKind::Deleted);
        } else if h.old.is_empty() {
            for line in h.new.start..h.new.end {
                out.insert(line + 1, ChangeKind::Added);
            }
        } else {
            for line in h.new.start..h.new.end {
                out.insert(line + 1, ChangeKind::Modified);
            }
        }
    }
    out
}

/// Finds the diff hunk covering 1-based `line` in `current` when compared against `saved`.
/// Returns `None` if `line` is unchanged, `0`, or either buffer exceeds `MAX_GUTTER_DIFF_BYTES`.
pub fn hunk_at_line(saved: &Buffer, current: &Buffer, line: usize) -> Option<DiffHunkPreview> {
    if line == 0 || saved.len() > MAX_GUTTER_DIFF_BYTES || current.len() > MAX_GUTTER_DIFF_BYTES {
        return None;
    }
    let hunks = editor_core::diff::diff(saved, current).ok()?;
    let max_line = current.len_lines().max(1);
    let hunk = hunks.into_iter().find(|h| {
        if h.new.is_empty() {
            (h.new.start + 1).min(max_line) == line
        } else {
            (h.new.start + 1..=h.new.end).contains(&line)
        }
    })?;
    let start_line = if hunk.new.is_empty() { (hunk.new.start + 1).min(max_line) } else { hunk.new.start + 1 };
    let removed = (hunk.old.start..hunk.old.end).map(|l| saved.line_text(l)).collect();
    let added = (hunk.new.start..hunk.new.end).map(|l| current.line_text(l)).collect();
    let old_start = saved.line_start(hunk.old.start);
    let old_end = saved.line_start(hunk.old.end);
    let new_start = current.line_start(hunk.new.start);
    let new_end = current.line_start(hunk.new.end);
    Some(DiffHunkPreview {
        start_line,
        removed,
        added,
        doc_byte_range: new_start..new_end,
        original_text: saved.slice_string(old_start..old_end),
    })
}

/// Temp-data key for the active inline diff hunk peek 1-based line on `tab_uid`.
pub fn diff_peek_key(tab_uid: u64) -> egui::Id {
    egui::Id::unique(("diff-hunk-peek", tab_uid))
}

/// Action returned by [`paint_diff_hunk_peek`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffPeekAction {
    None,
    Revert,
    Close,
}

/// Outcome of painting gutter diff bars and bookmarks for visible lines.
#[derive(Debug, Clone, Copy, Default)]
pub struct GutterMarksOutcome {
    /// `(1_based_doc_line, anchor_pos)` when a gutter diff bar was clicked this frame.
    pub clicked_diff: Option<(usize, Pos2)>,
    /// Live screen anchor for the currently open diff hunk peek line, if visible.
    pub active_anchor: Option<Pos2>,
}

/// Paints unsaved-change gutter bars (green/amber/red) and bookmark markers for visible lines.
/// Clicking a diff bar returns its 1-based document line and screen anchor so the caller can toggle
/// an inline diff hunk peek popup.
#[allow(clippy::too_many_arguments)]
pub fn paint_gutter_marks_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    gutter_left: f32,
    changes: &HashMap<usize, ChangeKind>,
    bookmarks: &BTreeSet<usize>,
    proj: Option<&FoldProjection>,
    active_peek_line: Option<usize>,
    pal: &Palette,
) -> GutterMarksOutcome {
    let mut out = GutterMarksOutcome::default();
    if changes.is_empty() && bookmarks.is_empty() {
        return out;
    }
    let clip = ui.clip_rect();
    let mut vis_line = 0usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let y = galley_pos.y + row.pos.y;
        if starts_line && y + row.height() >= clip.top() && y <= clip.bottom() {
            let doc_line = proj.map_or(vis_line, |p| p.doc_line(vis_line)) + 1;
            if active_peek_line == Some(doc_line) {
                out.active_anchor = Some(pos2(gutter_left, y + row.height()));
            }
            if let Some(&kind) = changes.get(&doc_line) {
                let color = match kind {
                    ChangeKind::Added => pal.ok(),
                    ChangeKind::Modified => pal.warn(),
                    ChangeKind::Deleted => pal.danger(),
                };
                let hit = Rect::from_min_max(pos2(gutter_left - 6.0, y), pos2(gutter_left, y + row.height()));
                let resp = ui
                    .interact(hit, ui.scope_id().with(("diff-mark", doc_line)), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let active = active_peek_line == Some(doc_line);
                let (x0, x1) = if resp.hovered() || active {
                    (gutter_left - 4.5, gutter_left - 1.5)
                } else {
                    (gutter_left - 4.0, gutter_left - 2.0)
                };
                let bar = Rect::from_min_max(pos2(x0, y + 1.0), pos2(x1, y + row.height() - 1.0));
                ui.painter().rect_filled(bar, 1.0, color);
                if resp.clicked() {
                    out.clicked_diff = Some((doc_line, pos2(gutter_left, y + row.height())));
                }
            }
            if bookmarks.contains(&doc_line) {
                let c = pos2(gutter_left - 13.0, y + row.height() * 0.5);
                ui.painter().circle_filled(c, 3.0, pal.accent);
            }
        }
        if starts_line && y > clip.bottom() {
            break;
        }
        starts_line = row.ends_with_newline;
        vis_line += usize::from(starts_line);
    }
    out
}

fn truncate_peek_line(line: &str) -> String {
    if line.chars().count() <= MAX_DIFF_PEEK_LINE_CHARS {
        line.to_owned()
    } else {
        let head: String = line.chars().take(MAX_DIFF_PEEK_LINE_CHARS).collect();
        format!("{head}...")
    }
}

/// Renders a crisp, flat anchored diff hunk peek popup with `- removed` (`pal.danger()`),
/// `+ added` (`pal.ok()`), `"Revert Hunk"`, and `"Close"` (`Esc`) controls.
pub fn paint_diff_hunk_peek(
    ctx: &egui::Context,
    tab_uid: u64,
    anchor: Pos2,
    viewport: Rect,
    hunk: &DiffHunkPreview,
    pal: &Palette,
) -> DiffPeekAction {
    let mut action =
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { DiffPeekAction::Close } else { DiffPeekAction::None };
    let max_w = (viewport.width() - 32.0).clamp(160.0, 560.0);
    let max_x = (viewport.right() - max_w - 8.0).max(viewport.left() + 8.0);
    let max_y = (viewport.bottom() - 120.0).max(viewport.top() + 8.0);
    let pos = pos2(
        (anchor.x + 12.0).clamp(viewport.left() + 8.0, max_x),
        (anchor.y + 4.0).clamp(viewport.top() + 8.0, max_y),
    );

    egui::Area::new(egui::Id::unique(("diff-hunk-peek-area", tab_uid)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(viewport)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .fill(pal.raised())
                .stroke(Stroke::new(1.0, pal.line_strong()))
                .corner_radius(egui::CornerRadius::same(3))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_max_width(max_w);
                    ui.set_min_width(max_w.min(300.0));
                    ui.horizontal(|ui| {
                        let title = format!("Diff Hunk (Ln {})", hunk.start_line);
                        let counts = format!("-{} +{}", hunk.removed.len(), hunk.added.len());
                        ui.label(egui::RichText::new(title).color(pal.fg).size(12.0));
                        ui.label(egui::RichText::new(counts).monospace().color(pal.dim).size(11.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close_label = egui::RichText::new("Close").color(pal.dim).size(11.5);
                            let close_btn = egui::Button::new(close_label)
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0, pal.line))
                                .corner_radius(egui::CornerRadius::same(3));
                            if ui.add(close_btn).clicked() {
                                action = DiffPeekAction::Close;
                            }
                            let revert_label = egui::RichText::new("Revert Hunk").color(pal.warn()).size(11.5);
                            let revert_btn = egui::Button::new(revert_label)
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0, pal.warn().gamma_multiply(0.5)))
                                .corner_radius(egui::CornerRadius::same(3));
                            if ui.add(revert_btn).clicked() {
                                action = DiffPeekAction::Revert;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let divider_rect = ui.allocate_space(egui::vec2(ui.available_width().min(max_w), 1.0)).1;
                    ui.painter().line_segment(
                        [divider_rect.left_center(), divider_rect.right_center()],
                        Stroke::new(1.0, pal.line),
                    );
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("diff-hunk-peek-scroll", tab_uid))
                        .max_height(220.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            let mut paint_lines = |lines: &[String], sign: char, fg: Color32| {
                                let tint = fg.gamma_multiply(0.10);
                                for line in lines.iter().take(MAX_DIFF_PEEK_LINES) {
                                    let text = format!("{sign} {}", truncate_peek_line(line));
                                    egui::Frame::new().fill(tint).inner_margin(egui::Margin::symmetric(4, 1)).show(
                                        ui,
                                        |ui| {
                                            ui.set_min_width(ui.available_width().min(max_w));
                                            ui.label(egui::RichText::new(text).monospace().color(fg).size(12.0));
                                        },
                                    );
                                }
                                if lines.len() > MAX_DIFF_PEEK_LINES {
                                    let more = format!("... (+{} more lines)", lines.len() - MAX_DIFF_PEEK_LINES);
                                    ui.label(egui::RichText::new(more).monospace().color(pal.dim).size(11.0));
                                }
                            };
                            paint_lines(&hunk.removed, '-', pal.danger());
                            paint_lines(&hunk.added, '+', pal.ok());
                        });
                });
        });
    action
}

/// Paints subtle dots for spaces and lines for tabs on visible galley rows when Render Whitespace is enabled.
pub fn paint_whitespace_galley(ui: &Ui, galley: &egui::Galley, galley_pos: Pos2, pal: &Palette) {
    let clip = ui.clip_rect();
    let painter = ui.painter();
    let color = pal.faint.gamma_multiply(0.55);
    for row in &galley.rows {
        let y_top = galley_pos.y + row.pos.y;
        let y_bot = y_top + row.height();
        if y_bot < clip.top() {
            continue;
        }
        if y_top > clip.bottom() {
            break;
        }
        let cy = y_top + row.height() * 0.5;
        let row_x = galley_pos.x + row.pos.x;
        for glyph in &row.glyphs {
            if glyph.chr != ' ' && glyph.chr != '\t' {
                continue;
            }
            let x = row_x + glyph.pos.x;
            let w = glyph.advance_width;
            if x + w < clip.left() || x > clip.right() {
                continue;
            }
            if glyph.chr == ' ' {
                painter.circle_filled(pos2(x + w * 0.5, cy), 1.1, color);
            } else {
                let end = (x + w - 2.0).max(x + 2.0);
                painter.line_segment([pos2(x + 2.0, cy), pos2(end, cy)], Stroke::new(1.0, color));
            }
        }
    }
}

/// Paints markers for one bounded visible row.
pub fn paint_whitespace_row(
    painter: &egui::Painter,
    origin: Pos2,
    text: &str,
    char_w: f32,
    tab_width: usize,
    pal: &Palette,
) {
    let color = pal.faint.gamma_multiply(0.55);
    let clip = painter.clip_rect();
    let mut column = 0;
    for character in text.chars() {
        let columns = if character == '\t' { tab_width } else { 1 };
        let x = origin.x + column as f32 * char_w;
        if x > clip.right() {
            break;
        }
        if x + columns as f32 * char_w >= clip.left() {
            if character == ' ' {
                painter.circle_filled(pos2(x + char_w * 0.5, origin.y), 1.1, color);
            } else if character == '\t' {
                let end = x + char_w * (columns as f32 - 0.25);
                painter.line_segment([pos2(x + 2.0, origin.y), pos2(end, origin.y)], Stroke::new(1.0, color));
            }
        }
        column += columns;
    }
}

/// Leading indentation width in visual columns (`' '` = 1, `'\t'` = `tab_width`).
pub fn indent_columns(prefix: &str, tab_width: usize) -> usize {
    let mut cols = 0;
    for b in prefix.bytes() {
        match b {
            b' ' => cols += 1,
            b'\t' => cols += tab_width,
            _ => break,
        }
    }
    cols
}

/// Column stops where 1px indentation guides should be drawn for a line with `cols` leading spaces.
pub fn guide_stops(cols: usize, step: usize) -> impl Iterator<Item = usize> {
    let step = step.max(2);
    (step..cols).step_by(step)
}

/// Returns the active indentation guide stop column for a line with `cols` leading columns.
pub fn active_indent_col(cols: usize, tab_width: usize) -> Option<usize> {
    if cols < 2 {
        return None;
    }
    let step = if tab_width == 4 && !cols.is_multiple_of(4) { 2 } else { tab_width.max(2) };
    guide_stops(cols, step).last().or_else(|| (cols >= step).then_some(cols))
}

#[inline]
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Extracts the search needle and `whole_word` flag for viewport occurrence highlighting.
/// - Non-empty single-line selection (trimmed non-empty, 2..=128 bytes, no newline): exact slice, `whole_word = false`.
/// - Collapsed cursor: surrounding ASCII identifier (`[A-Za-z0-9_]{2,128}`), `whole_word = true`.
pub fn occurrence_needle(text: &str, caret: Range<usize>) -> Option<(&str, bool)> {
    let start = caret.start.min(text.len());
    let end = caret.end.min(text.len());
    if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return None;
    }
    if start < end {
        let slice = &text[start..end];
        if !slice.contains('\n')
            && !slice.contains('\r')
            && !slice.trim().is_empty()
            && slice.len() <= MAX_OCCURRENCE_LEN
            && slice.chars().take(2).count() == 2
        {
            return Some((slice, false));
        }
        return None;
    }
    let bytes = text.as_bytes();
    let mut w_start = start;
    while w_start > 0 && is_ident_byte(bytes[w_start - 1]) {
        w_start -= 1;
    }
    let mut w_end = start;
    while w_end < bytes.len() && is_ident_byte(bytes[w_end]) {
        w_end += 1;
    }
    let word = &text[w_start..w_end];
    ((2..=MAX_OCCURRENCE_LEN).contains(&word.len())).then_some((word, true))
}

/// Finds up to `cap` occurrences of `needle` strictly inside the `visible` byte range of `text`.
pub fn find_visible_occurrences(
    text: &str,
    visible: Range<usize>,
    needle: &str,
    whole_word: bool,
    cap: usize,
) -> Vec<Range<usize>> {
    if needle.is_empty() || cap == 0 || text.is_empty() {
        return Vec::new();
    }
    let mut vis_start = visible.start.min(text.len());
    while vis_start > 0 && !text.is_char_boundary(vis_start) {
        vis_start -= 1;
    }
    let mut vis_end = visible.end.min(text.len());
    while vis_end < text.len() && !text.is_char_boundary(vis_end) {
        vis_end += 1;
    }
    if vis_start >= vis_end {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut cursor = vis_start;
    while cursor + needle.len() <= vis_end && out.len() < cap {
        let Some(rel) = text[cursor..vis_end].find(needle) else { break };
        let abs_start = cursor + rel;
        let abs_end = abs_start + needle.len();
        let ok = if whole_word {
            let left_ok = abs_start == 0 || !is_ident_byte(bytes[abs_start - 1]);
            let right_ok = abs_end == bytes.len() || !is_ident_byte(bytes[abs_end]);
            left_ok && right_ok
        } else {
            true
        };
        if ok {
            out.push(abs_start..abs_end);
            cursor = abs_end;
        } else {
            let step = text[abs_start..vis_end].chars().next().map_or(1, char::len_utf8);
            cursor = abs_start + step;
        }
    }
    out
}

/// Iterates visible screen rects covering `[start_char, end_char)` inside `galley` (handling soft wraps & newlines).
pub(crate) fn for_each_galley_span_rect(
    galley: &egui::Galley,
    pos: Pos2,
    clip: Rect,
    start_char: usize,
    end_char: usize,
    mut emit: impl FnMut(Rect),
) {
    if galley.rows.is_empty() || start_char >= end_char {
        return;
    }
    let mut start_cc = CCursor::new(start_char);
    start_cc.prefer_next_row = true;
    let start_lc = galley.layout_from_cursor(start_cc);
    let end_lc = galley.layout_from_cursor(CCursor::new(end_char));
    let last_row = end_lc.row.min(galley.rows.len() - 1);
    if start_lc.row > last_row {
        return;
    }
    if pos.y + galley.rows[last_row].max_y() < clip.top() || pos.y + galley.rows[start_lc.row].min_y() > clip.bottom() {
        return;
    }
    for (row_idx, row) in galley.rows.iter().enumerate().take(last_row + 1).skip(start_lc.row) {
        if row_idx == end_lc.row && row_idx > start_lc.row && end_lc.column == CharIndex::ZERO {
            break;
        }
        let y_min = pos.y + row.min_y();
        let y_max = pos.y + row.max_y();
        if y_max < clip.top() {
            continue;
        }
        if y_min > clip.bottom() {
            break;
        }
        let row_left = pos.x + row.pos.x;
        let x_min = if row_idx == start_lc.row { row_left + row.x_offset(start_lc.column) } else { row_left };
        let x_max = if row_idx == end_lc.row { row_left + row.x_offset(end_lc.column) } else { row_left + row.size.x };
        emit(Rect::from_min_max(pos2(x_min, y_min), pos2(x_max.max(x_min + 2.0), y_max)));
    }
}

/// Paints subtle accent outlines/fills for visible word or selection occurrences.
#[allow(clippy::too_many_arguments)]
pub fn paint_occurrences_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    buf: &Buffer,
    occurrences: &[Range<usize>],
    caret: &Range<usize>,
    proj: Option<&FoldProjection>,
    pal: &Palette,
) {
    if occurrences.is_empty() {
        return;
    }
    let clip = ui.clip_rect();
    let fill = pal.accent.gamma_multiply(0.14);
    let stroke = Stroke::new(1.0, pal.accent.gamma_multiply(0.32));
    if proj.is_some() {
        let text = galley.text();
        let mut last_byte = 0usize;
        let mut last_char = 0usize;
        for occ in occurrences {
            if !caret.is_empty() && occ == caret {
                continue;
            }
            let Some(prefix) = text.get(last_byte..occ.start) else { continue };
            let Some(slice) = text.get(occ.clone()) else { continue };
            let start = last_char + prefix.chars().count();
            let end = start + slice.chars().count();
            last_byte = occ.end;
            last_char = end;
            for_each_galley_span_rect(galley, galley_pos, clip, start, end, |rect| {
                ui.painter().rect_filled(rect, 2.0, fill);
                ui.painter().rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
            });
        }
        return;
    }
    for occ in occurrences {
        if !caret.is_empty() && occ == caret {
            continue;
        }
        let start = buf.byte_to_char(occ.start);
        let end = buf.byte_to_char(occ.end);
        for_each_galley_span_rect(galley, galley_pos, clip, start, end, |rect| {
            ui.painter().rect_filled(rect, 2.0, fill);
            ui.painter().rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
        });
    }
}

fn markdown_heading_level(trimmed: &str) -> Option<usize> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && matches!(trimmed.as_bytes().get(hashes), Some(b' ' | b'\t')) {
        Some(hashes)
    } else {
        None
    }
}

fn is_scope_header(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('{') || trimmed.ends_with(':') || trimmed.ends_with('(') || trimmed.ends_with('[') {
        return true;
    }
    if markdown_heading_level(trimmed).is_some() {
        return true;
    }
    const PREFIXES: &[&str] =
        &["fn ", "pub ", "struct ", "enum ", "impl ", "trait ", "class ", "def ", "function ", "mod "];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

/// Finds up to `max_lines` enclosing scope header lines above `top_line` (0-based), returned outer-to-inner
/// as `(0_based_line, trimmed_preview)`. Scans at most 400 lines above `top_line`.
pub fn sticky_scope_lines(text: &str, top_line: usize, max_lines: usize) -> Vec<(usize, String)> {
    if top_line == 0 || max_lines == 0 {
        return Vec::new();
    }
    let start_line = top_line.saturating_sub(MAX_STICKY_SCAN_LINES);
    let window: Vec<(usize, &str)> =
        text.lines().enumerate().skip(start_line).take(top_line - start_line + 1).collect();
    if window.len() < 2 {
        return Vec::new();
    }
    let (_, top_text) = window[window.len() - 1];
    let top_trimmed = top_text.trim();
    let mut min_indent = if top_trimmed.is_empty() { usize::MAX } else { indent_columns(top_text, 4) };
    let mut min_heading = markdown_heading_level(top_trimmed).unwrap_or(usize::MAX);
    let mut found_code_scope = false;
    let mut out: Vec<(usize, String)> = Vec::new();

    for &(line_idx, line) in window[..window.len() - 1].iter().rev() {
        if out.len() >= max_lines {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = indent_columns(line, 4);
        if indent < min_indent {
            min_indent = indent;
            if is_scope_header(trimmed) {
                out.push((line_idx, trimmed.to_owned()));
                found_code_scope = true;
                if min_indent == 0 {
                    break;
                }
            }
        } else if indent == 0 && min_indent == 0 && !found_code_scope {
            if let Some(lvl) = markdown_heading_level(trimmed) {
                if lvl < min_heading {
                    min_heading = lvl;
                    out.push((line_idx, trimmed.to_owned()));
                    if lvl == 1 {
                        break;
                    }
                }
            }
        }
    }
    out.reverse();
    out
}

/// Highlights the bracket at `caret` and its matching partner (when within `match_bracket`'s 256 KiB window).
#[allow(clippy::too_many_arguments)]
pub fn paint_brackets_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    buf: &Buffer,
    caret: usize,
    char_w: f32,
    proj: Option<&FoldProjection>,
    pal: &Palette,
) {
    let Some((a, b)) = editor_core::smart::match_bracket(buf, caret) else { return };
    let clip = ui.clip_rect();
    let fill = pal.accent.gamma_multiply(0.18);
    let stroke = Stroke::new(1.0, pal.accent);
    for byte_pos in [a, b] {
        let ch = if let Some(p) = proj {
            if p.is_doc_byte_hidden(byte_pos).is_some() {
                continue;
            }
            let vis = p.doc_byte_to_vis(byte_pos);
            p.visible_text.get(..vis).map_or(0, |s| s.chars().count())
        } else {
            buf.byte_to_char(byte_pos)
        };
        let r = galley.pos_from_cursor(CCursor::new(ch)).translate(galley_pos.to_vec2());
        if r.max.y < clip.top() || r.min.y > clip.bottom() {
            continue;
        }
        let box_rect = Rect::from_min_max(r.min, pos2(r.min.x + char_w.max(6.0), r.max.y));
        ui.painter().rect_filled(box_rect, 2.0, fill);
        ui.painter().rect_stroke(box_rect, 2.0, stroke, egui::StrokeKind::Inside);
    }
}

/// Paints subtle 1px vertical indentation guides for visible lines in the standard editor,
/// highlighting `active_col` (the caret's enclosing guide column) when present.
#[allow(clippy::too_many_arguments)]
pub fn paint_indent_guides_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    buf: &Buffer,
    char_w: f32,
    tab_width: usize,
    active_col: Option<usize>,
    proj: Option<&FoldProjection>,
    pal: &Palette,
) {
    let clip = ui.clip_rect();
    let inactive_stroke = Stroke::new(1.0, pal.line);
    let active_stroke = Stroke::new(1.0, pal.dim.gamma_multiply(0.55));
    let mut line_idx = 0usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let y = galley_pos.y + row.pos.y;
        let doc_line = proj.map_or(line_idx, |p| p.doc_line(line_idx));
        if starts_line && y + row.height() >= clip.top() && y <= clip.bottom() && doc_line < buf.len_lines() {
            let cols = buf.line_indent_columns(doc_line, tab_width);
            if cols >= 2 {
                let step = if tab_width == 4 && !cols.is_multiple_of(4) { 2 } else { tab_width };
                for stop in guide_stops(cols, step) {
                    let x = (galley_pos.x + stop as f32 * char_w).round();
                    if x >= clip.left() && x <= clip.right() {
                        let stroke = if active_col == Some(stop) { active_stroke } else { inactive_stroke };
                        ui.painter().line_segment([pos2(x, y), pos2(x, y + row.height())], stroke);
                    }
                }
            }
        }
        if starts_line && y > clip.bottom() {
            break;
        }
        starts_line = row.ends_with_newline;
        line_idx += usize::from(starts_line);
    }
}

/// Paints subtle 1px vertical indentation guides for a single visible row in the large-file editor.
pub fn paint_indent_guides_row(
    painter: &egui::Painter,
    rect: Rect,
    origin_x: f32,
    prefix: &str,
    char_w: f32,
    tab_width: usize,
    pal: &Palette,
) {
    let cols = indent_columns(prefix, tab_width);
    let step = if tab_width == 4 && !cols.is_multiple_of(4) { 2 } else { tab_width };
    let stroke = Stroke::new(1.0, pal.line);
    for stop in guide_stops(cols, step) {
        let x = (origin_x + stop as f32 * char_w).round();
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
    }
}

/// Paints a subtle error band, gutter bar, underline, inline hint, and hover popover for a visible diagnostic line.
#[allow(clippy::too_many_arguments)]
pub fn paint_diagnostic_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    gutter_left: f32,
    diag_line: usize,
    diag_col: usize,
    message: &str,
    caret_line: usize,
    proj: Option<&FoldProjection>,
    pal: &Palette,
) {
    let clip = ui.clip_rect();
    let mut vis_line = 0usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let y = galley_pos.y + row.pos.y;
        let line = proj.map_or(vis_line, |p| p.doc_line(vis_line)) + 1;
        if starts_line && line == diag_line {
            if y + row.height() >= clip.top() && y <= clip.bottom() {
                let band = Rect::from_min_max(pos2(clip.left(), y), pos2(clip.right(), y + row.height()));
                ui.painter().rect_filled(band, 0.0, pal.danger().gamma_multiply(0.10));
                let bar = Rect::from_min_max(
                    pos2(gutter_left - 7.0, y + 1.0),
                    pos2(gutter_left - 5.0, y + row.height() - 1.0),
                );
                ui.painter().rect_filled(bar, 1.0, pal.danger());
                let row_x = galley_pos.x + row.pos.x;
                let span_end = (row_x + row.size.x).max(row_x + 12.0).min(clip.right());
                let underline_y = (y + row.height() - 1.0).round();
                ui.painter().line_segment(
                    [pos2(row_x.max(clip.left()), underline_y), pos2(span_end, underline_y)],
                    Stroke::new(1.5, pal.danger().gamma_multiply(0.75)),
                );
                let hit_rect = band.expand2(egui::vec2(0.0, 4.0));
                let hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pt| hit_rect.contains(pt));
                if hovered {
                    egui::Tooltip::always_open(
                        ui.ctx().clone(),
                        ui.layer_id(),
                        ui.scope_id().with(("diag_tooltip", diag_line, diag_col)),
                        egui::PopupAnchor::Pointer,
                    )
                    .gap(8.0)
                    .show(|ui| {
                        ui.set_max_width(380.0);
                        ui.label(egui::RichText::new(message).color(pal.danger()).size(12.0));
                        ui.label(
                            egui::RichText::new(format!("Ln {diag_line}, Col {diag_col}")).color(pal.dim).size(11.0),
                        );
                    });
                } else if line == caret_line {
                    let short: String = message.chars().take(72).collect();
                    let label = if message.chars().count() > 72 { format!("{short}…") } else { short };
                    let galley = ui.painter().layout_no_wrap(label, FontId::proportional(12.0), pal.danger());
                    let pad = egui::vec2(6.0, 2.0);
                    let text_pos =
                        pos2(clip.right() - 16.0 - galley.size().x, y + (row.height() - galley.size().y) * 0.5);
                    let pill = Rect::from_min_size(text_pos - pad, galley.size() + pad * 2.0);
                    ui.painter().rect_filled(pill, 3.0, pal.raised());
                    ui.painter().rect_stroke(
                        pill,
                        3.0,
                        Stroke::new(1.0, pal.danger().gamma_multiply(0.45)),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().galley(text_pos, galley, pal.danger());
                }
            }
            break;
        }
        if starts_line && line > diag_line {
            break;
        }
        starts_line = row.ends_with_newline;
        vis_line += usize::from(starts_line);
    }
}

/// Paints lightweight 2px overview ticks along the right edge of `viewport` for matches, diagnostics, and caret.
#[allow(clippy::too_many_arguments)]
pub fn paint_overview_ticks(
    ui: &Ui,
    viewport: Rect,
    total_lines: usize,
    caret_line: usize,
    matches: &[Range<usize>],
    buf: &Buffer,
    diag_line: Option<usize>,
    pal: &Palette,
) {
    if total_lines == 0 || viewport.height() < 24.0 {
        return;
    }
    let painter = ui.painter();
    let x0 = viewport.right() - 5.0;
    let x1 = viewport.right() - 1.0;
    let y_for = |line_1based: usize| {
        let frac = (line_1based.saturating_sub(1) as f32 / total_lines.max(1) as f32).clamp(0.0, 1.0);
        viewport.top() + frac * (viewport.height() - 3.0)
    };
    if !matches.is_empty() {
        let step = (matches.len() / MAX_OVERVIEW_TICKS).max(1);
        let color = pal.warn();
        for m in matches.iter().step_by(step) {
            let line = buf.line_of(m.start) + 1;
            let y = y_for(line);
            painter.rect_filled(Rect::from_min_max(pos2(x0, y), pos2(x1, y + 2.0)), 0.0, color);
        }
    }
    if let Some(dline) = diag_line {
        let y = y_for(dline);
        painter.rect_filled(Rect::from_min_max(pos2(x0 - 1.0, y), pos2(x1, y + 3.0)), 0.0, pal.danger());
    }
    let cy = y_for(caret_line);
    painter.rect_filled(Rect::from_min_max(pos2(x0 - 1.0, cy), pos2(x1, cy + 2.0)), 0.0, pal.accent);
}

/// 0-based inclusive foldable line range (`end_line > start_line`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldRange {
    pub start_line: usize,
    pub end_line: usize,
}

/// Detects foldable multi-line `{ ... }` / `[ ... ]` blocks and Markdown `#`..`######` heading sections.
/// Returns ranges deduplicated by `start_line` (keeping the widest range per start line), sorted by `start_line`.
pub fn foldable_ranges(text: &str) -> Vec<FoldRange> {
    if text.is_empty() || text.len() > MAX_FOLD_SCAN_BYTES {
        return Vec::new();
    }
    let mut by_start: BTreeMap<usize, usize> = BTreeMap::new();
    let mut record = |start_line: usize, end_line: usize| {
        if end_line > start_line {
            by_start.entry(start_line).and_modify(|e| *e = (*e).max(end_line)).or_insert(end_line);
        }
    };
    let mut open_delims: Vec<(u8, usize)> = Vec::new();
    let mut open_headings: Vec<(usize, usize)> = Vec::new();
    let mut in_fence = false;
    let mut last_line = 0usize;
    let mut has_lines = false;

    for (line_idx, line) in text.lines().enumerate() {
        has_lines = true;
        last_line = line_idx;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            if let Some(level) = markdown_heading_level(trimmed) {
                while open_headings.last().is_some_and(|&(prev_level, _)| prev_level >= level) {
                    if let Some((_, start_line)) = open_headings.pop() {
                        record(start_line, line_idx.saturating_sub(1));
                    }
                }
                open_headings.push((level, line_idx));
            }
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                break;
            }
            if b == b'"' || (b == b'\'' && bytes[i + 1..].contains(&b'\'')) {
                quote = Some(b);
                i += 1;
                continue;
            }
            match b {
                b'{' | b'[' => open_delims.push((b, line_idx)),
                b'}' | b']' => {
                    let expected = if b == b'}' { b'{' } else { b'[' };
                    if let Some(pos) = open_delims.iter().rposition(|&(ch, _)| ch == expected) {
                        let (_, start_line) = open_delims[pos];
                        open_delims.truncate(pos);
                        record(start_line, line_idx);
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    if has_lines {
        for (_, start_line) in open_headings {
            record(start_line, last_line);
        }
    }
    by_start.into_iter().map(|(start_line, end_line)| FoldRange { start_line, end_line }).collect()
}

/// Returns the foldable range starting at `line`, or the innermost enclosing foldable range containing `line`.
pub fn fold_range_at(text: &str, line: usize) -> Option<FoldRange> {
    let ranges = foldable_ranges(text);
    if let Ok(idx) = ranges.binary_search_by_key(&line, |r| r.start_line) {
        return Some(ranges[idx]);
    }
    ranges
        .into_iter()
        .filter(|r| r.start_line <= line && line <= r.end_line)
        .min_by_key(|r| (r.end_line - r.start_line, std::cmp::Reverse(r.start_line)))
}

/// Visual projection of a document with folded line bodies collapsed while preserving lossless byte mapping.
#[derive(Debug, Clone)]
pub struct FoldProjection {
    pub visible_text: String,
    segments: Vec<(Range<usize>, Range<usize>)>,
    vis_to_doc_line: Vec<usize>,
    pub folded_counts: HashMap<usize, usize>,
    hidden: Vec<(Range<usize>, usize)>,
}

impl FoldProjection {
    /// Builds a visual projection collapsing lines `(start_line + 1)..=end_line` for each range in `ranges`
    /// whose `start_line` is in `folded_starts`. Returns `None` immediately when no active fold applies.
    pub fn build(full_text: &str, ranges: &[FoldRange], folded_starts: &BTreeSet<usize>) -> Option<Self> {
        if folded_starts.is_empty() || ranges.is_empty() || full_text.is_empty() {
            return None;
        }
        if !ranges.iter().any(|r| r.end_line > r.start_line && folded_starts.contains(&r.start_line)) {
            return None;
        }

        let mut line_starts = vec![0usize];
        for (i, &b) in full_text.as_bytes().iter().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        let total_lines = line_starts.len();
        let max_line =
            if full_text.ends_with('\n') { total_lines.saturating_sub(2) } else { total_lines.saturating_sub(1) };
        let line_start = |l: usize| line_starts.get(l).copied().unwrap_or(full_text.len());
        let line_end = |l: usize| line_starts.get(l + 1).copied().unwrap_or(full_text.len());

        let mut active: Vec<(usize, usize)> = ranges
            .iter()
            .filter(|r| folded_starts.contains(&r.start_line) && r.start_line < max_line)
            .map(|r| (r.start_line, r.end_line.min(max_line)))
            .filter(|&(s, e)| e > s)
            .collect();
        if active.is_empty() {
            return None;
        }
        active.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

        let mut hidden: Vec<(Range<usize>, usize)> = Vec::new();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        let mut covered_end: Option<usize> = None;
        for (start_line, end_line) in active {
            let hs = start_line + 1;
            let he = end_line;
            let unc_start = covered_end.map_or(hs, |ce| hs.max(ce + 1));
            if unc_start <= he {
                let b_start = line_start(unc_start);
                let b_end = line_end(he);
                if b_start < b_end {
                    hidden.push((b_start..b_end, start_line));
                }
                covered_end = Some(he);
            }
            if let Some(last) = merged.last_mut() {
                if hs <= last.1 + 1 {
                    last.1 = last.1.max(he);
                    continue;
                }
            }
            merged.push((hs, he));
        }
        if merged.is_empty() {
            return None;
        }

        let mut visible_text = String::with_capacity(full_text.len());
        let mut segments = Vec::with_capacity(merged.len() + 1);
        let mut vis_to_doc_line = Vec::with_capacity(total_lines);
        let mut folded_counts = HashMap::with_capacity(merged.len());

        let mut doc_cursor_line = 0usize;
        let mut doc_cursor_byte = 0usize;
        for &(hs, he) in &merged {
            let vis_start = visible_text.len();
            let doc_seg_end = line_start(hs);
            if let Some(slice) = full_text.get(doc_cursor_byte..doc_seg_end) {
                visible_text.push_str(slice);
            }
            let vis_end = visible_text.len();
            segments.push((vis_start..vis_end, doc_cursor_byte..doc_seg_end));
            vis_to_doc_line.extend(doc_cursor_line..hs);
            if let Some(vis_header) = vis_to_doc_line.len().checked_sub(1) {
                folded_counts.insert(vis_header, he - hs + 1);
            }
            doc_cursor_line = he + 1;
            doc_cursor_byte = line_end(he);
        }

        let vis_tail_start = visible_text.len();
        if let Some(tail) = full_text.get(doc_cursor_byte..) {
            visible_text.push_str(tail);
        }
        let vis_tail_end = visible_text.len();
        segments.push((vis_tail_start..vis_tail_end, doc_cursor_byte..full_text.len()));
        if doc_cursor_line < total_lines {
            vis_to_doc_line.extend(doc_cursor_line..total_lines);
        } else if visible_text.ends_with('\n') {
            vis_to_doc_line.push(doc_cursor_line);
        }

        Some(Self { visible_text, segments, vis_to_doc_line, folded_counts, hidden })
    }

    /// Maps a 0-based visual line index to its real 0-based document line index.
    pub fn doc_line(&self, vis_line: usize) -> usize {
        self.vis_to_doc_line.get(vis_line).copied().unwrap_or_else(|| {
            self.vis_to_doc_line
                .last()
                .map_or(vis_line, |&last| last.saturating_add(vis_line + 1 - self.vis_to_doc_line.len()))
        })
    }

    /// Returns the 0-based visual line index of `doc_line` if that document line is currently visible.
    pub fn vis_line_of_doc(&self, doc_line: usize) -> Option<usize> {
        self.vis_to_doc_line.binary_search(&doc_line).ok()
    }

    /// Maps a document byte offset to a UTF-8-aligned visual byte offset, clamping cleanly inside hidden ranges.
    pub fn doc_byte_to_vis(&self, doc_byte: usize) -> usize {
        let mut vis = self.visible_text.len();
        for (vis_seg, doc_seg) in &self.segments {
            if doc_byte < doc_seg.start {
                vis = vis_seg.start;
                break;
            }
            if doc_byte <= doc_seg.end {
                vis = vis_seg.start + (doc_byte - doc_seg.start);
                break;
            }
        }
        vis = vis.min(self.visible_text.len());
        while vis > 0 && !self.visible_text.is_char_boundary(vis) {
            vis -= 1;
        }
        vis
    }

    /// Maps a visual byte offset to its document byte offset (mapping fold seams to the start of the
    /// visible segment after the fold so cursor placement never lands inside hidden lines).
    pub fn vis_byte_to_doc(&self, vis_byte: usize) -> usize {
        let clamped = vis_byte.min(self.visible_text.len());
        for (vis_seg, doc_seg) in &self.segments {
            if clamped < vis_seg.end {
                return doc_seg.start + clamped.saturating_sub(vis_seg.start);
            }
        }
        self.segments.last().map_or(clamped, |(_, doc_seg)| doc_seg.end)
    }

    /// Maps the exclusive end of a non-empty visual range to its document byte offset without crossing a fold seam.
    pub fn vis_end_to_doc(&self, vis_end: usize) -> usize {
        let clamped = vis_end.min(self.visible_text.len());
        for (vis_seg, doc_seg) in &self.segments {
            if clamped <= vis_seg.end && !vis_seg.is_empty() {
                return doc_seg.start + clamped.saturating_sub(vis_seg.start);
            }
        }
        self.segments.last().map_or(clamped, |(_, doc_seg)| doc_seg.end)
    }

    /// Returns `Some(enclosing_start_line)` if `doc_byte` falls inside a hidden folded body.
    pub fn is_doc_byte_hidden(&self, doc_byte: usize) -> Option<usize> {
        let idx = self.hidden.partition_point(|(r, _)| r.end <= doc_byte);
        self.hidden.get(idx).and_then(|(r, start_line)| r.contains(&doc_byte).then_some(*start_line))
    }

    /// Computes a minimal UTF-8-safe `(doc_byte_range, replacement)` edit on the full document corresponding to
    /// changing `old_vis` to `new_vis`, keeping hidden folded lines preserved across visible edits.
    pub fn map_edit(&self, old_vis: &str, new_vis: &str) -> Option<(Range<usize>, String)> {
        if old_vis == new_vis {
            return None;
        }
        let old_b = old_vis.as_bytes();
        let new_b = new_vis.as_bytes();
        let mut prefix = old_b.iter().zip(new_b).take_while(|(a, b)| a == b).count();
        while prefix > 0 && (!old_vis.is_char_boundary(prefix) || !new_vis.is_char_boundary(prefix)) {
            prefix -= 1;
        }
        let max_suffix = (old_b.len() - prefix).min(new_b.len() - prefix);
        let mut suffix = old_b[prefix..]
            .iter()
            .rev()
            .zip(new_b[prefix..].iter().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();
        while suffix > 0
            && (!old_vis.is_char_boundary(old_b.len() - suffix) || !new_vis.is_char_boundary(new_b.len() - suffix))
        {
            suffix -= 1;
        }
        let vis_start = prefix;
        let vis_end = old_b.len() - suffix;
        let new_end = new_b.len() - suffix;
        let inserted = new_vis.get(prefix..new_end)?.to_owned();
        let doc_range = if vis_start == vis_end {
            let pos = self.vis_byte_to_doc(vis_start);
            pos..pos
        } else {
            let doc_start = self.vis_byte_to_doc(vis_start);
            let doc_end = self.vis_end_to_doc(vis_end);
            doc_start.min(doc_end)..doc_start.max(doc_end)
        };
        Some((doc_range, inserted))
    }
}

/// Paints 6x6 geometric fold chevrons (`>` folded, `v` expanded) in the gutter for visible foldable start lines,
/// plus an inline `... +N lines` (or `...`) pill badge at the end of folded start lines.
/// Returns `Some(start_line)` if a chevron or folded pill was clicked.
#[allow(clippy::too_many_arguments)]
pub fn paint_fold_chevrons_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    gutter_x: f32,
    ranges: &[FoldRange],
    folded: &BTreeSet<usize>,
    folded_counts: Option<&HashMap<usize, usize>>,
    pal: &Palette,
) -> Option<usize> {
    if ranges.is_empty() {
        return None;
    }
    let clip = ui.clip_rect();
    let painter = ui.painter();
    let mut clicked = None;
    let mut range_idx = 0usize;
    let mut line_idx = 0usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let y = galley_pos.y + row.pos.y;
        if starts_line {
            if y > clip.bottom() {
                break;
            }
            while range_idx < ranges.len() && ranges[range_idx].start_line < line_idx {
                range_idx += 1;
            }
            if y + row.height() >= clip.top() && ranges.get(range_idx).is_some_and(|r| r.start_line == line_idx) {
                let is_folded = folded.contains(&line_idx);
                let cx = gutter_x;
                let cy = y + row.height() * 0.5;
                let hit_rect = Rect::from_center_size(pos2(cx, cy), egui::vec2(12.0, row.height().max(12.0)));
                let resp = ui
                    .interact(hit_rect, ui.scope_id().with(("fold-chevron", line_idx)), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    clicked = Some(line_idx);
                }
                let color = if is_folded { pal.accent } else { pal.dim };
                let stroke = Stroke::new(1.25, color);
                if is_folded {
                    painter.line_segment([pos2(cx - 2.0, cy - 3.0), pos2(cx + 2.0, cy)], stroke);
                    painter.line_segment([pos2(cx + 2.0, cy), pos2(cx - 2.0, cy + 3.0)], stroke);
                    let badge_text = match folded_counts.and_then(|m| m.get(&line_idx)) {
                        Some(&1) => "... +1 line".to_owned(),
                        Some(&n) if n > 1 => format!("... +{n} lines"),
                        _ => "...".to_owned(),
                    };
                    let badge = painter.layout_no_wrap(badge_text, FontId::monospace(11.0), pal.dim);
                    let pad = egui::vec2(4.0, 1.0);
                    let text_pos =
                        pos2(galley_pos.x + row.pos.x + row.size.x + 6.0, y + (row.height() - badge.size().y) * 0.5);
                    let pill = Rect::from_min_size(text_pos - pad, badge.size() + pad * 2.0);
                    if pill.left() <= clip.right() {
                        let pill_resp = ui
                            .interact(pill, ui.scope_id().with(("fold-pill", line_idx)), egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if pill_resp.clicked() {
                            clicked = Some(line_idx);
                        }
                        let border = if pill_resp.hovered() { pal.accent } else { pal.line };
                        let fg = if pill_resp.hovered() { pal.accent_text } else { pal.dim };
                        painter.rect_filled(pill, 3.0, pal.raised());
                        painter.rect_stroke(pill, 3.0, Stroke::new(1.0, border), egui::StrokeKind::Inside);
                        painter.galley(text_pos, badge, fg);
                    }
                } else {
                    painter.line_segment([pos2(cx - 3.0, cy - 2.0), pos2(cx, cy + 2.0)], stroke);
                    painter.line_segment([pos2(cx, cy + 2.0), pos2(cx + 3.0, cy - 2.0)], stroke);
                }
            }
        }
        starts_line = row.ends_with_newline;
        line_idx += usize::from(starts_line);
    }
    clicked
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[inline]
fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

/// Parses a CSS-style hex color literal (`#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA`, ASCII hex digits only).
pub fn parse_hex_color(s: &str) -> Option<Color32> {
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(b'#') {
        return None;
    }
    match bytes.len() {
        4 => {
            let r = hex_nibble(bytes[1])? * 17;
            let g = hex_nibble(bytes[2])? * 17;
            let b = hex_nibble(bytes[3])? * 17;
            Some(Color32::from_rgb(r, g, b))
        }
        5 => {
            let r = hex_nibble(bytes[1])? * 17;
            let g = hex_nibble(bytes[2])? * 17;
            let b = hex_nibble(bytes[3])? * 17;
            let a = hex_nibble(bytes[4])? * 17;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        7 => {
            let r = hex_byte(bytes[1], bytes[2])?;
            let g = hex_byte(bytes[3], bytes[4])?;
            let b = hex_byte(bytes[5], bytes[6])?;
            Some(Color32::from_rgb(r, g, b))
        }
        9 => {
            let r = hex_byte(bytes[1], bytes[2])?;
            let g = hex_byte(bytes[3], bytes[4])?;
            let b = hex_byte(bytes[5], bytes[6])?;
            let a = hex_byte(bytes[7], bytes[8])?;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        _ => None,
    }
}

/// Finds up to `cap` standalone hex color literals (`#RGB`/`#RGBA`/`#RRGGBB`/`#RRGGBBAA`) strictly inside `visible`.
pub fn find_visible_hex_colors(text: &str, visible: Range<usize>, cap: usize) -> Vec<(Range<usize>, Color32)> {
    if cap == 0 || text.is_empty() {
        return Vec::new();
    }
    let mut vis_start = visible.start.min(text.len());
    while vis_start > 0 && !text.is_char_boundary(vis_start) {
        vis_start -= 1;
    }
    let mut vis_end = visible.end.min(text.len());
    while vis_end < text.len() && !text.is_char_boundary(vis_end) {
        vis_end += 1;
    }
    if vis_start >= vis_end {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = vis_start;
    while i < vis_end && out.len() < cap {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        if i > 0 && is_ident_byte(bytes[i - 1]) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
            j += 1;
        }
        let digits = j - (i + 1);
        let right_ok = j == bytes.len() || !is_ident_byte(bytes[j]);
        if right_ok && matches!(digits, 3 | 4 | 6 | 8) && j <= vis_end {
            if let Some(color) = text.get(i..j).and_then(parse_hex_color) {
                out.push((i..j, color));
            }
        }
        i = j;
    }
    out
}

/// Paints crisp 2.5px inline color bars beneath visible hex color literals, with an anchored hover swatch tooltip.
pub fn paint_color_swatches_galley(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: Pos2,
    visible: Range<usize>,
    pal: &Palette,
) {
    let text = galley.text();
    let matches = find_visible_hex_colors(text, visible, MAX_COLOR_SWATCHES);
    if matches.is_empty() {
        return;
    }
    let clip = ui.clip_rect();
    let painter = ui.painter();
    let border = Stroke::new(1.0, pal.line_strong());
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let mut hovered_swatch: Option<(&str, Color32)> = None;
    let mut last_byte = 0usize;
    let mut last_char = 0usize;

    for (range, color) in &matches {
        let Some(prefix) = text.get(last_byte..range.start) else { continue };
        let Some(literal) = text.get(range.clone()) else { continue };
        let start_char = last_char + prefix.chars().count();
        let end_char = start_char + literal.len();
        last_byte = range.end;
        last_char = end_char;

        let alpha = color.a();
        for_each_galley_span_rect(galley, galley_pos, clip, start_char, end_char, |rect| {
            let bar =
                Rect::from_min_max(pos2(rect.min.x, (rect.max.y - 2.5).max(rect.min.y)), pos2(rect.max.x, rect.max.y));
            if alpha < 255 {
                painter.rect_filled(bar, 1.0, pal.raised());
            }
            painter.rect_filled(bar, 1.0, *color);
            painter.rect_stroke(bar, 1.0, border, egui::StrokeKind::Outside);
            if hovered_swatch.is_none() && hover_pos.is_some_and(|pt| rect.expand2(egui::vec2(1.0, 2.0)).contains(pt)) {
                hovered_swatch = Some((literal, *color));
            }
        });
    }

    if let Some((literal, color)) = hovered_swatch {
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        let rgb_label = if a == 255 { format!("rgb({r}, {g}, {b})") } else { format!("rgba({r}, {g}, {b}, {a})") };
        egui::Tooltip::always_open(
            ui.ctx().clone(),
            ui.layer_id(),
            ui.scope_id().with("color_swatch_tooltip"),
            egui::PopupAnchor::Pointer,
        )
        .gap(8.0)
        .show(|ui| {
            ui.horizontal(|ui| {
                let (swatch_rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                if a < 255 {
                    ui.painter().rect_filled(swatch_rect, 2.0, pal.raised());
                }
                ui.painter().rect_filled(swatch_rect, 2.0, color);
                ui.painter().rect_stroke(swatch_rect, 2.0, border, egui::StrokeKind::Inside);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(literal).monospace().color(pal.fg).size(12.0));
                    ui.label(egui::RichText::new(rgb_label).monospace().color(pal.dim).size(11.0));
                });
            });
        });
    }
}

/// Paints subtle 1px vertical column ruler lines clipped to `viewport` for each positive column in `columns`.
pub fn paint_column_rulers(ui: &Ui, galley_pos: Pos2, viewport: Rect, char_w: f32, columns: &[usize], pal: &Palette) {
    if columns.is_empty() || char_w <= 0.0 || !viewport.is_positive() {
        return;
    }
    let clip = ui.clip_rect().intersect(viewport);
    if !clip.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(clip);
    let stroke = Stroke::new(1.0, pal.line.gamma_multiply(0.6));
    for &col in columns {
        if col == 0 {
            continue;
        }
        let x = (galley_pos.x + col as f32 * char_w).round();
        if x.is_finite() && x >= clip.left() && x <= clip.right() {
            painter.line_segment([pos2(x, clip.top()), pos2(x, clip.bottom())], stroke);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indent_columns_and_guide_stops_handle_spaces_and_tabs() {
        assert_eq!(indent_columns("    foo", 4), 4);
        assert_eq!(indent_columns("\t\tfoo", 4), 8);
        assert_eq!(indent_columns("  x", 4), 2);
        assert_eq!(indent_columns("plain", 4), 0);
        assert_eq!(guide_stops(8, 4).collect::<Vec<_>>(), vec![4]);
        assert_eq!(guide_stops(12, 4).collect::<Vec<_>>(), vec![4, 8]);
        assert_eq!(guide_stops(6, 2).collect::<Vec<_>>(), vec![2, 4]);
    }

    #[test]
    fn diff_marks_detects_added_modified_and_deleted_lines() {
        let saved = Buffer::from_text("one\ntwo\nthree\n");
        let added = Buffer::from_text("one\ntwo\nnew\nthree\n");
        assert_eq!(diff_marks(&saved, &added).get(&3), Some(&ChangeKind::Added));
        let modified = Buffer::from_text("one\nTWO\nthree\n");
        assert_eq!(diff_marks(&saved, &modified).get(&2), Some(&ChangeKind::Modified));
        let deleted = Buffer::from_text("one\nthree\n");
        assert_eq!(diff_marks(&saved, &deleted).get(&2), Some(&ChangeKind::Deleted));
    }

    #[test]
    fn occurrence_needle_handles_selection_and_cursor_word() {
        let text = "fn alpha_1(x: i32) {\n    let alpha_1 = x;\n}\n";
        // Collapsed cursor inside identifier.
        assert_eq!(occurrence_needle(text, 5..5), Some(("alpha_1", true)));
        // Collapsed cursor on single-char identifier (`x`) is ignored (< 2 chars).
        assert_eq!(occurrence_needle(text, 11..11), None);
        // Collapsed cursor on punctuation/whitespace is ignored.
        assert_eq!(occurrence_needle(text, 20..20), None);
        // Non-empty single-line selection uses exact slice with whole_word = false.
        assert_eq!(occurrence_needle(text, 3..8), Some(("alpha", false)));
        // Multi-line selection or whitespace-only selection is ignored.
        assert_eq!(occurrence_needle(text, 15..25), None);
        assert_eq!(occurrence_needle(text, 21..25), None);
        // Over-long selection (> 128 bytes) is ignored.
        let long = "a".repeat(130);
        assert_eq!(occurrence_needle(&long, 0..129), None);
        assert_eq!(occurrence_needle(&long, 0..128), Some((&long[..128], false)));
    }

    #[test]
    fn find_visible_occurrences_respects_bounds_whole_word_and_cap() {
        let text = "foo foobar bar_foo foo foo foo";
        // Whole-word matches only standalone `foo` inside visible range.
        let occs = find_visible_occurrences(text, 0..text.len(), "foo", true, 200);
        assert_eq!(occs, vec![0..3, 19..22, 23..26, 27..30]);
        // Non-whole-word matches substrings too.
        let sub = find_visible_occurrences(text, 0..18, "foo", false, 200);
        assert_eq!(sub, vec![0..3, 4..7, 15..18]);
        // Cap is respected.
        let capped = find_visible_occurrences(text, 0..text.len(), "foo", true, 2);
        assert_eq!(capped, vec![0..3, 19..22]);
        // Visible slice boundary still checks whole-word against full text.
        let slice_only = find_visible_occurrences(text, 4..10, "foo", true, 200);
        assert!(slice_only.is_empty(), "foobar should not match whole-word foo");
    }

    #[test]
    fn active_indent_col_tracks_enclosing_guide_stop() {
        assert_eq!(active_indent_col(0, 4), None);
        assert_eq!(active_indent_col(4, 4), Some(4));
        assert_eq!(active_indent_col(8, 4), Some(4));
        assert_eq!(active_indent_col(12, 4), Some(8));
        assert_eq!(active_indent_col(6, 2), Some(4));
    }

    #[test]
    fn sticky_scope_lines_finds_nested_scopes_and_markdown_headings() {
        let code = "\
mod outer {
    struct Thing {
        a: i32,
    }
    impl Thing {
        fn work(&self) {
            if true {
                let x = 1;
            }
        }
    }
}
";
        // top_line == 0 never triggers.
        assert!(sticky_scope_lines(code, 0, 3).is_empty());
        // Inside `let x = 1;` (line 7): up to 3 enclosing scopes outer-to-inner.
        let scopes = sticky_scope_lines(code, 7, 3);
        assert_eq!(
            scopes,
            vec![(4, "impl Thing {".to_owned()), (5, "fn work(&self) {".to_owned()), (6, "if true {".to_owned()),]
        );
        // With max_lines = 4, includes `mod outer {` too.
        let all_scopes = sticky_scope_lines(code, 7, 4);
        assert_eq!(all_scopes[0], (0, "mod outer {".to_owned()));
        assert_eq!(all_scopes.len(), 4);

        // Markdown headings hierarchy.
        let md = "# Guide\nintro\n## Setup\ntext\n### Windows\nsteps\n";
        assert_eq!(
            sticky_scope_lines(md, 5, 3),
            vec![(0, "# Guide".to_owned()), (2, "## Setup".to_owned()), (4, "### Windows".to_owned()),]
        );
    }

    #[test]
    fn foldable_ranges_detects_braces_brackets_and_markdown_headings() {
        let code = "\
fn demo() {
    let items = [
        1,
        2,
    ];
    let inline = { 42 };
    let quoted = \"{\";
}
";
        assert_eq!(
            foldable_ranges(code),
            vec![FoldRange { start_line: 0, end_line: 7 }, FoldRange { start_line: 1, end_line: 4 }]
        );

        // Multiple blocks starting on the same line keep the widest range.
        let same_start = "let x = { [\n  1,\n]\n};\n";
        assert_eq!(foldable_ranges(same_start), vec![FoldRange { start_line: 0, end_line: 3 }]);

        // Markdown headings fold through the line before the next equal-or-higher heading or EOF.
        let md = "\
# Top
intro
## Sub A
body a
## Sub B
body b
# Tail
";
        assert_eq!(
            foldable_ranges(md),
            vec![
                FoldRange { start_line: 0, end_line: 5 },
                FoldRange { start_line: 2, end_line: 3 },
                FoldRange { start_line: 4, end_line: 5 },
            ]
        );
    }

    #[test]
    fn fold_range_at_prefers_starting_line_then_innermost_enclosing() {
        let code = "\
fn outer() {
    let arr = [
        1,
        2,
    ];
    let tail = 3;
}
";
        assert_eq!(fold_range_at(code, 0), Some(FoldRange { start_line: 0, end_line: 6 }));
        assert_eq!(fold_range_at(code, 1), Some(FoldRange { start_line: 1, end_line: 4 }));
        assert_eq!(fold_range_at(code, 2), Some(FoldRange { start_line: 1, end_line: 4 }));
        assert_eq!(fold_range_at(code, 5), Some(FoldRange { start_line: 0, end_line: 6 }));
        assert_eq!(fold_range_at("single line", 0), None);
    }

    #[test]
    fn parse_hex_color_supports_rgb_rgba_rrggbb_rrggbbaa_and_rejects_invalid() {
        assert_eq!(parse_hex_color("#f0a"), Some(Color32::from_rgb(0xff, 0x00, 0xaa)));
        assert_eq!(parse_hex_color("#F0A"), Some(Color32::from_rgb(0xff, 0x00, 0xaa)));
        assert_eq!(parse_hex_color("#f0a8"), Some(Color32::from_rgba_unmultiplied(0xff, 0x00, 0xaa, 0x88)));
        assert_eq!(parse_hex_color("#2dd4bf"), Some(Color32::from_rgb(0x2d, 0xd4, 0xbf)));
        assert_eq!(parse_hex_color("#11223344"), Some(Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0x44)));

        let invalids = ["", "#", "#1", "#12", "#12345", "#1234567", "#123456789", "2dd4bf", "#ggg", "#2dd4bz", "#é00"];
        for invalid in invalids {
            assert_eq!(parse_hex_color(invalid), None, "expected None for {invalid:?}");
        }
    }

    #[test]
    fn find_visible_hex_colors_respects_boundaries_cap_and_visible_window() {
        let text = "color: #f0a; border: #2dd4bf; bg: #11223344; tint: #f0a8;";
        let found = find_visible_hex_colors(text, 0..text.len(), 64);
        assert_eq!(
            found,
            vec![
                (7..11, Color32::from_rgb(0xff, 0x00, 0xaa)),
                (21..28, Color32::from_rgb(0x2d, 0xd4, 0xbf)),
                (34..43, Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0x44)),
                (51..56, Color32::from_rgba_unmultiplied(0xff, 0x00, 0xaa, 0x88)),
            ]
        );

        // Identifier neighbors and invalid digit runs must be ignored.
        let noisy = "foo#fff _#abc #fffg #fff_bar #12345 #1234567890 (\"#0f8\") #fff#000";
        let clean = find_visible_hex_colors(noisy, 0..noisy.len(), 64);
        let slices: Vec<&str> = clean.iter().map(|(r, _)| &noisy[r.clone()]).collect();
        assert_eq!(slices, vec!["#0f8", "#fff"]);

        // Visible window strictly filters matches and never splits a longer token into a shorter match.
        assert!(find_visible_hex_colors("#123456", 0..4, 64).is_empty());
        let mid = find_visible_hex_colors(text, 15..35, 64);
        assert_eq!(mid, vec![(21..28, Color32::from_rgb(0x2d, 0xd4, 0xbf))]);

        // Multibyte UTF-8 with unaligned visible bounds does not panic.
        let utf8 = "café #2dd4bf 🎨 #f0a";
        let utf8_found = find_visible_hex_colors(utf8, 4..utf8.len(), 64);
        let utf8_slices: Vec<&str> = utf8_found.iter().map(|(r, _)| &utf8[r.clone()]).collect();
        assert_eq!(utf8_slices, vec!["#2dd4bf", "#f0a"]);

        // Cap is strictly enforced.
        let many = "#111 #222 #333 #444";
        assert_eq!(find_visible_hex_colors(many, 0..many.len(), 2).len(), 2);
        assert!(find_visible_hex_colors(many, 0..many.len(), 0).is_empty());
    }

    #[test]
    fn paint_column_rulers_smoke_test_zero_panics() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let pal = crate::theme::DARK;
        let viewport = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 400.0));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(viewport), ..Default::default() }, |ui| {
            paint_column_rulers(ui, pos2(40.0, 0.0), viewport, 8.0, &[0, 80, 100, 120, 500], &pal);
            paint_column_rulers(ui, pos2(40.0, 0.0), viewport, 0.0, &[80], &pal);
            paint_column_rulers(ui, pos2(40.0, 0.0), Rect::NOTHING, 8.0, &[80], &pal);
            paint_column_rulers(ui, pos2(40.0, 0.0), viewport, 8.0, &[], &pal);
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty(), "expected at least one visible column ruler shape");
    }

    #[test]
    fn fold_projection_fast_path_and_nested_collapse() {
        let code = "\
fn outer() {
    let arr = [
        1,
        2,
    ];
    let tail = 3;
}
fn next() {
    let y = 4;
}
";
        let ranges = foldable_ranges(code);
        assert!(FoldProjection::build(code, &ranges, &BTreeSet::new()).is_none());
        assert!(FoldProjection::build(code, &ranges, &BTreeSet::from([99])).is_none());

        // Folding both outer (0..=6) and nested inner (1..=4) collapses lines 1..=6 under line 0.
        let proj = FoldProjection::build(code, &ranges, &BTreeSet::from([0, 1])).unwrap();
        assert_eq!(proj.visible_text, "fn outer() {\nfn next() {\n    let y = 4;\n}\n");
        assert_eq!(proj.doc_line(0), 0);
        assert_eq!(proj.doc_line(1), 7);
        assert_eq!(proj.doc_line(2), 8);
        assert_eq!(proj.doc_line(3), 9);
        assert_eq!(proj.doc_line(4), 10);
        assert_eq!(proj.vis_line_of_doc(0), Some(0));
        assert_eq!(proj.vis_line_of_doc(3), None);
        assert_eq!(proj.vis_line_of_doc(7), Some(1));
        assert_eq!(proj.folded_counts.get(&0), Some(&6));
        assert_eq!(proj.folded_counts.len(), 1);

        // Disjoint folds (1..=4 and 7..=9) keep outer header, tail, and next header visible.
        let proj2 = FoldProjection::build(code, &ranges, &BTreeSet::from([1, 7])).unwrap();
        assert_eq!(proj2.visible_text, "fn outer() {\n    let arr = [\n    let tail = 3;\n}\nfn next() {\n");
        assert_eq!(proj2.doc_line(0), 0);
        assert_eq!(proj2.doc_line(1), 1);
        assert_eq!(proj2.doc_line(2), 5);
        assert_eq!(proj2.doc_line(3), 6);
        assert_eq!(proj2.doc_line(4), 7);
        assert_eq!(proj2.doc_line(5), 10);
        assert_eq!(proj2.folded_counts.get(&1), Some(&3));
        assert_eq!(proj2.folded_counts.get(&4), Some(&2));
    }

    #[test]
    fn fold_projection_byte_mapping_and_hidden_detection() {
        let code = "fn a() {\n    x();\n}\nfn b() {}\n";
        let ranges = foldable_ranges(code);
        let proj = FoldProjection::build(code, &ranges, &BTreeSet::from([0])).unwrap();
        assert_eq!(proj.visible_text, "fn a() {\nfn b() {}\n");

        // Header bytes 0..=8 are visible; hidden body is bytes 9..20 ("    x();\n}\n"); line 3 starts at 20.
        assert_eq!(proj.is_doc_byte_hidden(0), None);
        assert_eq!(proj.is_doc_byte_hidden(8), None);
        assert_eq!(proj.is_doc_byte_hidden(9), Some(0));
        assert_eq!(proj.is_doc_byte_hidden(15), Some(0));
        assert_eq!(proj.is_doc_byte_hidden(19), Some(0));
        assert_eq!(proj.is_doc_byte_hidden(20), None);
        assert_eq!(proj.is_doc_byte_hidden(code.len()), None);

        // doc_byte_to_vis maps visible bytes exactly and clamps hidden bytes cleanly to the seam (9).
        assert_eq!(proj.doc_byte_to_vis(0), 0);
        assert_eq!(proj.doc_byte_to_vis(8), 8);
        assert_eq!(proj.doc_byte_to_vis(9), 9);
        assert_eq!(proj.doc_byte_to_vis(15), 9);
        assert_eq!(proj.doc_byte_to_vis(20), 9);
        assert_eq!(proj.doc_byte_to_vis(23), 12);
        assert_eq!(proj.doc_byte_to_vis(code.len()), proj.visible_text.len());
        assert_eq!(proj.doc_byte_to_vis(999), proj.visible_text.len());

        // vis_byte_to_doc maps seam (9) to doc 20 (start of line 3, never inside hidden body).
        assert_eq!(proj.vis_byte_to_doc(0), 0);
        assert_eq!(proj.vis_byte_to_doc(8), 8);
        assert_eq!(proj.vis_byte_to_doc(9), 20);
        assert_eq!(proj.vis_byte_to_doc(12), 23);
        assert_eq!(proj.vis_byte_to_doc(proj.visible_text.len()), code.len());
        // vis_end_to_doc stays on the left side of the seam (doc 9) so deleting `\n` never swallows hidden lines.
        assert_eq!(proj.vis_end_to_doc(9), 9);
        assert_eq!(proj.vis_end_to_doc(12), 23);
    }

    #[test]
    fn fold_projection_map_edit_preserves_hidden_lines_and_utf8() {
        let code = "fn café() {\n    let hidden = \"secret 🎨\";\n    return 42;\n}\nfn tail() {}\n";
        let ranges = foldable_ranges(code);
        let proj = FoldProjection::build(code, &ranges, &BTreeSet::from([0])).unwrap();
        let hidden_body = "    let hidden = \"secret 🎨\";\n    return 42;\n}\n";
        assert_eq!(proj.visible_text, "fn café() {\nfn tail() {}\n");
        assert_eq!(proj.map_edit(&proj.visible_text, &proj.visible_text), None);

        let apply = |new_vis: &str| -> String {
            let (range, inserted) = proj.map_edit(&proj.visible_text, new_vis).expect("expected edit");
            let mut full = code.to_owned();
            full.replace_range(range, &inserted);
            full
        };

        // 1. Insert on folded header line (before `\n`).
        let edited = apply("fn café() { // hi\nfn tail() {}\n");
        assert_eq!(edited, format!("fn café() {{ // hi\n{hidden_body}fn tail() {{}}\n"));

        // 2. Multibyte UTF-8 edit inside header line ("café" -> "cafè").
        let utf8_edited = apply("fn cafè() {\nfn tail() {}\n");
        assert_eq!(utf8_edited, format!("fn cafè() {{\n{hidden_body}fn tail() {{}}\n"));

        // 3. Insert at start of line below fold (seam position) inserts AFTER hidden lines.
        let below_insert = apply("fn café() {\npub fn tail() {}\n");
        assert_eq!(below_insert, format!("fn café() {{\n{hidden_body}pub fn tail() {{}}\n"));

        // 4. Press Enter at end of folded header inserts blank line AFTER the folded block.
        let enter_after = apply("fn café() {\n\nfn tail() {}\n");
        assert_eq!(enter_after, format!("fn café() {{\n{hidden_body}\nfn tail() {{}}\n"));

        // 5. Backspace at start of line below fold deletes ONLY `\n`, preserving 100% of hidden lines!
        let joined = apply("fn café() {fn tail() {}\n");
        assert!(joined.contains(hidden_body), "hidden lines must never be lost: {joined:?}");
        assert_eq!(joined, format!("fn café() {{{hidden_body}fn tail() {{}}\n"));

        // 6. Delete inside line below fold preserves hidden lines.
        let del_below = apply("fn café() {\nfn () {}\n");
        assert_eq!(del_below, format!("fn café() {{\n{hidden_body}fn () {{}}\n"));

        // 7. Trailing fold at EOF (no trailing newline): insert on empty visual line 1 appends after fold.
        let eof_code = "fn only() {\n    keep_me();\n}";
        let eof_ranges = foldable_ranges(eof_code);
        let eof_proj = FoldProjection::build(eof_code, &eof_ranges, &BTreeSet::from([0])).unwrap();
        assert_eq!(eof_proj.visible_text, "fn only() {\n");
        assert_eq!(eof_proj.doc_line(0), 0);
        assert_eq!(eof_proj.doc_line(1), 3);
        let (r, ins) = eof_proj.map_edit(&eof_proj.visible_text, "fn only() {\nfn after() {}").unwrap();
        let mut eof_full = eof_code.to_owned();
        eof_full.replace_range(r, &ins);
        assert_eq!(eof_full, "fn only() {\n    keep_me();\n}fn after() {}");
        // Deleting the header line itself at EOF must NOT delete the hidden body!
        let (r2, ins2) = eof_proj.map_edit(&eof_proj.visible_text, "").unwrap();
        let mut eof_del = eof_code.to_owned();
        eof_del.replace_range(r2, &ins2);
        assert_eq!(eof_del, "    keep_me();\n}");
    }

    #[test]
    fn hunk_at_line_inspects_and_reverts_added_modified_and_deleted_hunks() {
        let saved = Buffer::from_text("one\ntwo\nthree\nfour\n");

        // Modified hunk: line 2 changed into two lines.
        let modified = Buffer::from_text("one\nTWO_A\nTWO_B\nthree\nfour\n");
        assert_eq!(hunk_at_line(&saved, &modified, 0), None);
        assert_eq!(hunk_at_line(&saved, &modified, 1), None);
        let h_mod = hunk_at_line(&saved, &modified, 3).expect("line 3 belongs to modified hunk");
        assert_eq!(h_mod.start_line, 2);
        assert_eq!(h_mod.removed, vec!["two"]);
        assert_eq!(h_mod.added, vec!["TWO_A", "TWO_B"]);
        let mut reverted = modified.clone();
        reverted.replace(h_mod.doc_byte_range, &h_mod.original_text);
        assert_eq!(reverted, saved);

        // Added hunk: pure insertion at line 3.
        let added = Buffer::from_text("one\ntwo\ninserted\nthree\nfour\n");
        let h_add = hunk_at_line(&saved, &added, 3).expect("added hunk at line 3");
        assert_eq!(h_add.start_line, 3);
        assert!(h_add.removed.is_empty());
        assert_eq!(h_add.added, vec!["inserted"]);
        assert!(h_add.original_text.is_empty());
        let mut rev_add = added.clone();
        rev_add.replace(h_add.doc_byte_range, &h_add.original_text);
        assert_eq!(rev_add, saved);

        // Deleted hunk: "two" removed, marker sits on line 2 ("three").
        let deleted = Buffer::from_text("one\nthree\nfour\n");
        let h_del = hunk_at_line(&saved, &deleted, 2).expect("deleted hunk at line 2");
        assert_eq!(h_del.start_line, 2);
        assert_eq!(h_del.removed, vec!["two"]);
        assert!(h_del.added.is_empty());
        assert!(h_del.doc_byte_range.is_empty());
        let mut rev_del = deleted.clone();
        rev_del.replace(h_del.doc_byte_range, &h_del.original_text);
        assert_eq!(rev_del, saved);

        // Missing trailing newline at EOF still reverts byte-for-byte.
        let saved_no_nl = Buffer::from_text("alpha\nbeta");
        let edited_no_nl = Buffer::from_text("alpha");
        let h_eof = hunk_at_line(&saved_no_nl, &edited_no_nl, 1).expect("eof hunk");
        let mut rev_eof = edited_no_nl.clone();
        rev_eof.replace(h_eof.doc_byte_range, &h_eof.original_text);
        assert_eq!(rev_eof, saved_no_nl);
    }

    #[test]
    fn diff_hunk_peek_popup_and_fold_pill_render_without_panics() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let pal = crate::theme::DARK;
        let viewport = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 400.0));
        let saved = Buffer::from_text("fn a() {\n    old();\n}\n");
        let current = Buffer::from_text("fn a() {\n    new();\n}\n");
        let hunk = hunk_at_line(&saved, &current, 2).expect("hunk");
        let mut action = DiffPeekAction::None;
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(viewport), ..Default::default() }, |ui| {
            action = paint_diff_hunk_peek(ui.ctx(), 7, pos2(60.0, 40.0), viewport, &hunk, &pal);
        });
        out.textures_delta.clear();
        assert_eq!(action, DiffPeekAction::None);
        assert!(!out.shapes.is_empty(), "diff hunk peek should paint shapes");
    }
}
