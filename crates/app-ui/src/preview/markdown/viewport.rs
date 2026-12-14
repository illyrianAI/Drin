//! Measure Markdown blocks as they enter the viewport. The prefix offsets provide
//! a scrollbar before all blocks have been visited and keep the current block anchored.

use super::{
    draw_block, draw_list_item, edit, heading_scale, theme, Block, CodeJobCache, ListItem, PreviewOutcome, RootBlock,
    Span,
};
use egui::{pos2, vec2, Rect, ScrollArea, Sense, Stroke, TextStyle, Ui, UiBuilder};

const PAD_X: f32 = 12.0;

#[derive(PartialEq)]
struct Geometry {
    width: f32,
    body: f32,
    monospace: f32,
    spacing: f32,
    pixels: f32,
    fonts: u64,
}

struct Entry {
    block: usize,
    item: Option<usize>,
    ends_block: bool,
}

impl Entry {
    fn gap(&self, spacing: f32) -> f32 {
        spacing + if self.ends_block { 6.0 } else { 0.0 }
    }

    fn list_item<'a>(&self, block: &'a Block) -> Option<(&'a ListItem, Option<u64>)> {
        if let Block::List { start, items } = block {
            let index = self.item?;
            return Some((items.get(index)?, start.map(|n| n.saturating_add(index as u64))));
        }
        None
    }
}

#[derive(Clone, Copy, Default)]
pub(in crate::preview) struct MarkdownSync {
    pub split_mode: bool,
    pub active_entry: Option<usize>,
}

pub(in crate::preview) struct MarkdownShowResult {
    pub scroll_id: egui::Id,
    pub scroll_y: f32,
    pub max_y: f32,
    pub top_byte: Option<usize>,
    pub outcome: PreviewOutcome,
}

fn entry_range(blocks: &[RootBlock], entry: &Entry) -> std::ops::Range<usize> {
    let root_block = &blocks[entry.block];
    entry.list_item(&root_block.block).map_or_else(|| root_block.range.clone(), |(item, _)| item.range.clone())
}

#[derive(Default)]
pub(super) struct Layout {
    geometry: Option<Geometry>,
    entries: Vec<Entry>,
    heights: Vec<f32>,
    offsets: Vec<f32>,
}

impl Layout {
    pub(super) fn with_blocks(blocks: &[RootBlock]) -> Self {
        let mut layout = Self::default();
        layout.ensure_entries(blocks);
        layout
    }

    fn ensure_entries(&mut self, blocks: &[RootBlock]) {
        if !self.entries.is_empty() || blocks.is_empty() {
            return;
        }
        self.entries = blocks
            .iter()
            .enumerate()
            .flat_map(|(block, value)| {
                let items = match &value.block {
                    Block::List { items, .. } if !items.is_empty() => Some(items.len()),
                    _ => None,
                };
                (0..items.unwrap_or(1)).map(move |i| Entry {
                    block,
                    item: items.map(|_| i),
                    ends_block: i + 1 == items.unwrap_or(1),
                })
            })
            .collect();
    }

    pub(in crate::preview) fn is_measured(&self) -> bool {
        self.geometry.is_some()
    }

