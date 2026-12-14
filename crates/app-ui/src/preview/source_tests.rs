use super::*;
use egui::{pos2, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use serde_json::json;

struct Panel {
    ctx: Context,
    renderer: PreviewRenderer,
    tab: Tab,
}

impl Panel {
    fn new(text: &str) -> Self {
        let mut tab = Tab::untitled(1);
        tab.format = formats::registry::by_id("json").unwrap();
        tab.replace_text(text);
        Self { ctx: Context::default(), renderer: PreviewRenderer::default(), tab }
    }

    fn frame(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> (Option<Range<usize>>, Vec<egui::epaint::ClippedShape>) {
        let (outcome, shapes) = self.frame_outcome(events, modifiers);
        (outcome.jump, shapes)
    }

    fn frame_outcome(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> (PreviewOutcome, Vec<egui::epaint::ClippedShape>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(600.0, 400.0))),
            events: std::iter::once(Event::ModifiersChanged(modifiers)).chain(events).collect(),
            ..Default::default()
        };
        let mut outcome = PreviewOutcome::default();
        let settings = app_io::Settings::default();
        let mut frame =
            self.ctx.run_ui(input, |ui| outcome = self.renderer.show_impl(ui, &mut self.tab, false, &settings));
        frame.textures_delta.clear();
        (outcome, frame.shapes)
    }

    fn target(&mut self, text: &str) -> Pos2 {
        fn center(shape: &Shape, text: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() * 0.5),
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| center(shape, text)),
                _ => None,
            }
        }
        let (_, shapes) = self.frame(vec![], Modifiers::NONE);
        shapes.iter().find_map(|shape| center(&shape.shape, text)).expect(text)
    }

    fn click(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> Option<Range<usize>> {
        let down = Event::PointerButton { pos, button, pressed: true, modifiers };
        let up = Event::PointerButton { pos, button, pressed: false, modifiers };
        assert_eq!(self.frame(vec![Event::PointerMoved(pos), down], modifiers).0, None);
        self.frame(vec![up], modifiers).0
    }
}

