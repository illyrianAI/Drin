//! What a window keeps in memory for tabs that are in the background, closed, or typed into.

use super::EditorWindow;
use crate::{editor_view, shared::Shared, tab::Tab};
use egui::{text_edit::TextEditState, Context, Event, Pos2, RawInput, Rect, Vec2};

struct Rig {
    ctx: Context,
    window: EditorWindow,
    settings: app_io::Settings,
    time: f64,
}

impl Rig {
    fn new(texts: &[&str]) -> Self {
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [900.0, 600.0]));
        window.tabs.clear();
        for (i, t) in texts.iter().enumerate() {
            let mut tab = Tab::untitled(i as u32 + 1);
            tab.replace_text(t);
            window.tabs.push(tab);
        }
        Self { ctx: Context::default(), window, settings: app_io::Settings::default(), time: 0.0 }
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 2.0; // each frame is "later" than egui's undo grouping time (1 s)
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            time: Some(self.time),
            events,
            focused: true,
            ..Default::default()
        };
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut self.settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let window = &mut self.window;
        let mut out = self.ctx.run_ui(input, |ui| window.ui(ui, &mut sh));
        out.textures_delta.clear();
    }
}

fn doc(kb: usize) -> String {
    "some words on a line\n".repeat(kb * 1024 / 21)
}

#[test]
fn a_tab_in_the_background_keeps_no_laid_out_text() {
    let _serial = perfkit::serial();
    let (a, b) = (doc(30), doc(30));
    let mut rig = Rig::new(&[&a, &b]);
    rig.window.active = 0;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].layout_cache.is_some(), "the shown tab is cached");
    rig.window.active = 1;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].layout_cache.is_none(), "leaving a tab frees its galley");
    assert!(rig.window.tabs[1].layout_cache.is_some());
    rig.window.active = 0;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].layout_cache.is_some(), "coming back rebuilds it");
    assert!(rig.window.tabs[1].layout_cache.is_none());
}

#[test]
fn closing_a_tab_forgets_its_text_widget_state() {
    let _serial = perfkit::serial();
    let (a, b) = (doc(2), doc(2));
    let mut rig = Rig::new(&[&a, &b]);
    rig.frame(vec![]);
    let uid = rig.window.tabs[1].uid;
    rig.window.active = 1;
    rig.frame(vec![]);
    assert!(TextEditState::load(&rig.ctx, editor_view::widget_id(uid)).is_some(), "the widget stored state");
    rig.window.request_close_tab(1);
    assert!(rig.window.prompt.is_some() || rig.window.tabs.len() == 1);
    rig.window.prompt = None;
    rig.window.tabs[1].doc.mark_saved();
    rig.window.request_close_tab(1);
    assert_eq!(rig.window.tabs.len(), 1);
    rig.frame(vec![]);
    assert!(TextEditState::load(&rig.ctx, editor_view::widget_id(uid)).is_none(), "the state was dropped");
}

