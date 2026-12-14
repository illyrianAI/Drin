//! The text editing widget: syntax highlighting, line-number gutter, find highlights.

use crate::{editor_decor::FoldProjection, highlight, tab::Tab};
use editor_core::Buffer;
use egui::{
    text::{CCursor, CCursorRange},
    Id, Rect, ScrollArea, TextEdit, TextStyle, Ui, Vec2,
};
use std::ops::Range;

pub struct EditorOptions<'a> {
    pub tab_width: u8,
    pub indentation: app_io::editor_settings::Indentation,
    pub spell_check: bool,
    pub word_wrap: bool,
    pub line_numbers: bool,
    pub smart_typing: bool,
    pub show_whitespace: bool,
    pub sticky_scroll: bool,
    pub markdown_live_preview: bool,
    pub workspace_root: Option<&'a std::path::Path>,
    /// Vertical column guide positions (1-based character columns).
    pub rulers: &'a [usize],
    /// Byte ranges of all search matches to highlight.
    pub matches: &'a [Range<usize>],
    /// Whether changing the visible byte range should request a follow-up repaint (active Find, Preview, or Spelling).
    pub repaint_on_visible_change: bool,
}

impl<'a> EditorOptions<'a> {
    pub fn from_overrides(
        effective: app_io::editor_settings::EditorOverrides,
        settings: &'a app_io::Settings,
        focus: bool,
        matches: &'a [Range<usize>],
        repaint_on_visible_change: bool,
    ) -> Self {
        Self {
            tab_width: effective.tab_width.unwrap_or(app_io::editor_settings::DEFAULT_TAB_WIDTH),
            indentation: effective.indentation.unwrap_or_default(),
            spell_check: effective.spell_check.unwrap_or(true),
            word_wrap: effective.word_wrap.unwrap_or_default() || focus,
            line_numbers: effective.line_numbers.unwrap_or(true) && !focus,
            smart_typing: effective.smart_typing.unwrap_or_default(),
            show_whitespace: effective.show_whitespace.unwrap_or_default(),
            sticky_scroll: settings.sticky_scroll,
            markdown_live_preview: settings
                .builtin_setting("drin.markdown", "live_preview")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            workspace_root: settings.workspace_root.as_deref(),
            rulers: &settings.rulers,
            matches,
            repaint_on_visible_change,
        }
    }
}

const MAX_HIGHLIGHTED_MATCHES: usize = 5000;

/// The id of a tab's text widget (and so of the state egui keeps for it).
pub fn widget_id(uid: u64) -> Id {
    Id::unique(("editor", uid))
}

fn scroll_id_key(uid: u64) -> Id {
    Id::unique(("editor-scroll-id", uid))
}

fn gutter_drag_anchor_key(uid: u64) -> Id {
    Id::unique(("gutter-drag-anchor", uid))
}

fn fold_state_key(uid: u64) -> Id {
    Id::unique(("editor-fold-state", uid))
}

/// Drops egui's per-widget text and scroll state (selection, undo snapshots, kinetic velocity) for a tab that is
/// closed or no longer uses the text widget. egui keeps this state for the life of the process otherwise.
pub fn forget_widget_state(ctx: &egui::Context, uid: u64) {
    ctx.data_mut(|d| {
        d.remove::<egui::text_edit::TextEditState>(widget_id(uid));
        d.remove_temp::<usize>(gutter_drag_anchor_key(uid));
        d.remove_temp::<std::collections::BTreeSet<usize>>(fold_state_key(uid));
        d.remove_temp::<usize>(crate::editor_decor::diff_peek_key(uid));
        let key = scroll_id_key(uid);
        if let Some(scroll_id) = d.get_temp::<Id>(key) {
            d.remove::<Id>(key);
            d.remove::<egui::scroll_area::State>(scroll_id);
        }
    });
}

