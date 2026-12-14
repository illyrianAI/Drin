//! Collapsible preview trees with a shared row walk, search/filtering, child pagination,
//! JSONPath copy, inline scalar editing, and viewport-only widget layout.

mod paint;
#[cfg(test)]
mod tests;

use super::PreviewOutcome;
use crate::{i18n::tr, theme};
use egui::{Id, RichText, ScrollArea, Ui};
use formats::{indexed_json, indexed_json::Node, Preview};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

/// Most children exposed per node before clicking "Show next 500".
const MAX_CHILDREN: usize = 500;
/// Most children opened by a single Expand all request.
const EXPAND_BUDGET: usize = 2000;
/// Maximum nodes scanned during a search filter pass.
const MAX_SEARCH_NODES: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Fold {
    ExpandAll,
    CollapseAll,
    Depth(usize),
}

#[derive(Clone, Copy, Default)]
pub(super) struct TreeSync {
    pub split_mode: bool,
    pub active_byte: Option<usize>,
    pub follow_caret: bool,
    pub scroll_ratio: Option<f32>,
    pub last_max_y: f32,
}

pub(super) struct TreeShowResult {
    pub outcome: PreviewOutcome,
    pub scroll_y: f32,
    pub max_y: f32,
    pub top_byte: Option<usize>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ScalarEdit {
    pub node_id: Id,
    pub range: Range<usize>,
    pub draft: String,
    pub error: Option<String>,
    pub focus_needed: bool,
}

#[derive(Clone, Default)]
struct State {
    root_closed: bool,
    open: HashSet<Id>,
    revision: Option<u64>,
    width: f32,
    scroll_id: Option<Id>,
    search: String,
    applied_search: Option<(u64, String)>,
    matched_ids: HashSet<Id>,
    ancestor_ids: HashSet<Id>,
    match_count: usize,
    child_limits: HashMap<Id, usize>,
    editing: Option<ScalarEdit>,
    initial_depth_applied: bool,
}

impl State {
    fn is_open(&self, id: Id, depth: usize) -> bool {
        if depth == 0 {
            !self.root_closed
        } else {
            self.open.contains(&id)
        }
    }

    fn set_open(&mut self, id: Id, depth: usize, open: bool) {
        if depth == 0 {
            self.root_closed = !open;
        } else if open {
            self.open.insert(id);
        } else {
            self.open.remove(&id);
        }
    }

    fn child_limit(&self, id: Id) -> usize {
        self.child_limits.get(&id).copied().unwrap_or(MAX_CHILDREN)
    }

    fn bump_child_limit(&mut self, id: Id) {
        let entry = self.child_limits.entry(id).or_insert(MAX_CHILDREN);
        *entry = entry.saturating_add(MAX_CHILDREN);
    }

    fn prepare(&mut self, revision: u64, fold: Option<Fold>) {
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            self.width = 0.0;
            self.editing = None;
        }
        if fold == Some(Fold::CollapseAll) {
            self.width = 0.0;
            self.root_closed = true;
            let freed =
                clear_and_shrink_set(&mut self.open).saturating_add(clear_and_shrink_map(&mut self.child_limits));
            memtrim::after_work(freed);
        } else if let Some(Fold::Depth(max_depth)) = fold {
            self.width = 0.0;
            self.root_closed = max_depth == 0;
            memtrim::after_work(clear_and_shrink_set(&mut self.open));
        }
    }

    fn ensure_matches(&mut self, root_id: Id, root: TreeNode<'_>, revision: u64) {
        let query = self.search.trim();
        if self.applied_search.as_ref().is_some_and(|(rev, text)| *rev == revision && text == query) {
            return;
        }
        self.applied_search = Some((revision, query.to_owned()));
        let needle = query.to_lowercase();
        self.width = 0.0;
        let freed =
            clear_and_shrink_set(&mut self.matched_ids).saturating_add(clear_and_shrink_set(&mut self.ancestor_ids));
        memtrim::after_work(freed);
        self.match_count = 0;
        if needle.is_empty() {
            return;
        }
        let mut scanned = 0usize;
        let mut path = String::from("$");
        scan_matches(
            root_id,
            Key::Root,
            root,
            &needle,
            &mut path,
            &mut scanned,
            &mut self.matched_ids,
            &mut self.ancestor_ids,
            &mut self.match_count,
        );
    }
}

