//! Inventory and lock controls for Git checkouts.

use crate::{i18n::tr, theme};
use egui::{CornerRadius, Margin, RichText, Stroke, Ui};
use git_companion::{Operation, Worktree};

pub(super) fn show(ui: &mut Ui, worktrees: &[Worktree], can_start: bool) -> Option<Operation> {
    let p = theme::palette(ui);
    if worktrees.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(tr("scm.no_worktrees", "No worktrees.")).color(p.dim));
        });
        return None;
    }
    let mut operation = None;
    egui::ScrollArea::vertical().id_salt("scm-worktrees").auto_shrink(false).show(ui, |ui| {
        for worktree in worktrees {
            let location = if worktree.location.is_empty() {
                tr("scm.repo_storage", "Repository storage")
            } else {
                worktree.location.as_str().into()
            };
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, if worktree.current { p.accent.gamma_multiply(0.6) } else { p.line }))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(RichText::new(location.as_ref()).strong().size(12.0).color(p.fg)).truncate())
                        .on_hover_text(location.as_ref());
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if let Some(branch) = &worktree.branch {
                            ui.add(
                                egui::Label::new(RichText::new(branch).monospace().size(11.0).color(p.dim)).truncate(),
                            );
                        } else if let Some(head) = worktree.head.as_deref().and_then(|id| id.get(..7)) {
                            ui.label(RichText::new(head).monospace().size(11.0).color(p.dim));
                        }
                        if worktree.current {
                            pill(ui, tr("scm.current_worktree", "Current").as_ref(), p.accent, p.accent_text);
                        }
                        if worktree.locked {
                            pill(ui, tr("scm.locked_worktree", "Locked").as_ref(), p.warn(), p.warn());
                        }
                    });
                    if let Some(lock_target) = &worktree.lock_target {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let label = if worktree.locked {
                                tr("scm.unlock_worktree", "Unlock")
                            } else {
                                tr("scm.lock_worktree", "Lock")
                            };
                            if ui
                                .add_enabled(can_start, egui::Button::new(label).small())
                                .on_hover_text(location.as_ref())
                                .clicked()
                            {
                                operation = Some(Operation::SetWorktreeLock {
                                    location: lock_target.clone(),
                                    locked: !worktree.locked,
                                });
                            }
                            if !worktree.current && !worktree.locked {
                                if let Some(expected) = worktree.head.as_ref() {
                                    if ui
                                        .add_enabled(
                                            can_start,
                                            egui::Button::new(
                                                RichText::new(tr("scm.remove_worktree", "Remove")).color(p.danger()),
                                            )
                                            .small(),
                                        )
                                        .on_hover_text(tr(
                                            "scm.remove_worktree_tip",
                                            "Move this linked checkout to a sibling recovery folder and remove it from Git.",
                                        ))
                                        .clicked()
                                    {
                                        operation = Some(Operation::RemoveWorktree {
                                            location: lock_target.clone(),
                                            expected: expected.clone(),
                                        });
                                    }
                                }
                            }
                        });
                    }
                });
            ui.add_space(6.0);
        }
    });
    operation
}

fn pill(ui: &mut Ui, text: &str, tint: egui::Color32, fg: egui::Color32) {
    egui::Frame::new()
        .fill(tint.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, tint.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).color(fg));
        });
}