pub fn show(ui: &mut Ui, tab: &mut Tab, opts: &EditorOptions, actions: &mut crate::actions::Actions) {
    if tab.is_large() || !tab.extra_carets.is_empty() {
        forget_widget_state(ui.ctx(), tab.uid);
        return crate::large_view::show(ui, tab, opts, actions);
    }
    let id = widget_id(tab.uid);
    let caret_before = tab.caret.clone();
    let mut doc_fold_ranges: Option<std::sync::Arc<[crate::editor_decor::FoldRange]>> = None;
    let prev_folded = ui.ctx().data(|d| d.get_temp::<std::collections::BTreeSet<usize>>(fold_state_key(tab.uid)));
    let mut proj = if !tab.folded_lines.is_empty() {
        let has_widget_state = TextEdit::load_state(ui.ctx(), id).is_some();
        let ranges = tab.foldable_ranges();
        let p = resolve_fold_projection(tab, &ranges, prev_folded.as_ref(), has_widget_state);
        doc_fold_ranges = Some(ranges);
        p
    } else {
        None
    };
    let folds_changed = match prev_folded.as_ref() {
        Some(prev) => prev != &tab.folded_lines,
        None => !tab.folded_lines.is_empty(),
    };
    if folds_changed {
        tab.layout_cache = None;
        if tab.folded_lines.is_empty() {
            ui.ctx().data_mut(|d| {
                d.remove_temp::<std::collections::BTreeSet<usize>>(fold_state_key(tab.uid));
            });
        } else {
            ui.ctx().data_mut(|d| d.insert_temp(fold_state_key(tab.uid), tab.folded_lines.clone()));
        }
        if tab.pending_select.is_none() {
            sync_widget_cursor(ui.ctx(), tab, id, proj.as_ref());
        }
    }
    apply_pending_selection(ui, tab, id, proj.as_ref());
    if opts.indentation == app_io::editor_settings::Indentation::Spaces && ui.memory(|m| m.has_focus(id)) {
        ui.input_mut(|input| {
            for event in &mut input.events {
                if matches!(
                    event,
                    egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers: egui::Modifiers::NONE, .. }
                ) {
                    *event = egui::Event::Text(opts.indentation.tab_key(opts.tab_width).into());
                }
            }
        });
    }

    // Admit text before the widget can lay it out. IME commits and primary-selection pastes
    // can be just as large as clipboard pastes and must use the same document budget.
    let focused = ui.memory(|m| m.has_focus(id));
    let editor_rect = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    let inserts_here = |event: &egui::Event| match event {
        egui::Event::MiddleClickPaste { pos, .. } => editor_rect.contains(*pos),
        _ => focused,
    };
    let (incoming, selected) = ui.input(|input| {
        let bytes = input
            .events
            .iter()
            .filter(|event| inserts_here(event))
            .filter_map(input_text)
            .fold(0usize, |n, text| n.saturating_add(text.len()));
        let replaces = matches!(
            input.events.as_slice(),
            [egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Ime(egui::ImeEvent::Commit(_))]
        );
        (bytes, if replaces { tab.caret.len() } else { 0 })
    });
    if incoming > 0 {
        if tab.doc.buffer().len().saturating_sub(selected).saturating_add(incoming) > crate::tab::LARGE_FILE_BYTES {
            let selection = TextEdit::load_state(ui.ctx(), id).and_then(|state| state.cursor.char_range());
            tab.folded_lines.clear();
            tab.promote_to_large();
            if let Some(selection) = selection {
                let (anchor, head) = if let Some(p) = proj.as_ref() {
                    let a = str_char_to_byte(&p.visible_text, selection.secondary.index.into());
                    let h = str_char_to_byte(&p.visible_text, selection.primary.index.into());
                    (p.vis_byte_to_doc(a), p.vis_byte_to_doc(h))
                } else {
                    let buffer = tab.doc.buffer();
                    (
                        buffer.char_to_byte(selection.secondary.index.into()),
                        buffer.char_to_byte(selection.primary.index.into()),
                    )
                };
                tab.view.sel = editor_core::Selection { anchor, head };
            }
            forget_widget_state(ui.ctx(), tab.uid);
            if focused {
                ui.memory_mut(|m| m.request_focus(crate::large_view::widget_id(tab.uid)));
            }
            return crate::large_view::show(ui, tab, opts, actions);
        }
        if !tab.allows_input(incoming, selected) {
            ui.ctx()
                .input_mut(|input| input.events.retain(|event| !inserts_here(event) || input_text(event).is_none()));
        }
    }
    if opts.smart_typing
        && highlight::language_for(tab.format.as_ref(), tab.path()) != "txt"
        && ui.memory(|m| m.has_focus(id))
    {
        // Only intercept an isolated event: never reorder a burst containing pointer movement,
        // caret motion, paste, or a preceding ordinary keystroke.
        let event = ui.input(|i| (i.events.len() == 1).then(|| i.events[0].clone()));
        if let Some(event) = event {
            let before_lines = tab.doc.buffer().len_lines();
            let edit_start_line = tab.doc.buffer().line_of(tab.caret.start);
            let edit_end_line = tab.doc.buffer().line_of(tab.caret.end);
            if tab.smart_event(&event, opts.indentation.unit(opts.tab_width)) {
                ui.input_mut(|i| i.events.clear());
                if !tab.folded_lines.is_empty() {
                    let line_delta = tab.doc.buffer().len_lines() as isize - before_lines as isize;
                    shift_folded_lines(&mut tab.folded_lines, edit_start_line, edit_end_line, line_delta);
                    let ranges = tab.foldable_ranges();
                    let current_folded = tab.folded_lines.clone();
                    proj = resolve_fold_projection(tab, &ranges, Some(&current_folded), true);
                    doc_fold_ranges = Some(ranges);
                    ui.ctx().data_mut(|d| {
                        if tab.folded_lines.is_empty() {
                            d.remove_temp::<std::collections::BTreeSet<usize>>(fold_state_key(tab.uid));
                        } else {
                            d.insert_temp(fold_state_key(tab.uid), tab.folded_lines.clone());
                        }
                    });
                }
                apply_pending_selection(ui, tab, id, proj.as_ref());
            }
        }
    }

    let language = highlight::language_for(tab.format.as_ref(), tab.path());
    let gutter = gutter_width(ui, tab.doc.buffer().len_lines(), opts.line_numbers);
    let wrap = opts.word_wrap;
    let min_height = ui.available_height();

    // Syntax highlighting is skipped for big files and deferred while typing in mid-sized ones.
    let plan = highlight::plan(tab.doc.buffer().len(), &language, tab.idle_for());
    if let highlight::Highlight::Deferred(wait) = plan {
        ui.ctx().request_repaint_after(wait);
    }
    let highlighted = plan == highlight::Highlight::On && (language != "markdown" || opts.markdown_live_preview);
    // The text widget re-lays-out the whole text every frame; reuse the last galley unless something that
    // can change the text (keys, paste, IME) happened this frame.
    let may_edit = ui.input(|i| i.events.iter().any(can_edit_text));
    let font_bits = TextStyle::Monospace.resolve(ui.style()).size.to_bits();
    let dark = ui.visuals().dark_mode;
    let tab_font = crate::theme::tab_font_for(ui.ctx(), opts.tab_width);
    let layout_width = if tab_font.is_some() { opts.tab_width } else { app_io::editor_settings::DEFAULT_TAB_WIDTH };
    let font_atlas = crate::theme::font_atlas_key(ui);
    let revision = tab.revision;
    let (spell_generation, raw_spell_ranges) =
        if opts.spell_check { tab.spell_marks() } else { (0, Default::default()) };
    let vis_spell_ranges: Option<Vec<Range<usize>>> = proj.as_ref().and_then(|p| {
        (!raw_spell_ranges.is_empty()).then(|| {
            raw_spell_ranges
                .iter()
                .filter(|r| p.is_doc_byte_hidden(r.start).is_none())
                .map(|r| p.doc_byte_to_vis(r.start)..p.doc_byte_to_vis(r.end))
                .filter(|r| r.start < r.end)
                .collect()
        })
    });
    let active_spell_ranges: &[Range<usize>] = vis_spell_ranges.as_deref().unwrap_or(&raw_spell_ranges);
    let mut cache = tab.layout_cache.take();
    let deferred_scroll_sync = tab.pending_scroll_sync.take().and_then(|sync| {
        if let Some(cached) = cache.as_ref() {
            tab.editor_scroll.y = scroll_sync_y(cached.galley(), tab.doc.buffer(), proj.as_ref(), min_height, sync);
            None
        } else {
            Some(sync)
        }
    });
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
        let key = highlight::LayoutKey {
            revision,
            wrap_bits: if wrap { wrap_width.to_bits() } else { 0 },
            font_bits,
            font_atlas,
            tab_width: layout_width,
            dark,
            highlighted,
            language: &language,
            spell: spell_generation,
        };
        if !may_edit {
            if let Some(hit) = cache.as_ref().and_then(|c| c.hit(key)).filter(|g| g.text().len() == text.as_str().len())
            {
                return hit;
            }
        }
        let galley = highlight::galley(
            ui,
            text.as_str(),
            &language,
            wrap.then_some(wrap_width),
            highlighted,
            active_spell_ranges,
            tab_font.clone(),
        );
        cache = Some(highlight::LayoutCache::new(key, galley.clone()));
        galley
    };

    let pal = crate::theme::palette(ui);
    let char_w = ui.fonts_mut(|f| f.glyph_width(&TextStyle::Monospace.resolve(ui.style()), '0'));
    let viewport = ui.available_rect_before_wrap();
    let diag_info = tab.diagnostic().and_then(|d| d.pos.map(|pos| (pos.line, pos.col, d.message.clone())));
    let peek_key = crate::editor_decor::diff_peek_key(tab.uid);
    let active_peek_line = ui.ctx().data(|d| d.get_temp::<usize>(peek_key));
    let mut text_changed = false;
    let area =
        ScrollArea::both().id_salt(("editor-scroll", tab.uid)).scroll_offset(tab.editor_scroll).auto_shrink(false);
    let scroll = area.show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(20.0);
            let line_bg = ui.painter().add(egui::Shape::Noop);
            let (gutter_rect, _) = ui.allocate_exact_size(Vec2::new(gutter, 0.0), egui::Sense::hover());
            let width = if wrap { (ui.available_width() - 20.0).max(60.0) } else { f32::INFINITY };
            let mut vis_buf: Option<String> = proj.as_ref().map(|p| p.visible_text.clone());
            let text_target: &mut String = vis_buf.as_mut().unwrap_or(&mut tab.buffer);
            let out = TextEdit::multiline(text_target)
                .id(id)
                .code_editor()
                .frame(egui::Frame::NONE)
                .desired_width(width)
                .min_size(Vec2::new(0.0, min_height))
                .layouter(&mut layouter)
                .show(ui);

            let mut fold_resync_needed = false;
            if out.response.changed() {
                if let (Some(edited), Some(p)) = (vis_buf.as_deref(), proj.as_ref()) {
                    if let Some((doc_range, inserted)) = p.map_edit(&p.visible_text, edited) {
                        let edit_start_line = tab.doc.buffer().line_of(doc_range.start);
                        let edit_end_line = tab.doc.buffer().line_of(doc_range.end);
                        let removed_nl = edit_end_line.saturating_sub(edit_start_line);
                        let inserted_nl = inserted.bytes().filter(|&b| b == b'\n').count();
                        let line_delta = inserted_nl as isize - removed_nl as isize;
                        if tab.replace_byte_range(doc_range, &inserted) {
                            shift_folded_lines(&mut tab.folded_lines, edit_start_line, edit_end_line, line_delta);
                            text_changed = true;
                            if tab.is_large() {
                                tab.folded_lines.clear();
                                proj = None;
                                fold_resync_needed = true;
                            } else {
                                let ranges = tab.foldable_ranges();
                                let next_proj = FoldProjection::build(&tab.buffer, &ranges, &tab.folded_lines);
                                doc_fold_ranges = Some(ranges);
                                let vis_matches = match &next_proj {
                                    Some(np) => np.visible_text == edited,
                                    None => tab.buffer == edited,
                                };
                                proj = next_proj;
                                if !vis_matches {
                                    fold_resync_needed = true;
                                }
                                ui.ctx().data_mut(|d| {
                                    if tab.folded_lines.is_empty() {
                                        d.remove_temp::<std::collections::BTreeSet<usize>>(fold_state_key(tab.uid));
                                    } else {
                                        d.insert_temp(fold_state_key(tab.uid), tab.folded_lines.clone());
                                    }
                                });
                            }
                        } else {
                            fold_resync_needed = true;
                        }
                    }
                } else {
                    let had_crlf = tab.buffer.contains("\r\n");
                    tab.sync_from_buffer();
                    if had_crlf {
                        fold_resync_needed = true;
                    }
                    text_changed = true;
                }
                // Undo is handled by the document's own history (the shortcut never reaches the widget), so egui's
                // snapshots of the whole text are pure waste: up to 100 copies per tab.
                if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                    state.clear_undoer();
                }
            }
            if let Some(range) = out.cursor_range {
                if !text_changed || proj.is_none() {
                    tab.caret = match proj.as_ref() {
                        Some(p) => {
                            let a = str_char_to_byte(&p.visible_text, range.primary.index.into());
                            let b = str_char_to_byte(&p.visible_text, range.secondary.index.into());
                            let (lo, hi) = (a.min(b), a.max(b));
                            if lo == hi {
                                let d = p.vis_byte_to_doc(lo);
                                d..d
                            } else {
                                p.vis_byte_to_doc(lo)..p.vis_end_to_doc(hi)
                            }
                        }
                        None => char_range_to_bytes(tab.doc.buffer(), &range),
                    };
                }
            }
            if fold_resync_needed {
                sync_widget_cursor(ui.ctx(), tab, id, proj.as_ref());
                ui.ctx().request_repaint();
            }
            if tab.caret != caret_before && opts.repaint_on_visible_change {
                ui.ctx().request_repaint();
            }
            let caret_line = tab.caret_pos().line;
            tab.caret_rect =
                out.cursor_range.map(|r| out.galley.pos_from_cursor(r.primary).translate(out.galley_pos.to_vec2()));
            report_visible_range(ui, tab, &out.galley, out.galley_pos, proj.as_ref(), opts.repaint_on_visible_change);
            let tab_w = usize::from(opts.tab_width);
            let caret_line_idx = caret_line.saturating_sub(1);
            let active_indent = (caret_line_idx < tab.doc.buffer().len_lines())
                .then(|| tab.doc.buffer().line_indent_columns(caret_line_idx, tab_w))
                .and_then(|cols| crate::editor_decor::active_indent_col(cols, tab_w));
            if !opts.rulers.is_empty() {
                crate::editor_decor::paint_column_rulers(ui, out.galley_pos, viewport, char_w, opts.rulers, &pal);
            }
            crate::editor_decor::paint_indent_guides_galley(
                ui,
                &out.galley,
                out.galley_pos,
                tab.doc.buffer(),
                char_w,
                tab_w,
                active_indent,
                proj.as_ref(),
                &pal,
            );
            if opts.matches.is_empty() {
                let (occ_text, occ_caret, occ_vis) = match proj.as_ref() {
                    Some(p) => (
                        p.visible_text.as_str(),
                        p.doc_byte_to_vis(tab.caret.start)..p.doc_byte_to_vis(tab.caret.end),
                        p.doc_byte_to_vis(tab.visible.start)..p.doc_byte_to_vis(tab.visible.end),
                    ),
                    None => (tab.buffer.as_str(), tab.caret.clone(), tab.visible.clone()),
                };
                if let Some((needle, whole_word)) = crate::editor_decor::occurrence_needle(occ_text, occ_caret.clone())
                {
                    let occs =
                        crate::editor_decor::find_visible_occurrences(occ_text, occ_vis, needle, whole_word, 200);
                    crate::editor_decor::paint_occurrences_galley(
                        ui,
                        &out.galley,
                        out.galley_pos,
                        tab.doc.buffer(),
                        &occs,
                        &occ_caret,
                        proj.as_ref(),
                        &pal,
                    );
                }
            }
            paint_match_highlights(
                ui,
                &out.galley,
                out.galley_pos,
                tab.doc.buffer(),
                proj.as_ref(),
                opts.matches,
                &tab.caret,
            );
            crate::editor_decor::paint_brackets_galley(
                ui,
                &out.galley,
                out.galley_pos,
                tab.doc.buffer(),
                tab.caret.end,
                char_w,
                proj.as_ref(),
                &pal,
            );
            let swatch_visible = match proj.as_ref() {
                Some(p) => p.doc_byte_to_vis(tab.visible.start)..p.doc_byte_to_vis(tab.visible.end),
                None => tab.visible.clone(),
            };
            crate::editor_decor::paint_color_swatches_galley(ui, &out.galley, out.galley_pos, swatch_visible, &pal);
            if let Some((dline, dcol, ref dmsg)) = diag_info {
                crate::editor_decor::paint_diagnostic_galley(
                    ui,
                    &out.galley,
                    out.galley_pos,
                    gutter_rect.min.x,
                    dline,
                    dcol,
                    dmsg,
                    caret_line,
                    proj.as_ref(),
                    &pal,
                );
            }
            if let Some(range) = out.cursor_range {
                let row = out.galley.pos_from_cursor(range.primary).translate(out.galley_pos.to_vec2());
                let clip = ui.clip_rect();
                let band = Rect::from_min_max(egui::pos2(clip.left(), row.min.y), egui::pos2(clip.right(), row.max.y));
                ui.painter().set(line_bg, egui::Shape::rect_filled(band, 0.0, pal.row));
                let bar = Rect::from_min_max(
                    egui::pos2(gutter_rect.min.x - 10.0, row.min.y + 2.0),
                    egui::pos2(gutter_rect.min.x - 8.0, row.max.y - 2.0),
                );
                ui.painter().rect_filled(bar, 1.0, pal.accent);
            }
            if opts.line_numbers {
                paint_gutter(
                    ui,
                    &out.galley,
                    out.galley_pos,
                    gutter_rect.min.x,
                    gutter,
                    caret_line,
                    proj.as_ref(),
                    &pal,
                );
                let gutter_hit_rect = Rect::from_min_max(
                    egui::pos2(gutter_rect.min.x, out.response.rect.min.y),
                    egui::pos2(gutter_rect.min.x + gutter, out.response.rect.max.y),
                );
                handle_gutter_selection(ui, tab, id, &out.galley, out.galley_pos, gutter_hit_rect, proj.as_ref());
            }
            tab.refresh_diff_marks();
            let empty_diff = std::collections::HashMap::new();
            let diff_marks = tab.diff_cache.as_ref().map_or(&empty_diff, |(_, _, m)| m);
            let marks_out = crate::editor_decor::paint_gutter_marks_galley(
                ui,
                &out.galley,
                out.galley_pos,
                gutter_rect.min.x,
                diff_marks,
                &tab.bookmarks,
                proj.as_ref(),
                active_peek_line,
                &pal,
            );
            let fold_ranges = doc_fold_ranges.take().unwrap_or_else(|| tab.foldable_ranges());
            if !fold_ranges.is_empty() {
                let toggle_doc_line = if let Some(p) = proj.as_ref() {
                    let mut vis_ranges = Vec::with_capacity(fold_ranges.len());
                    let mut vis_folded = std::collections::BTreeSet::new();
                    for r in fold_ranges.iter() {
                        if let Some(vis_start) = p.vis_line_of_doc(r.start_line) {
                            vis_ranges.push(crate::editor_decor::FoldRange {
                                start_line: vis_start,
                                end_line: vis_start + 1,
                            });
                            if tab.folded_lines.contains(&r.start_line) {
                                vis_folded.insert(vis_start);
                            }
                        }
                    }
                    crate::editor_decor::paint_fold_chevrons_galley(
                        ui,
                        &out.galley,
                        out.galley_pos,
                        gutter_rect.min.x - 12.0,
                        &vis_ranges,
                        &vis_folded,
                        Some(&p.folded_counts),
                        &pal,
                    )
                    .map(|vis_line| p.doc_line(vis_line))
                } else {
                    crate::editor_decor::paint_fold_chevrons_galley(
                        ui,
                        &out.galley,
                        out.galley_pos,
                        gutter_rect.min.x - 12.0,
                        &fold_ranges,
                        &tab.folded_lines,
                        None,
                        &pal,
                    )
                };
                if let Some(doc_line) = toggle_doc_line {
                    tab.toggle_fold(doc_line);
                    if tab.folded_lines.contains(&doc_line) {
                        let buf = tab.doc.buffer();
                        if let Some(r) = fold_ranges.iter().find(|r| r.start_line == doc_line) {
                            let body_start = buf.line_start(r.start_line + 1);
                            let body_end = buf.line_start(r.end_line + 1);
                            if (body_start..body_end).contains(&tab.caret.start)
                                || (body_start..body_end).contains(&tab.caret.end)
                            {
                                let header_end = buf.line_start(doc_line) + buf.line_len(doc_line);
                                tab.caret = header_end..header_end;
                            }
                        }
                    }
                    ui.ctx().request_repaint();
                }
            }
            if opts.show_whitespace {
                crate::editor_decor::paint_whitespace_galley(ui, &out.galley, out.galley_pos, &pal);
            }
            if tab.take_scroll_request() {
                scroll_to_caret(ui, &out.galley, out.galley_pos, tab.doc.buffer(), proj.as_ref(), tab.caret.end);
            }
            out.response.context_menu(|ui| context_menu_with_root(ui, tab, opts.workspace_root, actions));
            let deferred_scroll_y = deferred_scroll_sync
                .map(|sync| scroll_sync_y(&out.galley, tab.doc.buffer(), proj.as_ref(), min_height, sync));
            (tab.caret_pos().line, deferred_scroll_y, marks_out, fold_resync_needed)
        })
        .inner
    });
    ui.ctx().data_mut(|d| {
        let key = scroll_id_key(tab.uid);
        match d.get_temp::<Id>(key) {
            Some(prev) if prev == scroll.id => {}
            Some(prev) => {
                d.remove::<egui::scroll_area::State>(prev);
                d.insert_temp(key, scroll.id);
            }
            None => {
                d.insert_temp(key, scroll.id);
            }
        }
    });
    let (caret_line, deferred_scroll_y, marks_out, fold_resync_needed) = scroll.inner;
    // A tab that just outgrew the widget (see `Tab::touch`) switches editors; don't keep its old layout alive.
    tab.layout_cache = if tab.is_large() || fold_resync_needed { None } else { cache };
    tab.editor_scroll = scroll.state.clamped_offset();
    if let Some((clicked_line, _)) = marks_out.clicked_diff {
        let target = tab_diff_baseline(tab)
            .and_then(|base| crate::editor_decor::hunk_at_line(base, tab.doc.buffer(), clicked_line))
            .map(|h| h.start_line);
        match target {
            Some(hunk_start) if active_peek_line != Some(hunk_start) => {
                ui.ctx().data_mut(|d| d.insert_temp(peek_key, hunk_start));
                ui.ctx().request_repaint();
            }
            _ => {
                ui.ctx().data_mut(|d| {
                    d.remove_temp::<usize>(peek_key);
                });
            }
        }
    }
    if let Some(peek_line) = ui.ctx().data(|d| d.get_temp::<usize>(peek_key)) {
        let hunk = tab_diff_baseline(tab)
            .and_then(|base| crate::editor_decor::hunk_at_line(base, tab.doc.buffer(), peek_line));
        if let Some(hunk) = hunk {
            let fallback_anchor = egui::pos2(viewport.left() + 20.0 + gutter, viewport.top() + 8.0);
            let anchor =
                marks_out.active_anchor.or_else(|| marks_out.clicked_diff.map(|(_, p)| p)).unwrap_or(fallback_anchor);
            match crate::editor_decor::paint_diff_hunk_peek(ui.ctx(), tab.uid, anchor, viewport, &hunk, &pal) {
                crate::editor_decor::DiffPeekAction::Revert => {
                    let edit_start_line = tab.doc.buffer().line_of(hunk.doc_byte_range.start);
                    let edit_end_line = tab.doc.buffer().line_of(hunk.doc_byte_range.end);
                    let removed_nl = edit_end_line.saturating_sub(edit_start_line);
                    let inserted_nl = hunk.original_text.bytes().filter(|&b| b == b'\n').count();
                    let line_delta = inserted_nl as isize - removed_nl as isize;
                    let revert_pos = hunk.doc_byte_range.start;
                    if tab.replace_byte_range(hunk.doc_byte_range, &hunk.original_text) {
                        shift_folded_lines(&mut tab.folded_lines, edit_start_line, edit_end_line, line_delta);
                        tab.diff_cache = None;
                        tab.layout_cache = None;
                        tab.pending_select = Some(revert_pos..revert_pos);
                    }
                    ui.ctx().data_mut(|d| {
                        d.remove_temp::<usize>(peek_key);
                    });
                    ui.ctx().request_repaint();
                }
                crate::editor_decor::DiffPeekAction::Close => {
                    ui.ctx().data_mut(|d| {
                        d.remove_temp::<usize>(peek_key);
                    });
                    ui.ctx().request_repaint();
                }
                crate::editor_decor::DiffPeekAction::None => {}
            }
        } else {
            ui.ctx().data_mut(|d| {
                d.remove_temp::<usize>(peek_key);
            });
        }
    }
    if opts.sticky_scroll && tab.editor_scroll.y > 1.0 {
        let top_line = tab.doc.buffer().line_of(tab.visible.start);
        if let Some(target_line) =
            paint_sticky_scroll(ui, viewport, tab, gutter, char_w, opts.line_numbers, top_line, &pal)
        {
            let byte = tab.doc.buffer().line_start(target_line);
            tab.pending_select = Some(byte..byte);
            apply_pending_selection(ui, tab, id, proj.as_ref());
            if let Some(cached) = tab.layout_cache.as_ref() {
                tab.editor_scroll.y = scroll_sync_y(
                    cached.galley(),
                    tab.doc.buffer(),
                    proj.as_ref(),
                    min_height,
                    crate::tab::EditorScrollSync::Byte(byte),
                );
            }
        }
    }
    crate::editor_decor::paint_overview_ticks(
        ui,
        viewport,
        tab.doc.buffer().len_lines(),
        caret_line,
        opts.matches,
        tab.doc.buffer(),
        diag_info.as_ref().map(|(l, _, _)| *l),
        &pal,
    );
    if let Some(y) = deferred_scroll_y {
        if (y - tab.editor_scroll.y).abs() > 0.5 {
            tab.editor_scroll.y = y;
            ui.ctx().request_repaint();
        }
    }
    if text_changed && !fold_resync_needed {
        // The widget laid out the edited text this frame, so the cached galley already matches the new revision.
        let revision = tab.revision;
        if let Some(c) = tab.layout_cache.as_mut() {
            c.follow_revision(revision);
        }
    }
}

