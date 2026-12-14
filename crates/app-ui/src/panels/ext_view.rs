//! Sandboxed Extension View renderer: Drin Pro flat chrome, `Palette` tokens only,
//! `show_rows` virtualization for large trees/lists, and zero idle retention when cleared.

#![cfg_attr(not(feature = "plugins"), allow(dead_code))]

use crate::{i18n::tr, preview::ParsedMarkdown, theme};
use egui::{pos2, vec2, Align, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, Ui};
use std::collections::{hash_map::DefaultHasher, HashSet};
use std::hash::{Hash, Hasher};

const ROW_HEIGHT: f32 = 22.0;
const INDENT_PX: f32 = 14.0;
const MAX_TREE_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtViewNode {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub action_id: Option<String>,
    pub children: Vec<ExtViewNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtViewItem {
    pub label: String,
    pub detail: Option<String>,
    pub badge: Option<String>,
    pub action_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtViewModel {
    Tree(Vec<ExtViewNode>),
    List(Vec<ExtViewItem>),
    KeyValue(Vec<(String, String)>),
    Markdown(String),
    Empty(String),
}

#[derive(Default)]
pub struct ExtViewState {
    pub expanded: HashSet<String>,
    pub filter: String,
    markdown_cache: Option<(u64, ParsedMarkdown)>,
}

impl ExtViewState {
    #[cfg(test)]
    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    pub fn toggle_expanded(&mut self, id: &str) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_owned());
        }
    }

    /// Drops expanded IDs, filter text, and cached Markdown state when hidden to preserve idle RSS.
    pub fn clear(&mut self) {
        self.expanded.clear();
        self.expanded.shrink_to_fit();
        self.filter.clear();
        self.filter.shrink_to_fit();
        if self.markdown_cache.take().is_some() {
            memtrim::after_work(128 * 1024);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FlatTreeRow<'a> {
    node: &'a ExtViewNode,
    depth: usize,
    has_children: bool,
    expanded: bool,
}

fn flatten_tree<'a>(nodes: &'a [ExtViewNode], expanded: &HashSet<String>, filter: &str) -> Vec<FlatTreeRow<'a>> {
    let needle = filter.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    flatten_nodes(nodes, expanded, &needle, 0, &mut out);
    out
}

fn flatten_nodes<'a>(
    nodes: &'a [ExtViewNode],
    expanded: &HashSet<String>,
    needle: &str,
    depth: usize,
    out: &mut Vec<FlatTreeRow<'a>>,
) -> bool {
    if depth >= MAX_TREE_DEPTH {
        return false;
    }
    let mut matched = false;
    for node in nodes {
        let has_children = !node.children.is_empty();
        if needle.is_empty() {
            let is_exp = has_children && expanded.contains(&node.id);
            out.push(FlatTreeRow { node, depth, has_children, expanded: is_exp });
            if is_exp {
                flatten_nodes(&node.children, expanded, needle, depth + 1, out);
            }
            matched = true;
        } else {
            let self_ok = matches_needle(&node.label, node.detail.as_deref(), needle);
            let mark = out.len();
            out.push(FlatTreeRow { node, depth, has_children, expanded: has_children });
            let child_ok = has_children && flatten_nodes(&node.children, expanded, needle, depth + 1, out);
            if self_ok || child_ok {
                matched = true;
            } else {
                out.truncate(mark);
            }
        }
    }
    matched
}

fn matches_needle(label: &str, detail: Option<&str>, needle: &str) -> bool {
    needle.is_empty()
        || label.to_ascii_lowercase().contains(needle)
        || detail.is_some_and(|d| d.to_ascii_lowercase().contains(needle))
}

