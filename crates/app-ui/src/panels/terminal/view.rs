//! CPU-cheap terminal cell-grid painter, selection, TUI mouse forwarding, and Ctrl+Click links.

use super::{
    colors,
    find::TerminalFindState,
    input::{self, InputOutcome},
    selection::Selection,
    TerminalAction, TerminalPane,
};
use crate::theme::{self, Palette};
use egui::{
    pos2, text::LayoutJob, vec2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, TextFormat, Ui,
};
use std::{path::Path, sync::Arc};
use terminal::{
    detect_link_at, encode_mouse, AttrFlags, Color, CursorStyle, KeyMods, MouseButton, MouseMode, PtySize, SearchMatch,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct RowCacheKey {
    font_atlas: u64,
    font_size_bits: u32,
    palette_sig: u64,
    cols: u16,
    rows: u16,
}

/// Per-pane cache of shaped visible-row galleys so idle/hover/sibling repaints and partial
/// terminal output skip `LayoutJob` shaping for unchanged rows.
#[derive(Default)]
pub(super) struct RowGalleyCache {
    key: Option<RowCacheKey>,
    row_gens: Vec<u64>,
    visible: Vec<terminal::Row>,
    rows: Vec<Option<(Arc<egui::Galley>, usize)>>,
}

pub(super) struct ViewParams<'a> {
    pub font_size: f32,
    pub cursor_style: CursorStyle,
    pub is_active_pane: bool,
    pub show_focus_border: bool,
    pub workspace_root: Option<&'a Path>,
    pub find: &'a mut TerminalFindState,
}