    pub(in crate::preview) fn entry_for_byte(&self, blocks: &[RootBlock], byte: usize) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let pos = self.entries.partition_point(|entry| entry_range(blocks, entry).start <= byte);
        Some(pos.saturating_sub(1))
    }

    pub(in crate::preview) fn entry_span_y(&self, entry_index: usize) -> Option<(f32, f32)> {
        if self.geometry.is_none() || entry_index + 1 >= self.offsets.len() {
            return None;
        }
        Some((self.offsets[entry_index], self.offsets[entry_index + 1]))
    }

    pub(in crate::preview) fn offset_for_byte(&self, blocks: &[RootBlock], byte: usize) -> Option<f32> {
        if self.geometry.is_none() || self.entries.is_empty() {
            return None;
        }
        let idx = self.entry_for_byte(blocks, byte)?;
        let y0 = *self.offsets.get(idx)?;
        let y1 = *self.offsets.get(idx + 1)?;
        let range = entry_range(blocks, &self.entries[idx]);
        let span = range.end.saturating_sub(range.start);
        let frac = if span == 0 || byte <= range.start {
            0.0
        } else if byte >= range.end {
            1.0
        } else {
            (byte - range.start) as f32 / span as f32
        };
        Some(y0 + frac * (y1 - y0).max(0.0))
    }

    pub(in crate::preview) fn top_byte_for_scroll(&self, blocks: &[RootBlock], scroll_y: f32) -> Option<usize> {
        if self.geometry.is_none() || self.entries.is_empty() {
            return None;
        }
        let idx = self.offsets.partition_point(|&y| y <= scroll_y).saturating_sub(1).min(self.entries.len() - 1);
        let y0 = self.offsets[idx];
        let y1 = self.offsets[idx + 1];
        let range = entry_range(blocks, &self.entries[idx]);
        let dy = (y1 - y0).max(0.0);
        if dy <= 0.5 || scroll_y <= y0 {
            return Some(range.start);
        }
        let frac = ((scroll_y - y0) / dy).clamp(0.0, 1.0);
        let byte = range.start + ((range.end.saturating_sub(range.start) as f32) * frac) as usize;
        Some(byte.clamp(range.start, range.end))
    }

    pub(super) fn total_height(&self) -> f32 {
        let Some(geo) = &self.geometry else {
            return 0.0;
        };
        (self.offsets.last().copied().unwrap_or(0.0) - geo.spacing - 6.0).max(0.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        area: ScrollArea,
        blocks: &[RootBlock],
        source: &str,
        active_edit: &mut Option<edit::BlockEdit>,
        code_cache: &mut CodeJobCache,
        source_current: bool,
        sync: MarkdownSync,
    ) -> MarkdownShowResult {
        self.ensure_entries(blocks);
        let palette = theme::palette(ui);
        let mut outcome = PreviewOutcome::default();
        let scroll = area.show_viewport(ui, |ui, viewport| {
            let content_width = (ui.available_width() - PAD_X * 2.0).max(60.0);
            let geometry = Geometry {
                width: content_width,
                body: ui.text_style_height(&TextStyle::Body),
                monospace: ui.text_style_height(&TextStyle::Monospace),
                spacing: ui.spacing().item_spacing.y,
                pixels: ui.pixels_per_point(),
                fonts: crate::i18n::font_generation(),
            };
            let spacing = geometry.spacing;
            if self.geometry.as_ref() != Some(&geometry) {
                self.heights = self
                    .entries
                    .iter()
                    .map(|entry| {
                        let block = &blocks[entry.block].block;
                        let height = entry.list_item(block).map_or_else(
                            || estimate(block, &geometry, geometry.width),
                            |(item, _)| estimate_item(item, &geometry, geometry.width),
                        );
                        height + entry.gap(spacing)
                    })
                    .collect();
                self.offsets.resize(self.entries.len() + 1, 0.0);
                self.update_offsets(0);
                self.geometry = Some(geometry);
            }

            let first = self.offsets.partition_point(|&y| y <= viewport.top()).saturating_sub(1);
            let origin = ui.max_rect().min + vec2(PAD_X, 0.0);
            let right = (ui.max_rect().right() - PAD_X).max(origin.x + 60.0);
            let mut next_y = self.offsets[first];
            let mut changed = None;
            let had_active_edit = active_edit.is_some();
            let mut active_edit_rendered = false;
            let mut opened_this_frame = false;
            for (index, entry) in self.entries.iter().enumerate().skip(first) {
                if next_y > viewport.bottom() {
                    break;
                }
                let top = origin + vec2(0.0, next_y);
                let mut block_ui = ui.new_child(
                    UiBuilder::new()
                        .scope_id(ui.scope_id().with(("markdown-block", index)))
                        .max_rect(Rect::from_min_max(top, pos2(right, top.y))),
                );
                let root_block = &blocks[entry.block];
                let block = &root_block.block;
                let entry_range =
                    entry.list_item(block).map_or_else(|| root_block.range.clone(), |(item, _)| item.range.clone());

                if source_current && active_edit.as_ref().is_some_and(|e| e.entry_index == index) {
                    active_edit_rendered = true;
                    let edit_action = active_edit
                        .as_mut()
                        .map_or(edit::EditAction::None, |e| edit::show_block_editor(&mut block_ui, e));
                    match edit_action {
                        edit::EditAction::Commit => {
                            if let Some(e) = active_edit.take() {
                                outcome.patch = Some((e.range, e.draft));
                            }
                        }
                        edit::EditAction::Cancel => {
                            *active_edit = None;
                        }
                        edit::EditAction::JumpToSource => {
                            if let Some(e) = active_edit.take() {
                                outcome.jump = Some(e.range);
                            }
                        }
                        edit::EditAction::None => {}
                    }
                } else {
                    let highlight_slot = (sync.split_mode && sync.active_entry == Some(index))
                        .then(|| block_ui.painter().add(egui::Shape::Noop));
                    let checkbox_rect = if let Some((item, number)) = entry.list_item(block) {
                        draw_list_item(
                            &mut block_ui,
                            item,
                            number,
                            &palette,
                            0,
                            source,
                            source_current,
                            code_cache,
                            &mut outcome,
                        )
                    } else {
                        draw_block(
                            &mut block_ui,
                            block,
                            &palette,
                            0,
                            index,
                            source,
                            source_current,
                            code_cache,
                            &mut outcome,
                        );
                        None
                    };
                    if let Some(slot) = highlight_slot {
                        let min_r = block_ui.min_rect();
                        if min_r.height() > 2.0 {
                            let band = Rect::from_min_max(
                                pos2(origin.x - 2.0, min_r.top() - 1.0),
                                pos2(right, min_r.bottom() + 1.0),
                            );
                            block_ui.painter().set(slot, egui::Shape::rect_filled(band, 3.0, palette.row));
                            let bar = Rect::from_min_max(
                                pos2(origin.x - 6.0, min_r.top() + 1.0),
                                pos2(origin.x - 4.0, min_r.bottom() - 1.0),
                            );
                            block_ui.painter().rect_filled(bar, 1.0, palette.accent);
                        }
                    }
                    if source_current && !entry_range.is_empty() && source.get(entry_range.clone()).is_some() {
                        let mut hit = block_ui.min_rect();
                        if let Some(cb) = checkbox_rect {
                            hit.min.x = cb.right().max(hit.min.x);
                        }
                        if hit.width() > 4.0 && hit.height() > 2.0 {
                            let resp = block_ui.interact(hit, block_ui.scope_id().with("md-blk"), Sense::click());
                            if resp.hovered() {
                                block_ui.painter().line_segment(
                                    [pos2(hit.left() - 4.0, hit.top()), pos2(hit.left() - 4.0, hit.bottom())],
                                    Stroke::new(2.0, palette.line_strong()),
                                );
                            }
                            let open_inline = |active_edit: &mut Option<edit::BlockEdit>,
                                               outcome: &mut PreviewOutcome,
                                               opened: &mut bool| {
                                let Some(slice) = source.get(entry_range.clone()) else { return };
                                let committed_prev = active_edit.take().is_some_and(|prev| {
                                    if source.get(prev.range.clone()) != Some(prev.draft.as_str()) {
                                        outcome.patch = Some((prev.range, prev.draft));
                                        true
                                    } else {
                                        false
                                    }
                                });
                                if !committed_prev {
                                    let body_len = slice.trim_end_matches(['\r', '\n']).len();
                                    let range = entry_range.start..entry_range.start + body_len;
                                    *active_edit = Some(edit::BlockEdit {
                                        entry_index: index,
                                        range,
                                        draft: slice[..body_len].to_owned(),
                                        focus_needed: true,
                                        toolbar_clicked: false,
                                    });
                                    *opened = true;
                                }
                                block_ui.ctx().request_repaint();
                            };
                            if resp.double_clicked() && sync.split_mode && outcome.patch.is_none() {
                                open_inline(active_edit, &mut outcome, &mut opened_this_frame);
                            } else if resp.clicked() && outcome.patch.is_none() {
                                let cmd = block_ui.input(|i| i.modifiers.command);
                                if cmd || sync.split_mode {
                                    if let Some(prev) = active_edit.take() {
                                        if source.get(prev.range.clone()) != Some(prev.draft.as_str()) {
                                            outcome.patch = Some((prev.range, prev.draft));
                                        }
                                    }
                                    outcome.jump = Some(if cmd {
                                        entry_range.clone()
                                    } else {
                                        entry_range.start..entry_range.start
                                    });
                                } else {
                                    open_inline(active_edit, &mut outcome, &mut opened_this_frame);
                                }
                            }
                        }
                    }
                }

                let height = block_ui.min_rect().height().max(0.0) + entry.gap(spacing);
                next_y += height;
                if (self.heights[index] - height).abs() > 0.5 {
                    self.heights[index] = height;
                    changed.get_or_insert(index);
                }
            }
            if had_active_edit
                && !opened_this_frame
                && !active_edit_rendered
                && source_current
                && outcome.patch.is_none()
            {
                if let Some(prev) = active_edit.take() {
                    if source.get(prev.range.clone()) != Some(prev.draft.as_str()) {
                        outcome.patch = Some((prev.range, prev.draft));
                    }
                }
            }
            if let Some(index) = changed {
                self.update_offsets(index);
                // A measured block can shrink above parts of the viewport drawn this frame.
                ui.request_repaint();
            }
            let total = (self.offsets[self.entries.len()] - spacing - 6.0).max(0.0);
            ui.set_min_height(total);
            if viewport.top() > (total - viewport.height()).max(0.0) + 1.0 {
                ui.request_repaint();
            }
        });
        let scroll_y = scroll.state.clamped_offset().y;
        let max_y = (scroll.content_size.y - scroll.inner_rect.height()).max(0.0);
        let top_byte = self.top_byte_for_scroll(blocks, scroll_y);
        MarkdownShowResult { scroll_id: scroll.id, scroll_y, max_y, top_byte, outcome }
    }

    fn update_offsets(&mut self, from: usize) {
        for index in from..self.heights.len() {
            self.offsets[index + 1] = self.offsets[index] + self.heights[index];
        }
    }
}

