//! Review local stashes and prepare a tracked-file stash.

use crate::{i18n::tr, panels::modal, theme};
use egui::{pos2, vec2, Align2, CornerRadius, FontId, Margin, Rect, RichText, Sense, Stroke, Ui};
use git_companion::{Operation, StashDropKey, Stashes};

const ROW_HEIGHT: f32 = 24.0;

#[derive(Default)]
pub(super) struct Form {
    message: String,
    drop_pending: Option<(String, StashDropKey, String)>,
}

impl Form {
    pub(super) fn created(&mut self) {
        self.message.clear();
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        stashes: &Stashes,
        enabled: bool,
    ) -> Option<(Operation, Option<String>)> {
        let p = theme::palette(ui);
        ui.add(
            egui::TextEdit::singleline(&mut self.message)
                .hint_text(tr("scm.stash_message_opt", "Stash message (optional)"))
                .char_limit(512)
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        let trimmed = self.message.trim();
        let can_create = enabled && trimmed.len() <= 512;
        let btn = if can_create {
            egui::Button::new(RichText::new(tr("scm.stash_create", "Stash tracked changes")).color(p.fg))
        } else {
            egui::Button::new(tr("scm.stash_create", "Stash tracked changes"))
        };
        if ui.add_enabled(can_create, btn.min_size(vec2(ui.available_width(), 24.0))).clicked() {
            let msg = if trimmed.is_empty() { "WIP" } else { trimmed };
            return Some((Operation::CreateStash { message: msg.into() }, None));
        }
        ui.add_space(4.0);
        ui.separator();

        if let Some((id, selection, summary)) = self.drop_pending.as_ref() {
            let (drop_entry, cancel) = egui::Frame::new()
                .fill(p.danger().gamma_multiply(0.10))
                .stroke(Stroke::new(1.0, p.danger()))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(tr("scm.stash_drop_question", "Drop this stash entry?")).small().color(p.fg),
                    );
                    ui.label(RichText::new(summary).monospace().small().color(p.dim));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let drop_entry = ui
                            .add_enabled_ui(enabled, |ui| {
                                modal::destructive(ui, tr("scm.stash_drop", "Drop stash").as_ref())
                            })
                            .inner;
                        let cancel = modal::plain(ui, tr("scm.delete_cancel", "Cancel").as_ref());
                        (drop_entry, cancel)
                    })
                    .inner
                })
                .inner;
            ui.add_space(4.0);
            if drop_entry {
                let operation = Operation::DropStash { id: id.clone(), selection: selection.clone() };
                self.drop_pending = None;
                return Some((operation, None));
            }
            if cancel {
                self.drop_pending = None;
            }
        }

        if stashes.items.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(tr("scm.no_stashes", "No stashes.")).color(p.dim));
            });
            return None;
        }

        let mut selected = None;
        egui::ScrollArea::vertical().id_salt("scm-stashes").auto_shrink(false).show_rows(
            ui,
            ROW_HEIGHT,
            stashes.items.len(),
            |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (idx, stash) in (range.start..).zip(&stashes.items[range]) {
                    ui.push_id(idx, |ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
                        let hovered = ui.rect_contains_pointer(rect);
                        let painter = ui.painter_at(rect);
                        if hovered {
                            painter.rect_filled(rect, 3.0, p.row);
                        }

                        // Hover-only right-aligned action chips: Diff, Apply, Drop.
                        let mut right_edge = rect.right() - 4.0;
                        let mut chips = Vec::new();
                        if hovered && enabled {
                            if stash.drop_key.is_some() {
                                let lbl = tr("scm.stash_drop_short", "Drop");
                                let w = measure_chip(ui, lbl.as_ref());
                                let r =
                                    Rect::from_center_size(pos2(right_edge - w * 0.5, rect.center().y), vec2(w, 18.0));
                                right_edge = r.left() - 3.0;
                                chips.push((0u8, lbl, r));
                            }
                            let apply_lbl = tr("scm.stash_apply", "Apply");
                            let aw = measure_chip(ui, apply_lbl.as_ref());
                            let ar =
                                Rect::from_center_size(pos2(right_edge - aw * 0.5, rect.center().y), vec2(aw, 18.0));
                            right_edge = ar.left() - 3.0;
                            chips.push((1u8, apply_lbl, ar));

                            let diff_lbl = tr("scm.stash_diff_short", "Diff");
                            let dw = measure_chip(ui, diff_lbl.as_ref());
                            let dr =
                                Rect::from_center_size(pos2(right_edge - dw * 0.5, rect.center().y), vec2(dw, 18.0));
                            right_edge = dr.left() - 3.0;
                            chips.push((2u8, diff_lbl, dr));
                        }

                        let text_rect = Rect::from_min_max(rect.min, pos2(right_edge.max(rect.left()), rect.bottom()));
                        let mut job = egui::text::LayoutJob::default();
                        job.wrap.max_width = (text_rect.width() - 10.0).max(0.0);
                        job.wrap.max_rows = 1;
                        job.append(&stash.summary, 0.0, egui::TextFormat::simple(FontId::proportional(12.5), p.fg));
                        if !stash.date.is_empty() {
                            job.append(&stash.date, 6.0, egui::TextFormat::simple(FontId::proportional(11.0), p.dim));
                        }
                        let galley = painter.layout_job(job);
                        ui.painter_at(text_rect).galley(
                            pos2(text_rect.left() + 6.0, text_rect.center().y - galley.size().y * 0.5),
                            galley,
                            p.fg,
                        );

                        let row_resp = ui.interact(
                            text_rect,
                            ui.scope_id().with("stash-row"),
                            if enabled { Sense::click() } else { Sense::hover() },
                        );
                        let row_resp = row_resp.on_hover_text(format!("{}\n{}", stash.summary, stash.date));
                        if row_resp.clicked() {
                            selected =
                                Some((Operation::ShowStash { id: stash.id.clone() }, Some(stash.summary.clone())));
                        }
                        if enabled {
                            row_resp.context_menu(|ui| {
                                if ui.button(tr("scm.stash_apply", "Apply")).clicked() {
                                    selected = Some((
                                        Operation::ApplyStash { id: stash.id.clone() },
                                        Some(stash.summary.clone()),
                                    ));
                                    ui.close();
                                }
                                if ui
                                    .button(tr(
                                        "scm.stash_apply_without_index",
                                        "Apply without restoring staged changes",
                                    ))
                                    .clicked()
                                {
                                    selected = Some((
                                        Operation::ApplyStashWorkingTree { id: stash.id.clone() },
                                        Some(stash.summary.clone()),
                                    ));
                                    ui.close();
                                }
                                if let Some(key) = &stash.drop_key {
                                    ui.separator();
                                    if ui.button(tr("scm.stash_drop", "Drop stash")).clicked() {
                                        self.drop_pending =
                                            Some((stash.id.clone(), key.clone(), stash.summary.clone()));
                                        ui.close();
                                    }
                                }
                            });
                        }

                        for (kind, lbl, chip_rect) in chips {
                            let resp = ui.interact(chip_rect, ui.scope_id().with(("stash-act", kind)), Sense::click());
                            let is_drop = kind == 0;
                            let fill = if resp.hovered() {
                                if is_drop {
                                    p.danger().gamma_multiply(0.20)
                                } else {
                                    p.chrome()
                                }
                            } else {
                                p.surface
                            };
                            let border = if is_drop && resp.hovered() { p.danger() } else { p.line_strong() };
                            let fg = if is_drop { p.danger() } else { p.fg };
                            let cp = ui.painter_at(chip_rect);
                            cp.rect_filled(chip_rect, CornerRadius::same(3), fill);
                            cp.rect_stroke(
                                chip_rect,
                                CornerRadius::same(3),
                                Stroke::new(1.0, border),
                                egui::StrokeKind::Inside,
                            );
                            cp.text(
                                chip_rect.center(),
                                Align2::CENTER_CENTER,
                                lbl.as_ref(),
                                FontId::proportional(10.5),
                                fg,
                            );
                            if resp.clicked() {
                                match kind {
                                    0 => {
                                        if let Some(key) = &stash.drop_key {
                                            self.drop_pending =
                                                Some((stash.id.clone(), key.clone(), stash.summary.clone()));
                                        }
                                    }
                                    1 => {
                                        selected = Some((
                                            Operation::ApplyStash { id: stash.id.clone() },
                                            Some(stash.summary.clone()),
                                        ));
                                    }
                                    2 => {
                                        selected = Some((
                                            Operation::ShowStash { id: stash.id.clone() },
                                            Some(stash.summary.clone()),
                                        ));
                                    }
                                    _ => {}
                                }
                            }
                        }
                    });
                }
            },
        );
        selected
    }
}

