//! Editor for very large files. Only the visible lines are laid out, straight from the rope, and all
//! editing goes through `editor_core::editing`, so cost does not grow with file size.

use crate::editor_view::EditorOptions;
use crate::tab::Tab;
use editor_core::{editing, LineCol, Motion, Selection};
use egui::scroll_area::{DragScroll, ScrollSource};
use egui::{
    Align2, Event, EventFilter, FontId, Id, ImeEvent, Key, Modifiers, Pos2, Rect, ScrollArea, Sense, TextStyle, Ui,
    Vec2,
};
use std::{borrow::Cow, collections::HashMap, ops::Range, sync::Arc};

#[path = "large_ime.rs"]
mod large_ime;
#[path = "large_wrap.rs"]
mod large_wrap;
use large_wrap::{Row as WrappedRow, Wrap};

/// Long lines use indexed character columns and virtualized slices; tabs are shown as one visible glyph.
const MAX_DRAWN_COLS: usize = 4000;
/// Lines longer than this are drawn plain (highlighting a minified megabyte line would stall the frame).
const MAX_HIGHLIGHT_LINE: usize = 2000;
/// Strict upper bound on cached visible-row galleys per large tab (rebuilt on demand when scrolling).
const MAX_ROW_CACHE: usize = 64;

#[derive(Clone, PartialEq)]
struct RowCacheConfig {
    revision: u64,
    dark: bool,
    font_bits: u32,
    font_atlas: u64,
    tab_width: usize,
    language: String,
    markdown_live_preview: bool,
    spell_gen: u64,
    text_color: egui::Color32,
    custom_theme: Option<crate::theme::Custom>,
}

#[derive(Default)]
struct RowCache {
    config: Option<RowCacheConfig>,
    frame: u64,
    entries: HashMap<(usize, usize, usize), (u64, Arc<egui::Galley>)>,
}

impl RowCache {
    fn begin_frame(&mut self, config: RowCacheConfig) -> u64 {
        if self.config.as_ref() != Some(&config) {
            self.entries.clear();
            self.config = Some(config);
        }
        self.frame = self.frame.wrapping_add(1);
        self.frame
    }

    fn get(&mut self, key: (usize, usize, usize), frame: u64) -> Option<Arc<egui::Galley>> {
        let entry = self.entries.get_mut(&key)?;
        entry.0 = frame;
        Some(entry.1.clone())
    }

    fn insert(&mut self, key: (usize, usize, usize), frame: u64, galley: Arc<egui::Galley>) {
        // Allow brief headroom during a scroll frame; `end_frame` prunes to `frame` and caps at `MAX_ROW_CACHE`.
        if self.entries.len() < MAX_ROW_CACHE * 2 {
            self.entries.insert(key, (frame, galley));
        }
    }

    fn end_frame(&mut self, frame: u64) {
        self.entries.retain(|_, (used, _)| *used == frame);
        if self.entries.len() > MAX_ROW_CACHE {
            let mut keep = MAX_ROW_CACHE;
            self.entries.retain(|_, _| {
                if keep > 0 {
                    keep -= 1;
                    true
                } else {
                    false
                }
            });
        }
    }

    fn clear(&mut self) -> bool {
        let had = !self.entries.is_empty();
        self.config = None;
        self.entries.clear();
        self.entries.shrink_to_fit();
        had
    }
}

/// Per-tab state of the large editor.
#[derive(Default)]
pub struct LargeViewState {
    pub sel: Selection,
    /// Current IME preedit is painted as a transient overlay and is never part of the document until committed.
    preedit: String,
    goal_col: Option<usize>,
    pub(crate) offset: Vec2,
    height: f32,
    width: f32,
    scroll_to_caret: bool,
    wrap_top: Option<usize>,
    wrap_delta: f32,
    wrap_end: Option<usize>,
    wrap_limit: Option<((Wrap, u64, usize), WrappedRow)>,
    row_cache: RowCache,
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    primary_selection: Option<(u64, Selection)>,
}

impl LargeViewState {
    /// Scrolls the caret into view on the next frame.
    pub fn request_scroll_to_caret(&mut self) {
        self.scroll_to_caret = true;
    }

    pub(crate) fn reset_wrap_anchor(&mut self) {
        self.goal_col = None;
        self.wrap_end = None;
    }

    /// Drops cached visible-row galleys when the tab moves to background or its editor is hidden.
    pub(crate) fn clear_row_cache(&mut self) -> bool {
        self.row_cache.clear()
    }

    #[cfg(test)]
    pub(crate) fn row_cache_len(&self) -> usize {
        self.row_cache.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn cached_galley_for_line(&self, line: usize) -> Option<Arc<egui::Galley>> {
        self.row_cache.entries.iter().find(|((l, _, _), _)| *l == line).map(|(_, (_, g))| g.clone())
    }
}

struct Metrics {
    tab_width: usize,
    indent: &'static str,
    tab_key: &'static str,
    char_w: f32,
    row_h: f32,
    gutter: f32,
    font: FontId,
    language: String,
    wrap: Option<Wrap>,
}

pub fn show(ui: &mut Ui, tab: &mut Tab, opts: &EditorOptions, actions: &mut crate::actions::Actions) {
    let font = TextStyle::Monospace.resolve(ui.style());
    let (char_w, row_h) = ui.fonts_mut(|f| (f.glyph_width(&font, '0').max(1.0), f.row_height(&font).max(1.0)));
    let lines = tab.doc.buffer().len_lines();
    let digits = lines.to_string().len().max(3) as f32;
    let language = crate::highlight::language_for(tab.format.as_ref(), tab.path());
    let rect = ui.available_rect_before_wrap();
    let mut m = Metrics {
        tab_width: usize::from(opts.tab_width),
        indent: opts.indentation.unit(opts.tab_width),
        tab_key: opts.indentation.tab_key(opts.tab_width),
        char_w,
        row_h,
        gutter: if opts.line_numbers { digits * char_w + 16.0 } else { 6.0 },
        font: font.clone(),
        language,
        wrap: None,
    };
    let buf = tab.doc.buffer();
    if opts.word_wrap {
        m.wrap = Some(Wrap::new(rect, &m));
        tab.view.wrap_top.get_or_insert_with(|| buf.line_start((tab.view.offset.y / m.row_h).max(0.0) as usize));
    } else if let Some(top) = tab.view.wrap_top.take() {
        tab.view.offset = egui::vec2(0.0, buf.line_of(top.min(buf.len())) as f32 * m.row_h);
        tab.view.wrap_delta = 0.0;
        tab.view.wrap_end = None;
        tab.view.wrap_limit = None;
    }
    tab.view.width = rect.width();
    let id = widget_id(tab.uid);
    // egui only installs a focus lock after the first full focused pass.
    // The first Tab or arrow after a click still belongs to the document.
    if ui.memory(|memory| memory.has_focus(id))
        && ui.input(|input| {
            input.modifiers == Modifiers::NONE
                && [Key::Tab, Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight]
                    .into_iter()
                    .any(|key| input.key_pressed(key))
        })
    {
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    let mut editable = rect;
    if m.wrap.is_some() {
        editable.max.x = (editable.right() - large_wrap::SCROLLBAR).max(editable.left());
    }
    let resp = ui.interact(editable, id, Sense::click_and_drag());
    let was_focused = resp.has_focus();
    if resp.clicked() || resp.drag_started() {
        resp.request_focus();
    }
    if !tab.extra_carets.is_empty() && resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        tab.clear_extra_carets();
        resp.request_focus();
    }
    let focused = resp.has_focus();
    if focused {
        ui.memory_mut(|mem| {
            mem.set_focus_lock_filter(
                id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: !tab.extra_carets.is_empty(),
                },
            )
        });
    }

    let prev_caret = tab.caret.clone();
    take_pending_selection(tab);
    if m.wrap.is_some() {
        tab.view.height = rect.height();
    }
    handle_pointer(ui, tab, &resp, &m, rect, was_focused);
    if focused || resp.contains_pointer() {
        handle_keys(ui, tab, &m, opts.smart_typing && m.language != "txt", &resp, rect);
    }
    let focused = resp.has_focus();
    if !focused {
        tab.view.preedit.clear();
    }
    tab.caret = tab.view.sel.range();
    if tab.caret != prev_caret && opts.repaint_on_visible_change {
        ui.ctx().request_repaint();
    }
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    publish_primary(ui, tab, focused && !resp.is_pointer_button_down_on());
    let lines = tab.doc.buffer().len_lines();