#[derive(Clone, Copy)]
enum TreeNode<'a> {
    Value(&'a Value),
    Indexed(Node<'a>),
}

#[derive(Clone, Copy)]
enum Key<'a> {
    Root,
    Object(&'a str),
    IndexedObject(indexed_json::Key<'a>),
    Array(usize),
}

enum Row<'a> {
    Branch { key: Key<'a>, value: TreeNode<'a>, object: bool, len: usize, open: bool },
    Leaf { key: Key<'a>, value: TreeNode<'a> },
    Omitted { parent: Id, count: usize },
}

fn state_id(uid: u64) -> Id {
    Id::unique(("preview-tree-rows", uid))
}

fn clear_and_shrink_set(set: &mut HashSet<Id>) -> usize {
    let cap = set.capacity();
    set.clear();
    set.shrink_to_fit();
    cap.saturating_mul(std::mem::size_of::<Id>().saturating_add(8))
}

fn clear_and_shrink_map(map: &mut HashMap<Id, usize>) -> usize {
    let cap = map.capacity();
    map.clear();
    map.shrink_to_fit();
    cap.saturating_mul((std::mem::size_of::<Id>() + std::mem::size_of::<usize>()).saturating_add(8))
}

pub(super) fn forget(ctx: &egui::Context, uid: u64) {
    ctx.data_mut(|data| {
        if let Some(id) = data.remove_temp::<State>(state_id(uid)).and_then(|state| state.scroll_id) {
            data.remove::<egui::scroll_area::State>(id);
        }
    });
}

pub(super) fn release_cached_in(data: &mut egui::util::IdTypeMap, uid: u64) -> usize {
    let key = egui::util::id_type_map::RawKey::new::<State>(state_id(uid));
    let Some(state) = data.get_temp_raw_mut(key).and_then(|v| v.downcast_mut::<State>()) else {
        return 0;
    };
    let freed =
        clear_and_shrink_set(&mut state.matched_ids).saturating_add(clear_and_shrink_set(&mut state.ancestor_ids));
    state.applied_search = None;
    freed
}

fn root_node(preview: &Preview) -> Option<TreeNode<'_>> {
    match preview {
        Preview::Tree(value) => Some(TreeNode::Value(value)),
        Preview::IndexedJson(tree) => Some(TreeNode::Indexed(tree.root())),
        _ => None,
    }
}