#[test]
fn typing_does_not_pile_up_egui_undo_snapshots_of_the_whole_text() {
    let _serial = perfkit::serial();
    let text = doc(20);
    let mut rig = Rig::new(&[&text]);
    rig.frame(vec![]);
    let id = editor_view::widget_id(rig.window.tabs[0].uid);
    // Focus the editor, then type; every keystroke happens "later" than egui's undo grouping time.
    rig.frame(vec![
        Event::PointerMoved(Pos2::new(300.0, 100.0)),
        Event::PointerButton {
            pos: Pos2::new(300.0, 100.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    for _ in 0..25 {
        rig.frame(vec![Event::Text("x".into())]);
    }
    assert!(rig.window.tabs[0].is_dirty(), "the typing reached the document");
    let state = TextEditState::load(&rig.ctx, id).expect("editor state");
    let undoer = state.undoer();
    let current = (egui::text::CCursorRange::default(), rig.window.tabs[0].text().into_owned());
    assert!(!undoer.has_undo(&current), "egui holds undo snapshots although the app never uses them");
}

#[test]
fn a_tab_that_outgrows_the_widget_drops_the_widget_state() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(&[&doc(2)]);
    rig.frame(vec![]);
    let uid = rig.window.tabs[0].uid;
    assert!(TextEditState::load(&rig.ctx, editor_view::widget_id(uid)).is_some());
    rig.window.tabs[0].replace_text(&doc(60));
    assert!(rig.window.tabs[0].is_large());
    rig.frame(vec![]);
    assert!(TextEditState::load(&rig.ctx, editor_view::widget_id(uid)).is_none());
}

#[test]
fn split_editor_keeps_second_visible_tab_laid_out() {
    let _serial = perfkit::serial();
    let (a, b, c) = (doc(30), doc(30), doc(30));
    let mut rig = Rig::new(&[&a, &b, &c]);
    rig.window.active = 0;
    rig.window.split_editor = true;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].layout_cache.is_some(), "active tab is cached");
    assert!(rig.window.tabs[1].layout_cache.is_some(), "visible split tab stays cached");
    assert!(rig.window.tabs[2].layout_cache.is_none(), "background tab is evicted");
}

#[test]
fn closing_a_markdown_tab_resets_font_atlas_drops_preview_state_and_requests_memtrim() {
    let _serial = perfkit::serial();
    formats::registry::set_disabled([]);
    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("notes.md");
    let mut md = String::from("# Heading 1\n## Heading 2\n### Heading 3\n#### Heading 4\n\n");
    for i in 0..350 {
        use std::fmt::Write;
        writeln!(md, "- item {i} with `inline_code` and **bold** text\n\n```rust\nlet x_{i} = {i};\n```\n").unwrap();
    }
    assert!(md.len() < crate::tab::LARGE_FILE_BYTES, "regression targets <48 KiB markdown files");
    std::fs::write(&md_path, &md).unwrap();

    let mut rig = Rig::new(&[""]);
    let mut pixels = vec![[0u8; 4]; 900 * 600];
    let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Bgra).with_caching(false);
    let mut render_frame = |rig: &mut Rig, renderer: &mut softrender::EguiSoftwareRender| {
        rig.time += 2.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            time: Some(rig.time),
            focused: true,
            ..Default::default()
        };
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut rig.settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let window = &mut rig.window;
        let mut out = rig.ctx.run_ui(input, |ui| window.ui(ui, &mut sh));
        let primitives = rig.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        renderer.render(
            &mut softrender::BufferMutRef::new(&mut pixels, 900, 600),
            &primitives,
            &out.textures_delta,
            out.pixels_per_point,
        );
        out.textures_delta.clear();
    };

    // Baseline idle frame before opening Markdown.
    render_frame(&mut rig, &mut renderer);
    let base_flip = rig.ctx.fonts(|f| f.definitions().font_data.get("Inter").map(|d| d.tweak.y_offset_factor));

    // Open the Markdown file in tab 1 and render its preview.
    let mut md_tab = Tab::open(&md_path, 2).unwrap();
    md_tab.view_mode = app_io::editor_settings::ViewMode::Split;
    let md_uid = md_tab.uid;
    rig.window.tabs.push(md_tab);
    rig.window.active = 1;
    render_frame(&mut rig, &mut renderer);
    render_frame(&mut rig, &mut renderer);

    assert_eq!(rig.window.preview.markdown_key().map(|(u, _)| u), Some(md_uid));
    let scroll_id = crate::preview::PreviewRenderer::markdown_scroll_id(&rig.ctx, md_uid)
        .expect("markdown ScrollArea id stored while open");
    assert!(egui::scroll_area::State::load(&rig.ctx, scroll_id).is_some());
    let md_atlas_pixels = rig.ctx.fonts(|f| f.image().size.iter().product::<usize>());

    // Close the Markdown tab and let the window render back to the empty untitled tab.
    let _ = memtrim::take_requested();
    rig.window.request_close_tab(1);
    assert_eq!(rig.window.tabs.len(), 1);
    assert!(memtrim::take_requested(), "closing a small .md tab must schedule memtrim");
    assert!(rig.window.preview.markdown_key().is_none(), "closed tab's parsed markdown dropped immediately");

    render_frame(&mut rig, &mut renderer);
    render_frame(&mut rig, &mut renderer);
    renderer.trim_scratch();
    memtrim::trim();

    assert!(
        egui::scroll_area::State::load(&rig.ctx, scroll_id).is_none(),
        "closed markdown ScrollArea state must be forgotten"
    );
    let after_flip = rig.ctx.fonts(|f| f.definitions().font_data.get("Inter").map(|d| d.tweak.y_offset_factor));
    assert_ne!(after_flip, base_flip, "leaving Markdown preview must reset the font atlas once");
    let after_atlas_pixels = rig.ctx.fonts(|f| f.image().size.iter().product::<usize>());
    eprintln!(
        "markdown close atlas pixels: open={md_atlas_pixels} ({:.1} KiB), after_close={after_atlas_pixels} ({:.1} KiB)",
        (md_atlas_pixels * 4) as f64 / 1024.0,
        (after_atlas_pixels * 4) as f64 / 1024.0
    );
    assert!(
        after_atlas_pixels <= md_atlas_pixels,
        "font atlas should not remain bloated after closing Markdown: {after_atlas_pixels} > {md_atlas_pixels}"
    );
    // Settled frames afterwards must NOT keep resetting the font atlas.
    render_frame(&mut rig, &mut renderer);
    let settled_flip = rig.ctx.fonts(|f| f.definitions().font_data.get("Inter").map(|d| d.tweak.y_offset_factor));
    assert_eq!(settled_flip, after_flip, "font atlas reset must only happen once");
}

