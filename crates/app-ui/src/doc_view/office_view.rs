//! Native Drin Pro Office Rich Document Editor for `.docx`, `.odt`, and `.rtf`.
//!
//! Renders embedded images inline, styled headings/paragraphs/quotes/code/lists, editable tables,
//! headers/footers/footnotes, and a dedicated Office formatting toolbar (never raw Markdown text).

mod viewport;

use super::{image_cache, DocViewEvent, NativeToolbar, UndoStack};
use crate::{commands::Command, theme};
use doc_codecs::rich::{
    runs_plain_text, RichBlock, RichDoc, RichImage, RichListItem, RichRun, RichTableCell, RunStyle, TextAlign,
};
use egui::{
    load::SizedTexture, Align, Color32, ComboBox, CornerRadius, FontId, Frame, Layout, Margin, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui,
};
use std::{collections::HashMap, sync::Arc};
use viewport::Rows;

const READABLE_SHEET_W: f32 = 760.0;

#[derive(Debug, Clone)]
pub struct OfficeUiState {
    blocks: Rows,
    nested: HashMap<usize, Rows>,
    pub selected_block: Option<usize>,
    draft_field: Option<DraftField>,
    pub readable_width: bool,
    pub show_headers_footers: bool,
    pub draft_block: Option<usize>,
    pub link_url_draft: String,
    pub link_draft_block: Option<usize>,
}

impl Default for OfficeUiState {
    fn default() -> Self {
        Self {
            blocks: Rows::default(),
            nested: HashMap::new(),
            selected_block: None,
            draft_field: None,
            readable_width: true,
            show_headers_footers: true,
            draft_block: None,
            link_url_draft: String::new(),
            link_draft_block: None,
        }
    }
}

impl OfficeUiState {
    pub(super) fn after_edit(&mut self, previous: Option<&doc_codecs::NativeDocument>, doc: &RichDoc) {
        self.reset_drafts();
        let Some(doc_codecs::NativeDocument::Office(old)) = previous else { return };
        // Visible blocks are remeasured on every paint. A formatting edit must
        // keep the measured heights of paragraphs above the viewport.
        let (before, after) = (&old.blocks, &doc.blocks);
        if before.len() != after.len() {
            let prefix = before.iter().zip(after.iter()).take_while(|(a, b)| std::ptr::eq(*a, *b)).count();
            let suffix = before
                .iter()
                .rev()
                .zip(after.iter().rev())
                .take(before.len().min(after.len()) - prefix)
                .take_while(|(a, b)| std::ptr::eq(*a, *b))
                .count();
            self.blocks.splice(prefix, before.len() - suffix, after.len() - suffix);
        }
        // Recompute table columns and focused fields only on replaced or moved blocks.
        self.nested
            .retain(|&index, _| before.get(index).zip(after.get(index)).is_some_and(|(a, b)| std::ptr::eq(a, b)));
    }

    fn reset_drafts(&mut self) {
        self.draft_block = None;
        self.draft_field = None;
        self.link_draft_block = None;
    }

    // Typing in a different cell or list item starts a separate undo step.
    fn starts_undo_step(&mut self, idx: usize, edit: &BlockEdit) -> bool {
        let field = match edit {
            BlockEdit::SetTableCell { row, col, .. } => Some(DraftField::Cell(*row, *col)),
            BlockEdit::SetListItem { item_idx, .. } => Some(DraftField::Item(*item_idx)),
            BlockEdit::SetRuns(_) | BlockEdit::SetCode(_) | BlockEdit::SetImageAlt(_) => Some(DraftField::Text),
            _ => None,
        };
        let start = field.is_none() || self.draft_block != Some(idx) || self.draft_field != field;
        self.draft_block = field.map(|_| idx);
        self.draft_field = field;
        start
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DraftField {
    Text,
    Item(usize),
    Cell(usize, usize),
}

enum BlockEdit {
    SetRuns(String),
    SetCode(String),
    SetListItem { item_idx: usize, text: String },
    RemoveListItem(usize),
    AddListItem,
    AddTableRow,
    AddTableCol,
    PopTableRow,
    PopTableCol,
    SetTableCell { row: usize, col: usize, text: String },
    SetImageAlt(String),
    SetImageWidth(u32),
}

pub(super) fn show(
    ui: &mut Ui,
    uid: u64,
    doc: &mut RichDoc,
    ui_st: &mut OfficeUiState,
    undo: &mut UndoStack,
    toolbar: &mut NativeToolbar<'_>,
) -> bool {
    let p = theme::palette(ui);
    let mut mutated = false;

    if let Some(sel) = ui_st.selected_block {
        if sel >= doc.blocks.len() {
            ui_st.selected_block = None;
            ui_st.draft_block = None;
            ui_st.link_draft_block = None;
        }
    }

    mutated |= show_toolbar(ui, &p, doc, ui_st, undo, toolbar);
    if mutated {
        ui_st.after_edit(undo.undo.last(), doc);
    }
    ui.add_space(6.0);

    ScrollArea::vertical().id_salt(("office-doc-scroll", uid)).auto_shrink(false).show(ui, |ui| {
        let avail_w = ui.available_width().max(240.0);
        let sheet_w = if ui_st.readable_width { avail_w.min(READABLE_SHEET_W) } else { avail_w - 16.0 };
        let side_pad = ((avail_w - sheet_w) * 0.5).max(8.0);
        let mut page = ui.available_rect_before_wrap();
        page.min.x += side_pad;
        page.max.x = page.min.x + sheet_w;
        let sheet = egui::UiBuilder::new()
            .scope_id(egui::Id::unique(("office-page", uid)))
            .max_rect(page)
            .layout(Layout::top_down(Align::LEFT));
        ui.scope_builder(sheet, |ui| {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(24, 20))
                .show(ui, |ui| {
                    ui.set_width((sheet_w - 50.0).max(160.0));

                    // Supplementary document headers
                    if ui_st.show_headers_footers && !doc.headers.is_empty() {
                        Frame::new()
                            .fill(p.bg)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new("Header").small().strong().color(p.dim));
                                for h in &doc.headers {
                                    ui.label(RichText::new(h).small().color(p.dim));
                                }
                            });
                        ui.add_space(10.0);
                    }

                    if doc.blocks.is_empty() {
                        ui.label(
                            RichText::new("Empty document. Use the toolbar to add text, tables, or images.")
                                .color(p.dim),
                        );
                        if ui.button("+ Add Paragraph").clicked() {
                            undo.push_office(doc);
                            doc.blocks
                                .push(RichBlock::Paragraph { align: TextAlign::Left, runs: vec![RichRun::plain("")] });
                            ui_st.selected_block = Some(0);
                            mutated = true;
                        }
                    }

                    let mut pending_edit: Option<(usize, BlockEdit)> = None;
                    let mut blocks = std::mem::take(&mut ui_st.blocks);
                    blocks.focused = ui_st.selected_block;
                    let row_height = ui.text_style_height(&egui::TextStyle::Body) + 10.;
                    blocks.show(
                        ui,
                        doc.blocks.len(),
                        6. + ui.spacing().item_spacing.y,
                        |idx| match &doc.blocks[idx] {
                            RichBlock::Table { rows } => (rows.len().max(1) as f32) * (row_height + 2.),
                            RichBlock::OrderedList(items) | RichBlock::BulletList(items) => {
                                items.len().max(1) as f32 * row_height
                            }
                            RichBlock::Image(img) => (img.height_pt.unwrap_or(150) as f32).clamp(32., 900.),
                            _ => row_height,
                        },
                        |ui, idx| {
                            let is_selected = ui_st.selected_block == Some(idx);
                            if let Some(edit) = show_block(ui, uid, idx, is_selected, doc, ui_st, &p) {
                                pending_edit = Some((idx, edit));
                            }
                        },
                    );
                    ui_st.blocks = blocks;
                    if let Some((idx, edit)) = pending_edit {
                        if ui_st.starts_undo_step(idx, &edit) {
                            undo.push_office(doc);
                        }
                        if matches!(
                            edit,
                            BlockEdit::AddTableRow
                                | BlockEdit::PopTableRow
                                | BlockEdit::AddTableCol
                                | BlockEdit::PopTableCol
                        ) {
                            ui_st.nested.remove(&idx);
                        }
                        apply_block_edit(doc, idx, edit);
                        mutated = true;
                    }

                    // Footnotes
                    if !doc.footnotes.is_empty() {
                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(4.0);
                        ui.label(RichText::new("Footnotes").small().strong().color(p.dim));
                        for (i, note) in doc.footnotes.iter().enumerate() {
                            ui.label(RichText::new(format!("{}. {note}", i + 1)).small().color(p.dim));
                        }
                    }

                    // Supplementary footers
                    if ui_st.show_headers_footers && !doc.footers.is_empty() {
                        ui.add_space(10.0);
                        Frame::new()
                            .fill(p.bg)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new("Footer").small().strong().color(p.dim));
                                for f in &doc.footers {
                                    ui.label(RichText::new(f).small().color(p.dim));
                                }
                            });
                    }
                });
        });
    });

    mutated
}

