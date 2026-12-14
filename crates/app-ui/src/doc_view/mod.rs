//! Format-native viewers and editors for Office (`drin.office`) and PDF (`drin.pdf`) documents.
//!
//! Replaces raw Markdown text editing for `.docx`, `.odt`, `.rtf`, `.xlsx`, and `.pdf` with
//! dedicated Drin Pro surfaces (Office rich-text editor, virtualized spreadsheet grid, visual
//! PDF viewer & incremental annotator) and safe in-memory CPU image rendering via `softrender`.

pub mod image_cache;
pub mod office_view;
mod pdf_cache;
pub mod pdf_view;
pub mod slides_view;
pub mod workbook_view;

use crate::commands::Command;
use doc_codecs::{
    pdf_doc::PdfOverlay,
    rich::{guess_mime, RichBlock, RichImage, TextAlign},
    NativeDocument,
};
use egui::{Context, Ui};

const MAX_UNDO_DEPTH: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocViewEvent {
    RunCommand(Command),
    RequestInsertImage { insert_at: usize },
}

#[derive(Default)]
pub struct UndoStack {
    undo: Vec<NativeDocument>,
    redo: Vec<NativeDocument>,
}

impl UndoStack {
    fn push(&mut self, doc: NativeDocument) {
        if self.undo.len() >= MAX_UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.undo.push(doc);
        self.redo.clear();
    }

    pub fn push_office(&mut self, doc: &doc_codecs::rich::RichDoc) {
        self.push(NativeDocument::Office(doc.clone()));
    }

    pub fn push_workbook(&mut self, wb: &doc_codecs::xlsx_workbook::Workbook) {
        self.push(NativeDocument::Workbook(wb.clone()));
    }

    pub fn push_pdf(&mut self, pdf: &doc_codecs::pdf_doc::PdfDocument) {
        self.push(NativeDocument::Pdf(pdf.clone()));
    }

    pub fn undo(&mut self, doc: &mut NativeDocument) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        if self.redo.len() >= MAX_UNDO_DEPTH {
            self.redo.remove(0);
        }
        self.redo.push(std::mem::replace(doc, prev));
        true
    }

    pub fn redo(&mut self, doc: &mut NativeDocument) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        if self.undo.len() >= MAX_UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.undo.push(std::mem::replace(doc, next));
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

pub struct NativeDocState {
    pub doc: NativeDocument,
    pub dirty: bool,
    pub revision: u64,
    undo: UndoStack,
    retained: std::sync::OnceLock<(usize, usize)>,
    pub office: office_view::OfficeUiState,
    pub workbook: workbook_view::WorkbookUiState,
    pub slides: slides_view::SlidesUiState,
    pub pdf: pdf_view::PdfUiState,
}

impl NativeDocState {
    pub fn new(doc: NativeDocument) -> Self {
        Self {
            doc,
            dirty: false,
            revision: 0,
            undo: UndoStack::default(),
            retained: std::sync::OnceLock::new(),
            office: office_view::OfficeUiState::default(),
            workbook: workbook_view::WorkbookUiState::default(),
            slides: slides_view::SlidesUiState::default(),
            pdf: pdf_view::PdfUiState::default(),
        }
    }

    #[cfg(test)]
    pub fn snapshot_undo(&mut self) {
        self.retained.take();
        self.undo.push(self.doc.clone());
    }

