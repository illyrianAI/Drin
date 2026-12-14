//! Idle behaviour: with the pointer parked and no input, the window must stop requesting immediate repaints.

use crate::{shared::Shared, window::EditorWindow};
use app_shell::WindowSpec;
use egui::{Context, Event, Pos2, RawInput, Rect, Vec2, ViewportId};
use std::time::Duration;

const FRAME_DT: f64 = 1.0 / 60.0;

struct Rig {
    ctx: Context,
    window: EditorWindow,
    settings: app_io::Settings,
    time: f64,
    /// Whether the OS window has focus (a window in the background must not wake up for cosmetic reasons).
    focused: bool,
}

impl Rig {
    fn new(text: &str) -> Self {
        let mut window = EditorWindow::new(1, true, WindowSpec::new("t", "a", [900.0, 600.0]));
        window.tabs[0].replace_text(text);
        Self { ctx: Context::default(), window, settings: app_io::Settings::default(), time: 0.0, focused: true }
    }

    /// Runs one frame; returns the repaint delay egui reported.
    fn frame(&mut self, events: Vec<Event>) -> Duration {
        self.time += FRAME_DT;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            time: Some(self.time),
            events,
            focused: self.focused,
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
        out.viewport_output.get(&ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay)
    }

    /// Frames until egui stops asking to repaint right away (delay above 100 ms); None if it never does.
    fn frames_until_idle(&mut self, pointer: Option<Pos2>, max: usize) -> Option<usize> {
        let mut events = pointer.map(|p| vec![Event::PointerMoved(p)]).unwrap_or_default();
        let mut calm = 0;
        for i in 0..max {
            let delay = self.frame(std::mem::take(&mut events));
            calm = if delay > Duration::from_millis(100) { calm + 1 } else { 0 };
            if calm >= 5 {
                return Some(i);
            }
        }
        None
    }
}

fn big_text() -> String {
    "some line of text for the editor\n".repeat(4000) // > LARGE_FILE_BYTES
}

#[test]
fn a_small_window_settles_with_no_input() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new("hello\n");
    assert!(rig.frames_until_idle(None, 200).is_some(), "never reached idle");
}

#[test]
fn a_large_document_window_settles_with_no_input() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(&big_text());
    assert!(rig.window.tab().is_large());
    assert!(rig.frames_until_idle(None, 300).is_some(), "the rope editor keeps asking for repaints");
}

#[test]
fn a_parked_pointer_over_every_region_does_not_cause_endless_repainting() {
    let _serial = perfkit::serial();
    for (name, text) in [("small", "hello\n".to_owned()), ("large", big_text())] {
        for (region, pos) in [
            ("editor", Pos2::new(300.0, 200.0)),
            ("gutter", Pos2::new(20.0, 200.0)),
            ("status bar", Pos2::new(60.0, 590.0)),
            ("menu bar", Pos2::new(40.0, 15.0)),
            ("scrollbar edge", Pos2::new(895.0, 300.0)),
        ] {
            let mut rig = Rig::new(&text);
            let settled = rig.frames_until_idle(Some(pos), 400);
            assert!(settled.is_some(), "{name} document, pointer over {region}: repaint requested every frame");
        }
    }
}

fn click_editor(rig: &mut Rig) {
    let click = |pressed| Event::PointerButton {
        pos: Pos2::new(300.0, 200.0),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    rig.frame(vec![Event::PointerMoved(Pos2::new(300.0, 200.0))]);
    rig.frame(vec![click(true)]);
    rig.frame(vec![click(false)]);
}

/// Where the repaint requests of the last frame came from (`file:line`), as egui recorded them.
fn causes(rig: &Rig) -> Vec<String> {
    rig.ctx.repaint_causes().iter().map(|c| format!("{}:{}", c.file, c.line)).collect()
}

#[test]
fn a_focused_editor_asks_for_no_caret_blink_repaints() {
    let _serial = perfkit::serial();
    for text in ["hello\n".to_owned(), big_text()] {
        let mut rig = Rig::new(&text);
        rig.frames_until_idle(None, 100);
        click_editor(&mut rig);
        assert!(rig.frames_until_idle(None, 400).is_some(), "a focused editor must reach idle");
        rig.frame(vec![]);
        let from = causes(&rig);
        assert!(!from.iter().any(|c| c.contains("large_view.rs")), "the editor requests repaints on its own: {from:?}");
    }
}

#[test]
fn a_window_in_the_background_requests_no_repaints_for_the_status_readout() {
    let _serial = perfkit::serial();
    for text in ["hello\n".to_owned(), big_text()] {
        let mut rig = Rig::new(&text);
        rig.frames_until_idle(None, 100);
        click_editor(&mut rig);
        rig.focused = false;
        assert!(rig.frames_until_idle(None, 400).is_some());
        rig.frame(vec![]);
        let from = causes(&rig);
        let in_frame = |v: &[String]| v.iter().filter(|c| c.contains("ui_frame.rs")).count();
        // The one remaining request is the slow (10 s) check for files changed by other programs.
        assert!(in_frame(&from) <= 1 && !from.iter().any(|c| c.contains("large_view.rs")), "{from:?}");
    }
}

#[test]
fn disabling_resource_usage_stops_status_bar_refresh_repaints() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new("hello\n");
    rig.settings.show_resource_usage = false;
    assert!(rig.frames_until_idle(None, 200).is_some());
    rig.frame(vec![]);
    let ui_frame_causes: Vec<_> = causes(&rig).into_iter().filter(|c| c.contains("ui_frame.rs")).collect();
    // Only the slow (10 s) disk-change check may schedule a background repaint.
    assert!(ui_frame_causes.len() <= 1, "unexpected ui_frame repaint causes: {ui_frame_causes:?}");
}

