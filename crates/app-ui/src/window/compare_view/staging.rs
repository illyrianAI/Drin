//! In a Git comparison, each old or new changed line is independently selectable.

use crate::{i18n::tr, panels::source_control::GitReview, theme};
use egui::{pos2, vec2, Align2, CornerRadius, FontId, Rect, Sense, Stroke, Ui, Vec2};
use git_companion::{DiffKind, DiffLine, DiffSelection, MAX_SELECTED_LINES};
use std::collections::BTreeSet;

pub(in crate::window) struct Staging {
    pub review: GitReview,
    pub digest: String,
    selected: BTreeSet<DiffLine>,
    hunks: Vec<usize>,
}

impl Staging {
    pub(super) fn new(review: GitReview, patch: &str, hunks: Vec<usize>) -> Option<Self> {
        if git_companion::hunk_count(patch)? != hunks.len() {
            return None;
        }
        Some(Self { review, digest: plugin_host::sha256::hex(patch.as_bytes()), selected: BTreeSet::new(), hunks })
    }

    pub(super) fn has_selection(&self) -> bool {
        !self.selected.is_empty()
    }

    pub(super) fn cell(&mut self, ui: &mut Ui, size: Vec2, line: DiffLine) -> (Rect, bool) {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        if response.on_hover_text(tr("scm.select_line", "Select changed line")).clicked()
            && !self.selected.remove(&line)
            && self.selected.len() < MAX_SELECTED_LINES
        {
            self.selected.insert(line);
        }
        (rect, self.selected.contains(&line))
    }

    pub(super) fn hunk(
        &self,
        ui: &mut Ui,
        row: usize,
        header: &str,
        width: f32,
        height: f32,
    ) -> Option<Option<DiffSelection>> {
        let number = self.hunks.binary_search(&row).ok()?;
        let p = theme::palette(ui);
        let label = if self.review.kind == DiffKind::Staged {
            tr("scm.unstage_hunk", "Unstage Hunk")
        } else {
            tr("scm.stage_hunk", "Stage Hunk")
        };
        let (rect, _) = ui.allocate_exact_size(vec2(width.max(ui.available_width()), height), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, p.surface);
        painter.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, p.line));
        painter.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, p.line));

        // Right-aligned Stage Hunk / Unstage Hunk pill button.
        let btn_galley = painter.layout_no_wrap(label.as_ref().to_owned(), FontId::proportional(11.0), p.fg);
        let btn_w = btn_galley.size().x + 14.0;
        let btn_rect = Rect::from_center_size(
            pos2((rect.right() - btn_w * 0.5 - 8.0).max(rect.left() + btn_w * 0.5), rect.center().y),
            vec2(btn_w, (height - 4.0).clamp(16.0, 20.0)),
        );

        // Monospace hunk header on the left.
        let header_text = if header.is_empty() { "@@ ... @@" } else { header };
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = (btn_rect.left() - rect.left() - 16.0).max(0.0);
        job.wrap.max_rows = 1;
        job.append(header_text, 0.0, egui::TextFormat::simple(FontId::monospace(11.0), p.dim));
        let header_galley = painter.layout_job(job);
        painter.galley(pos2(rect.left() + 10.0, rect.center().y - header_galley.size().y * 0.5), header_galley, p.dim);

        let resp = ui.interact(btn_rect, ui.scope_id().with(("hunk-btn", number)), Sense::click());
        let fill = if resp.hovered() { p.row_active() } else { p.bg };
        let border = if resp.hovered() { p.accent } else { p.line_strong() };
        let fg = if resp.hovered() { p.accent_text } else { p.fg };
        let bp = ui.painter_at(btn_rect);
        bp.rect_filled(btn_rect, CornerRadius::same(3), fill);
        bp.rect_stroke(btn_rect, CornerRadius::same(3), Stroke::new(1.0, border), egui::StrokeKind::Inside);
        bp.text(btn_rect.center(), Align2::CENTER_CENTER, label.as_ref(), FontId::proportional(11.0), fg);
        Some(resp.clicked().then_some(DiffSelection::Hunk(number)))
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui) -> Option<DiffSelection> {
        if self.selected.is_empty() {
            return None;
        }
        let unstage = self.review.kind == DiffKind::Staged;
        let p = theme::palette(ui);
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let line_action = if unstage {
                tr("scm.unstage_lines", "Unstage selected lines")
            } else {
                tr("scm.stage_lines", "Stage selected lines")
            };
            if crate::panels::modal::primary(ui, line_action.as_ref()) {
                action = Some(DiffSelection::Lines(self.selected.iter().copied().collect()));
            }
            ui.label(
                egui::RichText::new(format!("{} / {MAX_SELECTED_LINES}", self.selected.len()))
                    .monospace()
                    .small()
                    .color(p.dim),
            );
            if crate::panels::modal::plain(ui, tr("scm.clear_selection", "Clear selection").as_ref()) {
                self.selected.clear();
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    #[test]
    fn clicks_select_the_old_and_new_sides_independently() {
        let patch = "diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n+new\n";
        let review = GitReview {
            root: "/project".into(),
            repository: serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap(),
            path: b"a".to_vec(),
            kind: DiffKind::Unstaged,
            generation: (0, 0),
        };
        let mut staging = Staging::new(review, patch, vec![0]).unwrap();
        let ctx = Context::default();
        let mut rects = [Rect::NOTHING; 2];
        let mut time = 0.;
        let mut frame = |events, staging: &mut Staging| {
            time += 0.05;
            let input = RawInput {
                events,
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 300.0))),
                ..RawInput::default()
            };
            ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        rects[0] = staging.cell(ui, Vec2::new(120.0, 20.0), DiffLine::Old(1)).0;
                        rects[1] = staging.cell(ui, Vec2::new(120.0, 20.0), DiffLine::New(1)).0;
                    });
                });
            })
            .textures_delta
            .clear();
            rects
        };
        frame(Vec::new(), &mut staging);
        let positions = frame(Vec::new(), &mut staging).map(|rect| rect.center());
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        frame(click(positions[0]), &mut staging);
        assert_eq!(staging.selected.iter().copied().collect::<Vec<_>>(), [DiffLine::Old(1)]);
        frame(click(positions[1]), &mut staging);
        assert_eq!(staging.selected.iter().copied().collect::<Vec<_>>(), [DiffLine::Old(1), DiffLine::New(1)]);
        frame(click(positions[0]), &mut staging);
        assert_eq!(staging.selected.iter().copied().collect::<Vec<_>>(), [DiffLine::New(1)]);
    }
}