/// The right-click context menu on the editor canvas (shared by small and large views).
#[cfg(test)]
pub(crate) fn context_menu(ui: &mut Ui, tab: &Tab, actions: &mut crate::actions::Actions) {
    context_menu_with_root(ui, tab, None, actions);
}

pub(crate) fn context_menu_with_root(
    ui: &mut Ui,
    tab: &Tab,
    workspace_root: Option<&std::path::Path>,
    actions: &mut crate::actions::Actions,
) {
    use crate::{actions::Action, commands::Command, i18n::tr};
    let shortcut = |ctx: &egui::Context, cmd: Command| -> String {
        if let Some(s) = crate::keybindings::command_label(ctx, cmd) {
            return s;
        }
        if cfg!(target_os = "macos") {
            match cmd {
                Command::Cut => "⌘X",
                Command::Copy => "⌘C",
                Command::Paste => "⌘V",
                Command::SelectAll => "⌘A",
                _ => "",
            }
        } else {
            match cmd {
                Command::Cut => "Ctrl+X",
                Command::Copy => "Ctrl+C",
                Command::Paste => "Ctrl+V",
                Command::SelectAll => "Ctrl+A",
                _ => "",
            }
        }
        .to_owned()
    };
    let mut item = |ui: &mut Ui, label: &str, cmd: Command| {
        let sc = shortcut(ui.ctx(), cmd);
        let mut btn = egui::Button::new(label);
        if !sc.is_empty() {
            btn = btn.shortcut_text(sc);
        }
        if ui.add(btn).clicked() {
            actions.push(Action::Run(cmd));
            ui.close();
        }
    };
    item(ui, &tr("editor.menu.cut", "Cut"), Command::Cut);
    item(ui, &tr("editor.menu.copy", "Copy"), Command::Copy);
    item(ui, &tr("editor.menu.paste", "Paste"), Command::Paste);
    item(ui, &tr("editor.menu.select_all", "Select All"), Command::SelectAll);
    ui.separator();
    item(ui, &tr("editor.menu.format_doc", "Format Document"), Command::FormatDoc);
    item(ui, &tr("editor.menu.toggle_comment", "Toggle Line Comment"), Command::ToggleComment);
    ui.separator();
    item(ui, &tr("editor.menu.goto_bracket", "Go to Matching Bracket"), Command::GotoBracket);
    item(ui, &tr("editor.menu.goto_position", "Go to Position…"), Command::GotoLine);
    if let Some(path) = tab.path() {
        ui.separator();
        if ui.button(tr("editor.menu.reveal_in_explorer", "Reveal in Explorer")).clicked() {
            actions.push(Action::RevealInExplorer(path.to_owned()));
            ui.close();
        }
        if ui.button(tr("editor.menu.copy_path", "Copy Path")).clicked() {
            ui.ctx().copy_text(path.display().to_string());
            ui.close();
        }
        if ui.button("Copy Relative Path").clicked() {
            let rel = workspace_root
                .and_then(|r| path.strip_prefix(r).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| {
                    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
                });
            ui.ctx().copy_text(rel);
            ui.close();
        }
    }
    ui.separator();
    #[cfg(all(not(target_os = "android"), feature = "agent"))]
    if !crate::panels::activity::safe_mode() && !app_io::Settings::is_builtin_locked_disabled("drin.agent") {
        ui.menu_button("Gemini Agent", |ui| {
            for (label, cmd) in [
                ("Inline Edit…", Command::AgentInlineEdit),
                ("Summarize Document", Command::AgentSummarize),
                ("Rewrite Selection", Command::AgentRewriteSelection),
                ("Explain Selection", Command::AgentExplainSelection),
            ] {
                let sc = shortcut(ui.ctx(), cmd);
                let mut btn = egui::Button::new(label);
                if !sc.is_empty() {
                    btn = btn.shortcut_text(sc);
                }
                if ui.add(btn).clicked() {
                    actions.push(Action::Run(cmd));
                    ui.close();
                }
            }
        });
        ui.separator();
    }
    let pal_sc = shortcut(ui.ctx(), Command::Palette);
    let mut pal_btn = egui::Button::new("Command Palette…");
    if !pal_sc.is_empty() {
        pal_btn = pal_btn.shortcut_text(pal_sc);
    }
    if ui.add(pal_btn).clicked() {
        actions.push(Action::Run(Command::Palette));
        ui.close();
    }
    #[cfg(feature = "plugins")]
    {
        let ext_items = crate::ext::context_menu(extensions::manifest::ContextMenuSlot::Editor);
        if !ext_items.is_empty() {
            ui.separator();
            for (handle, title, ext_name) in ext_items {
                if ui.button(&title).on_hover_text(ext_name).clicked() {
                    actions.push(Action::Run(Command::Extension(handle)));
                    ui.close();
                }
            }
        }
    }
}