#[test]
fn switching_tabs_requests_memtrim_and_shrinking_a_tab_shrinks_its_mirror_buffer() {
    let _serial = perfkit::serial();
    let (a, b) = (doc(30), doc(2));
    let mut rig = Rig::new(&[&a, &b]);
    rig.window.active = 0;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].layout_cache.is_some());

    let _ = memtrim::take_requested();
    rig.window.active = 1;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].layout_cache.is_none());
    assert!(memtrim::take_requested(), "evicting a laid-out background tab must request memtrim");

    // Replacing a 30 KiB tab with a tiny string shrinks its mirror buffer capacity rather than pinning 30 KiB.
    assert!(rig.window.tabs[0].buffer.capacity() >= 20_000);
    rig.window.tabs[0].replace_text("tiny");
    assert!(
        rig.window.tabs[0].buffer.capacity() <= 8192,
        "oversized mirror buffer should shrink: {}",
        rig.window.tabs[0].buffer.capacity()
    );
}

#[test]
fn hiding_or_backgrounding_preview_releases_cached_table_rows_while_keeping_filter_and_sort() {
    let _serial = perfkit::serial();
    formats::registry::set_disabled([]);
    let mut csv = String::from("name,score\n");
    for i in 0..500 {
        use std::fmt::Write;
        writeln!(csv, "row-{i},{i}").unwrap();
    }
    let mut rig = Rig::new(&[&csv, "other"]);
    rig.window.tabs[0].format = formats::registry::by_id("csv").unwrap();
    rig.window.tabs[0].view_mode = app_io::editor_settings::ViewMode::Split;
    let uid = rig.window.tabs[0].uid;

    // Seed a filter & sort so visible_rows is populated when CSV preview renders.
    crate::preview::seed_table_filter_and_sort(&rig.ctx, uid, "row-", (1, false));
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].has_preview_cache());
    assert!(crate::preview::table_has_visible_rows(&rig.ctx, uid));

    // Hiding preview (Edit mode) drops both the tab preview cache and derived table visible_rows.
    rig.window.tabs[0].view_mode = app_io::editor_settings::ViewMode::Edit;
    rig.frame(vec![]);
    assert!(!rig.window.tabs[0].has_preview_cache(), "hiding preview drops tab preview cache");
    assert!(!crate::preview::table_has_visible_rows(&rig.ctx, uid), "hiding preview releases derived visible_rows");

    // Re-enable preview (rebuilds visible_rows from preserved filter/sort), then move tab to background.
    rig.window.tabs[0].view_mode = app_io::editor_settings::ViewMode::Split;
    rig.frame(vec![]);
    assert!(rig.window.tabs[0].has_preview_cache());
    assert!(crate::preview::table_has_visible_rows(&rig.ctx, uid));
    rig.window.active = 1;
    rig.frame(vec![]);
    assert!(!rig.window.tabs[0].has_preview_cache(), "backgrounding tab drops tab preview cache");
    assert!(!crate::preview::table_has_visible_rows(&rig.ctx, uid), "backgrounding tab releases derived visible_rows");
}

#[test]
fn switching_to_the_other_split_editor_releases_the_preview_slot() {
    let _serial = perfkit::serial();
    formats::registry::set_disabled([]);
    let json = perfkit::data::json(100 * 1024);
    let mut rig = Rig::new(&[&json, &json]);
    rig.window.split_editor = true;
    for tab in &mut rig.window.tabs {
        tab.format = formats::registry::by_id("json").unwrap();
        tab.view_mode = app_io::editor_settings::ViewMode::Split;
        tab.settle_for_test();
    }
    let first = &mut rig.window.tabs[0];
    assert!(first.preview_background(&rig.ctx).is_err());
    assert!(first.has_preview_cache());
    rig.window.active = 1;
    rig.frame(vec![]);
    assert!(!rig.window.tabs[0].has_preview_cache());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !rig.window.tab().preview_is_current() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(2));
        rig.frame(vec![]);
    }
    assert!(rig.window.tab().preview_is_current());
}
