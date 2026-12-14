//! Built-in CommonMark preview renderer (zero network, zero file/image loaders).
//!
//! Replaces `egui_commonmark` and `egui_extras`: parses once per `(uid, revision)` via `pulldown-cmark`,
//! highlights fenced code blocks via `formats::syntax`, and renders images strictly as safe text badges.

mod edit;
mod viewport;

pub(super) use viewport::{MarkdownShowResult, MarkdownSync};

use super::PreviewOutcome;
use crate::{highlight, i18n::tr, theme};
use egui::{
    text::LayoutJob, Color32, FontFamily, FontId, Frame, Margin, RichText, ScrollArea, Sense, Stroke, TextFormat,
    TextStyle, Ui,
};
use formats::syntax::Kind;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::{collections::HashMap, ops::Range, sync::Arc};

// Keep both parser-owned block construction and egui's recursive layout well below the
// thread stack. The document admission limit is deliberately much larger than this: a
// hostile document can spend only a few bytes per nested quote/list level.
const MAX_BLOCK_NESTING: usize = 64;
const MARKDOWN_DEPTH_NOTICE: &str = "markdown.preview-depth-limit";

#[derive(Debug, Clone)]
pub(super) struct Span {
    text: String,
    strong: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

#[derive(Debug, Clone)]
pub(super) enum Block {
    Heading { level: u8, spans: Vec<Span> },
    Paragraph(Vec<Span>),
    Code { id: usize, lang: String, text: String },
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<ListItem> },
    Table { headers: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>> },
    Rule,
    Notice,
}

#[derive(Debug, Clone)]
pub(super) struct RootBlock {
    pub range: Range<usize>,
    pub block: Block,
}

#[derive(Debug, Clone)]
pub(super) struct ListItem {
    range: Range<usize>,
    task: Option<bool>,
    task_range: Option<Range<usize>>,
    blocks: Vec<Block>,
}

/// Caches syntax-highlighted fenced code block `LayoutJob`s by code block id for the active theme/font signature.
#[derive(Default)]
pub(super) struct CodeJobCache {
    signature: Option<(bool, u32, u64)>,
    jobs: HashMap<usize, Arc<LayoutJob>>,
}

impl CodeJobCache {
    fn theme_signature(ui: &Ui, p: &theme::Palette) -> (bool, u32, u64) {
        use std::hash::{Hash, Hasher};
        let dark = p.is_dark();
        let mono_bits = TextStyle::Monospace.resolve(ui.style()).size.to_bits();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        p.bg.to_array().hash(&mut h);
        p.fg.to_array().hash(&mut h);
        p.accent.to_array().hash(&mut h);
        if let Some(custom) = theme::active().filter(|c| c.dark == dark) {
            for col in custom.syntax {
                col.map(|c| c.to_array()).hash(&mut h);
            }
        }
        (dark, mono_bits, h.finish())
    }

    pub(super) fn get_or_build(
        &mut self,
        ui: &Ui,
        p: &theme::Palette,
        code_id: usize,
        lang: &str,
        text: &str,
    ) -> Arc<LayoutJob> {
        let sig = Self::theme_signature(ui, p);
        if self.signature != Some(sig) {
            self.jobs.clear();
            self.signature = Some(sig);
        }
        self.jobs
            .entry(code_id)
            .or_insert_with(|| {
                let code_lang = if lang.is_empty() { "txt" } else { lang };
                let trimmed = text.trim_end_matches('\n');
                let highlighted = !lang.is_empty() && trimmed.len() <= highlight::MAX_HIGHLIGHT_BYTES;
                Arc::new(highlight::layout_job(ui.style(), trimmed, code_lang, highlighted, &[]))
            })
            .clone()
    }
}

/// Parsed Markdown preview cached by `(tab_uid, document_revision)`.
pub struct ParsedMarkdown {
    pub key: (u64, u64),
    blocks: Vec<RootBlock>,
    layout: viewport::Layout,
    active_edit: Option<edit::BlockEdit>,
    code_cache: CodeJobCache,
}

type TableRow = Vec<Vec<Span>>;

#[derive(Default)]
struct State {
    root_blocks: Vec<RootBlock>,
    root_start: Option<usize>,
    next_code_id: usize,
    stack: Vec<Vec<Block>>,
    lists: Vec<(Option<u64>, Vec<ListItem>)>,
    list_item_starts: Vec<usize>,
    list_tasks: Vec<(Option<bool>, Option<Range<usize>>)>,
    spans: Vec<Span>,
    in_heading: Option<u8>,
    in_paragraph: bool,
    in_code: Option<(String, String)>,
    in_table: Option<(TableRow, Vec<TableRow>)>,
    table_row: TableRow,
    in_table_head: bool,
    strong: bool,
    italic: bool,
    strike: bool,
    in_link: bool,
    in_image: bool,
    image_alt: String,
}

impl State {
    fn at_root(&self) -> bool {
        self.stack.len() == 1 && self.lists.is_empty()
    }

