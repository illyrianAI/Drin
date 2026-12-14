//! Problems panel: VS Code-style filtered, per-file collapsible list of active diagnostics across open tabs.

use crate::{
    actions::{Action, Actions},
    i18n::tr,
    theme::Palette,
};
use egui::{
    pos2, vec2, Align, Align2, CornerRadius, CursorIcon, FontId, Id, Key, Layout, Margin, Modifiers, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
};
use std::collections::{HashMap, HashSet};

const TOOLBAR_HEIGHT: f32 = 26.0;
const ROW_HEIGHT: f32 = 24.0;
const PROBLEM_INDENT: f32 = 16.0;

/// One diagnostic entry shown in the Problems panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProblemItem {
    pub tab_uid: u64,
    pub title: String,
    pub line: usize,
    pub col: usize,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row<'a> {
    GroupHeader { tab_uid: u64, title: &'a str, count: usize, collapsed: bool },
    Problem(&'a ProblemItem),
}

fn filter_state_id() -> Id {
    Id::unique("drin-problems-filter")
}

fn collapsed_state_id() -> Id {
    Id::unique("drin-problems-collapsed")
}

/// Groups matching problems by `tab_uid` in first-seen order using case-insensitive substring match against
/// `item.message` and `item.title`.
fn group_and_filter<'a>(items: &'a [ProblemItem], filter: &str) -> Vec<(u64, &'a str, Vec<&'a ProblemItem>)> {
    let needle = filter.trim().to_lowercase();
    let mut groups: Vec<(u64, &'a str, Vec<&'a ProblemItem>)> = Vec::new();
    let mut index_by_tab: HashMap<u64, usize> = HashMap::new();
    for item in items {
        let matched = needle.is_empty()
            || item.message.to_lowercase().contains(&needle)
            || item.title.to_lowercase().contains(&needle);
        if !matched {
            continue;
        }
        if let Some(group) = index_by_tab.get(&item.tab_uid).and_then(|&idx| groups.get_mut(idx)) {
            group.2.push(item);
        } else {
            let idx = groups.len();
            index_by_tab.insert(item.tab_uid, idx);
            groups.push((item.tab_uid, item.title.as_str(), vec![item]));
        }
    }
    groups
}

fn flatten_rows<'a>(groups: &[(u64, &'a str, Vec<&'a ProblemItem>)], collapsed_tabs: &HashSet<u64>) -> Vec<Row<'a>> {
    let mut rows = Vec::with_capacity(groups.len());
    for (tab_uid, title, items) in groups {
        let collapsed = collapsed_tabs.contains(tab_uid);
        rows.push(Row::GroupHeader { tab_uid: *tab_uid, title, count: items.len(), collapsed });
        if !collapsed {
            rows.extend(items.iter().copied().map(Row::Problem));
        }
    }
    rows
}

fn summary_label(visible_count: usize, file_count: usize) -> String {
    if file_count > 1 {
        format!("{visible_count} in {file_count}")
    } else {
        visible_count.to_string()
    }
}