pub(super) fn toolbar(
    ui: &mut Ui,
    preview: &Preview,
    uid: u64,
    revision: u64,
    auto_expand_depth: Option<usize>,
) -> Option<Fold> {
    let id = state_id(uid);
    let mut state = ui.data_mut(|data| data.remove_temp::<State>(id)).unwrap_or_default();
    let mut fold = None;
    if !state.initial_depth_applied {
        state.initial_depth_applied = true;
        if let Some(d) = auto_expand_depth {
            fold = Some(Fold::Depth(d));
        }
    }
    let p = theme::palette(ui);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .hint_text(tr("preview.tree.filter_hint", "Filter keys, values, or path…").as_ref())
                .desired_width(170.0),
        );
        if !state.search.is_empty() && ui.small_button("×").clicked() {
            state.search.clear();
        }
        if let Some(root) = root_node(preview) {
            state.ensure_matches(id, root, revision);
        }
        if !state.search.is_empty() {
            let matches_label =
                tr("preview.tree.matches", "{count} matches").replace("{count}", &state.match_count.to_string());
            ui.label(RichText::new(matches_label).small().monospace().color(p.dim));
        }
        if ui.small_button(tr("preview.tree.expand_1", "Expand 1").as_ref()).clicked() {
            fold = Some(Fold::Depth(1));
        }
        if ui.small_button(tr("preview.tree.expand_2", "Expand 2").as_ref()).clicked() {
            fold = Some(Fold::Depth(2));
        }
        if ui.small_button(tr("preview.tree.expand_all", "Expand all").as_ref()).clicked() {
            fold = Some(Fold::ExpandAll);
        }
        if ui.small_button(tr("preview.tree.collapse_all", "Collapse all").as_ref()).clicked() {
            fold = Some(Fold::CollapseAll);
        }
    });
    ui.data_mut(|data| data.insert_temp(id, state));
    fold
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut Ui,
    mut area: ScrollArea,
    preview: &Preview,
    uid: u64,
    revision: u64,
    fold: Option<Fold>,
    source_current: bool,
    sync: TreeSync,
) -> TreeShowResult {
    let Some(root) = root_node(preview) else {
        return TreeShowResult { outcome: PreviewOutcome::default(), scroll_y: 0.0, max_y: 0.0, top_byte: None };
    };
    let id = state_id(uid);
    let mut state = ui.data_mut(|data| data.remove_temp::<State>(id)).unwrap_or_default();
    state.prepare(revision, fold);
    if !source_current {
        // A stale render may keep the old revision while the source text has already changed.
        state.editing = None;
    }
    state.ensure_matches(id, root, revision);
    let filtering = !state.search.trim().is_empty();

    let mut active_id = None;
    if sync.split_mode && source_current {
        if let (Some(byte), Preview::IndexedJson(indexed)) = (sync.active_byte, preview) {
            let mut path = Vec::new();
            locate_indexed_node(id, indexed.root(), indexed.source(), byte, &|nid| state.child_limit(nid), &mut path);
            active_id = path.last().copied();
            if sync.follow_caret && fold != Some(Fold::CollapseAll) {
                for (depth, &anc_id) in path[..path.len().saturating_sub(1)].iter().enumerate() {
                    state.set_open(anc_id, depth, true);
                }
                if let Some(target_id) = active_id {
                    if let Some(row_idx) = find_row_index(&state, filtering, id, root, target_id) {
                        let row_height = ui
                            .spacing()
                            .interact_size
                            .y
                            .max(ui.text_style_height(&egui::TextStyle::Body))
                            .max(ui.text_style_height(&egui::TextStyle::Monospace))
                            .ceil();
                        let stride = row_height + ui.spacing().item_spacing.y;
                        let row_y = row_idx as f32 * stride;
                        let avail_h = ui.available_height();
                        let cur_y = state
                            .scroll_id
                            .and_then(|sid| egui::scroll_area::State::load(ui.ctx(), sid))
                            .map_or(0.0, |s| s.clamped_offset().y);
                        if row_y < cur_y + stride || row_y + stride > cur_y + avail_h - stride {
                            area = area.vertical_scroll_offset((row_y - avail_h * 0.35).max(0.0));
                        }
                    }
                }
            }
        }
    }
    if fold != Some(Fold::CollapseAll) {
        if let Some(ratio) = sync.scroll_ratio {
            if sync.last_max_y > 0.0 {
                area = area.vertical_scroll_offset(ratio.clamp(0.0, 1.0) * sync.last_max_y);
            }
        }
    }
    let area = if fold == Some(Fold::CollapseAll) { area.scroll_offset(egui::Vec2::ZERO) } else { area };
    let out = area.show_viewport(ui, |ui, viewport| {
        let mut editing = state.editing.take();
        let mut painter =
            paint::Rows::new(ui, state.width, viewport, source_current, sync.split_mode, active_id, &mut editing);
        let depth_limit = match fold {
            Some(Fold::Depth(d)) => Some(d),
            _ => None,
        };
        let mut walk = Walk {
            state: &mut state,
            visible: painter.visible(),
            rows: 0,
            remaining: (fold == Some(Fold::ExpandAll)).then_some(EXPAND_BUDGET),
            depth_limit,
            filtering,
            collapsed: false,
            path: String::from("$"),
            draw: |index, id, depth, row, path: &str| painter.draw(index, id, depth, row, path),
        };
        walk.node(id, Key::Root, root, 0, false);
        let rows = walk.rows;
        let collapsed = walk.collapsed;
        let (width, outcome, expand_more, top_byte) = painter.finish(rows);
        state.width = if collapsed { 0.0 } else { width };
        state.editing = editing;
        if let Some(parent_id) = expand_more {
            state.bump_child_limit(parent_id);
        }
        (outcome, top_byte)
    });
    state.scroll_id = Some(out.id);
    ui.data_mut(|data| data.insert_temp(id, state));
    let (outcome, top_byte) = out.inner;
    TreeShowResult {
        outcome,
        scroll_y: out.state.clamped_offset().y,
        max_y: (out.content_size.y - out.inner_rect.height()).max(0.0),
        top_byte,
    }
}

