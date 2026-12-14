use super::*;
use egui::{pos2, vec2, Context, Event, Modifiers, PointerButton, RawInput, Rect, Shape};
use serde_json::json;

fn texts(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Text(t) => out.push(t.galley.text().to_owned()),
        Shape::Vec(parts) => parts.iter().for_each(|p| texts(p, out)),
        _ => {}
    }
}

fn frame(ctx: &Context, preview: &Preview, uid: u64, fold: Option<Fold>, offset: Option<f32>) -> (Vec<String>, f32) {
    frame_with_events(ctx, preview, uid, fold, offset, vec![])
}

fn frame_with_events(
    ctx: &Context,
    preview: &Preview,
    uid: u64,
    fold: Option<Fold>,
    offset: Option<f32>,
    events: Vec<Event>,
) -> (Vec<String>, f32) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(450.0, 300.0))),
        events,
        ..Default::default()
    };
    let mut end = 0.0;
    let mut out = ctx.run_ui(input, |ui| {
        let mut area = ScrollArea::both().id_salt(uid).auto_shrink(false);
        if let Some(offset) = offset {
            area = area.vertical_scroll_offset(offset);
        }
        end = show(ui, area, preview, uid, 1, fold, false, TreeSync::default()).max_y;
    });
    out.textures_delta.clear();
    let mut words = Vec::new();
    for shape in out.shapes {
        texts(&shape.shape, &mut words);
    }
    (words, end)
}

#[test]
fn scroll_layout_visits_only_visible_widgets_and_reaches_the_truncation_row() {
    let _serial = perfkit::serial();
    let ctx = Context::default();
    let preview = Preview::Tree(Value::Array((0..510).map(|n| json!(format!("row-{n:03}"))).collect()));
    frame(&ctx, &preview, 1, None, None); // warm the font atlas before capturing the scroll extent
    let ((head, max_scroll), heap) = perfkit::measure(|| frame(&ctx, &preview, 1, None, None));
    assert!(head.iter().any(|s| s.contains("row-000")));
    assert!(head.len() < 50, "painted {} text shapes", head.len());
    assert!(heap.peak_extra < 512 * 1024, "frame used {} bytes of extra heap", heap.peak_extra);
    assert!(!head.iter().any(|s| s.contains("row-499")));
    let (tail, _) = frame(&ctx, &preview, 1, None, Some(max_scroll));
    assert!(tail.iter().any(|s| s.contains("row-499")), "{tail:?}");
    assert!(tail.iter().any(|s| s.ends_with("10 more")));
    assert!(!tail.iter().any(|s| s.contains("row-000")));
    assert!(tail.len() < 50);
}

#[test]
fn expansion_budget_counts_offscreen_branches_without_laying_out_their_rows() {
    let mut state = State::default();
    let value = Value::Array((0..500).map(|_| Value::Array(vec![Value::Null; 500])).collect());
    let mut drawn = Vec::new();
    let mut walk = Walk {
        state: &mut state,
        visible: 1000..1012,
        rows: 0,
        remaining: Some(EXPAND_BUDGET),
        depth_limit: None,
        filtering: false,
        collapsed: false,
        path: String::from("$"),
        draw: |index, _, _, _, _: &str| {
            drawn.push(index);
            false
        },
    };
    walk.node(state_id(1), Key::Root, TreeNode::Value(&value), 0, false);
    assert_eq!(walk.rows, 2001);
    assert_eq!(walk.remaining, Some(0));
    assert_eq!(drawn, (1000..1012).collect::<Vec<_>>());
    assert_eq!(state.open.len(), 3);
}

#[test]
fn toggling_a_branch_updates_the_next_walk_without_resetting_its_siblings() {
    let mut state = State::default();
    let value = json!([["first"], ["second"]]);
    let root = state_id(1);
    state.set_open(root.with(1), 1, true);
    let mut click = Walk {
        state: &mut state,
        visible: 0..10,
        rows: 0,
        remaining: None,
        depth_limit: None,
        filtering: false,
        collapsed: false,
        path: String::from("$"),
        draw: |_, id, _, _, _: &str| id == root.with(0),
    };
    click.node(root, Key::Root, TreeNode::Value(&value), 0, false);
    assert_eq!(click.rows, 4, "the clicked branch appears on the next frame");
    assert!(state.is_open(root.with(0), 1));
    assert!(state.is_open(root.with(1), 1));
    let mut after = Walk {
        state: &mut state,
        visible: 0..10,
        rows: 0,
        remaining: None,
        depth_limit: None,
        filtering: false,
        collapsed: false,
        path: String::from("$"),
        draw: |_, _, _, _, _: &str| false,
    };
    after.node(root, Key::Root, TreeNode::Value(&value), 0, false);
    assert_eq!(after.rows, 5);
}

