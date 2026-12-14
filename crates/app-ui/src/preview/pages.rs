//! CPU-only Paginated Document Viewer for `Preview::Pages` (zero GPU, zero animations, `Palette` tokens only).

use super::markdown::ParsedMarkdown;
use crate::{i18n::tr, theme};
use egui::{Align, ComboBox, Frame, Id, Key, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};
use formats::preview::DocumentPage;
use std::sync::{Arc, Mutex};

const READABLE_MAX_WIDTH: f32 = 720.0;

#[derive(Clone)]
struct PagesState {
    current_page: usize,
    jump_input: String,
    readable_width: bool,
    cached_page: Option<Arc<CachedPage>>,
}

struct CachedPage {
    revision: u64,
    page_idx: usize,
    parsed: Mutex<ParsedMarkdown>,
}

impl Default for PagesState {
    fn default() -> Self {
        Self { current_page: 0, jump_input: "1".to_owned(), readable_width: true, cached_page: None }
    }
}

impl PagesState {
    fn clamp_page(&mut self, total: usize) {
        if total == 0 {
            self.current_page = 0;
            self.jump_input.clear();
        } else {
            self.current_page = self.current_page.min(total - 1);
            if self.jump_input.is_empty() {
                self.jump_input = (self.current_page + 1).to_string();
            }
        }
    }

    fn set_page(&mut self, idx: usize, total: usize) {
        self.current_page = if total == 0 { 0 } else { idx.min(total - 1) };
        self.jump_input = if total == 0 { String::new() } else { (self.current_page + 1).to_string() };
    }

    fn prev(&mut self, total: usize) {
        self.set_page(self.current_page.saturating_sub(1), total);
    }

    fn next(&mut self, total: usize) {
        if total > 0 {
            self.set_page(self.current_page.saturating_add(1), total);
        }
    }

    fn jump_to_str(&mut self, input: &str, total: usize) -> bool {
        if total == 0 {
            return false;
        }
        if let Ok(n) = input.trim().parse::<usize>() {
            self.set_page(n.clamp(1, total) - 1, total);
            true
        } else {
            self.jump_input = (self.current_page + 1).to_string();
            false
        }
    }

    fn release_cached(&mut self) -> usize {
        if self.cached_page.take().is_some() {
            256 * 1024
        } else {
            0
        }
    }
}

fn state_id(uid: u64) -> Id {
    Id::unique(("preview-pages-state", uid))
}

pub(crate) fn forget(ctx: &egui::Context, uid: u64) {
    ctx.data_mut(|data| {
        data.remove_temp::<PagesState>(state_id(uid));
        data.remove::<egui::scroll_area::State>(Id::unique(("pages-preview-scroll", uid)));
    });
}

pub(crate) fn release_cached_in(data: &mut egui::util::IdTypeMap, uid: u64) -> usize {
    // Avoid inserting a default `PagesState` entry into `ctx.data` for non-PDF tabs on tab switch.
    let id = state_id(uid);
    if data.get_temp::<PagesState>(id).is_none() {
        return 0;
    }
    data.get_temp_mut_or_default::<PagesState>(id).release_cached()
}

/// Split only marked PDF exports, retaining the parsed pages for display.
pub(crate) fn paginated_pdf_markdown(markdown: &str) -> Option<Vec<DocumentPage>> {
    let t = markdown.trim_start();
    if !(t.starts_with("# Page 1") || t.starts_with("## Page 1") || t.starts_with("<!-- drin.pdf")) {
        return None;
    }
    let pages = formats::preview::split_markdown_pages(markdown);
    (pages.len() >= 2).then_some(pages)
}

