//! Repeating a user action must not make memory grow: each action is cycled many times after a warm-up and the heap
//! kept at the end may not exceed the heap kept before by more than a small allowance.

use crate::{commands::Command, shared::Shared, theme, window::EditorWindow};
use egui::{Context, Event, Pos2, RawInput, Rect, Vec2};
use perfkit::{measure, serial};

const ALLOWANCE: usize = 768 * 1024;

struct Rig {
    ctx: Context,
    window: EditorWindow,
    settings: app_io::Settings,
    size: Vec2,
    time: f64,
}

impl Rig {
    fn new(text: &str, format: &str) -> Self {
        formats::registry::set_disabled([]);
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [900.0, 600.0]));
        window.tabs[0].format = formats::registry::by_id(format).unwrap();
        window.tabs[0].replace_text(text);
        let settings = app_io::Settings::default();
        let ctx = Context::default();
        theme::apply(&ctx, &settings);
        Self { ctx, window, settings, size: Vec2::new(900.0, 600.0), time: 0.0 }
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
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

    fn run(&mut self, command: Command) {
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut self.settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        self.window.debug_run(command, &mut sh);
        self.frame(vec![]);
        self.frame(vec![]);
    }
}

fn doc() -> String {
    "{\"key\": \"The quick brown fox\", \"n\": [1, 2, 3]}\n".repeat(400)
}

/// Runs `cycle` until caches are warm (a first batch may legitimately fill them), then measures a second batch:
/// in the steady state the heap kept by 10 more cycles must stay flat.
fn assert_flat(name: &str, rig: &mut Rig, mut cycle: impl FnMut(&mut Rig)) {
    let _serial = serial();
    for _ in 0..20 {
        cycle(rig);
    }
    let ((), stats) = measure(|| {
        for _ in 0..10 {
            cycle(rig);
        }
    });
    assert!(
        stats.retained <= ALLOWANCE,
        "{name}: 10 steady-state cycles kept {} bytes (allowed {ALLOWANCE})",
        stats.retained
    );
}

#[test]
fn view_toggles_do_not_leak() {
    for (name, command, text, format) in [
        ("theme", Command::ToggleTheme, doc(), "json"),
        ("word wrap", Command::ToggleWrap, doc(), "json"),
        ("line numbers", Command::ToggleLineNumbers, doc(), "json"),
        ("preview pane", Command::TogglePreview, doc(), "json"),
        ("preview pane (markdown)", Command::TogglePreview, "# T\n\ntext *x*\n".repeat(300), "markdown"),
        ("sidebar", Command::ToggleSidebar, doc(), "json"),
        ("focus mode", Command::ToggleFocus, doc(), "json"),
    ] {
        let mut rig = Rig::new(&text, format);
        assert_flat(name, &mut rig, |r| {
            r.run(command);
            r.run(command);
        });
    }
}

#[test]
fn tabs_opened_and_closed_do_not_leak() {
    let mut rig = Rig::new(&doc(), "json");
    assert_flat("new tab + close tab", &mut rig, |r| {
        r.run(Command::NewTab);
        r.run(Command::CloseTab);
    });
}

#[test]
fn the_find_bar_opened_typed_into_and_closed_does_not_leak() {
    let mut rig = Rig::new(&doc(), "json");
    assert_flat("find bar", &mut rig, |r| {
        r.run(Command::Find);
        r.frame(vec![Event::Text("quick".into())]);
        r.run(Command::FindNext);
        r.frame(vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    });
}

#[test]
fn resizing_the_window_does_not_leak() {
    let mut rig = Rig::new(&doc(), "json");
    // Measure resizing a settled editor, not the unrelated one-time transition from
    // plain typing layout to syntax highlighting when the wall-clock debounce expires.
    rig.window.tab_mut().settle_for_test();
    let mut wide = false;
    assert_flat("resize", &mut rig, |r| {
        wide = !wide;
        r.size = if wide { Vec2::new(1200.0, 800.0) } else { Vec2::new(700.0, 500.0) };
        r.frame(vec![]);
        r.frame(vec![]);
    });
}

#[test]
fn format_minify_undo_redo_do_not_leak() {
    let mut rig = Rig::new(&doc().replace('\n', " "), "json");
    assert_flat("format / minify / undo / redo", &mut rig, |r| {
        r.run(Command::FormatDoc);
        r.run(Command::MinifyDoc);
        r.run(Command::Undo);
        r.run(Command::Redo);
        r.run(Command::Undo);
        r.run(Command::Undo);
    });
}

#[test]
fn zooming_with_text_in_every_editor_kind_does_not_leak() {
    for (name, text) in [("small", doc()), ("large", doc().repeat(3))] {
        let mut rig = Rig::new(&text, "json");
        assert_flat(name, &mut rig, |r| {
            for _ in 0..3 {
                r.run(Command::ZoomIn);
                theme::apply(&r.ctx, &r.settings);
                theme::reset_font_atlas(&r.ctx);
            }
            for _ in 0..3 {
                r.run(Command::ZoomOut);
                theme::apply(&r.ctx, &r.settings);
                theme::reset_font_atlas(&r.ctx);
            }
        });
    }
}