fn show_toolbar(
    ui: &mut Ui,
    p: &theme::Palette,
    doc: &mut RichDoc,
    ui_st: &mut OfficeUiState,
    undo: &mut UndoStack,
    toolbar: &mut NativeToolbar<'_>,
) -> bool {
    let mut mutated = false;
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                if ui.add_enabled(undo.can_undo(), egui::Button::new("Undo")).clicked() {
                    toolbar.events.push(DocViewEvent::RunCommand(Command::Undo));
                }
                if ui.add_enabled(undo.can_redo(), egui::Button::new("Redo")).clicked() {
                    toolbar.events.push(DocViewEvent::RunCommand(Command::Redo));
                }
                ui.separator();

                // Block style picker
                let current_label =
                    ui_st.selected_block.and_then(|i| doc.blocks.get(i)).map(block_kind_label).unwrap_or("Style");
                ComboBox::from_id_salt("office-block-style").selected_text(current_label).width(104.0).show_ui(
                    ui,
                    |ui| {
                        let Some(sel) = ui_st.selected_block else {
                            ui.label(RichText::new("Select a block first").small().color(p.dim));
                            return;
                        };
                        for (label, target) in [
                            ("Normal", 0u8),
                            ("Heading 1", 1),
                            ("Heading 2", 2),
                            ("Heading 3", 3),
                            ("Heading 4", 4),
                            ("Quote", 10),
                            ("Code Block", 11),
                        ] {
                            if ui.selectable_label(current_label == label, label).clicked() {
                                undo.push_office(doc);
                                convert_block_kind(&mut doc.blocks[sel], target);
                                mutated = true;
                            }
                        }
                    },
                );

                // Inline formatting toggles on selected block
                let style_active = ui_st.selected_block.and_then(|i| doc.blocks.get(i)).and_then(block_first_style);
                let has_runs = style_active.is_some();
                let cur = style_active.unwrap_or_default();

                for (label, on, tip, apply_fn) in [
                    ("B", cur.bold, "Toggle Bold", toggle_bold as fn(&mut RunStyle)),
                    ("I", cur.italic, "Toggle Italic", toggle_italic as fn(&mut RunStyle)),
                    ("U", cur.underline, "Toggle Underline", toggle_underline as fn(&mut RunStyle)),
                    ("S", cur.strike, "Toggle Strikethrough", toggle_strike as fn(&mut RunStyle)),
                    ("Mono", cur.code, "Toggle Monospace Code", toggle_code as fn(&mut RunStyle)),
                ] {
                    let btn =
                        egui::Button::new(RichText::new(label).strong().color(if on { p.on_accent() } else { p.fg }))
                            .fill(if on { p.accent } else { p.bg });
                    if ui.add_enabled(has_runs, btn).on_hover_text(tip).clicked() {
                        if let Some(sel) = ui_st.selected_block {
                            undo.push_office(doc);
                            apply_style_to_block(&mut doc.blocks[sel], apply_fn);
                            mutated = true;
                        }
                    }
                }

                // Hyperlink editor on selected text block
                if let Some(sel) = ui_st.selected_block.filter(|_| has_runs) {
                    if ui_st.link_draft_block != Some(sel) {
                        ui_st.link_url_draft = block_first_link(&doc.blocks[sel]).unwrap_or_default();
                        ui_st.link_draft_block = Some(sel);
                    }
                    ui.menu_button("Link", |ui| {
                        ui.label(RichText::new("Hyperlink URL:").small().color(p.dim));
                        ui.add(
                            TextEdit::singleline(&mut ui_st.link_url_draft)
                                .desired_width(220.0)
                                .hint_text("https://..."),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Apply").clicked() {
                                undo.push_office(doc);
                                let trimmed = ui_st.link_url_draft.trim();
                                let link = if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) };
                                set_block_link(&mut doc.blocks[sel], link);
                                mutated = true;
                                ui.close();
                            }
                            if ui.button("Clear").clicked() {
                                undo.push_office(doc);
                                ui_st.link_url_draft.clear();
                                set_block_link(&mut doc.blocks[sel], None);
                                mutated = true;
                                ui.close();
                            }
                        });
                    });
                }

                ui.separator();

                // Alignment buttons
                let cur_align = ui_st.selected_block.and_then(|i| doc.blocks.get(i)).and_then(block_align);
                for (label, align) in [
                    ("L", TextAlign::Left),
                    ("C", TextAlign::Center),
                    ("R", TextAlign::Right),
                    ("J", TextAlign::Justify),
                ] {
                    let active = cur_align == Some(align);
                    let btn = egui::Button::new(RichText::new(label).small().color(if active {
                        p.on_accent()
                    } else {
                        p.fg
                    }))
                    .fill(if active { p.accent } else { p.bg });
                    if ui.add_enabled(cur_align.is_some(), btn).on_hover_text(format!("Align {align:?}")).clicked() {
                        if let Some(sel) = ui_st.selected_block {
                            undo.push_office(doc);
                            set_block_align(&mut doc.blocks[sel], align);
                            mutated = true;
                        }
                    }
                }

                ui.separator();

                // Insert menu
                ui.menu_button("+ Insert", |ui| {
                    let insert_at = ui_st.selected_block.map_or(doc.blocks.len(), |i| (i + 1).min(doc.blocks.len()));
                    if ui.button("Paragraph").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(
                            insert_at,
                            RichBlock::Paragraph {
                                align: TextAlign::Left,
                                runs: vec![RichRun::plain("New paragraph")],
                            },
                        );
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                    if ui.button("Heading").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(
                            insert_at,
                            RichBlock::Heading {
                                level: 2,
                                align: TextAlign::Left,
                                runs: vec![RichRun::plain("Section Heading")],
                            },
                        );
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                    if ui.button("Bullet List").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(
                            insert_at,
                            RichBlock::BulletList(vec![RichListItem {
                                level: 0,
                                runs: vec![RichRun::plain("List item")],
                            }]),
                        );
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                    if ui.button("Numbered List").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(
                            insert_at,
                            RichBlock::OrderedList(vec![RichListItem {
                                level: 0,
                                runs: vec![RichRun::plain("First item")],
                            }]),
                        );
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                    if ui.button("Table (3x2)").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(
                            insert_at,
                            RichBlock::Table {
                                rows: vec![
                                    vec![
                                        RichTableCell::text("Column 1", true),
                                        RichTableCell::text("Column 2", true),
                                        RichTableCell::text("Column 3", true),
                                    ],
                                    vec![
                                        RichTableCell::text("", false),
                                        RichTableCell::text("", false),
                                        RichTableCell::text("", false),
                                    ],
                                ],
                            },
                        );
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                    if ui.button("Image from Disk…").clicked() {
                        toolbar.events.push(DocViewEvent::RequestInsertImage { insert_at });
                        ui.close();
                    }
                    if ui.button("Page Break").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(insert_at, RichBlock::PageBreak);
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                    if ui.button("Horizontal Rule").clicked() {
                        undo.push_office(doc);
                        doc.blocks.insert(insert_at, RichBlock::Rule);
                        ui_st.selected_block = Some(insert_at);
                        mutated = true;
                        ui.close();
                    }
                });

                // Block movement & delete
                if let Some(sel) = ui_st.selected_block {
                    if ui.add_enabled(sel > 0, egui::Button::new("Up")).on_hover_text("Move block up").clicked() {
                        undo.push_office(doc);
                        doc.blocks.swap(sel, sel - 1);
                        ui_st.selected_block = Some(sel - 1);
                        mutated = true;
                    }
                    if ui
                        .add_enabled(sel + 1 < doc.blocks.len(), egui::Button::new("Down"))
                        .on_hover_text("Move block down")
                        .clicked()
                    {
                        undo.push_office(doc);
                        doc.blocks.swap(sel, sel + 1);
                        ui_st.selected_block = Some(sel + 1);
                        mutated = true;
                    }
                    if ui
                        .button(RichText::new("Delete").color(p.danger()))
                        .on_hover_text("Delete selected block")
                        .clicked()
                    {
                        undo.push_office(doc);
                        doc.blocks.remove(sel);
                        ui_st.selected_block = None;
                        mutated = true;
                    }
                }

                // Right-side controls: Readable/Fit & Explicit Convert/Export
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toolbar.export_menu(
                        ui,
                        &[
                            Command::ExportPdf,
                            Command::ExportDocx,
                            Command::ExportMarkdown,
                            Command::ConvertToMarkdownTab,
                        ],
                    );
                    let w_lbl = if ui_st.readable_width { "Page Width" } else { "Full Width" };
                    if ui.button(w_lbl).clicked() {
                        ui_st.readable_width = !ui_st.readable_width;
                    }
                });
            });
        });
    mutated
}