/// Reported: a 268 MB file with the caret near line 1.29 million used ~100% CPU while idle. At that depth the scroll
/// offset (~28 million px) exceeds what f32 can represent exactly, which could make the view re-scroll every frame.
#[test]
fn a_huge_document_scrolled_to_its_end_settles() {
    let _serial = perfkit::serial();
    let text = "x\n".repeat(1_300_000); // 1.3 M lines, 2.6 MB: depth is what matters, not bytes
    let mut rig = Rig::new(&text);
    assert!(rig.window.tab().is_large());
    let end = rig.window.tab().doc.buffer().len() - 1;
    rig.window.tabs[0].pending_select = Some(end..end);
    let settled = rig.frames_until_idle(None, 600);
    assert!(settled.is_some(), "the view keeps requesting repaints when scrolled 1.3 M lines deep");
}

#[test]
fn the_whole_app_goes_idle_with_an_empty_window() {
    use app_shell::Host;
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", dir.path());
    std::fs::create_dir_all(dir.path().join("drin")).unwrap();
    std::fs::write(dir.path().join("drin/settings.json"), r#"{"show_sidebar":true,"dark_mode":false}"#).unwrap();
    let mut app = crate::app::DrinApp::with_options(app_io::Session::default(), crate::Options::default());
    let key = app.initial_windows()[0].0;
    let ctx = Context::default();
    let mut delays = Vec::new();
    for i in 0..120 {
        let events = if i == 3 { vec![Event::PointerMoved(Pos2::new(480.0, 100.0))] } else { Vec::new() };
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            time: Some(f64::from(i) * FRAME_DT),
            focused: true,
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.ui(key, ui));
        out.textures_delta.clear();
        let _ = app.after_frame(key, &ctx);
        delays.push(out.viewport_output.get(&ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay));
    }
    let busy = delays.iter().skip(60).filter(|d| **d < Duration::from_millis(100)).count();
    assert_eq!(busy, 0, "still asking for immediate repaints after 60 frames: {:?}", &delays[100..110]);
}

#[test]
fn an_untitled_window_does_not_schedule_disk_polling_repaints() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new("hello\n");
    rig.settings.show_resource_usage = false;
    assert!(rig.frames_until_idle(None, 200).is_some());
    let delay = rig.frame(vec![]);
    assert_eq!(delay, Duration::MAX, "untitled tabs have no disk file to poll: {delay:?}");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.txt");
    std::fs::write(&path, "hello\n").unwrap();
    rig.window.tabs[0] = crate::tab::Tab::open(&path, 1).unwrap();
    assert!(rig.frames_until_idle(None, 200).is_some());
    let file_delay = rig.frame(vec![]);
    assert!(file_delay <= crate::window::POLL_FOCUSED, "disk-backed tab must keep polling: {file_delay:?}");
}

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
#[test]
fn source_control_sidebar_settles_with_no_periodic_polling_timers() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new("hello\n");
    rig.settings.show_resource_usage = false;
    rig.settings.show_sidebar = true;
    let head = "a".repeat(40);
    rig.window.seed_source_control_for_idle_test(
        dir.path(),
        git_companion::Status {
            repository: serde_json::from_str(r#"{"worktree":[0,0],"git_dir":[0,0],"common_dir":[0,0]}"#).unwrap(),
            worktree_root: dir.path().to_owned(),
            merge: None,
            branch: "main".into(),
            ahead: 0,
            behind: 0,
            head: Some(head.clone()),
            changes: Vec::new(),
            truncated: false,
        },
        vec![git_companion::Commit {
            id: head,
            parents: Vec::new(),
            author: "Drin Test".into(),
            date: "2026-12-01".into(),
            summary: "Seed commit".into(),
            refs: Vec::new(),
        }],
    );
    assert!(rig.frames_until_idle(None, 200).is_some());
    assert_eq!(rig.frame(vec![]), Duration::MAX, "Source Control must not schedule blind periodic timers");
}