#[test]
fn primary_modified_click_targets_the_exact_key_or_value_and_keeps_branch_folding() {
    let _serial = perfkit::serial();
    let source = r#"{"outer":{"β":"v\n雪"},"other":"v\n雪"}"#;
    let mut panel = Panel::new(source);
    let outer = panel.target("outer  {1}");
    let jump = panel.click(outer, PointerButton::Primary, Modifiers::COMMAND).unwrap();
    assert_eq!(&source[jump], r#""outer""#);
    let outer = panel.target("outer  {1}");
    assert_eq!(panel.click(outer, PointerButton::Primary, Modifiers::NONE), None);
    let key = panel.target("β:");
    let jump = panel.click(key, PointerButton::Primary, Modifiers::COMMAND).unwrap();
    assert_eq!(&source[jump], r#""β""#);
    let value = panel.target(r#""v\n雪""#);
    let jump = panel.click(value, PointerButton::Primary, Modifiers::COMMAND).unwrap();
    assert_eq!(&source[jump.clone()], r#""v\n雪""#);
    assert_eq!(jump.start, source.find(r#""v\n雪""#).unwrap());
}

#[test]
fn source_is_unavailable_while_the_previous_valid_model_is_still_displayed() {
    let _serial = perfkit::serial();
    let mut panel = Panel::new(r#"{"before": "value"}"#);
    panel.target("before:");
    panel.tab.replace_text("{invalid");
    let stale_key = panel.target("before:");
    assert_eq!(panel.click(stale_key, PointerButton::Primary, Modifiers::COMMAND), None);
}

#[test]
fn the_context_menu_can_jump_to_a_value() {
    let _serial = perfkit::serial();
    let source = json!({"first": 123}).to_string();
    let mut panel = Panel::new(&source);
    let value = panel.target("123");
    assert_eq!(panel.click(value, PointerButton::Secondary, Modifiers::NONE), None);
    let menu = panel.target("Go to source");
    let jump = panel.click(menu, PointerButton::Primary, Modifiers::NONE).unwrap();
    assert_eq!(&source[jump], "123");
}

#[test]
fn inline_json_scalar_editor_commits_on_enter_and_cancels_on_escape() {
    let _serial = perfkit::serial();
    let source = json!({"count": 10, "name": "ok"}).to_string();
    let mut panel = Panel::new(&source);
    let value = panel.target("10");

    // Open inline editor via context menu ("Edit value").
    assert_eq!(panel.click(value, PointerButton::Secondary, Modifiers::NONE), None);
    let edit_btn = panel.target("Edit value");
    assert_eq!(panel.click(edit_btn, PointerButton::Primary, Modifiers::NONE), None);
    // Focus TextEdit on next frame.
    let _ = panel.frame_outcome(vec![], Modifiers::NONE);

    // Type "5" ("105") and press Enter -> commits patch.
    let (outcome, _) = panel.frame_outcome(
        vec![
            Event::Text("5".into()),
            Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ],
        Modifiers::NONE,
    );
    let (range, patch) = outcome.patch.expect("Enter must commit JSON scalar edit");
    assert_eq!(&source[range], "10");
    assert_eq!(patch, "105");

    // Open inline editor again and press Escape -> cancels cleanly without patch.
    let name_val = panel.target("\"ok\"");
    assert_eq!(panel.click(name_val, PointerButton::Secondary, Modifiers::NONE), None);
    let edit_btn = panel.target("Edit value");
    assert_eq!(panel.click(edit_btn, PointerButton::Primary, Modifiers::NONE), None);
    let _ = panel.frame_outcome(vec![], Modifiers::NONE);

    let (esc_out, _) = panel.frame_outcome(
        vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    assert!(esc_out.patch.is_none(), "Esc must cancel JSON scalar edit");
}

#[test]
fn markdown_editor_scroll_syncs_preview_scroll_offset() {
    let _serial = perfkit::serial();
    let mut md = String::new();
    for i in 0..120 {
        md.push_str(&format!("## Section {i}\n\nSome paragraph content for section {i}.\n\n"));
    }
    let mut tab = Tab::untitled(99);
    tab.format = formats::registry::by_id("markdown").unwrap();
    tab.replace_text(&md);
    let mut panel = Panel { ctx: Context::default(), renderer: PreviewRenderer::default(), tab };
    crate::theme::install_fonts(&panel.ctx);

    let _ = panel.frame_outcome(vec![], Modifiers::NONE);
    let mid = md.len() / 2;
    panel.tab.visible = mid..mid + 10;
    let _ = panel.frame_outcome(vec![], Modifiers::NONE);

    let scroll_id = PreviewRenderer::markdown_scroll_id(&panel.ctx, panel.tab.uid).expect("markdown scroll id");
    let offset = egui::scroll_area::State::load(&panel.ctx, scroll_id).expect("scroll state").clamped_offset().y;
    assert!(offset > 100.0, "expected editor scroll to sync markdown preview offset, got {offset}");
}

impl Panel {
    fn new_format(format_id: &str, text: &str) -> Self {
        let mut tab = Tab::untitled(200);
        tab.format = formats::registry::by_id(format_id).unwrap();
        tab.replace_text(text);
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        Self { ctx, renderer: PreviewRenderer::default(), tab }
    }

    fn frame_split(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> (PreviewOutcome, Vec<egui::epaint::ClippedShape>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(600.0, 400.0))),
            events: std::iter::once(Event::ModifiersChanged(modifiers)).chain(events).collect(),
            focused: true,
            ..Default::default()
        };
        let mut outcome = PreviewOutcome::default();
        let settings = app_io::Settings::default();
        let mut frame = self.ctx.run_ui(input, |ui| outcome = self.renderer.show_split(ui, &mut self.tab, &settings));
        frame.textures_delta.clear();
        (outcome, frame.shapes)
    }

    fn collect_shapes(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<Pos2> {
        fn center(shape: &Shape, text: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() * 0.5),
                Shape::Vec(v) => v.iter().find_map(|s| center(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|s| center(&s.shape, text))
    }

    fn click_split(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> PreviewOutcome {
        let down = Event::PointerButton { pos, button, pressed: true, modifiers };
        let up = Event::PointerButton { pos, button, pressed: false, modifiers };
        let _ = self.frame_split(vec![Event::PointerMoved(pos), down], modifiers);
        self.frame_split(vec![up], modifiers).0
    }
}

#[test]
fn markdown_split_syncs_caret_click_and_preview_scroll() {
    let _serial = perfkit::serial();
    let mut md = String::new();
    for i in 0..100 {
        md.push_str(&format!("## Section {i}\n\nParagraph content for section {i}.\n\n"));
    }
    let mut panel = Panel::new_format("markdown", &md);
    let (_, shapes) = panel.frame_split(vec![], Modifiers::NONE);

    // 1. Plain click on Section 1 in Split view jumps Editor caret to its start without opening inline edit.
    let sec1_start = md.find("## Section 1\n").unwrap();
    let sec1_pos = Panel::collect_shapes(&shapes, "Section 1").expect("Section 1 visible");
    let out = panel.click_split(sec1_pos, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(out.jump, Some(sec1_start..sec1_start));

    // Clear jump state, move Editor caret down to Section 75 -> Preview scrolls to show it.
    let sec75_start = md.find("## Section 75\n").unwrap();
    panel.tab.caret = sec75_start..sec75_start;
    let (_, shapes) = panel.frame_split(vec![], Modifiers::NONE);
    assert!(
        Panel::collect_shapes(&shapes, "Section 75").is_some(),
        "moving editor caret must scroll markdown preview to bring Section 75 into view"
    );

    // 2. Wheel scroll in Preview emits sync_editor_byte back to Editor.
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 12.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    };
    let (scroll_out, _) = panel.frame_split(vec![Event::PointerMoved(pos2(300.0, 200.0)), wheel], Modifiers::NONE);
    assert!(
        scroll_out.sync_editor_byte.is_some_and(|b| b < sec75_start),
        "scrolling preview up must emit earlier sync_editor_byte: {scroll_out:?}"
    );
}

#[test]
fn json_split_syncs_caret_auto_expand_click_and_preview_scroll() {
    let _serial = perfkit::serial();
    let src = r#"{
  "top": 1,
  "nested": {
    "a": 1,
    "b": {
      "target": "hello"
    }
  }
}"#;
    let mut panel = Panel::new_format("json", src);
    let (_, shapes) = panel.frame_split(vec![], Modifiers::NONE);
    // Default depth = 1 leaves "nested" closed, so "target:" is not yet visible.
    assert!(Panel::collect_shapes(&shapes, "target:").is_none(), "expected target to start collapsed");

    // Moving Editor caret to "target" auto-expands its ancestors in Split view.
    let target_start = src.find("\"target\"").unwrap();
    panel.tab.caret = target_start..target_start;
    let (_, shapes) = panel.frame_split(vec![], Modifiers::NONE);
    let target_pos = Panel::collect_shapes(&shapes, "target:").expect("caret must auto-expand target");

    // Plain single-click on key in Split view jumps Editor caret to start of key.
    let out = panel.click_split(target_pos, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(out.jump, Some(target_start..target_start));
}

#[test]
fn csv_split_syncs_caret_click_and_preview_scroll() {
    let _serial = perfkit::serial();
    let mut csv = String::from("id,name\n");
    for i in 0..80 {
        csv.push_str(&format!("{i},row_{i}\n"));
    }
    let mut panel = Panel::new_format("csv", &csv);
    let (_, shapes) = panel.frame_split(vec![], Modifiers::NONE);
    let r1_start = csv.find("row_1").unwrap();
    let r1_pos = Panel::collect_shapes(&shapes, "row_1").expect("row_1 visible");

    // Plain click on a cell in Split view jumps Editor caret to start of cell.
    let out = panel.click_split(r1_pos, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(out.jump, Some(r1_start..r1_start));

    // Moving Editor caret to row 65 scrolls CSV preview down to show it.
    let r65_start = csv.find("65,row_65").unwrap();
    panel.tab.caret = r65_start..r65_start;
    let (_, shapes) = panel.frame_split(vec![], Modifiers::NONE);
    assert!(Panel::collect_shapes(&shapes, "row_65").is_some(), "caret move must scroll CSV preview to row 65");

    // Scrolling CSV preview up emits sync_editor_byte for the top visible row.
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 10.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    };
    let (scroll_out, _) = panel.frame_split(vec![Event::PointerMoved(pos2(300.0, 200.0)), wheel], Modifiers::NONE);
    assert!(
        scroll_out.sync_editor_byte.is_some_and(|b| b < r65_start),
        "scrolling CSV preview must emit sync_editor_byte: {scroll_out:?}"
    );
}