    fn begin_root(&mut self, start: usize) {
        if self.at_root() && self.root_start.is_none() {
            self.root_start = Some(start);
        }
    }

    fn push_block(&mut self, block: Block, end: usize) {
        if self.stack.len() == 1 && self.lists.is_empty() {
            let start = self.root_start.take().unwrap_or(end);
            self.root_blocks.push(RootBlock { range: start..end, block });
        } else if let Some(top) = self.stack.last_mut() {
            top.push(block);
        }
    }

    fn flush_spans(&mut self) {
        if !self.spans.is_empty() && !self.in_paragraph && self.in_heading.is_none() {
            let spans = std::mem::take(&mut self.spans);
            self.push_block(Block::Paragraph(spans), 0);
        }
    }

    fn push_text(&mut self, text: &str, code: bool) {
        if self.in_image {
            self.image_alt.push_str(text);
        } else if let Some((_, ref mut buf)) = self.in_code {
            buf.push_str(text);
        } else {
            self.spans.push(Span {
                text: text.to_owned(),
                strong: self.strong,
                italic: self.italic,
                strike: self.strike,
                code,
                link: self.in_link,
            });
        }
    }
}

impl ParsedMarkdown {
    pub fn parse(key: (u64, u64), text: &str) -> Self {
        let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        let mut st = State { stack: vec![Vec::new()], ..Default::default() };
        let mut nesting_depth = 0usize;
        for (ev, ev_range) in Parser::new_ext(text, opts).into_offset_iter() {
            match ev {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        st.flush_spans();
                        st.begin_root(ev_range.start);
                        st.in_heading = Some(match level {
                            HeadingLevel::H1 => 1,
                            HeadingLevel::H2 => 2,
                            HeadingLevel::H3 => 3,
                            HeadingLevel::H4 => 4,
                            HeadingLevel::H5 => 5,
                            HeadingLevel::H6 => 6,
                        });
                    }
                    Tag::Paragraph => {
                        st.flush_spans();
                        st.begin_root(ev_range.start);
                        st.in_paragraph = true;
                    }
                    Tag::BlockQuote(_) => {
                        if nesting_depth >= MAX_BLOCK_NESTING {
                            return Self::depth_limited(key);
                        }
                        nesting_depth += 1;
                        st.flush_spans();
                        st.begin_root(ev_range.start);
                        st.stack.push(Vec::new());
                    }
                    Tag::CodeBlock(kind) => {
                        st.flush_spans();
                        st.begin_root(ev_range.start);
                        let lang = match kind {
                            CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_owned(),
                            CodeBlockKind::Indented => String::new(),
                        };
                        st.in_code = Some((lang, String::new()));
                    }
                    Tag::List(start) => {
                        if nesting_depth >= MAX_BLOCK_NESTING {
                            return Self::depth_limited(key);
                        }
                        nesting_depth += 1;
                        st.flush_spans();
                        st.begin_root(ev_range.start);
                        st.lists.push((start, Vec::new()));
                    }
                    Tag::Item => {
                        if nesting_depth >= MAX_BLOCK_NESTING {
                            return Self::depth_limited(key);
                        }
                        nesting_depth += 1;
                        st.flush_spans();
                        st.list_item_starts.push(ev_range.start);
                        st.list_tasks.push((None, None));
                        st.stack.push(Vec::new());
                    }
                    Tag::Table(_) => {
                        st.flush_spans();
                        st.begin_root(ev_range.start);
                        st.in_table = Some((Vec::new(), Vec::new()));
                    }
                    Tag::TableHead => {
                        st.in_table_head = true;
                        st.table_row.clear();
                    }
                    Tag::TableRow => st.table_row.clear(),
                    Tag::TableCell => st.spans.clear(),
                    Tag::Strong => st.strong = true,
                    Tag::Emphasis => st.italic = true,
                    Tag::Strikethrough => st.strike = true,
                    Tag::Link { .. } => st.in_link = true,
                    Tag::Image { .. } => {
                        st.in_image = true;
                        st.image_alt.clear();
                    }
                    _ => {}
                },
                Event::End(tag) => match tag {
                    TagEnd::Heading(_) => {
                        let level = st.in_heading.take().unwrap_or(1);
                        let spans = std::mem::take(&mut st.spans);
                        st.push_block(Block::Heading { level, spans }, ev_range.end);
                    }
                    TagEnd::Paragraph => {
                        st.in_paragraph = false;
                        let spans = std::mem::take(&mut st.spans);
                        st.push_block(Block::Paragraph(spans), ev_range.end);
                    }
                    TagEnd::BlockQuote(_) => {
                        nesting_depth = nesting_depth.saturating_sub(1);
                        st.flush_spans();
                        let inner = st.stack.pop().unwrap_or_default();
                        st.push_block(Block::Quote(inner), ev_range.end);
                    }
                    TagEnd::CodeBlock => {
                        if let Some((lang, code)) = st.in_code.take() {
                            let id = st.next_code_id;
                            st.next_code_id += 1;
                            st.push_block(Block::Code { id, lang, text: code }, ev_range.end);
                        }
                    }
                    TagEnd::Item => {
                        nesting_depth = nesting_depth.saturating_sub(1);
                        st.flush_spans();
                        let blocks = st.stack.pop().unwrap_or_default();
                        let (task, task_range) = st.list_tasks.pop().unwrap_or((None, None));
                        let start = st.list_item_starts.pop().unwrap_or(ev_range.start);
                        if let Some((_, items)) = st.lists.last_mut() {
                            items.push(ListItem { range: start..ev_range.end, task, task_range, blocks });
                        }
                    }
                    TagEnd::List(_) => {
                        nesting_depth = nesting_depth.saturating_sub(1);
                        if let Some((start, items)) = st.lists.pop() {
                            st.push_block(Block::List { start, items }, ev_range.end);
                        }
                    }
                    TagEnd::TableCell => st.table_row.push(std::mem::take(&mut st.spans)),
                    TagEnd::TableHead => {
                        st.in_table_head = false;
                        if let Some((ref mut headers, _)) = st.in_table {
                            *headers = std::mem::take(&mut st.table_row);
                        }
                    }
                    TagEnd::TableRow => {
                        let row = std::mem::take(&mut st.table_row);
                        if let Some((ref mut headers, ref mut rows)) = st.in_table {
                            if st.in_table_head {
                                *headers = row;
                            } else {
                                rows.push(row);
                            }
                        }
                    }
                    TagEnd::Table => {
                        if let Some((headers, rows)) = st.in_table.take() {
                            st.push_block(Block::Table { headers, rows }, ev_range.end);
                        }
                    }
                    TagEnd::Strong => st.strong = false,
                    TagEnd::Emphasis => st.italic = false,
                    TagEnd::Strikethrough => st.strike = false,
                    TagEnd::Link => st.in_link = false,
                    TagEnd::Image => {
                        st.in_image = false;
                        let alt = std::mem::take(&mut st.image_alt);
                        let label = if alt.trim().is_empty() {
                            tr("markdown.image_placeholder", "[image]").into_owned()
                        } else {
                            tr("markdown.image_alt", "[image: {alt}]").replace("{alt}", alt.trim())
                        };
                        st.push_text(&label, true);
                    }
                    _ => {}
                },
                Event::Text(t) => st.push_text(&t, false),
                Event::Code(t) => st.push_text(&t, true),
                Event::SoftBreak => st.push_text(" ", false),
                Event::HardBreak => st.push_text("\n", false),
                Event::Rule => {
                    st.flush_spans();
                    st.begin_root(ev_range.start);
                    st.push_block(Block::Rule, ev_range.end);
                }
                Event::TaskListMarker(done) => {
                    if let Some(slot) = st.list_tasks.last_mut() {
                        *slot = (Some(done), Some(ev_range));
                    }
                }
                _ => {}
            }
        }
        st.flush_spans();
        let layout = viewport::Layout::with_blocks(&st.root_blocks);
        Self { key, blocks: st.root_blocks, layout, active_edit: None, code_cache: CodeJobCache::default() }
    }

    fn depth_limited(key: (u64, u64)) -> Self {
        let blocks = vec![RootBlock { range: 0..0, block: Block::Notice }];
        let layout = viewport::Layout::with_blocks(&blocks);
        Self { key, blocks, layout, active_edit: None, code_cache: CodeJobCache::default() }
    }

    pub(super) fn is_measured(&self) -> bool {
        self.layout.is_measured()
    }

    pub(super) fn entry_for_byte(&self, byte: usize) -> Option<usize> {
        self.layout.entry_for_byte(&self.blocks, byte)
    }

    pub(super) fn entry_span_y(&self, entry_index: usize) -> Option<(f32, f32)> {
        self.layout.entry_span_y(entry_index)
    }

    pub(super) fn offset_for_byte(&self, byte: usize) -> Option<f32> {
        self.layout.offset_for_byte(&self.blocks, byte)
    }

    pub fn max_scroll_y(&self, viewport_height: f32) -> f32 {
        (self.layout.total_height() - viewport_height).max(0.0)
    }

    #[cfg(test)]
    pub fn show(&mut self, ui: &mut Ui, area: egui::ScrollArea, source: &str) -> egui::Id {
        self.show_interactive(ui, area, source, false).0
    }

    #[cfg(test)]
    pub fn show_interactive(
        &mut self,
        ui: &mut Ui,
        area: egui::ScrollArea,
        source: &str,
        source_current: bool,
    ) -> (egui::Id, PreviewOutcome) {
        let res = self.show_synced(ui, area, source, source_current, MarkdownSync::default());
        (res.scroll_id, res.outcome)
    }

    pub(super) fn show_synced(
        &mut self,
        ui: &mut Ui,
        area: egui::ScrollArea,
        source: &str,
        source_current: bool,
        sync: MarkdownSync,
    ) -> MarkdownShowResult {
        self.layout.show(
            ui,
            area,
            &self.blocks,
            source,
            &mut self.active_edit,
            &mut self.code_cache,
            source_current,
            sync,
        )
    }

    /// Renders all parsed blocks inline (without creating a nested `ScrollArea`), for single-page cards
    /// or extension Markdown views.
    pub(crate) fn show_inline(&mut self, ui: &mut Ui, source: &str) {
        let p = theme::palette(ui);
        let mut outcome = PreviewOutcome::default();
        for (i, root) in self.blocks.iter().enumerate() {
            if i > 0 {
                ui.add_space(6.0);
            }
            draw_block(ui, &root.block, &p, 0, i, source, false, &mut self.code_cache, &mut outcome);
        }
    }
}