/// Renders one terminal pane, handles resize/scroll/selection/mouse/keyboard, and returns any window action.
pub(super) fn show_pane(
    ui: &mut Ui,
    pane: &mut TerminalPane,
    params: &mut ViewParams<'_>,
    request_focus: bool,
) -> (bool, Vec<TerminalAction>) {
    let mut out_actions = Vec::new();
    let p = theme::palette(ui);
    let font_id = FontId::monospace(params.font_size);

    let (char_w, row_h) = measure_cell(ui, &font_id);
    let avail = ui.available_size();
    let pad = 6.0;
    let inner_w = (avail.x - pad * 2.0).max(char_w * 4.0);
    let inner_h = (avail.y - pad * 2.0).max(row_h * 2.0);
    let cols = ((inner_w / char_w).floor() as u16).clamp(2, 500);
    let rows = ((inner_h / row_h).floor() as u16).clamp(1, 200);

    let target_size = PtySize { cols, rows };
    if pane.last_size != target_size {
        pane.last_size = target_size;
        let _ = pane.session.resize(target_size);
    }

    let (rect, response) = ui.allocate_exact_size(avail.max(vec2(char_w * 4.0, row_h * 2.0)), Sense::click_and_drag());
    let grid_origin = pos2(rect.left() + pad, rect.top() + pad);

    if request_focus || response.clicked_by(egui::PointerButton::Primary) || response.drag_started() {
        response.request_focus();
    }
    let has_focus = response.has_focus();
    if has_focus {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
            );
        });
    }

    // Background + active split-pane border (quiet in single-pane mode like VS Code)
    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.bg);
    if params.show_focus_border && params.is_active_pane && has_focus {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, p.accent.gamma_multiply(0.45)),
            egui::StrokeKind::Inside,
        );
    }

    // Read only the input routing state here. Refresh Find with the post-input
    // snapshot so new output and Clear cannot leave highlights on unrelated cells.
    let (modes, scrollback_len, pre_gen) =
        pane.session.with_state(|st| (st.grid.modes, st.grid.scrollback_len(), pane.session.generation()));

    pane.scroll_offset = pane.scroll_offset.min(scrollback_len);

    // Handle keyboard input when focused and Find input is not taking focus.
    if has_focus && !params.find.focus_input {
        match input::handle_keyboard(ui.ctx(), pane, modes.app_cursor_keys, modes.bracketed_paste) {
            InputOutcome::OpenFind => params.find.open_and_focus(),
            InputOutcome::RequestPaste => {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            InputOutcome::CopySelection | InputOutcome::SentBytes | InputOutcome::None => {}
        }
    }

    // Mouse / Scroll / Selection / Ctrl+Click Link handling
    let pointer_cell = ui.input(|i| i.pointer.hover_pos()).filter(|pos| rect.contains(*pos)).map(|pos| {
        let col = (((pos.x - grid_origin.x).max(0.0)) / char_w).floor() as usize;
        let row = (((pos.y - grid_origin.y).max(0.0)) / row_h).floor() as usize;
        (col.min(usize::from(cols.saturating_sub(1))), row.min(usize::from(rows.saturating_sub(1))))
    });
    let mods_now = ui.input(|i| i.modifiers);
    let tui_mouse_active = modes.mouse_mode != MouseMode::None && !mods_now.shift;

    // Wheel scrolling (either TUI mouse wheel or local scrollback)
    if response.hovered() {
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_y.abs() >= 4.0 {
            let lines = ((scroll_y.abs() / row_h).ceil() as usize).clamp(1, 5);
            if tui_mouse_active {
                if let Some((col, row)) = pointer_cell {
                    let btn = if scroll_y > 0.0 { MouseButton::WheelUp } else { MouseButton::WheelDown };
                    let km = KeyMods { shift: mods_now.shift, alt: mods_now.alt, ctrl: mods_now.ctrl };
                    if let Some(bytes) = encode_mouse(btn, col, row, true, false, km, modes.mouse_sgr) {
                        let _ = pane.session.write(&bytes);
                    }
                }
            } else if scroll_y > 0.0 {
                pane.scroll_offset = (pane.scroll_offset + lines).min(scrollback_len);
            } else {
                pane.scroll_offset = pane.scroll_offset.saturating_sub(lines);
            }
        }
    }

    let top_abs_row = scrollback_len.saturating_sub(pane.scroll_offset);
    // TUI mouse click/drag forwarding vs local text selection & Ctrl+Click links
    if tui_mouse_active {
        pane.hover_link = None;
        if let Some((col, row)) = pointer_cell {
            let km = KeyMods { shift: mods_now.shift, alt: mods_now.alt, ctrl: mods_now.ctrl };
            let send = |btn, pressed, motion| {
                if let Some(bytes) = encode_mouse(btn, col, row, pressed, motion, km, modes.mouse_sgr) {
                    let _ = pane.session.write(&bytes);
                }
            };
            if ui.input(|i| i.pointer.primary_pressed())
                && rect.contains(ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO))
            {
                send(MouseButton::Left, true, false);
            } else if ui.input(|i| i.pointer.primary_released()) {
                send(MouseButton::Left, false, false);
            } else if response.dragged() && matches!(modes.mouse_mode, MouseMode::Drag | MouseMode::Any) {
                send(MouseButton::Left, true, true);
            }
        }
    } else {
        // Ctrl+Hover link detection (cached by `(abs_row, col, generation)` to avoid per-frame stat() calls)
        if mods_now.command {
            if let Some((col, row)) = pointer_cell {
                let abs_row = top_abs_row + row;
                let key = (abs_row, col, pre_gen);
                if pane.hover_link_key != Some(key) {
                    pane.hover_link_key = Some(key);
                    let cwd = pane.session.current_cwd();
                    let mut bases: Vec<&Path> = vec![cwd.as_path()];
                    if let Some(ws) = params.workspace_root {
                        bases.push(ws);
                    }
                    let row_text = pane.session.with_state(|st| st.grid.abs_row(abs_row).map(terminal::Row::text));
                    pane.hover_link = row_text.as_deref().and_then(|text| detect_link_at(text, col, &bases));
                }
            } else {
                pane.hover_link = None;
                pane.hover_link_key = None;
            }
        } else {
            pane.hover_link = None;
            pane.hover_link_key = None;
        }

        if let Some(ref link) = pane.hover_link {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if response.clicked_by(egui::PointerButton::Primary) {
                out_actions.push(TerminalAction::OpenFile {
                    path: link.path.clone(),
                    line: link.line,
                    col: link.column,
                });
            }
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }

        // Local click-drag, double-click (word), and triple-click (line) text selection
        let primary = egui::PointerButton::Primary;
        let line = response.triple_clicked_by(primary);
        let word = response.double_clicked_by(primary);
        let begin = response.drag_started_by(primary);
        let extend = response.dragged_by(primary) && pane.selecting;
        if line || word || begin || extend {
            if let Some((col, row)) = pointer_cell {
                pane.selection = pane.session.with_state(|st| {
                    let grid = &st.grid;
                    let row = grid.scrollback_len().saturating_sub(pane.scroll_offset) + row;
                    let (start, end) = if line {
                        ((row, 0), (row, grid.cols().saturating_sub(1)))
                    } else if word {
                        let (left, right) = word_bounds_at(grid.abs_row(row)?, col)?;
                        ((row, left), (row, right))
                    } else if begin {
                        ((row, col), (row, col))
                    } else {
                        (pane.selection.as_ref()?.resolve(grid)?.0, (row, col))
                    };
                    Selection::new(grid, start, end)
                });
                pane.selecting = !line && !word && pane.selection.is_some();
            }
        } else if response.drag_stopped() {
            pane.selecting = false;
        } else if response.clicked_by(egui::PointerButton::Primary) && !mods_now.command {
            pane.selection = None;
        }
    }

    // Context menu (right-click)
    let mut ctx_clear = false;
    response.context_menu(|ui| {
        if ui.add_enabled(pane.selection.is_some(), egui::Button::new("Copy")).clicked() {
            pane.copy_selection(ui.ctx());
            ui.close();
        }
        if ui.button("Paste").clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            ui.close();
        }
        ui.separator();
        if ui.button("Clear Terminal").clicked() {
            ctx_clear = true;
            ui.close();
        }
        if ui.button("Find…").clicked() {
            params.find.open_and_focus();
            ui.close();
        }
    });
    if ctx_clear {
        pane.clear();
    }

    // Paint visible rows and cursor from one atomic grid snapshot (after keyboard/mouse/clear).
    let painter = ui.painter_at(rect);
    let pal_sig = palette_signature(p);

    // Copy changed cells under the reader lock. Shaping, fonts, hit highlights,
    // cursor painting and all other egui work use this coherent local snapshot.
    let (top_abs_row, cursor_pos, cursor_visible, cursor_style, exited, selection) = pane.session.with_state(|st| {
        if params.is_active_pane && params.find.open {
            if let Some(row) = params.find.refresh(pane.id, pane.session.generation(), &st.grid) {
                pane.scroll_offset = st.grid.scrollback_len().saturating_sub(row);
            }
        }
        let visible_rows = st.grid.rows();
        let sb_len = st.grid.scrollback_len();
        let cursor_pos = st.grid.cursor();
        let cursor_visible = st.grid.modes.cursor_visible;
        let cursor_style = st.grid.cursor_style_override.unwrap_or(params.cursor_style);
        let exited = st.exited;

        pane.scroll_offset = pane.scroll_offset.min(sb_len);
        let top_abs_row = sb_len.saturating_sub(pane.scroll_offset);
        let visible = &mut pane.row_cache.visible;
        visible.truncate(visible_rows);
        for r in 0..visible_rows {
            let Some(current) = st.grid.abs_row(top_abs_row + r) else {
                visible.truncate(r);
                break;
            };
            match visible.get_mut(r) {
                None => visible.push(current.clone()),
                Some(saved) if saved.dirty_gen != current.dirty_gen => saved.clone_from(current),
                Some(_) => {}
            }
        }
        let selection = pane.selection.as_ref().and_then(|s| s.resolve(&st.grid));
        (top_abs_row, cursor_pos, cursor_visible, cursor_style, exited, selection)
    });
    if selection.is_none() {
        pane.selection = None;
        pane.selecting = false;
    }
    let find_matches: &[SearchMatch] =
        if params.is_active_pane && params.find.open { &params.find.matches } else { &[] };
    let active_match = params.find.current;
    let visible_rows = pane.row_cache.visible.len();
    let sel_norm = selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
    let cache_key = RowCacheKey {
        font_atlas: theme::font_atlas_key(ui),
        font_size_bits: params.font_size.to_bits(),
        palette_sig: pal_sig,
        cols,
        rows,
    };
    let layout_valid = pane.row_cache.key == Some(cache_key) && pane.row_cache.rows.len() == visible_rows;
    if !layout_valid {
        pane.row_cache.key = Some(cache_key);
        pane.row_cache.row_gens.clear();
        pane.row_cache.row_gens.resize(visible_rows, u64::MAX);
        pane.row_cache.rows.clear();
        pane.row_cache.rows.resize(visible_rows, None);
    }

    for (vis_r, row) in pane.row_cache.visible.iter().enumerate() {
        let abs_r = top_abs_row + vis_r;
        let y = grid_origin.y + (vis_r as f32) * row_h;

        // 1. Background runs + selection + find highlights
        paint_row_backgrounds(
            &painter,
            row,
            abs_r,
            usize::from(cols),
            grid_origin.x,
            y,
            char_w,
            row_h,
            sel_norm,
            find_matches,
            active_match,
            p,
        );

        // 2. Coalesced text spans (incrementally cached per visible row by `row.dirty_gen`)
        if !layout_valid || pane.row_cache.row_gens[vis_r] != row.dirty_gen {
            pane.row_cache.rows[vis_r] = build_row_galley(ui, row, &font_id, p);
            pane.row_cache.row_gens[vis_r] = row.dirty_gen;
        }
        if let Some((ref galley, _)) = pane.row_cache.rows[vis_r] {
            painter.galley(pos2(grid_origin.x, y), Arc::clone(galley), p.fg);
        }

        // 3. Ctrl+Hover link underline
        if let Some(ref link) = pane.hover_link {
            if let Some((_, hover_r)) = pointer_cell {
                if hover_r == vis_r {
                    let x0 = grid_origin.x + (link.col_start as f32) * char_w;
                    let x1 = grid_origin.x + (link.col_end as f32) * char_w;
                    painter.hline(x0..=x1, y + row_h - 1.5, Stroke::new(1.0, p.accent));
                }
            }
        }
    }

    // 4. Static cursor (zero blink timer) from the exact same atomic grid snapshot
    if cursor_visible && pane.scroll_offset == 0 && exited.is_none() {
        let (cr, cc) = cursor_pos;
        if cr < visible_rows {
            let cursor_row = pane.row_cache.visible.get(cr);
            let cached = pane.row_cache.rows.get(cr).and_then(|e| e.as_ref());
            let (cx, cursor_w) = cursor_x_and_width(grid_origin.x, cc, char_w, cursor_row, cached);
            let cy = grid_origin.y + (cr as f32) * row_h;
            let cell_rect = Rect::from_min_size(pos2(cx, cy), vec2(cursor_w, row_h));
            match cursor_style {
                CursorStyle::Block => {
                    if has_focus {
                        painter.rect_filled(cell_rect, CornerRadius::ZERO, p.accent);
                        if let Some(cell) = cursor_row.and_then(|r| r.cells.get(cc)) {
                            if cell.ch != ' '
                                && !cell.flags.contains(AttrFlags::HIDDEN)
                                && !cell.flags.contains(AttrFlags::WIDE_CONT)
                            {
                                let mut fmt = TextFormat::simple(font_id.clone(), p.on_accent());
                                if cell.flags.contains(AttrFlags::ITALIC) {
                                    fmt.italics = true;
                                }
                                let mut job = LayoutJob::default();
                                let mut buf = [0u8; 4];
                                job.append(cell.ch.encode_utf8(&mut buf), 0.0, fmt);
                                let char_galley = ui.fonts_mut(|f| f.layout_job(job));
                                painter.galley(pos2(cx, cy), char_galley, p.on_accent());
                            }
                        }
                    } else {
                        painter.rect_stroke(
                            cell_rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.0, p.dim),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                CursorStyle::Bar => {
                    let color = if has_focus { p.accent } else { p.dim };
                    let bar = Rect::from_min_size(pos2(cx, cy), vec2(2.0, row_h));
                    painter.rect_filled(bar, CornerRadius::ZERO, color);
                }
                CursorStyle::Underline => {
                    let color = if has_focus { p.accent } else { p.dim };
                    let ul = Rect::from_min_size(pos2(cx, cy + row_h - 2.0), vec2(cursor_w, 2.0));
                    painter.rect_filled(ul, CornerRadius::ZERO, color);
                }
            }
        }
    }

    // 5. Exited process badge
    if let Some(code) = exited {
        let msg = format!("[Process exited with code {code}]");
        let pos = pos2(rect.right() - 8.0, rect.bottom() - 6.0);
        painter.text(pos, egui::Align2::RIGHT_BOTTOM, msg, FontId::proportional(11.0), p.dim);
    }

    // 6. Scrollback indicator when scrolled up
    if pane.scroll_offset > 0 {
        let badge = format!("↑ {} lines", pane.scroll_offset);
        let pos = pos2(rect.right() - 8.0, rect.top() + 6.0);
        painter.text(pos, egui::Align2::RIGHT_TOP, badge, FontId::proportional(10.5), p.accent_text);
    }

    (has_focus, out_actions)
}

#[allow(clippy::too_many_arguments)]
fn paint_row_backgrounds(
    painter: &egui::Painter,
    row: &terminal::Row,
    abs_r: usize,
    grid_cols: usize,
    origin_x: f32,
    y: f32,
    char_w: f32,
    row_h: f32,
    sel_norm: Option<((usize, usize), (usize, usize))>,
    find_matches: &[SearchMatch],
    active_match: usize,
    p: Palette,
) {
    // Cell non-default backgrounds
    let mut col = 0;
    while col < row.cells.len() {
        let cell = row.cells[col];
        let (_fg, bg) = resolve_cell_colors(cell.fg, cell.bg, cell.flags, p);
        if bg != p.bg {
            let start = col;
            col += 1;
            while col < row.cells.len() {
                let next = row.cells[col];
                let (_, next_bg) = resolve_cell_colors(next.fg, next.bg, next.flags, p);
                if next_bg == bg {
                    col += 1;
                } else {
                    break;
                }
            }
            let bg_rect = Rect::from_min_size(
                pos2(origin_x + (start as f32) * char_w, y),
                vec2(((col - start) as f32) * char_w, row_h),
            );
            painter.rect_filled(bg_rect, CornerRadius::ZERO, bg);
        } else {
            col += 1;
        }
    }

    // Selection overlay
    if let Some(((r0, c0), (r1, c1))) = sel_norm {
        if abs_r >= r0 && abs_r <= r1 {
            let max_cols = row.cells.len().max(grid_cols);
            let from = if abs_r == r0 { c0.min(max_cols) } else { 0 };
            let to = if abs_r == r1 { (c1 + 1).min(max_cols) } else { max_cols };
            if to > from {
                let sel_rect = Rect::from_min_size(
                    pos2(origin_x + (from as f32) * char_w, y),
                    vec2(((to - from) as f32) * char_w, row_h),
                );
                painter.rect_filled(sel_rect, CornerRadius::ZERO, p.accent.gamma_multiply(0.28));
            }
        }
    }

    // Find match highlights (binary search by `abs_row` since `find_matches` is row-ordered)
    if !find_matches.is_empty() {
        let start = find_matches.partition_point(|m| m.abs_row < abs_r);
        for (offset, m) in find_matches[start..].iter().enumerate() {
            if m.abs_row != abs_r {
                break;
            }
            let idx = start + offset;
            if m.col_end > m.col_start {
                let m_rect = Rect::from_min_size(
                    pos2(origin_x + (m.col_start as f32) * char_w, y),
                    vec2(((m.col_end - m.col_start) as f32) * char_w, row_h),
                );
                let fill =
                    if idx == active_match { p.warn().gamma_multiply(0.55) } else { p.warn().gamma_multiply(0.25) };
                painter.rect_filled(m_rect, CornerRadius::same(2), fill);
            }
        }
    }
}

fn build_row_galley(
    ui: &mut Ui,
    row: &terminal::Row,
    font_id: &FontId,
    p: Palette,
) -> Option<(Arc<egui::Galley>, usize)> {
    let last_visible = row
        .cells
        .iter()
        .rposition(|c| {
            c.ch != ' ' || c.flags.contains(AttrFlags::UNDERLINE) || c.flags.contains(AttrFlags::STRIKETHROUGH)
        })
        .map_or(0, |idx| idx + 1);
    if last_visible == 0 {
        return None;
    }
    let mut job = LayoutJob::default();
    let mut col = 0;
    while col < last_visible {
        let cell = row.cells[col];
        if cell.flags.contains(AttrFlags::WIDE_CONT) {
            col += 1;
            continue;
        }
        let (fg_c, _bg_c) = resolve_cell_colors(cell.fg, cell.bg, cell.flags, p);
        let mut run = String::new();
        run.push(if cell.flags.contains(AttrFlags::HIDDEN) { ' ' } else { cell.ch });
        let start_flags = cell.flags;
        let start_fg = cell.fg;
        let start_bg = cell.bg;
        col += 1;
        while col < last_visible {
            let next = row.cells[col];
            if next.flags.contains(AttrFlags::WIDE_CONT) {
                col += 1;
                continue;
            }
            if next.fg == start_fg && next.bg == start_bg && next.flags == start_flags {
                run.push(if next.flags.contains(AttrFlags::HIDDEN) { ' ' } else { next.ch });
                col += 1;
            } else {
                break;
            }
        }
        let mut fmt = TextFormat::simple(font_id.clone(), fg_c);
        if start_flags.contains(AttrFlags::UNDERLINE) {
            fmt.underline = Stroke::new(1.0, fg_c);
        }
        if start_flags.contains(AttrFlags::STRIKETHROUGH) {
            fmt.strikethrough = Stroke::new(1.0, fg_c);
        }
        if start_flags.contains(AttrFlags::ITALIC) {
            fmt.italics = true;
        }
        job.append(&run, 0.0, fmt);
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    Some((galley, last_visible))
}

/// Computes exact cursor `(x, width)` snapped to the painted cursor row's galley so multi-section
/// `LayoutJob`s, fallback glyphs, wide characters, and fractional DPI never drift from the text.
fn cursor_x_and_width(
    origin_x: f32,
    cc: usize,
    char_w: f32,
    row: Option<&terminal::Row>,
    cached: Option<&(Arc<egui::Galley>, usize)>,
) -> (f32, f32) {
    let cell = row.and_then(|r| r.cells.get(cc));
    let is_wide = cell.is_some_and(|c| c.flags.contains(AttrFlags::WIDE));
    let default_w = if is_wide { char_w * 2.0 } else { char_w };

    let (Some(row), Some((galley, last_visible))) = (row, cached) else {
        return (origin_x + (cc as f32) * char_w, default_w);
    };
    let last_vis = *last_visible;
    if cc < last_vis {
        let glyph_idx = row.cells[..cc].iter().filter(|c| !c.flags.contains(AttrFlags::WIDE_CONT)).count();
        if let Some(glyph) = galley.rows.first().and_then(|r| r.glyphs.get(glyph_idx)) {
            let x = origin_x + glyph.pos.x;
            let w = if is_wide { glyph.advance_width.max(char_w * 2.0) } else { glyph.advance_width.max(char_w) };
            return (x, w);
        }
    } else if last_vis > 0 {
        let trailing_cols = cc - last_vis;
        let x = origin_x + galley.size().x + (trailing_cols as f32) * char_w;
        return (x, default_w);
    }
    (origin_x + (cc as f32) * char_w, default_w)
}

fn palette_signature(p: Palette) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in [p.bg, p.fg, p.accent, p.accent_text, p.dim, p.faint, p.row, p.surface] {
        for b in c.to_array() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

fn resolve_cell_colors(fg: Color, bg: Color, flags: AttrFlags, p: Palette) -> (Color32, Color32) {
    let mut fg_c = colors::resolve(fg, p, false);
    let mut bg_c = colors::resolve(bg, p, true);
    if flags.contains(AttrFlags::DIM) {
        fg_c = fg_c.gamma_multiply(0.65);
    }
    if flags.contains(AttrFlags::INVERSE) {
        std::mem::swap(&mut fg_c, &mut bg_c);
    }
    (fg_c, bg_c)
}

fn measure_cell(ui: &mut Ui, font_id: &FontId) -> (f32, f32) {
    ui.fonts_mut(|f| {
        // Measure a multi-character monospace run through the exact same galley path used to paint rows,
        // so cursor, selection, and link underlines stay pixel-aligned across long lines.
        let sample = f.layout_no_wrap("MMMMMMMMMMMMMMMMMMMM".to_owned(), font_id.clone(), Color32::WHITE);
        let w = (sample.size().x / 20.0).max(6.0);
        let h = (f.row_height(font_id) * 1.12).max(12.0);
        (w, h)
    })
}

fn word_bounds_at(row: &terminal::Row, col: usize) -> Option<(usize, usize)> {
    let ch = row.cells.get(col)?.ch;
    let is_space = ch.is_whitespace();
    let mut start = col;
    while start > 0 && row.cells[start - 1].ch.is_whitespace() == is_space {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < row.cells.len() && row.cells[end + 1].ch.is_whitespace() == is_space {
        end += 1;
    }
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_theme_ansi_white_foreground_is_legible() {
        let fg7 = colors::resolve(Color::Ansi(7), theme::LIGHT, false);
        let fg15 = colors::resolve(Color::Ansi(15), theme::LIGHT, false);
        assert_ne!(fg7, theme::LIGHT.bg);
        assert_ne!(fg7, theme::LIGHT.surface);
        assert_ne!(fg15, theme::LIGHT.bg);
        assert_ne!(fg15, theme::LIGHT.surface);
    }

    #[test]
    fn cursor_x_matches_galley_width_across_long_multi_section_line() {
        let ctx = egui::Context::default();
        let settings = app_io::Settings::default();
        theme::apply(&ctx, &settings);
        let mut measured_w = 0.0f32;
        let mut galley_w = 0.0f32;
        let mut glyph_count = 0usize;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font_id = FontId::monospace(13.0);
            let (cw, _) = measure_cell(ui, &font_id);
            measured_w = cw;
            let mut job = LayoutJob::default();
            job.append(
                r"PS C:\Users\Alice\OneDrive\Desktop\Drin> ",
                0.0,
                TextFormat::simple(font_id.clone(), Color32::WHITE),
            );
            job.append("ccsan", 0.0, TextFormat::simple(font_id.clone(), Color32::YELLOW));
            job.append(
                " cajs cjk djc sdc ksc j  jskdc sckj scjks c",
                0.0,
                TextFormat::simple(font_id.clone(), Color32::GRAY),
            );
            let g = ui.fonts_mut(|f| f.layout_job(job));
            galley_w = g.size().x;
            glyph_count = g.rows[0].glyphs.len();
        });
        out.textures_delta.clear();
        let expected_x = (glyph_count as f32) * measured_w;
        eprintln!(
            "glyphs={glyph_count} measured_w={measured_w:.4} expected_x={expected_x:.2} galley_w={galley_w:.2} diff={:.2}",
            (expected_x - galley_w).abs()
        );
        assert!((expected_x - galley_w).abs() < 1.0, "cursor drifted: expected_x={expected_x} vs galley_w={galley_w}");
    }

    #[test]
    fn cursor_x_snaps_to_galley_across_wide_chars_and_trailing_spaces() {
        let ctx = egui::Context::default();
        let settings = app_io::Settings::default();
        theme::apply(&ctx, &settings);

        let mut grid = terminal::Grid::new(20, 2, 10);
        let mut parser = terminal::vt::parser::Parser::new();
        parser.advance("a中b ".as_bytes(), &mut grid);
        let row = grid.abs_row(0).unwrap();

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font_id = FontId::monospace(13.0);
            let (cw, _) = measure_cell(ui, &font_id);
            let cached = build_row_galley(ui, row, &font_id, theme::DARK).expect("non-blank row");
            let origin = 10.0;

            // Col 0 ('a') is at origin.
            let (x0, _) = cursor_x_and_width(origin, 0, cw, Some(row), Some(&cached));
            assert!((x0 - origin).abs() < 0.01);

            // Col 1 ('中', WIDE) has width >= 2 * cw.
            let (x1, w1) = cursor_x_and_width(origin, 1, cw, Some(row), Some(&cached));
            assert!(x1 > x0);
            assert!(w1 >= cw * 2.0 - 0.01, "wide char cursor width should span 2 cells");

            // Col 3 ('b', right after WIDE_CONT at col 2) aligns to glyph index 2 in the galley.
            let (x3, _) = cursor_x_and_width(origin, 3, cw, Some(row), Some(&cached));
            let expected_b = origin + cached.0.rows[0].glyphs[2].pos.x;
            assert!((x3 - expected_b).abs() < 0.01);

            // Col 5 (one space past 'b' at col 3, i.e. 1 trailing space after last_visible=4) aligns to galley.size().x + cw.
            let (x5, _) = cursor_x_and_width(origin, 5, cw, Some(row), Some(&cached));
            let expected_5 = origin + cached.0.size().x + cw;
            assert!((x5 - expected_5).abs() < 0.01);
        });
        out.textures_delta.clear();
    }
}
