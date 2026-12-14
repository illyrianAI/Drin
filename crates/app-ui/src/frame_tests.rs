//! Per-frame and per-keystroke memory budgets for the editor views, driven headlessly through egui.
//! These tests hold `perfkit::serial()` because they read process-wide allocator counters.

use crate::{
    editor_view::{self, EditorOptions},
    panels::find_bar::FindState,
    tab::Tab,
};
use egui::{Context, Event, Modifiers, Pos2, RawInput, Rect, Vec2};
use perfkit::{measure, serial, Stats};

/// Just under `LARGE_FILE_BYTES`: the biggest document that still uses egui's text widget.
const TEXT_BYTES: usize = 40 * 1024;

struct Harness {
    ctx: Context,
    tab: Tab,
}

impl Harness {
    fn new(text: &str) -> Self {
        let mut tab = Tab::untitled(1);
        tab.format = formats::registry::by_id("plain").unwrap();
        tab.replace_text(text);
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let mut h = Self { ctx, tab };
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }

    fn frame(&mut self, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            events,
            focused: true,
            ..Default::default()
        };
        let opts = EditorOptions {
            tab_width: 4,
            indentation: Default::default(),
            spell_check: true,
            word_wrap: false,
            line_numbers: true,
            smart_typing: false,
            show_whitespace: false,
            sticky_scroll: true,
            markdown_live_preview: true,
            workspace_root: None,
            rulers: &[],
            matches: &[],
            repaint_on_visible_change: false,
        };
        let tab = &mut self.tab;
        let mut actions = crate::actions::Actions::new();
        let mut out = self.ctx.run_ui(input, |ui| editor_view::show(ui, tab, &opts, &mut actions));
        out.textures_delta.clear();
    }

    fn click_editor(&mut self) {
        let pos = Pos2::new(120.0, 40.0);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }
}

fn text(bytes: usize) -> String {
    perfkit::data::text(bytes)
}

#[test]
fn forget_widget_state_clears_per_tab_scroll_state() {
    let _serial = serial();
    let mut h = Harness::new("tab one text\n".repeat(40).as_str());
    assert_eq!(h.ctx.data(|d| d.count::<egui::scroll_area::State>()), 1);

    let uid1 = h.tab.uid;
    h.tab = Tab::untitled(2);
    h.tab.replace_text(&"tab two text\n".repeat(40));
    h.frame(vec![]);
    assert_eq!(h.ctx.data(|d| d.count::<egui::scroll_area::State>()), 2, "distinct tabs keep isolated scroll states");

    editor_view::forget_widget_state(&h.ctx, uid1);
    assert_eq!(
        h.ctx.data(|d| d.count::<egui::scroll_area::State>()),
        1,
        "forgetting tab 1 must remove its scroll state"
    );

    editor_view::forget_widget_state(&h.ctx, h.tab.uid);
    assert_eq!(
        h.ctx.data(|d| d.count::<egui::scroll_area::State>()),
        0,
        "forgetting tab 2 must leave zero scroll states"
    );
}

