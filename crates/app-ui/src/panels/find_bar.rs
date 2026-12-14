//! Find / replace bar. Matches are cached per (tab, revision, query) and reused for highlighting.

mod counter;

use crate::{
    actions::{Action, Actions},
    tab::Tab,
};
use editor_core::{MatchCount, SearchQuery, Searcher};
use egui::{Key, Modifiers, TextEdit, Ui};
use std::ops::Range;

/// Counting stops here ("10000+") so it stays cheap on huge files.
const COUNT_CAP: usize = 10_000;
/// Most highlight rectangles kept for the visible range.
const HIGHLIGHT_LIMIT: usize = 3000;
/// Maximum entries remembered per Find/Replace input field.
const MAX_HISTORY: usize = 20;

/// Bounded, deduplicated MRU input history with `Up`/`Down` cycling and draft preservation.
#[derive(Debug, Clone, Default)]
pub(super) struct InputHistory {
    entries: Vec<String>,
    cursor: Option<usize>,
    draft: String,
}

impl InputHistory {
    /// Records a non-empty entry at the front (most recent), deduplicating and capping at [`MAX_HISTORY`].
    pub(super) fn record(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|e| e == value) {
            if let Some(slice) = self.entries.get_mut(..=pos) {
                slice.rotate_right(1);
            }
        } else {
            if self.entries.len() >= MAX_HISTORY {
                self.entries.truncate(MAX_HISTORY.saturating_sub(1));
            }
            self.entries.insert(0, value.to_owned());
        }
        self.cursor = None;
        self.draft.clear();
    }

    /// Resets the navigation cursor (e.g. when the user directly edits the input text).
    pub(super) fn reset_cursor(&mut self) {
        self.cursor = None;
        self.draft.clear();
    }

    /// Steps through history (`older = true` for `Up`, `older = false` for `Down`).
    /// Returns `true` if `current` was updated.
    pub(super) fn step(&mut self, current: &mut String, older: bool) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        if older {
            let next = match self.cursor {
                None => 0,
                Some(idx) if idx + 1 < self.entries.len() => idx + 1,
                Some(_) => return false,
            };
            let Some(entry) = self.entries.get(next) else { return false };
            if self.cursor.is_none() {
                self.draft.clone_from(current);
            }
            self.cursor = Some(next);
            current.clone_from(entry);
            true
        } else {
            match self.cursor {
                None => false,
                Some(0) => {
                    self.cursor = None;
                    current.clone_from(&self.draft);
                    self.draft.clear();
                    true
                }
                Some(idx) => {
                    let next = idx - 1;
                    let Some(entry) = self.entries.get(next) else {
                        self.cursor = None;
                        return false;
                    };
                    self.cursor = Some(next);
                    current.clone_from(entry);
                    true
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn entries(&self) -> &[String] {
        &self.entries
    }
}

fn consume_history_key(ui: &Ui, target: Key) -> bool {
    ui.input_mut(|i| {
        let mut consumed = false;
        i.events.retain(|e| match e {
            egui::Event::Key { key, pressed: true, modifiers, .. }
                if !consumed
                    && *key == target
                    && !modifiers.shift
                    && !modifiers.ctrl
                    && !modifiers.command
                    && !modifiers.mac_cmd =>
            {
                consumed = true;
                false
            }
            _ => true,
        });
        consumed
    })
}

/// Cycles `history` on `ArrowUp`/`ArrowDown` (or `Alt+ArrowUp`/`Alt+ArrowDown`) while the input `id` has focus,
/// placing the caret at the end of the restored text. Returns `true` when `buf` was updated.
pub(super) fn handle_history_keys(ui: &Ui, id: egui::Id, buf: &mut String, history: &mut InputHistory) -> bool {
    if !ui.memory(|m| m.has_focus(id)) {
        return false;
    }
    let older = if consume_history_key(ui, Key::ArrowUp) {
        Some(true)
    } else if consume_history_key(ui, Key::ArrowDown) {
        Some(false)
    } else {
        None
    };
    let Some(older) = older else { return false };
    // Cancel egui's directional focus pass so ArrowUp/ArrowDown stays inside the input even on the first frame
    // after gaining focus (before TextEdit's focus lock filter has taken effect).
    ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    let stepped = history.step(buf, older);
    if stepped {
        let mut edit_state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let end = egui::text::CCursor::new(buf.chars().count());
        edit_state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
        TextEdit::store_state(ui.ctx(), id, edit_state);
    }
    stepped
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Count {
    #[default]
    Idle,
    Counting,
    Known(MatchCount),
}

type CurrentKey = (u64, u64, u64, Range<usize>, Option<Range<usize>>);

#[derive(Default)]
pub struct FindState {
    pub visible: bool,
    pub show_replace: bool,
    /// When true, highlights and Replace All are restricted to `selection_scope`.
    pub in_selection: bool,
    pub selection_scope: Option<Range<usize>>,
    /// Document identity and revision the selection scope belongs to. A scope is never reused after an edit
    /// or when the active tab changes; this prevents stale byte offsets from escaping the requested selection.
    selection_scope_key: Option<(u64, u64)>,
    pub query: SearchQuery,
    pub replacement: String,
    /// When true, replacements adapt to the casing of each matched span (`AB`).
    pub preserve_case: bool,
    pub error: Option<String>,
    /// Matches inside the visible byte range only (the editor draws these).
    pub matches: Vec<Range<usize>>,
    pub count: Count,
    /// 1-based index of the match the selection is on ("3 of 12"); only tracked for files below the large-file size.
    pub current: Option<usize>,
    current_key: Option<CurrentKey>,
    focus_find: bool,
    searcher: Option<Searcher>,
    compiled_for: Option<SearchQuery>,
    query_version: u64,
    highlight_key: Option<(u64, u64, u64, Range<usize>)>,
    counter: counter::Counter,
    find_history: InputHistory,
    replace_history: InputHistory,
}

impl FindState {
    pub fn open(&mut self, with_replace: bool, selection: Option<&str>) {
        self.visible = true;
        self.show_replace = with_replace;
        self.focus_find = true;
        if let Some(sel) = selection.filter(|s| !s.is_empty() && !s.contains('\n')) {
            self.query.pattern = sel.to_owned();
            self.find_history.reset_cursor();
        }
    }

    /// The compiled query, rebuilt only when the query text/options changed. `None` for an empty or invalid query
    /// (see `error`).
    pub fn searcher(&mut self) -> Option<&Searcher> {
        if self.compiled_for.as_ref() != Some(&self.query) {
            self.counter.invalidate(None);
            self.compiled_for = Some(self.query.clone());
            self.query_version += 1;
            self.error = None;
            self.searcher = if self.query.is_empty() {
                None
            } else {
                self.query
                    .searcher()
                    .map(|s| s.with_preserve_case(self.preserve_case))
                    .map_err(|e| self.error = Some(e.to_string()))
                    .ok()
            };
        } else if let Some(s) = self.searcher.as_mut() {
            s.set_preserve_case(self.preserve_case);
        }
        self.searcher.as_ref()
    }

    pub(crate) fn suspend(&mut self) {
        self.counter.invalidate(None);
        self.matches.clear();
        self.highlight_key = None;
        self.count = Count::Idle;
    }

    /// Updates visible-range highlights and the match count when the text, query or viewport changed.
    pub fn refresh(&mut self, tab: &Tab, ctx: &egui::Context) {
        if !self.visible {
            self.suspend();
            return;
        }
        self.searcher();
        // Take the compiled query out while borrowing the rest of `self`; it is put back below, never cloned.
        let Some(searcher) = self.searcher.take() else {
            self.suspend();
            return;
        };
        let (scope, sel_scope) = if self.in_selection {
            let stale_scope = self.selection_scope_key.is_some_and(|key| key != (tab.uid, tab.revision));
            if stale_scope {
                self.selection_scope = None;
                self.selection_scope_key = None;
            }
            if !stale_scope && self.selection_scope.is_none() && !tab.caret.is_empty() {
                self.selection_scope = Some(tab.caret.clone());
                self.selection_scope_key = Some((tab.uid, tab.revision));
            }
            let s = self.selection_scope.clone().unwrap_or(0..0);
            let start = tab.visible.start.max(s.start);
            let end = tab.visible.end.min(s.end).max(start);
            (start..end, Some(s))
        } else {
            self.selection_scope = None;
            self.selection_scope_key = None;
            (tab.visible.clone(), None)
        };
        let count_key = (tab.uid, tab.revision, self.query_version, sel_scope.clone());
        self.counter.invalidate(Some(&count_key));
        let highlight_key = (tab.uid, tab.revision, self.query_version, scope.clone());
        if self.highlight_key.as_ref() != Some(&highlight_key) {
            let mut matches = searcher.find_in_range(tab.doc.buffer(), scope, HIGHLIGHT_LIMIT);
            if let Some(s) = &sel_scope {
                matches.retain(|m| m.end <= s.end);
            }
            self.matches = matches;
            self.highlight_key = Some(highlight_key);
        }
        self.update_current(&searcher, tab, sel_scope.as_ref());
        self.count = self.counter.refresh(count_key, tab, &searcher, ctx);
        self.searcher = Some(searcher);
    }

    /// Returns the currently bound selection scope, or `None` when selection mode is not safely bound to this tab
    /// revision. Callers must treat `None` as an empty operation, never as permission to search the whole document.
    pub fn selection_scope_for(&self, tab: &Tab) -> Option<Range<usize>> {
        if self.in_selection && self.selection_scope_key == Some((tab.uid, tab.revision)) {
            self.selection_scope.clone()
        } else {
            None
        }
    }

    fn update_current(&mut self, searcher: &Searcher, tab: &Tab, sel_scope: Option<&Range<usize>>) {
        if tab.is_large() {
            self.current = None;
            return;
        }
        let key = (tab.uid, tab.revision, self.query_version, tab.caret.clone(), sel_scope.cloned());
        if self.current_key.as_ref() == Some(&key) {
            return;
        }
        let buffer = tab.doc.buffer();
        let start = sel_scope.map_or(0, |s| s.start);
        let in_bounds = sel_scope.is_none_or(|s| tab.caret.start >= s.start && tab.caret.end <= s.end);
        let on_match = in_bounds && searcher.find_in_range(buffer, tab.caret.clone(), 2).first() == Some(&tab.caret);
        self.current = on_match.then(|| {
            searcher
                .count_in_range(buffer, start..tab.caret.start, COUNT_CAP, &std::sync::atomic::AtomicBool::new(false))
                .count
                + 1
        });
        self.current_key = Some(key);
    }

    pub fn count_label(&self) -> String {
        use crate::i18n::{self, tr};
        match self.count {
            Count::Idle => String::new(),
            Count::Counting => tr("find.counting", "counting…").into_owned(),
            Count::Known(MatchCount { count, capped: true }) => {
                format!("{count}+ {}", tr("find.matches_many", "matches"))
            }
            Count::Known(MatchCount { count, .. }) => match self.current {
                Some(n) if n <= count => {
                    if i18n::is_english() {
                        format!("{n} of {count}")
                    } else {
                        format!("{n} {} {count}", tr("find.of", "of"))
                    }
                }
                _ if count == 1 => tr("find.match_one", "1 match").into_owned(),
                _ => format!("{count} {}", tr("find.matches_many", "matches")),
            },
        }
    }
}

/// The find / replace box as a floating panel in the top-right corner of `area` (the editor's rectangle).
#[cfg(test)]
pub fn show_floating(ctx: &egui::Context, area: egui::Rect, state: &mut FindState, actions: &mut Actions) {
    show_floating_with_escape(ctx, area, state, true, actions);
}

/// Floating find / replace panel with explicit control over whether `Esc` dismisses it
/// (pass `allow_escape: false` while a higher-priority modal or overlay is open).
pub fn show_floating_with_escape(
    ctx: &egui::Context,
    area: egui::Rect,
    state: &mut FindState,
    allow_escape: bool,
    actions: &mut Actions,
) {
    const WIDTH: f32 = 520.0;
    let scale = egui::TextStyle::Monospace.resolve(&ctx.style_of(ctx.theme())).size / crate::theme::DEFAULT_FONT;
    let width = (WIDTH * scale).min((area.width() - 24.0).max(120.0)).min((area.width() - 16.0).max(1.0));
    let x = if crate::i18n::is_rtl() {
        (area.left() + 16.0).min((area.right() - width - 8.0).max(area.left()))
    } else {
        (area.right() - width - 16.0).max(area.left() + 8.0)
    };
    let pos = egui::pos2(x, area.top() + 8.0);
    egui::Area::new(egui::Id::unique("find-box")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        let p = crate::theme::palette_for(ctx.theme() == egui::Theme::Dark);
        egui::Frame::popup(ui.style())
            .fill(p.raised())
            .stroke(egui::Stroke::new(1.0, p.line_strong()))
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(width);
                show_with_escape(ui, state, allow_escape, actions);
            });
    });
}