    if let Some(wrap) = m.wrap {
        show_wrapped(ui, tab, opts, &m, wrap, rect, focused);
    } else {
        if let Some(sync) = tab.pending_scroll_sync.take() {
            let buf = tab.doc.buffer();
            let max_y = (lines as f32 * m.row_h - rect.height()).max(0.0);
            let y = match sync {
                crate::tab::EditorScrollSync::Byte(byte) => {
                    (buf.line_col(byte.min(buf.len())).line.saturating_sub(1)) as f32 * m.row_h
                }
                crate::tab::EditorScrollSync::Ratio(ratio) => ratio.clamp(0.0, 1.0) * max_y,
            };
            tab.view.offset.y = y.clamp(0.0, max_y);
        }
        let mut area = ScrollArea::both()
            .id_salt("large-scroll")
            .scroll_offset(tab.view.offset)
            .auto_shrink(false)
            .scroll_source(ScrollSource { drag: DragScroll::Never, ..Default::default() });
        if std::mem::take(&mut tab.view.scroll_to_caret) {
            area = scroll_to_caret(area, tab, &m);
        }
        let out = area.show_rows(ui, m.row_h, lines, |ui, rows| {
            draw_rows(ui, tab, opts, &m, rows.map(|line| (line, None)), focused);
        });
        tab.view.offset = out.state.clamped_offset();
        tab.view.height = out.inner_rect.height();
        if focused {
            large_ime::set_output(ui, id, rect, &m, tab, None);
        }
        report_visible_range(ui, tab, &m, opts.repaint_on_visible_change);
    }
    let pal = crate::theme::palette(ui);
    let caret_line = tab.doc.buffer().line_col(tab.view.sel.head).line;
    let diag_line = tab.diagnostic().and_then(|d| d.pos.map(|p| p.line));
    crate::editor_decor::paint_overview_ticks(
        ui,
        rect,
        lines,
        caret_line,
        opts.matches,
        tab.doc.buffer(),
        diag_line,
        &pal,
    );
    resp.context_menu(|ui| crate::editor_view::context_menu_with_root(ui, tab, opts.workspace_root, actions));
}

fn show_wrapped(ui: &mut Ui, tab: &mut Tab, opts: &EditorOptions, m: &Metrics, wrap: Wrap, rect: Rect, focused: bool) {
    let buf = tab.doc.buffer();
    let id = widget_id(tab.uid);
    let mut text_rect = rect;
    text_rect.max.x = (rect.right() - large_wrap::SCROLLBAR).max(rect.left());
    if let Some(sync) = tab.pending_scroll_sync.take() {
        let len = buf.len();
        let target_byte = match sync {
            crate::tab::EditorScrollSync::Byte(byte) => byte.min(len),
            crate::tab::EditorScrollSync::Ratio(ratio) => {
                let raw = ((len as f64) * f64::from(ratio.clamp(0.0, 1.0))) as usize;
                buf.char_to_byte(buf.byte_to_char(raw.min(len)))
            }
        };
        tab.view.wrap_top = Some(wrap.at(buf, target_byte).start(buf));
    }
    wrap.scroll(ui, rect, id, (buf, tab.revision), &mut tab.view, m);
    let mut top = wrap.at(buf, tab.view.wrap_top.unwrap_or_default());
    let full_rows = (rect.height() / m.row_h).floor().max(1.0) as usize;
    let caret = wrap.caret(buf, tab.view.sel.head, tab.view.wrap_end);
    if std::mem::take(&mut tab.view.scroll_to_caret) {
        let last = wrap.shift(buf, &top, full_rows.saturating_sub(1) as isize);
        if caret.pos() < top.pos() {
            top = caret.clone();
        } else if caret.pos() > last.pos() {
            top = wrap.shift(buf, &caret, 1 - full_rows as isize);
        }
        let start = top.start(buf);
        if tab.view.wrap_top != Some(start) {
            tab.view.wrap_top = Some(start);
            ui.ctx().request_repaint();
        }
    }
    let rows = wrap.visible(buf, &top, full_rows.saturating_add(1));
    let start = top.start(buf);
    let end = rows.last().map_or(start, |row| buf.offset_of(LineCol { line: row.line + 1, col: row.chars.end + 1 }));
    if focused {
        if let Some(index) = rows.iter().position(|row| *row == caret) {
            let col = wrap.column(buf, &caret, tab.view.sel.head);
            let at = rect.min + egui::vec2(m.gutter + col as f32 * m.char_w, index as f32 * m.row_h);
            large_ime::set_output(ui, id, rect, m, tab, Some(at));
        }
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.set_clip_rect(ui.clip_rect().intersect(text_rect));
        draw_rows(ui, tab, opts, m, rows.into_iter().map(|row| (row.line, Some(row))), focused);
    });
    report_visible_bytes(ui, tab, start..end, opts.repaint_on_visible_change);
}

pub(crate) fn widget_id(uid: u64) -> Id {
    Id::unique(("large_editor", uid))
}

/// Hard cap on visible range passed to live find highlights so a 100 MB single line never blocks the UI thread.
const MAX_VISIBLE_SCAN_BYTES: usize = 256 * 1024;

/// Tells the tab which bytes (whole visible lines, bounded) are on screen.
fn report_visible_range(ui: &Ui, tab: &mut Tab, m: &Metrics, repaint_on_change: bool) {
    let buffer = tab.doc.buffer();
    let first = (tab.view.offset.y / m.row_h).floor().max(0.0) as usize;
    let last = (((tab.view.offset.y + tab.view.height) / m.row_h).ceil() as usize).saturating_add(1);
    let start = buffer.line_start(first);
    let end = buffer.line_start(last.saturating_add(1));
    report_visible_bytes(ui, tab, start..end, repaint_on_change);
}

fn report_visible_bytes(ui: &Ui, tab: &mut Tab, range: Range<usize>, repaint_on_change: bool) {
    let end = range.end.min(range.start.saturating_add(MAX_VISIBLE_SCAN_BYTES));
    let bounded = tab.doc.buffer().clamp_range(range.start..end);
    if tab.set_visible(bounded) && repaint_on_change {
        ui.ctx().request_repaint();
    }
}

fn take_pending_selection(tab: &mut Tab) {
    if let Some(range) = tab.take_pending_selection() {
        tab.view.sel = Selection { anchor: range.start, head: range.end };
        tab.view.goal_col = None;
        tab.view.wrap_end = None;
        tab.view.scroll_to_caret = true;
    }
}

// ---------- geometry ----------

/// Display columns a string occupies (tabs expand to `tab_width`).
fn visual_len(s: &str, tab_width: usize) -> usize {
    s.chars().map(|c| if c == '\t' { tab_width } else { 1 }).sum()
}

/// Character index at a visual column (clicking inside a tab snaps to its start or end).
fn char_at_visual(line: &str, vcol: usize, tab_width: usize) -> usize {
    let mut col = 0;
    for (i, c) in line.chars().enumerate() {
        let w = if c == '\t' { tab_width } else { 1 };
        if vcol < col + w.div_ceil(2) {
            return i;
        }
        col += w;
    }
    line.chars().count()
}

fn expand_tabs(line: &str, tab_width: usize) -> Cow<'_, str> {
    if !line.contains('\t') {
        if line.len() <= MAX_DRAWN_COLS {
            return Cow::Borrowed(line);
        }
        return match line.char_indices().nth(MAX_DRAWN_COLS) {
            Some((cut, _)) => Cow::Borrowed(&line[..cut]),
            None => Cow::Borrowed(line),
        };
    }
    Cow::Owned(line.chars().take(MAX_DRAWN_COLS).fold(
        String::with_capacity(line.len().min(MAX_DRAWN_COLS * 2)),
        |mut s, c| {
            if c == '\t' {
                s.extend(std::iter::repeat_n(' ', tab_width));
            } else {
                s.push(c);
            }
            s
        },
    ))
}