#[test]
fn reset_font_atlas_and_dpi_change_invalidate_editor_galley_caches() {
    let _serial = serial();
    // Small editor: LayoutCache must rebuild its Arc<Galley> after reset_font_atlas and DPI change.
    let mut h = Harness::new("hello atlas invalidation\n");
    let mut key_before = 0u64;
    let mut out = h.ctx.run_ui(RawInput::default(), |ui| {
        key_before = crate::theme::font_atlas_key(ui);
    });
    out.textures_delta.clear();
    let g1 = h.tab.layout_cache.as_ref().expect("small layout cached").galley().clone();

    crate::theme::reset_font_atlas(&h.ctx);
    h.frame(vec![]);
    let mut key_after = 0u64;
    let mut out2 = h.ctx.run_ui(RawInput::default(), |ui| {
        key_after = crate::theme::font_atlas_key(ui);
    });
    out2.textures_delta.clear();
    assert_ne!(key_before, key_after, "reset_font_atlas must change active font_atlas_key");
    let g2 = h.tab.layout_cache.as_ref().expect("small layout rebuilt").galley().clone();
    assert!(!std::sync::Arc::ptr_eq(&g1, &g2), "LayoutCache must drop stale galley after reset_font_atlas");

    // Idle frame after reset reuses g2.
    h.frame(vec![]);
    let g2_reuse = h.tab.layout_cache.as_ref().expect("small layout kept").galley().clone();
    assert!(std::sync::Arc::ptr_eq(&g2, &g2_reuse));

    // DPI change invalidates font_atlas_key and LayoutCache too.
    h.ctx.set_pixels_per_point(2.0);
    h.frame(vec![]);
    let g3 = h.tab.layout_cache.as_ref().expect("small layout rebuilt for DPI").galley().clone();
    assert!(!std::sync::Arc::ptr_eq(&g2, &g3), "DPI change must invalidate cached galley");

    // Large editor: RowCache must rebuild its cached line galleys after reset_font_atlas.
    let big = "line of large text\n".repeat(4000);
    assert!(big.len() > crate::tab::LARGE_FILE_BYTES);
    let mut lh = Harness::new(&big);
    assert!(lh.tab.is_large());
    let lg1 = lh.tab.view.cached_galley_for_line(0).expect("line 0 cached");
    crate::theme::reset_font_atlas(&lh.ctx);
    lh.frame(vec![]);
    let lg2 = lh.tab.view.cached_galley_for_line(0).expect("line 0 rebuilt");
    assert!(!std::sync::Arc::ptr_eq(&lg1, &lg2), "large_view RowCache must rebuild after reset_font_atlas");
    lh.frame(vec![]);
    let lg2_reuse = lh.tab.view.cached_galley_for_line(0).expect("line 0 reused");
    assert!(std::sync::Arc::ptr_eq(&lg2, &lg2_reuse));
}

#[test]
fn closed_tabs_do_not_accumulate_persisted_scroll_widget_states() {
    let _serial = serial();
    let mut h = Harness::new("small text");
    let large = "line\n".repeat(10_000);
    for text in ["small text", large.as_str()] {
        for index in 0..16 {
            editor_view::forget_widget_state(&h.ctx, h.tab.uid);
            h.tab = Tab::untitled(index + 1);
            h.tab.replace_text(text);
            h.frame(vec![]);
        }
    }
    assert!(
        h.ctx.data(|d| d.count::<egui::scroll_area::State>()) <= 2,
        "scroll positions belong to documents, but widget state must remain bounded across closed tabs"
    );
}

fn per_frame(stats: Stats, frames: usize) -> String {
    format!("peak {} bytes over {frames} frames", stats.peak_extra)
}

#[test]
fn large_paste_promotes_before_layout_and_keeps_the_selected_text_editable() {
    let _serial = serial();
    let mut h = Harness::new("start");
    h.click_editor();
    h.tab.pending_select = Some(0..5);
    let paste = "x".repeat(256 * 1024);
    let (_, stats) = measure(|| h.frame(vec![Event::Paste(paste.clone())]));
    assert!(h.tab.is_large());
    assert_eq!(h.tab.doc.buffer().len(), paste.len());
    assert_eq!(h.tab.doc.to_text(), paste);
    assert!(stats.peak_extra < 12 * 1024 * 1024, "large paste peak: {}", stats.peak_extra);
    eprintln!("256 KiB paste frame: {} extra heap bytes", stats.peak_extra);
    h.tab.undo();
    assert_eq!(h.tab.doc.to_text(), "start");
}

#[test]
fn paste_over_the_document_budget_leaves_the_text_and_history_intact() {
    let _serial = serial();
    let mut h = Harness::new("start");
    h.click_editor();
    h.tab.doc.mark_saved();
    h.tab.set_edit_budget(0);
    h.tab.pending_select = Some(0..5);
    h.frame(vec![Event::Paste("x".repeat(256 * 1024))]);
    assert_eq!(h.tab.doc.to_text(), "start");
    assert!(!h.tab.is_dirty());
    assert!(h.tab.take_input_rejected());
    h.tab.pending_select = Some(0..5);
    h.frame(vec![Event::Paste("other".into())]);
    assert_eq!(h.tab.doc.to_text(), "other");
}

