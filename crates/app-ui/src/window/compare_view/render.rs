//! Draw the side-by-side or inline comparison in an editor tab or a standalone comparison window.

use super::{CompareView, Kind, MAX_ROWS};
use crate::{i18n::tr, theme};
use egui::{
    pos2, vec2, Align2, Color32, Context, CornerRadius, FontId, Rect, RichText, ScrollArea, Sense, Stroke, Ui, Window,
};

/// What the window asked for this frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    None,
    Close,
    Unified,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    ApplyGitSelection(git_companion::DiffSelection),
}

pub fn show_with_escape(ctx: &Context, view: &mut CompareView, allow_escape: bool) -> Request {
    let mut request = Request::None;
    if allow_escape && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        return Request::Close;
    }
    let avail = (ctx.content_rect().size() - vec2(32.0, 32.0)).max(vec2(1.0, 1.0));
    let default_size = vec2(980.0_f32.min(avail.x), 560.0_f32.min(avail.y));
    let mut open = true;
    // The arrow in a label is not in the default font.
    let to = tr("compare.to", "to");
    let title = tr("compare.title", "Compare: {label}").replace("{label}", &view.label.replace('→', &to));
    Window::new(title)
        .id(egui::Id::unique("compare-view"))
        .open(&mut open)
        .default_size(default_size)
        .collapsible(false)
        .show(ctx, |ui| request = contents(ui, view, None));
    if !open {
        request = Request::Close;
    }
    request
}

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
pub struct Dock {
    pub scroll_id: Option<egui::Id>,
    pub open_file_requested: bool,
}

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
impl Dock {
    pub fn new(_view: &CompareView) -> Self {
        Self { scroll_id: None, open_file_requested: false }
    }
}

#[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
struct Dock;

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
pub fn show_docked(ui: &mut Ui, view: &mut CompareView, dock: &mut Dock) -> Request {
    dock.open_file_requested = false;
    contents(ui, view, Some(dock))
}

fn contents(
    ui: &mut Ui,
    view: &mut CompareView,
    #[cfg_attr(
        not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")),
        allow(unused_mut)
    )]
    mut dock: Option<&mut Dock>,
) -> Request {
    view.poll_rebuild();
    let mut request = Request::None;
    let p = theme::palette(ui);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let noun =
            if view.changes == 1 { tr("compare.change_one", "change") } else { tr("compare.change_many", "changes") };
        ui.label(RichText::new(format!("{} {noun}", view.changes)).strong());
        if view.truncated {
            let truncated =
                tr("compare.truncated", "· showing the first {max} rows").replace("{max}", &MAX_ROWS.to_string());
            ui.label(RichText::new(truncated).small().color(p.warn()));
        }

        // Prev Change / Next Change navigation buttons.
        if !view.hunk_rows.is_empty() {
            if compact_pill_button(ui, tr("compare.prev_change", "Prev").as_ref(), false, p)
                .on_hover_text(tr("compare.prev_change_tip", "Previous change"))
                .clicked()
            {
                let len = view.hunk_rows.len();
                view.current_hunk = if view.current_hunk == 0 { len - 1 } else { view.current_hunk - 1 };
                jump_to_hunk(view);
            }
            if compact_pill_button(ui, tr("compare.next_change", "Next").as_ref(), false, p)
                .on_hover_text(tr("compare.next_change_tip", "Next change"))
                .clicked()
            {
                let len = view.hunk_rows.len();
                view.current_hunk = (view.current_hunk + 1) % len;
                jump_to_hunk(view);
            }
        }

        // In-place Side-by-Side / Inline toggle.
        if compact_pill_button(ui, tr("compare.side_by_side", "Side-by-Side").as_ref(), !view.inline_mode, p).clicked()
        {
            view.inline_mode = false;
        }
        if compact_pill_button(ui, tr("compare.inline", "Inline").as_ref(), view.inline_mode, p).clicked() {
            view.inline_mode = true;
            view.ensure_inline_rows();
        }
        if view.rebuilding.is_some() {
            ui.weak("Comparing…");
        } else if matches!(view.source, super::Source::Buffers { .. })
            && compact_pill_button(ui, "Ignore WS", view.ignore_whitespace, p)
                .on_hover_text("Ignore leading, trailing, and repeated whitespace differences")
                .clicked()
        {
            view.toggle_whitespace(ui.ctx());
        }
        if let Some(message) = &view.rebuild_error {
            ui.colored_label(p.warn(), message);
        }

        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        if view.file_path.is_some() {
            if let Some(dock) = dock.as_mut() {
                if compact_pill_button(ui, tr("scm.open_file", "Open File").as_ref(), false, p).clicked() {
                    dock.open_file_requested = true;
                }
            }
        }

        let unified_label = tr("compare.open_unified", "Open as Unified Diff");
        let unified = |ui: &mut Ui| crate::panels::modal::plain(ui, &unified_label);
        if dock.is_none() {
            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                if crate::panels::modal::plain(ui, &tr("compare.close", "Close")) {
                    request = Request::Close;
                }
                if unified(ui) {
                    request = Request::Unified;
                }
            });
        } else if unified(ui) {
            request = Request::Unified;
        }
    });
    ui.separator();
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    if let Some(staging) = &mut view.staging {
        if staging.has_selection() {
            if let Some(selection) = staging.toolbar(ui) {
                request = Request::ApplyGitSelection(selection);
            }
            ui.separator();
        }
    }
    rows_ui(ui, view, dock).unwrap_or(request)
}