/// Events after which the text widget may have changed the text (so a cached layout must not be trusted).
pub(crate) fn can_edit_text(event: &egui::Event) -> bool {
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Escape, Home, PageDown, PageUp};
    match event {
        egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_) => true,
        // Moving the caret never changes the text, so the laid-out (and highlighted) text stays valid.
        egui::Event::Key { key, pressed: true, .. } => {
            !matches!(key, ArrowUp | ArrowDown | ArrowLeft | ArrowRight | Home | End | PageUp | PageDown | Escape)
        }
        _ => false,
    }
}

pub(crate) fn input_text(event: &egui::Event) -> Option<&str> {
    match event {
        egui::Event::Text(text)
        | egui::Event::Paste(text)
        | egui::Event::Ime(egui::ImeEvent::Commit(text))
        | egui::Event::MiddleClickPaste { text, .. } => Some(text),
        _ => None,
    }
}

fn tab_diff_baseline(tab: &Tab) -> Option<&Buffer> {
    if let Some((_, head)) = &tab.git_head {
        Some(head)
    } else if tab.is_dirty() {
        tab.saved_snapshot.as_ref()
    } else {
        None
    }
}

fn str_byte_to_char(text: &str, byte: usize) -> usize {
    let mut b = byte.min(text.len());
    while b > 0 && !text.is_char_boundary(b) {
        b -= 1;
    }
    text.get(..b).map_or(0, |s| s.chars().count())
}