fn estimate(block: &Block, geometry: &Geometry, width: f32) -> f32 {
    let line = geometry.body.max(1.0);
    let text_height = |spans: &[Span], height: f32| {
        let columns = (width / (height * 0.55)).max(8.0) as usize;
        let mut rows = 0;
        let mut used = 0;
        for span in spans {
            for piece in span.text.split_inclusive('\n') {
                used += piece.trim_end_matches('\n').len();
                if piece.ends_with('\n') {
                    rows += used.div_ceil(columns).max(1);
                    used = 0;
                }
            }
        }
        (rows + used.div_ceil(columns).max(1)) as f32 * height
    };
    let gap = geometry.spacing + 6.0;
    let children =
        |blocks: &[Block], width| blocks.iter().map(|block| estimate(block, geometry, width) + gap).sum::<f32>();
    match block {
        Block::Paragraph(spans) => text_height(spans, line),
        Block::Heading { level, spans } => {
            let height = (line * heading_scale(*level)).max(line);
            text_height(spans, height) + if *level <= 2 { gap } else { 0.0 }
        }
        Block::Code { text, .. } => {
            let columns = ((width - 18.0) / (geometry.monospace * 0.65).max(1.0)).max(8.0) as usize;
            let rows: usize =
                text.trim_end_matches('\n').split('\n').map(|line| line.len().div_ceil(columns).max(1)).sum();
            geometry.monospace * rows as f32 + 18.0
        }
        Block::Quote(inner) => children(inner, width - 16.0) + 8.0,
        Block::List { items, .. } => {
            items.iter().map(|item| children(&item.blocks, width - 26.0).max(line) + geometry.spacing).sum()
        }
        Block::Table { rows, .. } => (rows.len() + 1) as f32 * (line + 4.0),
        Block::Rule => gap,
        Block::Notice => line,
    }
}