fn show_block(
    ui: &mut Ui,
    uid: u64,
    idx: usize,
    is_selected: bool,
    doc: &RichDoc,
    ui_st: &mut OfficeUiState,
    p: &theme::Palette,
) -> Option<BlockEdit> {
    let mut edit = None;
    let border = if is_selected { Stroke::new(1.0, p.accent) } else { Stroke::NONE };
    let fill = if is_selected { p.bg } else { Color32::TRANSPARENT };

    let resp = Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            match &doc.blocks[idx] {
                RichBlock::Heading { level, align, runs } => {
                    let size = match level {
                        1 => 22.0,
                        2 => 18.0,
                        3 => 15.5,
                        _ => 13.5,
                    };
                    if is_selected {
                        edit = edit_runs_inline(ui, idx, runs, size, true);
                    } else {
                        show_runs_styled(ui, runs, size, true, false, *align, p);
                    }
                }
                RichBlock::Paragraph { align, runs } => {
                    if is_selected {
                        edit = edit_runs_inline(ui, idx, runs, 13.5, false);
                    } else {
                        show_runs_styled(ui, runs, 13.5, false, false, *align, p);
                    }
                }
                RichBlock::Quote { runs } => {
                    Frame::new()
                        .fill(p.bg)
                        .stroke(Stroke::new(1.0, p.line))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if is_selected {
                                edit = edit_runs_inline(ui, idx, runs, 13.0, false);
                            } else {
                                show_runs_styled(ui, runs, 13.0, false, true, TextAlign::Left, p);
                            }
                        });
                }
                RichBlock::Code { code, .. } => {
                    Frame::new()
                        .fill(p.bg)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if is_selected {
                                let mut draft = code.clone();
                                let r = ui.add(
                                    TextEdit::multiline(&mut draft)
                                        .id(ui.scope_id().with(("office-code-edit", idx)))
                                        .font(FontId::monospace(12.5))
                                        .desired_width(f32::INFINITY)
                                        .frame(Frame::NONE),
                                );
                                if r.changed() {
                                    edit = Some(BlockEdit::SetCode(draft));
                                }
                            } else {
                                ui.label(RichText::new(code).monospace().size(12.5).color(p.fg));
                            }
                        });
                }
                RichBlock::BulletList(items) => {
                    edit = show_list_block(ui, idx, false, items, is_selected, p, ui_st.nested.entry(idx).or_default());
                }
                RichBlock::OrderedList(items) => {
                    edit = show_list_block(ui, idx, true, items, is_selected, p, ui_st.nested.entry(idx).or_default());
                }
                RichBlock::Table { rows } => {
                    edit = show_table_block(ui, idx, rows, is_selected, p, ui_st.nested.entry(idx).or_default());
                }
                RichBlock::Image(img) => {
                    let media_bytes = doc.media.iter().find(|m| m.id == img.media_id).map(|m| &m.bytes);
                    edit = show_image_block(ui, uid, img, media_bytes, is_selected, p);
                }
                RichBlock::Rule => {
                    ui.separator();
                }
                RichBlock::PageBreak => {
                    ui.horizontal(|ui| {
                        ui.separator();
                        ui.label(RichText::new("Page Break").small().color(p.dim));
                        ui.separator();
                    });
                }
            }
        });

    if !is_selected && resp.response.interact(Sense::click()).clicked() {
        ui_st.selected_block = Some(idx);
        ui_st.draft_block = None;
        ui_st.link_draft_block = None;
    }
    edit
}