fn measure_chip(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(10.5), ui.visuals().text_color()).size().x + 10.0
}

#[cfg(test)]
mod tests {
    use super::super::{State, WorktreeChange};
    use git_companion::{Operation, Stashes};

    #[test]
    fn stash_creation_uses_the_worktree_confirmation_flow() {
        let root = std::path::PathBuf::from("/repo");
        let repository = serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap();
        let inventory = Stashes { repository, worktree_root: root.clone(), items: Vec::new() };
        let mut state = State { root: Some(root.clone()), stashes: Some(inventory), ..State::default() };
        state.start(&egui::Context::default(), Operation::CreateStash { message: "save".into() }, None);
        assert!(state.worker.is_none());
        let pending = state.pending_worktree_change.unwrap();
        assert_eq!(pending.scope, root);
        assert_eq!(pending.kind, WorktreeChange::CreateStash);
        assert_eq!(pending.detail, "save");
        assert!(!pending.armed);
        assert!(pending.request.repository.is_some());
    }

    #[test]
    fn stash_application_uses_the_worktree_confirmation_flow() {
        let root = std::path::PathBuf::from("/repo");
        let repository = serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap();
        let id = "a".repeat(40);
        let summary = "Refine formatting".to_owned();
        let inventory = Stashes {
            repository,
            worktree_root: root.clone(),
            items: vec![git_companion::Stash {
                id: id.clone(),
                summary: summary.clone(),
                date: String::new(),
                drop_key: None,
            }],
        };
        let mut state = State { root: Some(root.clone()), stashes: Some(inventory), ..State::default() };
        let ctx = egui::Context::default();
        state.start(&ctx, Operation::ApplyStash { id: "b".repeat(40) }, None);
        assert!(state.pending_worktree_change.is_none());
        state.start(&ctx, Operation::ApplyStashWorkingTree { id: id.clone() }, None);
        assert!(state.worker.is_none());
        let pending = state.pending_worktree_change.unwrap();
        assert_eq!(pending.scope, root);
        assert_eq!(pending.kind, WorktreeChange::ApplyStash);
        assert_eq!(pending.detail, summary);
        assert!(
            matches!(pending.request.operation, Operation::ApplyStashWorkingTree { id: selected } if selected == id)
        );
        assert!(!pending.armed);
        assert!(pending.request.repository.is_some());
    }
}