fn jump_to_hunk(view: &mut CompareView) {
    let Some(&src_row) = view.hunk_rows.get(view.current_hunk) else { return };
    if view.inline_mode {
        view.ensure_inline_rows();
        let mapped = view.inline_rows.iter().position(|&(r, _)| r >= src_row).unwrap_or(0);
        view.scroll_to_row = Some(mapped);
    } else {
        view.scroll_to_row = Some(src_row);
    }
}

fn compact_pill_button(ui: &mut Ui, label: &str, active: bool, p: theme::Palette) -> egui::Response {
    let fg = if active { p.accent_text } else { p.fg };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(11.5), fg);
    let size = vec2(galley.size().x + 12.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if active {
        p.accent.gamma_multiply(0.14)
    } else if resp.hovered() {
        p.row
    } else {
        p.bg
    };
    let border = if active { p.accent } else { p.line_strong() };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), fill);
    painter.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, border), egui::StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() * 0.5, galley, fg);
    resp
}

fn rows_ui(ui: &mut Ui, view: &mut CompareView, dock: Option<&mut Dock>) -> Option<Request> {
    #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
    let _ = dock;
    let p = theme::palette(ui);
    if view.rows.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(tr("compare.no_remaining", "No remaining changes.")).color(p.dim));
        });
        return None;
    }

    let avail_w = ui.available_width().max(1.0);
    let half = ((avail_w - ui.spacing().item_spacing.x) * 0.5 - 4.0).max(1.0);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let (advance, digit_w) = ui.fonts_mut(|fonts| (fonts.glyph_width(&font, 'M'), fonts.glyph_width(&font, '0')));
    let digits = view.max_line_no.max(1).ilog10() as usize + 1;
    let gutter_w = (digits.max(3) as f32 * digit_w + 12.0).max(38.0);
    let content_left = gutter_w + 6.0;
    let text_left = gutter_w + 10.0;

    let (red, green) = (p.danger(), p.ok());
    let added = view.rows.iter().filter(|r| matches!(r.kind, Kind::Added | Kind::Changed)).count();
    let removed = view.rows.iter().filter(|r| matches!(r.kind, Kind::Removed | Kind::Changed)).count();

    if view.inline_mode {
        egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
            ui.set_width((avail_w - 16.0).max(0.0));
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} / {}", view.left_label, view.right_label)).strong().small().color(p.fg),
                );
                ui.label(RichText::new(format!("-{removed}")).monospace().small().color(red));
                ui.label(RichText::new(format!("+{added}")).monospace().small().color(green));
            });
        });
    } else {
        ui.horizontal(|ui| {
            egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                ui.set_width((half - 16.0).max(0.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&view.left_label).strong().small().color(p.dim));
                    ui.label(RichText::new(format!("-{removed}")).monospace().small().color(red));
                });
            });
            egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                ui.set_width((half - 16.0).max(0.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&view.right_label).strong().small().color(p.fg));
                    ui.label(RichText::new(format!("+{added}")).monospace().small().color(green));
                });
            });
        });
    }
    ui.separator();

    let base_height = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    let height = if view.staging.is_some() { base_height.max(ui.spacing().interact_size.y) } else { base_height };
    #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
    let height = base_height;

    if view.inline_mode {
        view.ensure_inline_rows();
    }

    let mut scroll = ScrollArea::both().auto_shrink(false);
    if let Some(target_row) = view.scroll_to_row.take() {
        scroll = scroll.vertical_scroll_offset(target_row as f32 * height);
    }

    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    let mut request = None;
    #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
    let request = None;

    let total_rows = if view.inline_mode { view.inline_rows.len() } else { view.rows.len() };
    let pane_w = half.max(text_left + view.widest as f32 * advance + 16.0);
    let inline_text_left = gutter_w * 2.0 + 22.0;
    let inline_w = avail_w.max(inline_text_left + view.widest as f32 * advance + 16.0);

    let _output = scroll.show_rows(ui, height, total_rows, |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if view.inline_mode {
            for idx in range {
                let Some(&(src_idx, is_new)) = view.inline_rows.get(idx) else { continue };
                let Some(row) = view.rows.get(src_idx) else { continue };
                if row.kind == Kind::Gap {
                    #[cfg(all(
                        any(target_os = "linux", target_os = "windows", target_os = "macos"),
                        feature = "plugins"
                    ))]
                    if let Some(selection) =
                        view.staging.as_ref().and_then(|s| s.hunk(ui, src_idx, &row.old, inline_w, height))
                    {
                        if let Some(selection) = selection {
                            request = Some(Request::ApplyGitSelection(selection));
                        }
                        continue;
                    }
                    paint_gap_band(ui, &row.old, inline_w, height, p);
                    continue;
                }
                let (old_side, old_no, new_no, marker, line, tint, span) = match row.kind {
                    Kind::Same => (false, row.old_no, row.new_no, ' ', row.old.as_str(), None, None),
                    Kind::Removed => (true, row.old_no, None, '-', row.old.as_str(), Some(red), None),
                    Kind::Added => (false, None, row.new_no, '+', row.new.as_str(), Some(green), None),
                    Kind::Changed if !is_new => {
                        let (old_span, _) = changed_byte_spans(&row.old, &row.new);
                        (true, row.old_no, None, '-', row.old.as_str(), Some(red), Some(old_span))
                    }
                    Kind::Changed => {
                        let (_, new_span) = changed_byte_spans(&row.old, &row.new);
                        (false, None, row.new_no, '+', row.new.as_str(), Some(green), Some(new_span))
                    }
                    Kind::Gap => continue,
                };
                let size = vec2(inline_w, height);
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                let (rect, selected) = {
                    let target_no = if old_side { old_no } else { new_no };
                    if let (Some(staging), Some(number)) = (tint.and(view.staging.as_mut()), target_no) {
                        let diff_line = if old_side {
                            git_companion::DiffLine::Old(number)
                        } else {
                            git_companion::DiffLine::New(number)
                        };
                        staging.cell(ui, size, diff_line)
                    } else {
                        (ui.allocate_exact_size(size, Sense::hover()).0, false)
                    }
                };
                #[cfg(not(all(
                    any(target_os = "linux", target_os = "windows", target_os = "macos"),
                    feature = "plugins"
                )))]
                let (rect, selected) = {
                    let _ = old_side;
                    (ui.allocate_exact_size(size, Sense::hover()).0, false)
                };
                paint_row_bg(ui, rect, tint, false, selected, p);
                let painter = ui.painter_at(rect);
                if let Some(n) = old_no {
                    painter.text(
                        pos2(rect.left() + gutter_w, rect.center().y),
                        Align2::RIGHT_CENTER,
                        n.to_string(),
                        font.clone(),
                        p.faint,
                    );
                }
                if let Some(n) = new_no {
                    painter.text(
                        pos2(rect.left() + gutter_w * 2.0 + 4.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        n.to_string(),
                        font.clone(),
                        p.faint,
                    );
                }
                if marker != ' ' {
                    painter.text(
                        pos2(rect.left() + gutter_w * 2.0 + 13.0, rect.center().y),
                        Align2::CENTER_CENTER,
                        marker,
                        font.clone(),
                        tint.unwrap_or(p.dim),
                    );
                }
                let content_rect = Rect::from_min_max(pos2(rect.left() + inline_text_left - 2.0, rect.top()), rect.max);
                paint_line_text(
                    ui,
                    content_rect,
                    pos2(rect.left() + inline_text_left, rect.center().y),
                    line,
                    &font,
                    tint,
                    span,
                    p,
                );
            }
        } else {
            let full_w = pane_w * 2.0 + ui.spacing().item_spacing.x;
            for (src_idx, row) in (range.start..).zip(view.rows.get(range).unwrap_or_default()) {
                if row.kind == Kind::Gap {
                    #[cfg(all(
                        any(target_os = "linux", target_os = "windows", target_os = "macos"),
                        feature = "plugins"
                    ))]
                    if let Some(selection) =
                        view.staging.as_ref().and_then(|s| s.hunk(ui, src_idx, &row.old, full_w, height))
                    {
                        if let Some(selection) = selection {
                            request = Some(Request::ApplyGitSelection(selection));
                        }
                        continue;
                    }
                    let _ = src_idx;
                    paint_gap_band(ui, &row.old, full_w, height, p);
                    continue;
                }
                let (old_span, new_span) = if row.kind == Kind::Changed {
                    let (a, b) = changed_byte_spans(&row.old, &row.new);
                    (Some(a), Some(b))
                } else {
                    (None, None)
                };
                ui.horizontal(|ui| {
                    for (old_side, no, line, tint, span) in [
                        (
                            true,
                            row.old_no,
                            row.old.as_str(),
                            matches!(row.kind, Kind::Changed | Kind::Removed).then_some(red),
                            old_span,
                        ),
                        (
                            false,
                            row.new_no,
                            row.new.as_str(),
                            matches!(row.kind, Kind::Changed | Kind::Added).then_some(green),
                            new_span,
                        ),
                    ] {
                        let size = vec2(pane_w, height);
                        #[cfg(all(
                            any(target_os = "linux", target_os = "windows", target_os = "macos"),
                            feature = "plugins"
                        ))]
                        let (rect, selected) =
                            if let (Some(staging), Some(number)) = (tint.and(view.staging.as_mut()), no) {
                                let diff_line = if old_side {
                                    git_companion::DiffLine::Old(number)
                                } else {
                                    git_companion::DiffLine::New(number)
                                };
                                staging.cell(ui, size, diff_line)
                            } else {
                                (ui.allocate_exact_size(size, Sense::hover()).0, false)
                            };
                        #[cfg(not(all(
                            any(target_os = "linux", target_os = "windows", target_os = "macos"),
                            feature = "plugins"
                        )))]
                        let (rect, selected) = {
                            let _ = old_side;
                            (ui.allocate_exact_size(size, Sense::hover()).0, false)
                        };
                        paint_row_bg(ui, rect, tint, no.is_none(), selected, p);
                        let num = no.map_or_else(String::new, |n| n.to_string());
                        let painter = ui.painter_at(rect);
                        painter.text(
                            pos2((rect.left() + gutter_w).min(rect.right()), rect.center().y),
                            Align2::RIGHT_CENTER,
                            num,
                            font.clone(),
                            p.faint,
                        );
                        let content_rect = Rect::from_min_max(
                            pos2((rect.left() + content_left).min(rect.right()), rect.top()),
                            rect.max,
                        );
                        paint_line_text(
                            ui,
                            content_rect,
                            pos2(rect.left() + text_left, rect.center().y),
                            line,
                            &font,
                            tint,
                            span,
                            p,
                        );
                    }
                });
            }
        }
    });
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    if let Some(dock) = dock {
        dock.scroll_id = Some(_output.id);
    }
    request
}