/// Renders a paginated document preview with a sticky Drin Pro toolbar and centered paper card.
pub(crate) fn show(ui: &mut Ui, uid: u64, revision: u64, pages: &[DocumentPage]) {
    let p = theme::palette(ui);
    if pages.is_empty() {
        ui.label(RichText::new(tr("preview.pages_empty", "No pages to display.")).color(p.dim));
        return;
    }

    let id = state_id(uid);
    let mut state = ui.data_mut(|d| d.get_temp_mut_or_default::<PagesState>(id).clone());
    state.clamp_page(pages.len());

    show_toolbar(ui, uid, &p, pages, &mut state);
    ui.add_space(6.0);

    let page_idx = state.current_page;
    let Some(page) = pages.get(page_idx) else { return };
    if state.cached_page.as_ref().is_none_or(|c| c.revision != revision || c.page_idx != page_idx) {
        let parsed = ParsedMarkdown::parse((uid, revision), &page.markdown);
        state.cached_page = Some(Arc::new(CachedPage { revision, page_idx, parsed: Mutex::new(parsed) }));
    }

    let (cached, readable, total) = (state.cached_page.clone(), state.readable_width, pages.len());
    ScrollArea::vertical().id_salt(("pages-preview-scroll", uid)).auto_shrink(false).show(ui, |ui| {
        let avail_w = ui.available_width().max(120.0);
        let card_w = if readable { avail_w.min(READABLE_MAX_WIDTH) } else { avail_w };
        let side_pad = ((avail_w - card_w) * 0.5).max(0.0);
        ui.horizontal(|ui| {
            if side_pad > 0.5 {
                ui.add_space(side_pad);
            }
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(3)
                .inner_margin(Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_width((card_w - 42.0).max(80.0));
                    if let Some(entry) = &cached {
                        if let Ok(mut parsed) = entry.parsed.lock() {
                            parsed.show_inline(ui, &page.markdown);
                        }
                    }
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(4.0);
                    let footer = tr("preview.pages_footer", "Page {current} of {total}")
                        .replace("{current}", &page.number.to_string())
                        .replace("{total}", &total.to_string());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(footer).small().color(p.dim));
                    });
                });
        });
    });

    ui.data_mut(|d| d.insert_temp(id, state));
}

fn show_toolbar(ui: &mut Ui, uid: u64, p: &theme::Palette, pages: &[DocumentPage], state: &mut PagesState) {
    let total = pages.len();
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(3)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(state.current_page > 0, egui::Button::new(tr("preview.pages_prev", "Prev"))).clicked()
                {
                    state.prev(total);
                }
                if ui
                    .add_enabled(state.current_page + 1 < total, egui::Button::new(tr("preview.pages_next", "Next")))
                    .clicked()
                {
                    state.next(total);
                }
                let counter = tr("preview.pages_counter", "Page {current} / {total}")
                    .replace("{current}", &(state.current_page + 1).to_string())
                    .replace("{total}", &total.to_string());
                ui.label(RichText::new(counter).color(p.fg));

                let jump = ui.add(TextEdit::singleline(&mut state.jump_input).desired_width(40.0).hint_text("#"));
                if jump.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let raw = state.jump_input.clone();
                    state.jump_to_str(&raw, total);
                }

                if pages.iter().any(|pg| pg.title.is_some()) {
                    let selected =
                        pages.get(state.current_page).and_then(|pg| pg.title.as_deref()).unwrap_or("Outline");
                    ComboBox::from_id_salt(("pages-outline", uid)).selected_text(selected).width(160.0).show_ui(
                        ui,
                        |ui| {
                            for (idx, pg) in pages.iter().enumerate() {
                                let label = pg
                                    .title
                                    .as_deref()
                                    .map_or_else(|| format!("Page {}", pg.number), |t| format!("{}. {t}", pg.number));
                                if ui.selectable_label(idx == state.current_page, label).clicked() {
                                    state.set_page(idx, total);
                                }
                            }
                        },
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if state.readable_width {
                        tr("preview.pages_readable", "Readable")
                    } else {
                        tr("preview.pages_fit", "Fit")
                    };
                    if ui.button(label).clicked() {
                        state.readable_width = !state.readable_width;
                    }
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_clamps_and_parses_page_jumps() {
        let mut st = PagesState::default();
        st.clamp_page(3);
        st.prev(3);
        assert_eq!(st.current_page, 0);
        st.next(3);
        st.next(3);
        st.next(3);
        assert_eq!(st.current_page, 2);
        assert!(st.jump_to_str("1", 3) && st.current_page == 0);
        assert!(st.jump_to_str("99", 3) && st.current_page == 2);
        assert!(st.jump_to_str("0", 3) && st.current_page == 0);
        assert!(!st.jump_to_str("abc", 3) && st.jump_input == "1");
    }

    #[test]
    fn detects_paginated_pdf_markdown_and_renders_pages_cleanly() {
        let md = "# Page 1\n\nIntro\n\n---\n\n# Page 2\n\nDetails";
        let pages = paginated_pdf_markdown(md).unwrap();
        assert!(paginated_pdf_markdown("# Normal doc\n\n---\n\nSection").is_none());
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| show(ui, 42, 1, &pages));
        out.textures_delta.clear();
        assert!(ctx.data_mut(|d| release_cached_in(d, 42)) > 0);
        forget(&ctx, 42);
    }
}