// TextEdit returns the new plain string. Apply just its changed UTF-8 span, preserving
// formatting and hyperlinks on every run outside the edit (including tables and lists).
fn replace_run_text(runs: &mut Vec<RichRun>, text: String) {
    if runs.is_empty() {
        runs.push(RichRun::plain(text));
        return;
    }
    if runs.len() == 1 || text.is_empty() {
        runs.truncate(1);
        runs[0].text = text;
        return;
    }
    let old = runs_plain_text(runs);
    let start: usize = old.chars().zip(text.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum();
    let suffix: usize = old[start..]
        .chars()
        .rev()
        .zip(text[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let end = old.len() - suffix;
    let replacement = &text[start..text.len() - suffix];
    let mut offset = 0;
    let mut inserted = false;
    let last = runs.len() - 1;
    for (i, run) in runs.iter_mut().enumerate() {
        let next = offset + run.text.len();
        if next > start || i == last {
            let from = start.saturating_sub(offset);
            let to = end.min(next).saturating_sub(offset);
            run.text.replace_range(from..to, if inserted { "" } else { replacement });
            inserted = true;
        }
        offset = next;
        if inserted && offset >= end {
            break;
        }
    }
    runs.retain(|run| !run.text.is_empty());
}

fn apply_block_edit(doc: &mut RichDoc, idx: usize, edit: BlockEdit) {
    let Some(block) = doc.blocks.get_mut(idx) else { return };
    match (block, edit) {
        (
            RichBlock::Heading { runs, .. } | RichBlock::Paragraph { runs, .. } | RichBlock::Quote { runs },
            BlockEdit::SetRuns(text),
        ) => {
            replace_run_text(runs, text);
        }
        (RichBlock::Code { code, .. }, BlockEdit::SetCode(new_code)) => {
            *code = new_code;
        }
        (RichBlock::BulletList(items) | RichBlock::OrderedList(items), BlockEdit::SetListItem { item_idx, text }) => {
            if let Some(item) = items.get_mut(item_idx) {
                replace_run_text(&mut item.runs, text);
            }
        }
        (RichBlock::BulletList(items) | RichBlock::OrderedList(items), BlockEdit::RemoveListItem(rm)) => {
            if rm < items.len() {
                items.remove(rm);
            }
        }
        (RichBlock::BulletList(items) | RichBlock::OrderedList(items), BlockEdit::AddListItem) => {
            items.push(RichListItem { level: 0, runs: vec![RichRun::plain("New item")] });
        }
        (RichBlock::Table { rows }, BlockEdit::AddTableRow) => {
            let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
            rows.push(vec![RichTableCell::text("", false); cols]);
        }
        (RichBlock::Table { rows }, BlockEdit::AddTableCol) => {
            for (r_i, row) in rows.iter_mut().enumerate() {
                row.push(RichTableCell::text("", r_i == 0));
            }
        }
        (RichBlock::Table { rows }, BlockEdit::PopTableRow) => {
            if rows.len() > 1 {
                rows.pop();
            }
        }
        (RichBlock::Table { rows }, BlockEdit::PopTableCol) => {
            for row in rows.iter_mut() {
                if row.len() > 1 {
                    row.pop();
                }
            }
        }
        (RichBlock::Table { rows }, BlockEdit::SetTableCell { row, col, text }) => {
            if let Some(r) = rows.get_mut(row) {
                while r.len() <= col {
                    r.push(RichTableCell::text("", row == 0));
                }
                replace_run_text(&mut r[col].runs, text);
            }
        }
        (RichBlock::Image(img), BlockEdit::SetImageAlt(alt)) => {
            img.alt = alt;
        }
        (RichBlock::Image(img), BlockEdit::SetImageWidth(w)) => {
            img.width_pt = Some(w);
        }
        _ => {}
    }
}

fn edit_runs_inline(ui: &mut Ui, idx: usize, runs: &[RichRun], size: f32, bold_default: bool) -> Option<BlockEdit> {
    let mut text = runs_plain_text(runs);
    let font = if !bold_default && runs.first().is_some_and(|r| r.style.code) {
        FontId::monospace(size)
    } else {
        FontId::proportional(size)
    };
    let resp = ui.add(
        TextEdit::multiline(&mut text)
            .id(ui.scope_id().with(("office-block-edit", idx)))
            .font(font)
            .desired_width(f32::INFINITY)
            .desired_rows(1)
            .frame(Frame::NONE),
    );
    if resp.changed() {
        return Some(BlockEdit::SetRuns(text));
    }
    None
}

/// Adapts a document-specified RGB text color so it remains legible on Drin's active theme
/// background (e.g. lifts `#000000` black or `#2F5496` dark navy on dark themes while preserving
/// hue, and leaves colors untouched on light themes).
pub(super) fn adapt_color_for_bg(rgb: [u8; 3], bg: Color32, fallback_fg: Color32) -> Color32 {
    let bg_luma = (0.2126 * f32::from(bg.r()) + 0.7152 * f32::from(bg.g()) + 0.0722 * f32::from(bg.b())) / 255.0;
    let r = f32::from(rgb[0]) / 255.0;
    let g = f32::from(rgb[1]) / 255.0;
    let b = f32::from(rgb[2]) / 255.0;
    let fg_luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let sat = max_c - min_c;

    if bg_luma < 0.4 {
        // Dark surface: near-black neutral text maps directly to theme foreground.
        if sat < 0.08 && fg_luma < 0.35 {
            return fallback_fg;
        }
        // Lift dark saturated colors (Word heading blue, hyperlink blue, dark red/green) while preserving hue.
        if fg_luma < 0.50 {
            let target = 0.62;
            let lift = ((target - fg_luma) / (1.0 - fg_luma).max(0.05)).clamp(0.0, 0.85);
            let nr = (r + (1.0 - r) * lift).clamp(0.0, 1.0);
            let ng = (g + (1.0 - g) * lift).clamp(0.0, 1.0);
            let nb = (b + (1.0 - b) * lift).clamp(0.0, 1.0);
            return Color32::from_rgb((nr * 255.0) as u8, (ng * 255.0) as u8, (nb * 255.0) as u8);
        }
    } else if bg_luma > 0.7 && sat < 0.08 && fg_luma > 0.82 {
        // Light surface: near-white text becomes theme foreground so it isn't invisible.
        return fallback_fg;
    }
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

fn show_runs_styled(
    ui: &mut Ui,
    runs: &[RichRun],
    size: f32,
    force_bold: bool,
    force_italic: bool,
    align: TextAlign,
    p: &theme::Palette,
) {
    let wrap_w = ui.available_width().max(40.0);
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping { max_width: wrap_w, ..Default::default() },
        ..Default::default()
    };
    let mut any_bold = force_bold;
    let mut all_bold = force_bold;
    for run in runs {
        let is_bold = force_bold || run.style.bold;
        any_bold |= is_bold;
        all_bold &= is_bold;
        let run_size = run.style.font_size_pt.map_or(size, |pt| (f32::from(pt) * 1.15).clamp(10.0, 34.0));
        let mut fmt = egui::TextFormat {
            font_id: if run.style.code { FontId::monospace(run_size * 0.92) } else { FontId::proportional(run_size) },
            color: if run.link.is_some() {
                p.accent_text
            } else if let Some(rgb) = run.style.color {
                adapt_color_for_bg(rgb, p.surface, p.fg)
            } else {
                p.fg
            },
            ..Default::default()
        };
        if force_italic || run.style.italic {
            fmt.italics = true;
        }
        if run.style.underline || run.link.is_some() {
            fmt.underline = Stroke::new(1.0, fmt.color);
        }
        if run.style.strike {
            fmt.strikethrough = Stroke::new(1.0, fmt.color);
        }
        if let Some([r, g, b]) = run.style.highlight {
            fmt.background = Color32::from_rgba_unmultiplied(r, g, b, 90);
        }
        job.append(&run.text, 0.0, fmt);
    }

    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let galley_sz = galley.size();
    let x_offset = match align {
        TextAlign::Center => ((wrap_w - galley_sz.x) * 0.5).max(0.0),
        TextAlign::Right => (wrap_w - galley_sz.x).max(0.0),
        TextAlign::Left | TextAlign::Justify => 0.0,
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(wrap_w, galley_sz.y.max(size)), Sense::hover());
    let pos = egui::pos2(rect.left() + x_offset, rect.top());
    let painter = ui.painter();
    painter.galley(pos, galley.clone(), p.fg);

    // Inter Regular has no bundled Bold TTF; paint a crisp +0.55 px horizontal faux-bold pass.
    if any_bold {
        if all_bold {
            painter.galley(pos + egui::vec2(0.55, 0.0), galley, p.fg);
        } else {
            let mut bold_job = egui::text::LayoutJob {
                wrap: egui::text::TextWrapping { max_width: wrap_w, ..Default::default() },
                ..Default::default()
            };
            for run in runs {
                let is_bold = force_bold || run.style.bold;
                let run_size = run.style.font_size_pt.map_or(size, |pt| (f32::from(pt) * 1.15).clamp(10.0, 34.0));
                let color = if !is_bold {
                    Color32::TRANSPARENT
                } else if run.link.is_some() {
                    p.accent_text
                } else if let Some(rgb) = run.style.color {
                    adapt_color_for_bg(rgb, p.surface, p.fg)
                } else {
                    p.fg
                };
                let mut fmt = egui::TextFormat {
                    font_id: if run.style.code {
                        FontId::monospace(run_size * 0.92)
                    } else {
                        FontId::proportional(run_size)
                    },
                    color,
                    ..Default::default()
                };
                if force_italic || run.style.italic {
                    fmt.italics = true;
                }
                bold_job.append(&run.text, 0.0, fmt);
            }
            let bold_galley = ui.fonts_mut(|f| f.layout_job(bold_job));
            painter.galley(pos + egui::vec2(0.55, 0.0), bold_galley, p.fg);
        }
    }
}

fn show_list_block(
    ui: &mut Ui,
    block_idx: usize,
    ordered: bool,
    items: &[RichListItem],
    is_selected: bool,
    p: &theme::Palette,
    layout: &mut Rows,
) -> Option<BlockEdit> {
    let mut edit = None;
    let mut focused = None;
    let estimate = ui.spacing().interact_size.y;
    layout.show(
        ui,
        items.len(),
        ui.spacing().item_spacing.y,
        |_| estimate,
        |ui, i| {
            let item = &items[i];
            ui.horizontal_top(|ui| {
                ui.add_space(f32::from(item.level.min(5)) * 16.0);
                let marker = if ordered { format!("{}.", i + 1) } else { "•".to_owned() };
                ui.label(RichText::new(marker).size(13.5).color(p.dim));
                if is_selected {
                    let mut txt = runs_plain_text(&item.runs);
                    let r = ui.add(
                        TextEdit::singleline(&mut txt)
                            .id(ui.scope_id().with(("office-list-item", block_idx, i)))
                            .desired_width((ui.available_width() - 80.0).max(80.0)),
                    );
                    if r.has_focus() {
                        focused = Some(i);
                    }
                    if r.changed() {
                        edit = Some(BlockEdit::SetListItem { item_idx: i, text: txt });
                    }
                    if ui.small_button("-").on_hover_text("Remove item").clicked() {
                        edit = Some(BlockEdit::RemoveListItem(i));
                    }
                } else {
                    show_runs_styled(ui, &item.runs, 13.5, false, false, TextAlign::Left, p);
                }
            });
        },
    );
    layout.focused = focused;
    if is_selected {
        ui.horizontal(|ui| {
            if ui.small_button("+ Add Item").clicked() {
                edit = Some(BlockEdit::AddListItem);
            }
        });
    }
    edit
}

fn compute_table_col_widths(rows: &[Vec<RichTableCell>], cols: usize, total_w: f32) -> Vec<f32> {
    if cols == 0 {
        return Vec::new();
    }
    let mut weights = vec![4.0f32; cols];
    for row in rows.iter().take(64) {
        let mut col = 0usize;
        for cell in row {
            let span = (cell.colspan.max(1) as usize).min(cols.saturating_sub(col));
            if span == 1 && col < cols {
                let len = cell.plain_text().chars().count().min(120) as f32;
                let w = len.sqrt().max(2.0);
                if w > weights[col] {
                    weights[col] = w;
                }
            }
            col += span.max(1);
            if col >= cols {
                break;
            }
        }
    }
    let sum: f32 = weights.iter().sum::<f32>().max(1.0);
    let min_col = (total_w / cols as f32).min(56.0);
    let mut widths: Vec<f32> = weights.iter().map(|w| (total_w * (*w / sum)).max(min_col)).collect();
    let actual_sum: f32 = widths.iter().sum();
    if actual_sum > total_w && actual_sum > 0.0 {
        let scale = total_w / actual_sum;
        for w in &mut widths {
            *w *= scale;
        }
    }
    widths
}

fn show_table_block(
    ui: &mut Ui,
    block_idx: usize,
    rows: &[Vec<RichTableCell>],
    is_selected: bool,
    p: &theme::Palette,
    layout: &mut Rows,
) -> Option<BlockEdit> {
    let mut edit = None;
    let cols = *layout.columns.get_or_insert_with(|| {
        rows.iter().map(|r| r.iter().map(|c| c.colspan.max(1) as usize).sum::<usize>()).max().unwrap_or(1).max(1)
    });
    let total_w = ui.available_width().max(160.0);
    let col_widths = compute_table_col_widths(rows, cols, total_w);

    if is_selected {
        ui.horizontal(|ui| {
            if ui.small_button("+ Row").clicked() {
                edit = Some(BlockEdit::AddTableRow);
            }
            if ui.small_button("+ Col").clicked() {
                edit = Some(BlockEdit::AddTableCol);
            }
            if rows.len() > 1 && ui.small_button("- Row").clicked() {
                edit = Some(BlockEdit::PopTableRow);
            }
            if cols > 1 && ui.small_button("- Col").clicked() {
                edit = Some(BlockEdit::PopTableCol);
            }
        });
        ui.add_space(4.0);
    }

    let mut focused = None;
    let estimate = ui.text_style_height(&egui::TextStyle::Body) + 14.;
    layout.show(
        ui,
        rows.len(),
        0.,
        |_| estimate,
        |ui, r_i| {
            let row = &rows[r_i];
            let pad_x = 6.0f32;
            let pad_y = 4.0f32;

            // Build cell slots with exact column X offsets & widths (honoring colspan).
            let mut slots: Vec<(usize, f32, f32, Option<&RichTableCell>)> = Vec::with_capacity(cols);
            let mut col = 0usize;
            let mut x = 0.0f32;
            for (c_i, cell) in row.iter().enumerate() {
                if col >= cols {
                    break;
                }
                let span = (cell.colspan.max(1) as usize).min(cols - col);
                let w: f32 = col_widths[col..col + span].iter().sum();
                slots.push((c_i, x, w, Some(cell)));
                x += w;
                col += span;
            }
            while col < cols {
                let w = col_widths[col];
                slots.push((col, x, w, None));
                x += w;
                col += 1;
            }

            if is_selected {
                // Editable mode: equal-width wrapping multiline TextEdits per cell.
                let mut row_h = 26.0f32;
                let row_top = ui.cursor().min;
                for &(c_i, cx, cw, cell) in &slots {
                    let inner_w = (cw - pad_x * 2.0).max(24.0);
                    let rect = egui::Rect::from_min_size(egui::pos2(row_top.x + cx, row_top.y), egui::vec2(cw, 26.0));
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(pad_x, pad_y)))
                            .layout(Layout::top_down(Align::LEFT)),
                    );
                    child.set_width(inner_w);
                    child.set_max_width(inner_w);
                    let mut txt = cell.map_or_else(String::new, RichTableCell::plain_text);
                    let r = child.add(
                        TextEdit::multiline(&mut txt)
                            .id(child.scope_id().with(("office-cell", block_idx, r_i, c_i)))
                            .desired_width(inner_w)
                            .desired_rows(1)
                            .frame(Frame::NONE),
                    );
                    if r.has_focus() {
                        focused = Some(r_i);
                    }
                    if r.changed() {
                        edit = Some(BlockEdit::SetTableCell { row: r_i, col: c_i, text: txt });
                    }
                    row_h = row_h.max(r.rect.height() + pad_y * 2.0);
                }
                let (row_rect, _) = ui.allocate_exact_size(egui::vec2(total_w, row_h), Sense::hover());
                let painter = ui.painter();
                for &(_, cx, cw, cell) in &slots {
                    let cell_rect = egui::Rect::from_min_size(
                        egui::pos2(row_rect.left() + cx, row_rect.top()),
                        egui::vec2(cw, row_h),
                    );
                    let is_hdr = r_i == 0 && cell.is_some_and(|c| c.header);
                    if is_hdr {
                        painter.rect_filled(cell_rect, 0.0, p.raised().gamma_multiply(0.35));
                    }
                    painter.rect_stroke(cell_rect, 0.0, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                }
            } else {
                // Read mode: measure wrapped galleys first so every cell border in the row has equal height.
                let cell_font = 12.5f32;
                let mut measured = Vec::with_capacity(slots.len());
                let mut row_h = cell_font + pad_y * 2.0 + 4.0;
                for &(_, cx, cw, cell) in &slots {
                    let is_hdr = r_i == 0 && cell.is_some_and(|c| c.header);
                    let inner_w = (cw - pad_x * 2.0).max(20.0);
                    let mut job = egui::text::LayoutJob {
                        wrap: egui::text::TextWrapping { max_width: inner_w, ..Default::default() },
                        ..Default::default()
                    };
                    let mut any_bold = is_hdr;
                    if let Some(c) = cell {
                        for run in &c.runs {
                            any_bold |= run.style.bold;
                            let mut fmt = egui::TextFormat {
                                font_id: if run.style.code {
                                    FontId::monospace(cell_font * 0.92)
                                } else {
                                    FontId::proportional(cell_font)
                                },
                                color: if run.link.is_some() {
                                    p.accent_text
                                } else if let Some(rgb) = run.style.color {
                                    adapt_color_for_bg(rgb, p.surface, p.fg)
                                } else {
                                    p.fg
                                },
                                ..Default::default()
                            };
                            if run.style.italic {
                                fmt.italics = true;
                            }
                            if run.style.underline || run.link.is_some() {
                                fmt.underline = Stroke::new(1.0, fmt.color);
                            }
                            if run.style.strike {
                                fmt.strikethrough = Stroke::new(1.0, fmt.color);
                            }
                            job.append(&run.text, 0.0, fmt);
                        }
                    }
                    let galley = if job.text.is_empty() {
                        None
                    } else {
                        let g = ui.fonts_mut(|f| f.layout_job(job));
                        row_h = row_h.max(g.size().y + pad_y * 2.0);
                        Some(g)
                    };
                    measured.push((cx, cw, is_hdr, galley, any_bold));
                }

                let (row_rect, _) = ui.allocate_exact_size(egui::vec2(total_w, row_h), Sense::hover());
                let painter = ui.painter();
                for (cx, cw, is_hdr, galley, any_bold) in measured {
                    let cell_rect = egui::Rect::from_min_size(
                        egui::pos2(row_rect.left() + cx, row_rect.top()),
                        egui::vec2(cw, row_h),
                    );
                    let fill = if is_hdr {
                        p.raised()
                    } else if r_i % 2 == 1 {
                        p.bg
                    } else {
                        p.surface
                    };
                    painter.rect_filled(cell_rect, 0.0, fill);
                    painter.rect_stroke(cell_rect, 0.0, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                    if let Some(g) = galley {
                        let pos = egui::pos2(cell_rect.left() + pad_x, cell_rect.top() + pad_y);
                        let clipped = painter.with_clip_rect(cell_rect.shrink2(egui::vec2(2.0, 1.0)));
                        clipped.galley(pos, g.clone(), p.fg);
                        if any_bold {
                            clipped.galley(pos + egui::vec2(0.5, 0.0), g, p.fg);
                        }
                    }
                }
            }
        },
    );
    layout.focused = focused;
    edit
}

fn show_image_block(
    ui: &mut Ui,
    uid: u64,
    img: &RichImage,
    media_bytes: Option<&Arc<Vec<u8>>>,
    is_selected: bool,
    p: &theme::Palette,
) -> Option<BlockEdit> {
    let mut edit = None;
    let avail_w = ui.available_width().max(120.0);
    let tex = media_bytes.and_then(|b| image_cache::get_or_load_encoded(ui.ctx(), uid, &img.media_id, b));

    let layout = match img.align {
        TextAlign::Center => Layout::top_down(Align::Center),
        TextAlign::Right => Layout::top_down(Align::RIGHT),
        TextAlign::Left | TextAlign::Justify => Layout::top_down(Align::LEFT),
    };
    ui.with_layout(layout, |ui| {
        if let Some(handle) = tex {
            let nat = handle.size_vec2();
            let aspect = if nat.y > 0.0 { nat.x / nat.y } else { 1.5 };
            let target_w = img.width_pt.map_or(nat.x.min(avail_w), |w| (w as f32).min(avail_w)).clamp(48.0, avail_w);
            let target_h = (target_w / aspect).clamp(32.0, 900.0);
            let resp = ui.image(SizedTexture::new(handle.id(), egui::vec2(target_w, target_h)));
            if !img.alt.is_empty() && !is_selected {
                resp.on_hover_text(&img.alt);
            }
        } else {
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let lbl = if img.alt.is_empty() {
                        format!("Embedded image ({})", img.media_id)
                    } else {
                        format!("Embedded image: {}", img.alt)
                    };
                    ui.label(RichText::new(lbl).color(p.dim));
                });
        }
    });

    if is_selected {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Alt:").small().color(p.dim));
            let mut alt_draft = img.alt.clone();
            if ui
                .add(
                    TextEdit::singleline(&mut alt_draft)
                        .id(ui.scope_id().with(("office-img-alt", uid, &img.media_id)))
                        .desired_width(180.0)
                        .hint_text("Caption / alt text"),
                )
                .changed()
            {
                edit = Some(BlockEdit::SetImageAlt(alt_draft));
            }
            for (lbl, w) in [("Small", 200u32), ("Medium", 400), ("Large", 640)] {
                if ui.small_button(lbl).clicked() {
                    edit = Some(BlockEdit::SetImageWidth(w));
                }
            }
        });
    }
    edit
}