fn paint_gap_band(ui: &mut Ui, header: &str, width: f32, height: f32, p: theme::Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(ui.available_width()), height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, p.surface);
    painter.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, p.line));
    painter.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, p.line));
    let label = if header.is_empty() { "⋯" } else { header };
    painter.text(pos2(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::monospace(11.0), p.dim);
}

fn paint_row_bg(ui: &Ui, rect: Rect, tint: Option<Color32>, empty_side: bool, selected: bool, p: theme::Palette) {
    let painter = ui.painter();
    if let Some(c) = tint {
        painter.rect_filled(rect, 0.0, c.gamma_multiply(0.13));
        painter.rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0.0, c);
    } else if empty_side {
        painter.rect_filled(rect, 0.0, p.surface);
    }
    if selected {
        painter.rect_filled(rect, 0.0, p.accent.gamma_multiply(0.28));
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0, p.accent), egui::StrokeKind::Inside);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_line_text(
    ui: &Ui,
    clip_rect: Rect,
    left_center: egui::Pos2,
    line: &str,
    font: &FontId,
    tint: Option<Color32>,
    changed_span: Option<std::ops::Range<usize>>,
    p: theme::Palette,
) {
    let painter = ui.painter_at(clip_rect);
    let text_color = if tint.is_some() { p.fg } else { p.dim };
    if let (Some(c), Some(span)) = (tint, changed_span) {
        if !span.is_empty()
            && span.end <= line.len()
            && line.is_char_boundary(span.start)
            && line.is_char_boundary(span.end)
        {
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            let normal = egui::TextFormat::simple(font.clone(), text_color);
            let mut hi = egui::TextFormat::simple(font.clone(), p.fg);
            hi.background = c.gamma_multiply(0.32);
            if span.start > 0 {
                job.append(&line[..span.start], 0.0, normal.clone());
            }
            job.append(&line[span.start..span.end], 0.0, hi);
            if span.end < line.len() {
                job.append(&line[span.end..], 0.0, normal);
            }
            let galley = painter.layout_job(job);
            painter.galley(pos2(left_center.x, left_center.y - galley.size().y * 0.5), galley, text_color);
            return;
        }
    }
    painter.text(left_center, Align2::LEFT_CENTER, line, font.clone(), text_color);
}

/// Computes the byte spans of the differing middle substrings between `old` and `new`.
fn changed_byte_spans(old: &str, new: &str) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let prefix = old
        .char_indices()
        .zip(new.char_indices())
        .take_while(|((_, a), (_, b))| a == b)
        .last()
        .map_or(0, |((i, a), _)| i + a.len_utf8());
    let old_rem = &old[prefix..];
    let new_rem = &new[prefix..];
    let suffix: usize =
        old_rem.chars().rev().zip(new_rem.chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let old_end = old.len().saturating_sub(suffix).max(prefix);
    let new_end = new.len().saturating_sub(suffix).max(prefix);
    (prefix..old_end, prefix..new_end)
}