fn str_char_to_byte(text: &str, ch: usize) -> usize {
    text.char_indices().nth(ch).map_or(text.len(), |(b, _)| b)
}

fn doc_byte_to_vis_char(buffer: &Buffer, proj: Option<&FoldProjection>, doc_byte: usize) -> usize {
    if let Some(p) = proj {
        str_byte_to_char(&p.visible_text, p.doc_byte_to_vis(doc_byte))
    } else {
        buffer.byte_to_char(doc_byte)
    }
}

fn doc_range_to_vis_chars(buffer: &Buffer, proj: Option<&FoldProjection>, range: &Range<usize>) -> (usize, usize) {
    (doc_byte_to_vis_char(buffer, proj, range.start), doc_byte_to_vis_char(buffer, proj, range.end))
}

fn sync_widget_cursor(ctx: &egui::Context, tab: &Tab, id: Id, proj: Option<&FoldProjection>) {
    let (start, end) = doc_range_to_vis_chars(tab.doc.buffer(), proj, &tab.caret);
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(start), CCursor::new(end))));
    TextEdit::store_state(ctx, id, state);
}

fn shift_folded_lines(
    folded_lines: &mut std::collections::BTreeSet<usize>,
    edit_start_line: usize,
    edit_end_line: usize,
    line_delta: isize,
) {
    if folded_lines.is_empty() || (line_delta == 0 && edit_start_line == edit_end_line) {
        return;
    }
    let prev = std::mem::take(folded_lines);
    for line in prev {
        if line <= edit_start_line {
            folded_lines.insert(line);
        } else if line > edit_end_line {
            if let Some(shifted) = line.checked_add_signed(line_delta) {
                folded_lines.insert(shifted);
            }
        }
    }
}

fn resolve_fold_projection(
    tab: &mut Tab,
    ranges: &[crate::editor_decor::FoldRange],
    prev_folded: Option<&std::collections::BTreeSet<usize>>,
    has_widget_state: bool,
) -> Option<FoldProjection> {
    loop {
        let proj = FoldProjection::build(&tab.buffer, ranges, &tab.folded_lines)?;
        let mut unfolded = false;
        if let Some(pending) = tab.pending_select.clone() {
            for b in [pending.start, pending.end] {
                if let Some(start_line) = proj.is_doc_byte_hidden(b) {
                    if tab.folded_lines.remove(&start_line) {
                        unfolded = true;
                    }
                }
            }
            if unfolded {
                continue;
            }
        }
        let mut snapped_header: Option<usize> = None;
        for b in [tab.caret.start, tab.caret.end] {
            if let Some(start_line) = proj.is_doc_byte_hidden(b) {
                let newly_folded = has_widget_state && prev_folded.is_none_or(|prev| !prev.contains(&start_line));
                if newly_folded && tab.pending_select.is_none() {
                    snapped_header = Some(snapped_header.map_or(start_line, |s| s.min(start_line)));
                } else if tab.folded_lines.remove(&start_line) {
                    unfolded = true;
                }
            }
        }
        if unfolded {
            continue;
        }
        if let Some(header_line) = snapped_header {
            let buf = tab.doc.buffer();
            let header_end = buf.line_start(header_line) + buf.line_len(header_line);
            tab.caret = header_end..header_end;
        }
        return Some(proj);
    }
}

fn char_range_to_bytes(buffer: &Buffer, range: &CCursorRange) -> Range<usize> {
    let a = buffer.char_to_byte(range.primary.index.into());
    let b = buffer.char_to_byte(range.secondary.index.into());
    a.min(b)..a.max(b)
}

/// Tells the tab which bytes are on screen (found through the galley, O(log n)), so match highlights and counts
/// only ever work on what is visible.
fn report_visible_range(
    ui: &Ui,
    tab: &mut Tab,
    galley: &egui::Galley,
    galley_pos: egui::Pos2,
    proj: Option<&FoldProjection>,
    repaint_on_change: bool,
) {
    let clip = ui.clip_rect();
    let char_at = |pos: egui::Pos2| -> usize { galley.cursor_from_pos(pos - galley_pos).index.into() };
    let buffer = tab.doc.buffer();
    let (top, bottom) = (char_at(clip.min), char_at(clip.max));
    let range = if let Some(p) = proj {
        let top_vis = str_char_to_byte(&p.visible_text, top);
        let bot_vis = str_char_to_byte(&p.visible_text, bottom + 1);
        let start = p.vis_byte_to_doc(top_vis);
        let end = if bot_vis > top_vis { p.vis_end_to_doc(bot_vis) } else { p.vis_byte_to_doc(bot_vis) };
        start.min(end)..start.max(end)
    } else {
        buffer.char_to_byte(top)..buffer.char_to_byte(bottom + 1)
    };
    if tab.set_visible(range) && repaint_on_change {
        ui.ctx().request_repaint();
    }
}

/// Moves the widget's cursor to the range the tab asked for (find result, undo caret, error jump).
fn apply_pending_selection(ui: &Ui, tab: &mut Tab, id: Id, proj: Option<&FoldProjection>) {
    let Some(range) = tab.take_pending_selection() else { return };
    let (start, end) = doc_range_to_vis_chars(tab.doc.buffer(), proj, &range);
    let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(start), CCursor::new(end))));
    TextEdit::store_state(ui.ctx(), id, state);
    tab.caret = range;
    tab.request_scroll();
    ui.ctx().memory_mut(|m| m.request_focus(id));
}