    pub fn mark_edited(&mut self) {
        self.retained.take();
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    pub fn replace_office_text(&mut self, text: &str) -> bool {
        let NativeDocument::Office(doc) = &mut self.doc else { return false };
        let parsed = doc_codecs::rich::RichDoc::from_markdown(text);
        if parsed.blocks == doc.blocks {
            return false;
        }
        self.undo.push_office(doc);
        doc.blocks = parsed.blocks;
        self.office.after_edit(self.undo.undo.last(), doc);
        self.finish_history_change();
        true
    }

    pub fn undo(&mut self) -> bool {
        if !self.undo.undo(&mut self.doc) {
            return false;
        }
        if let NativeDocument::Office(doc) = &self.doc {
            self.office.after_edit(self.undo.redo.last(), doc);
        }
        self.finish_history_change();
        true
    }

    pub fn redo(&mut self) -> bool {
        if !self.undo.redo(&mut self.doc) {
            return false;
        }
        if let NativeDocument::Office(doc) = &self.doc {
            self.office.after_edit(self.undo.undo.last(), doc);
        }
        self.finish_history_change();
        true
    }

    fn finish_history_change(&mut self) {
        self.workbook.draft_synced_for = None;
        self.pdf.selected_overlay = None;
        self.mark_edited();
    }

    #[cfg(test)]
    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    #[cfg(test)]
    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    pub fn clear_undo(&mut self) {
        self.retained.take();
        self.undo.clear();
    }

    pub fn memory_bytes(&self) -> usize {
        self.sizes().1
    }
    pub fn live_bytes(&self) -> usize {
        self.sizes().0
    }
    fn sizes(&self) -> (usize, usize) {
        // Window admission runs every frame. Traverse allocations once per revision,
        // counting shared rows, blocks and image payloads across both history stacks.
        *self.retained.get_or_init(|| {
            let mut seen = std::collections::HashSet::new();
            let mut size = |doc: &NativeDocument| Self::retained_size(doc, &mut seen);
            let live = size(&self.doc);
            let total =
                self.undo.undo.iter().chain(&self.undo.redo).fold(live, |bytes, doc| bytes.saturating_add(size(doc)));
            (live, total)
        })
    }

    fn retained_size(doc: &NativeDocument, seen: &mut std::collections::HashSet<usize>) -> usize {
        let extra = match doc {
            NativeDocument::Office(d) => d.memory_bytes_with(seen),
            NativeDocument::Workbook(w) => w.memory_bytes_with(seen),
            NativeDocument::Presentation(s) => s.memory_bytes_with(seen),
            NativeDocument::Pdf(p) => p.memory_bytes_with(seen),
        };
        size_of::<NativeDocument>().saturating_add(extra)
    }

    pub fn kind_label(&self, codec_name: &str) -> String {
        match &self.doc {
            NativeDocument::Office(rich) => {
                let imgs = rich.media.len();
                if imgs > 0 {
                    format!("{codec_name} · {} blocks · {imgs} img", rich.blocks.len())
                } else {
                    format!("{codec_name} · {} blocks", rich.blocks.len())
                }
            }
            NativeDocument::Workbook(wb) => {
                let idx = self.workbook.active_sheet.min(wb.sheets.len().saturating_sub(1));
                let sname = wb.sheets.get(idx).map_or("Sheet1", |s| s.name.as_str());
                let rows = wb.sheets.get(idx).map_or(0, |s| s.rows.len());
                format!("{codec_name} · {sname} ({rows} rows)")
            }
            NativeDocument::Presentation(pres) => {
                let total = pres.slides.len().max(1);
                let cur = (self.slides.current_slide + 1).min(total);
                format!("{codec_name} · Slide {cur} / {total}")
            }
            NativeDocument::Pdf(pdf) => {
                let total = pdf.pages.len().max(1);
                let cur = (self.pdf.current_page + 1).min(total);
                format!("{codec_name} · Page {cur} / {total}")
            }
        }
    }

    /// Inserts an image picked from disk into the active Office or PDF document.
    pub fn insert_image_bytes(
        &mut self,
        insert_at: usize,
        filename: &str,
        bytes: Vec<u8>,
        remaining: usize,
    ) -> Result<(), String> {
        let mime = guess_mime(filename, &bytes);
        if !matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/bmp") {
            return Err(String::from("only PNG, JPEG, and BMP images are supported"));
        }
        if matches!(self.doc, NativeDocument::Pdf(_)) && !doc_codecs::pdf_incremental::supports_stamp(&bytes) {
            return Err("PDF stamps require a valid JPEG image.".to_owned());
        }
        // Keep redo intact if validation rejects the image.
        let mut updated = self.doc.clone();
        let selection = match &mut updated {
            NativeDocument::Office(rich) => {
                let id = format!("drin-img-{}-{}", self.revision, rich.media.len() + 1);
                rich.add_media(id.clone(), mime, bytes)?;
                let pos = insert_at.min(rich.blocks.len());
                rich.blocks.insert(
                    pos,
                    RichBlock::Image(RichImage {
                        media_id: id,
                        alt: filename.to_owned(),
                        width_pt: Some(360),
                        height_pt: None,
                        align: TextAlign::Center,
                    }),
                );
                Some(pos)
            }
            NativeDocument::Pdf(pdf) => {
                if pdf.pages.is_empty() {
                    return Err("The PDF has no pages.".to_owned());
                }
                let page_idx = insert_at.min(pdf.pages.len() - 1);
                let id = format!("drin-stamp-{}-{}", self.revision, pdf.stamp_media.len() + 1);
                pdf.add_stamp_media(id.clone(), mime, bytes)?;
                if let Some(page) = pdf.pages.get_mut(page_idx) {
                    let cx = page.width_pt() * 0.5;
                    let cy = page.height_pt() * 0.5;
                    page.overlays.push(PdfOverlay::ImageStamp {
                        rect: [cx - 90.0, cy - 60.0, cx + 90.0, cy + 60.0],
                        media_id: id,
                    });
                }
                None
            }
            NativeDocument::Workbook(_) => {
                return Err(String::from("image insertion is not supported in spreadsheets"))
            }
            NativeDocument::Presentation(_) => {
                return Err(String::from("image insertion is not supported in presentations"))
            }
        };
        // Undo retains the old model. Charge the new allocations only, including
        // copied metadata and page overlays, before changing history or revision.
        let mut seen = std::collections::HashSet::new();
        Self::retained_size(&self.doc, &mut seen);
        if Self::retained_size(&updated, &mut seen) > remaining {
            return Err("Not enough document memory for this image and its undo history.".into());
        }
        self.undo.push(std::mem::replace(&mut self.doc, updated));
        if let (Some(pos), NativeDocument::Office(rich)) = (selection, &self.doc) {
            self.office.selected_block = Some(pos);
            self.office.after_edit(self.undo.undo.last(), rich);
        }
        self.mark_edited();
        Ok(())
    }
}