#[test]
fn idle_frames_do_not_copy_or_relayout_the_text() {
    let _serial = serial();
    let mut h = Harness::new(&text(TEXT_BYTES));
    let (_, stats) = measure(|| (0..40).for_each(|_| h.frame(vec![])));
    assert!(stats.peak_extra < TEXT_BYTES / 4, "{}", per_frame(stats, 40));
}

fn key(key: egui::Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn moving_the_caret_with_the_keyboard_reuses_the_cached_layout() {
    let _serial = serial();
    let mut h = Harness::new(&text(TEXT_BYTES));
    h.click_editor();
    let (_, stats) = measure(|| {
        for i in 0..40 {
            let k = [egui::Key::ArrowDown, egui::Key::ArrowRight, egui::Key::End, egui::Key::Home][i % 4];
            h.frame(vec![key(k)]);
        }
    });
    // egui copies the text a few times while focused; a re-layout would cost ~200 bytes per character (8 MB here).
    assert!(stats.peak_extra < TEXT_BYTES * 8, "{}", per_frame(stats, 40));
}

#[test]
fn keys_that_can_change_the_text_are_recognised_as_edits() {
    use crate::editor_view::can_edit_text;
    assert!(
        can_edit_text(&Event::Text("a".into()))
            && can_edit_text(&Event::Paste("x".into()))
            && can_edit_text(&Event::Cut)
    );
    for k in [egui::Key::Backspace, egui::Key::Delete, egui::Key::Enter, egui::Key::Tab, egui::Key::V, egui::Key::X] {
        assert!(can_edit_text(&key(k)), "{k:?}");
    }
    for k in [
        egui::Key::ArrowUp,
        egui::Key::ArrowDown,
        egui::Key::ArrowLeft,
        egui::Key::ArrowRight,
        egui::Key::Home,
        egui::Key::End,
        egui::Key::PageUp,
        egui::Key::PageDown,
        egui::Key::Escape,
    ] {
        assert!(!can_edit_text(&key(k)), "{k:?}");
    }
    assert!(!can_edit_text(&Event::PointerGone));
}

#[test]
fn scrolling_and_pointer_movement_reuse_the_cached_layout() {
    let _serial = serial();
    let mut h = Harness::new(&text(TEXT_BYTES));
    let (_, stats) = measure(|| {
        for i in 0..40 {
            h.frame(vec![
                Event::PointerMoved(Pos2::new(100.0 + i as f32, 80.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -30.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ]);
        }
    });
    assert!(stats.peak_extra < TEXT_BYTES / 4, "{}", per_frame(stats, 40));
}

/// egui's focused `TextEdit` copies the whole text two or three times per frame for its own change detection and
/// undo tracking (and once more for a moment right after we cleared its undo snapshots); that is inherent to the widget (it is why files over 512 KB use the rope editor instead).
const EGUI_FOCUSED_FRAME_MAX: usize = 4;

#[test]
fn a_keystroke_relayouts_once_and_the_frames_after_it_reuse_that_layout() {
    let _serial = serial();
    let mut h = Harness::new(&text(TEXT_BYTES));
    h.click_editor();
    let before = h.tab.doc.buffer().len();
    let (_, typed) = measure(|| h.frame(vec![Event::Text("x".into())]));
    assert_eq!(h.tab.doc.buffer().len(), before + 1, "the keystroke reached the document");
    // egui lays the whole text out again: ~200 bytes per character. This guards against it getting much worse.
    assert!(typed.peak_extra < TEXT_BYTES * 300, "one keystroke peaked at {} bytes", typed.peak_extra);

    let (_, idle) = measure(|| (0..20).for_each(|_| h.frame(vec![])));
    assert!(
        idle.peak_extra < TEXT_BYTES * EGUI_FOCUSED_FRAME_MAX,
        "focused idle frames peaked at {} bytes (egui's own copies are ≤ {EGUI_FOCUSED_FRAME_MAX}× the text)",
        idle.peak_extra
    );
    assert!(
        idle.peak_extra * 2 < typed.peak_extra,
        "idle {} vs keystroke {}: the layout is being redone",
        idle.peak_extra,
        typed.peak_extra
    );
}

#[test]
fn per_keystroke_find_work_on_a_large_file_does_not_scale_with_the_file() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.txt");
    std::fs::write(&path, text(3 * 1024 * 1024)).unwrap();
    let mut tab = Tab::open(&path, 1).unwrap();
    assert!(tab.is_large());
    let ctx = Context::default();
    let mut find = FindState::default();
    find.visible = true;
    find.query.pattern = "lazy dog".into();
    tab.visible = 0..4000;
    find.refresh(&tab, &ctx);
    let (_, stats) = measure(|| {
        for i in 0..50 {
            tab.doc.edit(100 + i..100 + i, "x", true);
            tab.touch();
            find.refresh(&tab, &ctx);
        }
    });
    assert!(stats.peak_extra < 256 * 1024, "50 keystrokes with the find bar open peaked at {} bytes", stats.peak_extra);
}

#[test]
fn typing_in_the_rope_editor_costs_a_constant_amount_however_big_the_file() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.txt");
    std::fs::write(&path, text(8 * 1024 * 1024)).unwrap();
    let tab = Tab::open(&path, 1).unwrap();
    let ctx = Context::default();
    crate::theme::install_fonts(&ctx);
    let mut h = Harness { ctx, tab };
    assert!(h.tab.is_large());
    h.frame(vec![]);
    h.frame(vec![]);
    h.click_editor();
    let before = h.tab.doc.buffer().len();
    let (_, stats) = measure(|| {
        for _ in 0..30 {
            h.frame(vec![Event::Text("x".into())]);
        }
    });
    assert_eq!(h.tab.doc.buffer().len(), before + 30, "keystrokes reached the document");
    assert!(stats.peak_extra < 1024 * 1024, "30 keystrokes in an 8 MB file peaked at {} bytes", stats.peak_extra);
    let (_, idle) = measure(|| (0..30).for_each(|_| h.frame(vec![])));
    assert!(idle.peak_extra < 512 * 1024, "idle frames peaked at {} bytes", idle.peak_extra);
}

fn run_window_frame(
    ctx: &Context,
    window: &mut crate::window::EditorWindow,
    settings: &mut app_io::Settings,
    time: f64,
    events: Vec<Event>,
) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
        time: Some(time),
        events,
        focused: true,
        ..Default::default()
    };
    let mut spawn = Vec::new();
    let mut sh = crate::shared::Shared {
        settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let mut out = ctx.run_ui(input, |ui| window.ui(ui, &mut sh));
    out.textures_delta.clear();
}