#[test]
fn stale_tree_drops_an_editor_even_when_the_cached_revision_has_not_changed() {
    let ctx = Context::default();
    let id = state_id(1);
    let preview = Preview::IndexedJson(formats::indexed_json::try_build(r#"{"value":10}"#.into()).unwrap());
    let state = State {
        revision: Some(1),
        editing: Some(ScalarEdit {
            node_id: id.with(0usize),
            range: 9..11,
            draft: "99".into(),
            error: None,
            focus_needed: true,
        }),
        ..State::default()
    };
    ctx.data_mut(|data| data.insert_temp(id, state));
    let mut frame = ctx.run_ui(RawInput::default(), |ui| {
        let result = show(ui, ScrollArea::both(), &preview, 1, 1, None, false, TreeSync::default());
        assert!(result.outcome.patch.is_none());
    });
    frame.textures_delta.clear();
    assert!(ctx.data(|data| data.get_temp::<State>(id)).unwrap().editing.is_none());
}

#[test]
fn expansion_is_per_tab_and_discarded_on_close() {
    let ctx = Context::default();
    let preview = Preview::Tree(json!({"a": {"b": {"deep": "leaf"}}}));
    let has_leaf = |words: &[String]| words.iter().any(|s| s.contains("leaf"));
    assert!(!has_leaf(&frame(&ctx, &preview, 1, None, None).0));
    assert!(has_leaf(&frame(&ctx, &preview, 1, Some(Fold::ExpandAll), None).0));
    assert!(!has_leaf(&frame(&ctx, &preview, 2, None, None).0));
    assert!(has_leaf(&frame(&ctx, &preview, 1, None, None).0));
    assert!(!has_leaf(&frame(&ctx, &preview, 1, Some(Fold::CollapseAll), None).0));
    assert!(!has_leaf(&frame(&ctx, &preview, 1, None, None).0));
    let scroll_id = ctx.data(|data| data.get_temp::<State>(state_id(1))).unwrap().scroll_id.unwrap();
    assert!(egui::scroll_area::State::load(&ctx, scroll_id).is_some());
    forget(&ctx, 1);
    assert!(ctx.data(|data| data.get_temp::<State>(state_id(1))).is_none());
    assert!(egui::scroll_area::State::load(&ctx, scroll_id).is_none());
    let (root, _) = frame(&ctx, &preview, 1, None, None);
    assert!(root.iter().any(|s| s.starts_with("a ")));
}

#[test]
fn indexed_and_value_trees_render_the_same_keys_values_and_control_escapes() {
    let input = r#"{"count":1E2,"items":["a\nb","a\\nb",null,true,{"value":-0}],"other":[]}"#;
    let parsed = Preview::Tree(serde_json::from_str(input).unwrap());
    let indexed = Preview::IndexedJson(formats::indexed_json::try_build(input.into()).unwrap());
    let (a, _) = frame(&Context::default(), &parsed, 1, Some(Fold::ExpandAll), None);
    let (b, _) = frame(&Context::default(), &indexed, 1, Some(Fold::ExpandAll), None);
    assert!(a.iter().any(|s| s.contains(r"a\nb")));
    assert!(a.iter().any(|s| s.contains(r"a\\nb")));
    assert!(a.iter().all(|s| !s.contains('\n')));
    assert_eq!(a, b);
}

#[test]
fn long_values_stay_on_one_row_and_expand_horizontal_scroll_extent() {
    let ctx = Context::default();
    let preview = Preview::Tree(json!([format!("{}\nlast", "a".repeat(1000)), "next"]));
    let (words, max_scroll) = frame(&ctx, &preview, 1, None, None);
    assert!(words.iter().any(|s| s.ends_with(r#"a\nlast""#)));
    assert!(words.iter().any(|s| s.contains("next")));
    assert_eq!(max_scroll, 0.0);
    let width = ctx.data(|data| data.get_temp::<State>(state_id(1))).unwrap().width;
    assert!(width > 1000.0, "{width}");
}

#[test]
fn clicking_a_disclosure_opens_and_closes_its_rows() {
    let ctx = Context::default();
    let preview = Preview::Tree(json!([["opened"]]));
    let has_leaf = |words: &[String]| words.iter().any(|s| s.contains("opened"));
    frame(&ctx, &preview, 1, None, None);
    assert!(!has_leaf(&frame(&ctx, &preview, 1, None, None).0));
    let pos = pos2(25.0, 33.0);
    for open in [true, false] {
        for pressed in [true, false] {
            let button =
                Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            frame_with_events(&ctx, &preview, 1, None, None, vec![Event::PointerMoved(pos), button]);
        }
        assert_eq!(has_leaf(&frame(&ctx, &preview, 1, None, None).0), open);
    }
}

#[test]
fn collapse_all_returns_to_the_root_from_the_bottom() {
    let ctx = Context::default();
    let preview = Preview::Tree(Value::Array(vec![json!(true); MAX_CHILDREN]));
    frame(&ctx, &preview, 1, None, None);
    let (_, bottom) = frame(&ctx, &preview, 1, None, None);
    let (tail, _) = frame(&ctx, &preview, 1, None, Some(bottom));
    assert!(tail.iter().any(|s| s == "499:"));
    let (collapsed, extent) = frame(&ctx, &preview, 1, Some(Fold::CollapseAll), None);
    assert_eq!(collapsed, ["[500]"]);
    assert_eq!(extent, 0.0);
}

#[test]
fn scalar_roots_and_empty_containers_paint_a_single_row() {
    let ctx = Context::default();
    for (value, label) in [(json!(null), "null"), (json!({}), "{0}"), (json!([]), "[0]")] {
        let (words, max_scroll) = frame(&ctx, &Preview::Tree(value), 1, Some(Fold::ExpandAll), None);
        assert_eq!(words, [label]);
        assert_eq!(max_scroll, 0.0);
    }
}

#[test]
fn search_filters_matching_keys_values_and_expands_ancestors() {
    let ctx = Context::default();
    let preview = Preview::Tree(json!({
        "alpha": {"nested": {"target": "needle"}},
        "beta": {"other": 42}
    }));
    let id = state_id(9);
    ctx.data_mut(|d| {
        d.insert_temp(id, State { search: "needle".into(), ..Default::default() });
    });
    let (words, _) = frame(&ctx, &preview, 9, None, None);
    assert!(words.iter().any(|w| w.contains("alpha")));
    assert!(words.iter().any(|w| w.contains("needle")));
    assert!(!words.iter().any(|w| w.contains("beta")));
}

#[test]
fn bump_child_limit_reveals_items_beyond_five_hundred() {
    let ctx = Context::default();
    let preview = Preview::Tree(Value::Array((0..520).map(|n| json!(format!("item-{n:03}"))).collect()));
    let id = state_id(10);
    let (_, bottom) = frame(&ctx, &preview, 10, None, None);
    let (tail, _) = frame(&ctx, &preview, 10, None, Some(bottom));
    assert!(tail.iter().any(|w| w.ends_with("20 more")));

    ctx.data_mut(|d| {
        let mut s = d.remove_temp::<State>(id).unwrap_or_default();
        s.bump_child_limit(id);
        d.insert_temp(id, s);
    });
    let (_, bottom2) = frame(&ctx, &preview, 10, None, None);
    let (tail2, _) = frame(&ctx, &preview, 10, None, Some(bottom2));
    assert!(tail2.iter().any(|w| w.contains("item-519")), "{tail2:?}");
}

#[test]
fn clearing_search_collapse_and_release_cached_state_shrink_sets_while_keeping_preferences() {
    let ctx = Context::default();
    let preview = Preview::Tree(Value::Array((0..1000).map(|n| json!({"name": format!("item-{n}")})).collect()));
    let uid = 11;
    let id = state_id(uid);
    let open_branch = id.with(0);
    ctx.data_mut(|d| {
        let mut st = State { search: "item".into(), ..Default::default() };
        st.open.insert(open_branch);
        st.child_limits.insert(id, 1000);
        d.insert_temp(id, st);
    });
    let _ = frame(&ctx, &preview, uid, None, None);
    let before = ctx.data(|d| d.get_temp::<State>(id)).unwrap();
    assert!(before.matched_ids.capacity() >= 1000);
    assert!(before.ancestor_ids.capacity() > 0);

    // release_cached_state drops derived match tables while preserving user search text & open branches.
    crate::preview::release_cached_state(&ctx, uid);
    let released = ctx.data(|d| d.get_temp::<State>(id)).unwrap();
    assert_eq!(released.matched_ids.capacity(), 0);
    assert_eq!(released.ancestor_ids.capacity(), 0);
    assert!(released.applied_search.is_none());
    assert_eq!(released.search, "item");
    assert!(released.open.contains(&open_branch));

    // Re-rendering rebuilds matches from the preserved search text.
    let _ = frame(&ctx, &preview, uid, None, None);
    assert!(!ctx.data(|d| d.get_temp::<State>(id)).unwrap().matched_ids.is_empty());

    // Clearing search shrinks matched_ids and ancestor_ids back to 0 capacity.
    ctx.data_mut(|d| {
        let mut st = d.remove_temp::<State>(id).unwrap();
        st.search.clear();
        d.insert_temp(id, st);
    });
    let _ = frame(&ctx, &preview, uid, None, None);
    let cleared = ctx.data(|d| d.get_temp::<State>(id)).unwrap();
    assert_eq!(cleared.matched_ids.capacity(), 0);
    assert_eq!(cleared.ancestor_ids.capacity(), 0);

    // CollapseAll shrinks open and child_limits to 0 capacity.
    let _ = frame(&ctx, &preview, uid, Some(Fold::CollapseAll), None);
    let collapsed = ctx.data(|d| d.get_temp::<State>(id)).unwrap();
    assert_eq!(collapsed.open.capacity(), 0);
    assert_eq!(collapsed.child_limits.capacity(), 0);
}

#[test]
fn toolbar_match_count_is_up_to_date_on_same_frame() {
    let ctx = Context::default();
    let preview = Preview::Tree(json!({
        "alpha": "needle-1",
        "beta": {"inner": "needle-2"},
        "gamma": "other"
    }));
    let uid = 21;
    let id = state_id(uid);
    ctx.data_mut(|d| {
        d.insert_temp(id, State { search: "needle".into(), ..Default::default() });
    });

    let input =
        RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0))), ..Default::default() };
    let mut out = ctx.run_ui(input, |ui| {
        let fold = toolbar(ui, &preview, uid, 1, None);
        let area = ScrollArea::both().id_salt(uid).auto_shrink(false);
        let _ = show(ui, area, &preview, uid, 1, fold, false, TreeSync::default());
    });
    out.textures_delta.clear();
    let mut words = Vec::new();
    for shape in out.shapes {
        texts(&shape.shape, &mut words);
    }
    assert!(words.iter().any(|w| w == "2 matches"), "expected same-frame '2 matches' in toolbar, got {words:?}");
}

#[test]
fn collapsing_a_wide_branch_recomputes_visible_max_width() {
    let ctx = Context::default();
    let preview = Preview::Tree(json!([["x".repeat(900)], "short"]));
    let uid = 22;
    let id = state_id(uid);

    // Expand all so the wide nested string is visible.
    let _ = frame(&ctx, &preview, uid, Some(Fold::ExpandAll), None);
    let wide = ctx.data(|d| d.get_temp::<State>(id)).unwrap().width;
    assert!(wide > 800.0, "expected wide extent while expanded, got {wide}");

    // Collapse the inner branch by clicking its disclosure triangle (row 1).
    let pos = pos2(25.0, 33.0);
    for pressed in [true, false] {
        let button = Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame_with_events(&ctx, &preview, uid, None, None, vec![Event::PointerMoved(pos), button]);
    }
    let _ = frame(&ctx, &preview, uid, None, None);
    let narrowed = ctx.data(|d| d.get_temp::<State>(id)).unwrap().width;
    assert!(narrowed < 400.0, "collapsing wide branch must shrink visible max width, got {narrowed}");
}
