//! Hostile-input boundary security tests, edge-case stability, churn-to-idle settling,
//! and background worker cancellation/staleness guarantees inside `app-ui`.

use crate::{
    actions::Action,
    app::{window_spec, DrinApp},
    builtins,
    commands::Command,
    journal::Journal,
    panels::find_bar::Count,
    shared::Shared,
    tab::{Tab, LARGE_FILE_BYTES},
    theme,
    window::EditorWindow,
};
use app_io::{
    instance::{Instance, OpenRequest, Startup},
    recovery::Recovery,
    store::JsonStore,
    Session, Settings,
};
use app_shell::{Host, Request};
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, ViewportId};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

struct RegistryGuard;

impl Drop for RegistryGuard {
    fn drop(&mut self) {
        formats::registry::set_disabled([]);
        doc_codecs::set_enabled(false, false);
    }
}

fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn hostile_settings_session_and_journal_files_fallback_safely_without_losing_valid_siblings() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();

    // Corrupted, truncated, deeply nested, and oversized Settings & Session JSON on disk.
    let deep = format!("{}{}", "[".repeat(512), "]".repeat(512));
    let oversized = format!("{{\"padding\":\"{}\"}}", "x".repeat(app_io::store::MAX_CONFIG_BYTES as usize + 1024));
    let hostile_payloads: [&[u8]; 5] = [
        b"{not valid json!!!",
        b"{\"dark_mode\": true, \"shortcuts\": {\"save\": [\"Ctrl+S",
        deep.as_bytes(),
        oversized.as_bytes(),
        b"\x00\xff\xfe\xfd\x80\x81",
    ];
    for (idx, bytes) in hostile_payloads.iter().enumerate() {
        let s_path = dir.path().join(format!("settings_{idx}.json"));
        let sess_path = dir.path().join(format!("session_{idx}.json"));
        std::fs::write(&s_path, bytes).unwrap();
        std::fs::write(&sess_path, bytes).unwrap();

        let loaded_settings = Settings::load_from(&JsonStore::at(s_path));
        assert_eq!(loaded_settings, Settings::default(), "hostile settings payload #{idx} must fall back to default");
        let loaded_session = Session::load_from(&JsonStore::at(sess_path));
        assert_eq!(loaded_session, Session::default(), "hostile session payload #{idx} must fall back to default");
    }

    // Crash journal with a valid entry alongside corrupt, truncated, and oversized junk files.
    let journal_dir = dir.path().join("journal");
    let store = Recovery::at(journal_dir.clone());
    store.save_with("t1", None, |w| w.write_all(b"precious valid unsaved buffer")).unwrap();
    std::fs::write(journal_dir.join("corrupt.json"), b"{broken").unwrap();
    std::fs::write(journal_dir.join("truncated.buf"), b"\x00\xff\xfe").unwrap();
    std::fs::write(journal_dir.join("t999.meta"), b"{\"id\": \"..").unwrap();
    std::fs::write(journal_dir.join("t888"), vec![b'A'; 1024 * 1024]).unwrap();

    let mut app = DrinApp::test_app();
    app.set_journal_for_test(Journal::new(Some(Recovery::at(journal_dir))));
    app.restore_recovered_for_test();
    assert!(
        app.windows()[0].tabs.iter().any(|t| t.is_dirty() && t.text() == "precious valid unsaved buffer"),
        "corrupt sibling files in recovery dir must never prevent recovering valid unsaved buffers"
    );
}