#[test]
fn large_view_row_cache_hits_stays_bounded_and_evicts_in_background() {
    let _serial = serial();
    formats::registry::set_disabled([]);
    let big_json = "{\"key\": 123, \"label\": \"value\"}\n".repeat(2500);
    assert!(big_json.len() > crate::tab::LARGE_FILE_BYTES);

    let mut window = crate::window::EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [900.0, 600.0]));
    let mut tab0 = Tab::untitled(1);
    tab0.format = formats::registry::by_id("json").unwrap();
    tab0.replace_text(&big_json);
    assert!(tab0.is_large());
    let mut tab1 = Tab::untitled(2);
    tab1.replace_text("small second tab\n");
    window.tabs = vec![tab0, tab1];
    window.active = 0;

    let ctx = Context::default();
    let mut settings = app_io::Settings::default();
    run_window_frame(&ctx, &mut window, &mut settings, 0.1, vec![]);
    run_window_frame(&ctx, &mut window, &mut settings, 0.2, vec![]);

    let cached = window.tabs[0].view.row_cache_len();
    assert!(cached > 0 && cached <= 64, "row cache must be populated and strictly bounded: {cached}");
    let line0 = window.tabs[0].view.cached_galley_for_line(0).expect("line 0 cached");

    // Idle & pointer-hover frames reuse the exact same Arc<Galley> without re-lexing or re-laying-out.
    run_window_frame(&ctx, &mut window, &mut settings, 0.3, vec![Event::PointerMoved(Pos2::new(300.0, 200.0))]);
    let line0_again = window.tabs[0].view.cached_galley_for_line(0).expect("line 0 still cached");
    assert!(std::sync::Arc::ptr_eq(&line0, &line0_again), "unchanged visible row must reuse cached Arc<Galley>");

    // Moving the large tab to the background drops its row cache.
    let _ = memtrim::take_requested();
    window.active = 1;
    run_window_frame(&ctx, &mut window, &mut settings, 0.4, vec![]);
    assert_eq!(window.tabs[0].view.row_cache_len(), 0, "background large tab must evict its row cache");
    assert!(memtrim::take_requested(), "evicting large_view row cache must feed memtrim");
}

