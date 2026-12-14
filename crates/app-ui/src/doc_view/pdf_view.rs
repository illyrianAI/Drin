//! Native Drin Pro Visual PDF Viewer & Non-Destructive PDF Editor.
//!
//! Renders real PDF pages (embedded JPEG/RGBA images, vector paths/tables/boxes, Form XObjects,
//! positioned styled text, links, AcroForm inputs) at exact MediaBox proportions on CPU via
//! `softrender`, with non-destructive annotation & page tools saved via PDF Incremental Updates.

use super::{image_cache, pdf_cache, DocViewEvent, NativeToolbar, UndoStack};
use crate::{commands::Command, theme};
use doc_codecs::pdf_doc::{PdfDocument, PdfOverlay, PdfPage};
use egui::{
    pos2, vec2, Align, Align2, Color32, ComboBox, CornerRadius, CursorIcon, FontId, Frame, Key, Layout, Margin, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfTool {
    #[default]
    Select,
    AddText,
    Highlight,
    StickyNote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfZoomMode {
    #[default]
    FitPage,
    FitWidth,
    Custom,
}

#[derive(Debug, Clone)]
pub struct PdfUiState {
    pub current_page: usize,
    pub jump_input: String,
    pub zoom: f32,
    pub zoom_mode: PdfZoomMode,
    pub tool: PdfTool,
    pub note_draft: String,
    pub search_query: String,
    pub selected_overlay: Option<usize>,
    pub reset_scroll: bool,
    pub nav_history: Vec<usize>,
    pub status_notice: Option<String>,
    wheel_accum: f32,
    last_scale: f32,
    search_auto_jumped: String,
}

impl Default for PdfUiState {
    fn default() -> Self {
        Self {
            current_page: 0,
            jump_input: "1".to_owned(),
            zoom: 1.0,
            zoom_mode: PdfZoomMode::FitPage,
            tool: PdfTool::Select,
            note_draft: String::from("Note"),
            search_query: String::new(),
            selected_overlay: None,
            reset_scroll: false,
            nav_history: Vec::new(),
            status_notice: None,
            wheel_accum: 0.0,
            last_scale: 1.0,
            search_auto_jumped: String::new(),
        }
    }
}

impl PdfUiState {
    fn step_zoom(&mut self, delta: f32) {
        if self.zoom_mode != PdfZoomMode::Custom {
            self.zoom = self.last_scale;
            self.zoom_mode = PdfZoomMode::Custom;
        }
        self.zoom = (self.zoom + delta).clamp(0.4, 3.5);
    }

    fn mul_zoom(&mut self, factor: f32) {
        if self.zoom_mode != PdfZoomMode::Custom {
            self.zoom = self.last_scale;
            self.zoom_mode = PdfZoomMode::Custom;
        }
        self.zoom = (self.zoom * factor).clamp(0.4, 3.5);
    }
    pub fn set_page(&mut self, idx: usize, total: usize) {
        self.current_page = if total == 0 { 0 } else { idx.min(total - 1) };
        self.jump_input = if total == 0 { String::new() } else { (self.current_page + 1).to_string() };
        self.selected_overlay = None;
        self.reset_scroll = true;
    }

    fn jump_with_history(&mut self, idx: usize, total: usize) {
        let prev = self.current_page;
        self.set_page(idx, total);
        if self.current_page != prev {
            if self.nav_history.len() >= 64 {
                self.nav_history.remove(0);
            }
            self.nav_history.push(prev);
        }
    }

    fn go_back(&mut self, total: usize) {
        if let Some(prev) = self.nav_history.pop() {
            self.set_page(prev, total);
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    uid: u64,
    doc: &mut PdfDocument,
    st: &mut PdfUiState,
    undo: &mut UndoStack,
    toolbar: &mut NativeToolbar<'_>,
) -> bool {
    let p = theme::palette(ui);
    let mut mutated = false;

    if doc.pages.is_empty() {
        doc.pages.push(PdfPage::blank(595.0, 842.0));
    }
    let total = doc.pages.len();
    if st.current_page >= total {
        st.set_page(total - 1, total);
    }
    doc.ensure_page_loaded(st.current_page);

    mutated |= show_toolbar(ui, uid, &p, doc, st, undo, toolbar);
    ui.add_space(6.0);

    // Chrome/Firefox-style keyboard shortcuts when no text input is focused.
    if !ui.ctx().egui_wants_keyboard_input() {
        let (page_down, page_up, home, end, back, zoom_in, zoom_out, zoom_fit) = ui.input(|i| {
            let cmd = i.modifiers.command;
            let alt = i.modifiers.alt;
            (
                !cmd && !alt && (i.key_pressed(Key::PageDown) || i.key_pressed(Key::ArrowRight)),
                !cmd && !alt && (i.key_pressed(Key::PageUp) || i.key_pressed(Key::ArrowLeft)),
                !cmd && !alt && i.key_pressed(Key::Home),
                !cmd && !alt && i.key_pressed(Key::End),
                alt && i.key_pressed(Key::ArrowLeft),
                cmd && (i.key_pressed(Key::Equals) || i.key_pressed(Key::Plus)),
                cmd && i.key_pressed(Key::Minus),
                cmd && i.key_pressed(Key::Num0),
            )
        });
        if page_down && st.current_page + 1 < total {
            st.set_page(st.current_page + 1, total);
        } else if page_up && st.current_page > 0 {
            st.set_page(st.current_page - 1, total);
        } else if home && st.current_page != 0 {
            st.set_page(0, total);
        } else if end && st.current_page + 1 < total {
            st.set_page(total - 1, total);
        } else if back {
            st.go_back(total);
        }
        if zoom_in {
            st.step_zoom(0.15);
        } else if zoom_out {
            st.step_zoom(-0.15);
        } else if zoom_fit {
            st.zoom_mode = PdfZoomMode::FitPage;
        }
    }

    // Inline feedback banner (e.g. copied link URI or copied page text).
    if let Some(msg) = st.status_notice.clone() {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.accent))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(msg).small().color(p.fg));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Dismiss").on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            st.status_notice = None;
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }

    if doc.read_only_reason.is_some() {
        st.tool = PdfTool::Select;
    }

    // Optional annotation input bar when an annotation tool is active or an overlay is selected.
    if st.tool != PdfTool::Select {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.accent))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let hint = match st.tool {
                        PdfTool::AddText => "Click anywhere on the page to place text:",
                        PdfTool::Highlight => "Click on the page to add a highlight band.",
                        PdfTool::StickyNote => "Click anywhere on the page to place a comment:",
                        PdfTool::Select => "",
                    };
                    ui.label(RichText::new(hint).small().color(p.accent_text));
                    if matches!(st.tool, PdfTool::AddText | PdfTool::StickyNote) {
                        ui.add(
                            TextEdit::singleline(&mut st.note_draft).desired_width(240.0).hint_text("Annotation text"),
                        );
                    }
                    if ui.small_button("Done").clicked() {
                        st.tool = PdfTool::Select;
                    }
                });
            });
        ui.add_space(4.0);
    }

    // Main paginated visual PDF canvas
    let page_idx = st.current_page;
    doc.ensure_page_loaded(page_idx);
    let search_q = st.search_query.trim().to_ascii_lowercase();
    let mut jump_to_page: Option<usize> = None;

    let viewport_h = ui.available_height().max(200.0);
    let viewport_rect = ui.available_rect_before_wrap();
    let pointer_in_viewport = ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| viewport_rect.contains(pos)));
    if pointer_in_viewport {
        let (cmd_scroll, zoom_delta) = ui.input(|i| {
            let z = i.zoom_delta();
            let s = if i.modifiers.command { i.smooth_scroll_delta.y } else { 0.0 };
            (s, z)
        });
        if (zoom_delta - 1.0).abs() > 0.005 {
            st.mul_zoom(zoom_delta);
        } else if cmd_scroll.abs() > 1.0 {
            st.step_zoom(if cmd_scroll > 0.0 { 0.12 } else { -0.12 });
        }
    }

    let mut scroll = ScrollArea::both().id_salt(("pdf-canvas-scroll", uid)).auto_shrink(false);
    if std::mem::take(&mut st.reset_scroll) {
        scroll = scroll.scroll_offset(vec2(0.0, 0.0));
    }
    scroll.show(ui, |ui| {
        let avail_w = ui.available_width().max(200.0);
        let page_w_pt = doc.pages[page_idx].width_pt();
        let page_h_pt = doc.pages[page_idx].height_pt();
        let scale = match st.zoom_mode {
            PdfZoomMode::FitPage => {
                let fit_w = (avail_w - 32.0).max(200.0) / page_w_pt;
                let fit_h = (viewport_h - 16.0).max(160.0) / page_h_pt;
                fit_w.min(fit_h).clamp(0.4, 3.0)
            }
            PdfZoomMode::FitWidth => ((avail_w - 32.0).max(200.0) / page_w_pt).clamp(0.4, 3.0),
            PdfZoomMode::Custom => st.zoom.clamp(0.4, 3.5),
        };
        st.last_scale = scale;
        let canvas_w = (page_w_pt * scale).round();
        let canvas_h = (page_h_pt * scale).round();

        // When the entire page fits vertically, mouse wheel flips pages cleanly like Chrome/Firefox.
        if pointer_in_viewport && canvas_h <= viewport_h + 2.0 {
            let wheel_y = ui.input(|i| if i.modifiers.command { 0.0 } else { i.smooth_scroll_delta.y });
            if wheel_y.abs() > 0.5 {
                st.wheel_accum += wheel_y;
                if st.wheel_accum <= -40.0 && page_idx + 1 < total {
                    jump_to_page = Some(page_idx + 1);
                    st.wheel_accum = 0.0;
                } else if st.wheel_accum >= 40.0 && page_idx > 0 {
                    jump_to_page = Some(page_idx - 1);
                    st.wheel_accum = 0.0;
                }
            }
        } else {
            st.wheel_accum = 0.0;
        }

        let side_pad = ((avail_w - canvas_w) * 0.5).max(8.0);
        let top_pad = ((viewport_h - canvas_h) * 0.5).max(4.0);
        ui.add_space(top_pad);

        ui.horizontal(|ui| {
            ui.add_space(side_pad);
            let (page_rect, page_resp) = ui.allocate_exact_size(vec2(canvas_w, canvas_h), Sense::click());
            let painter = ui.painter().with_clip_rect(page_rect);

            // Pure white paper canvas so embedded figures & scanned images blend seamlessly.
            painter.rect_filled(page_rect, CornerRadius::same(2), Color32::WHITE);
            painter.rect_stroke(
                page_rect,
                CornerRadius::same(2),
                Stroke::new(1.0, p.line_strong()),
                StrokeKind::Inside,
            );

            let page = &doc.pages[page_idx];
            let map_pt = |px: f32, py: f32| -> Pos2 { pdf_to_screen(page, page_rect, scale, px, py) };

            // 1. Render cached PDF display list (pre-laid-out galleys + pre-triangulated polygons + viewport culling).
            let built = pdf_cache::get_or_build_page(ui, uid, page_idx, page, scale, &painter);
            let visible_clip = ui.clip_rect().intersect(page_rect);
            let any_pending = built.paint(&painter, uid, doc, page_rect.min, visible_clip, &search_q);
            if any_pending {
                painter.text(
                    page_rect.center(),
                    Align2::CENTER_CENTER,
                    "Loading page...",
                    FontId::proportional(13.0),
                    p.dim,
                );
            }

            // 2. Render user non-destructive overlays (highlights, text notes, sticky comments, image stamps).
            for (ov_idx, ov) in page.overlays.iter().enumerate() {
                let selected = st.selected_overlay == Some(ov_idx);
                match ov {
                    PdfOverlay::Highlight { rect, color } => {
                        let r = pdf_rect_to_screen(page, page_rect, scale, *rect);
                        painter.rect_filled(r, 2.0, Color32::from_rgba_unmultiplied(color[0], color[1], color[2], 90));
                        if selected {
                            painter.rect_stroke(r, 2.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
                        }
                    }
                    PdfOverlay::TextNote { x, y, font_size, color, text } => {
                        let sp = map_pt(*x, *y);
                        let sz = (*font_size * scale).clamp(8.0, 72.0);
                        painter.text(
                            sp,
                            Align2::LEFT_BOTTOM,
                            text,
                            FontId::proportional(sz),
                            Color32::from_rgb(color[0], color[1], color[2]),
                        );
                        if selected {
                            let r = Rect::from_min_size(pos2(sp.x - 2.0, sp.y - sz), vec2(120.0, sz + 4.0));
                            painter.rect_stroke(r, 2.0, Stroke::new(1.0, p.accent), StrokeKind::Outside);
                        }
                    }
                    PdfOverlay::StickyNote { x, y, title, text } => {
                        let sp = map_pt(*x, *y);
                        let badge = Rect::from_min_size(pos2(sp.x, sp.y - 20.0), vec2(22.0, 22.0));
                        painter.rect_filled(badge, 3.0, Color32::from_rgb(255, 224, 102));
                        painter.rect_stroke(
                            badge,
                            3.0,
                            Stroke::new(1.0, Color32::from_rgb(160, 120, 20)),
                            StrokeKind::Inside,
                        );
                        painter.text(
                            badge.center(),
                            Align2::CENTER_CENTER,
                            "N",
                            FontId::proportional(11.0),
                            Color32::from_rgb(50, 40, 10),
                        );
                        let tip_resp =
                            ui.interact(badge, egui::Id::unique(("pdf-note", uid, page_idx, ov_idx)), Sense::click());
                        let hover_msg = format!("{title}: {text}");
                        if tip_resp.on_hover_text(hover_msg).clicked() {
                            st.selected_overlay = Some(ov_idx);
                        }
                    }
                    PdfOverlay::ImageStamp { rect, media_id } => {
                        let r = pdf_rect_to_screen(page, page_rect, scale, *rect);
                        if !ui.clip_rect().intersects(r) {
                            continue;
                        }
                        if let Some(asset) = doc.find_stamp(media_id) {
                            if let Some(tex) = image_cache::get_or_load_encoded(ui.ctx(), uid, media_id, &asset.bytes) {
                                painter.image(
                                    tex.id(),
                                    r,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                        }
                        if selected {
                            painter.rect_stroke(r, 2.0, Stroke::new(1.5, p.accent), StrokeKind::Outside);
                        }
                    }
                }
            }

            // 3. Interactive clickable link annotations & auto-detected URLs (Select mode).
            let mut copied_uri: Option<String> = None;
            let mut link_jump_with_history: Option<usize> = None;
            if st.tool == PdfTool::Select {
                for (l_idx, link) in page.links.iter().enumerate() {
                    let r = pdf_rect_to_screen(page, page_rect, scale, link.rect);
                    if !visible_clip.intersects(r) {
                        continue;
                    }
                    let lresp = ui
                        .interact(r, egui::Id::unique(("pdf-link", uid, page_idx, l_idx)), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if lresp.hovered() {
                        painter.rect_filled(
                            r,
                            2.0,
                            Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 28),
                        );
                        painter.line_segment(
                            [pos2(r.left(), r.bottom()), pos2(r.right(), r.bottom())],
                            Stroke::new(1.0, p.accent),
                        );
                    }
                    if let Some(uri) = &link.uri {
                        if lresp.on_hover_text(format!("Click to copy link: {uri}")).clicked() {
                            ui.ctx().copy_text(uri.clone());
                            copied_uri = Some(uri.clone());
                        }
                    } else if let Some(target_pg) = link.dest_page {
                        if lresp.on_hover_text(format!("Go to page {}", target_pg + 1)).clicked() {
                            link_jump_with_history = Some(target_pg);
                        }
                    }
                }
            }
            if let Some(uri) = copied_uri {
                st.status_notice = Some(format!("Copied link: {uri} (paste in browser to open)"));
            }
            if let Some(target_pg) = link_jump_with_history {
                st.jump_with_history(target_pg, total);
            }

            // 4. Interactive `/AcroForm` fields positioned directly on the page.
            let mut form_edit: Option<(usize, String, Option<bool>)> = None;
            let form_count = doc.pages[page_idx].form_fields.len();
            for f_idx in 0..form_count {
                let field = &doc.pages[page_idx].form_fields[f_idx];
                let f_rect = pdf_rect_to_screen(&doc.pages[page_idx], page_rect, scale, field.rect);
                let is_checkbox = field.is_checkbox;
                let mut checked = field.checked;
                let mut val = field.value.clone();
                ui.scope_builder(egui::UiBuilder::new().max_rect(f_rect), |ui| {
                    if is_checkbox {
                        if ui.checkbox(&mut checked, "").changed() {
                            let new_val = if checked { "Yes".into() } else { "Off".into() };
                            form_edit = Some((f_idx, new_val, Some(checked)));
                        }
                    } else if ui
                        .add(
                            TextEdit::singleline(&mut val)
                                .id(egui::Id::unique(("pdf-form", uid, page_idx, f_idx)))
                                .desired_width(f_rect.width().max(24.0)),
                        )
                        .changed()
                    {
                        form_edit = Some((f_idx, val, None));
                    }
                });
            }
            if let Some((f_idx, new_val, new_chk)) = form_edit {
                undo.push_pdf(doc);
                if let Some(field) = doc.pages[page_idx].form_fields.get_mut(f_idx) {
                    field.value = new_val;
                    if let Some(chk) = new_chk {
                        field.checked = chk;
                    }
                    mutated = true;
                }
            }

            // 5. Handle canvas clicks when an annotation tool is active.
            if page_resp.clicked() && st.tool != PdfTool::Select {
                if let Some(click_pos) = page_resp.interact_pointer_pos() {
                    let (px, py) = screen_to_pdf(&doc.pages[page_idx], page_rect, scale, click_pos);
                    undo.push_pdf(doc);
                    match st.tool {
                        PdfTool::AddText => {
                            let txt = if st.note_draft.trim().is_empty() {
                                String::from("Text")
                            } else {
                                st.note_draft.clone()
                            };
                            doc.pages[page_idx].overlays.push(PdfOverlay::TextNote {
                                x: px,
                                y: py,
                                font_size: 12.0,
                                color: [20, 40, 120],
                                text: txt,
                            });
                            st.selected_overlay = Some(doc.pages[page_idx].overlays.len() - 1);
                            mutated = true;
                        }
                        PdfTool::Highlight => {
                            doc.pages[page_idx].overlays.push(PdfOverlay::Highlight {
                                rect: [px, (py - 12.0).max(0.0), px + 140.0, py + 4.0],
                                color: [255, 235, 80],
                            });
                            st.selected_overlay = Some(doc.pages[page_idx].overlays.len() - 1);
                            mutated = true;
                        }
                        PdfTool::StickyNote => {
                            let txt = if st.note_draft.trim().is_empty() {
                                String::from("Comment")
                            } else {
                                st.note_draft.clone()
                            };
                            doc.pages[page_idx].overlays.push(PdfOverlay::StickyNote {
                                x: px,
                                y: py,
                                title: String::from("Drin Note"),
                                text: txt,
                            });
                            st.selected_overlay = Some(doc.pages[page_idx].overlays.len() - 1);
                            mutated = true;
                        }
                        PdfTool::Select => {}
                    }
                }
            }
        });

        // Annotation list / quick removal bar below page if the page has overlays
        if !doc.pages[page_idx].overlays.is_empty() {
            ui.add_space(6.0);
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Page Annotations:").small().strong().color(p.dim));
                        let mut remove_ov = None;
                        for (i, ov) in doc.pages[page_idx].overlays.iter().enumerate() {
                            let lbl = match ov {
                                PdfOverlay::TextNote { text, .. } => format!("Text: {text}"),
                                PdfOverlay::Highlight { .. } => String::from("Highlight"),
                                PdfOverlay::StickyNote { text, .. } => format!("Note: {text}"),
                                PdfOverlay::ImageStamp { .. } => String::from("Image Stamp"),
                            };
                            if ui.selectable_label(st.selected_overlay == Some(i), lbl).clicked() {
                                st.selected_overlay = Some(i);
                            }
                            if st.selected_overlay == Some(i)
                                && ui.small_button(RichText::new("Remove").color(p.danger())).clicked()
                            {
                                remove_ov = Some(i);
                            }
                        }
                        if let Some(rm) = remove_ov {
                            undo.push_pdf(doc);
                            doc.pages[page_idx].overlays.remove(rm);
                            st.selected_overlay = None;
                            mutated = true;
                        }
                    });
                });
        }
    });

    if let Some(target) = jump_to_page {
        st.set_page(target, doc.pages.len());
    }
    mutated
}