/// Renders the Problems list, or a calm empty state when open tabs have no diagnostics.
pub fn show(ui: &mut Ui, items: &[ProblemItem], actions: &mut Actions) {
    let p = crate::theme::palette(ui);
    if items.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(tr("problems.empty", "No problems have been detected in open tabs.")).color(p.dim));
        });
        return;
    }

    let filter_id = filter_state_id();
    let collapsed_id = collapsed_state_id();
    let mut filter: String = ui.data_mut(|d| d.remove_temp(filter_id)).unwrap_or_default();
    let mut groups = group_and_filter(items, &filter);

    let total_files = if filter.trim().is_empty() {
        groups.len()
    } else {
        let mut seen = HashSet::new();
        items.iter().filter(|item| seen.insert(item.tab_uid)).count()
    };
    let reserve_text = summary_label(items.len(), total_files);
    let reserve_pill_w =
        (ui.painter().layout_no_wrap(reserve_text, FontId::monospace(11.0), p.dim).size().x + 12.0).max(20.0);

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;

        let (toolbar_rect, filter_changed) = draw_toolbar(ui, p, &mut filter, reserve_pill_w);
        if filter_changed {
            groups = group_and_filter(items, &filter);
        }
        ui.data_mut(|d| d.insert_temp(filter_id, filter));

        let visible_count: usize = groups.iter().map(|group| group.2.len()).sum();
        paint_summary_pill(ui, p, toolbar_rect, visible_count, groups.len(), reserve_pill_w);

        if groups.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("No matching problems.").color(p.dim));
            });
            return;
        }

        let mut collapsed_tabs: HashSet<u64> = ui.data_mut(|d| d.remove_temp(collapsed_id)).unwrap_or_default();
        if collapsed_tabs.len() > 256 {
            let active: HashSet<u64> = items.iter().map(|item| item.tab_uid).collect();
            collapsed_tabs.retain(|uid| active.contains(uid));
        }
        let rows = flatten_rows(&groups, &collapsed_tabs);
        let mut toggle_tab: Option<u64> = None;

        ScrollArea::vertical().id_salt("problems-list").auto_shrink([false, false]).show_rows(
            ui,
            ROW_HEIGHT,
            rows.len(),
            |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row_idx in range {
                    let Some(&row) = rows.get(row_idx) else {
                        continue;
                    };
                    match row {
                        Row::GroupHeader { tab_uid, title, count, collapsed } => {
                            if draw_group_header(ui, p, tab_uid, title, count, collapsed) {
                                toggle_tab = Some(tab_uid);
                            }
                        }
                        Row::Problem(item) => {
                            draw_problem_row(ui, p, row_idx, item, actions);
                        }
                    }
                }
            },
        );

        if let Some(tab_uid) = toggle_tab {
            if !collapsed_tabs.remove(&tab_uid) {
                collapsed_tabs.insert(tab_uid);
            }
        }
        ui.data_mut(|d| d.insert_temp(collapsed_id, collapsed_tabs));
    });
}

fn draw_toolbar(ui: &mut Ui, p: Palette, filter: &mut String, reserve_pill_w: f32) -> (Rect, bool) {
    let toolbar_w = ui.available_width().max(1.0);
    let (_, toolbar_rect) = ui.allocate_space(vec2(toolbar_w, TOOLBAR_HEIGHT));
    ui.painter().hline(toolbar_rect.x_range(), toolbar_rect.bottom() - 0.5, Stroke::new(1.0, p.line));

    let pad_x = 6.0;
    let gap = 6.0;
    let had_filter = !filter.is_empty();
    let clear_slot = if had_filter { 24.0 } else { 0.0 };
    let controls_left = toolbar_rect.left() + pad_x;
    let controls_right = (toolbar_rect.right() - pad_x - reserve_pill_w - gap).max(controls_left);
    let controls_rect = Rect::from_min_max(
        pos2(controls_left, toolbar_rect.top() + 1.0),
        pos2(controls_right, toolbar_rect.bottom() - 2.0),
    );
    let edit_w = (controls_rect.width() - clear_slot).max(1.0);

    let mut bar_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("problems-toolbar")
            .max_rect(controls_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    bar_ui.shrink_clip_rect(controls_rect);
    bar_ui.spacing_mut().item_spacing.x = 4.0;
    bar_ui.spacing_mut().interact_size.y = 20.0;

    let mut filter_changed = false;
    let edit_resp = bar_ui.add(
        TextEdit::singleline(filter)
            .id(bar_ui.scope_id().with("problems-filter-input"))
            .hint_text("Filter problems…")
            .font(FontId::proportional(12.0))
            .margin(Margin::symmetric(6, 2))
            .desired_width(edit_w),
    );
    if edit_resp.changed() {
        filter_changed = true;
    }
    if (edit_resp.has_focus() || edit_resp.lost_focus())
        && !filter.is_empty()
        && bar_ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        filter.clear();
        filter_changed = true;
    }
    if had_filter && !filter.is_empty() {
        let (_, clear_rect) = bar_ui.allocate_space(vec2(20.0, 20.0));
        let clear_resp = bar_ui.interact(clear_rect, bar_ui.scope_id().with("problems-filter-clear"), Sense::click());
        if clear_resp.hovered() {
            bar_ui.painter().rect_filled(clear_rect, CornerRadius::same(3), p.row);
        }
        let color = if clear_resp.hovered() { p.fg } else { p.dim };
        let c = clear_rect.center();
        let s = Stroke::new(1.3, color);
        bar_ui.painter().line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], s);
        bar_ui.painter().line_segment([c + vec2(3.0, -3.0), c + vec2(-3.0, 3.0)], s);
        if clear_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Clear filter").clicked() {
            filter.clear();
            filter_changed = true;
        }
    }

    (toolbar_rect, filter_changed)
}

