//! Draw recent commits with lanes derived from Git's parent graph, inline expandable commit
//! files, ref pills, and commit toolbar actions.

use crate::{i18n::tr, panels::file_icons, theme};
use egui::{pos2, vec2, Align2, CornerRadius, CursorIcon, FontId, Rect, Sense, Stroke, Ui};
use git_companion::{Commit, CommitFile};
use std::collections::{HashMap, HashSet};

const ROW: f32 = 22.0;
const MAX_LANES: usize = 12;

#[derive(Debug, Default)]
struct Node {
    lane: usize,
    incoming: bool,
    through: Vec<usize>,
    parents: Vec<usize>,
}

pub(super) enum GraphAction {
    LoadFiles(String),
    OpenFileDiff { id: String, short_id: String, path: Vec<u8>, label: String },
    OpenFullPatch { id: String, summary: String },
    Refresh,
}

#[derive(Clone, Copy)]
enum GraphRow {
    Commit(usize),
    Loading(usize),
    Empty(usize),
    File(usize, usize),
}

pub(super) struct Graph {
    expanded: bool,
    split_ratio: f32,
    last_available: f32,
    nodes: Vec<Node>,
    width: usize,
    expanded_commits: HashSet<String>,
    commit_files: HashMap<String, Vec<CommitFile>>,
    filter_open: bool,
    filter: String,
    // Indices into the current history and file snapshots. None means that the
    // underlying snapshot or expansion state changed since the last paint.
    row_filter: Option<String>,
    rows: Vec<GraphRow>,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            expanded: true,
            split_ratio: 0.52,
            last_available: 300.0,
            nodes: Vec::new(),
            width: 1,
            expanded_commits: HashSet::new(),
            commit_files: HashMap::new(),
            filter_open: false,
            filter: String::new(),
            row_filter: None,
            rows: Vec::new(),
        }
    }
}

impl Graph {
    pub(super) fn expanded(&self) -> bool {
        self.expanded
    }

    pub(super) fn set_commit_files(&mut self, id: String, files: Vec<CommitFile>) {
        self.commit_files.insert(id, files);
        self.row_filter = None;
    }

    pub(super) fn clear_cached_files(&mut self) {
        self.expanded_commits.clear();
        self.commit_files.clear();
        self.row_filter = None;
        self.rows = Vec::new();
    }

    pub(super) fn changes_height(&mut self, available: f32, has_changes: bool) -> f32 {
        self.last_available = available.max(ROW * 4.0);
        if !has_changes {
            return 0.0;
        }
        let header = 40.0;
        if self.expanded {
            (available * self.split_ratio).max(ROW * 2.0).min((available - header).max(ROW))
        } else {
            (available - header).max(ROW)
        }
    }