fn block_kind_label(b: &RichBlock) -> &'static str {
    match b {
        RichBlock::Heading { level: 1, .. } => "Heading 1",
        RichBlock::Heading { level: 2, .. } => "Heading 2",
        RichBlock::Heading { level: 3, .. } => "Heading 3",
        RichBlock::Heading { .. } => "Heading 4",
        RichBlock::Paragraph { .. } => "Normal",
        RichBlock::Quote { .. } => "Quote",
        RichBlock::Code { .. } => "Code Block",
        RichBlock::BulletList(_) => "Bullet List",
        RichBlock::OrderedList(_) => "Numbered List",
        RichBlock::Table { .. } => "Table",
        RichBlock::Image(_) => "Image",
        RichBlock::Rule => "Rule",
        RichBlock::PageBreak => "Page Break",
    }
}

fn convert_block_kind(block: &mut RichBlock, target: u8) {
    let (align, runs) = match block {
        RichBlock::Heading { align, runs, .. } | RichBlock::Paragraph { align, runs } => (*align, runs.clone()),
        RichBlock::Quote { runs } => (TextAlign::Left, runs.clone()),
        RichBlock::Code { code, .. } => (TextAlign::Left, vec![RichRun::plain(code.clone())]),
        _ => return,
    };
    *block = match target {
        0 => RichBlock::Paragraph { align, runs },
        1..=4 => RichBlock::Heading { level: target, align, runs },
        10 => RichBlock::Quote { runs },
        11 => RichBlock::Code { lang: String::new(), code: runs_plain_text(&runs) },
        _ => return,
    };
}

