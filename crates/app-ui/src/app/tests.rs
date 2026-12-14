use super::*;
use crate::{panels::tab_drop, tab::Tab};

pub(super) fn app() -> DrinApp {
    formats::registry::set_disabled([]);
    let mut app = DrinApp {
        instance: None,
        safe_mode: false,
        last_instance_poll: None,
        focused_window: None,
        pending_transfers: HashMap::new(),
        drag: None,
        windows: Vec::new(),
        settings: Settings::default(),
        preferences: Default::default(),
        locale_generation: (0, 0),
        applied_language: None,
        next_window_id: 0,
        quitting: false,
        exit_requested: false,
        quit_prompt: false,
        quit_after_save: false,
        request_quit: false,
        pending_focus: None,
        quit_dialog_focus: None,
        pending_spawn: Vec::new(),
        session_debounce: SessionDebounce::new(Session::default()),
        applied_style: HashMap::new(),
        applied_theme: 0,
        theme_fingerprint_cache: None,
        #[cfg(feature = "dev-tools")]
        screenshot: None,
        housekeeping: Housekeeping::default(),
        #[cfg(feature = "dev-tools")]
        script: None,
        journal: Journal::new(None),
        journal_warning_shown: false,
    };
    app.add_window(window_spec(None));
    app
}

#[test]
fn moving_a_dirty_tab_keeps_identity_history_selection_and_widget_state() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    let from = Context::default();
    let to = Context::default();
    app.windows[0].attach_context(&from);
    app.windows[1].attach_context(&to);
    let tab = &mut app.windows[0].tabs[0];
    tab.replace_text("before");
    tab.doc.mark_saved();
    tab.replace_text("unsaved after");
    tab.caret = 2..6;
    tab.editor_scroll = egui::vec2(10.0, 90.0);
    tab.bookmarks.insert(2);
    tab.pinned = true;
    let (uid, revision) = (tab.uid, tab.revision);
    let mut state = egui::text_edit::TextEditState::default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(2), egui::text::CCursor::new(6))));
    state.store(&from, crate::editor_view::widget_id(uid));
    app.windows[0].transfers.push((uid, Some(1)));
    let requests = app.process_transfers(0);
    assert!(requests.contains(&Request::Close(0)));
    assert_eq!(app.windows.len(), 1);
    assert!(app.windows[0].is_root);
    let tab = &mut app.windows[0].tabs[0];
    assert_eq!((tab.uid, tab.revision), (uid, revision));
    assert!(tab.is_dirty() && tab.pinned);
    assert_eq!(tab.caret, 2..6);
    assert_eq!(tab.editor_scroll, egui::vec2(10.0, 90.0));
    assert!(tab.bookmarks.contains(&2));
    tab.undo();
    assert_eq!(tab.text(), "before");
    tab.redo();
    assert_eq!(tab.text(), "unsaved after");
    assert!(egui::text_edit::TextEditState::load(&from, crate::editor_view::widget_id(uid)).is_none());
    assert!(egui::text_edit::TextEditState::load(&to, crate::editor_view::widget_id(uid)).is_some());
}

#[test]
fn a_new_window_is_created_before_the_document_moves_and_failure_keeps_the_source() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.windows[0].tabs[0].replace_text("valuable unsaved work");
    let uid = app.windows[0].tabs[0].uid;
    app.windows[0].transfers.push((uid, None));
    let requests = app.process_transfers(0);
    assert!(matches!(requests.as_slice(), [Request::Open(1, _)]));
    assert_eq!(app.windows[0].tabs[0].uid, uid);
    assert!(app.cancel_transfer_window(1, "surface unavailable"));
    assert_eq!(app.windows.len(), 1);
    assert_eq!(app.windows[0].tabs[0].text(), "valuable unsaved work");
    app.windows[0].transfers.push((uid, None));
    app.process_transfers(0);
    let requests = app.window_opened(2, &Context::default());
    assert!(requests.contains(&Request::Close(0)));
    assert_eq!(app.windows.len(), 1);
    assert_eq!(app.windows[0].key, 2);
    assert_eq!(app.windows[0].tabs[0].uid, uid);
}