    pub(super) fn update(&mut self, commits: &[Commit]) {
        self.nodes.clear();
        self.row_filter = None;
        self.width = 1;
        let mut lanes: Vec<Option<&str>> = Vec::new();
        for commit in commits {
            let known = lanes.iter().position(|item| *item == Some(commit.id.as_str()));
            let lane = known.unwrap_or_else(|| insert_lane(&mut lanes, &commit.id));
            let mut node = Node {
                lane,
                incoming: known.is_some(),
                through: lanes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| (index != lane && item.is_some()).then_some(index))
                    .collect(),
                parents: Vec::new(),
            };
            lanes[lane] = None;
            for (index, parent) in commit.parents.iter().enumerate() {
                let next = if let Some(next) = lanes.iter().position(|slot| *slot == Some(parent)) {
                    next
                } else if index == 0 {
                    lanes[lane] = Some(parent);
                    lane
                } else {
                    insert_lane(&mut lanes, parent)
                };
                node.parents.push(next);
            }
            self.width = self.width.max(lanes.len());
            self.nodes.push(node);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        commits: Option<&[Commit]>,
        head: Option<&str>,
        branch: Option<&str>,
        enabled: bool,
    ) -> Option<GraphAction> {
        let p = theme::palette(ui);

        // Draggable vertical splitter handle between Changes and Commit Graph.
        let (split_rect, split_resp) = ui.allocate_exact_size(
            vec2(ui.available_width(), 6.0),
            if self.expanded { Sense::drag() } else { Sense::hover() },
        );
        if self.expanded {
            if split_resp.hovered() || split_resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            if split_resp.dragged() {
                let delta = split_resp.drag_delta().y;
                if delta.abs() > 0.0 && self.last_available > 0.0 {
                    self.split_ratio = (self.split_ratio + delta / self.last_available).clamp(0.18, 0.82);
                }
            }
        }
        let line_color =
            if self.expanded && (split_resp.hovered() || split_resp.dragged()) { p.accent } else { p.line };
        let line_w = if self.expanded && (split_resp.hovered() || split_resp.dragged()) { 2.0 } else { 1.0 };
        ui.painter().line_segment(
            [pos2(split_rect.left(), split_rect.center().y), pos2(split_rect.right(), split_rect.center().y)],
            Stroke::new(line_w, line_color),
        );

        let mut action = None;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let title = tr("scm.graph", "Commit Graph");
        let painter = ui.painter_at(rect);

        // Right-aligned toolbar buttons: Refresh, Collapse All (when expanded), Filter toggle.
        let mut right = rect.right() - 2.0;
        let refresh_rect =
            Rect::from_min_max(pos2((right - 20.0).max(rect.left()), rect.top()), pos2(right, rect.bottom()));
        right = refresh_rect.left() - 2.0;
        let collapse_rect = (!self.expanded_commits.is_empty()).then(|| {
            let r = Rect::from_min_max(pos2((right - 20.0).max(rect.left()), rect.top()), pos2(right, rect.bottom()));
            right = r.left() - 2.0;
            r
        });
        let filter_rect =
            Rect::from_min_max(pos2((right - 20.0).max(rect.left()), rect.top()), pos2(right, rect.bottom()));
        right = filter_rect.left() - 2.0;

        let toggle_rect = Rect::from_min_max(rect.min, pos2(right.max(rect.left()), rect.bottom()));
        let response = ui.interact(toggle_rect, ui.scope_id().with("graph-toggle"), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title.as_ref()));
        if ui.rect_contains_pointer(rect) {
            painter.rect_filled(rect, 3.0, p.row);
        }
        let c = rect.left_center() + vec2(10.0, 0.0);
        let points = if self.expanded {
            vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.5), c + vec2(3.0, -1.5)]
        } else {
            vec![c + vec2(-1.5, -3.0), c + vec2(1.5, 0.0), c + vec2(-1.5, 3.0)]
        };
        painter.line(points, Stroke::new(1.3, p.dim));
        painter.text(c + vec2(10.0, 0.0), Align2::LEFT_CENTER, title, FontId::proportional(11.5), p.fg);
        if response.clicked() {
            self.expanded = !self.expanded;
        }

        // Filter toggle button
        let filter_resp = ui.interact(filter_rect, ui.scope_id().with("graph-filter-btn"), Sense::click());
        if filter_resp.hovered() || self.filter_open {
            painter.rect_filled(
                filter_rect.shrink(2.0),
                3.0,
                if self.filter_open { p.accent.gamma_multiply(0.18) } else { p.chrome() },
            );
        }
        let fc = filter_rect.center();
        let fcol = if self.filter_open { p.accent_text } else { p.dim };
        painter.circle_stroke(fc - vec2(1.2, 1.2), 3.4, Stroke::new(1.2, fcol));
        painter.line_segment([fc + vec2(1.3, 1.3), fc + vec2(4.0, 4.0)], Stroke::new(1.3, fcol));
        if filter_resp.on_hover_text("Filter commits").clicked() {
            self.filter_open = !self.filter_open;
            if !self.filter_open {
                self.filter.clear();
            } else {
                self.expanded = true;
            }
        }

        // Collapse All button
        if let Some(col_rect) = collapse_rect {
            let col_resp = ui.interact(col_rect, ui.scope_id().with("graph-collapse-btn"), Sense::click());
            if col_resp.hovered() {
                painter.rect_filled(col_rect.shrink(2.0), 3.0, p.chrome());
            }
            let cc = col_rect.center();
            let cs = Stroke::new(1.2, p.dim);
            painter.line(vec![cc + vec2(-3.0, -3.5), cc + vec2(0.0, -1.0), cc + vec2(3.0, -3.5)], cs);
            painter.line(vec![cc + vec2(-3.0, 3.5), cc + vec2(0.0, 1.0), cc + vec2(3.0, 3.5)], cs);
            if col_resp.on_hover_text("Collapse expanded commits").clicked() {
                self.expanded_commits.clear();
            }
        }

        // Refresh button
        let ref_resp = ui.interact(
            refresh_rect,
            ui.scope_id().with("graph-refresh-btn"),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        if ref_resp.hovered() && enabled {
            painter.rect_filled(refresh_rect.shrink(2.0), 3.0, p.chrome());
        }
        paint_refresh_icon(&painter, refresh_rect.center(), if enabled { p.dim } else { p.faint });
        if ref_resp.on_hover_text("Refresh commit graph").clicked() {
            action = Some(GraphAction::Refresh);
        }

        if !self.expanded {
            return action;
        }
        if self.filter_open {
            ui.add_space(2.0);
            ui.add_sized(
                [ui.available_width(), 22.0],
                egui::TextEdit::singleline(&mut self.filter).hint_text("Filter commits by message, author, or ref…"),
            );
            ui.add_space(2.0);
        }
        self.show_rows(ui, "scm-graph", commits, head, branch, enabled).or(action)
    }

    pub(super) fn show_full(
        &mut self,
        ui: &mut Ui,
        commits: Option<&[Commit]>,
        head: Option<&str>,
        branch: Option<&str>,
        enabled: bool,
    ) -> Option<GraphAction> {
        ui.add_space(2.0);
        ui.add_sized(
            [ui.available_width(), 22.0],
            egui::TextEdit::singleline(&mut self.filter).hint_text("Filter commits by message, author, or ref…"),
        );
        ui.add_space(2.0);
        self.show_rows(ui, "scm-graph-full", commits, head, branch, enabled)
    }

    fn update_rows(&mut self, commits: &[Commit]) {
        let filter = self.filter.trim();
        if self.row_filter.as_deref().is_some_and(|prev| prev.eq_ignore_ascii_case(filter)) {
            return;
        }
        let needle = filter.to_ascii_lowercase();
        let rows = &mut self.rows;
        rows.clear();
        rows.reserve(commits.len());
        for (i, commit) in commits.iter().enumerate() {
            if !needle.is_empty()
                && !commit.summary.to_ascii_lowercase().contains(&needle)
                && !commit.author.to_ascii_lowercase().contains(&needle)
                && !commit.id.to_ascii_lowercase().starts_with(&needle)
                && !commit.refs.iter().any(|r| r.to_ascii_lowercase().contains(&needle))
            {
                continue;
            }
            rows.push(GraphRow::Commit(i));
            if self.expanded_commits.contains(&commit.id) {
                match self.commit_files.get(&commit.id) {
                    Some(files) if files.is_empty() => rows.push(GraphRow::Empty(i)),
                    Some(files) => {
                        for fi in 0..files.len() {
                            rows.push(GraphRow::File(i, fi));
                        }
                    }
                    None => rows.push(GraphRow::Loading(i)),
                }
            }
        }

        self.row_filter = Some(needle);
    }

    fn show_rows(
        &mut self,
        ui: &mut Ui,
        salt: &str,
        commits: Option<&[Commit]>,
        head: Option<&str>,
        branch: Option<&str>,
        enabled: bool,
    ) -> Option<GraphAction> {
        let p = theme::palette(ui);
        let Some(commits) = commits else {
            ui.weak(tr("scm.loading", "Reading Git repository…"));
            return None;
        };
        if commits.is_empty() {
            ui.weak(tr("scm.no_commits", "No commits."));
            return None;
        }

        self.update_rows(commits);
        let rows = &self.rows;
        let mut action: Option<GraphAction> = None;
        let mut toggle_commit: Option<String> = None;
        let nodes = &self.nodes;
        let width = self.width;
        let expanded_commits = &self.expanded_commits;
        let commit_files = &self.commit_files;

        egui::ScrollArea::vertical().id_salt(salt).auto_shrink(false).show_rows(ui, ROW, rows.len(), |ui, range| {
            for (row_idx, &row) in (range.start..).zip(&rows[range]) {
                ui.push_id(row_idx, |ui| match row {
                    GraphRow::Commit(i) => {
                        let commit = &commits[i];
                        let is_head = Some(commit.id.as_str()) == head;
                        let is_expanded = expanded_commits.contains(&commit.id);
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                        let hovered = ui.rect_contains_pointer(rect);
                        let patch_btn_rect =
                            Rect::from_min_max(pos2((rect.right() - 22.0).max(rect.left()), rect.top()), rect.max);
                        let main_rect = if hovered && enabled {
                            Rect::from_min_max(rect.min, pos2(patch_btn_rect.left() - 2.0, rect.bottom()))
                        } else {
                            rect
                        };
                        let response = ui.interact(
                            main_rect,
                            ui.scope_id().with("commit-row"),
                            if enabled { Sense::click() } else { Sense::hover() },
                        );

                        let painter = ui.painter_at(rect);
                        if hovered || is_expanded {
                            let bg = if hovered { p.row } else { p.row.gamma_multiply(0.55) };
                            painter.rect_filled(rect, 3.0, bg);
                        }

                        let x = |lane| rect.left() + 8.0 + lane as f32 * 9.0;
                        let shown = ((rect.width() - 120.0).max(9.0) / 9.0).floor() as usize;
                        let lanes = width.min(MAX_LANES).min(shown);
                        if let Some(node) = nodes.get(i) {
                            let color = |lane: usize| lane_color(lane, p);
                            let step = ui.spacing().item_spacing.y / 2.0;
                            let bottom = rect.bottom() + step;
                            let lines = ui.painter_at(rect.expand2(vec2(0.0, step)));
                            for &lane in node.through.iter().filter(|&&lane| lane < lanes) {
                                lines.line_segment(
                                    [pos2(x(lane), rect.top() - step), pos2(x(lane), bottom)],
                                    Stroke::new(1.2, color(lane)),
                                );
                            }
                            if node.lane < lanes {
                                let point = pos2(x(node.lane), rect.center().y);
                                if node.incoming {
                                    lines.line_segment(
                                        [pos2(point.x, rect.top() - step), point],
                                        Stroke::new(1.2, color(node.lane)),
                                    );
                                }
                                for &lane in node.parents.iter().filter(|&&lane| lane < lanes) {
                                    let target_x = x(lane);
                                    let stroke = Stroke::new(1.2, color(lane));
                                    if lane == node.lane || is_expanded {
                                        let dest_x = if is_expanded { point.x } else { target_x };
                                        lines.line_segment([point, pos2(dest_x, bottom)], stroke);
                                    } else {
                                        let dx = target_x - point.x;
                                        let sign = dx.signum();
                                        let chamfer = dx.abs().min(4.0);
                                        let mid_y = (point.y + bottom) * 0.5;
                                        let y1 = (mid_y - chamfer * 0.5).max(point.y + 1.5);
                                        let y2 = (mid_y + chamfer * 0.5).min(bottom - 1.5);
                                        let pts = vec![
                                            point,
                                            pos2(point.x, y1),
                                            pos2(point.x + sign * chamfer, y2),
                                            pos2(target_x - sign * chamfer.min((dx.abs() - chamfer).max(0.0)), y2),
                                            pos2(target_x, bottom),
                                        ];
                                        lines.line(pts, stroke);
                                    }
                                }
                                lines.circle_filled(point, 2.8, color(node.lane));
                                if is_head {
                                    lines.circle_stroke(point, 4.5, Stroke::new(1.1, p.accent));
                                }
                            }
                        }

                        let mut left = x(lanes) + 4.0;
                        let right_limit = main_rect.right() - 4.0;

                        // Ref pills: render all git refs on this commit (local, remote, tags); fallback to branch on HEAD.
                        let fallback_head = if commit.refs.is_empty() && is_head {
                            Some(branch.filter(|b| !b.is_empty()).unwrap_or("HEAD"))
                        } else {
                            None
                        };
                        let ref_iter = commit.refs.iter().map(String::as_str).chain(fallback_head);
                        for ref_name in ref_iter {
                            let (display, fill, stroke_col, text_col) = style_ref_pill(ref_name, is_head, p);
                            let short_badge = match display.char_indices().nth(14) {
                                Some((cut, _)) => format!("{}…", &display[..cut]),
                                None => display.to_owned(),
                            };
                            let badge_galley = painter.layout_no_wrap(short_badge, FontId::monospace(10.0), text_col);
                            let bw = badge_galley.size().x + 8.0;
                            if left + bw + 36.0 < right_limit {
                                let badge_rect =
                                    Rect::from_center_size(pos2(left + bw * 0.5, rect.center().y), vec2(bw, 15.0));
                                painter.rect_filled(badge_rect, CornerRadius::same(3), fill);
                                painter.rect_stroke(
                                    badge_rect,
                                    CornerRadius::same(3),
                                    Stroke::new(1.0, stroke_col),
                                    egui::StrokeKind::Inside,
                                );
                                painter.galley(badge_rect.center() - badge_galley.size() * 0.5, badge_galley, text_col);
                                left = badge_rect.right() + 4.0;
                            }
                        }

                        let mut text = egui::text::LayoutJob::default();
                        text.wrap.max_width = (right_limit - left).max(0.0);
                        text.wrap.max_rows = 1;
                        text.append(
                            &commit.summary,
                            0.0,
                            egui::TextFormat::simple(
                                FontId::proportional(12.0),
                                if is_head { p.accent_text } else { p.fg },
                            ),
                        );
                        text.append(&commit.author, 7.0, egui::TextFormat::simple(FontId::proportional(11.0), p.dim));
                        let text = painter.layout_job(text);
                        painter.galley(pos2(left, rect.center().y - text.size().y * 0.5), text, p.fg);

                        if hovered && enabled {
                            let pbtn = ui.interact(patch_btn_rect, ui.scope_id().with("open-patch"), Sense::click());
                            if pbtn.hovered() {
                                painter.rect_filled(patch_btn_rect.shrink(2.0), 3.0, p.chrome());
                            }
                            paint_patch_icon(&painter, patch_btn_rect.center(), p.dim);
                            if pbtn.on_hover_text("Open Full Commit Patch").clicked() {
                                action = Some(GraphAction::OpenFullPatch {
                                    id: commit.id.clone(),
                                    summary: commit.summary.clone(),
                                });
                            }
                        }

                        response.context_menu(|ui| {
                            if ui.button("Open Full Commit Patch").clicked() {
                                action = Some(GraphAction::OpenFullPatch {
                                    id: commit.id.clone(),
                                    summary: commit.summary.clone(),
                                });
                                ui.close();
                            }
                            if ui.button("Copy Commit Hash").clicked() {
                                ui.ctx().copy_text(commit.id.clone());
                                ui.close();
                            }
                            if ui.button("Copy Commit Message").clicked() {
                                ui.ctx().copy_text(commit.summary.clone());
                                ui.close();
                            }
                        });

                        let tip = format!(
                            "{}\n{} · {}\n{}\nClick to {} edited files",
                            commit.summary,
                            commit.author,
                            commit.date,
                            commit.id,
                            if is_expanded { "collapse" } else { "expand" }
                        );
                        if response.on_hover_text(tip).clicked() {
                            toggle_commit = Some(commit.id.clone());
                        }
                    }
                    GraphRow::Loading(i) => {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                        let left = paint_passthrough_lanes(ui, rect, nodes.get(i), width, p);
                        ui.painter_at(rect).text(
                            pos2(left + 8.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            "Loading changed files…",
                            FontId::proportional(11.0),
                            p.dim,
                        );
                    }
                    GraphRow::Empty(i) => {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                        let left = paint_passthrough_lanes(ui, rect, nodes.get(i), width, p);
                        ui.painter_at(rect).text(
                            pos2(left + 8.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            "No changed files in this commit.",
                            FontId::proportional(11.0),
                            p.dim,
                        );
                    }
                    GraphRow::File(i, fi) => {
                        let commit = &commits[i];
                        let Some(file) = commit_files.get(&commit.id).and_then(|list| list.get(fi)) else {
                            return;
                        };
                        let (rect, resp) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW),
                            if enabled { Sense::click() } else { Sense::hover() },
                        );
                        let painter = ui.painter_at(rect);
                        if resp.hovered() {
                            painter.rect_filled(rect, 3.0, p.row);
                        }
                        let left = paint_passthrough_lanes(ui, rect, nodes.get(i), width, p) + 6.0;
                        let label = file.label();
                        let (parent, name) = label.rsplit_once('/').unwrap_or(("", &label));

                        file_icons::paint_for_path(
                            &painter,
                            Rect::from_center_size(pos2(left + 7.0, rect.center().y), vec2(12.0, 12.0)),
                            std::path::Path::new(&label),
                            p,
                        );

                        let status_color = match file.status {
                            b'A' => p.ok(),
                            b'D' => p.danger(),
                            b'M' => p.warn(),
                            b'R' | b'C' => p.info(),
                            _ => p.dim,
                        };
                        painter.text(
                            pos2(rect.right() - 9.0, rect.center().y),
                            Align2::CENTER_CENTER,
                            char::from(file.status),
                            FontId::monospace(10.5),
                            status_color,
                        );

                        let text_left = left + 18.0;
                        let mut job = egui::text::LayoutJob::default();
                        job.wrap.max_width = (rect.right() - 22.0 - text_left).max(0.0);
                        job.wrap.max_rows = 1;
                        job.append(name, 0.0, egui::TextFormat::simple(FontId::proportional(11.5), p.fg));
                        if !parent.is_empty() {
                            job.append(parent, 6.0, egui::TextFormat::simple(FontId::proportional(10.5), p.dim));
                        }
                        let galley = painter.layout_job(job);
                        painter.galley(pos2(text_left, rect.center().y - galley.size().y * 0.5), galley, p.fg);

                        if resp.on_hover_text(format!("{label}\nClick to open diff")).clicked() {
                            let short_id = commit.id.chars().take(7).collect();
                            action = Some(GraphAction::OpenFileDiff {
                                id: commit.id.clone(),
                                short_id,
                                path: file.path.clone(),
                                label,
                            });
                        }
                    }
                });
            }
        });

        if let Some(id) = toggle_commit {
            self.row_filter = None;
            if !self.expanded_commits.remove(&id) {
                self.expanded_commits.insert(id.clone());
                if !self.commit_files.contains_key(&id) {
                    action = Some(GraphAction::LoadFiles(id));
                }
            }
        }
        action
    }
}