struct NativeToolbar<'a> {
    settings: &'a app_io::Settings,
    events: Vec<DocViewEvent>,
}

impl NativeToolbar<'_> {
    fn export_menu(&mut self, ui: &mut Ui, commands: &[Command]) {
        ui.menu_button("Convert / Export", |ui| {
            self.export_items(ui, commands);
        });
    }

    fn export_items(&mut self, ui: &mut Ui, commands: &[Command]) {
        for &cmd in commands {
            if !crate::builtins::command_enabled(cmd, self.settings) {
                continue;
            }
            if let Some(info) = crate::commands::ALL.iter().find(|info| info.command == cmd) {
                if ui.button(crate::i18n::command_label(cmd, info.label).as_ref()).clicked() {
                    self.events.push(DocViewEvent::RunCommand(cmd));
                    ui.close();
                }
            }
        }
    }
}

/// Renders the native document editor/viewer for `state`, returning any emitted UI events.
pub fn show(ui: &mut Ui, uid: u64, state: &mut NativeDocState, settings: &app_io::Settings) -> Vec<DocViewEvent> {
    let mut toolbar = NativeToolbar { settings, events: Vec::new() };
    let mutated = match &mut state.doc {
        NativeDocument::Office(rich) => {
            office_view::show(ui, uid, rich, &mut state.office, &mut state.undo, &mut toolbar)
        }
        NativeDocument::Workbook(wb) => {
            workbook_view::show(ui, uid, state.revision, wb, &mut state.workbook, &mut state.undo, &mut toolbar)
        }
        NativeDocument::Presentation(pres) => slides_view::show(ui, uid, pres, &mut state.slides, &mut toolbar),
        NativeDocument::Pdf(pdf) => pdf_view::show(ui, uid, pdf, &mut state.pdf, &mut state.undo, &mut toolbar),
    };
    image_cache::finish_frame(ui.ctx(), uid);
    if mutated {
        state.mark_edited();
    }
    toolbar.events
}

pub fn forget_tab(ctx: &Context, uid: u64) {
    image_cache::forget_tab(ctx, uid);
    pdf_cache::release_cached(ctx, uid);
}

pub fn release_cached(ctx: &Context, uid: u64) {
    image_cache::release_cached(ctx, uid);
    pdf_cache::release_cached(ctx, uid);
}

#[cfg(test)]
mod tests;