fn locate_indexed_node(
    id: Id,
    node: indexed_json::Node<'_>,
    source: &str,
    byte: usize,
    child_limit: &impl Fn(Id) -> usize,
    path: &mut Vec<Id>,
) {
    path.push(id);
    if node.container().is_none() {
        return;
    }
    let limit = child_limit(id);
    let mut chosen: Option<(Id, indexed_json::Node<'_>, Range<usize>, bool)> = None;
    let mut prev_end = if node.is_synthetic() { 0 } else { node.source_range().start };
    for (i, (key, child)) in node.keyed_children().take(limit).enumerate() {
        let child_range = child.source_range();
        let full_start = key.map_or(child_range.start, |k| k.source_range().start);
        let full_range = full_start..child_range.end;
        if byte < full_start {
            let gap = source.get(prev_end..byte).unwrap_or("");
            if gap.contains('\n') {
                chosen = Some((id.with(i), child, full_range, true));
            }
            break;
        }
        prev_end = child_range.end;
        chosen = Some((id.with(i), child, full_range, false));
        if byte <= child_range.end {
            break;
        }
    }
    if let Some((child_id, child_node, nr, on_leading_line)) = chosen {
        if byte >= nr.start && byte <= nr.end {
            locate_indexed_node(child_id, child_node, source, byte, child_limit, path);
        } else if on_leading_line {
            path.push(child_id);
        }
    }
}

fn find_row_index(state: &State, filtering: bool, root_id: Id, root: TreeNode<'_>, target: Id) -> Option<usize> {
    enum IterKind<'a> {
        Obj(&'a serde_json::Map<String, Value>),
        Arr(&'a Vec<Value>),
        Indexed(indexed_json::Node<'a>),
    }
    struct Counter<'s> {
        state: &'s State,
        filtering: bool,
        target: Id,
        rows: usize,
        found: Option<usize>,
    }
    impl Counter<'_> {
        fn visit(&mut self, id: Id, node: TreeNode<'_>, depth: usize, parent_matched: bool) {
            if self.found.is_some() {
                return;
            }
            let self_matched = parent_matched || !self.filtering || self.state.matched_ids.contains(&id);
            let is_ancestor = self.filtering && self.state.ancestor_ids.contains(&id);
            if self.filtering && !self_matched && !is_ancestor {
                return;
            }
            let index = self.rows;
            self.rows += 1;
            if id == self.target {
                self.found = Some(index);
                return;
            }
            let container = match node {
                TreeNode::Value(Value::Object(map)) => Some((map.len(), IterKind::Obj(map))),
                TreeNode::Value(Value::Array(items)) => Some((items.len(), IterKind::Arr(items))),
                TreeNode::Indexed(n) => n.container().map(|(_, len)| (len, IterKind::Indexed(n))),
                _ => None,
            };
            let Some((len, iter)) = container else { return };
            let open = (self.filtering && self.state.ancestor_ids.contains(&id)) || self.state.is_open(id, depth);
            if !open {
                return;
            }
            let limit = self.state.child_limit(id);
            match iter {
                IterKind::Obj(map) => {
                    for (i, (_, v)) in map.iter().take(limit).enumerate() {
                        self.visit(id.with(i), TreeNode::Value(v), depth + 1, self_matched);
                    }
                }
                IterKind::Arr(items) => {
                    for (i, v) in items.iter().take(limit).enumerate() {
                        self.visit(id.with(i), TreeNode::Value(v), depth + 1, self_matched);
                    }
                }
                IterKind::Indexed(n) => {
                    for (i, (_, v)) in n.keyed_children().take(limit).enumerate() {
                        self.visit(id.with(i), TreeNode::Indexed(v), depth + 1, self_matched);
                    }
                }
            }
            if !self.filtering && len > limit {
                self.rows += 1;
            }
        }
    }
    let mut counter = Counter { state, filtering, target, rows: 0, found: None };
    counter.visit(root_id, root, 0, false);
    counter.found
}

struct Walk<'s, F> {
    state: &'s mut State,
    visible: Range<usize>,
    rows: usize,
    remaining: Option<usize>,
    depth_limit: Option<usize>,
    filtering: bool,
    collapsed: bool,
    path: String,
    draw: F,
}

