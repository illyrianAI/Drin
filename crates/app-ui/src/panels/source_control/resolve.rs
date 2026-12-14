//! Keep the confirmation bound to the conflict the user reviewed.

use crate::{i18n::tr, panels::modal, theme};
use egui::{Button, CornerRadius, Margin, RichText, Stroke, Ui};
use git_companion::{join_git_path, IndexAction, Operation, Status};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Pending {
    target: Option<(Vec<u8>, String)>,
    root: Option<PathBuf>,
    canonical_file: Option<PathBuf>,
    last_dirty_paths: Vec<PathBuf>,
    last_dirty: bool,
}

pub(super) fn working_path(status: &Status, path: &[u8]) -> PathBuf {
    join_git_path(&status.worktree_root, path)
}

impl Pending {
    pub(super) fn active(&self) -> bool {
        self.target.is_some()
    }

    pub(super) fn set(&mut self, path: Vec<u8>, expected: String) {
        self.target = Some((path, expected));
        self.root = None;
        self.canonical_file = None;
        self.last_dirty_paths.clear();
        self.last_dirty = false;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        status: &Status,
        dirty_paths: &[PathBuf],
        enabled: bool,
    ) -> Option<Operation> {
        let (path, expected) = self.target.as_ref()?;
        let Some(change) =
            status.changes.iter().find(|change| change.path == *path && change.conflict.as_deref() == Some(expected))
        else {
            *self = Self::default();
            return None;
        };
        let file = working_path(status, path);
        let dirty = if dirty_paths.is_empty() {
            self.last_dirty_paths.clear();
            self.last_dirty = false;
            false
        } else {
            if self.root.as_ref() != Some(&status.worktree_root) || self.last_dirty_paths.as_slice() != dirty_paths {
                self.root = Some(status.worktree_root.clone());
                self.canonical_file = file.canonicalize().ok();
                self.last_dirty = dirty_paths.iter().any(|dirty| {
                    *dirty == file
                        || self
                            .canonical_file
                            .as_ref()
                            .is_some_and(|path| dirty.canonicalize().is_ok_and(|p| p == *path))
                });
                self.last_dirty_paths.clear();
                self.last_dirty_paths.extend_from_slice(dirty_paths);
            }
            self.last_dirty
        };
        let p = theme::palette(ui);
        let (stage, cancel) = egui::Frame::new()
            .fill(p.warn().gamma_multiply(0.10))
            .stroke(Stroke::new(1.0, p.warn()))
            .corner_radius(CornerRadius::same(3))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(change.label()).monospace().strong().small().color(p.fg));
                ui.add_space(2.0);
                ui.label(
                    RichText::new(if dirty {
                        tr("scm.resolve_save", "Save the conflict resolution before staging it.")
                    } else {
                        tr("scm.resolve_saved", "Stage the saved file or its deletion as the resolution?")
                    })
                    .small()
                    .color(if dirty { p.warn() } else { p.dim }),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let stage_label = tr("scm.resolve_conflict", "Mark as resolved");
                    let stage = if enabled && !dirty {
                        modal::primary(ui, stage_label.as_ref())
                    } else {
                        ui.add_enabled(false, Button::new(stage_label.as_ref())).clicked()
                    };
                    let cancel = modal::plain(ui, tr("scm.delete_cancel", "Cancel").as_ref());
                    (stage, cancel)
                })
                .inner
            })
            .inner;
        if cancel {
            *self = Self::default();
        }
        if stage {
            let (path, expected) = self.target.take()?;
            *self = Self::default();
            return Some(Operation::Index { path, action: IndexAction::Resolve { expected } });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use git_companion::Change;

    fn button_center(shape: &Shape) -> Option<Pos2> {
        match shape {
            Shape::Text(text) if text.galley.text() == "Mark as resolved" => Some(text.pos + text.galley.size() * 0.5),
            Shape::Vec(shapes) => shapes.iter().find_map(button_center),
            _ => None,
        }
    }

    #[test]
    fn confirmation_waits_for_saved_text_and_sends_the_reviewed_conflict_identity() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let expected = "a".repeat(64);
        let status = Status {
            repository: serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap(),
            worktree_root: dir.path().to_owned(),
            merge: Some("b".repeat(64)),
            branch: "main".into(),
            head: None,
            ahead: 0,
            behind: 0,
            changes: vec![Change {
                path: b"notes.txt".to_vec(),
                index: b'U',
                worktree: b'U',
                conflicted: true,
                conflict: Some(expected.clone()),
                repository: false,
                untracked: false,
            }],
            truncated: false,
        };
        let mut pending = Pending::default();
        pending.set(b"notes.txt".to_vec(), expected.clone());
        let dirty = [dir.path().join("notes.txt")];
        let ctx = Context::default();
        let mut time = 0.0;
        let mut frame = |dirty_paths: &[PathBuf], pointer: Option<Pos2>| {
            time += 0.25;
            let events = pointer.map_or_else(Vec::new, |pos| {
                let press = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                vec![Event::PointerMoved(pos), press(true), press(false)]
            });
            let mut operation = None;
            let mut output = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 400.0))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        operation = pending.show(ui, &status, dirty_paths, true);
                    });
                },
            );
            output.textures_delta.clear();
            let button = output.shapes.iter().find_map(|shape| button_center(&shape.shape));
            (operation, button)
        };
        let (_, button) = frame(&dirty, None);
        assert!(frame(&dirty, button).0.is_none());
        let (_, button) = frame(&[], None);
        let (operation, _) = frame(&[], button);
        let Some(Operation::Index { path, action: IndexAction::Resolve { expected: approved } }) = operation else {
            panic!("expected staged resolution after saving");
        };
        assert_eq!(path, b"notes.txt");
        assert_eq!(approved, expected);
        assert!(!pending.active());
    }
}
