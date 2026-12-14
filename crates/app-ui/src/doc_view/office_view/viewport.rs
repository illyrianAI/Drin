//! Variable-height rows. Offscreen heights are estimates only. Every visible row
//! is measured at its current width, font and DPI, including after a resize.
use egui::{pos2, vec2, Align, Layout, Rect, Ui, UiBuilder};

#[derive(Debug, Clone, Default)]
pub(super) struct Rows {
    heights: Vec<f32>,
    offsets: Vec<f32>,
    // The first visible block and its old offset survive structural changes above it.
    anchor: Option<(usize, f32)>,
    pub focused: Option<usize>,
    pub columns: Option<usize>,
}

impl Rows {
    fn update_from(&mut self, start: usize) {
        for i in start..self.heights.len() {
            self.offsets[i + 1] = self.offsets[i] + self.heights[i];
        }
    }

    /// Preserve measurements of shared blocks on both sides of an insertion/deletion.
    /// A zero height defers the estimate until the next frame has the current font and spacing.
    pub fn splice(&mut self, start: usize, old_end: usize, new_end: usize) {
        if self.heights.is_empty() || old_end > self.heights.len() {
            return;
        }
        self.heights.splice(start..old_end, std::iter::repeat_n(0., new_end - start));
        self.offsets.clear();
        if let Some((row, _)) = &mut self.anchor {
            if *row >= old_end {
                *row = *row - old_end + new_end;
            } else if *row >= start {
                self.anchor = None;
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        count: usize,
        gap: f32,
        mut estimate: impl FnMut(usize) -> f32,
        mut paint: impl FnMut(&mut Ui, usize),
    ) {
        if count == 0 {
            self.heights.clear();
            self.offsets.clear();
            self.focused = None;
            self.anchor = None;
            return;
        }
        if self.heights.len() != count {
            self.heights.clear();
            self.heights.resize(count, 0.);
            self.offsets.clear();
            self.anchor = None;
        }
        if self.offsets.len() != count + 1 {
            for (i, height) in self.heights.iter_mut().enumerate() {
                if *height == 0. {
                    *height = estimate(i).max(1.) + gap;
                }
            }
            self.offsets.resize(count + 1, 0.);
            self.update_from(0);
            if let Some((row, old)) = self.anchor.filter(|&(row, _)| row < count) {
                let delta = old - self.offsets[row];
                if delta.abs() > 0.25 {
                    ui.scroll_with_delta_animation(vec2(0., delta), egui::style::ScrollAnimation::none());
                }
            }
        }
        let area = ui.available_rect_before_wrap();
        let origin = area.min;
        let top = ui.clip_rect().top() - origin.y;
        let bottom = ui.clip_rect().bottom() - origin.y;
        let first = self.offsets.partition_point(|&offset| offset <= top).saturating_sub(1).min(count - 1);
        let mut first_changed = count;
        let mut draw = |i: usize, y: f32| {
            let at = origin.y + y;
            let rect = Rect::from_min_max(pos2(origin.x, at), pos2(area.right(), at));
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::LEFT))
                    .scope_id(ui.scope_id().with(("office-row", i))),
            );
            paint(&mut row, i);
            let height = row.min_rect().height().max(1.) + gap;
            if (self.heights[i] - height).abs() > 0.25 {
                first_changed = first_changed.min(i);
                self.heights[i] = height;
            }
            self.heights[i]
        };
        let mut next = first;
        let mut y = self.offsets[first];
        while next < count && y <= bottom {
            y += draw(next, y);
            next += 1;
        }
        // Retain the focused TextEdit even when its block scrolls offscreen. This preserves
        // selection, keyboard navigation and an in-progress IME composition.
        if let Some(i) = self.focused.filter(|&i| i < count && !(first..next).contains(&i)) {
            draw(i, self.offsets[i]);
        }
        if first_changed < count {
            let anchor = self.offsets[first];
            self.update_from(first_changed);
            if first_changed < first {
                ui.scroll_with_delta_animation(
                    vec2(0., anchor - self.offsets[first]),
                    egui::style::ScrollAnimation::none(),
                );
            }
            ui.request_repaint();
        }
        self.anchor = Some((first, self.offsets[first]));
        let height = (self.offsets[count] - gap).max(0.);
        ui.advance_cursor_after_rect(Rect::from_min_size(origin, vec2(area.width(), height)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_scroll_keeps_the_focused_row_alive_and_bounds_layout_work() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut rows = Rows { focused: Some(3), ..Rows::default() };
        let mut seen = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600., 400.))),
            ..Default::default()
        };
        let mut frame = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().vertical_scroll_offset(40_000.).show(ui, |ui| {
                seen.clear();
                rows.show(
                    ui,
                    4000,
                    4.,
                    |_| 16.,
                    |ui, i| {
                        seen.push(i);
                        ui.allocate_space(vec2(10., 16.));
                    },
                );
            });
        });
        frame.textures_delta.clear();
        assert!(seen.contains(&3));
        assert!(seen.iter().any(|&i| i >= 1990));
        assert!(seen.len() < 30, "visited {} rows", seen.len());
    }

    #[test]
    fn format_undo_redo_and_structural_edits_preserve_measured_rows() {
        use crate::doc_view::NativeDocState;
        use doc_codecs::{
            rich::{RichBlock, RichDoc},
            NativeDocument,
        };

        let doc = RichDoc { blocks: vec![RichBlock::Rule; 4].into(), ..Default::default() };
        let mut native = NativeDocState::new(NativeDocument::Office(doc));
        native.office.blocks = Rows {
            heights: vec![140., 100., 78., 230.],
            offsets: vec![0., 140., 240., 318., 548.],
            anchor: Some((3, 318.)),
            ..Rows::default()
        };

        native.snapshot_undo();
        let NativeDocument::Office(doc) = &mut native.doc else { unreachable!() };
        doc.blocks[3] = RichBlock::PageBreak;
        native.office.after_edit(native.undo.undo.last(), doc);
        assert_eq!(native.office.blocks.offsets[3], 318.);
        assert!(native.undo());
        assert_eq!(native.office.blocks.offsets[3], 318.);
        assert!(native.redo());
        assert_eq!(native.office.blocks.offsets[3], 318.);

        native.snapshot_undo();
        let NativeDocument::Office(doc) = &mut native.doc else { unreachable!() };
        doc.blocks.insert(1, RichBlock::PageBreak);
        native.office.after_edit(native.undo.undo.last(), doc);
        assert_eq!(native.office.blocks.heights, [140., 0., 100., 78., 230.]);
        assert_eq!(native.office.blocks.anchor, Some((4, 318.)));
        assert!(native.undo());
        assert_eq!(native.office.blocks.heights, [140., 100., 78., 230.]);
        assert_eq!(native.office.blocks.anchor, Some((3, 318.)));
        assert!(native.redo());
        assert_eq!(native.office.blocks.anchor, Some((4, 318.)));
    }

    #[test]
    fn anchor_correction_snaps_without_scroll_animation() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut rows = Rows::default();
        let mut heights = vec![40.0f32; 40];
        let run = |rows: &mut Rows, time: f64, hs: &[f32], scroll_to: Option<f32>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))),
                time: Some(time),
                ..Default::default()
            };
            let mut y_offset = 0.0f32;
            let mut out = ctx.run_ui(raw, |ui| {
                let mut area = egui::ScrollArea::vertical().id_salt("office-snap-test");
                if let Some(y) = scroll_to {
                    area = area.vertical_scroll_offset(y);
                }
                let so = area.show(ui, |ui| {
                    rows.show(
                        ui,
                        hs.len(),
                        0.0,
                        |_| 40.0,
                        |ui, i| {
                            let _ = ui.allocate_exact_size(vec2(300.0, hs[i]), egui::Sense::hover());
                        },
                    );
                });
                y_offset = so.state.clamped_offset().y;
            });
            out.textures_delta.clear();
            (out.viewport_output[&egui::ViewportId::ROOT].repaint_delay, y_offset)
        };
        for step in 0..4 {
            let _ = run(&mut rows, step as f64 * 0.1, &heights, Some(400.0));
        }
        heights.insert(2, 80.0);
        rows.splice(2, 2, 3);
        let _ = run(&mut rows, 1.0, &heights, None);
        let (_d2, y2) = run(&mut rows, 1.016, &heights, None);
        let (d3, y3) = run(&mut rows, 1.032, &heights, None);
        assert!((y2 - 440.0).abs() < 0.5, "scroll offset must snap immediately, got {y2}");
        assert!((y3 - 440.0).abs() < 0.5, "scroll offset must stay stable, got {y3}");
        assert!(d3 > std::time::Duration::from_secs(1), "must settle without animation repaints, got {d3:?}");
    }
}
