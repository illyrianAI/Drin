//! Compact Source Control rows. A partially staged file appears in both relevant groups.

use crate::{i18n::tr, theme};
use egui::{pos2, vec2, Align2, CornerRadius, FontId, Rect, RichText, Role, Sense, Stroke, Ui, WidgetInfo};
use git_companion::{Change, DiffKind, IndexAction, Operation, Status};

const ROW_HEIGHT: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Merge,
    Staged,
    Working,
}

impl Group {
    const ALL: [Self; 3] = [Self::Merge, Self::Staged, Self::Working];

    fn title(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Merge => tr("scm.merge_group", "Merge Changes"),
            Self::Staged => tr("scm.staged_group", "Staged Changes"),
            Self::Working => tr("scm.changes", "Changes"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Header(Group),
    Folder(Group, String),
    File(Group, usize, bool),
}

pub(super) enum Click {
    Git(Operation, Option<String>),
    OpenFile(Vec<u8>),
    EditConflict(Vec<u8>),
    Resolve { path: Vec<u8>, expected: String },
    Discard { path: Vec<u8>, label: String, untracked: bool },
}

enum HeaderAction {
    Toggle,
    ToggleTree,
    Bulk(Operation),
}

#[derive(Default)]
pub(super) struct List {
    groups: [Vec<usize>; 3],
    collapsed: [bool; 3],
    tree_mode: bool,
    rows: Vec<Row>,
}

impl List {
    pub(super) fn update(&mut self, status: &Status) {
        self.groups.iter_mut().for_each(Vec::clear);
        for (i, change) in status.changes.iter().enumerate() {
            if change.conflicted {
                self.groups[Group::Merge as usize].push(i);
            } else {
                if change.index != b'.' {
                    self.groups[Group::Staged as usize].push(i);
                }
                if change.worktree != b'.' {
                    self.groups[Group::Working as usize].push(i);
                }
            }
        }
        self.rebuild(status);
    }

    fn rebuild(&mut self, status: &Status) {
        self.rows.clear();
        for group in Group::ALL {
            let index = group as usize;
            let entries = &self.groups[index];
            if entries.is_empty() {
                continue;
            }
            self.rows.push(Row::Header(group));
            if !self.collapsed[index] {
                if self.tree_mode {
                    let mut grouped: std::collections::BTreeMap<String, Vec<usize>> = std::collections::BTreeMap::new();
                    for &i in entries {
                        let label = status.changes.get(i).map(Change::label).unwrap_or_default();
                        let dir = label.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned());
                        grouped.entry(dir).or_default().push(i);
                    }
                    for (dir, files) in grouped {
                        let indented = !dir.is_empty();
                        if indented {
                            self.rows.push(Row::Folder(group, dir));
                        }
                        self.rows.extend(files.into_iter().map(|i| Row::File(group, i, indented)));
                    }
                } else {
                    self.rows.extend(entries.iter().map(|&i| Row::File(group, i, false)));
                }
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, status: &Status, enabled: bool, height: f32) -> Option<Click> {
        let p = theme::palette(ui);
        if status.truncated {
            ui.label(
                RichText::new(tr("scm.truncated", "Only the first 4096 changes are shown.")).small().color(p.warn()),
            );
        }
        if self.rows.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(tr("scm.working_tree_clean", "Working tree clean.")).color(p.dim));
            });
            ui.add_space(12.0);
            return None;
        }
        let mut selected = None;
        let mut toggle = None;
        let mut toggle_tree = false;
        let first_group = self.rows.iter().find_map(|r| match r {
            Row::Header(g) => Some(*g),
            _ => None,
        });
        let tree_mode = self.tree_mode;
        egui::ScrollArea::vertical()
            .id_salt("source-control-changes")
            .auto_shrink([false, true])
            .max_height(height)
            .show_rows(ui, ROW_HEIGHT, self.rows.len(), |ui, range| {
                for (id, row) in (range.start..).zip(&self.rows[range]) {
                    ui.push_id(id, |ui| match row {
                        Row::Header(group) => {
                            let i = *group as usize;
                            let show_tree_toggle = first_group == Some(*group);
                            match header(
                                ui,
                                *group,
                                self.groups[i].len(),
                                !self.collapsed[i],
                                enabled,
                                show_tree_toggle,
                                tree_mode,
                            ) {
                                Some(HeaderAction::Toggle) => toggle = Some(i),
                                Some(HeaderAction::ToggleTree) => toggle_tree = true,
                                Some(HeaderAction::Bulk(op)) => selected = Some(Click::Git(op, None)),
                                None => {}
                            }
                        }
                        Row::Folder(_, dir) => {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
                            let painter = ui.painter_at(rect);
                            let c = pos2(rect.left() + 14.0, rect.center().y);
                            let r = Rect::from_center_size(c, vec2(10.0, 8.0));
                            painter.rect_stroke(r, 1.5, Stroke::new(1.1, p.dim), egui::StrokeKind::Inside);
                            let mut job = egui::text::LayoutJob::default();
                            job.wrap.max_width = (rect.width() - 28.0).max(0.0);
                            job.wrap.max_rows = 1;
                            job.append(dir, 0.0, egui::TextFormat::simple(FontId::proportional(11.5), p.dim));
                            let galley = painter.layout_job(job);
                            painter.galley(
                                pos2(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5),
                                galley,
                                p.dim,
                            );
                        }
                        Row::File(group, i, indented) => {
                            if let Some(result) =
                                status.changes.get(*i).and_then(|change| file(ui, *group, change, enabled, *indented))
                            {
                                selected = Some(result);
                            }
                        }
                    });
                }
            });
        if let Some(i) = toggle {
            self.collapsed[i] = !self.collapsed[i];
            self.rebuild(status);
        }
        if toggle_tree {
            self.tree_mode = !self.tree_mode;
            self.rebuild(status);
        }
        selected
    }
}