fn paint_disclosure(ui: &Ui, rect: Rect, expanded: bool, color: egui::Color32) {
    let c = rect.center();
    let pts = if expanded {
        vec![pos2(c.x - 3.5, c.y - 2.0), pos2(c.x + 3.5, c.y - 2.0), pos2(c.x, c.y + 2.5)]
    } else {
        vec![pos2(c.x - 2.0, c.y - 3.5), pos2(c.x + 2.5, c.y), pos2(c.x - 2.0, c.y + 3.5)]
    };
    ui.painter().add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn show_filter_bar(ui: &mut Ui, filter: &mut String, p: &theme::Palette) {
    ui.horizontal(|ui| {
        let w = (ui.available_width() - if filter.is_empty() { 4.0 } else { 54.0 }).max(80.0);
        ui.add(TextEdit::singleline(filter).desired_width(w).hint_text(tr("ext_view.filter_hint", "Filter...")));
        if !filter.is_empty() && ui.button(RichText::new(tr("ext_view.clear", "Clear")).color(p.dim)).clicked() {
            filter.clear();
        }
    });
    ui.add_space(4.0);
}

/// Renders an extension view model and returns the `action_id` of any clicked actionable row.
pub fn show(ui: &mut Ui, state: &mut ExtViewState, model: &ExtViewModel) -> Option<String> {
    let p = theme::palette(ui);
    if !matches!(model, ExtViewModel::Markdown(_)) {
        state.markdown_cache = None;
    }
    match model {
        ExtViewModel::Empty(msg) => {
            ui.add_space(8.0);
            ui.label(RichText::new(msg).color(p.dim));
            None
        }
        ExtViewModel::Tree(nodes) => show_tree(ui, state, nodes, &p),
        ExtViewModel::List(items) => show_list(ui, state, items, &p),
        ExtViewModel::KeyValue(pairs) => {
            show_kv(ui, pairs, &p);
            None
        }
        ExtViewModel::Markdown(text) => {
            let mut h = DefaultHasher::new();
            (text.len(), text.as_str()).hash(&mut h);
            let key = h.finish();
            if state.markdown_cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
                state.markdown_cache = Some((key, ParsedMarkdown::parse((0, key), text)));
            }
            ScrollArea::vertical().id_salt("ext-view-md").auto_shrink(false).show(ui, |ui| {
                if let Some((_, parsed)) = &mut state.markdown_cache {
                    parsed.show_inline(ui, text);
                }
            });
            None
        }
    }
}

fn show_tree(ui: &mut Ui, state: &mut ExtViewState, nodes: &[ExtViewNode], p: &theme::Palette) -> Option<String> {
    if !nodes.is_empty() {
        show_filter_bar(ui, &mut state.filter, p);
    }
    let rows = flatten_tree(nodes, &state.expanded, &state.filter);
    let (mut invoked, mut toggle_id) = (None, None);
    ScrollArea::vertical().id_salt("ext-view-tree").auto_shrink(false).show_rows(
        ui,
        ROW_HEIGHT,
        rows.len(),
        |ui, range| {
            for row in &rows[range] {
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width().max(60.0), ROW_HEIGHT), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 3.0, p.row);
                }
                let tri = Rect::from_min_size(
                    pos2(rect.left() + row.depth as f32 * INDENT_PX + 4.0, rect.top() + 3.0),
                    vec2(14.0, 16.0),
                );
                if row.has_children {
                    paint_disclosure(ui, tri, row.expanded, p.dim);
                }
                let x = tri.right() + 4.0;
                let g = ui.painter().layout_no_wrap(
                    row.node.label.clone(),
                    egui::TextStyle::Body.resolve(ui.style()),
                    p.fg,
                );
                let end_x = x + g.size().x;
                ui.painter().galley(pos2(x, rect.center().y - g.size().y * 0.5), g, p.fg);
                if let Some(detail) = &row.node.detail {
                    let dg =
                        ui.painter().layout_no_wrap(detail.clone(), egui::TextStyle::Small.resolve(ui.style()), p.dim);
                    ui.painter().galley(pos2(end_x + 8.0, rect.center().y - dg.size().y * 0.5), dg, p.dim);
                }
                if resp.clicked() {
                    let on_tri =
                        row.has_children && resp.interact_pointer_pos().is_some_and(|pt| pt.x <= tri.right() + 4.0);
                    if on_tri || row.node.action_id.is_none() {
                        if row.has_children {
                            toggle_id = Some(row.node.id.clone());
                        }
                    } else {
                        invoked = row.node.action_id.clone();
                    }
                }
            }
        },
    );
    if let Some(id) = toggle_id {
        state.toggle_expanded(&id);
    }
    invoked
}