fn gutter_width(ui: &Ui, lines: usize, enabled: bool) -> f32 {
    if !enabled {
        return 0.0;
    }
    let digits = lines.to_string().len().max(3);
    let char_w = ui.fonts_mut(|f| f.glyph_width(&TextStyle::Monospace.resolve(ui.style()), '0'));
    char_w * digits as f32 + 16.0
}

#[allow(clippy::too_many_arguments)]
fn paint_gutter(
    ui: &Ui,
    galley: &egui::Galley,
    galley_pos: egui::Pos2,
    left: f32,
    width: f32,
    caret_line: usize,
    proj: Option<&FoldProjection>,
    pal: &crate::theme::Palette,
) {
    let font = TextStyle::Monospace.resolve(ui.style());
    let clip = ui.clip_rect();
    let mut vis_line = 0usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let y = galley_pos.y + row.pos.y;
        if starts_line && y + row.height() >= clip.top() && y <= clip.bottom() {
            let line = proj.map_or(vis_line, |p| p.doc_line(vis_line)) + 1;
            ui.painter().text(
                egui::pos2(left + width - 8.0, y),
                egui::Align2::RIGHT_TOP,
                line.to_string(),
                font.clone(),
                if line == caret_line { pal.accent_text } else { pal.faint },
            );
        }
        if starts_line && y > clip.bottom() {
            break;
        }
        starts_line = row.ends_with_newline;
        vis_line += usize::from(starts_line);
    }
}

/// Maps a galley-local Y coordinate (`pointer.y - galley_pos.y`) to a 0-based document line index.
fn line_at_galley_y(galley: &egui::Galley, local_y: f32) -> usize {
    let mut line = 0usize;
    let mut last_line = 0usize;
    for row in &galley.rows {
        last_line = line;
        if local_y < row.max_y() {
            return line;
        }
        line += usize::from(row.ends_with_newline);
    }
    last_line
}

/// Returns the byte range covering full document lines `[min(anchor, target)..=max(anchor, target)]`,
/// including the trailing `\n` of the last selected line when not at EOF.
fn line_selection_range(buffer: &Buffer, anchor_line: usize, target_line: usize) -> Range<usize> {
    let max_line = buffer.len_lines().saturating_sub(1);
    let a = anchor_line.min(max_line);
    let b = target_line.min(max_line);
    buffer.line_start(a.min(b))..buffer.line_start(a.max(b).saturating_add(1))
}

/// Handles VS Code-style click and drag line selection over the line-number gutter.
#[allow(clippy::too_many_arguments)]
fn handle_gutter_selection(
    ui: &Ui,
    tab: &mut Tab,
    editor_id: Id,
    galley: &egui::Galley,
    galley_pos: egui::Pos2,
    gutter_rect: Rect,
    proj: Option<&FoldProjection>,
) {
    if !gutter_rect.is_positive() {
        return;
    }
    let doc_line_at = |local_y: f32| {
        let vis = line_at_galley_y(galley, local_y);
        proj.map_or(vis, |p| p.doc_line(vis))
    };
    let gutter_id = ui.scope_id().with(("editor-gutter", tab.uid));
    let resp = ui.interact(gutter_rect, gutter_id, egui::Sense::click_and_drag());
    let anchor_key = gutter_drag_anchor_key(tab.uid);
    let (primary_pressed, primary_down, primary_released, shift) = ui.input(|i| {
        (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released(), i.modifiers.shift)
    });
    let clicked = resp.clicked_by(egui::PointerButton::Primary);
    let press_on_gutter = resp.is_pointer_button_down_on() && primary_pressed;
    let dragging_gutter =
        (resp.is_pointer_button_down_on() || resp.dragged_by(egui::PointerButton::Primary)) && primary_down;

    if press_on_gutter {
        if let Some(pos) = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
            let line = doc_line_at(pos.y - galley_pos.y);
            let anchor = if shift { tab.doc.buffer().line_of(tab.caret.start) } else { line };
            ui.ctx().data_mut(|d| d.insert_temp(anchor_key, anchor));
            let sel = line_selection_range(tab.doc.buffer(), anchor, line);
            tab.pending_select = Some(sel);
            apply_pending_selection(ui, tab, editor_id, proj);
            let _ = tab.take_scroll_request();
            ui.ctx().request_repaint();
        }
    } else if dragging_gutter {
        if let Some(pos) = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
            let drag_line = doc_line_at(pos.y - galley_pos.y);
            let anchor = match ui.ctx().data(|d| d.get_temp::<usize>(anchor_key)) {
                Some(a) => a,
                None => {
                    ui.ctx().data_mut(|d| d.insert_temp(anchor_key, drag_line));
                    drag_line
                }
            };
            let sel = line_selection_range(tab.doc.buffer(), anchor, drag_line);
            if sel != tab.caret {
                tab.pending_select = Some(sel);
                apply_pending_selection(ui, tab, editor_id, proj);
                let _ = tab.take_scroll_request();
                let clip = ui.clip_rect();
                if pos.y < clip.top() + 8.0 || pos.y > clip.bottom() - 8.0 {
                    scroll_to_caret(
                        ui,
                        galley,
                        galley_pos,
                        tab.doc.buffer(),
                        proj,
                        tab.doc.buffer().line_start(drag_line),
                    );
                }
                ui.ctx().request_repaint();
            }
        }
    } else if clicked {
        let prev_anchor = ui.ctx().data_mut(|d| d.remove_temp::<usize>(anchor_key));
        if let Some(pos) = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
            let line = doc_line_at(pos.y - galley_pos.y);
            let anchor =
                prev_anchor.unwrap_or_else(|| if shift { tab.doc.buffer().line_of(tab.caret.start) } else { line });
            let sel = line_selection_range(tab.doc.buffer(), anchor, line);
            if sel != tab.caret || !ui.memory(|m| m.has_focus(editor_id)) {
                tab.pending_select = Some(sel);
                apply_pending_selection(ui, tab, editor_id, proj);
                let _ = tab.take_scroll_request();
                ui.ctx().request_repaint();
            }
        }
    } else if !primary_down && (resp.drag_stopped() || primary_released) {
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(anchor_key));
    }
}

fn for_each_match_rect(
    galley: &egui::Galley,
    pos: egui::Pos2,
    clip: Rect,
    start_char: usize,
    end_char: usize,
    emit: impl FnMut(Rect),
) {
    crate::editor_decor::for_each_galley_span_rect(galley, pos, clip, start_char, end_char, emit);
}

/// Paints a flat sticky header bar of enclosing scope headers when the editor is scrolled past line 0.
/// Returns the clicked 0-based line index when the user clicks a sticky line.
#[allow(clippy::too_many_arguments)]
fn paint_sticky_scroll(
    ui: &mut Ui,
    viewport: Rect,
    tab: &Tab,
    gutter: f32,
    char_w: f32,
    line_numbers: bool,
    top_line: usize,
    pal: &crate::theme::Palette,
) -> Option<usize> {
    if top_line == 0 {
        return None;
    }
    let sticky = crate::editor_decor::sticky_scope_lines(&tab.buffer, top_line, 3);
    if sticky.is_empty() {
        return None;
    }
    let font = TextStyle::Monospace.resolve(ui.style());
    let row_h = (ui.text_style_height(&TextStyle::Monospace) + 3.0).max(18.0);
    let bar_h = sticky.len() as f32 * row_h;
    if viewport.height() < bar_h + 60.0 || viewport.width() < 80.0 {
        return None;
    }
    let bar_rect = Rect::from_min_max(viewport.min, egui::pos2(viewport.right() - 8.0, viewport.top() + bar_h));
    let painter = ui.painter().with_clip_rect(bar_rect);
    painter.rect_filled(bar_rect, 0.0, pal.raised());
    let text_x = bar_rect.left() + 20.0 + gutter;
    let max_text_w = (bar_rect.right() - text_x - 8.0).max(0.0);
    let max_chars = if char_w > 0.5 { (max_text_w / char_w).floor() as usize } else { 80 };
    let mut clicked_line = None;
    for (i, (line_idx, preview)) in sticky.iter().enumerate() {
        let y_top = bar_rect.top() + i as f32 * row_h;
        let row_rect =
            Rect::from_min_max(egui::pos2(bar_rect.left(), y_top), egui::pos2(bar_rect.right(), y_top + row_h));
        let resp = ui.interact(row_rect, ui.scope_id().with(("sticky-line", tab.uid, i)), egui::Sense::click());
        let hovered = resp.hovered();
        if hovered {
            painter.rect_filled(row_rect, 0.0, pal.row);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            clicked_line = Some(*line_idx);
        }
        let text_y = y_top + 1.5;
        if line_numbers {
            painter.text(
                egui::pos2(bar_rect.left() + 20.0 + gutter - 8.0, text_y),
                egui::Align2::RIGHT_TOP,
                (line_idx + 1).to_string(),
                font.clone(),
                pal.faint,
            );
        }
        if max_chars > 0 {
            let display = if preview.chars().count() > max_chars {
                let take = max_chars.saturating_sub(1);
                let truncated: String = preview.chars().take(take).collect();
                format!("{truncated}…")
            } else {
                preview.clone()
            };
            painter.text(
                egui::pos2(text_x, text_y),
                egui::Align2::LEFT_TOP,
                display,
                font.clone(),
                if hovered { pal.fg } else { pal.dim },
            );
        }
    }
    ui.painter().line_segment([bar_rect.left_bottom(), bar_rect.right_bottom()], egui::Stroke::new(1.0, pal.line));
    clicked_line
}