fn offset_at(tab: &mut Tab, m: &Metrics, area: Rect, pos: Pos2) -> usize {
    let buf = tab.doc.buffer();
    if let Some(wrap) = m.wrap {
        let (byte, end) = wrap.location(buf, &tab.view, area, m, pos);
        tab.view.wrap_end = end;
        return byte;
    }
    tab.view.wrap_end = None;
    let local = pos - area.min + tab.view.offset;
    let line = ((local.y / m.row_h).floor().max(0.0) as usize).min(buf.len_lines() - 1);
    let vcol = ((local.x - m.gutter) / m.char_w).round().max(0.0) as usize;
    // Every character is at least one column wide, so `vcol + 2` characters are enough to find the clicked one.
    let col = if buf.line_char_len(line) > MAX_DRAWN_COLS {
        vcol.min(buf.line_char_len(line))
    } else {
        char_at_visual(&buf.line_prefix(line, vcol.saturating_add(2)), vcol, m.tab_width)
    };
    buf.offset_of(LineCol { line: line + 1, col: col + 1 })
}

// ---------- input ----------

fn word_selection(buf: &editor_core::Buffer, at: usize) -> Selection {
    #[derive(PartialEq, Eq, Clone, Copy)]
    enum Class {
        Space,
        Word,
        Punct,
    }
    let classify = |c: char| -> Option<Class> {
        if c == '\n' || c == '\r' {
            None
        } else if c.is_whitespace() {
            Some(Class::Space)
        } else if c.is_alphanumeric() || c == '_' {
            Some(Class::Word)
        } else {
            Some(Class::Punct)
        }
    };
    const WINDOW: usize = 2048;
    let at = at.min(buf.len());
    let left = buf.slice_string(at.saturating_sub(WINDOW)..at);
    let right = buf.slice_string(at..(at + WINDOW).min(buf.len()));
    let target = match (left.chars().next_back().and_then(classify), right.chars().next().and_then(classify)) {
        (_, Some(Class::Word)) => Class::Word,
        (Some(Class::Word), _) => Class::Word,
        (_, Some(c)) => c,
        (Some(c), None) => c,
        (None, None) => return Selection::caret(at),
    };
    let left_bytes: usize = left.chars().rev().take_while(|&c| classify(c) == Some(target)).map(char::len_utf8).sum();
    let right_bytes: usize = right.chars().take_while(|&c| classify(c) == Some(target)).map(char::len_utf8).sum();
    Selection { anchor: at - left_bytes, head: at + right_bytes }
}

fn line_selection(buf: &editor_core::Buffer, at: usize) -> Selection {
    let line = buf.line_of(at.min(buf.len()));
    let start = buf.line_start(line);
    Selection { anchor: start, head: start + buf.line_len(line) }
}

fn line_full_range(buf: &editor_core::Buffer, line: usize) -> Range<usize> {
    let line = line.min(buf.len_lines().saturating_sub(1));
    let start = buf.line_start(line);
    let end = buf.line_start(line + 1);
    start..end
}