pub(super) fn heading_scale(level: u8) -> f32 {
    [1.65, 1.38, 1.20, 1.08, 1.0, 0.95].get(level.saturating_sub(1) as usize).copied().unwrap_or(1.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_blocks(
    ui: &mut Ui,
    blocks: &[Block],
    p: &theme::Palette,
    depth: usize,
    source: &str,
    source_current: bool,
    code_cache: &mut CodeJobCache,
    outcome: &mut PreviewOutcome,
) {
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 {
            ui.add_space(6.0);
        }
        draw_block(ui, block, p, depth, i, source, source_current, code_cache, outcome);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_block(
    ui: &mut Ui,
    block: &Block,
    p: &theme::Palette,
    depth: usize,
    i: usize,
    source: &str,
    source_current: bool,
    code_cache: &mut CodeJobCache,
    outcome: &mut PreviewOutcome,
) {
    match block {
        Block::Heading { level, spans } => {
            let body_size = TextStyle::Body.resolve(ui.style()).size;
            let size = (body_size * heading_scale(*level) * 2.0).round() * 0.5;
            let color = if *level <= 2 { highlight::color(Kind::Heading, p.is_dark()) } else { p.fg };
            draw_spans_styled(ui, spans, p, size, color, None);
            if *level <= 2 {
                ui.separator();
            }
        }
        Block::Paragraph(spans) => draw_spans(ui, spans, p),
        Block::Code { id, lang, text } => {
            let job = code_cache.get_or_build(ui, p, *id, lang, text);
            Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.line)).corner_radius(3).inner_margin(8.0).show(
                ui,
                |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(job);
                },
            );
        }
        Block::Quote(inner) => {
            Frame::new()
                .fill(p.surface.gamma_multiply(0.6))
                .inner_margin(Margin { left: 10, right: 6, top: 4, bottom: 4 })
                .show(ui, |ui| {
                    let top = ui.cursor().top();
                    ui.vertical(|ui| {
                        draw_blocks(ui, inner, p, depth + 1, source, source_current, code_cache, outcome);
                    });
                    let bot = ui.min_rect().bottom().max(top);
                    let x = ui.min_rect().left() - 6.0;
                    ui.painter().line_segment([egui::pos2(x, top), egui::pos2(x, bot)], Stroke::new(2.5, p.accent));
                });
        }
        Block::List { start, items } => {
            for (idx, item) in items.iter().enumerate() {
                ui.push_id(idx, |ui| {
                    draw_list_item(
                        ui,
                        item,
                        start.map(|n| n.saturating_add(idx as u64)),
                        p,
                        depth,
                        source,
                        source_current,
                        code_cache,
                        outcome,
                    );
                });
            }
        }
        Block::Table { headers, rows } => {
            let num_cols = headers.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
            let pane_w = ui.available_width().max(120.0);
            let col_gap = 12.0;
            let col_max_w =
                ((pane_w - col_gap * (num_cols.saturating_sub(1) as f32)) / num_cols as f32).clamp(100.0, 320.0);
            let body_size = TextStyle::Body.resolve(ui.style()).size;
            let header_color = highlight::color(Kind::Heading, p.is_dark());
            ScrollArea::horizontal().id_salt(("md-table-scroll", depth, i)).auto_shrink([false, true]).show(ui, |ui| {
                egui::Grid::new(("md-table", depth, i))
                    .striped(true)
                    .spacing([col_gap, 4.0])
                    .max_col_width(col_max_w)
                    .show(ui, |ui| {
                        for cell in headers {
                            if cell.is_empty() {
                                ui.label("");
                            } else {
                                draw_spans_styled(ui, cell, p, body_size, header_color, Some(col_max_w));
                            }
                        }
                        ui.end_row();
                        for row in rows {
                            for cell in row {
                                if cell.is_empty() {
                                    ui.label("");
                                } else {
                                    draw_spans_styled(ui, cell, p, body_size, p.fg, Some(col_max_w));
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        }
        Block::Rule => {
            ui.separator();
        }
        Block::Notice => {
            ui.label(
                RichText::new(tr(MARKDOWN_DEPTH_NOTICE, "Markdown preview stopped: nesting is too deep.")).color(p.dim),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_list_item(
    ui: &mut Ui,
    item: &ListItem,
    number: Option<u64>,
    p: &theme::Palette,
    depth: usize,
    source: &str,
    source_current: bool,
    code_cache: &mut CodeJobCache,
    outcome: &mut PreviewOutcome,
) -> Option<egui::Rect> {
    let mut checkbox_rect = None;
    ui.horizontal_top(|ui| {
        if let Some(done) = item.task {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(16.0, 18.0), Sense::click());
            let box_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(12.0, 12.0));
            if done {
                ui.painter().rect_filled(box_rect, 2.0, p.accent);
                let c = box_rect.center();
                let check = Stroke::new(1.6, p.on_accent());
                ui.painter().line_segment([c + egui::vec2(-3.0, 0.2), c + egui::vec2(-0.8, 2.6)], check);
                ui.painter().line_segment([c + egui::vec2(-0.8, 2.6), c + egui::vec2(3.4, -2.4)], check);
            } else {
                ui.painter().rect_filled(box_rect, 2.0, p.bg);
                let border = if resp.hovered() && source_current { p.accent } else { p.line_strong() };
                ui.painter().rect_stroke(box_rect, 2.0, Stroke::new(1.2, border), egui::StrokeKind::Inside);
            }
            if resp.clicked() && source_current && outcome.patch.is_none() {
                if let Some(tr) = &item.task_range {
                    if let Some(slice) = source.get(tr.clone()) {
                        if slice == "[ ]" || slice == "[x]" || slice == "[X]" {
                            let next = if done { "[ ]" } else { "[x]" };
                            outcome.patch = Some((tr.clone(), next.to_owned()));
                        }
                    }
                }
            }
            checkbox_rect = Some(rect);
        } else {
            let prefix = match number {
                Some(n) => format!("{n}. "),
                None => "• ".to_owned(),
            };
            ui.label(RichText::new(prefix).monospace().color(p.dim));
        }
        ui.vertical(|ui| draw_blocks(ui, &item.blocks, p, depth + 1, source, source_current, code_cache, outcome));
    });
    checkbox_rect
}

fn draw_spans(ui: &mut Ui, spans: &[Span], p: &theme::Palette) {
    let body = TextStyle::Body.resolve(ui.style());
    draw_spans_styled(ui, spans, p, body.size, p.fg, None);
}

fn draw_spans_styled(
    ui: &mut Ui,
    spans: &[Span],
    p: &theme::Palette,
    font_size: f32,
    default_color: Color32,
    max_width: Option<f32>,
) {
    if spans.is_empty() {
        return;
    }
    let code_color = highlight::color(Kind::Code, p.is_dark());
    let strong_color = highlight::color(Kind::Emphasis, p.is_dark());
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.unwrap_or_else(|| ui.available_width()).max(60.0);
    for s in spans {
        let font_id = if s.code {
            FontId::new(font_size * 0.94, FontFamily::Monospace)
        } else {
            FontId::new(font_size, FontFamily::Proportional)
        };
        let color = if s.link {
            p.accent_text
        } else if s.code {
            code_color
        } else if s.strong {
            strong_color
        } else {
            default_color
        };
        let mut fmt = TextFormat::simple(font_id, color);
        fmt.italics = s.italic;
        if s.strike {
            fmt.strikethrough = Stroke::new(1.0, color);
        }
        if s.link {
            fmt.underline = Stroke::new(1.0, p.accent_text);
        }
        if s.code {
            fmt.background = Color32::from_rgba_unmultiplied(p.row.r(), p.row.g(), p.row.b(), 180);
        }
        job.append(&s.text, 0.0, fmt);
    }
    ui.label(job);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn max_block_depth(blocks: &[Block]) -> usize {
        let mut pending = vec![(blocks, 0usize)];
        let mut max_depth = 0;
        while let Some((current, depth)) = pending.pop() {
            max_depth = max_depth.max(depth);
            for block in current {
                match block {
                    Block::Quote(inner) => pending.push((inner, depth + 1)),
                    Block::List { items, .. } => {
                        for item in items {
                            pending.push((&item.blocks, depth + 2));
                        }
                    }
                    _ => {}
                }
            }
        }
        max_depth
    }

    fn max_root_depth(blocks: &[RootBlock]) -> usize {
        let unwrapped: Vec<Block> = blocks.iter().map(|r| r.block.clone()).collect();
        max_block_depth(&unwrapped)
    }

    #[test]
    fn parses_headings_tasks_code_tables_and_renders_images_as_safe_badges() {
        let md = "# Title\n\n- [x] Done\n- [ ] Todo\n\n```json\n{\"a\":1}\n```\n\n|k|v|\n|-|-|\n|1|2|\n\n![secret](/etc/passwd)\n";
        let mut parsed = ParsedMarkdown::parse((1, 1), md);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            parsed.show(ui, egui::ScrollArea::vertical(), md);
        });
        out.textures_delta.clear();
        assert!(ctx.loaders().image.lock().is_empty());
    }

    #[test]
    fn deeply_nested_quotes_are_replaced_before_building_a_recursive_tree() {
        let boundary = format!("{}text\n", "> ".repeat(MAX_BLOCK_NESTING));
        let parsed = ParsedMarkdown::parse((2, 0), &boundary);
        assert!(!matches!(parsed.blocks.first().map(|r| &r.block), Some(Block::Notice)));
        assert!(max_root_depth(&parsed.blocks) <= MAX_BLOCK_NESTING);

        let md = format!("{}text\n", "> ".repeat(MAX_BLOCK_NESTING + 32));
        let mut parsed = ParsedMarkdown::parse((2, 1), &md);
        assert!(matches!(parsed.blocks.first().map(|r| &r.block), Some(Block::Notice)) && parsed.blocks.len() == 1);

        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            parsed.show(ui, egui::ScrollArea::vertical(), &md);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn deeply_nested_lists_and_mixed_malformed_boundaries_are_bounded() {
        let mut list = String::new();
        for depth in 0..(MAX_BLOCK_NESTING + 32) {
            list.push_str(&"  ".repeat(depth));
            list.push_str("- item\n");
        }
        let parsed = ParsedMarkdown::parse((3, 1), &list);
        assert!(matches!(parsed.blocks.first().map(|r| &r.block), Some(Block::Notice)) && parsed.blocks.len() == 1);

        // A missing/extra boundary must not make the depth accounting underflow or
        // leave a partially-built deeply nested tree behind.
        let malformed = format!("{}- item\n> > trailing\n", "  ".repeat(MAX_BLOCK_NESTING + 8));
        let parsed = ParsedMarkdown::parse((3, 2), &malformed);
        assert!(max_root_depth(&parsed.blocks) <= MAX_BLOCK_NESTING);
    }

    #[test]
    fn oversized_fenced_code_block_renders_within_tight_frame_heap() {
        let _serial = perfkit::serial();
        let body = "let value = 42;\n".repeat(6000); // > 64 KiB MAX_HIGHLIGHT_BYTES
        assert!(body.len() > highlight::MAX_HIGHLIGHT_BYTES);
        let md = format!("```rust\n{body}```\n");
        let mut parsed = ParsedMarkdown::parse((4, 1), &md);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let run = |p: &mut ParsedMarkdown| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                p.show(ui, egui::ScrollArea::vertical(), &md);
            });
            out.textures_delta.clear();
        };
        run(&mut parsed);
        let ((), stats) = perfkit::measure(|| run(&mut parsed));
        assert!(stats.peak_extra < 8 * 1024 * 1024, "oversized code block frame peaked at {} bytes", stats.peak_extra);
    }

    #[test]
    fn tracks_root_block_and_task_checkbox_byte_ranges_and_toggles_cleanly() {
        let md = "# Head\n\n- [ ] todo\n- [x] done\n";
        let parsed = ParsedMarkdown::parse((5, 1), md);
        assert_eq!(parsed.blocks.len(), 2);
        assert_eq!(md.get(parsed.blocks[0].range.clone()), Some("# Head\n"));
        let Block::List { items, .. } = &parsed.blocks[1].block else {
            panic!("expected list block");
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].task, Some(false));
        assert_eq!(items[1].task, Some(true));
        let r0 = items[0].task_range.clone().unwrap();
        let r1 = items[1].task_range.clone().unwrap();
        assert_eq!(&md[r0.clone()], "[ ]");
        assert_eq!(&md[r1.clone()], "[x]");

        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut checkbox_center = None;
        let mut cache = CodeJobCache::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut outcome = PreviewOutcome::default();
            let rect = draw_list_item(ui, &items[0], None, &theme::palette(ui), 0, md, true, &mut cache, &mut outcome);
            checkbox_center = rect.map(|r| r.center());
        });
        out.textures_delta.clear();

        let pos = checkbox_center.expect("checkbox rect");
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut outcome = PreviewOutcome::default();
        let mut out =
            ctx.run_ui(egui::RawInput { events: vec![click(true), click(false)], ..Default::default() }, |ui| {
                draw_list_item(ui, &items[0], None, &theme::palette(ui), 0, md, true, &mut cache, &mut outcome);
            });
        out.textures_delta.clear();
        assert_eq!(outcome.patch, Some((r0, "[x]".to_owned())));
        let _ = parsed.blocks.len();
    }

    fn find_text_rect(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|s| walk(&s.shape, needle))
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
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
        ]
    }

    #[test]
    fn block_edit_strips_trailing_newlines_preserving_separator_for_lf_and_crlf() {
        for nl in ["\n", "\r\n"] {
            let md = format!("- First{nl}- Documented item{nl}");
            let mut parsed = ParsedMarkdown::parse((10, 1), &md);
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));

            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), &md, true);
            });
            out.textures_delta.clear();
            let first_rect = find_text_rect(&out.shapes, "First").expect("first bullet rect");

            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: click_events(first_rect.center()),
                    ..Default::default()
                },
                |ui| {
                    parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), &md, true);
                },
            );
            out.textures_delta.clear();

            let edit = parsed.active_edit.as_mut().expect("active edit opened");
            assert_eq!(edit.draft, "- First", "trailing delimiter must be stripped from draft");
            assert_eq!(&md[edit.range.clone()], "- First", "trailing delimiter must stay outside edit range");
            edit.draft.push_str("\n- HI");

            // Render once to focus, then commit with Cmd/Ctrl+Enter.
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), &md, true);
            });
            out.textures_delta.clear();

            let mut outcome = PreviewOutcome::default();
            let commit_event = egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            };
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), events: vec![commit_event], ..Default::default() },
                |ui| {
                    outcome = parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), &md, true).1;
                },
            );
            out.textures_delta.clear();

            let (range, replacement) = outcome.patch.expect("commit patch");
            let mut patched = md.clone();
            patched.replace_range(range, &replacement);
            assert_eq!(patched, format!("- First\n- HI{nl}- Documented item{nl}"));
        }
    }

    #[test]
    fn clicking_another_block_and_scrolling_offscreen_commit_active_edit_instead_of_discarding() {
        let md = "First block\n\nSecond block\n\nThird block\n";
        let mut parsed = ParsedMarkdown::parse((11, 1), md);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));

        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
        });
        out.textures_delta.clear();
        let first_rect = find_text_rect(&out.shapes, "First block").expect("first block");
        let third_rect = find_text_rect(&out.shapes, "Third block").expect("third block");

        // Open block 2 ("Third block") and modify its draft.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: click_events(third_rect.center()),
                ..Default::default()
            },
            |ui| {
                parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
            },
        );
        out.textures_delta.clear();
        parsed.active_edit.as_mut().expect("block 2 edit").draft = "Third edited".to_owned();

        // Render one frame so block 2 editor is mounted and focused, then click block 0 (above block 2).
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
        });
        out.textures_delta.clear();

        let mut outcome = PreviewOutcome::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: click_events(first_rect.center()),
                ..Default::default()
            },
            |ui| {
                outcome = parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true).1;
            },
        );
        out.textures_delta.clear();
        let (range, replacement) = outcome.patch.expect("clicking block above must commit existing edit");
        assert_eq!(&md[range], "Third block");
        assert_eq!(replacement, "Third edited");
        assert!(parsed.active_edit.is_none());

        // Now verify scrolling an active edit out of viewport commits instead of discarding.
        let mut long_md = String::from("Top paragraph\n\n");
        for i in 0..80 {
            long_md.push_str(&format!("Paragraph number {i} with some body text.\n\n"));
        }
        let mut parsed_long = ParsedMarkdown::parse((11, 2), &long_md);
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            parsed_long.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), &long_md, true);
        });
        out.textures_delta.clear();
        let top_rect = find_text_rect(&out.shapes, "Top paragraph").expect("top paragraph");
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: click_events(top_rect.center()), ..Default::default() },
            |ui| {
                parsed_long.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), &long_md, true);
            },
        );
        out.textures_delta.clear();
        parsed_long.active_edit.as_mut().expect("top edit").draft = "Top edited".to_owned();

        let mut scroll_outcome = PreviewOutcome::default();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            scroll_outcome = parsed_long
                .show_interactive(
                    ui,
                    ScrollArea::vertical().auto_shrink(false).vertical_scroll_offset(1200.0),
                    &long_md,
                    true,
                )
                .1;
        });
        out.textures_delta.clear();
        let (range, replacement) = scroll_outcome.patch.expect("scrolling edit offscreen must commit");
        assert_eq!(&long_md[range], "Top paragraph");
        assert_eq!(replacement, "Top edited");
        assert!(parsed_long.active_edit.is_none());
    }

    #[test]
    fn toggle_heading_handles_headings_paragraphs_lists_quotes_and_fenced_code() {
        let mut p = String::from("Hello");
        edit::toggle_heading(&mut p);
        assert_eq!(p, "# Hello");
        edit::toggle_heading(&mut p);
        assert_eq!(p, "## Hello");
        edit::toggle_heading(&mut p);
        assert_eq!(p, "### Hello");
        edit::toggle_heading(&mut p);
        assert_eq!(p, "Hello");

        let mut deep = String::from("#### Deep");
        edit::toggle_heading(&mut deep);
        assert_eq!(deep, "Deep");

        let mut bullet = String::from("- item");
        edit::toggle_heading(&mut bullet);
        assert_eq!(bullet, "- # item");
        edit::toggle_heading(&mut bullet);
        assert_eq!(bullet, "- ## item");
        edit::toggle_heading(&mut bullet);
        assert_eq!(bullet, "- ### item");
        edit::toggle_heading(&mut bullet);
        assert_eq!(bullet, "- item");

        let mut star = String::from("* star");
        edit::toggle_heading(&mut star);
        assert_eq!(star, "* # star");

        let mut ordered = String::from("1. first");
        edit::toggle_heading(&mut ordered);
        assert_eq!(ordered, "1. # first");

        let mut task = String::from("- [ ] todo");
        edit::toggle_heading(&mut task);
        assert_eq!(task, "- [ ] # todo");

        let mut quote = String::from("> quoted");
        edit::toggle_heading(&mut quote);
        assert_eq!(quote, "> # quoted");

        let mut fence_bt = String::from("```rust\nfn main() {}\n```");
        edit::toggle_heading(&mut fence_bt);
        assert_eq!(fence_bt, "```rust\nfn main() {}\n```");

        let mut fence_tilde = String::from("~~~sh\necho hi\n~~~");
        edit::toggle_heading(&mut fence_tilde);
        assert_eq!(fence_tilde, "~~~sh\necho hi\n~~~");
    }

    #[test]
    fn toolbar_heading_button_keeps_editor_open_and_refocuses_text_edit() {
        let md = "Paragraph text\n";
        let mut parsed = ParsedMarkdown::parse((12, 1), md);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));

        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
        });
        out.textures_delta.clear();
        let rect = find_text_rect(&out.shapes, "Paragraph text").expect("paragraph");

        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: click_events(rect.center()), ..Default::default() },
            |ui| {
                parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
            },
        );
        out.textures_delta.clear();

        // Render editor so toolbar buttons appear and TextEdit has focus.
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
        });
        out.textures_delta.clear();
        let h_btn = find_text_rect(&out.shapes, "H").expect("H button");

        let mut outcome = PreviewOutcome::default();
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: click_events(h_btn.center()), ..Default::default() },
            |ui| {
                outcome = parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true).1;
            },
        );
        out.textures_delta.clear();
        assert!(outcome.patch.is_none(), "clicking H toolbar button must not commit/close editor");
        assert_eq!(parsed.active_edit.as_ref().map(|e| e.draft.as_str()), Some("# Paragraph text"));

        // Next frame: TextEdit should have regained focus.
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
        });
        out.textures_delta.clear();
        assert!(ctx.memory(|m| m.focused().is_some()), "TextEdit must keep focus after toolbar click");
    }

    #[test]
    fn markdown_with_tables_and_code_settles_to_idle_caches_code_jobs_and_differentiates_bold() {
        let md = "\
# Heading with `code` and **bold**

Plain words and **strong words** together.

```rust
fn main() {
    println!(\"hello\");
}
```

| Column A | Column B | Column C |
| --- | --- | --- |
| Long cell content that would wrap inside a narrow column | `inline` | |
| **bold cell** | *italic cell* | plain |

- First list item
  | K | V |
  | - | - |
  | 1 | 2 |
- Second list item
  | K | V |
  | - | - |
  | 3 | 4 |
";
        let mut parsed = ParsedMarkdown::parse((13, 1), md);
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480.0, 520.0));

        let mut settled = false;
        let mut calm = 0;
        let mut first_job: Option<Arc<LayoutJob>> = None;
        let mut last_shapes = Vec::new();
        for i in 0..30 {
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(i as f64 / 60.0), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                parsed.show_interactive(ui, ScrollArea::vertical().auto_shrink(false), md, true);
            });
            out.textures_delta.clear();
            let delay =
                out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            if delay > std::time::Duration::from_millis(100) {
                calm += 1;
                if calm >= 3 {
                    settled = true;
                    last_shapes = out.shapes;
                    break;
                }
            } else {
                calm = 0;
            }
            if first_job.is_none() {
                first_job = parsed.code_cache.jobs.get(&0).cloned();
            }
        }
        assert!(settled, "Markdown preview with tables must settle cleanly to idle without a repaint loop");

        let cached_job = parsed.code_cache.jobs.get(&0).expect("cached code block LayoutJob");
        assert!(
            Arc::ptr_eq(first_job.as_ref().unwrap(), cached_job),
            "code block LayoutJob must be reused across frames"
        );

        // Verify horizontal padding (>= 12 px) and bold color differentiation.
        let plain_rect = find_text_rect(&last_shapes, "Plain words").expect("plain text rect");
        assert!(plain_rect.left() >= 12.0, "expected >= 12px inner padding, got {}", plain_rect.left());

        fn find_span_colors(shapes: &[egui::epaint::ClippedShape]) -> Option<(Color32, Color32)> {
            fn walk(shape: &egui::Shape) -> Option<(Color32, Color32)> {
                match shape {
                    egui::Shape::Text(t) if t.galley.text().contains("strong words") => {
                        let sections = &t.galley.job.sections;
                        let slice = |s: &egui::text::LayoutSection| {
                            &t.galley.text()[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)]
                        };
                        let plain = sections.iter().find(|s| slice(s).contains("Plain"))?;
                        let bold = sections.iter().find(|s| slice(s).contains("strong"))?;
                        Some((plain.format.color, bold.format.color))
                    }
                    egui::Shape::Vec(v) => v.iter().find_map(walk),
                    _ => None,
                }
            }
            shapes.iter().find_map(|s| walk(&s.shape))
        }
        let (plain_col, bold_col) = find_span_colors(&last_shapes).expect("paragraph span colors");
        assert_ne!(plain_col, bold_col, "bold text must be visually distinct from plain text");
    }
}