#[test]
fn active_tab_evicts_editor_caches_behind_preview_and_page_tabs() {
    let _serial = serial();
    formats::registry::set_disabled([]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.json");
    let json = format!("{{\n{}\"end\": true\n}}\n", "\"item\": [1, 2, 3],\n".repeat(400));
    std::fs::write(&path, &json).unwrap();

    let mut window = crate::window::EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [900.0, 600.0]));
    let mut tab = Tab::open(&path, 1).unwrap();
    tab.view_mode = app_io::editor_settings::ViewMode::Edit;
    tab.replace_text(&format!("{json}\n")); // makes tab dirty so diff_cache populates
    window.tabs = vec![tab];
    window.active = 0;

    let ctx = Context::default();
    let mut settings = app_io::Settings::default();
    run_window_frame(&ctx, &mut window, &mut settings, 0.1, vec![]);
    assert!(window.tabs[0].layout_cache.is_some(), "Edit mode caches layout");
    assert!(window.tabs[0].diff_cache.is_some(), "Edit mode caches gutter diff marks");

    // Switching active tab to full Preview evicts editor caches and requests memtrim.
    let _ = memtrim::take_requested();
    window.tabs[0].view_mode = app_io::editor_settings::ViewMode::Preview;
    run_window_frame(&ctx, &mut window, &mut settings, 0.2, vec![]);
    assert!(window.tabs[0].layout_cache.is_none(), "Preview mode must evict active layout_cache");
    assert!(window.tabs[0].diff_cache.is_none(), "Preview mode must evict active diff_cache");
    assert!(window.tabs[0].git_head.is_none(), "Preview mode must evict active git_head");
    assert!(memtrim::take_requested(), "evicting active editor caches behind Preview must request memtrim");

    // Returning to Edit mode rebuilds the layout cache cleanly.
    window.tabs[0].view_mode = app_io::editor_settings::ViewMode::Edit;
    run_window_frame(&ctx, &mut window, &mut settings, 0.3, vec![]);
    assert!(window.tabs[0].layout_cache.is_some());

    // Opening a non-document PageTab (Settings) also evicts active tab editor caches.
    let _ = memtrim::take_requested();
    let mut spawn = Vec::new();
    let mut sh = crate::shared::Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    window.debug_run(crate::commands::Command::Settings, &mut sh);
    run_window_frame(&ctx, &mut window, &mut settings, 0.4, vec![]);
    assert!(window.tabs[0].layout_cache.is_none(), "PageTab must evict active layout_cache");
    assert!(window.tabs[0].diff_cache.is_none(), "PageTab must evict active diff_cache");
    assert!(memtrim::take_requested(), "evicting active editor caches behind PageTab must request memtrim");
}