pub fn show_with_escape(ui: &mut Ui, state: &mut FindState, allow_escape: bool, actions: &mut Actions) {
    use crate::{commands::Command, i18n::tr};
    let p = crate::theme::palette(ui);
    let find_id = ui.make_persistent_id("find_bar_query");
    let replace_id = ui.make_persistent_id("find_bar_replace");
    ui.vertical(|ui| {
        let border_color = if state.error.is_some() { p.danger() } else { p.line_strong() };
        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, border_color))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(6, 2))
            .show(ui, |ui| {
                handle_history_keys(ui, find_id, &mut state.query.pattern, &mut state.find_history);
                let resp = ui.add(
                    TextEdit::singleline(&mut state.query.pattern)
                        .id(find_id)
                        .frame(egui::Frame::NONE)
                        .font(egui::TextStyle::Monospace)
                        .hint_text(tr("find.find", "Find"))
                        .desired_width(f32::INFINITY),
                );
                if resp.changed() {
                    state.find_history.reset_cursor();
                }
                if std::mem::take(&mut state.focus_find) {
                    resp.request_focus();
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    state.find_history.record(&state.query.pattern);
                    actions.push(Action::FindStep { forward: !ui.input(|i| i.modifiers.shift) });
                    resp.request_focus();
                }
            });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.spacing_mut().button_padding.x = 5.0;
            option_toggle(ui, &mut state.query.use_regex, ".*", &tr("find.regex", "Regular expression"));
            option_toggle(ui, &mut state.query.case_sensitive, "Aa", &tr("find.case", "Match case"));
            option_toggle(ui, &mut state.query.whole_word, "ab", &tr("find.whole_word", "Whole word"));
            option_toggle(ui, &mut state.in_selection, "Sel", &tr("find.in_selection", "Find / Replace in selection"));
            if state.error.is_some() {
                ui.label(egui::RichText::new(tr("find.invalid_regex", "Invalid regex")).small().color(p.danger()));
            } else {
                let count = state.count_label();
                if !count.is_empty() {
                    ui.label(egui::RichText::new(count).small().monospace().color(p.dim));
                }
            }
            let prev_tip = crate::keybindings::replace_shortcut_hint(
                ui.ctx(),
                &tr("find.prev_tip", "Previous (Shift+F3)"),
                "Shift+F3",
                Command::FindPrev,
            );
            if ui.small_button(tr("find.prev", "Prev")).on_hover_text(prev_tip).clicked() {
                state.find_history.record(&state.query.pattern);
                actions.push(Action::FindStep { forward: false });
            }
            let next_tip = crate::keybindings::replace_shortcut_hint(
                ui.ctx(),
                &tr("find.next_tip", "Next (F3)"),
                "F3",
                Command::FindNext,
            );
            if ui.small_button(tr("find.next", "Next")).on_hover_text(next_tip).clicked() {
                state.find_history.record(&state.query.pattern);
                actions.push(Action::FindStep { forward: true });
            }
            let toggle_label = if state.show_replace {
                tr("find.hide_replace", "Hide replace")
            } else {
                tr("find.show_replace", "Replace…")
            };
            if ui
                .selectable_label(state.show_replace, toggle_label)
                .on_hover_text(tr("find.toggle_replace_tip", "Show or hide replace controls"))
                .clicked()
            {
                state.show_replace = !state.show_replace;
            }
            let esc = allow_escape && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            if ui.small_button(tr("find.close", "Close")).on_hover_text(tr("find.close_tip", "Close (Esc)")).clicked()
                || esc
            {
                state.visible = false;
                state.suspend();
                actions.push(Action::FocusEditor);
            }
        });
        if let Some(err) = &state.error {
            ui.label(egui::RichText::new(err).small().color(p.danger()));
        }
        if state.show_replace {
            egui::Frame::new()
                .fill(p.bg)
                .stroke(egui::Stroke::new(1.0, p.line_strong()))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    handle_history_keys(ui, replace_id, &mut state.replacement, &mut state.replace_history);
                    let resp = ui.add(
                        TextEdit::singleline(&mut state.replacement)
                            .id(replace_id)
                            .frame(egui::Frame::NONE)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(tr("find.replace_with", "Replace with"))
                            .desired_width(f32::INFINITY),
                    );
                    if resp.changed() {
                        state.replace_history.reset_cursor();
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        state.find_history.record(&state.query.pattern);
                        state.replace_history.record(&state.replacement);
                        actions.push(if ui.input(|i| i.modifiers.command) {
                            Action::ReplaceAll
                        } else {
                            Action::ReplaceCurrent
                        });
                        resp.request_focus();
                    }
                });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.spacing_mut().button_padding.x = 5.0;
                option_toggle(ui, &mut state.preserve_case, "AB", "Preserve Case");
                if ui
                    .button(tr("find.replace", "Replace"))
                    .on_hover_text(tr("find.replace_one_tip", "Replace current match"))
                    .clicked()
                {
                    state.find_history.record(&state.query.pattern);
                    state.replace_history.record(&state.replacement);
                    actions.push(Action::ReplaceCurrent);
                }
                if ui.button(tr("find.replace_all", "Replace all")).clicked() {
                    state.find_history.record(&state.query.pattern);
                    state.replace_history.record(&state.replacement);
                    actions.push(Action::ReplaceAll);
                }
            });
            ui.label(
                egui::RichText::new(tr("find.replace_hint", "Replace all is one undo step. $1 inserts a regex group."))
                    .small()
                    .color(p.faint),
            );
        }
    });
}