fn block_first_style(b: &RichBlock) -> Option<RunStyle> {
    match b {
        RichBlock::Heading { runs, .. } | RichBlock::Paragraph { runs, .. } | RichBlock::Quote { runs } => {
            Some(runs.first().map(|r| r.style.clone()).unwrap_or_default())
        }
        RichBlock::BulletList(items) | RichBlock::OrderedList(items) => {
            Some(items.first().and_then(|i| i.runs.first()).map(|r| r.style.clone()).unwrap_or_default())
        }
        _ => None,
    }
}

fn apply_style_to_block(b: &mut RichBlock, f: fn(&mut RunStyle)) {
    match b {
        RichBlock::Heading { runs, .. } | RichBlock::Paragraph { runs, .. } | RichBlock::Quote { runs } => {
            for r in runs {
                f(&mut r.style);
            }
        }
        RichBlock::BulletList(items) | RichBlock::OrderedList(items) => {
            for item in items {
                for r in &mut item.runs {
                    f(&mut r.style);
                }
            }
        }
        _ => {}
    }
}

fn toggle_bold(s: &mut RunStyle) {
    s.bold = !s.bold;
}
fn toggle_italic(s: &mut RunStyle) {
    s.italic = !s.italic;
}
fn toggle_underline(s: &mut RunStyle) {
    s.underline = !s.underline;
}
fn toggle_strike(s: &mut RunStyle) {
    s.strike = !s.strike;
}
fn toggle_code(s: &mut RunStyle) {
    s.code = !s.code;
}

