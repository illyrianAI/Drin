//! Native Drin Pro Slide Deck Viewer for `.pptx` presentations.
//!
//! Renders positioned text boxes, images, and tables on an aspect-ratio-preserved slide canvas
//! with slide navigation (`Prev`/`Next`/keyboard), slide outline rail, collapsible speaker notes,
//! and explicit Convert / Export menu (Markdown / PDF).

use super::{image_cache, office_view::adapt_color_for_bg, NativeToolbar};
use crate::{commands::Command, theme};
use doc_codecs::{
    pptx::{Presentation, Slide, SlideItem, SlideParagraph, SlideRect},
    rich::{RichTableCell, TextAlign},
};
use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Pos2, Rect, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui,
};

#[derive(Debug)]
pub struct SlidesUiState {
    pub current_slide: usize,
    pub show_outline: bool,
    pub show_notes: bool,
    pub slide_jump: String,
    jump_synced_for: Option<usize>,
}

impl Default for SlidesUiState {
    fn default() -> Self {
        Self {
            current_slide: 0,
            show_outline: false,
            show_notes: true,
            slide_jump: String::from("1"),
            jump_synced_for: None,
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    uid: u64,
    pres: &Presentation,
    st: &mut SlidesUiState,
    toolbar: &mut NativeToolbar<'_>,
) -> bool {
    let p = theme::palette(ui);
    let total = pres.slides.len();
    if total > 0 && st.current_slide >= total {
        st.current_slide = total - 1;
    }

    // Keyboard slide navigation when no text input is focused.
    if total > 1 && !ui.ctx().egui_wants_keyboard_input() {
        ui.input(|i| {
            if i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::PageDown) {
                st.current_slide = (st.current_slide + 1).min(total - 1);
            } else if i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::PageUp) {
                st.current_slide = st.current_slide.saturating_sub(1);
            } else if i.key_pressed(Key::Home) {
                st.current_slide = 0;
            } else if i.key_pressed(Key::End) {
                st.current_slide = total - 1;
            }
        });
    }

    if st.jump_synced_for != Some(st.current_slide) {
        st.slide_jump = (st.current_slide + 1).to_string();
        st.jump_synced_for = Some(st.current_slide);
    }

    // Top toolbar strip
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.add_enabled(st.current_slide > 0, egui::Button::new("Prev")).clicked() {
                    st.current_slide = st.current_slide.saturating_sub(1);
                }
                if ui.add_enabled(st.current_slide + 1 < total, egui::Button::new("Next")).clicked() {
                    st.current_slide = (st.current_slide + 1).min(total.saturating_sub(1));
                }
                ui.label(
                    RichText::new(format!("Slide {} / {}", (st.current_slide + 1).min(total.max(1)), total.max(1)))
                        .color(p.fg),
                );
                let jump = ui.add(TextEdit::singleline(&mut st.slide_jump).desired_width(36.0));
                if jump.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    if let Ok(n) = st.slide_jump.trim().parse::<usize>() {
                        if n >= 1 && n <= total {
                            st.current_slide = n - 1;
                        }
                    }
                    st.jump_synced_for = None;
                }
                ui.separator();
                if ui.selectable_label(st.show_outline, "Slides").clicked() {
                    st.show_outline = !st.show_outline;
                }
                let has_notes = pres.slides.get(st.current_slide).is_some_and(|s| !s.notes.trim().is_empty());
                if has_notes && ui.selectable_label(st.show_notes, "Notes").clicked() {
                    st.show_notes = !st.show_notes;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toolbar
                        .export_menu(ui, &[Command::ExportMarkdown, Command::ExportPdf, Command::ConvertToMarkdownTab]);
                });
            });
        });

    ui.add_space(6.0);

    let Some(slide) = pres.slides.get(st.current_slide) else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("This presentation has no slides.").color(p.dim));
        });
        return false;
    };

    let notes_h = if st.show_notes && !slide.notes.trim().is_empty() { 96.0 } else { 0.0 };
    let body_h = (ui.available_height() - notes_h - if notes_h > 0.0 { 8.0 } else { 0.0 }).max(160.0);

    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), body_h), Layout::left_to_right(Align::TOP), |ui| {
        if st.show_outline {
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(196.0);
                    ui.set_height((body_h - 14.0).max(80.0));
                    ScrollArea::vertical().id_salt(("pptx-outline", uid)).auto_shrink(false).show(ui, |ui| {
                        for (i, s) in pres.slides.iter().enumerate() {
                            let label = if s.title.is_empty() {
                                format!("{}. Slide {}", i + 1, i + 1)
                            } else {
                                format!("{}. {}", i + 1, s.title)
                            };
                            let active = i == st.current_slide;
                            if ui.selectable_label(active, RichText::new(label).size(12.0)).clicked() {
                                st.current_slide = i;
                            }
                        }
                    });
                });
            ui.add_space(8.0);
        }

        // Main slide canvas fitted cleanly to available viewport while preserving aspect ratio.
        let avail = ui.available_size();
        let sw = pres.slide_w_pt.max(100.0);
        let sh = pres.slide_h_pt.max(100.0);
        let scale = ((avail.x - 24.0) / sw).min((avail.y - 16.0) / sh).clamp(0.15, 3.0);
        let canvas_w = (sw * scale).max(120.0);
        let canvas_h = (sh * scale).max(90.0);
        let pad_x = ((avail.x - canvas_w) * 0.5).max(0.0);
        let pad_y = ((avail.y - canvas_h) * 0.5).max(0.0);

        let (outer, _) = ui.allocate_exact_size(avail, Sense::hover());
        let slide_rect =
            Rect::from_min_size(Pos2::new(outer.left() + pad_x, outer.top() + pad_y), egui::vec2(canvas_w, canvas_h));
        render_slide_canvas(ui, uid, pres, slide, slide_rect, scale, &p);
    });

    if notes_h > 0.0 {
        ui.add_space(6.0);
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height((notes_h - 14.0).max(40.0));
                ScrollArea::vertical().id_salt(("pptx-notes", uid, st.current_slide)).show(ui, |ui| {
                    ui.label(RichText::new("Speaker Notes").small().strong().color(p.dim));
                    ui.add_space(2.0);
                    ui.label(RichText::new(slide.notes.trim()).size(12.5).color(p.fg));
                });
            });
    }

    false
}