#[test]
fn scrolling_without_visible_consumer_requests_no_visible_change_repaint() {
    let _serial = perfkit::serial();
    let small = "some line of text for scrolling\n".repeat(200);
    for (name, text) in [("small", small), ("large", big_text())] {
        let mut rig = Rig::new(&text);
        rig.settings.show_resource_usage = false;
        assert!(rig.frames_until_idle(None, 200).is_some());

        let before = rig.window.tabs[0].visible.clone();
        if rig.window.tabs[0].is_large() {
            rig.window.tabs[0].view.offset.y += 240.0;
        } else {
            rig.window.tabs[0].editor_scroll.y += 240.0;
        }
        rig.frame(vec![]);
        assert_ne!(rig.window.tabs[0].visible, before, "{name}: scroll must still update tab.visible");
        // egui exposes repaint causes queued during a frame after the following `begin_pass`.
        rig.frame(vec![]);
        let from = causes(&rig);
        assert!(
            !from
                .iter()
                .any(|c| c.contains("editor_view.rs") || c.contains("large_view.rs") || c.contains("tab/mod.rs")),
            "{name}: scrolling without Find/Preview/Spelling must not request a visible-range repaint: {from:?}"
        );

        // With Find visible (an active visible-range consumer), changing the visible range MUST request a repaint.
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut rig.settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        rig.window.debug_run(crate::commands::Command::Find, &mut sh);
        assert!(rig.frames_until_idle(None, 200).is_some());
        let before_find = rig.window.tabs[0].visible.clone();
        if rig.window.tabs[0].is_large() {
            rig.window.tabs[0].view.offset.y += 240.0;
        } else {
            rig.window.tabs[0].editor_scroll.y += 240.0;
        }
        let delay = rig.frame(vec![]);
        assert_ne!(rig.window.tabs[0].visible, before_find);
        assert_eq!(delay, Duration::ZERO, "{name}: Find visible must request an immediate repaint on visible change");
        rig.frame(vec![]);
        let from_find = causes(&rig);
        assert!(
            from_find.iter().any(|c| c.contains("editor_view.rs") || c.contains("large_view.rs")),
            "{name}: scrolling with Find visible must repaint for visible-range highlights: {from_find:?}"
        );
    }
}

#[test]
fn disk_polling_skips_background_tabs_while_focused_polls_on_activation_and_stops_when_unpollable() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path_a = dir.path().join("a.txt");
    let path_b = dir.path().join("b.txt");
    std::fs::write(&path_a, "alpha\n").unwrap();
    std::fs::write(&path_b, "beta\n").unwrap();

    let mut rig = Rig::new("");
    rig.settings.show_resource_usage = false;
    rig.window.tabs = vec![crate::tab::Tab::open(&path_a, 1).unwrap(), crate::tab::Tab::open(&path_b, 2).unwrap()];
    rig.window.active = 0;
    // Dirty background tab so external modification sets `external = Some(Modified)` synchronously.
    rig.window.tabs[1].replace_text("beta edited locally\n");
    assert!(rig.frames_until_idle(None, 200).is_some());

    // Modify background file `b.txt` (changing size so FileStamp changes immediately).
    std::fs::write(&path_b, "beta changed on disk with more bytes\n").unwrap();
    rig.window.force_disk_poll_due_for_test();
    let delay = rig.frame(vec![]);
    assert!(delay <= crate::window::POLL_FOCUSED);
    assert!(
        rig.window.tabs[1].external.is_none(),
        "focused 2 s tick must only poll visible tabs, not unviewed background tabs"
    );

    // Switching to tab 1 polls it immediately on activation.
    rig.window.active = 1;
    rig.frame(vec![]);
    assert_eq!(
        rig.window.tabs[1].external,
        Some(app_io::ExternalChange::Modified),
        "activating a background tab must poll it for external changes immediately"
    );

    // Once no tab is pollable (tab 0 detached, tab 1 already flagged external), disk-poll repaints stop.
    rig.window.tabs[0].detached = true;
    assert!(rig.frames_until_idle(None, 200).is_some());
    assert_eq!(
        rig.frame(vec![]),
        Duration::MAX,
        "window with no pollable tabs must not schedule disk-polling repaints"
    );
}

#[cfg(all(not(target_os = "android"), feature = "agent"))]
#[test]
fn agent_secondary_sidebar_settles_with_no_idle_repaints() {
    let _serial = perfkit::serial();
    #[cfg(feature = "plugins")]
    struct RuntimeReset;
    #[cfg(feature = "plugins")]
    impl Drop for RuntimeReset {
        fn drop(&mut self) {
            crate::ext::set_runtime(None);
        }
    }
    #[cfg(feature = "plugins")]
    let _dir = tempfile::tempdir().unwrap();
    #[cfg(feature = "plugins")]
    let _reset = {
        let rt = extensions::Runtime::start(extensions::StartOptions {
            root: Some(_dir.path().to_path_buf()),
            ..Default::default()
        });
        crate::ext::set_runtime(Some(rt));
        RuntimeReset
    };
    let mut rig = Rig::new("Hello from Drin\n");
    rig.settings.show_resource_usage = false;
    rig.settings.set_builtin_enabled("drin.agent", true);
    assert!(
        !crate::builtins::agent_enabled(&rig.settings),
        "drin.agent is locked disabled and must stay inactive even if set_builtin_enabled is called"
    );
    rig.settings.show_secondary_sidebar = true;
    let settled = rig.frames_until_idle(None, 200);
    assert!(settled.is_some(), "secondary sidebar must settle without endless repaints when agent is locked disabled");
    assert_eq!(rig.frame(vec![]), Duration::MAX, "idle secondary sidebar must not schedule timer repaints");
}