fn show_toolbar(
    ui: &mut Ui,
    uid: u64,
    p: &theme::Palette,
    doc: &mut PdfDocument,
    st: &mut PdfUiState,
    undo: &mut UndoStack,
    toolbar: &mut NativeToolbar<'_>,
) -> bool {
    let mut mutated = false;
    let total = doc.pages.len();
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

                // Page navigation
                if !st.nav_history.is_empty()
                    && ui
                        .small_button("Back")
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Back to previous page (Alt+Left)")
                        .clicked()
                {
                    st.go_back(total);
                }
                if ui.add_enabled(st.current_page > 0, egui::Button::new("Prev")).clicked() {
                    st.set_page(st.current_page.saturating_sub(1), total);
                }
                if ui.add_enabled(st.current_page + 1 < total, egui::Button::new("Next")).clicked() {
                    st.set_page(st.current_page + 1, total);
                }
                ui.label(RichText::new(format!("Page {} / {total}", st.current_page + 1)).color(p.fg));
                let jump = ui.add(TextEdit::singleline(&mut st.jump_input).desired_width(36.0).hint_text("#"));
                if jump.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    if let Ok(n) = st.jump_input.trim().parse::<usize>() {
                        st.set_page(n.clamp(1, total) - 1, total);
                    } else {
                        st.jump_input = (st.current_page + 1).to_string();
                    }
                }

                // Outline bookmarks picker
                if !doc.outlines.is_empty() {
                    ComboBox::from_id_salt(("pdf-outline", uid)).selected_text("Outline").width(120.0).show_ui(
                        ui,
                        |ui| {
                            for item in &doc.outlines {
                                let pad = "  ".repeat(usize::from(item.level.min(4)));
                                let lbl = format!("{pad}{}", item.title);
                                if ui.selectable_label(false, lbl).clicked() {
                                    if let Some(pg) = item.page_index {
                                        st.set_page(pg, total);
                                    }
                                }
                            }
                        },
                    );
                }

                ui.separator();

                // Zoom controls (Fit Page / Fit Width / Custom %)
                if ui
                    .small_button("-")
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Zoom out (Ctrl+-)")
                    .clicked()
                {
                    st.step_zoom(-0.15);
                }
                let zoom_lbl = match st.zoom_mode {
                    PdfZoomMode::FitPage => "Fit".to_owned(),
                    PdfZoomMode::FitWidth => "Width".to_owned(),
                    PdfZoomMode::Custom => format!("{}%", (st.zoom * 100.0).round() as i32),
                };
                if ui
                    .small_button(zoom_lbl)
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Cycle Fit Page / Fit Width / 100% (Ctrl+0)")
                    .clicked()
                {
                    st.zoom_mode = match st.zoom_mode {
                        PdfZoomMode::FitPage => PdfZoomMode::FitWidth,
                        PdfZoomMode::FitWidth => {
                            st.zoom = 1.0;
                            PdfZoomMode::Custom
                        }
                        PdfZoomMode::Custom => PdfZoomMode::FitPage,
                    };
                }
                if ui
                    .small_button("+")
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Zoom in (Ctrl++)")
                    .clicked()
                {
                    st.step_zoom(0.15);
                }

                ui.separator();

                // Non-destructive PDF annotation tools (disabled for read-only streamed/encrypted PDFs)
                if let Some(reason) = &doc.read_only_reason {
                    ui.label(RichText::new("Read-only").small().color(p.dim)).on_hover_text(reason);
                } else {
                    for (lbl, tool) in [
                        ("Select", PdfTool::Select),
                        ("+ Text", PdfTool::AddText),
                        ("+ Highlight", PdfTool::Highlight),
                        ("+ Note", PdfTool::StickyNote),
                    ] {
                        let on = st.tool == tool;
                        let btn =
                            egui::Button::new(RichText::new(lbl).small().color(if on { p.on_accent() } else { p.fg }))
                                .fill(if on { p.accent } else { p.bg });
                        if ui.add(btn).clicked() {
                            st.tool = tool;
                        }
                    }
                    if ui.small_button("+ JPEG…").on_hover_text("Place a JPEG stamp on this page").clicked() {
                        toolbar.events.push(DocViewEvent::RequestInsertImage { insert_at: st.current_page });
                    }

                    // Page operations (saved via PDF Incremental Update)
                    ui.menu_button("Pages", |ui| {
                        if ui.button("Rotate Page 90 deg CW").clicked() {
                            undo.push_pdf(doc);
                            doc.pages[st.current_page].rotation =
                                (doc.pages[st.current_page].rotation + 90).rem_euclid(360);
                            doc.pages_modified = true;
                            mutated = true;
                            ui.close();
                        }
                        if ui.button("Insert Blank Page After").clicked() {
                            undo.push_pdf(doc);
                            let (w, h) =
                                (doc.pages[st.current_page].width_pt(), doc.pages[st.current_page].height_pt());
                            let pos = (st.current_page + 1).min(doc.pages.len());
                            doc.pages.insert(pos, PdfPage::blank(w, h));
                            doc.pages_modified = true;
                            st.set_page(pos, doc.pages.len());
                            mutated = true;
                            ui.close();
                        }
                        if st.current_page > 0 && ui.button("Move Page Up").clicked() {
                            undo.push_pdf(doc);
                            doc.pages.swap(st.current_page, st.current_page - 1);
                            doc.pages_modified = true;
                            st.set_page(st.current_page - 1, doc.pages.len());
                            mutated = true;
                            ui.close();
                        }
                        if st.current_page + 1 < doc.pages.len() && ui.button("Move Page Down").clicked() {
                            undo.push_pdf(doc);
                            doc.pages.swap(st.current_page, st.current_page + 1);
                            doc.pages_modified = true;
                            st.set_page(st.current_page + 1, doc.pages.len());
                            mutated = true;
                            ui.close();
                        }
                        if doc.pages.len() > 1
                            && ui.button(RichText::new("Delete Current Page").color(p.danger())).clicked()
                        {
                            undo.push_pdf(doc);
                            doc.pages.remove(st.current_page);
                            doc.pages_modified = true;
                            let new_idx = st.current_page.min(doc.pages.len() - 1);
                            st.set_page(new_idx, doc.pages.len());
                            mutated = true;
                            ui.close();
                        }
                    });
                }

                // Search in PDF (non-blocking background multi-page search + Prev/Next match + Enter cycling)
                let s_resp =
                    ui.add(TextEdit::singleline(&mut st.search_query).desired_width(110.0).hint_text("Search PDF..."));
                let trimmed_q = st.search_query.trim().to_ascii_lowercase();
                if trimmed_q.is_empty() {
                    st.search_auto_jumped.clear();
                }
                let (hits, searching) = pdf_cache::matching_pages(ui.ctx(), uid, doc, &st.search_query);
                let enter_next = s_resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
                let shift_enter_prev =
                    s_resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.shift);
                if !searching && !trimmed_q.is_empty() && st.search_auto_jumped != trimmed_q {
                    st.search_auto_jumped.clone_from(&trimmed_q);
                    if !hits.is_empty() && !hits.contains(&st.current_page) {
                        st.set_page(hits[0], doc.pages.len());
                    }
                }
                if !trimmed_q.is_empty() {
                    let pos_lbl = if searching {
                        "...".to_owned()
                    } else if hits.is_empty() {
                        "0".to_owned()
                    } else if let Some(idx) = hits.iter().position(|&pg| pg == st.current_page) {
                        format!("{}/{}", idx + 1, hits.len())
                    } else {
                        format!("{} pg", hits.len())
                    };
                    ui.label(RichText::new(pos_lbl).small().color(p.dim));
                    let prev_hit = shift_enter_prev
                        || ui
                            .add_enabled(!searching && !hits.is_empty(), egui::Button::new("<").small())
                            .on_hover_text("Previous matching page (Shift+Enter)")
                            .clicked();
                    let next_hit = enter_next
                        || ui
                            .add_enabled(!searching && !hits.is_empty(), egui::Button::new(">").small())
                            .on_hover_text("Next matching page (Enter)")
                            .clicked();
                    if prev_hit && !hits.is_empty() {
                        let target = hits
                            .iter()
                            .rev()
                            .find(|&&pg| pg < st.current_page)
                            .copied()
                            .unwrap_or(hits[hits.len() - 1]);
                        st.set_page(target, doc.pages.len());
                    } else if next_hit && !hits.is_empty() {
                        let target = hits.iter().find(|&&pg| pg > st.current_page).copied().unwrap_or(hits[0]);
                        st.set_page(target, doc.pages.len());
                    }
                }
                if ui
                    .small_button("Copy")
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Copy text of current page")
                    .clicked()
                {
                    let text: String = doc.pages[st.current_page]
                        .sorted_text_lines()
                        .into_iter()
                        .map(|(_, line)| line)
                        .collect::<Vec<_>>()
                        .join("\n");
                    if text.is_empty() {
                        st.status_notice = Some("No selectable text on this page (scanned image).".to_owned());
                    } else {
                        ui.ctx().copy_text(text);
                        st.status_notice = Some(format!("Copied text from page {}.", st.current_page + 1));
                    }
                }

                // Explicit Convert / Export menu (separate from Save PDF as PDF!)
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toolbar.export_menu(
                        ui,
                        &[Command::ExportMarkdown, Command::ExportDocx, Command::ConvertToMarkdownTab],
                    );
                });
            });
        });
    mutated
}