fn render_slide_canvas(
    ui: &mut Ui,
    uid: u64,
    pres: &Presentation,
    slide: &Slide,
    canvas: Rect,
    scale: f32,
    p: &theme::Palette,
) {
    let slide_bg = slide.background.map_or(Color32::WHITE, |[r, g, b]| Color32::from_rgb(r, g, b));
    let bg_luma =
        (0.2126 * f32::from(slide_bg.r()) + 0.7152 * f32::from(slide_bg.g()) + 0.0722 * f32::from(slide_bg.b()))
            / 255.0;
    let default_fg = if bg_luma < 0.45 { Color32::from_rgb(240, 244, 248) } else { Color32::from_rgb(24, 28, 34) };

    let painter = ui.painter();
    painter.rect_filled(canvas, CornerRadius::same(3), slide_bg);
    painter.rect_stroke(canvas, CornerRadius::same(3), Stroke::new(1.0, p.line), egui::StrokeKind::Outside);

    let clipped = painter.with_clip_rect(canvas);
    let mut fallback_y = canvas.top() + 24.0 * scale;

    for item in &slide.items {
        let item_rect = match item_rect_of(item) {
            Some(r) => Rect::from_min_size(
                Pos2::new(canvas.left() + r.x_pt * scale, canvas.top() + r.y_pt * scale),
                egui::vec2((r.w_pt * scale).max(24.0), (r.h_pt * scale).max(16.0)),
            ),
            None => {
                let r = Rect::from_min_size(
                    Pos2::new(canvas.left() + 36.0 * scale, fallback_y),
                    egui::vec2((canvas.width() - 72.0 * scale).max(60.0), 80.0 * scale),
                );
                fallback_y += 90.0 * scale;
                r
            }
        };

        match item {
            SlideItem::Image { media_id, .. } => {
                if let Some(asset) = pres.media.iter().find(|m| m.id == *media_id) {
                    if let Some(tex) = image_cache::get_or_load_encoded(ui.ctx(), uid, &asset.id, &asset.bytes) {
                        clipped.image(
                            tex.id(),
                            item_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                }
            }
            SlideItem::TextBox { paragraphs, fill, is_title, .. } => {
                let box_bg = fill.map_or(slide_bg, |[r, g, b]| Color32::from_rgb(r, g, b));
                if let Some([r, g, b]) = fill {
                    clipped.rect_filled(item_rect, 2.0, Color32::from_rgb(*r, *g, *b));
                }
                let box_luma =
                    (0.2126 * f32::from(box_bg.r()) + 0.7152 * f32::from(box_bg.g()) + 0.0722 * f32::from(box_bg.b()))
                        / 255.0;
                let box_fg =
                    if box_luma < 0.45 { Color32::from_rgb(240, 244, 248) } else { Color32::from_rgb(24, 28, 34) };
                paint_textbox(ui, &clipped, item_rect, paragraphs, *is_title, scale, box_bg, box_fg);
            }
            SlideItem::Table { rows, .. } => {
                paint_slide_table(ui, &clipped, item_rect, rows, scale, slide_bg, default_fg);
            }
        }
    }
}

fn item_rect_of(item: &SlideItem) -> Option<SlideRect> {
    match item {
        SlideItem::TextBox { rect, .. } | SlideItem::Image { rect, .. } | SlideItem::Table { rect, .. } => *rect,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_textbox(
    ui: &Ui,
    painter: &egui::Painter,
    rect: Rect,
    paragraphs: &[SlideParagraph],
    is_title: bool,
    scale: f32,
    box_bg: Color32,
    box_fg: Color32,
) {
    let pad_x = (4.0 * scale).clamp(2.0, 8.0);
    let pad_y = (2.0 * scale).clamp(1.0, 4.0);
    let inner = rect.shrink2(egui::vec2(pad_x, pad_y));
    if inner.width() < 8.0 || inner.height() < 8.0 {
        return;
    }
    // Expand bottom clip slightly so tall title descenders never clip on tight PowerPoint boxes.
    let clip = Rect::from_min_max(inner.min, Pos2::new(inner.right(), inner.bottom() + 8.0 * scale));
    let clipped = painter.with_clip_rect(clip);
    let mut y = inner.top();
    let default_pt = if is_title { 28.0 } else { 16.0 };

    for para in paragraphs {
        if y >= inner.bottom() {
            break;
        }
        let indent = if para.bullet { (12.0 + f32::from(para.level) * 14.0) * scale } else { 0.0 };
        let wrap_w = (inner.width() - indent).max(20.0);
        let mut job = egui::text::LayoutJob {
            wrap: egui::text::TextWrapping { max_width: wrap_w, ..Default::default() },
            ..Default::default()
        };
        let mut any_bold = is_title;
        let mut first_size = default_pt * scale;
        for (ri, run) in para.runs.iter().enumerate() {
            let pt = run.style.font_size_pt.map_or(default_pt, f32::from);
            let px = (pt * scale).clamp(8.0, 64.0);
            if ri == 0 {
                first_size = px;
            }
            any_bold |= run.style.bold;
            let color = run.style.color.map_or(box_fg, |rgb| adapt_color_for_bg(rgb, box_bg, box_fg));
            let mut fmt = egui::TextFormat {
                font_id: FontId::proportional(px),
                color,
                italics: run.style.italic,
                ..Default::default()
            };
            if run.style.underline {
                fmt.underline = Stroke::new(1.0, color);
            }
            if run.style.strike {
                fmt.strikethrough = Stroke::new(1.0, color);
            }
            job.append(&run.text, 0.0, fmt);
        }
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let gsz = galley.size();
        let x_off = match para.align {
            TextAlign::Center => ((wrap_w - gsz.x) * 0.5).max(0.0),
            TextAlign::Right => (wrap_w - gsz.x).max(0.0),
            TextAlign::Left | TextAlign::Justify => 0.0,
        };
        if para.bullet {
            clipped.text(
                Pos2::new(inner.left() + (indent - 10.0 * scale).max(0.0), y),
                egui::Align2::LEFT_TOP,
                "•",
                FontId::proportional(first_size),
                box_fg,
            );
        }
        let pos = Pos2::new(inner.left() + indent + x_off, y);
        clipped.galley(pos, galley.clone(), box_fg);
        if any_bold {
            clipped.galley(pos + egui::vec2(0.55, 0.0), galley, box_fg);
        }
        y += gsz.y + (4.0 * scale).max(2.0);
    }
}

fn paint_slide_table(
    ui: &Ui,
    painter: &egui::Painter,
    rect: Rect,
    rows: &[Vec<RichTableCell>],
    scale: f32,
    slide_bg: Color32,
    default_fg: Color32,
) {
    if rows.is_empty() || rect.width() < 16.0 || rect.height() < 12.0 {
        return;
    }
    let cols =
        rows.iter().map(|r| r.iter().map(|c| c.colspan.max(1) as usize).sum::<usize>()).max().unwrap_or(1).max(1);
    let col_w = rect.width() / cols as f32;
    let row_h = (rect.height() / rows.len() as f32).max(14.0 * scale);
    let border = Color32::from_gray(160);
    let hdr_fill = Color32::from_rgba_unmultiplied(60, 100, 160, 36);
    let font_px = (12.0 * scale).clamp(8.0, 22.0);

    for (r_i, row) in rows.iter().enumerate() {
        let y = rect.top() + r_i as f32 * row_h;
        let mut c = 0usize;
        for cell in row {
            if c >= cols {
                break;
            }
            let span = (cell.colspan.max(1) as usize).min(cols - c);
            let cell_rect = Rect::from_min_size(
                Pos2::new(rect.left() + c as f32 * col_w, y),
                egui::vec2(col_w * span as f32, row_h),
            );
            if r_i == 0 {
                painter.rect_filled(cell_rect, 0.0, hdr_fill);
            }
            painter.rect_stroke(cell_rect, 0.0, Stroke::new(0.75, border), egui::StrokeKind::Inside);
            let txt = cell.plain_text();
            if !txt.trim().is_empty() {
                let job = egui::text::LayoutJob {
                    wrap: egui::text::TextWrapping {
                        max_width: (cell_rect.width() - 6.0).max(12.0),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut job = job;
                let fg = adapt_color_for_bg([default_fg.r(), default_fg.g(), default_fg.b()], slide_bg, default_fg);
                job.append(
                    &txt,
                    0.0,
                    egui::TextFormat { font_id: FontId::proportional(font_px), color: fg, ..Default::default() },
                );
                let g = ui.fonts_mut(|f| f.layout_job(job));
                let pos = Pos2::new(cell_rect.left() + 3.0, cell_rect.top() + 2.0);
                painter.with_clip_rect(cell_rect.shrink(1.0)).galley(pos, g, fg);
            }
            c += span;
        }
    }
}