fn lane_color(lane: usize, p: theme::Palette) -> egui::Color32 {
    match lane % 4 {
        0 => p.accent,
        1 => p.ok(),
        2 => p.warn(),
        _ => p.info(),
    }
}

fn paint_passthrough_lanes(ui: &Ui, rect: Rect, node: Option<&Node>, width: usize, p: theme::Palette) -> f32 {
    let x = |lane| rect.left() + 8.0 + lane as f32 * 9.0;
    let shown = ((rect.width() - 120.0).max(9.0) / 9.0).floor() as usize;
    let lanes = width.min(MAX_LANES).min(shown);
    if let Some(node) = node {
        let step = ui.spacing().item_spacing.y / 2.0;
        let lines = ui.painter_at(rect.expand2(vec2(0.0, step)));
        for &lane in node.through.iter().filter(|&&lane| lane < lanes) {
            lines.line_segment(
                [pos2(x(lane), rect.top() - step), pos2(x(lane), rect.bottom() + step)],
                Stroke::new(1.2, lane_color(lane, p)),
            );
        }
        if node.lane < lanes && !node.parents.is_empty() {
            lines.line_segment(
                [pos2(x(node.lane), rect.top() - step), pos2(x(node.lane), rect.bottom() + step)],
                Stroke::new(1.2, lane_color(node.lane, p)),
            );
        }
    }
    x(lanes) + 4.0
}