fn paint_summary_pill(ui: &Ui, p: Palette, toolbar_rect: Rect, visible_count: usize, file_count: usize, max_w: f32) {
    let summary = summary_label(visible_count, file_count);
    let galley = ui.painter().layout_no_wrap(summary, FontId::monospace(11.0), p.dim);
    let pill_w = (galley.size().x + 12.0).max(20.0).min(max_w);
    let pill_h = 16.0;
    let pill_rect = Rect::from_center_size(
        pos2(toolbar_rect.right() - 6.0 - pill_w * 0.5, toolbar_rect.center().y - 0.5),
        vec2(pill_w, pill_h),
    );
    let painter = ui.painter_at(toolbar_rect);
    painter.rect_filled(pill_rect, CornerRadius::same(8), p.raised());
    painter.rect_stroke(pill_rect, CornerRadius::same(8), Stroke::new(1.0, p.line), StrokeKind::Inside);
    painter.galley(pill_rect.center() - galley.size() * 0.5, galley, p.dim);
}

fn draw_group_header(ui: &mut Ui, p: Palette, tab_uid: u64, title: &str, count: usize, collapsed: bool) -> bool {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width().max(1.0), ROW_HEIGHT));
    let resp = ui.interact(rect, ui.scope_id().with(("problem-group", tab_uid)), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
    }

    // Painted `>` / `v` chevron (no font glyph required).
    let c = pos2(rect.left() + 12.0, rect.center().y);
    let chevron_stroke = Stroke::new(1.3, p.dim);
    if collapsed {
        ui.painter().line(vec![c + vec2(-1.5, -3.0), c + vec2(1.5, 0.0), c + vec2(-1.5, 3.0)], chevron_stroke);
    } else {
        ui.painter().line(vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.5), c + vec2(3.0, -1.5)], chevron_stroke);
    }

    // Dim count badge pill on the right.
    let count_galley = ui.painter().layout_no_wrap(count.to_string(), FontId::monospace(10.5), p.dim);
    let badge_w = (count_galley.size().x + 10.0).max(18.0);
    let badge_h = 16.0;
    let badge_rect =
        Rect::from_center_size(pos2(rect.right() - badge_w * 0.5 - 8.0, rect.center().y), vec2(badge_w, badge_h));

    let title_left = (rect.left() + 24.0).min(rect.right());
    let title_right = (badge_rect.left() - 8.0).max(title_left);
    let title_clip = Rect::from_min_max(pos2(title_left, rect.top()), pos2(title_right, rect.bottom()));
    ui.painter_at(title_clip).text(
        pos2(title_left, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.5),
        p.fg,
    );

    let badge_fill = if resp.hovered() { p.bg } else { p.row };
    let bp = ui.painter_at(rect);
    bp.rect_filled(badge_rect, CornerRadius::same(8), badge_fill);
    bp.rect_stroke(badge_rect, CornerRadius::same(8), Stroke::new(1.0, p.line), StrokeKind::Inside);
    bp.galley(badge_rect.center() - count_galley.size() * 0.5, count_galley, p.dim);

    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn draw_problem_row(ui: &mut Ui, p: Palette, row_idx: usize, item: &ProblemItem, actions: &mut Actions) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width().max(1.0), ROW_HEIGHT));
    let resp = ui.interact(rect, ui.scope_id().with(("problem-row", item.tab_uid, row_idx)), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
    }

    // Painted error circle icon (no icon font, theme-derived danger color), indented 16 px under file header.
    let icon_c = pos2(rect.left() + PROBLEM_INDENT + 14.0, rect.center().y);
    let icon_stroke = Stroke::new(1.3, p.danger());
    ui.painter().circle_stroke(icon_c, 5.0, icon_stroke);
    ui.painter().line_segment([icon_c + vec2(-2.0, -2.0), icon_c + vec2(2.0, 2.0)], icon_stroke);
    ui.painter().line_segment([icon_c + vec2(-2.0, 2.0), icon_c + vec2(2.0, -2.0)], icon_stroke);

    let loc = format!("Ln {}, Col {}", item.line, item.col);
    let loc_galley = ui.painter().layout_no_wrap(loc.clone(), FontId::proportional(11.5), p.dim);
    let loc_w = loc_galley.size().x;

    let msg_left = (rect.left() + PROBLEM_INDENT + 26.0).min(rect.right());
    let msg_right = (rect.right() - loc_w - 14.0).max(msg_left);
    let msg_clip = Rect::from_min_max(pos2(msg_left, rect.top()), pos2(msg_right, rect.bottom()));
    ui.painter_at(msg_clip).text(
        pos2(msg_left, rect.center().y),
        Align2::LEFT_CENTER,
        &item.message,
        FontId::proportional(12.0),
        p.fg,
    );

    let loc_left = (rect.right() - 8.0 - loc_w).max(msg_right + 4.0);
    let loc_clip = Rect::from_min_max(pos2(loc_left, rect.top()), pos2(rect.right(), rect.bottom()));
    ui.painter_at(loc_clip).galley(pos2(loc_left, rect.center().y - loc_galley.size().y * 0.5), loc_galley, p.dim);

    let tip = format!("{}\n{} · {loc}", item.message, item.title);
    if resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip).clicked() {
        actions.push(Action::JumpToTabLine { tab_uid: item.tab_uid, line: item.line });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(tab_uid: u64, title: &str, line: usize, col: usize, message: &str) -> ProblemItem {
        ProblemItem { tab_uid, title: title.into(), line, col, message: message.into() }
    }

    fn rendered_contains(shapes: &[egui::epaint::ClippedShape], needle: &str) -> bool {
        fn has(shape: &egui::epaint::Shape, needle: &str) -> bool {
            match shape {
                egui::epaint::Shape::Text(t) => t.galley.text().contains(needle),
                egui::epaint::Shape::Vec(v) => v.iter().any(|s| has(s, needle)),
                _ => false,
            }
        }
        shapes.iter().any(|s| has(&s.shape, needle))
    }

    fn run_frame(
        ctx: &egui::Context,
        rect: Rect,
        events: Vec<egui::Event>,
        items: &[ProblemItem],
        actions: &mut Actions,
    ) -> egui::FullOutput {
        let mut out = ctx
            .run_ui(egui::RawInput { screen_rect: Some(rect), events, focused: true, ..Default::default() }, |ui| {
                show(ui, items, actions)
            });
        out.textures_delta.clear();
        out
    }

    #[test]
    fn empty_state_renders_without_emitting_actions() {
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 160.0));
        run_frame(&ctx, rect, Vec::new(), &[], &mut actions);
        assert!(actions.is_empty());
    }

    #[test]
    fn group_and_filter_groups_by_tab_and_filters_case_insensitively() {
        let items = vec![
            item(20, "main.rs", 4, 1, "unexpected token"),
            item(10, "config.json", 7, 12, "expected comma"),
            item(20, "main.rs", 19, 8, "missing semicolon"),
        ];

        // Empty / whitespace filter keeps all groups in first-seen tab_uid order.
        let all = group_and_filter(&items, "   ");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, 20);
        assert_eq!(all[0].1, "main.rs");
        assert_eq!(all[0].2.len(), 2);
        assert_eq!(all[0].2[0].line, 4);
        assert_eq!(all[0].2[1].line, 19);
        assert_eq!(all[1].0, 10);
        assert_eq!(all[1].1, "config.json");
        assert_eq!(all[1].2.len(), 1);

        // Case-insensitive match against message.
        let by_msg = group_and_filter(&items, "COMMA");
        assert_eq!(by_msg.len(), 1);
        assert_eq!(by_msg[0].0, 10);
        assert_eq!(by_msg[0].2.len(), 1);

        // Case-insensitive match against file title.
        let by_title = group_and_filter(&items, "MAIN.RS");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].0, 20);
        assert_eq!(by_title[0].2.len(), 2);

        // Non-matching filter produces no groups.
        assert!(group_and_filter(&items, "zzz-no-match").is_empty());
    }

    #[test]
    fn flatten_rows_hides_items_of_collapsed_groups() {
        let items = vec![item(10, "app.json", 3, 2, "missing brace"), item(20, "notes.md", 5, 1, "broken link")];
        let groups = group_and_filter(&items, "");

        let expanded = flatten_rows(&groups, &HashSet::new());
        assert_eq!(expanded.len(), 4);

        let collapsed = flatten_rows(&groups, &HashSet::from([10]));
        assert_eq!(
            collapsed,
            vec![
                Row::GroupHeader { tab_uid: 10, title: "app.json", count: 1, collapsed: true },
                Row::GroupHeader { tab_uid: 20, title: "notes.md", count: 1, collapsed: false },
                Row::Problem(&items[1]),
            ]
        );
    }

    #[test]
    fn clicking_a_problem_row_emits_jump_to_tab_line() {
        let items = vec![item(42, "config.json", 7, 12, "expected comma")];
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        // Problem row sits directly below the 26 px toolbar and 24 px file group header row.
        let pos = pos2(80.0, TOOLBAR_HEIGHT + ROW_HEIGHT + ROW_HEIGHT * 0.5);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(480.0, 160.0));
        run_frame(&ctx, rect, Vec::new(), &items, &mut actions);
        run_frame(&ctx, rect, vec![egui::Event::PointerMoved(pos), click(true), click(false)], &items, &mut actions);
        assert_eq!(actions, vec![Action::JumpToTabLine { tab_uid: 42, line: 7 }]);
    }

    #[test]
    fn clicking_group_header_collapses_and_expands_group() {
        let items = vec![item(10, "app.json", 3, 2, "missing brace"), item(20, "notes.md", 5, 1, "broken link")];
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(480.0, 200.0));
        let header_pos = pos2(80.0, TOOLBAR_HEIGHT + ROW_HEIGHT * 0.5);
        let click = |pressed| egui::Event::PointerButton {
            pos: header_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };

        // Initially expanded: both problems are rendered.
        let out = run_frame(&ctx, rect, Vec::new(), &items, &mut actions);
        assert!(rendered_contains(&out.shapes, "missing brace"));
        assert!(rendered_contains(&out.shapes, "broken link"));

        // Click first file header to collapse tab 10.
        run_frame(
            &ctx,
            rect,
            vec![egui::Event::PointerMoved(header_pos), click(true), click(false)],
            &items,
            &mut actions,
        );
        assert!(actions.is_empty());
        assert!(ctx.data(|d| d.get_temp::<HashSet<u64>>(collapsed_state_id()).is_some_and(|s| s.contains(&10))));

        // Next frame hides tab 10's problem while keeping its header and tab 20's problem visible.
        let out = run_frame(&ctx, rect, Vec::new(), &items, &mut actions);
        assert!(rendered_contains(&out.shapes, "app.json"));
        assert!(!rendered_contains(&out.shapes, "missing brace"));
        assert!(rendered_contains(&out.shapes, "broken link"));

        // Click first file header again to expand tab 10.
        run_frame(
            &ctx,
            rect,
            vec![egui::Event::PointerMoved(header_pos), click(true), click(false)],
            &items,
            &mut actions,
        );
        assert!(ctx.data(|d| d.get_temp::<HashSet<u64>>(collapsed_state_id()).is_some_and(|s| !s.contains(&10))));

        let out = run_frame(&ctx, rect, Vec::new(), &items, &mut actions);
        assert!(rendered_contains(&out.shapes, "missing brace"));
        assert!(rendered_contains(&out.shapes, "broken link"));
    }

    #[test]
    fn empty_filter_match_shows_no_matching_problems() {
        let items = vec![item(42, "config.json", 7, 12, "expected comma")];
        let ctx = egui::Context::default();
        ctx.data_mut(|d| d.insert_temp(filter_state_id(), "zzz-no-match".to_owned()));
        let mut actions = Actions::new();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(480.0, 160.0));
        let out = run_frame(&ctx, rect, Vec::new(), &items, &mut actions);
        assert!(actions.is_empty());
        assert!(rendered_contains(&out.shapes, "No matching problems."));
        assert!(!rendered_contains(&out.shapes, "expected comma"));
    }

    #[test]
    fn escape_clears_focused_filter() {
        let items = vec![item(42, "config.json", 7, 12, "expected comma")];
        let ctx = egui::Context::default();
        ctx.data_mut(|d| d.insert_temp(filter_state_id(), "zzz-no-match".to_owned()));
        let mut actions = Actions::new();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(480.0, 160.0));
        let input_pos = pos2(40.0, TOOLBAR_HEIGHT * 0.5);
        let click = |pressed| egui::Event::PointerButton {
            pos: input_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };

        run_frame(&ctx, rect, Vec::new(), &items, &mut actions);
        run_frame(
            &ctx,
            rect,
            vec![egui::Event::PointerMoved(input_pos), click(true), click(false)],
            &items,
            &mut actions,
        );
        let out = run_frame(
            &ctx,
            rect,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            &items,
            &mut actions,
        );
        assert_eq!(ctx.data(|d| d.get_temp::<String>(filter_state_id())).as_deref(), Some(""));
        assert!(rendered_contains(&out.shapes, "expected comma"));
    }
}