#[allow(clippy::too_many_arguments)]
fn paint_match_highlights(
    ui: &Ui,
    galley: &egui::Galley,
    pos: egui::Pos2,
    buffer: &Buffer,
    proj: Option<&FoldProjection>,
    matches: &[Range<usize>],
    caret: &Range<usize>,
) {
    let clip = ui.clip_rect();
    let dark = ui.visuals().dark_mode;
    let p = crate::theme::palette(ui);
    let fill = crate::theme::find_fill(dark);
    let cur_fill = crate::theme::find_current_fill(dark);
    for m in matches.iter().take(MAX_HIGHLIGHTED_MATCHES) {
        let (start, end) = if let Some(proj) = proj {
            if proj.is_doc_byte_hidden(m.start).is_some()
                && m.end.checked_sub(1).is_some_and(|last| proj.is_doc_byte_hidden(last).is_some())
            {
                continue;
            }
            let s = str_byte_to_char(&proj.visible_text, proj.doc_byte_to_vis(m.start));
            let e = str_byte_to_char(&proj.visible_text, proj.doc_byte_to_vis(m.end));
            if s >= e {
                continue;
            }
            (s, e)
        } else {
            (buffer.byte_to_char(m.start), buffer.byte_to_char(m.end))
        };
        let is_cur = caret.start >= m.start && caret.end <= m.end && !caret.is_empty();
        for_each_match_rect(galley, pos, clip, start, end, |rect| {
            ui.painter().rect_filled(rect, 2.0, if is_cur { cur_fill } else { fill });
            if is_cur {
                ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(1.0, p.warn()), egui::StrokeKind::Inside);
            }
        });
    }
}

fn scroll_to_caret(
    ui: &Ui,
    galley: &egui::Galley,
    pos: egui::Pos2,
    buffer: &Buffer,
    proj: Option<&FoldProjection>,
    caret_byte: usize,
) {
    let ch = doc_byte_to_vis_char(buffer, proj, caret_byte);
    let rect = galley.pos_from_cursor(CCursor::new(ch)).translate(pos.to_vec2());
    ui.scroll_to_rect(rect.expand2(Vec2::new(40.0, 40.0)), None);
}