fn style_ref_pill(
    ref_name: &str,
    is_head: bool,
    p: theme::Palette,
) -> (&str, egui::Color32, egui::Color32, egui::Color32) {
    if let Some(tag) = ref_name.strip_prefix("tag: ") {
        (tag, p.warn().gamma_multiply(0.16), p.warn().gamma_multiply(0.6), p.warn())
    } else if ref_name.contains('/') {
        (ref_name, p.info().gamma_multiply(0.14), p.info().gamma_multiply(0.55), p.info())
    } else if is_head {
        (ref_name, p.accent.gamma_multiply(0.20), p.accent.gamma_multiply(0.7), p.accent_text)
    } else {
        (ref_name, p.ok().gamma_multiply(0.14), p.ok().gamma_multiply(0.55), p.ok())
    }
}

fn paint_refresh_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let r = 4.2;
    let pts: Vec<_> = (0..=10)
        .map(|i| {
            let a = -0.3 + (i as f32 / 10.0) * std::f32::consts::TAU * 0.78;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    painter.line(pts, Stroke::new(1.2, color));
    let tip = pos2(c.x + r * (-0.3f32).cos(), c.y + r * (-0.3f32).sin());
    painter.line(vec![tip + vec2(-2.2, -1.0), tip, tip + vec2(0.8, -2.2)], Stroke::new(1.2, color));
}

fn paint_patch_icon(painter: &egui::Painter, c: egui::Pos2, color: egui::Color32) {
    let box_r = Rect::from_center_size(c, vec2(9.0, 11.0));
    painter.rect_stroke(box_r, 1.5, Stroke::new(1.1, color), egui::StrokeKind::Inside);
    painter.line_segment([c + vec2(-2.2, -2.0), c + vec2(2.2, -2.0)], Stroke::new(1.1, color));
    painter.line_segment([c + vec2(0.0, -3.5), c + vec2(0.0, -0.5)], Stroke::new(1.1, color));
    painter.line_segment([c + vec2(-2.2, 2.2), c + vec2(2.2, 2.2)], Stroke::new(1.1, color));
}

fn insert_lane<'a>(lanes: &mut Vec<Option<&'a str>>, id: &'a str) -> usize {
    if let Some(index) = lanes.iter().position(Option::is_none) {
        lanes[index] = Some(id);
        index
    } else {
        lanes.push(Some(id));
        lanes.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_rows_follow_filter_expansion_history_and_file_changes() {
        let commit = Commit {
            id: "abcd".into(),
            parents: vec![],
            author: "AUTHOR".into(),
            summary: "one".into(),
            date: String::new(),
            refs: vec![],
        };
        let mut history = vec![commit];
        let mut graph = Graph::default();
        graph.update(&history);
        graph.filter = "author".into();
        graph.update_rows(&history);
        assert!(matches!(graph.rows.as_slice(), [GraphRow::Commit(0)]));
        graph.expanded_commits.insert("abcd".into());
        graph.set_commit_files("abcd".into(), vec![]);
        graph.update_rows(&history);
        assert!(matches!(graph.rows.as_slice(), [GraphRow::Commit(0), GraphRow::Empty(0)]));
        graph
            .set_commit_files("abcd".into(), vec![CommitFile { status: b'M', path: b"test".to_vec(), old_path: None }]);
        graph.update_rows(&history);
        assert!(matches!(graph.rows.as_slice(), [GraphRow::Commit(0), GraphRow::File(0, 0)]));
        graph.clear_cached_files();
        graph.update_rows(&history);
        assert_eq!(graph.rows.len(), 1);
        history[0].author = "Someone".into();
        graph.update(&history);
        graph.update_rows(&history);
        assert!(graph.rows.is_empty());
        graph.filter = "AB".into();
        graph.update_rows(&history);
        assert_eq!(graph.rows.len(), 1);
    }
}