pub(super) fn pdf_to_screen(page: &PdfPage, rect: Rect, scale: f32, px: f32, py: f32) -> Pos2 {
    let [llx, lly, urx, ury] = page.media_box;
    let w = (urx - llx).abs().max(1.0);
    let h = (ury - lly).abs().max(1.0);
    let nx = px - llx;
    let ny = py - lly;
    let (sx, sy) = match page.rotation.rem_euclid(360) {
        90 => (ny, nx),
        180 => (w - nx, ny),
        270 => (h - ny, w - nx),
        _ => (nx, h - ny),
    };
    pos2(rect.left() + sx * scale, rect.top() + sy * scale)
}

pub(super) fn pdf_rect_to_screen(page: &PdfPage, rect: Rect, scale: f32, r: [f32; 4]) -> Rect {
    let p0 = pdf_to_screen(page, rect, scale, r[0], r[1]);
    let p1 = pdf_to_screen(page, rect, scale, r[2], r[3]);
    Rect::from_two_pos(p0, p1)
}

fn screen_to_pdf(page: &PdfPage, rect: Rect, scale: f32, pos: Pos2) -> (f32, f32) {
    let [llx, lly, urx, ury] = page.media_box;
    let w = (urx - llx).abs().max(1.0);
    let h = (ury - lly).abs().max(1.0);
    let sx = ((pos.x - rect.left()) / scale.max(0.01)).clamp(0.0, page.width_pt());
    let sy = ((pos.y - rect.top()) / scale.max(0.01)).clamp(0.0, page.height_pt());
    match page.rotation.rem_euclid(360) {
        90 => (llx + sy, lly + sx),
        180 => (llx + (w - sx), lly + sy),
        270 => (llx + (w - sy), lly + (h - sx)),
        _ => (llx + sx, lly + (h - sy)),
    }
}