fn scroll_sync_y(
    galley: &egui::Galley,
    buffer: &Buffer,
    proj: Option<&FoldProjection>,
    view_height: f32,
    sync: crate::tab::EditorScrollSync,
) -> f32 {
    let max_y = (galley.size().y - view_height).max(0.0);
    let y = match sync {
        crate::tab::EditorScrollSync::Byte(byte) => {
            let ch = doc_byte_to_vis_char(buffer, proj, byte.min(buffer.len()));
            galley.pos_from_cursor(CCursor::new(ch)).min.y
        }
        crate::tab::EditorScrollSync::Ratio(ratio) => ratio.clamp(0.0, 1.0) * max_y,
    };
    y.clamp(0.0, max_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_galley(text: &str, wrap_width: f32) -> std::sync::Arc<egui::Galley> {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        ctx.fonts_mut(|f| {
            let mut job = egui::text::LayoutJob::simple(
                text.to_owned(),
                egui::FontId::monospace(14.0),
                egui::Color32::WHITE,
                wrap_width,
            );
            job.wrap.max_width = wrap_width;
            f.layout_job(job)
        })
    }

    #[test]
    fn match_highlights_cover_wrapped_and_multiline_rows() {
        let _serial = perfkit::serial();
        let clip = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 400.0));
        let origin = egui::pos2(10.0, 10.0);

        // Soft-wrapped match spanning at least two visual rows.
        let long = "alpha beta gamma delta epsilon zeta";
        let wrapped = test_galley(long, 90.0);
        assert!(wrapped.rows.len() >= 2, "expected soft wrap into multiple rows");
        let mut rects = Vec::new();
        for_each_match_rect(&wrapped, origin, clip, 6, long.chars().count(), |r| rects.push(r));
        assert!(rects.len() >= 2, "wrapped match must paint every covered row, got {rects:?}");
        assert!(rects.windows(2).all(|w| w[1].min.y > w[0].min.y && w[0].width() > 0.0 && w[1].width() > 0.0));

        // Multiline match spanning `\n`, including an empty middle line.
        let multi = "first\n\nthird";
        let galley = test_galley(multi, f32::INFINITY);
        let mut multi_rects = Vec::new();
        for_each_match_rect(&galley, origin, clip, 2, 10, |r| multi_rects.push(r));
        assert_eq!(multi_rects.len(), 3, "multiline match must paint all 3 covered rows");
        assert!(multi_rects.iter().all(|r| r.width() >= 2.0));

        // Match ending right after `\n` must not paint a stray sliver on the next line.
        let mut trailing_nl = Vec::new();
        for_each_match_rect(&galley, origin, clip, 0, 6, |r| trailing_nl.push(r));
        assert_eq!(trailing_nl.len(), 1, "match ending at newline should only paint its own row");
    }

    #[test]
    fn word_wrap_keeps_text_left_aligned_like_unwrapped() {
        let _serial = perfkit::serial();
        let sample = "Copyright 2010-2012 Google Corporation — left-aligned even with word wrap.";
        let render_x = |word_wrap| {
            let mut tab = Tab::untitled(1);
            tab.format = formats::registry::by_id("plain").unwrap();
            tab.replace_text(sample);
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let opts = EditorOptions {
                tab_width: 4,
                indentation: Default::default(),
                spell_check: false,
                word_wrap,
                line_numbers: true,
                smart_typing: false,
                show_whitespace: false,
                sticky_scroll: true,
                markdown_live_preview: false,
                workspace_root: None,
                rulers: &[],
                matches: &[],
                repaint_on_visible_change: false,
            };
            let mut x = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1400.0, 400.0))),
                    focused: true,
                    ..Default::default()
                },
                |ui| show(ui, &mut tab, &opts, &mut crate::actions::Actions::new()),
            );
            fn find_x(shape: &egui::epaint::Shape, needle: &str) -> Option<f32> {
                match shape {
                    egui::epaint::Shape::Text(t) if t.galley.text().contains(needle) => Some(t.pos.x),
                    egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| find_x(s, needle)),
                    _ => None,
                }
            }
            for s in &out.shapes {
                if let Some(found) = find_x(&s.shape, "Copyright") {
                    x = Some(found);
                    break;
                }
            }
            out.textures_delta.clear();
            x.expect("sample text rendered")
        };
        let unwrapped_x = render_x(false);
        let wrapped_x = render_x(true);
        assert!(wrapped_x < 120.0, "wrapped text should stay left-aligned, got x={wrapped_x}");
        assert!((wrapped_x - unwrapped_x).abs() < 1.0, "wrapped={wrapped_x}, unwrapped={unwrapped_x}");
    }

    #[test]
    fn context_menu_lists_expected_items_for_untitled_and_saved_tabs() {
        let _serial = perfkit::serial();
        crate::i18n::set_active(None);
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);

        let untitled = Tab::untitled(1);
        let mut actions = crate::actions::Actions::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| context_menu(ui, &untitled, &mut actions));
        out.textures_delta.clear();
        let mut labels = Vec::new();
        out.shapes.iter().for_each(|s| collect(&s.shape, &mut labels));
        for expected in [
            "Cut",
            "Copy",
            "Paste",
            "Select All",
            "Format Document",
            "Toggle Line Comment",
            "Go to Matching Bracket",
            "Go to Position…",
        ] {
            assert!(labels.iter().any(|t| t == expected), "missing {expected} in {labels:?}");
        }
        assert!(!labels.iter().any(|t| t == "Reveal in Explorer"));
        assert!(!labels.iter().any(|t| t == "Copy Path"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.rs");
        std::fs::write(&path, "fn main() {}\n").unwrap();
        let saved = Tab::open(&path, 2).unwrap();
        let mut out2 = ctx.run_ui(egui::RawInput::default(), |ui| context_menu(ui, &saved, &mut actions));
        out2.textures_delta.clear();
        let mut saved_labels = Vec::new();
        out2.shapes.iter().for_each(|s| collect(&s.shape, &mut saved_labels));
        assert!(saved_labels.iter().any(|t| t == "Reveal in Explorer"));
        assert!(saved_labels.iter().any(|t| t == "Copy Path"));
        assert!(actions.is_empty());
    }

    #[test]
    fn gutter_line_mapping_and_selection_range_handle_wraps_eof_and_utf8() {
        let _serial = perfkit::serial();

        let wrapped_text = "alpha beta gamma delta epsilon zeta\nsecond\nthird";
        let wrapped = test_galley(wrapped_text, 90.0);
        assert!(wrapped.rows.len() >= 4, "expected line 0 to wrap across multiple rows");
        assert_eq!(line_at_galley_y(&wrapped, -20.0), 0);
        assert_eq!(line_at_galley_y(&wrapped, wrapped.rows[0].min_y() + 1.0), 0);
        assert_eq!(line_at_galley_y(&wrapped, wrapped.rows[1].min_y() + 1.0), 0);
        let last_row = wrapped.rows.last().unwrap();
        assert_eq!(line_at_galley_y(&wrapped, last_row.min_y() + 1.0), 2);
        assert_eq!(line_at_galley_y(&wrapped, last_row.max_y() + 500.0), 2);

        let buf = Buffer::from_text("café\n🎨 art\nfin");
        assert_eq!(line_selection_range(&buf, 0, 0), 0..6);
        assert_eq!(buf.slice_string(line_selection_range(&buf, 0, 0)), "café\n");
        assert_eq!(buf.slice_string(line_selection_range(&buf, 0, 1)), "café\n🎨 art\n");
        assert_eq!(buf.slice_string(line_selection_range(&buf, 2, 1)), "🎨 art\nfin");
        assert_eq!(buf.slice_string(line_selection_range(&buf, 2, 2)), "fin");
        assert_eq!(buf.slice_string(line_selection_range(&buf, 99, 99)), "fin");

        let trailing_nl = Buffer::from_text("one\ntwo\n");
        assert_eq!(line_selection_range(&trailing_nl, 2, 2), 8..8);
    }

    #[test]
    fn gutter_click_and_drag_sweeps_multiline_selection() {
        let _serial = perfkit::serial();
        let text = "first line\nsecond line\nthird line\nfourth";
        let mut tab = Tab::untitled(42);
        tab.format = formats::registry::by_id("plain").unwrap();
        tab.replace_text(text);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let opts = EditorOptions {
            tab_width: 4,
            indentation: Default::default(),
            spell_check: false,
            word_wrap: false,
            line_numbers: true,
            smart_typing: false,
            show_whitespace: false,
            sticky_scroll: true,
            markdown_live_preview: false,
            workspace_root: None,
            rulers: &[],
            matches: &[],
            repaint_on_visible_change: false,
        };
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 400.0));
        let mut time = 0.0;
        let mut run = |tab: &mut Tab, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| show(ui, tab, &opts, &mut crate::actions::Actions::new()),
            );
            out.textures_delta.clear();
            out.shapes
        };

        fn find_text_pos(shape: &egui::epaint::Shape, exact: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == exact => Some(t.pos),
                egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| find_text_pos(s, exact)),
                _ => None,
            }
        }

        let _ = run(&mut tab, vec![]);
        let shapes = run(&mut tab, vec![]);
        let gutter_pos = shapes.iter().find_map(|s| find_text_pos(&s.shape, "1")).expect("line 1 number drawn");
        let row_h = tab.layout_cache.as_ref().expect("galley cached").galley().rows[0].height();
        let line_pt = |idx: usize| egui::pos2(gutter_pos.x + 1.0, gutter_pos.y + row_h * (idx as f32 + 0.5));

        // Click line 1 -> selects "second line\n".
        let p1 = line_pt(1);
        run(&mut tab, vec![egui::Event::PointerMoved(p1)]);
        run(
            &mut tab,
            vec![egui::Event::PointerButton {
                pos: p1,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(&text[tab.caret.clone()], "second line\n");

        // Drag down to line 2 -> selects "second line\nthird line\n".
        let p2 = line_pt(2);
        run(&mut tab, vec![egui::Event::PointerMoved(p2)]);
        assert_eq!(&text[tab.caret.clone()], "second line\nthird line\n");

        // Drag upward past anchor to line 0 -> selects "first line\nsecond line\n".
        let p0 = line_pt(0);
        run(&mut tab, vec![egui::Event::PointerMoved(p0)]);
        assert_eq!(&text[tab.caret.clone()], "first line\nsecond line\n");

        // Release keeps the swept selection and clears the drag anchor.
        run(
            &mut tab,
            vec![egui::Event::PointerButton {
                pos: p0,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(&text[tab.caret.clone()], "first line\nsecond line\n");
        assert_eq!(ctx.data(|d| d.get_temp::<usize>(gutter_drag_anchor_key(tab.uid))), None);
    }

    #[test]
    fn fold_projection_collapses_visual_lines_preserves_hidden_on_edit_and_auto_unfolds() {
        let _serial = perfkit::serial();
        let original = "fn demo() {\n    let secret = 1;\n    let keep = 2;\n}\nfn after() {}\n";
        let mut tab = Tab::untitled(77);
        tab.format = formats::registry::by_id("plain").unwrap();
        tab.replace_text(original);
        tab.toggle_fold(0);
        tab.caret = 0..0;

        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let opts = EditorOptions {
            tab_width: 4,
            indentation: Default::default(),
            spell_check: false,
            word_wrap: false,
            line_numbers: true,
            smart_typing: false,
            show_whitespace: false,
            sticky_scroll: true,
            markdown_live_preview: false,
            workspace_root: None,
            rulers: &[],
            matches: &[],
            repaint_on_visible_change: false,
        };
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 400.0));
        let mut time = 0.0;
        let mut run = |tab: &mut Tab, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| show(ui, tab, &opts, &mut crate::actions::Actions::new()),
            );
            out.textures_delta.clear();
            out.shapes
        };

        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
                _ => {}
            }
        }

        // Render collapsed view: hidden lines do not appear in the galley, gutter jumps 1 -> 5, badge shows +3 lines.
        let shapes = run(&mut tab, vec![]);
        let galley_text = tab.layout_cache.as_ref().expect("galley cached").galley().text().to_owned();
        assert_eq!(galley_text, "fn demo() {\nfn after() {}\n");
        let mut texts = Vec::new();
        shapes.iter().for_each(|s| collect_texts(&s.shape, &mut texts));
        assert!(texts.iter().any(|t| t == "1"), "line 1 gutter missing: {texts:?}");
        assert!(texts.iter().any(|t| t == "5"), "line 5 gutter missing: {texts:?}");
        assert!(!texts.iter().any(|t| t == "2"), "folded line 2 must not appear in gutter: {texts:?}");
        assert!(texts.iter().any(|t| t == "... +3 lines"), "folded count pill missing: {texts:?}");

        // Focus editor at offset 0 and type "pub ": real document updates atomically and preserves hidden lines.
        tab.pending_select = Some(0..0);
        run(&mut tab, vec![egui::Event::Text("pub ".to_owned())]);
        assert_eq!(tab.text(), "pub fn demo() {\n    let secret = 1;\n    let keep = 2;\n}\nfn after() {}\n");
        assert!(tab.folded_lines.contains(&0));
        tab.undo();
        assert_eq!(tab.text(), original, "folded edit must undo as a single atomic step");

        // Navigating via `pending_select` into hidden line 1 automatically unfolds line 0.
        let hidden_byte = tab.doc.buffer().line_start(1) + 4;
        tab.pending_select = Some(hidden_byte..hidden_byte);
        let _ = run(&mut tab, vec![]);
        assert!(!tab.folded_lines.contains(&0), "jumping into hidden body must auto-unfold");
        assert_eq!(tab.layout_cache.as_ref().expect("galley").galley().text(), original);

        forget_widget_state(&ctx, tab.uid);
        assert_eq!(ctx.data(|d| d.get_temp::<std::collections::BTreeSet<usize>>(fold_state_key(tab.uid))), None);
    }
}