#[test]
fn clipboard_error_toast_and_hostile_paste_in_small_and_large_editors() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;

    // 1. DrinApp::on_clipboard_error surfaces honest user-facing fallback toast.
    let mut app = DrinApp::test_app();
    app.on_clipboard_error(0);
    assert!(
        app.windows()[0].toast_text().is_some_and(|t| t.contains("clipboard") || t.contains("Clipboard")),
        "on_clipboard_error must surface an actionable toast"
    );

    // 2. Hostile paste (NUL bytes, mixed CRLF/LF/CR, long text) into small editor_view and large_view (>48 KiB).
    let long_tail = "L".repeat(16 * 1024);
    let hostile_paste = format!("head\0mid\r\nline2\rline3\n{long_tail}");
    for initial_size in [64usize, LARGE_FILE_BYTES + 4096] {
        let ctx = Context::default();
        let mut settings = Settings::default();
        theme::apply(&ctx, &settings);
        let mut win = EditorWindow::new(1, true, window_spec(None));
        win.attach_context(&ctx);
        win.tab_mut().replace_text(&"a\n".repeat(initial_size / 2));
        let is_large = win.tab().is_large();
        assert_eq!(is_large, initial_size > LARGE_FILE_BYTES);

        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
        let click_pos = Pos2::new(300.0, 220.0);
        let mut step = |events: Vec<Event>| {
            let mut out = ctx
                .run_ui(RawInput { screen_rect: Some(rect), focused: true, events, ..Default::default() }, |ui| {
                    win.ui(ui, &mut sh)
                });
            out.textures_delta.clear();
        };
        step(Vec::new());
        step(vec![
            Event::PointerMoved(click_pos),
            Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        step(vec![Event::PointerButton {
            pos: click_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        step(vec![Event::Paste(hostile_paste.clone())]);
        step(Vec::new());

        let text = win.tab().text();
        assert!(text.contains("head"), "paste must insert into {} editor", if is_large { "large" } else { "small" });
        assert!(text.contains(&long_tail), "long paste payload must arrive intact");
        assert!(!text.contains("\r\n"), "mixed CRLF must normalize cleanly to LF on paste");
    }
}

#[test]
fn accept_drop_rejects_oversized_relative_multi_dir_and_busy_states() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let sub1 = dir.path().join("d1");
    let sub2 = dir.path().join("d2");
    let file = dir.path().join("valid.txt");
    std::fs::create_dir(&sub1).unwrap();
    std::fs::create_dir(&sub2).unwrap();
    std::fs::write(&file, "ok").unwrap();

    let mut app = DrinApp::test_app();

    // >128 files rejected with toast, nothing queued.
    let too_many: Vec<PathBuf> = (0..129).map(|i| dir.path().join(format!("f{i}.txt"))).collect();
    let _ = app.files_dropped(0, too_many);
    assert!(app.windows()[0].toast_text().is_some(), ">128 files must toast");
    assert!(!app.windows()[0].has_open_jobs_for_test());

    // Relative path rejected with toast.
    app.windows_mut()[0].clear_toast_for_test();
    let _ = app.files_dropped(0, vec![PathBuf::from("relative/secret.txt")]);
    assert!(app.windows()[0].toast_text().is_some(), "relative drop path must toast");
    assert!(!app.windows()[0].has_open_jobs_for_test());

    // Multiple directories rejected with toast, workspace root untouched.
    app.windows_mut()[0].clear_toast_for_test();
    let _ = app.files_dropped(0, vec![sub1.clone(), sub2]);
    assert!(app.windows()[0].toast_text().is_some(), "multi-dir drop must toast");
    assert!(app.settings_mut().workspace_root.is_none());

    // Drop during active drag refused cleanly.
    app.windows_mut()[0].clear_toast_for_test();
    let uid = app.windows()[0].tabs[0].uid;
    app.tab_drag_begin(0, uid);
    let _ = app.files_dropped(0, vec![file.clone()]);
    assert!(app.windows()[0].toast_text().is_some(), "drop during drag must toast");
    assert!(!app.windows()[0].has_open_jobs_for_test());
    let _ = app.tab_drag_end(true, None);

    // Drop during quitting or quit_prompt refused cleanly.
    for (quitting, quit_prompt) in [(true, false), (false, true)] {
        app.windows_mut()[0].clear_toast_for_test();
        app.set_quit_state_for_test(quitting, quit_prompt);
        let _ = app.files_dropped(0, vec![file.clone()]);
        assert!(app.windows()[0].toast_text().is_some(), "drop during quit state must toast");
        assert!(!app.windows()[0].has_open_jobs_for_test());
    }
    app.set_quit_state_for_test(false, false);

    // Single valid directory opens workspace cleanly.
    let reqs = app.files_dropped(0, vec![sub1.clone()]);
    assert!(reqs.contains(&Request::Focus(0)));
    assert_eq!(app.settings_mut().workspace_root.as_deref(), app_io::files::canonicalize_clean(&sub1).ok().as_deref());
}

#[test]
fn single_instance_mailbox_forwards_valid_opens_and_refuses_hostile_or_busy_requests() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let inst_root = dir.path().join("instance");
    let file = dir.path().join("forwarded.txt");
    std::fs::write(&file, "from second process").unwrap();

    let primary = match Instance::start(&inst_root, &OpenRequest::default()).unwrap() {
        Startup::Primary(inst) => inst,
        Startup::Forwarded => panic!("expected primary instance lease"),
    };
    let mut app = DrinApp::test_app();
    app.set_instance(primary);

    // Helper: spawn a forwarding Instance::start while main thread polls DrinApp::poll().
    let forward = |app: &mut DrinApp, req: OpenRequest| -> (Result<Startup, _>, Vec<Request>) {
        let root = inst_root.clone();
        let handle = std::thread::spawn(move || Instance::start(&root, &req));
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !handle.is_finished() {
            assert!(Instant::now() < deadline, "mailbox poll timed out");
            app.reset_instance_poll_for_test();
            let (reqs, _) = app.poll();
            collected.extend(reqs);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.reset_instance_poll_for_test();
        let (reqs, _) = app.poll();
        collected.extend(reqs);
        (handle.join().unwrap(), collected)
    };

    // 1. Valid external open forwarded to primary window.
    let (res, reqs) =
        forward(&mut app, OpenRequest { files: vec![file.clone()], safe_mode: false, development: false });
    assert!(matches!(res, Ok(Startup::Forwarded)), "valid forward must succeed");
    assert!(reqs.contains(&Request::Focus(0)));
    assert!(app.windows()[0].has_open_jobs_for_test());

    // 2. Hostile / incompatible startup flags (--safe-mode on normal primary, --extension-dev) refused.
    let (res_safe, _) = forward(&mut app, OpenRequest { files: vec![], safe_mode: true, development: false });
    assert!(res_safe.is_err(), "--safe-mode forwarded to normal instance must be rejected");
    let (res_dev, _) = forward(&mut app, OpenRequest { files: vec![], safe_mode: false, development: true });
    assert!(res_dev.is_err(), "--extension-dev forwarded to running instance must be rejected");

    // 3. Busy window (quit_prompt active) refuses external open cleanly.
    app.set_quit_state_for_test(false, true);
    let (res_busy, _) = forward(&mut app, OpenRequest { files: vec![file], safe_mode: false, development: false });
    assert!(res_busy.is_err(), "external open while quit prompt is up must be rejected");
    app.set_quit_state_for_test(false, false);
}

#[test]
fn edge_files_zero_byte_large_boundary_admission_cap_viewer_paging_long_lines_and_unicode() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;
    let dir = tempfile::tempdir().unwrap();
    let empty_path = dir.path().join("empty.txt");
    let paged_path = dir.path().join("paged.log");
    std::fs::write(&empty_path, b"").unwrap();
    let mut paged_bytes = vec![b'A'; app_io::files::PAGE_BYTES];
    paged_bytes.extend_from_slice(&vec![b'B'; app_io::files::PAGE_BYTES + 256]);
    std::fs::write(&paged_path, &paged_bytes).unwrap();

    let ctx = Context::default();
    let mut settings = Settings::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec(None));
    win.attach_context(&ctx);
    let mut spawn = Vec::new();

    // 1. Zero-byte file opens and renders cleanly.
    {
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        win.open_path_for_test(&empty_path, &mut sh);
        wait_until(
            || {
                win.poll_open_jobs_for_test(&mut sh);
                !win.has_open_jobs_for_test()
            },
            "0-byte file open",
        );
        assert_eq!(win.tab().text(), "");
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        out.textures_delta.clear();
    }

    // 2. Crossing the LARGE_FILE_BYTES (48 KiB) virtualization boundary promotes cleanly.
    win.tab_mut().replace_text(&"x\n".repeat((LARGE_FILE_BYTES / 2) - 4));
    assert!(!win.tab().is_large(), "just under 48 KiB stays in small editor");
    win.tab_mut().replace_text(&"x\n".repeat((LARGE_FILE_BYTES / 2) + 64));
    assert!(win.tab().is_large(), "crossing 48 KiB promotes to virtualized rope editor");

    // 3. 512 MiB admission cap rejects ordinary Open WITHOUT silently downgrading to Read-Only Viewer.
    win.tab_mut().replace_text("keep my unsaved text");
    {
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 512 * 1024 * 1024,
        };
        win.open_path_for_test(&paged_path, &mut sh);
        wait_until(
            || {
                win.poll_open_jobs_for_test(&mut sh);
                !win.has_open_jobs_for_test()
            },
            "admission cap rejection",
        );
        assert!(!win.has_viewer_for_test(), "ordinary Open over 512 MiB cap must NEVER silently open Read-Only Viewer");
        assert!(win.toast_text().is_some(), "admission cap rejection must toast honestly");
        assert_eq!(win.tab().text(), "keep my unsaved text");
    }

    // 4. Explicit 8 KiB paged Read-Only Viewer navigates from offset 0 -> offset 8192.
    win.open_viewer_for_test(paged_path);
    assert!(win.has_viewer_for_test());
    let pump_viewer = |win: &mut EditorWindow, settings: &mut Settings, spawn: &mut Vec<Vec<PathBuf>>| {
        let mut sh =
            Shared { settings, spawn, quitting: false, request_quit: false, dirty_paths: &[], other_document_bytes: 0 };
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        out.textures_delta.clear();
    };
    wait_until(
        || {
            pump_viewer(&mut win, &mut settings, &mut spawn);
            win.viewer_state_for_test().is_some_and(|(loading, off, _)| !loading && off == Some(0))
        },
        "viewer page 0",
    );
    assert!(win.viewer_state_for_test().unwrap().2.starts_with("AAAA"));
    let page2 = app_io::files::PAGE_BYTES as u64;
    win.viewer_request_page_for_test(page2, &ctx);
    wait_until(
        || {
            pump_viewer(&mut win, &mut settings, &mut spawn);
            win.viewer_state_for_test().is_some_and(|(loading, off, _)| !loading && off == Some(page2))
        },
        "viewer page 2 (8 KiB offset)",
    );
    assert!(win.viewer_state_for_test().unwrap().2.starts_with("BBBB"));

    // 5. Long single line (128 KiB) + Unicode combining marks / ZWJ emoji / RTL Arabic render cleanly.
    let mut win2 = EditorWindow::new(2, true, window_spec(None));
    win2.attach_context(&ctx);
    for sample in [
        "Z".repeat(128 * 1024),
        "cafe\u{0301} naive\u{0308} \u{1F469}\u{200D}\u{1F4BB} \u{0645}\u{0631}\u{062d}\u{0628}\u{0627} 123\n".into(),
    ] {
        win2.tab_mut().replace_text(&sample);
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                    focused: true,
                    ..Default::default()
                },
                |ui| win2.ui(ui, &mut sh),
            );
            out.textures_delta.clear();
        }
    }
}