fn header(
    ui: &mut Ui,
    group: Group,
    count: usize,
    expanded: bool,
    enabled: bool,
    show_tree_toggle: bool,
    tree_mode: bool,
) -> Option<HeaderAction> {
    let p = theme::palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let title = group.title();
    let painter = ui.painter_at(rect);

    // Compact pill count badge on the right.
    let count_text = count.to_string();
    let count_galley = painter.layout_no_wrap(count_text, FontId::monospace(10.5), p.dim);
    let pill_w = (count_galley.size().x + 10.0).max(18.0);
    let pill_h = 16.0;
    let pill = Rect::from_center_size(pos2(rect.right() - pill_w * 0.5 - 4.0, rect.center().y), vec2(pill_w, pill_h));

    let bulk_op = match group {
        Group::Working => Some((Operation::StageAll, tr("scm.stage_all", "Stage All"), true)),
        Group::Staged => Some((Operation::UnstageAll, tr("scm.unstage_all", "Unstage All"), false)),
        Group::Merge => None,
    };
    let mut right_edge = pill.left() - 2.0;
    let bulk_rect = bulk_op.as_ref().map(|_| {
        let r =
            Rect::from_min_max(pos2((right_edge - 20.0).max(rect.left()), rect.top()), pos2(right_edge, rect.bottom()));
        right_edge = r.left() - 2.0;
        r
    });
    let tree_rect = show_tree_toggle.then(|| {
        let r =
            Rect::from_min_max(pos2((right_edge - 20.0).max(rect.left()), rect.top()), pos2(right_edge, rect.bottom()));
        right_edge = r.left() - 2.0;
        r
    });
    let toggle_rect = Rect::from_min_max(rect.min, pos2(right_edge.max(rect.left()), rect.bottom()));
    let response = ui.interact(toggle_rect, ui.scope_id().with("toggle"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, title.as_ref()));
    if ui.rect_contains_pointer(rect) {
        painter.rect_filled(rect, 3.0, p.row);
    }

    let c = pos2(rect.left() + 10.0, rect.center().y);
    let stroke = Stroke::new(1.3, p.dim);
    if expanded {
        painter.line(vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.5), c + vec2(3.0, -1.5)], stroke);
    } else {
        painter.line(vec![c + vec2(-1.5, -3.0), c + vec2(1.5, 0.0), c + vec2(-1.5, 3.0)], stroke);
    }
    let title_font = FontId::proportional(11.5);
    painter.text(rect.left_center() + vec2(20.0, 0.0), Align2::LEFT_CENTER, title, title_font, p.fg);

    if let Some(tr_rect) = tree_rect {
        let tr_resp = ui.interact(tr_rect, ui.scope_id().with("tree-toggle"), Sense::click());
        if tr_resp.hovered() || tree_mode {
            painter.rect_filled(
                tr_rect.shrink(2.0),
                3.0,
                if tree_mode { p.accent.gamma_multiply(0.18) } else { p.chrome() },
            );
        }
        let tc = tr_rect.center();
        let tcol = if tree_mode { p.accent_text } else { p.dim };
        let ts = Stroke::new(1.2, tcol);
        if tree_mode {
            // Tree icon
            painter.line_segment([tc + vec2(-3.5, -3.5), tc + vec2(-3.5, 3.5)], ts);
            painter.line_segment([tc + vec2(-3.5, -1.5), tc + vec2(3.5, -1.5)], ts);
            painter.line_segment([tc + vec2(-3.5, 2.5), tc + vec2(3.5, 2.5)], ts);
        } else {
            // List icon
            painter.line_segment([tc + vec2(-4.0, -3.0), tc + vec2(4.0, -3.0)], ts);
            painter.line_segment([tc + vec2(-4.0, 0.0), tc + vec2(4.0, 0.0)], ts);
            painter.line_segment([tc + vec2(-4.0, 3.0), tc + vec2(4.0, 3.0)], ts);
        }
        let tip = if tree_mode { "View as List" } else { "View as Tree" };
        if tr_resp.on_hover_text(tip).clicked() {
            return Some(HeaderAction::ToggleTree);
        }
    }

    if let (Some((op, tip, is_plus)), Some(btn_rect)) = (bulk_op, bulk_rect) {
        let btn_resp =
            ui.interact(btn_rect, ui.scope_id().with("bulk"), if enabled { Sense::click() } else { Sense::hover() });
        btn_resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tip.as_ref()));
        if btn_resp.hovered() && enabled {
            painter.rect_filled(btn_rect.shrink(2.0), 3.0, p.chrome());
        }
        let bc = btn_rect.center();
        let bstroke = Stroke::new(1.3, if enabled { p.fg } else { p.faint });
        painter.line_segment([bc - vec2(3.5, 0.0), bc + vec2(3.5, 0.0)], bstroke);
        if is_plus {
            painter.line_segment([bc - vec2(0.0, 3.5), bc + vec2(0.0, 3.5)], bstroke);
        }
        if btn_resp.on_hover_text(tip).clicked() {
            return Some(HeaderAction::Bulk(op));
        }
    }

    painter.rect_filled(pill, CornerRadius::same(8), p.row);
    painter.rect_stroke(pill, CornerRadius::same(8), Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    painter.galley(pill.center() - count_galley.size() * 0.5, count_galley, p.dim);

    response.clicked().then_some(HeaderAction::Toggle)
}

