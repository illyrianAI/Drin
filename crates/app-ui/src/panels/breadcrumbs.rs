//! Compact breadcrumbs strip above the editor: clickable workspace-relative path segments
//! (each opening a sibling directory/file popup) plus the active Outline heading.

use crate::{
    actions::{Action, Actions},
    i18n::tr,
    panels::outline::OutlineRow,
    theme,
};
use egui::{pos2, vec2, Align, Button, FontId, Popup, RectAlign, RichText, Sense, Stroke, Ui};
use std::path::{Path, PathBuf};

/// Strip height in logical points.
pub const BAR_HEIGHT: f32 = 24.0;
const MAX_SIBLINGS: usize = 64;
const POPUP_MAX_HEIGHT: f32 = 280.0;
const POPUP_ROW_HEIGHT: f32 = 22.0;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Folder { label: String, dir: PathBuf },
    File { label: String, dir: Option<PathBuf> },
    Untitled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SiblingEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

/// Computes the display segments for `path` relative to `workspace_root`.
/// Falls back to `parent + filename` when outside the workspace, or `Untitled` when unsaved.
fn path_segments(path: Option<&Path>, workspace_root: Option<&Path>) -> Vec<Segment> {
    let Some(file) = path else {
        return vec![Segment::Untitled];
    };
    let file_name = file.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty());
    let parent = file.parent();

    if let Some(root) = workspace_root {
        if let Ok(rel) = file.strip_prefix(root) {
            let parts: Vec<String> = rel
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            if !parts.is_empty() {
                let mut out = Vec::with_capacity(parts.len());
                let mut acc = root.to_path_buf();
                let last = parts.len() - 1;
                for (i, part) in parts.into_iter().enumerate() {
                    if i == last {
                        out.push(Segment::File { label: part, dir: Some(acc.clone()) });
                    } else {
                        acc.push(&part);
                        out.push(Segment::Folder { label: part, dir: acc.clone() });
                    }
                }
                return out;
            }
        }
    }

    let mut out = Vec::with_capacity(2);
    if let Some(dir) = parent {
        if let Some(dir_name) = dir.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()) {
            out.push(Segment::Folder { label: dir_name, dir: dir.to_path_buf() });
        }
    }
    let label = file_name.unwrap_or_else(|| file.to_string_lossy().into_owned());
    out.push(Segment::File { label, dir: parent.map(Path::to_path_buf) });
    out
}

/// Lists up to `MAX_SIBLINGS` sorted entries in `dir` (folders first, skipping `.git`).
fn list_siblings(dir: &Path) -> Vec<SiblingEntry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<SiblingEntry> = read
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            let path = entry.path();
            let kind = entry.file_type().ok()?;
            let is_dir = kind.is_dir() || (kind.is_symlink() && path.is_dir());
            Some(SiblingEntry { name, path, is_dir })
        })
        .collect();
    entries
        .sort_by(|a, b| (!a.is_dir).cmp(&(!b.is_dir)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    entries.truncate(MAX_SIBLINGS);
    entries
}

/// Returns the index of the active outline heading for `caret_line`:
/// the last row with `row.line <= caret_line`, or the first row if `outline` is non-empty.
fn active_outline_index(outline: &[OutlineRow], caret_line: usize) -> Option<usize> {
    if outline.is_empty() {
        return None;
    }
    outline.iter().rposition(|row| row.line <= caret_line).or(Some(0))
}

/// Paints a crisp vector chevron (`>`) so no font glyph is required.
fn paint_chevron(ui: &mut Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
    let c = rect.center();
    let stroke = Stroke::new(1.2, color);
    let top = pos2(c.x - 2.0, c.y - 3.5);
    let tip = pos2(c.x + 2.0, c.y);
    let bot = pos2(c.x - 2.0, c.y + 3.5);
    ui.painter().line_segment([top, tip], stroke);
    ui.painter().line_segment([tip, bot], stroke);
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

fn show_siblings_popup(resp: &egui::Response, dir: &Path, active_file: Option<&Path>, actions: &mut Actions) {
    Popup::from_toggle_button_response(resp).align(RectAlign::BOTTOM_START).show(|ui| {
        let p = theme::palette(ui);
        ui.set_min_width(180.0);
        ui.set_max_width(320.0);
        let siblings = list_siblings(dir);
        if siblings.is_empty() {
            ui.label(RichText::new(tr("breadcrumbs.empty_folder", "Folder is empty.")).small().color(p.dim));
            return;
        }
        egui::ScrollArea::vertical().max_height(POPUP_MAX_HEIGHT).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for entry in siblings {
                let is_current = active_file.is_some_and(|cur| cur == entry.path.as_path());
                let display = if entry.is_dir { format!("{}/", entry.name) } else { entry.name.clone() };
                let color = if is_current {
                    p.accent_text
                } else if entry.is_dir {
                    p.dim
                } else {
                    p.fg
                };
                let label = RichText::new(display).size(12.5).color(color);
                if ui.selectable_label(is_current, label).clicked() {
                    if entry.is_dir {
                        actions.push(Action::RevealInExplorer(entry.path));
                    } else {
                        actions.push(Action::OpenPath(entry.path));
                    }
                    ui.close();
                }
            }
        });
    });
}