#[test]
fn rapid_focus_resize_and_zoom_churn_settles_to_idle_without_repaint_loops() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;
    let ctx = Context::default();
    let mut settings = Settings::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec(None));
    win.attach_context(&ctx);
    win.tab_mut().replace_text("fn main() {\n    println!(\"calm\");\n}\n");

    let mut time = 0.0;
    let mut spawn = Vec::new();
    let churn: [(bool, Vec2, f32, f32); 6] = [
        (true, Vec2::new(1200.0, 800.0), 14.0, 1.0),
        (false, Vec2::new(640.0, 480.0), 18.0, 1.25),
        (true, Vec2::new(1024.0, 720.0), 12.0, 0.9),
        (false, Vec2::new(800.0, 600.0), 16.0, 1.15),
        (true, Vec2::new(900.0, 600.0), 14.0, 1.0),
        (true, Vec2::new(900.0, 600.0), 14.0, 1.0),
    ];
    for (focused, size, font_size, ui_zoom) in churn {
        settings.font_size = font_size;
        settings.ui_zoom = ui_zoom;
        theme::apply(&ctx, &settings);
        theme::reset_font_atlas(&ctx);
        time += 1.0 / 60.0;
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                focused,
                time: Some(time),
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        out.textures_delta.clear();
    }

    // Pump calm frames with no input; window must settle to idle (delay > 100 ms & !has_requested_repaint).
    let mut calm_streak = 0usize;
    let mut settled = false;
    for _ in 0..180 {
        time += 1.0 / 60.0;
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                focused: true,
                time: Some(time),
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        let delay = out.viewport_output.get(&ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        out.textures_delta.clear();
        if delay > Duration::from_millis(100) && !ctx.has_requested_repaint() {
            calm_streak += 1;
            if calm_streak >= 5 {
                settled = true;
                break;
            }
        } else {
            calm_streak = 0;
        }
    }
    assert!(settled, "window never settled to idle after focus/resize/zoom churn");
}