fn file(ui: &mut Ui, group: Group, change: &Change, enabled: bool, indented: bool) -> Option<Click> {
    let p = theme::palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let label = change.label();
    let action = !change.repository;
    let hovered = ui.rect_contains_pointer(rect);
    let show_hover_actions = action && hovered;

    // Right-aligned status badge (18 px). When hovered, inline buttons sit directly to its left.
    let can_discard = group == Group::Working && !change.conflicted;
    let status_left = (rect.right() - 18.0).max(rect.left());
    let index_btn_rect =
        Rect::from_min_max(pos2((status_left - 20.0).max(rect.left()), rect.top()), pos2(status_left, rect.bottom()));
    let discard_btn_rect = can_discard.then(|| {
        Rect::from_min_max(
            pos2((index_btn_rect.left() - 20.0).max(rect.left()), rect.top()),
            pos2(index_btn_rect.left(), rect.bottom()),
        )
    });
    let open_right = discard_btn_rect.map_or(index_btn_rect.left(), |r| r.left());
    let open_btn_rect =
        Rect::from_min_max(pos2((open_right - 20.0).max(rect.left()), rect.top()), pos2(open_right, rect.bottom()));
    let name_right = if show_hover_actions { open_btn_rect.left() - 2.0 } else { status_left - 2.0 }.max(rect.left());
    let name_rect = Rect::from_min_max(rect.min, pos2(name_right, rect.bottom()));

    let painter = ui.painter_at(rect);
    if hovered {
        painter.rect_filled(rect, 3.0, p.row);
    }

    let status = match group {
        Group::Merge => b'!',
        Group::Staged => change.index,
        Group::Working if change.untracked => b'U',
        Group::Working => change.worktree,
    };
    let color = match status {
        b'A' | b'U' => p.ok(),
        b'D' | b'!' => p.danger(),
        b'M' => p.warn(),
        _ => p.dim,
    };
    painter.text(
        pos2(rect.right() - 9.0, rect.center().y),
        Align2::CENTER_CENTER,
        char::from(status),
        FontId::monospace(11.0),
        color,
    );

    // Leading file icon.
    let indent = if indented { 14.0 } else { 0.0 };
    crate::panels::file_icons::paint_for_path(
        &painter,
        Rect::from_center_size(pos2(rect.left() + 10.0 + indent, rect.center().y), vec2(12.0, 12.0)),
        std::path::Path::new(&label),
        p,
    );

    let (parent, name) = label.rsplit_once('/').unwrap_or(("", &label));
    let text_left = name_rect.left() + 20.0 + indent;
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = (name_rect.right() - text_left).max(0.0);
    job.wrap.max_rows = 1;
    job.append(name, 0.0, egui::TextFormat::simple(FontId::proportional(12.5), p.fg));
    if !parent.is_empty() && !indented {
        job.append(parent, 6.0, egui::TextFormat::simple(FontId::proportional(11.0), p.dim));
    }
    let galley = ui.painter().layout_job(job);
    ui.painter_at(name_rect).galley(pos2(text_left, name_rect.center().y - galley.size().y * 0.5), galley, p.fg);

    let staged = group == Group::Staged;
    let diff_kind = if staged {
        DiffKind::Staged
    } else if change.untracked {
        DiffKind::Untracked
    } else {
        DiffKind::Unstaged
    };

    let response = ui.interact(
        name_rect,
        ui.scope_id().with("diff"),
        if action && enabled { Sense::click() } else { Sense::hover() },
    );
    let tooltip = if change.repository {
        tr("scm.nested", "Nested repository")
    } else if change.conflicted {
        tr("scm.edit_conflict", "Open conflicted file")
    } else {
        tr("scm.open_diff", "Open diff")
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled && action, tooltip.as_ref()));

    let mut menu_click: Option<Click> = None;
    if action {
        response.context_menu(|ui| {
            if change.conflicted {
                if ui.add_enabled(enabled, egui::Button::new(tr("scm.resolve_conflict", "Mark as resolved"))).clicked()
                {
                    menu_click = change
                        .conflict
                        .as_ref()
                        .map(|expected| Click::Resolve { path: change.path.clone(), expected: expected.clone() });
                    ui.close();
                }
            } else {
                let stage_label = if staged { tr("scm.unstage", "Unstage") } else { tr("scm.stage", "Stage") };
                if ui.add_enabled(enabled, egui::Button::new(stage_label)).clicked() {
                    let act = if staged { IndexAction::Unstage } else { IndexAction::Stage };
                    menu_click = Some(Click::Git(Operation::Index { path: change.path.clone(), action: act }, None));
                    ui.close();
                }
                if can_discard {
                    let discard_label = if change.untracked {
                        tr("scm.delete_untracked", "Delete Untracked File")
                    } else {
                        tr("scm.discard_changes", "Discard Changes")
                    };
                    if ui.add_enabled(enabled, egui::Button::new(discard_label)).clicked() {
                        menu_click = Some(Click::Discard {
                            path: change.path.clone(),
                            label: label.clone(),
                            untracked: change.untracked,
                        });
                        ui.close();
                    }
                }
            }
            if ui.button(tr("scm.open_file", "Open File")).clicked() {
                menu_click = Some(Click::OpenFile(change.path.clone()));
                ui.close();
            }
            if !change.conflicted
                && ui.add_enabled(enabled, egui::Button::new(tr("scm.open_diff", "Open Diff"))).clicked()
            {
                menu_click = Some(Click::Git(
                    Operation::Diff { path: change.path.clone(), kind: diff_kind },
                    Some(label.clone()),
                ));
                ui.close();
            }
            ui.separator();
            if ui.button(tr("scm.copy_path", "Copy Path")).clicked() {
                ui.ctx().copy_text(label.clone());
                ui.close();
            }
        });
    }

    let diff_clicked = response.on_hover_text(format!("{tooltip}\n{label}")).clicked();
    if let Some(click) = menu_click {
        return Some(click);
    }
    if !action {
        return None;
    }

    // Inline hover-only action buttons: Open File + Stage/Unstage (or Resolve).
    if show_hover_actions {
        // 1. Open File button.
        let open_title = tr("scm.open_file", "Open File");
        let open_resp = ui.interact(open_btn_rect, ui.scope_id().with("open"), Sense::click());
        open_resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, open_title.as_ref()));
        if open_resp.hovered() {
            painter.rect_filled(open_btn_rect.shrink(2.0), 3.0, p.chrome());
        }
        let oc = open_btn_rect.center();
        let ostroke = Stroke::new(1.15, p.fg);
        let doc = Rect::from_center_size(oc, vec2(8.0, 10.0));
        painter.rect_stroke(doc, 1.0, ostroke, egui::StrokeKind::Inside);
        painter.line_segment([pos2(doc.left() + 2.0, oc.y - 1.5), pos2(doc.right() - 2.0, oc.y - 1.5)], ostroke);
        painter.line_segment([pos2(doc.left() + 2.0, oc.y + 1.5), pos2(doc.right() - 3.0, oc.y + 1.5)], ostroke);
        if open_resp.on_hover_text(open_title).clicked() {
            return Some(Click::OpenFile(change.path.clone()));
        }

        // 2. Discard button (unstaged/untracked rows only).
        if let Some(discard_rect) = discard_btn_rect {
            let discard_title = if change.untracked {
                tr("scm.delete_untracked", "Delete Untracked File")
            } else {
                tr("scm.discard_changes", "Discard Changes")
            };
            let discard_resp = ui.interact(
                discard_rect,
                ui.scope_id().with("discard"),
                if enabled { Sense::click() } else { Sense::hover() },
            );
            discard_resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, discard_title.as_ref()));
            if discard_resp.hovered() && enabled {
                painter.rect_filled(discard_rect.shrink(2.0), 3.0, p.chrome());
            }
            let dc = discard_rect.center();
            let dstroke = Stroke::new(1.2, if enabled { p.danger() } else { p.faint });
            // Painted undo arrow: curved back arrow pointing left-up.
            painter.line(
                vec![
                    dc + vec2(-3.5, -1.5),
                    dc + vec2(1.5, -1.5),
                    dc + vec2(3.5, 0.5),
                    dc + vec2(3.5, 2.0),
                    dc + vec2(1.5, 3.5),
                    dc + vec2(-2.0, 3.5),
                ],
                dstroke,
            );
            painter.line(vec![dc + vec2(-1.0, -4.0), dc + vec2(-3.5, -1.5), dc + vec2(-1.0, 1.0)], dstroke);
            if discard_resp.on_hover_text(discard_title).clicked() {
                return Some(Click::Discard {
                    path: change.path.clone(),
                    label: label.clone(),
                    untracked: change.untracked,
                });
            }
        }

        // 3. Stage (+) / Unstage (-) / Resolve (✓) button.
        let title = if change.conflicted {
            tr("scm.resolve_conflict", "Mark as resolved")
        } else if staged {
            tr("scm.unstage", "Unstage")
        } else {
            tr("scm.stage", "Stage")
        };
        let idx_resp = ui.interact(
            index_btn_rect,
            ui.scope_id().with("index"),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        idx_resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, title.as_ref()));
        if idx_resp.hovered() && enabled {
            painter.rect_filled(index_btn_rect.shrink(2.0), 3.0, p.chrome());
        }
        let c = index_btn_rect.center();
        let stroke = Stroke::new(1.3, if enabled { p.fg } else { p.faint });
        if change.conflicted {
            painter.line(vec![c + vec2(-3.5, 0.0), c + vec2(-1.0, 2.5), c + vec2(3.5, -2.5)], stroke);
            if idx_resp.on_hover_text(title).clicked() {
                return change
                    .conflict
                    .as_ref()
                    .map(|expected| Click::Resolve { path: change.path.clone(), expected: expected.clone() });
            }
        } else {
            painter.line_segment([c - vec2(3.5, 0.0), c + vec2(3.5, 0.0)], stroke);
            if !staged {
                painter.line_segment([c - vec2(0.0, 3.5), c + vec2(0.0, 3.5)], stroke);
            }
            if idx_resp.on_hover_text(title).clicked() {
                let act = if staged { IndexAction::Unstage } else { IndexAction::Stage };
                return Some(Click::Git(Operation::Index { path: change.path.clone(), action: act }, None));
            }
        }
    }

    if diff_clicked {
        if change.conflicted {
            return Some(Click::EditConflict(change.path.clone()));
        }
        return Some(Click::Git(Operation::Diff { path: change.path.clone(), kind: diff_kind }, Some(label)));
    }
    None
}