fn estimate_item(item: &ListItem, geometry: &Geometry, width: f32) -> f32 {
    item.blocks
        .iter()
        .map(|block| estimate(block, geometry, width - 26.0) + geometry.spacing + 6.0)
        .sum::<f32>()
        .max(geometry.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::markdown::{draw_blocks, ParsedMarkdown};
    use egui::{Context, RawInput, Shape};

    fn render(
        doc: &mut ParsedMarkdown,
        source: &str,
        ctx: &Context,
        offset: Option<f32>,
        eager: bool,
    ) -> (usize, bool) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(490.0, 420.0))),
            ..Default::default()
        };
        let mut frame = ctx.run_ui(input, |ui| {
            let area = ScrollArea::vertical().auto_shrink(false);
            let area = offset.map_or(area.clone(), |at| area.vertical_scroll_offset(at));
            if eager {
                let p = theme::palette(ui);
                let mut out_dummy = PreviewOutcome::default();
                let mut cache = CodeJobCache::default();
                let blocks: Vec<Block> = doc.blocks.iter().map(|r| r.block.clone()).collect();
                area.show(ui, |ui| draw_blocks(ui, &blocks, &p, 0, source, false, &mut cache, &mut out_dummy));
            } else {
                doc.show(ui, area, source);
            }
        });
        frame.textures_delta.clear();
        let tail = frame
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "End marker"));
        (frame.shapes.len(), tail)
    }

    #[test]
    fn viewport_keeps_the_end_reachable_without_laying_out_a_long_list() {
        let _serial = perfkit::serial();
        let mut input = String::from("# Start\n\n");
        for index in 0..2500 {
            use std::fmt::Write;
            writeln!(input, "- list item {index} with **formatting** and a longer sentence").unwrap();
        }
        input.push_str("\n## End marker\n");
        let mut doc = ParsedMarkdown::parse((1, 1), &input);
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        render(&mut doc, &input, &ctx, None, false);
        let ((shapes, tail), viewport) = perfkit::measure(|| render(&mut doc, &input, &ctx, None, false));
        assert!(shapes < 150 && !tail, "{shapes} shapes");
        let end = doc.layout.offsets.last().copied().unwrap() - 420.0;
        assert!(render(&mut doc, &input, &ctx, Some(end), false).1);

        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        render(&mut doc, &input, &ctx, None, true);
        let (_, eager) = perfkit::measure(|| render(&mut doc, &input, &ctx, None, true));
        assert!(viewport.peak_extra * 3 < eager.peak_extra, "{viewport:?} vs {eager:?}");
        println!("Markdown viewport {viewport:?}; eager {eager:?}");
    }
}