#[test]
fn moving_a_large_rope_has_constant_extra_memory_and_no_document_copy() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    app.windows[0].tabs[0].replace_text(&"abcdefgh\n".repeat(1024 * 1024));
    let uid = app.windows[0].tabs[0].uid;
    app.windows[0].transfers.push((uid, Some(1)));
    let (_, measured) = perfkit::measure(|| app.process_transfers(0));
    assert!(measured.peak_extra < 64 * 1024, "transfer allocated {} bytes", measured.peak_extra);
    assert_eq!(app.windows[0].tabs[0].uid, uid);
    assert_eq!(app.windows[0].tabs[0].doc.buffer().len(), 9 * 1024 * 1024);
    eprintln!("9 MiB tab transfer: {} bytes peak extra heap", measured.peak_extra);
}

#[test]
fn drop_hit_testing_reorders_tabs_and_rejects_the_editor_area() {
    let _serial = perfkit::serial();
    let mut app = app();
    let ctx = Context::default();
    app.windows[0].attach_context(&ctx);
    app.windows[0].tabs.push(Tab::untitled(2));
    let first = app.windows[0].tabs[0].uid;
    let second = app.windows[0].tabs[1].uid;
    tab_drop::store(
        &ctx,
        tab_drop::Zone {
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(400.0, 50.0)),
            tabs: vec![
                (first, egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(100.0, 50.0))),
                (second, egui::Rect::from_min_max(egui::pos2(100.0, 20.0), egui::pos2(200.0, 50.0))),
            ],
        },
    );
    assert!(app.drop_tab(0, second, Some((0, egui::pos2(10.0, 300.0)))).is_empty());
    assert_eq!(app.windows[0].tabs[0].uid, first);
    assert!(!app.drop_tab(0, second, Some((0, egui::pos2(10.0, 30.0)))).is_empty());
    assert_eq!(app.windows[0].tabs[0].uid, second);
    assert_eq!(app.windows.len(), 1);
}

#[test]
fn external_open_uses_last_focused_window_and_selects_existing_documents() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.txt");
    let next = dir.path().join("next.txt");
    std::fs::write(&first, "existing").unwrap();
    let canonical_first = app_io::files::canonicalize_clean(&first).unwrap();
    app.windows[0].tabs[0] = Tab::open(&canonical_first, 1).unwrap();
    app.focused(1);
    let mut requests = Vec::new();
    app.accept_external(std::slice::from_ref(&next), &mut requests).unwrap();
    assert!(app.windows[1].session_state().files.contains(&next));
    assert!(!app.windows[0].session_state().files.contains(&next));
    requests.clear();
    app.accept_external(&[first], &mut requests).unwrap();
    assert!(requests.contains(&Request::Focus(0)));
    assert_eq!(app.windows[0].tabs.len(), 1);
}

#[test]
fn moving_a_tab_preserves_its_existing_recovery_record() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    let dir = tempfile::tempdir().unwrap();
    app.journal = Journal::new(Some(app_io::recovery::Recovery::at(dir.path().join("journal"))));
    app.windows[0].tabs[0].replace_text("recover me");
    app.journal.sync(&app.windows);
    let before = app_io::recovery::Recovery::at(dir.path().join("journal")).list();
    let uid = app.windows[0].tabs[0].uid;
    app.windows[0].transfers.push((uid, Some(1)));
    app.process_transfers(0);
    app.journal.tick(Instant::now(), &app.windows);
    let after = app_io::recovery::Recovery::at(dir.path().join("journal")).list();
    assert_eq!(before, after);
    assert_eq!(after.len(), 1);
}

#[test]
fn housekeeping_emits_trim_memory_and_unchanged_restored_session_skips_save() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", dir.path());
    let restored = Session {
        windows: vec![app_io::WindowState {
            files: vec![dir.path().join("readme.md")],
            active: 0,
            position: None,
            size: Some([1100.0, 750.0]),
        }],
    };
    let mut app = DrinApp::with_options(restored.clone(), crate::Options::default());
    assert_eq!(app.session_debounce.saved, restored);

    let ctx = Context::default();
    let key = app.initial_windows()[0].0;
    memtrim::take_requested();
    assert!(!app.housekeeping.tick(&ctx));
    memtrim::after_work(512 * 1024);
    assert!(!app.housekeeping.tick(&ctx));
    assert_eq!(
        app.housekeeping.poll(Instant::now() + Duration::from_secs(2), false),
        crate::housekeeping::Poll::TrimNow
    );
    app.housekeeping = Housekeeping::default();
    let _ = app.housekeeping.poll(Instant::now() - Duration::from_secs(2), true);
    let requests = app.after_frame(key, &ctx);
    assert!(requests.contains(&Request::TrimMemory));
    app.on_trim_memory();
}