fn show_list(ui: &mut Ui, state: &mut ExtViewState, items: &[ExtViewItem], p: &theme::Palette) -> Option<String> {
    if !items.is_empty() {
        show_filter_bar(ui, &mut state.filter, p);
    }
    let needle = state.filter.trim().to_ascii_lowercase();
    let filtered: Vec<&ExtViewItem> =
        items.iter().filter(|it| matches_needle(&it.label, it.detail.as_deref(), &needle)).collect();
    let mut invoked = None;
    ScrollArea::vertical().id_salt("ext-view-list").auto_shrink(false).show_rows(
        ui,
        ROW_HEIGHT,
        filtered.len(),
        |ui, range| {
            for item in &filtered[range] {
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width().max(60.0), ROW_HEIGHT), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 3.0, p.row);
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 1.0))), |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(RichText::new(&item.label).color(p.fg));
                        if let Some(d) = &item.detail {
                            ui.label(RichText::new(d).small().color(p.dim));
                        }
                        if let Some(badge) = &item.badge {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                Frame::new()
                                    .fill(p.surface)
                                    .stroke(Stroke::new(1.0, p.line))
                                    .corner_radius(3)
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| ui.label(RichText::new(badge).small().color(p.accent_text)));
                            });
                        }
                    });
                });
                if resp.clicked() && item.action_id.is_some() {
                    invoked = item.action_id.clone();
                }
            }
        },
    );
    invoked
}

fn show_kv(ui: &mut Ui, pairs: &[(String, String)], p: &theme::Palette) {
    ScrollArea::vertical().id_salt("ext-view-kv").auto_shrink(false).show_rows(
        ui,
        ROW_HEIGHT,
        pairs.len(),
        |ui, range| {
            for idx in range {
                let Some((k, v)) = pairs.get(idx) else { continue };
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width().max(60.0), ROW_HEIGHT), Sense::hover());
                if idx % 2 == 1 {
                    ui.painter().rect_filled(rect, 2.0, p.surface);
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 1.0))), |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(RichText::new(k).color(p.dim));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(v).monospace().size(12.0).color(p.fg))
                        });
                    });
                });
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tree() -> Vec<ExtViewNode> {
        let leaf = |id: &str, lbl: &str, det: Option<&str>, act: &str| ExtViewNode {
            id: id.into(),
            label: lbl.into(),
            detail: det.map(Into::into),
            action_id: Some(act.into()),
            children: Vec::new(),
        };
        vec![ExtViewNode {
            id: "root".into(),
            label: "Root".into(),
            detail: Some("2 items".into()),
            action_id: None,
            children: vec![leaf("c1", "Alpha", None, "open:alpha"), leaf("c2", "Beta", Some("detail"), "open:beta")],
        }]
    }

    #[test]
    fn flattens_tree_respecting_expand_toggle_and_filter() {
        let (tree, mut st) = (sample_tree(), ExtViewState::default());
        assert_eq!(flatten_tree(&tree, &st.expanded, "").len(), 1);
        st.toggle_expanded("root");
        assert!(st.is_expanded("root") && flatten_tree(&tree, &st.expanded, "").len() == 3);
        st.toggle_expanded("root");
        assert!(!st.is_expanded("root") && flatten_tree(&tree, &st.expanded, "").len() == 1);
        let filtered = flatten_tree(&tree, &st.expanded, "beta");
        assert_eq!(filtered.len(), 2);
        assert_eq!((filtered[0].node.id.as_str(), filtered[1].node.id.as_str()), ("root", "c2"));
    }

    #[test]
    fn clear_releases_state_and_virtualizes_large_lists_and_trees() {
        let big_list: Vec<ExtViewItem> = (0..2_500)
            .map(|i| ExtViewItem {
                label: format!("Item {i}"),
                detail: Some("meta".into()),
                badge: Some("ok".into()),
                action_id: Some(format!("act:{i}")),
            })
            .collect();
        let (ctx, mut st) = (egui::Context::default(), ExtViewState::default());
        crate::theme::install_fonts(&ctx);
        st.toggle_expanded("root");
        st.filter = "Item".into();
        for model in [
            ExtViewModel::Tree(sample_tree()),
            ExtViewModel::List(big_list),
            ExtViewModel::KeyValue(vec![("Key".into(), "Val".into())]),
            ExtViewModel::Markdown("# Heading\n\nBody".into()),
            ExtViewModel::Empty("Nothing here".into()),
        ] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = show(ui, &mut st, &model);
            });
            out.textures_delta.clear();
        }
        st.clear();
        assert!(st.expanded.is_empty() && st.filter.is_empty() && st.markdown_cache.is_none());
    }
}