fn handle_pointer(ui: &Ui, tab: &mut Tab, resp: &egui::Response, m: &Metrics, area: Rect, was_focused: bool) {
    let Some(pos) = resp.interact_pointer_pos() else { return };
    let (shift, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));
    if alt && resp.clicked() && !shift {
        let at = offset_at(tab, m, area, pos);
        let mut all = Vec::with_capacity(1 + tab.extra_carets.len());
        all.push(tab.view.sel);
        all.extend(tab.extra_carets.iter().copied());
        editor_core::multi_cursor::toggle_or_add(&mut all, tab.doc.buffer(), at);
        if let Some((first, rest)) = all.split_first() {
            tab.view.sel = *first;
            tab.extra_carets = rest.to_vec();
        }
        tab.view.goal_col = None;
        return;
    }
    let in_gutter = m.gutter > 0.0 && pos.x < area.left() + m.gutter;
    let gutter_anchor_id = egui::Id::unique(("large-gutter-anchor", tab.uid));
    if resp.drag_started() || resp.clicked() {
        tab.clear_extra_carets();
        if in_gutter && !shift {
            let at = offset_at(tab, m, area, pos);
            let line = tab.doc.buffer().line_of(at);
            let r = line_full_range(tab.doc.buffer(), line);
            tab.view.sel = Selection { anchor: r.start, head: r.end };
            tab.view.goal_col = None;
            ui.ctx().data_mut(|d| d.insert_temp(gutter_anchor_id, line));
            return;
        }
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(gutter_anchor_id));
    }
    if resp.dragged() {
        if let Some(anchor_line) = ui.ctx().data(|d| d.get_temp::<usize>(gutter_anchor_id)) {
            let at = offset_at(tab, m, area, pos);
            let cur_line = tab.doc.buffer().line_of(at);
            let buf = tab.doc.buffer();
            let (first, last) = (anchor_line.min(cur_line), anchor_line.max(cur_line));
            let a = buf.line_start(first);
            let b = buf.line_start(last + 1);
            tab.view.sel = if cur_line >= anchor_line {
                Selection { anchor: a, head: b }
            } else {
                Selection { anchor: b, head: a }
            };
            tab.view.scroll_to_caret = true;
            return;
        }
    }
    if was_focused && resp.triple_clicked() && !shift {
        let at = offset_at(tab, m, area, pos);
        tab.view.sel = line_selection(tab.doc.buffer(), at);
        tab.view.goal_col = None;
    } else if was_focused && resp.double_clicked() && !shift {
        let at = offset_at(tab, m, area, pos);
        tab.view.sel = word_selection(tab.doc.buffer(), at);
        tab.view.goal_col = None;
    } else if resp.drag_started() || resp.clicked() {
        let at = offset_at(tab, m, area, pos);
        tab.view.sel = if shift { tab.view.sel.extend_to(at) } else { Selection::caret(at) };
        tab.view.goal_col = None;
    } else if resp.dragged() {
        // Dragging past the edges scrolls the view (the scroll area does not, since drag-to-scroll is off).
        let at = offset_at(tab, m, area, pos);
        tab.view.sel = tab.view.sel.extend_to(at);
        tab.view.scroll_to_caret = true;
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
fn publish_primary(ui: &Ui, tab: &mut Tab, settled: bool) {
    if !settled {
        return;
    }
    // Automatic selection copies stay small irrespective of the document size.
    let selection = (!tab.caret.is_empty() && tab.caret.len() <= crate::tab::LARGE_FILE_BYTES)
        .then_some((tab.revision, tab.view.sel));
    if selection != tab.view.primary_selection {
        tab.view.primary_selection = selection;
        if let Some((_, selection)) = selection {
            ui.ctx().send_cmd(egui::OutputCommand::TextSelectionSettled(editing::selected_text(&tab.doc, selection)));
        }
    }
}

fn handle_keys(ui: &mut Ui, tab: &mut Tab, m: &Metrics, smart: bool, resp: &egui::Response, area: Rect) {
    // Move owned text/paste payloads out of the input queue instead of cloning them.
    let focused = resp.has_focus();
    let accepts_primary = resp.contains_pointer();
    let owns_ime = ui.memory(|memory| memory.owns_ime_events(widget_id(tab.uid)));
    let events: Vec<_> = ui.input_mut(|i| {
        i.events
            .extract_if(.., |event| {
                if let Event::MiddleClickPaste { pos, .. } = event {
                    accepts_primary && resp.interact_rect.contains(*pos)
                } else {
                    focused
                        && (matches!(
                            event,
                            Event::Text(_) | Event::Paste(_) | Event::Copy | Event::Cut | Event::Key { .. }
                        ) || (owns_ime && matches!(event, Event::Ime(_))))
                }
            })
            .collect()
    });
    let page = ((tab.view.height / m.row_h) as usize).saturating_sub(1).max(1);
    let mut changed = false;
    for event in events {
        if smart {
            let before = tab.view.sel;
            if let Some(after) = crate::tab::try_smart_selection(tab, before, &event, m.indent) {
                tab.view.sel = after;
                tab.view.goal_col = None;
                tab.view.wrap_end = None;
                tab.touch();
                changed = true;
                continue;
            }
        }
        changed |= match event {
            Event::Text(text) => insert_text(tab, &text, true, false),
            Event::Paste(text) => insert_text(tab, &text, false, true),
            Event::MiddleClickPaste { pos, text } => {
                if text.is_empty() || !tab.allows_input(text.len(), 0) {
                    continue;
                }
                tab.view.sel = Selection::caret(offset_at(tab, m, area, pos));
                resp.request_focus();
                edit(tab, |doc, sel| editing::replace_selection_normalizing(doc, sel, &text))
            }
            Event::Copy => {
                copy_selection(ui, tab);
                false
            }
            // A cut that cannot be copied is refused rather than silently throwing the text away.
            Event::Cut => {
                copy_selection(ui, tab) && edit(tab, |doc, sel| editing::replace_selection(doc, sel, "", false))
            }
            Event::Key { key, pressed: true, modifiers, .. } => handle_key(tab, key, modifiers, page, m),
            Event::Ime(ImeEvent::Preedit { text, .. }) => {
                tab.view.preedit = large_ime::truncate_preedit(&text);
                ui.ctx().request_repaint();
                false
            }
            Event::Ime(ImeEvent::Commit(text)) => {
                tab.view.preedit.clear();
                insert_text(tab, &text, false, true)
            }
            Event::Ime(ImeEvent::DeleteSurrounding { before_chars, after_chars }) => {
                large_ime::delete_surrounding(tab, before_chars, after_chars)
            }
            _ => false,
        };
    }
    if changed {
        tab.view.scroll_to_caret = true;
        ui.ctx().request_repaint();
    }
}

/// Applies one editing operation; returns true so the caller knows the view must follow the caret.
fn edit(tab: &mut Tab, op: impl FnOnce(&mut editor_core::Document, Selection) -> Selection) -> bool {
    let before = tab.doc.buffer().len();
    tab.view.sel = op(&mut tab.doc, tab.view.sel);
    // A big delete/paste leaves freed pages behind; ask for a trim (cheap hint, debounced by the app).
    memtrim::after_work(before.abs_diff(tab.doc.buffer().len()));
    tab.view.goal_col = None;
    tab.view.wrap_end = None;
    tab.touch();
    true
}

fn multi_cursor_edit(tab: &mut Tab, f: impl FnOnce(&mut editor_core::Document, &mut Vec<Selection>)) -> bool {
    let mut all = Vec::with_capacity(1 + tab.extra_carets.len());
    all.push(tab.view.sel);
    all.extend(tab.extra_carets.iter().copied());
    f(&mut tab.doc, &mut all);
    if let Some((first, rest)) = all.split_first() {
        tab.view.sel = *first;
        tab.extra_carets = rest.to_vec();
    }
    tab.view.goal_col = None;
    tab.view.wrap_end = None;
    tab.touch();
    if !tab.is_large() {
        tab.resync_mirror();
    }
    true
}

fn insert_text(tab: &mut Tab, text: &str, control_skip: bool, normalize: bool) -> bool {
    if !tab.extra_carets.is_empty() {
        if text.is_empty() || (control_skip && text.chars().all(char::is_control)) {
            return false;
        }
        let clean = if normalize { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_owned() };
        let count = 1 + tab.extra_carets.len();
        if !tab.allows_input(clean.len().saturating_mul(count), 0) {
            return false;
        }
        return multi_cursor_edit(tab, |doc, sels| editor_core::multi_cursor::insert_all(doc, sels, &clean));
    }
    if text.is_empty() || (control_skip && text.chars().all(char::is_control)) {
        return false;
    }
    if normalize && text.chars().all(char::is_control) && !text.contains(['\n', '\r', '\t']) {
        return false;
    }
    if !tab.allows_input(text.len(), tab.view.sel.range().len()) {
        return false;
    }
    if normalize {
        edit(tab, |doc, sel| editing::replace_selection_normalizing(doc, sel, text))
    } else {
        edit(tab, |doc, sel| editing::replace_selection(doc, sel, text, control_skip))
    }
}

/// Largest selection copied to the clipboard: each copy makes several whole-text duplicates (ours, egui's, the
/// system clipboard's), so a 270 MB selection would cost over a gigabyte.
pub const MAX_CLIPBOARD_BYTES: usize = 32 * 1024 * 1024;

/// Copies the selection; returns false when it exceeds `MAX_CLIPBOARD_BYTES` and marks the rejection for a toast.
fn copy_selection(ui: &Ui, tab: &mut Tab) -> bool {
    let sel = tab.view.sel;
    if sel.is_empty() {
        return true;
    }
    let len = sel.range().len();
    if len > MAX_CLIPBOARD_BYTES {
        tab.mark_clipboard_rejected();
        return false;
    }
    ui.ctx().copy_text(editing::selected_text(&tab.doc, sel));
    memtrim::after_work(len);
    true
}

/// Returns true if the key changed the document or the selection.
fn handle_key(tab: &mut Tab, key: Key, mods: Modifiers, page: usize, m: &Metrics) -> bool {
    if !tab.extra_carets.is_empty() {
        if key == Key::Escape {
            tab.clear_extra_carets();
            return true;
        }
        let word = mods.command;
        let motion = match key {
            Key::ArrowLeft if word => Some(Motion::WordLeft),
            Key::ArrowRight if word => Some(Motion::WordRight),
            Key::ArrowLeft => Some(Motion::Left),
            Key::ArrowRight => Some(Motion::Right),
            Key::ArrowUp => Some(Motion::Up),
            Key::ArrowDown => Some(Motion::Down),
            Key::Home if word => Some(Motion::DocStart),
            Key::End if word => Some(Motion::DocEnd),
            Key::Home => Some(Motion::LineStart),
            Key::End => Some(Motion::LineEnd),
            _ => None,
        };
        if let Some(motion) = motion {
            let mut all = Vec::with_capacity(1 + tab.extra_carets.len());
            all.push(tab.view.sel);
            all.extend(tab.extra_carets.iter().copied());
            editor_core::multi_cursor::move_all(tab.doc.buffer(), &mut all, motion, mods.shift);
            if let Some((first, rest)) = all.split_first() {
                tab.view.sel = *first;
                tab.extra_carets = rest.to_vec();
            }
            return true;
        }
        match key {
            Key::Enter => return insert_text(tab, "\n", false, false),
            Key::Tab if mods == Modifiers::NONE => return insert_text(tab, m.tab_key, false, false),
            Key::Backspace => return multi_cursor_edit(tab, editor_core::multi_cursor::backspace_all),
            Key::Delete => return multi_cursor_edit(tab, editor_core::multi_cursor::delete_all),
            _ => {}
        }
    }
    let word = mods.command;
    let motion = match key {
        Key::ArrowLeft if word => Some(Motion::WordLeft),
        Key::ArrowRight if word => Some(Motion::WordRight),
        Key::ArrowLeft => Some(Motion::Left),
        Key::ArrowRight => Some(Motion::Right),
        Key::ArrowUp => Some(Motion::Up),
        Key::ArrowDown => Some(Motion::Down),
        Key::Home if word => Some(Motion::DocStart),
        Key::End if word => Some(Motion::DocEnd),
        Key::Home => Some(Motion::LineStart),
        Key::End => Some(Motion::LineEnd),
        Key::PageUp => Some(Motion::PageUp(page)),
        Key::PageDown => Some(Motion::PageDown(page)),
        _ => None,
    };
    if let Some(motion) = motion {
        if let Some(wrap) = m.wrap {
            if let Some(moved) = move_wrapped(tab, motion, mods.shift, wrap) {
                return moved;
            }
        }
        return move_selection(tab, motion, mods.shift);
    }
    match key {
        Key::A if mods.command => {
            tab.view.wrap_end = None;
            tab.view.sel = Selection { anchor: 0, head: tab.doc.buffer().len() };
            true
        }
        Key::Enter => tab.allows_input(1, tab.view.sel.range().len()) && edit(tab, editing::insert_newline),
        Key::Tab if mods == Modifiers::NONE => insert_text(tab, m.tab_key, false, false),
        Key::Backspace => edit(tab, editing::backspace),
        Key::Delete => edit(tab, editing::delete_forward),
        _ => false,
    }
}

fn move_wrapped(tab: &mut Tab, motion: Motion, extend: bool, wrap: Wrap) -> Option<bool> {
    let buf = tab.doc.buffer();
    let sel = tab.view.sel;
    let row = wrap.caret(buf, sel.head, tab.view.wrap_end);
    let moves = match motion {
        Motion::Up => -1,
        Motion::Down => 1,
        Motion::PageUp(page) => -(page as isize),
        Motion::PageDown(page) => page as isize,
        Motion::LineStart | Motion::LineEnd => 0,
        _ => return None,
    };
    let (head, end) = if moves == 0 {
        tab.view.goal_col = None;
        let col = if matches!(motion, Motion::LineStart) { 0 } else { usize::MAX };
        wrap.hit(buf, &row, col)
    } else {
        let column = *tab.view.goal_col.get_or_insert_with(|| wrap.column(buf, &row, sel.head));
        let next = wrap.shift(buf, &row, moves);
        if row == next {
            (sel.head, tab.view.wrap_end)
        } else {
            wrap.hit(buf, &next, column)
        }
    };
    tab.view.wrap_end = end;
    tab.view.sel = if extend { sel.extend_to(head) } else { Selection::caret(head) };
    Some(true)
}

fn move_selection(tab: &mut Tab, motion: Motion, extend: bool) -> bool {
    tab.view.wrap_end = None;
    let sel = tab.view.sel;
    let buf = tab.doc.buffer();
    // A plain Left/Right with a selection collapses it to that edge, like other editors.
    let head = match motion {
        Motion::Left if !extend && !sel.is_empty() => sel.range().start,
        Motion::Right if !extend && !sel.is_empty() => sel.range().end,
        _ => editing::move_head(buf, sel.head, motion, &mut tab.view.goal_col),
    };
    tab.view.sel = if extend { sel.extend_to(head) } else { Selection::caret(head) };
    true
}

fn scroll_to_caret(mut area: ScrollArea, tab: &Tab, m: &Metrics) -> ScrollArea {
    let pos = tab.doc.buffer().line_col(tab.view.sel.head);
    let (top, view_h) = (tab.view.offset.y, tab.view.height.max(m.row_h));
    let caret_y = (pos.line - 1) as f32 * m.row_h;
    if caret_y < top {
        area = area.vertical_scroll_offset(caret_y);
    } else if caret_y + m.row_h > top + view_h {
        area = area.vertical_scroll_offset(caret_y + m.row_h - view_h);
    }
    let buffer = tab.doc.buffer();
    let column = if buffer.line_char_len(pos.line - 1) > MAX_DRAWN_COLS {
        pos.col - 1
    } else {
        visual_len(&buffer.line_prefix(pos.line - 1, pos.col - 1), m.tab_width)
    };
    let caret_x = m.gutter + column as f32 * m.char_w;
    let (left, view_w) = (tab.view.offset.x, tab.view.width.max(m.char_w));
    let right_margin = 4.0 * m.char_w;
    if caret_x < left + m.gutter {
        area = area.horizontal_scroll_offset((caret_x - m.gutter).max(0.0));
    } else if caret_x + right_margin > left + view_w {
        area = area.horizontal_scroll_offset((caret_x + right_margin - view_w).max(0.0));
    }
    area
}

// ---------- drawing ----------

fn draw_rows(
    ui: &mut Ui,
    tab: &mut Tab,
    opts: &EditorOptions,
    m: &Metrics,
    rows: impl Iterator<Item = (usize, Option<WrappedRow>)>,
    focused: bool,
) {
    let (font, language) = (&m.font, m.language.as_str());
    let dark = ui.visuals().dark_mode;
    let selection_bg = ui.visuals().selection.bg_fill;
    let text_color = ui.visuals().text_color();
    let pal = crate::theme::palette(ui);
    let tab_width = m.wrap.map_or(m.tab_width, Wrap::tab_width);
    let font_atlas = crate::theme::font_atlas_key(ui);
    let (spell_gen, spell) = if opts.spell_check { tab.spell_marks() } else { (0, Default::default()) };
    tab.refresh_diff_marks();
    let diag_line = tab.diagnostic().and_then(|d| d.pos.map(|p| p.line));
    let diff_marks = tab.diff_cache.as_ref().map(|(_, _, m)| m);
    let revision = tab.revision;
    let buf = tab.doc.buffer();
    let bookmarks = &tab.bookmarks;
    let sel = tab.view.sel;
    let extra_carets = tab.extra_carets.clone();
    let wrap_end = tab.view.wrap_end;
    let preedit = &tab.view.preedit;
    let row_cache = &mut tab.view.row_cache;
    let frame = row_cache.begin_frame(RowCacheConfig {
        revision,
        dark,
        font_bits: font.size.to_bits(),
        font_atlas,
        tab_width,
        language: m.language.clone(),
        markdown_live_preview: opts.markdown_live_preview,
        spell_gen,
        text_color,
        custom_theme: crate::theme::active(),
    });
    let caret_line = buf.line_col(sel.head).line.saturating_sub(1);
    let caret_row = m.wrap.map(|wrap| wrap.caret(buf, sel.head, wrap_end));
    let match_fill = crate::theme::find_fill(dark);
    let cur_fill = crate::theme::find_current_fill(dark);
    let bracket_pair = editor_core::smart::match_bracket(buf, sel.head);
    let caret_indent_cols = {
        let lead = buf.line_prefix(caret_line, 128);
        let ws: usize =
            lead.chars().take_while(|&c| c == ' ' || c == '\t').map(|c| if c == '\t' { tab_width } else { 1 }).sum();
        if ws >= tab_width {
            (ws / tab_width) * tab_width
        } else {
            0
        }
    };
    let occ_needle: Option<String> = {
        let r = sel.range();
        if (2..=64).contains(&r.len()) {
            let s = buf.slice_string(r);
            (s.len() >= 2 && !s.contains('\n') && s.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(s)
        } else {
            None
        }
    };
    let occ_fill = pal.accent.gamma_multiply(0.16);
    let ruler_stroke = egui::Stroke::new(1.0, pal.line.gamma_multiply(0.55));
    let active_guide_stroke = egui::Stroke::new(1.0, pal.dim.gamma_multiply(0.45));
    for (line, wrapped) in rows {
        let char_len = buf.line_char_len(line);
        let long = char_len > MAX_DRAWN_COLS;
        let short_text = if long || wrapped.is_some() { String::new() } else { buf.line_prefix(line, MAX_DRAWN_COLS) };
        let line_start = buf.line_start(line);
        let line_end = line_start + if long || wrapped.is_some() { buf.line_len(line) } else { short_text.len() };
        let width = if wrapped.is_some() {
            ui.available_width()
        } else {
            (m.gutter + (if long { char_len } else { visual_len(&short_text, m.tab_width) } + 4) as f32 * m.char_w)
                .max(ui.available_width())
        };
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, m.row_h), Sense::hover());
        let painter = ui.painter_at(rect);
        let is_caret_line = line == caret_line;
        let is_diag_line = diag_line == Some(line + 1);
        if is_diag_line {
            painter.rect_filled(rect, 0.0, pal.danger().gamma_multiply(0.12));
            painter.rect_filled(Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height())), 0.0, pal.danger());
        } else if is_caret_line {
            painter.rect_filled(rect, 0.0, pal.row);
            painter.rect_filled(Rect::from_min_size(rect.min, Vec2::new(2.0, rect.height())), 0.0, pal.accent);
        }
        let origin = rect.left() + m.gutter;
        let clip = ui.clip_rect();
        let (first, text) = if let Some(row) = &wrapped {
            (row.chars.start, buf.line_char_slice(line, row.chars.clone()))
        } else if long {
            let first = (((clip.left() - origin) / m.char_w).floor().max(0.0) as usize).min(char_len);
            let last = first
                .saturating_add(((clip.width() / m.char_w).ceil().max(0.0) as usize).saturating_add(3))
                .min(char_len);
            (first, buf.line_char_slice(line, first..last))
        } else {
            (0, short_text)
        };
        let caret_on_row = wrapped.as_ref().is_none_or(|row| Some(row) == caret_row.as_ref());
        let visible_start =
            if first == 0 { line_start } else { buf.offset_of(LineCol { line: line + 1, col: first + 1 }) };
        let visible_end = visible_start + text.len();
        let x0 = origin + if wrapped.is_some() { 0.0 } else { first as f32 * m.char_w };
        let column = |s: &str| if long { s.chars().count() } else { visual_len(s, tab_width) };
        let span = |byte_range: Range<usize>| {
            let end = visible_end + usize::from(visible_end == line_end);
            let (a, b) = (byte_range.start.max(visible_start), byte_range.end.min(end));
            (a < b).then(|| {
                let col = |byte: usize| {
                    column(text.get(..byte.saturating_sub(visible_start).min(text.len())).unwrap_or(&text))
                };
                let end_col = col(b.min(visible_end)) + usize::from(b > visible_end);
                Rect::from_x_y_ranges(x0 + col(a) as f32 * m.char_w..=x0 + end_col as f32 * m.char_w, rect.y_range())
            })
        };
        let sel_range = sel.range();
        if wrapped.is_none() && !opts.rulers.is_empty() {
            for &col in opts.rulers {
                let rx = origin + col as f32 * m.char_w;
                if rx >= clip.left() - 1.0 && rx <= clip.right() + 1.0 {
                    painter.vline(rx, rect.y_range(), ruler_stroke);
                }
            }
        }
        if !long && first == 0 {
            crate::editor_decor::paint_indent_guides_row(&painter, rect, origin, &text, m.char_w, tab_width, &pal);
            if caret_indent_cols > 0 {
                let row_ws: usize = text
                    .chars()
                    .take_while(|&c| c == ' ' || c == '\t')
                    .map(|c| if c == '\t' { tab_width } else { 1 })
                    .sum();
                if row_ws >= caret_indent_cols || text.trim().is_empty() {
                    let gx = origin + caret_indent_cols as f32 * m.char_w;
                    painter.vline(gx, rect.y_range(), active_guide_stroke);
                }
            }
        }
        if let Some(needle) = occ_needle.as_deref().filter(|s| !s.is_empty()) {
            let mut search_from = 0;
            while let Some(rel) = text[search_from..].find(needle) {
                let b_start = visible_start + search_from + rel;
                let b_end = b_start + needle.len();
                if b_start != sel_range.start || b_end != sel_range.end {
                    if let Some(orect) = span(b_start..b_end) {
                        painter.rect_filled(orect, 2.0, occ_fill);
                    }
                }
                search_from += rel + needle.len();
            }
        }
        if let Some((ba, bb)) = bracket_pair {
            let fill = pal.accent.gamma_multiply(0.18);
            let stroke = egui::Stroke::new(1.0, pal.accent);
            for bpos in [ba, bb] {
                if (visible_start..visible_end).contains(&bpos) {
                    if let Some(brect) = span(bpos..bpos + 1) {
                        painter.rect_filled(brect, 2.0, fill);
                        painter.rect_stroke(brect, 2.0, stroke, egui::StrokeKind::Inside);
                    }
                }
            }
        }
        let first_match = opts.matches.partition_point(|r| r.end <= visible_start);
        for r in opts.matches[first_match..].iter().take_while(|r| r.start <= visible_end) {
            if let Some(mrect) = span(r.clone()) {
                let is_cur = !sel.is_empty() && sel_range.start >= r.start && sel_range.end <= r.end;
                painter.rect_filled(mrect, 2.0, if is_cur { cur_fill } else { match_fill });
                if is_cur {
                    painter.rect_stroke(mrect, 2.0, egui::Stroke::new(1.0, pal.warn()), egui::StrokeKind::Inside);
                }
            }
        }
        if !sel.is_empty() {
            let r = sel.range();
            if r.end > line_start && r.start <= line_end {
                if let Some(r) = span(r) {
                    painter.rect_filled(r, 0.0, selection_bg);
                }
            }
        }
        for extra in &extra_carets {
            if !extra.is_empty() {
                let r = extra.range();
                if r.end > line_start && r.start <= line_end {
                    if let Some(er) = span(r) {
                        painter.rect_filled(er, 0.0, selection_bg);
                    }
                }
            }
            if focused && (visible_start..=visible_end).contains(&extra.head) {
                let col = column(text.get(..extra.head.saturating_sub(visible_start).min(text.len())).unwrap_or(&text));
                let cx = x0 + col as f32 * m.char_w;
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(cx, rect.top()), Vec2::new(2.0, rect.height())),
                    0.0,
                    pal.accent,
                );
            }
        }
        if opts.line_numbers && (wrapped.is_none() || first == 0) {
            let pos = Pos2::new(rect.left() + m.gutter - 10.0, rect.top());
            let num_color = if is_caret_line { pal.accent_text } else { pal.faint };
            painter.text(pos, Align2::RIGHT_TOP, (line + 1).to_string(), font.clone(), num_color);
        }
        if (wrapped.is_none() || first == 0) && bookmarks.contains(&(line + 1)) {
            painter.circle_filled(Pos2::new(rect.left() + 6.0, rect.center().y), 3.0, pal.accent);
        }
        if wrapped.is_none() || first == 0 {
            if let Some(kind) = diff_marks.and_then(|m| m.get(&(line + 1))) {
                let color = match kind {
                    crate::editor_decor::ChangeKind::Added => pal.ok(),
                    crate::editor_decor::ChangeKind::Modified => pal.warn(),
                    crate::editor_decor::ChangeKind::Deleted => pal.danger(),
                };
                let x = rect.left() + m.gutter - 4.0;
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x, rect.top() + 1.0), Pos2::new(x + 2.0, rect.bottom() - 1.0)),
                    1.0,
                    color,
                );
            }
        }
        let row_key = (line, first, text.len());
        let galley = if let Some(cached) = row_cache.get(row_key, frame) {
            cached
        } else {
            let shown: Cow<'_, str> = if long {
                if text.contains('\t') {
                    Cow::Owned(text.replace('\t', "→"))
                } else {
                    Cow::Borrowed(&text)
                }
            } else {
                expand_tabs(&text, tab_width)
            };
            let built = if long
                || language == "txt"
                || (language == "markdown" && !opts.markdown_live_preview)
                || shown.len() > MAX_HIGHLIGHT_LINE
            {
                ui.fonts_mut(|f| f.layout_no_wrap(shown.into_owned(), font.clone(), text_color))
            } else {
                // Only the visible lines are highlighted, one line at a time, and cached in `row_cache`.
                // Misspelled words on this line, relative to it; skipped when tabs were expanded (offsets would shift).
                let first_mark = spell.partition_point(|r| r.end <= visible_start);
                let local_marks: Vec<Range<usize>> = if shown.len() == text.len() {
                    spell[first_mark..]
                        .iter()
                        .take_while(|r| r.start < visible_end)
                        .map(|r| r.start.max(visible_start) - visible_start..r.end.min(visible_end) - visible_start)
                        .collect()
                } else {
                    Vec::new()
                };
                let job = crate::highlight::layout_job(ui.style(), &shown, language, true, &local_marks);
                ui.fonts_mut(|f| f.layout_job(job))
            };
            row_cache.insert(row_key, frame, built.clone());
            built
        };
        painter.galley(Pos2::new(x0, rect.top()), galley, text_color);
        if opts.show_whitespace {
            crate::editor_decor::paint_whitespace_row(
                &painter,
                Pos2::new(x0, rect.center().y),
                &text,
                m.char_w,
                if long { 1 } else { tab_width },
                &pal,
            );
        }
        if is_caret_line
            && caret_on_row
            && !preedit.is_empty()
            && sel.is_empty()
            && sel.head >= visible_start
            && sel.head <= visible_end
        {
            let upto = sel.head - visible_start;
            let x = x0 + column(text.get(..upto).unwrap_or(&text)) as f32 * m.char_w;
            painter.text(Pos2::new(x, rect.top()), Align2::LEFT_TOP, preedit, font.clone(), pal.accent);
            let width = preedit.chars().count() as f32 * m.char_w;
            painter.line_segment(
                [Pos2::new(x, rect.bottom() - 1.0), Pos2::new(x + width, rect.bottom() - 1.0)],
                (1.0, pal.accent),
            );
        }
        // A solid 2px accent caret (like the small editor): a blinking one would wake the process twice a second forever.
        if focused && caret_on_row && (visible_start..=visible_end).contains(&sel.head) {
            let upto = sel.head - visible_start;
            let x = x0 + column(text.get(..upto).unwrap_or(&text)) as f32 * m.char_w;
            painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], (2.0, pal.accent));
        }
    }
    row_cache.end_frame(frame);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_columns_with_tabs() {
        let _serial = perfkit::serial();
        assert_eq!(visual_len("a\tb", 4), 6);
        assert_eq!(char_at_visual("a\tb", 0, 4), 0);
        assert_eq!(char_at_visual("a\tb", 2, 4), 1, "left half of the tab -> before it");
        assert_eq!(char_at_visual("a\tb", 4, 4), 2, "right half of the tab -> after it");
        assert_eq!(char_at_visual("ab", 99, 4), 2);
        assert_eq!(expand_tabs("\tx", 4), "    x");
        assert!(matches!(expand_tabs("plain", 4), Cow::Borrowed("plain")));
    }
    #[test]
    fn word_and_line_selection_helpers() {
        let buf = editor_core::Buffer::from_text("hello_world  foo::bar\nsecond line\n\n");
        let w1 = word_selection(&buf, 3);
        assert_eq!(buf.slice_string(w1.range()), "hello_world");
        let w2 = word_selection(&buf, 11); // right edge of word before space
        assert_eq!(buf.slice_string(w2.range()), "hello_world");
        let w3 = word_selection(&buf, 17); // inside "::"
        assert_eq!(buf.slice_string(w3.range()), "::");
        let l1 = line_selection(&buf, 3);
        assert_eq!(buf.slice_string(l1.range()), "hello_world  foo::bar");
        let l2 = line_selection(&buf, 25);
        assert_eq!(buf.slice_string(l2.range()), "second line");
        let empty = word_selection(&buf, buf.line_start(2));
        assert!(empty.is_empty());
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    use egui::{Context, PointerButton, RawInput};

    struct Harness {
        ctx: Context,
        tab: Tab,
        time: f64,
    }

    impl Harness {
        fn new(text: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("big.txt");
            let padding = "pad line\n".repeat(crate::tab::LARGE_FILE_BYTES / 9 + 1);
            std::fs::write(&path, format!("{text}\n{padding}")).unwrap();
            let tab = Tab::open(&path, 1).unwrap();
            assert!(tab.is_large());
            let ctx = Context::default();
            crate::theme::install_fonts(&ctx);
            Self { ctx, tab, time: 0.0 }
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                time: Some(self.time),
                events,
                focused: true,
                ..Default::default()
            };
            let opts = EditorOptions {
                tab_width: 4,
                indentation: Default::default(),
                spell_check: true,
                word_wrap: false,
                line_numbers: true,
                smart_typing: false,
                show_whitespace: false,
                sticky_scroll: true,
                markdown_live_preview: true,
                workspace_root: None,
                rulers: &[],
                matches: &[],
                repaint_on_visible_change: false,
            };
            let tab = &mut self.tab;
            let mut actions = crate::actions::Actions::new();
            let mut output = self.ctx.run_ui(input, |ui| show(ui, tab, &opts, &mut actions));
            output.textures_delta.clear(); // no renderer in tests
        }

        fn click(&mut self, pos: Pos2) {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        }

        fn type_text(&mut self, s: &str) {
            self.frame(vec![Event::Text(s.to_owned())]);
        }

        fn ime_commit(&mut self, s: &str) {
            self.frame(vec![Event::Ime(egui::ImeEvent::Commit(s.to_owned()))]);
        }

        fn first_line(&self) -> String {
            self.tab.doc.buffer().line_text(0)
        }
    }

    #[test]
    fn click_type_delete_and_undo_on_a_large_file() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello world");
        h.frame(vec![]);
        // Click near the start of the first row (gutter is ~50px wide, rows start at the top).
        h.click(Pos2::new(80.0, 8.0));
        assert!(h.ctx.memory(|m| m.focused().is_some()), "click focuses the editor");

        h.key(Key::Home, Modifiers::NONE);
        h.type_text("AB");
        assert_eq!(h.first_line(), "ABhello world");
        assert!(h.tab.is_dirty());

        h.key(Key::ArrowRight, Modifiers::COMMAND); // word right
        h.type_text("!");
        assert_eq!(h.first_line(), "ABhello! world");

        h.key(Key::Backspace, Modifiers::NONE);
        h.key(Key::Enter, Modifiers::NONE);
        assert_eq!(h.tab.doc.buffer().line_text(1), " world");

        // Undo steps: Enter, Backspace, "!" and the coalesced "AB".
        for _ in 0..4 {
            h.tab.undo();
        }
        assert_eq!(h.first_line(), "hello world");
        assert!(!h.tab.is_dirty());
    }

    #[test]
    fn ime_commit_inserts_unicode_once_and_is_undoable() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.key(Key::Home, Modifiers::NONE);
        h.ime_commit("漢");
        assert_eq!(h.first_line(), "漢hello", "a committed IME string reaches the rope editor once");
        h.tab.undo();
        assert_eq!(h.first_line(), "hello", "the commit is one undo step");
    }

    #[test]
    fn ime_commit_is_separate_from_surrounding_typing_history() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.key(Key::Home, Modifiers::NONE);
        h.type_text("a");
        h.ime_commit("漢");
        h.type_text("b");
        assert_eq!(h.first_line(), "a漢bhello");
        h.tab.undo();
        assert_eq!(h.first_line(), "a漢hello");
        h.tab.undo();
        assert_eq!(h.first_line(), "ahello");
        h.tab.undo();
        assert_eq!(h.first_line(), "hello");
    }

    #[test]
    fn ime_commit_replaces_selection_and_empty_commit_preserves_it() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.tab.view.sel = Selection { anchor: 0, head: 5 };
        h.ime_commit("世界");
        assert_eq!(h.first_line(), "世界", "a commit replaces the selected text");

        h.tab.view.sel = Selection { anchor: 0, head: 2 };
        h.ime_commit("");
        assert_eq!(h.first_line(), "世界", "an empty commit never deletes a selection");
    }

    #[test]
    fn oversized_ime_commit_is_rejected_without_mutating_the_document() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.tab.set_edit_budget(0);
        h.ime_commit("漢");
        assert_eq!(h.first_line(), "hello", "the input budget applies to IME commits");
    }

    #[test]
    fn ime_preedit_is_bounded_and_does_not_mutate_the_document() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.frame(vec![Event::Ime(egui::ImeEvent::Preedit { text: "漢".into(), active_range_chars: None })]);
        assert_eq!(h.first_line(), "hello");
        assert_eq!(h.tab.view.preedit, "漢");
        h.frame(vec![Event::Ime(egui::ImeEvent::Preedit {
            text: "漢".repeat(large_ime::MAX_IME_PREEDIT_BYTES),
            active_range_chars: None,
        })]);
        assert!(h.tab.view.preedit.len() <= large_ime::MAX_IME_PREEDIT_BYTES);
        assert!(h.tab.view.preedit.is_char_boundary(h.tab.view.preedit.len()));
        assert_eq!(h.first_line(), "hello");
    }

    #[test]
    fn delete_surrounding_removes_character_boundaries_in_one_undo_step() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("a漢b");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.tab.view.sel = Selection::caret("a".len());
        h.frame(vec![Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars: 1, after_chars: 1 })]);
        assert_eq!(h.first_line(), "b");
        h.tab.undo();
        assert_eq!(h.first_line(), "a漢b");
    }

    #[test]
    fn delete_surrounding_preserves_reversed_selection_and_handles_saturating_counts() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("a漢b");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));

        // The selected UTF-8 bytes are retained; only the surrounding characters are removed.
        h.tab.view.sel = Selection { anchor: 4, head: 1 };
        h.frame(vec![Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars: 1, after_chars: 1 })]);
        assert_eq!(h.first_line(), "漢");
        assert_eq!(h.tab.view.sel, Selection { anchor: 3, head: 0 });
        h.tab.undo();
        assert_eq!(h.first_line(), "a漢b");

        // Saturating character arithmetic makes hostile counts finite and bounded by the rope.
        h.tab.view.sel = Selection::caret(h.tab.doc.buffer().len());
        h.frame(vec![Event::Ime(egui::ImeEvent::DeleteSurrounding {
            before_chars: usize::MAX,
            after_chars: usize::MAX,
        })]);
        assert_eq!(h.first_line(), "");
        h.tab.undo();
        assert_eq!(h.first_line(), "a漢b");
    }

    #[test]
    fn delete_surrounding_zero_counts_is_a_noop() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("a漢b");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.tab.view.sel = Selection { anchor: 4, head: 1 };
        h.frame(vec![Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars: 0, after_chars: 0 })]);
        assert_eq!(h.first_line(), "a漢b");
        assert_eq!(h.tab.view.sel, Selection { anchor: 4, head: 1 });
    }

    /// A minified file is one enormous line. Every frame, click and keystroke used to copy that whole line (twice),
    /// so cost grew with the file size instead of with the screen.
    #[test]
    fn a_single_line_file_costs_the_same_per_frame_as_a_short_one() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("minified.json");
        let line = "{\"k\":\"value\",\"n\":12345},".repeat(300_000); // ~8 MB, one line, no newline
        std::fs::write(&path, &line).unwrap();
        let tab = Tab::open(&path, 1).unwrap();
        assert!(tab.is_large());
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let mut h = Harness { ctx, tab, time: 0.0 };
        h.frame(vec![]);
        h.frame(vec![]);
        let (_, stats) = perfkit::measure(|| {
            for _ in 0..10 {
                h.frame(vec![]);
            }
            h.click(Pos2::new(80.0, 8.0));
            h.click(Pos2::new(700.0, 8.0));
            h.key(Key::End, Modifiers::NONE);
            h.key(Key::ArrowLeft, Modifiers::NONE);
            h.key(Key::Home, Modifiers::NONE);
            h.type_text("Z");
            h.key(Key::Enter, Modifiers::NONE);
        });
        assert!(
            stats.peak_extra < 2 * 1024 * 1024,
            "frames, clicks and keys on an {} MB line peaked at {} bytes",
            line.len() / (1024 * 1024),
            stats.peak_extra
        );
        let buffer = h.tab.doc.buffer();
        assert_eq!(buffer.line_prefix(0, 10), "Z", "typed at the start, then Enter split the line after it");
        assert!(buffer.line_prefix(1, 6).starts_with("{\"k\""));
        assert_eq!(buffer.len(), line.len() + "Z\n".len());
    }

    #[test]
    fn end_of_long_line_is_reachable_and_editable() {
        let _serial = perfkit::serial();
        let text = format!("{}終", "a".repeat(10_000));
        let mut h = Harness::new(&text);
        h.frame(vec![]);
        h.tab.pending_select = Some(text.len()..text.len());
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(h.tab.view.offset.x > 10_000.0, "scroll reaches the far end: {}", h.tab.view.offset.x);
        assert_eq!(h.tab.doc.buffer().line_char_slice(0, 10_000..10_001), "終");
        assert_eq!(h.tab.view.sel.head, text.len());
        h.click(Pos2::new(700.0, 8.0));
        h.key(Key::End, Modifiers::NONE);
        h.type_text("!");
        assert_eq!(h.tab.doc.buffer().line_char_slice(0, 10_000..10_002), "終!");
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)] // a reversed range is one of the stale inputs
    fn a_stale_pending_selection_never_lands_mid_character_or_past_the_end() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("héllo wörld");
        h.frame(vec![]);
        for stale in [2..10_000_000, usize::MAX..0, 5..5] {
            h.tab.pending_select = Some(stale);
            h.frame(vec![]); // applying and drawing the selection must not panic
            h.frame(vec![]);
            let sel = h.tab.view.sel.range();
            let buffer = h.tab.doc.buffer();
            assert!(buffer.is_char_boundary(sel.start) && buffer.is_char_boundary(sel.end) && sel.end <= buffer.len());
        }
    }

    #[test]
    fn double_and_triple_click_select_word_and_line() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("hello world again");
        h.frame(vec![]);
        let pos = Pos2::new(80.0, 8.0);
        let click_once = |h: &mut Harness| {
            let btn = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            h.frame(vec![Event::PointerMoved(pos), btn(true)]);
            h.frame(vec![btn(false)]);
        };
        click_once(&mut h);
        click_once(&mut h);
        assert_eq!(editing::selected_text(&h.tab.doc, h.tab.view.sel), "hello");

        click_once(&mut h);
        assert_eq!(editing::selected_text(&h.tab.doc, h.tab.view.sel), "hello world again");
    }

    #[test]
    fn selection_and_replace_by_typing() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("one two three");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.key(Key::Home, Modifiers::NONE);
        h.key(Key::ArrowRight, Modifiers { shift: true, command: true, ..Modifiers::NONE }); // select "one"
        assert_eq!(editing::selected_text(&h.tab.doc, h.tab.view.sel), "one");
        h.type_text("1");
        assert_eq!(h.first_line(), "1 two three");
        h.key(Key::A, Modifiers::COMMAND);
        assert_eq!(h.tab.view.sel.range(), 0..h.tab.doc.buffer().len());
    }

    #[test]
    fn multi_cursor_typing_and_escape_work_in_large_view() {
        let _serial = perfkit::serial();
        let mut h = Harness::new("foo one\nfoo two");
        h.frame(vec![]);
        h.click(Pos2::new(80.0, 8.0));
        h.tab.view.sel = Selection { anchor: 0, head: 3 };
        h.tab.extra_carets.push(Selection { anchor: 8, head: 11 });
        h.type_text("BAR");
        assert_eq!(h.tab.doc.buffer().line_text(0), "BAR one");
        assert_eq!(h.tab.doc.buffer().line_text(1), "BAR two");
        h.key(Key::Escape, Modifiers::NONE);
        assert!(h.tab.extra_carets.is_empty());
        h.tab.undo();
        assert_eq!(h.tab.doc.buffer().line_text(0), "foo one");
        assert_eq!(h.tab.doc.buffer().line_text(1), "foo two");
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    #[test]
    fn the_clipboard_cap_is_far_below_a_whole_large_file() {
        const { assert!(MAX_CLIPBOARD_BYTES < 64 * 1024 * 1024 && MAX_CLIPBOARD_BYTES >= 1024 * 1024) };
    }

    #[test]
    fn deleting_everything_in_a_big_document_keeps_history_cheap_and_asks_for_a_trim() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        std::fs::write(&path, "some text line\n".repeat(700_000)).unwrap(); // ~10 MB
        let mut tab = Tab::open(&path, 1).unwrap();
        memtrim::take_requested();
        tab.view.sel = Selection { anchor: 0, head: tab.doc.buffer().len() };
        let (_, stats) =
            perfkit::measure(|| edit(&mut tab, |doc, sel| editing::replace_selection(doc, sel, "", false)));
        assert!(tab.doc.buffer().is_empty());
        assert!(stats.retained < 1024 * 1024, "select-all delete retained {} bytes", stats.retained);
        assert!(memtrim::take_requested(), "a 10 MB delete asks for a memory trim");
        assert!(tab.doc.footprint_bytes() >= 10_000_000, "history pins the old text, so closing the tab must trim");
    }

    #[test]
    fn ime_delete_around_a_caret_does_not_rebuild_an_eight_megabyte_line() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.txt");
        let text = "x".repeat(8 * 1024 * 1024);
        std::fs::write(&path, &text).unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        tab.view.sel = Selection::caret(text.len() / 2);
        let (_, stats) = perfkit::measure(|| assert!(large_ime::delete_surrounding(&mut tab, 1, 1)));
        assert_eq!(tab.doc.buffer().len(), text.len() - 2);
        assert!(stats.peak_extra < 1024 * 1024, "IME delete copied too much: {} bytes", stats.peak_extra);
    }

    #[test]
    fn visible_scan_is_capped_and_clipboard_caps_reject_with_notice_or_trim() {
        let _serial = perfkit::serial();
        let line = "{\"k\":\"é\"},".repeat(200_000); // ~2.2 MB single line
        let mut tab = Tab::untitled(1);
        tab.replace_text(&line);
        assert!(tab.is_large());
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let metrics = Metrics {
            tab_width: 4,
            indent: "    ",
            tab_key: "\t",
            char_w: 8.0,
            row_h: 18.0,
            gutter: 32.0,
            font: FontId::monospace(14.0),
            language: "json".into(),
            wrap: None,
        };
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            report_visible_range(ui, &mut tab, &metrics, false);
            // Copy of 1 MB requests memtrim.
            memtrim::take_requested();
            tab.view.sel = Selection { anchor: 0, head: 1024 * 1024 };
            assert!(copy_selection(ui, &mut tab));
            assert!(memtrim::take_requested(), "1 MB copy must request memtrim");
        });
        out.textures_delta.clear();
        assert!(tab.visible.len() <= MAX_VISIBLE_SCAN_BYTES, "visible range {} exceeds cap", tab.visible.len());

        // > 32 MiB selection triggers clipboard_rejected so UI shows a toast.
        let big = "a".repeat(MAX_CLIPBOARD_BYTES + 1024);
        tab.replace_text(&big);
        tab.view.sel = Selection { anchor: 0, head: tab.doc.buffer().len() };
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!copy_selection(ui, &mut tab));
        });
        out2.textures_delta.clear();
        assert!(tab.take_clipboard_rejected());
        assert!(!tab.take_clipboard_rejected(), "flag clears once taken");
    }
}