impl<'a, F: for<'b> FnMut(usize, Id, usize, Row<'a>, &'b str) -> bool> Walk<'_, F> {
    fn row(&mut self, id: Id, depth: usize, row: Row<'a>) -> bool {
        let index = self.rows;
        self.rows += 1;
        self.visible.contains(&index) && (self.draw)(index, id, depth, row, &self.path)
    }

    fn node(&mut self, id: Id, key: Key<'a>, value: TreeNode<'a>, depth: usize, parent_matched: bool) {
        let self_matched = parent_matched || !self.filtering || self.state.matched_ids.contains(&id);
        let is_ancestor = self.filtering && self.state.ancestor_ids.contains(&id);
        if self.filtering && !self_matched && !is_ancestor {
            return;
        }
        let saved_len = self.path.len();
        push_path_segment(&mut self.path, key);
        match value {
            TreeNode::Value(Value::Object(map)) => self.branch(
                id,
                key,
                depth,
                value,
                (true, map.len()),
                self_matched,
                map.iter().map(|(key, val)| (Some(Key::Object(key)), TreeNode::Value(val))),
            ),
            TreeNode::Value(Value::Array(items)) => self.branch(
                id,
                key,
                depth,
                value,
                (false, items.len()),
                self_matched,
                items.iter().map(|val| (None, TreeNode::Value(val))),
            ),
            TreeNode::Indexed(node) => {
                if let Some(container) = node.container() {
                    self.branch(
                        id,
                        key,
                        depth,
                        value,
                        container,
                        self_matched,
                        node.keyed_children().map(|(key, val)| (key.map(Key::IndexedObject), TreeNode::Indexed(val))),
                    );
                } else {
                    self.row(id, depth, Row::Leaf { key, value });
                }
            }
            _ => {
                self.row(id, depth, Row::Leaf { key, value });
            }
        }
        self.path.truncate(saved_len);
    }

    #[allow(clippy::too_many_arguments)]
    fn branch(
        &mut self,
        id: Id,
        key: Key<'a>,
        depth: usize,
        value: TreeNode<'a>,
        (object, len): (bool, usize),
        self_matched: bool,
        children: impl Iterator<Item = (Option<Key<'a>>, TreeNode<'a>)>,
    ) {
        if let Some(max_d) = self.depth_limit {
            if depth < max_d {
                self.state.set_open(id, depth, true);
            }
        } else if let Some(remaining) = &mut self.remaining {
            let cost = len.min(MAX_CHILDREN);
            if cost <= *remaining {
                *remaining -= cost;
                self.state.set_open(id, depth, true);
            }
        }
        let open = (self.filtering && self.state.ancestor_ids.contains(&id)) || self.state.is_open(id, depth);
        if self.row(id, depth, Row::Branch { key, value, object, len, open }) {
            self.state.set_open(id, depth, !open);
            if open {
                self.collapsed = true;
            }
        }
        if open {
            let limit = self.state.child_limit(id);
            for (i, (child_key, child)) in children.take(limit).enumerate() {
                let key = child_key.unwrap_or(Key::Array(i));
                self.node(id.with(i), key, child, depth + 1, self_matched);
            }
            if !self.filtering && len > limit {
                self.row(id.with("omitted"), depth + 1, Row::Omitted { parent: id, count: len - limit });
            }
        }
    }
}