#[test]
fn session_debounce_distinguishes_structural_and_cosmetic_changes_and_settles_to_idle() {
    let now = Instant::now();
    let file_a = PathBuf::from("/tmp/a.txt");
    let file_b = PathBuf::from("/tmp/b.txt");
    let base = Session {
        windows: vec![WindowState {
            files: vec![file_a.clone(), file_b.clone()],
            active: 0,
            position: Some([10.0, 20.0]),
            size: Some([1100.0, 750.0]),
        }],
    };
    let mut debouncer = SessionDebounce::new(base.clone());
    let mut saves = 0usize;

    // Unchanged session schedules no repaint and never writes.
    assert_eq!(
        debouncer.tick(base.clone(), now, |_| {
            saves += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(saves, 0);

    // Cosmetic change (tab switch / geometry move) debounces 15 s on the trailing edge.
    let mut cosmetic = base.clone();
    cosmetic.windows[0].active = 1;
    assert_eq!(
        debouncer.tick(cosmetic.clone(), now, |_| {
            saves += 1;
            Ok(())
        }),
        Some(SESSION_COSMETIC_DELAY)
    );
    cosmetic.windows[0].position = Some([40.0, 50.0]);
    assert_eq!(
        debouncer.tick(cosmetic.clone(), now + Duration::from_secs(5), |_| {
            saves += 1;
            Ok(())
        }),
        Some(SESSION_COSMETIC_DELAY)
    );
    assert_eq!(saves, 0);
    // Still pending 10 s after the second move (15 s total from start, 5 s left).
    assert_eq!(
        debouncer.tick(cosmetic.clone(), now + Duration::from_secs(15), |_| {
            saves += 1;
            Ok(())
        }),
        Some(Duration::from_secs(5))
    );
    assert_eq!(saves, 0);
    // Flushes at trailing deadline and returns None (0% idle CPU).
    assert_eq!(
        debouncer.tick(cosmetic.clone(), now + Duration::from_secs(20), |_| {
            saves += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(saves, 1);
    assert_eq!(
        debouncer.tick(cosmetic.clone(), now + Duration::from_secs(21), |_| {
            saves += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(saves, 1);

    // Structural change (file list changed) debounces 2 s.
    let mut structural = cosmetic.clone();
    structural.windows[0].files.push(PathBuf::from("/tmp/c.txt"));
    assert_eq!(
        debouncer.tick(structural.clone(), now + Duration::from_secs(22), |_| {
            saves += 1;
            Ok(())
        }),
        Some(SESSION_STRUCTURAL_DELAY)
    );
    assert_eq!(saves, 1);
    assert_eq!(
        debouncer.tick(structural.clone(), now + Duration::from_secs(24), |_| {
            saves += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(saves, 2);

    // Reverting to the saved state before the deadline cancels the pending write.
    let mut reverted = structural.clone();
    reverted.windows[0].active = 0;
    assert_eq!(
        debouncer.tick(reverted, now + Duration::from_secs(25), |_| {
            saves += 1;
            Ok(())
        }),
        Some(SESSION_COSMETIC_DELAY)
    );
    assert_eq!(
        debouncer.tick(structural.clone(), now + Duration::from_secs(26), |_| {
            saves += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(saves, 2);

    // Flush persists pending changes immediately (used by begin_quit / on_exit).
    let mut pending = structural;
    pending.windows[0].size = Some([900.0, 600.0]);
    debouncer.flush(pending.clone(), |_| {
        saves += 1;
        Ok(())
    });
    assert_eq!(saves, 3);
    assert_eq!(debouncer.saved, pending);
    assert_eq!(
        debouncer.tick(pending, now + Duration::from_secs(30), |_| {
            saves += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(saves, 3);
}

#[test]
fn cli_startup_preserves_restored_session_baseline_and_defers_divergence() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", dir.path());
    let file = dir.path().join("already.txt");
    std::fs::write(&file, "hello").unwrap();
    let restored =
        Session { windows: vec![WindowState { files: vec![file.clone()], active: 0, position: None, size: None }] };
    let options = crate::Options { files: vec![file], ..crate::Options::default() };
    let mut app = DrinApp::with_options(restored.clone(), options);
    assert_eq!(app.session_debounce.saved, restored);
    let ctx = Context::default();
    let key = app.initial_windows()[0].0;
    let _ = app.after_frame(key, &ctx);
    assert!(
        !dir.path().join("drin/session.json").exists(),
        "unchanged CLI launch must not write session.json on frame 1"
    );
}

#[test]
fn window_opened_initializes_fonts_before_frame_one_without_forcing_extra_repaint() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let _serial = perfkit::serial();
    let mut app = app();
    app.settings.show_resource_usage = false;
    app.preferences = preferences::Preferences::new(&app.settings);
    let key = app.initial_windows()[0].0;
    let ctx = Context::default();
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&repaints);
    ctx.set_request_repaint_callback(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    let _ = app.window_opened(key, &ctx);
    assert_eq!(
        repaints.load(Ordering::SeqCst),
        0,
        "initial font setup in window_opened must not request an extra startup frame"
    );
    assert!(app.applied_style.contains_key(&key), "window_opened must apply initial style");

    // Frame 1 uses the bundled fonts directly without triggering another font-install repaint.
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
            focused: true,
            ..Default::default()
        },
        |ui| app.ui(key, ui),
    );
    out.textures_delta.clear();
    let has_inter = ctx.fonts(|f| f.definitions().font_data.contains_key("Inter"));
    assert!(has_inter, "bundled Inter font must be active on frame 1");
    assert!(
        ctx.repaint_causes().iter().all(|c| !c.file.ends_with("theme.rs")),
        "theme.rs must not trigger a repaint on frame 1: {:?}",
        ctx.repaint_causes()
    );

    // Live font atlas reset (e.g. zoom) still repaints immediately once settled.
    let mut t = 0.0;
    for _ in 0..20 {
        t += 1.0 / 60.0;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
                time: Some(t),
                focused: true,
                ..Default::default()
            },
            |ui| app.ui(key, ui),
        );
        out.textures_delta.clear();
        if !ctx.has_requested_repaint() {
            break;
        }
    }
    assert!(!ctx.has_requested_repaint(), "window should settle before testing live reset");
    let before_reset = repaints.load(Ordering::SeqCst);
    theme::reset_font_atlas(&ctx);
    assert!(ctx.has_requested_repaint(), "live font atlas reset must still request a repaint");
    assert!(repaints.load(Ordering::SeqCst) > before_reset, "live font atlas reset must notify repaint callback");
}

#[test]
fn theme_fingerprint_is_cached_by_theme_name_and_runtime_key() {
    let _serial = perfkit::serial();
    let mut app = app();
    let first = app.theme_fingerprint();
    assert_eq!(first, 0);
    assert_eq!(app.theme_fingerprint_cache, Some((None, crate::ext::runtime_key(), 0)));
    app.settings.theme = Some("nonexistent.theme".to_owned());
    let second = app.theme_fingerprint();
    assert_eq!(second, 0);
    assert_eq!(app.theme_fingerprint_cache, Some((Some("nonexistent.theme".to_owned()), crate::ext::runtime_key(), 0)));
}

#[test]
fn quit_prompt_from_secondary_window_focuses_root_and_blocks_shortcuts() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    let root_key = app.windows[0].key;
    let secondary_key = app.windows[1].key;
    app.windows[1].tabs[0].replace_text("unsaved in window 2");

    // Request quit while secondary window is active: quit_prompt activates and Focus(root_key) is emitted.
    app.request_quit = true;
    app.process_quit_request();
    assert!(app.quit_prompt);
    let ctx1 = Context::default();
    let requests = app.after_frame(secondary_key, &ctx1);
    assert!(requests.contains(&Request::Focus(root_key)), "expected Focus({root_key}) in {requests:?}");

    // While Quit Drin? is open, shortcuts and Focus-mode Esc are blocked in secondary windows too.
    app.windows[1].run_focus_for_test(true);
    let events = vec![
        egui::Event::Key {
            key: egui::Key::N,
            physical_key: Some(egui::Key::N),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        },
        egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    let mut out = ctx1.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0))),
            events,
            focused: true,
            ..Default::default()
        },
        |ui| app.ui(secondary_key, ui),
    );
    out.textures_delta.clear();
    assert!(app.windows[1].quit_prompt);
    assert_eq!(app.windows[1].tabs.len(), 1, "Ctrl+N must be blocked while Quit Drin? is open");
    assert!(app.windows[1].is_focus_for_test(), "Focus-mode Esc must be blocked while Quit Drin? is open");
}

#[test]
fn quit_after_save_focuses_secondary_dialog_and_clears_prompt_on_sync_failure() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    let secondary_key = app.windows[1].key;
    let ctx1 = Context::default();

    // Waiting on a secondary window's Save-As dialog emits Focus(secondary_key).
    app.quit_prompt = true;
    app.quit_after_save = true;
    app.windows[1].tabs[0].replace_text("needs save as");
    let mut settings = Settings::default();
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    app.windows[1].debug_run(crate::commands::Command::SaveAs, &mut sh);
    if app.windows[1].has_dialog() {
        let requests = app.after_frame(app.windows[0].key, &ctx1);
        assert!(
            requests.contains(&Request::Focus(secondary_key)),
            "expected Focus({secondary_key}) while Save As is open in secondary window: {requests:?}"
        );
    }

    // A synchronous save failure clears quit_prompt so the modal does not cover the error banner.
    app.quit_prompt = true;
    app.quit_after_save = true;
    app.windows[1].save_flow_failed = true;
    let _ = app.after_frame(app.windows[0].key, &ctx1);
    assert!(!app.quit_prompt);
    assert!(!app.quit_after_save);
}

#[test]
fn unchanged_session_matches_without_rebuilding_and_path_order_matters() {
    let _serial = perfkit::serial();
    let mut app = app();
    let window = &mut app.windows[0];
    let mut snapshot = window.session_state();
    assert!(window.matches_session(&mut std::iter::empty()));
    window.tabs[0].doc.path = Some("/a".into());
    assert!(!window.matches_session(&mut std::iter::once(&snapshot)));
    window.tabs.push(crate::tab::Tab::untitled(2));
    window.tabs[1].doc.path = Some("/b".into());
    snapshot = window.session_state();
    assert!(window.matches_session(&mut std::iter::once(&snapshot)));
    window.active = 1;
    assert!(!window.matches_session(&mut std::iter::once(&snapshot)));
    window.active = 0;
    window.tabs.swap(0, 1);
    assert!(!window.matches_session(&mut std::iter::once(&snapshot)));
}

#[test]
fn unchanged_session_retries_a_failed_write_once_then_sleeps() {
    let now = Instant::now();
    let mut state = SessionDebounce::new(Session::default());
    let next = Session { windows: vec![WindowState { files: vec![], active: 0, position: None, size: None }] };
    assert_eq!(state.tick(next.clone(), now, |_| unreachable!()), Some(SESSION_STRUCTURAL_DELAY));
    let due = now + SESSION_STRUCTURAL_DELAY;
    assert_eq!(state.persist_if_due(due, |_| Err(app_io::IoError::NoConfigDir)), Some(SESSION_COSMETIC_DELAY));
    assert_eq!(state.persist_if_due(due + SESSION_COSMETIC_DELAY, |_| Ok(())), None);
    assert_eq!(state.saved, next);
    let pending = Session::default();
    state.tick(pending.clone(), due, |_| unreachable!());
    let due = due + SESSION_STRUCTURAL_DELAY;
    state.persist_if_due(due, |_| Err(app_io::IoError::NoConfigDir));
    assert_eq!(state.persist_if_due(due + SESSION_COSMETIC_DELAY, |_| Err(app_io::IoError::NoConfigDir)), None);
    assert_eq!(state.tick(pending, due + SESSION_COSMETIC_DELAY * 3, |_| unreachable!()), None);
    assert_eq!(state.saved, next);
}

#[test]
fn save_all_recomputes_the_other_windows_budget_after_each_save() {
    let _serial = perfkit::serial();
    let mut app = app();
    app.add_window(window_spec(None));
    app.windows[0].tab_mut().replace_text("first");
    app.windows[1].tab_mut().replace_text("second");
    let second = app.windows[1].document_bytes();
    let mut sh = Shared {
        settings: &mut app.settings,
        spawn: &mut Vec::new(),
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 17,
    };
    let mut expected = second;
    DrinApp::for_each_save_window(&mut app.windows, &mut sh, |window, shared| {
        assert_eq!(shared.other_document_bytes, expected);
        window.tab_mut().replace_text(&"expanded".repeat(4096));
        expected = window.document_bytes();
    });
    assert_eq!(sh.other_document_bytes, 17);
}