/// Renders the `24 px` breadcrumbs strip above the editor.
pub fn show(
    ui: &mut Ui,
    path: Option<&Path>,
    workspace_root: Option<&Path>,
    outline: &[OutlineRow],
    caret_line: usize,
    actions: &mut Actions,
) {
    let p = theme::palette(ui);
    let inner = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::symmetric(10, 0)).show(ui, |ui| {
        ui.set_min_height(BAR_HEIGHT);
        ui.set_max_height(BAR_HEIGHT);
        ui.set_width(ui.available_width());
        egui::ScrollArea::horizontal()
            .id_salt("drin-breadcrumbs-scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.with_layout(crate::i18n::horizontal(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding = vec2(4.0, 1.0);

                    let segments = path_segments(path, workspace_root);
                    for (idx, seg) in segments.iter().enumerate() {
                        if idx > 0 {
                            paint_chevron(ui, p.faint);
                        }
                        match seg {
                            Segment::Folder { label, dir } => {
                                let resp =
                                    ui.add(Button::new(RichText::new(label).size(12.0).color(p.dim)).frame(false));
                                show_siblings_popup(&resp, dir, path, actions);
                            }
                            Segment::File { label, dir } => {
                                let resp =
                                    ui.add(Button::new(RichText::new(label).size(12.0).color(p.fg)).frame(false));
                                if let Some(parent_dir) = dir {
                                    show_siblings_popup(&resp, parent_dir, path, actions);
                                }
                            }
                            Segment::Untitled => {
                                ui.label(RichText::new(tr("breadcrumbs.untitled", "Untitled")).size(12.0).color(p.dim));
                            }
                        }
                    }

                    if let Some(active_idx) = active_outline_index(outline, caret_line) {
                        if let Some(active_row) = outline.get(active_idx) {
                            paint_chevron(ui, p.faint);
                            let sym_label = truncate_label(&active_row.title, 48);
                            let resp = ui.add(
                                Button::new(RichText::new(sym_label).size(12.0).color(p.accent_text)).frame(false),
                            );
                            Popup::from_toggle_button_response(&resp).align(RectAlign::BOTTOM_START).show(|ui| {
                                ui.set_min_width(220.0);
                                ui.set_max_width(360.0);
                                egui::ScrollArea::vertical().max_height(POPUP_MAX_HEIGHT).show_rows(
                                    ui,
                                    POPUP_ROW_HEIGHT,
                                    outline.len(),
                                    |ui, range| {
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        for i in range {
                                            let Some(row) = outline.get(i) else { continue };
                                            let is_active = i == active_idx;
                                            let (rect, item_resp) = ui.allocate_exact_size(
                                                vec2(ui.available_width(), POPUP_ROW_HEIGHT),
                                                Sense::click(),
                                            );
                                            if is_active {
                                                ui.painter().rect_filled(rect, 3.0, p.row_active());
                                            } else if item_resp.hovered() {
                                                ui.painter().rect_filled(rect, 3.0, p.row);
                                            }
                                            let indent = f32::from(row.level.saturating_sub(1)) * 10.0;
                                            let line_galley = ui.painter().layout_no_wrap(
                                                row.line.to_string(),
                                                FontId::monospace(11.0),
                                                p.faint,
                                            );
                                            let line_w = line_galley.size().x;
                                            let text_left = (rect.left() + 8.0 + indent).min(rect.right());
                                            let text_right = (rect.right() - line_w - 12.0).max(text_left);
                                            let clip = egui::Rect::from_min_max(
                                                pos2(text_left, rect.top()),
                                                pos2(text_right, rect.bottom()),
                                            );
                                            ui.painter_at(clip).text(
                                                pos2(text_left, rect.center().y),
                                                egui::Align2::LEFT_CENTER,
                                                &row.title,
                                                FontId::proportional(12.0),
                                                if is_active { p.accent_text } else { p.fg },
                                            );
                                            ui.painter().galley(
                                                pos2(
                                                    rect.right() - 6.0 - line_w,
                                                    rect.center().y - line_galley.size().y * 0.5,
                                                ),
                                                line_galley,
                                                p.faint,
                                            );
                                            if item_resp.clicked() {
                                                actions.push(Action::GoToLine(row.line));
                                                ui.close();
                                            }
                                        }
                                    },
                                );
                            });
                        }
                    }
                });
            });
    });

    let rect = inner.response.rect;
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.line));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(line: usize, title: &str) -> OutlineRow {
        OutlineRow { extension_name: "md".into(), line, level: 1, title: title.into() }
    }

    #[test]
    fn path_segments_handles_workspace_outside_and_untitled() {
        assert_eq!(path_segments(None, None), vec![Segment::Untitled]);

        let ws = Path::new("/repo");
        let inside = Path::new("/repo/src/panels/breadcrumbs.rs");
        assert_eq!(
            path_segments(Some(inside), Some(ws)),
            vec![
                Segment::Folder { label: "src".into(), dir: PathBuf::from("/repo/src") },
                Segment::Folder { label: "panels".into(), dir: PathBuf::from("/repo/src/panels") },
                Segment::File { label: "breadcrumbs.rs".into(), dir: Some(PathBuf::from("/repo/src/panels")) },
            ]
        );

        let outside = Path::new("/tmp/notes/todo.txt");
        assert_eq!(
            path_segments(Some(outside), Some(ws)),
            vec![
                Segment::Folder { label: "notes".into(), dir: PathBuf::from("/tmp/notes") },
                Segment::File { label: "todo.txt".into(), dir: Some(PathBuf::from("/tmp/notes")) },
            ]
        );
    }

    #[test]
    fn active_outline_index_picks_last_heading_at_or_before_caret() {
        assert_eq!(active_outline_index(&[], 10), None);
        let rows = [row(5, "Intro"), row(20, "Details"), row(40, "Summary")];
        assert_eq!(active_outline_index(&rows, 1), Some(0));
        assert_eq!(active_outline_index(&rows, 5), Some(0));
        assert_eq!(active_outline_index(&rows, 25), Some(1));
        assert_eq!(active_outline_index(&rows, 100), Some(2));
    }

    #[test]
    fn list_siblings_sorts_folders_first_skips_git_and_caps_at_64() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::create_dir(dir.path().join("zeta")).unwrap();
        std::fs::create_dir(dir.path().join("Alpha")).unwrap();
        std::fs::write(dir.path().join("b.rs"), "").unwrap();
        std::fs::write(dir.path().join("a.rs"), "").unwrap();

        let entries = list_siblings(dir.path());
        let names: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, vec![("Alpha", true), ("zeta", true), ("a.rs", false), ("b.rs", false)]);

        for i in 0..80 {
            std::fs::write(dir.path().join(format!("extra_{i:02}.txt")), "").unwrap();
        }
        assert_eq!(list_siblings(dir.path()).len(), MAX_SIBLINGS);
    }

    #[test]
    fn breadcrumbs_strip_renders_cleanly_at_24px() {
        let ctx = egui::Context::default();
        let rows = [row(1, "Overview"), row(15, "API")];
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                show(ui, Some(Path::new("/ws/src/lib.rs")), Some(Path::new("/ws")), &rows, 18, &mut actions);
            },
        );
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }
}