fn push_path_segment(path: &mut String, key: Key<'_>) {
    match key {
        Key::Root => {}
        Key::Object(k) => append_obj_segment(path, k),
        Key::IndexedObject(k) => append_obj_segment(path, k.text()),
        Key::Array(i) => {
            use std::fmt::Write;
            let _ = write!(path, "[{i}]");
        }
    }
}

fn append_obj_segment(path: &mut String, key: &str) {
    if !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        path.push('.');
        path.push_str(key);
    } else {
        use std::fmt::Write;
        let _ = write!(path, "[{key:?}]");
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_matches(
    id: Id,
    key: Key<'_>,
    value: TreeNode<'_>,
    needle: &str,
    path: &mut String,
    scanned: &mut usize,
    matched: &mut HashSet<Id>,
    ancestors: &mut HashSet<Id>,
    match_count: &mut usize,
) -> bool {
    if *scanned >= MAX_SEARCH_NODES {
        return false;
    }
    *scanned += 1;

    let saved_len = path.len();
    push_path_segment(path, key);

    let key_hit = paint::key_text(key).is_some_and(|k| k.to_lowercase().contains(needle));
    let path_hit = path.to_lowercase().contains(needle);
    let val_hit = match value {
        TreeNode::Value(Value::String(s)) => s.to_lowercase().contains(needle),
        TreeNode::Value(Value::Number(n)) => n.to_string().contains(needle),
        TreeNode::Value(Value::Bool(b)) => (if *b { "true" } else { "false" }).contains(needle),
        TreeNode::Value(Value::Null) => "null".contains(needle),
        TreeNode::Indexed(node) => match node.scalar() {
            Some(indexed_json::Scalar::String(s)) => s.to_lowercase().contains(needle),
            Some(indexed_json::Scalar::Number(n)) => n.to_lowercase().contains(needle),
            Some(indexed_json::Scalar::Bool(b)) => b.contains(needle),
            Some(indexed_json::Scalar::Null) => "null".contains(needle),
            None => false,
        },
        _ => false,
    };

    let self_hit = key_hit || path_hit || val_hit;
    if self_hit {
        matched.insert(id);
        *match_count += 1;
    }

    let mut child_hit = false;
    match value {
        TreeNode::Value(Value::Object(map)) => {
            for (i, (k, v)) in map.iter().enumerate() {
                if scan_matches(
                    id.with(i),
                    Key::Object(k),
                    TreeNode::Value(v),
                    needle,
                    path,
                    scanned,
                    matched,
                    ancestors,
                    match_count,
                ) {
                    child_hit = true;
                }
            }
        }
        TreeNode::Value(Value::Array(items)) => {
            for (i, v) in items.iter().enumerate() {
                if scan_matches(
                    id.with(i),
                    Key::Array(i),
                    TreeNode::Value(v),
                    needle,
                    path,
                    scanned,
                    matched,
                    ancestors,
                    match_count,
                ) {
                    child_hit = true;
                }
            }
        }
        TreeNode::Indexed(node) if node.container().is_some() => {
            for (i, (child_key, child)) in node.keyed_children().enumerate() {
                let ck = child_key.map(Key::IndexedObject).unwrap_or(Key::Array(i));
                if scan_matches(
                    id.with(i),
                    ck,
                    TreeNode::Indexed(child),
                    needle,
                    path,
                    scanned,
                    matched,
                    ancestors,
                    match_count,
                ) {
                    child_hit = true;
                }
            }
        }
        _ => {}
    }

    if child_hit {
        ancestors.insert(id);
    }
    path.truncate(saved_len);
    self_hit || child_hit
}