fn option_toggle(ui: &mut Ui, value: &mut bool, label: &str, tip: &str) {
    ui.toggle_value(value, label).on_hover_text(tip);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn regression_floating_find_text_and_box_follow_editor_zoom() {
        let _serial = perfkit::serial();
        fn bounds(shape: &egui::epaint::Shape) -> Option<egui::Rect> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == "zoom_probe" => Some(t.galley.rect),
                egui::epaint::Shape::Vec(v) => v.iter().find_map(bounds),
                _ => None,
            }
        }
        fn global_text_rect(shape: &egui::epaint::Shape, name: &str) -> Option<egui::Rect> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == name => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| global_text_rect(s, name)),
                _ => None,
            }
        }
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        let mut sizes = Vec::new();
        #[cfg(feature = "dev-tools")]
        let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba).with_caching(false);
        for font_size in [12.0, 24.0, 12.0] {
            crate::theme::apply(&ctx, &app_io::Settings { font_size, ..Default::default() });
            let mut state = state("zoom_probe");
            let mut actions = Actions::new();
            let mut measured = None;
            for _ in 0..3 {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |_| {
                    show_floating(&ctx, area, &mut state, &mut actions)
                });
                measured = out.shapes.iter().find_map(|s| bounds(&s.shape));
                if let (Some(query), Some(prev)) = (
                    out.shapes.iter().find_map(|s| global_text_rect(&s.shape, "zoom_probe")),
                    out.shapes.iter().find_map(|s| global_text_rect(&s.shape, "Prev")),
                ) {
                    assert!(!query.intersects(prev), "search and navigation text overlap: {query:?}, {prev:?}");
                }
                let labels = ["zoom_probe", ".*", "Aa", "ab", "Sel", "Prev", "Next", "Replace", "Close"];
                let rects: Vec<_> = labels
                    .into_iter()
                    .filter_map(|name| {
                        out.shapes.iter().find_map(|s| global_text_rect(&s.shape, name)).map(|rect| (name, rect))
                    })
                    .collect();
                for (i, (name, rect)) in rects.iter().enumerate() {
                    for (other, other_rect) in &rects[i + 1..] {
                        assert!(!rect.intersects(*other_rect), "{name} overlaps {other}: {rect:?} {other_rect:?}");
                    }
                }
                #[cfg(feature = "dev-tools")]
                {
                    let mut pixels = vec![[0u8; 4]; 1400 * 900];
                    let prims = ctx.tessellate(out.shapes.clone(), out.pixels_per_point);
                    renderer.render(
                        &mut softrender::BufferMutRef::new(&mut pixels, 1400, 900),
                        &prims,
                        &out.textures_delta,
                        out.pixels_per_point,
                    );
                    if let Some(dir) = std::env::var_os("DRIN_TEST_PNG") {
                        let path = std::path::Path::new(&dir).join(format!("find-zoom-{font_size}.png"));
                        let file = std::fs::File::create(path).unwrap();
                        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 1400, 900);
                        enc.set_color(png::ColorType::Rgba);
                        enc.set_depth(png::BitDepth::Eight);
                        enc.write_header()
                            .unwrap()
                            .write_image_data(&pixels.into_iter().flatten().collect::<Vec<_>>())
                            .unwrap();
                    }
                }
                out.textures_delta.clear();
            }
            let text = measured.expect("query rendered");
            let box_rect = ctx.read_response(egui::Id::unique("find-box")).expect("find box").rect;
            sizes.push((text.height(), box_rect.width()));
        }
        assert!(sizes[1].0 > sizes[0].0 * 1.5, "{sizes:?}");
        assert!(sizes[1].1 > sizes[0].1 * 1.5, "{sizes:?}");
        assert!((sizes[2].0 - sizes[0].0).abs() < 1.0, "{sizes:?}");
        assert!((sizes[2].1 - sizes[0].1).abs() < 2.0, "{sizes:?}");
    }

    #[test]
    fn regression_find_box_stays_inside_a_narrow_editor_when_zoomed() {
        let _serial = perfkit::serial();
        for width in [320.0, 600.0, 1000.0] {
            let ctx = egui::Context::default();
            let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 900.0));
            crate::theme::apply(&ctx, &app_io::Settings { font_size: crate::theme::MAX_FONT, ..Default::default() });
            let mut state = state("zoom_probe");
            state.show_replace = true;
            let mut actions = Actions::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |_| {
                    show_floating(&ctx, area, &mut state, &mut actions)
                });
                out.textures_delta.clear();
            }
            let rect = ctx.read_response(egui::Id::unique("find-box")).unwrap().rect;
            assert!(rect.left() >= area.left() && rect.right() <= area.right(), "{width}: {rect:?}");
        }
    }

    fn state(pattern: &str) -> FindState {
        let mut s = FindState { visible: true, ..Default::default() };
        s.query.pattern = pattern.into();
        s
    }

    fn tab_with(text: &str) -> Tab {
        let mut t = Tab::untitled(1);
        t.replace_text(text);
        t
    }

    #[test]
    fn the_label_says_which_match_the_selection_is_on() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut tab = tab_with("a b a b a");
        let mut s = state("a");
        tab.caret = 4..5; // the second "a"
        s.refresh(&tab, &ctx);
        assert_eq!(s.current, Some(2));
        assert_eq!(s.count_label(), "2 of 3");
        tab.caret = 1..2; // a space: not on a match
        s.refresh(&tab, &ctx);
        assert_eq!(s.current, None);
        assert_eq!(s.count_label(), "3 matches");
        tab.caret = 0..1;
        s.refresh(&tab, &ctx);
        assert_eq!(s.count_label(), "1 of 3");
        let single = tab_with("only one");
        let mut one = state("only");
        one.refresh(&single, &ctx);
        assert_eq!(one.count_label(), "1 match", "singular");
    }

    #[test]
    fn query_is_compiled_once_and_only_rebuilt_when_it_changes() {
        let _serial = perfkit::serial();
        let mut s = state("fox");
        s.searcher();
        let version = s.query_version;
        for _ in 0..100 {
            assert!(s.searcher().is_some());
        }
        assert_eq!(s.query_version, version, "100 frames with an unchanged query recompile nothing");
        s.query.case_sensitive = true;
        s.searcher();
        assert_eq!(s.query_version, version + 1);
    }

    #[test]
    fn invalid_and_empty_queries_yield_no_searcher() {
        let _serial = perfkit::serial();
        let mut s = state("(");
        s.query.use_regex = true;
        assert!(s.searcher().is_none());
        assert!(s.error.is_some());
        s.query.pattern.clear();
        assert!(s.searcher().is_none());
        assert!(s.error.is_none(), "an empty pattern is not an error");
    }

    #[test]
    fn highlights_cover_only_the_visible_range() {
        let _serial = perfkit::serial();
        let text = "needle ".repeat(1000);
        let mut tab = tab_with(&text);
        let ctx = egui::Context::default();
        let mut s = state("needle");
        tab.visible = 700..1400;
        s.refresh(&tab, &ctx);
        assert!(!s.matches.is_empty() && s.matches.len() < 120, "{}", s.matches.len());
        assert!(s.matches.iter().all(|m| m.start >= 700 && m.start < 1400));
        let before = s.matches.clone();
        tab.visible = 3000..3700;
        s.refresh(&tab, &ctx);
        assert_ne!(s.matches, before, "scrolling re-computes the highlights");
        assert_eq!(
            s.count,
            Count::Known(MatchCount { count: 1000, capped: false }),
            "the total still covers the whole text"
        );
    }

    #[test]
    fn count_is_capped_for_very_common_matches() {
        let _serial = perfkit::serial();
        let tab = tab_with(&"a".repeat(40_000));
        let mut s = state("a");
        s.refresh(&tab, &egui::Context::default());
        assert_eq!(s.count_label(), format!("{COUNT_CAP}+ matches"));
    }

    #[test]
    fn highlights_are_recomputed_only_when_text_query_or_viewport_change() {
        let _serial = perfkit::serial();
        let mut tab = tab_with("a b a b a");
        let ctx = egui::Context::default();
        let mut s = state("a");
        s.refresh(&tab, &ctx);
        s.matches.clear(); // a sentinel: an unchanged frame must not recompute
        s.refresh(&tab, &ctx);
        assert!(s.matches.is_empty());
        tab.replace_text("a a a");
        s.refresh(&tab, &ctx);
        assert_eq!(s.matches.len(), 3);
    }

    #[test]
    fn selection_scope_requires_a_nonempty_selection_and_current_revision() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut tab = tab_with("a a a");
        let mut s = state("a");
        s.in_selection = true;
        s.refresh(&tab, &ctx);
        assert_eq!(s.selection_scope_for(&tab), None, "a collapsed caret must not broaden to the document");

        tab.caret = 0..3;
        s.refresh(&tab, &ctx);
        assert_eq!(s.selection_scope_for(&tab), Some(0..3));
        tab.replace_text("a a");
        s.refresh(&tab, &ctx);
        assert_eq!(s.selection_scope_for(&tab), None, "byte offsets are stale after an edit");

        let other = tab_with("a a a");
        assert_eq!(s.selection_scope_for(&other), None, "a scope cannot cross tabs");
    }

    #[test]
    fn closing_the_bar_drops_highlights_and_cancels_counting() {
        let _serial = perfkit::serial();
        let tab = tab_with("a a a");
        let mut s = state("a");
        s.refresh(&tab, &egui::Context::default());
        assert!(!s.matches.is_empty());
        s.visible = false;
        s.refresh(&tab, &egui::Context::default());
        assert!(s.matches.is_empty());
    }

    #[test]
    fn large_tabs_count_on_a_worker_thread_after_typing_pauses() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        std::fs::write(&path, "word needle\n".repeat(crate::tab::LARGE_FILE_BYTES / 12 * 4)).unwrap();
        let tab = Tab::open(&path, 1).unwrap();
        assert!(tab.is_large());
        let ctx = egui::Context::default();
        let mut s = state("needle");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(s.count, Count::Known(_)) && Instant::now() < deadline {
            s.refresh(&tab, &ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        let Count::Known(c) = s.count else { panic!("count never finished: {:?}", s.count) };
        assert!(c.capped && c.count == COUNT_CAP, "{c:?}");
    }

    #[test]
    fn selection_scope_limits_total_count_and_current_match_index() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut tab = tab_with("a a a a");
        let mut s = state("a");
        tab.caret = 0..3;
        s.in_selection = true;
        s.refresh(&tab, &ctx);
        assert_eq!(s.count_label(), "2 matches");

        tab.caret = 0..1;
        s.refresh(&tab, &ctx);
        assert_eq!(s.count_label(), "1 of 2");

        tab.caret = 2..3;
        s.refresh(&tab, &ctx);
        assert_eq!(s.count_label(), "2 of 2");

        s.in_selection = false;
        s.refresh(&tab, &ctx);
        assert_eq!(s.count_label(), "2 of 4");
    }

    #[test]
    fn show_floating_with_escape_respects_allow_escape_flag_and_shows_invalid_regex() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0));
        let mut s = state("(");
        s.query.use_regex = true;
        s.show_replace = true;
        let _ = s.searcher();
        assert!(s.error.is_some());

        let esc_event = || egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let mut actions = Actions::new();
        let mut shown = Vec::new();
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        // With allow_escape = false, Esc must NOT close the find bar.
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(area),
                    focused: true,
                    events: vec![esc_event()],
                    ..Default::default()
                },
                |_| show_floating_with_escape(&ctx, area, &mut s, false, &mut actions),
            );
            shown.clear();
            out.shapes.iter().for_each(|sh| collect(&sh.shape, &mut shown));
            out.textures_delta.clear();
        }
        assert!(s.visible, "find bar must stay open when allow_escape is false");
        assert!(shown.iter().any(|t| t == "Invalid regex"), "expected Invalid regex in {shown:?}");
        assert!(!shown.iter().any(|t| t == "No results"), "must not show No results on regex error");
        assert_eq!(
            shown.iter().filter(|t| t.as_str() == "Replace").count(),
            1,
            "no duplicate Replace labels: {shown:?}"
        );

        // With allow_escape = true, Esc closes the find bar and focuses the editor.
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(area), focused: true, events: vec![esc_event()], ..Default::default() },
            |_| show_floating_with_escape(&ctx, area, &mut s, true, &mut actions),
        );
        out.textures_delta.clear();
        assert!(!s.visible, "find bar should close when allow_escape is true");
        assert!(actions.contains(&Action::FocusEditor));
    }

    #[test]
    fn preserve_case_toggle_updates_searcher_without_recompiling_and_renders_in_replace_row() {
        let _serial = perfkit::serial();
        let mut s = state("foo");
        assert!(!s.preserve_case);
        assert!(!s.searcher().unwrap().preserve_case());
        let version = s.query_version;
        s.preserve_case = true;
        assert!(s.searcher().unwrap().preserve_case());
        assert_eq!(s.query_version, version, "toggling preserve_case must not recompile the regex");

        s.show_replace = true;
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0));
        let mut actions = Actions::new();
        let mut shown = Vec::new();
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        for _ in 0..2 {
            shown.clear();
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(area), ..Default::default() }, |_| {
                show_floating(&ctx, area, &mut s, &mut actions)
            });
            out.shapes.iter().for_each(|sh| collect(&sh.shape, &mut shown));
            out.textures_delta.clear();
        }
        assert!(shown.iter().any(|t| t == "AB"), "expected AB toggle in replace row: {shown:?}");
    }

    #[test]
    fn input_history_dedups_caps_at_limit_and_cycles_with_draft() {
        let mut h = InputHistory::default();
        let mut cur = "typing".to_owned();
        assert!(!h.step(&mut cur, true));
        assert!(!h.step(&mut cur, false));
        h.record("");
        assert!(h.entries().is_empty());

        h.record("alpha");
        h.record("beta");
        h.record("gamma");
        assert_eq!(h.entries(), ["gamma", "beta", "alpha"]);

        // Re-recording an existing item promotes it to the front without duplicating.
        h.record("alpha");
        assert_eq!(h.entries(), ["alpha", "gamma", "beta"]);

        // Walk older -> oldest, then newer -> draft restored.
        assert!(h.step(&mut cur, true));
        assert_eq!(cur, "alpha");
        assert!(h.step(&mut cur, true));
        assert_eq!(cur, "gamma");
        assert!(h.step(&mut cur, true));
        assert_eq!(cur, "beta");
        assert!(!h.step(&mut cur, true));
        assert_eq!(cur, "beta");
        assert!(h.step(&mut cur, false));
        assert_eq!(cur, "gamma");
        assert!(h.step(&mut cur, false));
        assert_eq!(cur, "alpha");
        assert!(h.step(&mut cur, false));
        assert_eq!(cur, "typing");
        assert!(!h.step(&mut cur, false));

        // Direct edits reset the cursor so the next Up saves the new draft.
        assert!(h.step(&mut cur, true));
        assert_eq!(cur, "alpha");
        cur = "edited".into();
        h.reset_cursor();
        assert!(h.step(&mut cur, true));
        assert_eq!(cur, "alpha");
        assert!(h.step(&mut cur, false));
        assert_eq!(cur, "edited");

        // History is capped at MAX_HISTORY most recent entries.
        for i in 0..(MAX_HISTORY + 5) {
            h.record(&format!("entry_{i}"));
        }
        assert_eq!(h.entries().len(), MAX_HISTORY);
        assert_eq!(h.entries()[0], format!("entry_{}", MAX_HISTORY + 4));
        assert_eq!(h.entries()[MAX_HISTORY - 1], "entry_5");
    }

    #[test]
    fn find_and_replace_inputs_record_and_cycle_history_with_arrow_keys() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0));
        let key = |key: Key, modifiers: Modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut s = FindState::default();
        s.open(true, None);
        let mut actions = Actions::new();
        let mut replace_id = egui::Id::NULL;
        let run = |ctx: &egui::Context,
                   s: &mut FindState,
                   actions: &mut Actions,
                   replace_id: &mut egui::Id,
                   events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(area), focused: true, events, ..Default::default() },
                |ui| {
                    *replace_id = ui.make_persistent_id("find_bar_replace");
                    show_with_escape(ui, s, true, actions);
                },
            );
            out.textures_delta.clear();
        };

        // Frame 1 focuses the Find input.
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![]);

        // Submit two queries via Enter; both are recorded in MRU order.
        s.query.pattern = "first".into();
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::Enter, Modifiers::NONE)]);
        s.query.pattern = "second".into();
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(s.find_history.entries(), ["second", "first"]);

        // Cycle Find history with ArrowUp / Alt+ArrowUp / ArrowDown / Alt+ArrowDown.
        s.query.pattern = "draft".into();
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(s.query.pattern, "second");
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::ALT)]);
        assert_eq!(s.query.pattern, "first");
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(s.query.pattern, "second");
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::ALT)]);
        assert_eq!(s.query.pattern, "draft");

        // Focus Replace input, submit two replacements via Enter, and cycle replace_history.
        ctx.memory_mut(|m| m.request_focus(replace_id));
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![]);
        assert!(ctx.memory(|m| m.has_focus(replace_id)));

        s.replacement = "rep_a".into();
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::Enter, Modifiers::NONE)]);
        s.replacement = "rep_b".into();
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(s.replace_history.entries(), ["rep_b", "rep_a"]);

        s.replacement = "rep_draft".into();
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(s.replacement, "rep_b");
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowUp, Modifiers::NONE)]);
        assert_eq!(s.replacement, "rep_a");
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(s.replacement, "rep_b");
        run(&ctx, &mut s, &mut actions, &mut replace_id, vec![key(Key::ArrowDown, Modifiers::NONE)]);
        assert_eq!(s.replacement, "rep_draft");
    }
}