#[test]
fn background_workers_cancel_and_discard_stale_results_under_rapid_edits() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;
    let dir = tempfile::tempdir().unwrap();
    let json_path = dir.path().join("big.json");
    let big_json =
        format!("[{}]", (0..4000).map(|i| format!(r#"{{"id":{i},"tag":"alpha"}}"#)).collect::<Vec<_>>().join(","));
    assert!(big_json.len() > LARGE_FILE_BYTES);
    std::fs::write(&json_path, &big_json).unwrap();

    let ctx = Context::default();
    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.json", true);
    builtins::sync_registry(&settings);
    let mut win = EditorWindow::new(1, true, window_spec(None));
    win.attach_context(&ctx);
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };

    // 1. Stale async reload discarded when user edits buffer before reload finishes.
    win.tabs[0] = Tab::open(&json_path, 1).unwrap();
    std::fs::write(&json_path, r#"{"stale_disk": true}"#).unwrap();
    win.apply_actions_for_test(vec![Action::ReloadActive], &mut sh);
    win.tab_mut().replace_text(&big_json);
    win.tab_mut().replace_text("user_won_the_race");
    wait_until(
        || {
            win.poll_open_jobs_for_test(&mut sh);
            !win.has_open_jobs_for_test()
        },
        "stale reload drain",
    );
    assert_eq!(win.tab().text(), "user_won_the_race", "stale reload must not clobber newer revision");

    // 2. Stale async JSON format transform discarded when document mutates mid-flight.
    win.tab_mut().format = formats::registry::by_id("json").unwrap();
    win.tab_mut().replace_text(&big_json);
    win.run_cmd_for_test(Command::FormatDoc, &mut sh);
    win.tab_mut().replace_text(r#"{"kept":1}"#);
    wait_until(
        || {
            win.poll_transform_for_test(&mut sh);
            !win.has_transform_job_for_test()
        },
        "stale transform drain",
    );
    assert_eq!(win.tab().text(), r#"{"kept":1}"#, "stale format job must not overwrite newer edits");

    // 3. Stale async large-doc Find counter discards old query/revision and converges on latest.
    let needle_doc = format!("{}beta_hit\nbeta_hit\n", "alpha_hit\n".repeat(6000));
    assert!(needle_doc.len() > LARGE_FILE_BYTES);
    win.tab_mut().replace_text(&needle_doc);
    win.find_mut_for_test().open(false, Some("alpha_hit"));
    win.refresh_find_for_test(&ctx);
    // Rapidly edit document & switch query to "beta_hit" before/during count.
    let updated_doc = format!("{needle_doc}beta_hit\n");
    win.tab_mut().replace_text(&updated_doc);
    win.find_mut_for_test().query.pattern = "beta_hit".into();
    wait_until(
        || {
            win.refresh_find_for_test(&ctx);
            matches!(win.find_mut_for_test().count, Count::Known(editor_core::MatchCount { count: 3, capped: false }))
        },
        "latest Find count convergence",
    );
}