fn block_align(b: &RichBlock) -> Option<TextAlign> {
    match b {
        RichBlock::Heading { align, .. } | RichBlock::Paragraph { align, .. } => Some(*align),
        RichBlock::Image(img) => Some(img.align),
        _ => None,
    }
}

fn set_block_align(b: &mut RichBlock, align: TextAlign) {
    match b {
        RichBlock::Heading { align: a, .. } | RichBlock::Paragraph { align: a, .. } => *a = align,
        RichBlock::Image(img) => img.align = align,
        _ => {}
    }
}

fn block_first_link(b: &RichBlock) -> Option<String> {
    match b {
        RichBlock::Heading { runs, .. } | RichBlock::Paragraph { runs, .. } | RichBlock::Quote { runs } => {
            runs.iter().find_map(|r| r.link.clone())
        }
        RichBlock::BulletList(items) | RichBlock::OrderedList(items) => {
            items.iter().flat_map(|i| &i.runs).find_map(|r| r.link.clone())
        }
        _ => None,
    }
}

fn set_block_link(b: &mut RichBlock, link: Option<String>) {
    match b {
        RichBlock::Heading { runs, .. } | RichBlock::Paragraph { runs, .. } | RichBlock::Quote { runs } => {
            for r in runs {
                r.link = link.clone();
            }
        }
        RichBlock::BulletList(items) | RichBlock::OrderedList(items) => {
            for item in items {
                for r in &mut item.runs {
                    r.link = link.clone();
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_across_unicode_runs_preserves_surrounding_styles_and_links() {
        let style = RunStyle { bold: true, ..Default::default() };
        let mut runs = vec![
            RichRun::styled("café ", style.clone()),
            RichRun::plain("変更"),
            RichRun::link("雪❄", "https://example.org"),
        ];
        replace_run_text(&mut runs, "café 🎹雪❄".into());
        assert_eq!(runs[0].style, style);
        assert_eq!(runs[1].text, "🎹");
        assert_eq!(runs[2].link.as_deref(), Some("https://example.org"));
        replace_run_text(&mut runs, "caf❄".into());
        assert_eq!(runs_plain_text(&runs), "caf❄");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].style, style);
        assert_eq!(runs[1].link.as_deref(), Some("https://example.org"));
        replace_run_text(&mut runs, "caf❄!".into());
        assert_eq!(runs_plain_text(&runs), "caf❄!");
    }

    #[test]
    fn undo_groups_typing_only_inside_the_same_field() {
        let mut st = OfficeUiState::default();
        let cell = |col| BlockEdit::SetTableCell { row: 0, col, text: "x".into() };
        assert!(st.starts_undo_step(0, &cell(1)));
        assert!(!st.starts_undo_step(0, &cell(1)));
        assert!(st.starts_undo_step(0, &cell(2)));
        assert!(st.starts_undo_step(1, &cell(2)));
        st.link_draft_block = Some(1);
        st.reset_drafts();
        assert!(st.link_draft_block.is_none());
        assert!(st.starts_undo_step(1, &cell(2)));
    }
}
