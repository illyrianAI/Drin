//! Headless end-to-end journeys driving `DrinApp` (`app_shell::Host`), multi-window lifecycle,
//! cross-crate `doc-codecs` PDF pagination preview, and sandboxed WASM extension execution.

use crate::{
    actions::Action,
    app::{window_spec, DrinApp},
    builtins,
    commands::Command,
    journal::Journal,
    shared::Shared,
    tab::Tab,
    theme,
    window::EditorWindow,
};
use app_io::{editor_settings::ViewMode, recovery::Recovery, Settings};
use app_shell::{Host, Request, WindowKey};
use egui::{epaint::Shape, Context, Event, Pos2, RawInput, Rect, Vec2};
use std::time::{Duration, Instant};

struct RegistryGuard;

impl Drop for RegistryGuard {
    fn drop(&mut self) {
        formats::registry::set_disabled([]);
        doc_codecs::set_enabled(false, false);
    }
}

#[cfg(feature = "plugins")]
struct RuntimeGuard;

#[cfg(feature = "plugins")]
impl Drop for RuntimeGuard {
    fn drop(&mut self) {
        crate::ext::set_runtime(None);
    }
}

fn collect_texts(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Text(t) => out.push(t.galley.text().to_owned()),
        Shape::Vec(list) => list.iter().for_each(|s| collect_texts(s, out)),
        _ => {}
    }
}

fn drive_app_frame(
    app: &mut DrinApp,
    key: WindowKey,
    ctx: &Context,
    size: Vec2,
    events: Vec<Event>,
) -> (Vec<String>, Vec<Request>) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        focused: true,
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.ui(key, ui));
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        collect_texts(&clipped.shape, &mut texts);
    }
    out.textures_delta.clear();
    let requests = app.after_frame(key, ctx);
    (texts, requests)
}

fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn full_headless_drin_app_json_journey_edit_find_format_preview_external_save_and_crash_recovery() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.json");
    let journal_dir = dir.path().join("journal");
    std::fs::write(&file, r#"{"b":2,"a":1,"note":"old_val"}"#).unwrap();

    let mut app = DrinApp::test_app();
    app.set_journal_for_test(Journal::new(Some(Recovery::at(journal_dir.clone()))));
    app.settings_mut().set_builtin_enabled("drin.json", true);
    builtins::sync_registry(app.settings_mut());

    let ctx = Context::default();
    let size = Vec2::new(1100.0, 750.0);
    let _ = app.window_opened(0, &ctx);
    let _ = app.poll();

    // 1. Open real JSON file on disk and pump headless Host frames until loaded.
    app.windows_mut()[0].queue_open(file.clone(), None);
    let expected_path = app_io::files::canonicalize_clean(&file).unwrap();
    wait_until(
        || {
            let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
            app.windows()[0].tab().path() == Some(expected_path.as_path()) && !app.windows()[0].has_open_jobs_for_test()
        },
        "initial JSON open",
    );
    assert_eq!(app.windows()[0].tab().format.id(), "json");
    assert_eq!(app.windows()[0].tab().text(), r#"{"b":2,"a":1,"note":"old_val"}"#);

    // 2. Switch to Edit view, edit text in the active document, and exercise floating Find/Replace.
    app.windows_mut()[0].tab_mut().view_mode = ViewMode::Edit;
    app.windows_mut()[0].tab_mut().replace_text(r#"{"b":2,"a":1,"note":"find_me"}"#);
    assert!(app.windows()[0].tab().is_dirty());
    {
        let find = app.windows_mut()[0].find_mut_for_test();
        find.open(true, Some("find_me"));
        find.replacement = "updated".into();
    }
    // Two frames so the floating Find/Replace Area sizes on frame 1 and paints on frame 2.
    let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    let (texts, _) = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    assert!(texts.iter().any(|t| t.contains("Replace")), "floating Find/Replace bar must paint: {texts:?}");

    app.apply_in_window_for_test(0, vec![Action::FindStep { forward: true }]);
    let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    app.apply_in_window_for_test(0, vec![Action::ReplaceCurrent]);
    let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    assert!(app.windows()[0].tab().text().contains("\"updated\""), "ReplaceCurrent must update document");

    // 3. Format document and toggle Preview; verify preview renders keys & values.
    app.run_in_window_for_test(0, Command::FormatDoc);
    wait_until(
        || {
            let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
            !app.windows()[0].has_transform_job_for_test()
        },
        "JSON format transform",
    );
    assert!(app.windows()[0].tab().text().contains('\n'), "FormatDoc must pretty-print JSON");

    app.windows_mut()[0].tab_mut().view_mode = ViewMode::Edit;
    app.run_in_window_for_test(0, Command::TogglePreview);
    assert_ne!(app.windows()[0].tab().view_mode, ViewMode::Edit);
    let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    let (texts, _) = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    assert!(app.windows()[0].tab().has_preview_cache(), "preview cache must populate after TogglePreview");
    assert!(texts.iter().any(|t| t.contains("updated")), "preview must render JSON value");

    // 4. Modify file externally on disk -> trigger poll_external -> verify banner -> exercise Keep mine.
    let local_before_conflict = app.windows()[0].tab().text().into_owned();
    let disk_v1 = "{\n  \"b\": 99,\n  \"a\": 1,\n  \"note\": \"from_disk_v1\",\n  \"extra\": true\n}\n";
    std::fs::write(&file, disk_v1).unwrap();
    assert_eq!(
        app.windows_mut()[0].tab_mut().check_external(),
        Some(app_io::ExternalChange::Modified),
        "external edit must be detected"
    );
    let (texts, _) = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    assert!(texts.iter().any(|t| t == "Reload"), "external-change banner must offer Reload");
    assert!(texts.iter().any(|t| t == "Keep mine"), "external-change banner must offer Keep mine");

    app.apply_in_window_for_test(0, vec![Action::KeepMineActive]);
    let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
    assert_eq!(app.windows()[0].tab().text(), local_before_conflict, "Keep mine must preserve local edits");
    assert!(app.windows()[0].tab().is_dirty(), "Keep mine must keep tab dirty");
    assert!(app.windows()[0].tab().external.is_none(), "Keep mine must dismiss conflict banner");

    // 5. Modify file externally again -> exercise Reload -> verifies disk bytes loaded & dirty cleared.
    let disk_v2 = "{\n  \"b\": 777,\n  \"a\": 1,\n  \"note\": \"from_disk_v2\",\n  \"reloaded\": \"yes\"\n}\n";
    std::fs::write(&file, disk_v2).unwrap();
    assert_eq!(
        app.windows_mut()[0].tab_mut().check_external(),
        Some(app_io::ExternalChange::Modified),
        "second external edit must be detected"
    );
    app.apply_in_window_for_test(0, vec![Action::ReloadActive]);
    wait_until(
        || {
            let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
            !app.windows()[0].has_open_jobs_for_test() && app.windows()[0].tab().text() == disk_v2
        },
        "async external Reload",
    );
    assert!(!app.windows()[0].tab().is_dirty(), "Reload must clear dirty flag");
    assert!(app.windows()[0].tab().external.is_none(), "Reload must clear external conflict");

    // 6. Edit & Save atomically -> verify disk file matches.
    let saved_v3 = "{\n  \"b\": 777,\n  \"a\": 1,\n  \"note\": \"saved_v3\"\n}\n";
    app.windows_mut()[0].tab_mut().replace_text(saved_v3);
    app.run_in_window_for_test(0, Command::Save);
    wait_until(
        || {
            let _ = drive_app_frame(&mut app, 0, &ctx, size, Vec::new());
            !app.windows()[0].has_save_job_for_test()
        },
        "atomic Save",
    );
    assert!(!app.windows()[0].tab().is_dirty(), "Save must clear dirty state");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved_v3, "disk file must hold saved JSON");

    // 7. Make unsaved edits -> sync crash journal -> simulate crash (drop without on_exit) -> recover in fresh app!
    let unsaved_v4 = "{\n  \"note\": \"crash_unsaved_v4\"\n}\n";
    app.windows_mut()[0].tab_mut().replace_text(unsaved_v4);
    assert!(app.windows()[0].tab().is_dirty());
    {
        let mut journal = std::mem::replace(app.journal_mut(), Journal::new(None));
        journal.sync(app.windows());
        app.set_journal_for_test(journal);
    }
    drop(app); // Crash: deliberately skip Host::on_exit().

    let mut fresh = DrinApp::test_app();
    fresh.set_journal_for_test(Journal::new(Some(Recovery::at(journal_dir))));
    fresh.restore_recovered_for_test();
    assert!(
        fresh.windows()[0].tabs.iter().any(|t| t.is_dirty() && t.text() == unsaved_v4),
        "fresh boot must recover unsaved buffer from crash journal"
    );
    assert!(
        fresh.windows()[0].notice_text().is_some_and(|n| n.contains("Recovered")),
        "fresh boot must display recovery notice banner"
    );
}

#[test]
fn multi_window_tab_transfer_preserves_state_and_primary_close_promotes_survivor() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;

    let mut app = DrinApp::test_app();
    app.add_window_for_test(window_spec(None));
    let ctx0 = Context::default();
    let ctx1 = Context::default();
    let size = Vec2::new(960.0, 640.0);
    let _ = app.window_opened(0, &ctx0);
    let _ = app.window_opened(1, &ctx1);

    // Primary window: dirty tab with history/bookmarks/caret/scroll/pinned + one clean sibling tab.
    let base_doc = (1..=120).map(|i| format!("base line {i}\n")).collect::<String>();
    let dirty_doc = format!("dirty edit 1\n{}", &base_doc[12..]);
    {
        let w0 = &mut app.windows_mut()[0];
        let tab = &mut w0.tabs[0];
        tab.replace_text(&base_doc);
        tab.doc.mark_saved();
        tab.replace_text(&dirty_doc);
        tab.caret = 3..9;
        tab.editor_scroll = Vec2::new(0.0, 72.0);
        tab.bookmarks.insert(2);
        tab.pinned = true;

        let mut clean = Tab::untitled(2);
        clean.replace_text("clean sibling");
        clean.doc.mark_saved();
        w0.tabs.push(clean);
    }
    app.windows_mut()[1].tabs[0].replace_text("secondary window text");
    let moved_uid = app.windows()[0].tabs[0].uid;
    let mut edit_state = egui::text_edit::TextEditState::default();
    edit_state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(3), egui::text::CCursor::new(9))));
    edit_state.store(&ctx0, crate::editor_view::widget_id(moved_uid));

    // Transfer dirty tab from window 0 to window 1 via Host::after_frame.
    app.windows_mut()[0].transfers.push((moved_uid, Some(1)));
    let (_, reqs0) = drive_app_frame(&mut app, 0, &ctx0, size, Vec::new());
    assert!(reqs0.contains(&Request::Focus(1)), "transfer must focus destination window");
    assert!(egui::text_edit::TextEditState::load(&ctx0, crate::editor_view::widget_id(moved_uid)).is_none());
    assert!(egui::text_edit::TextEditState::load(&ctx1, crate::editor_view::widget_id(moved_uid)).is_some());

    assert_eq!(app.windows().len(), 2, "primary still has clean sibling tab");
    let transferred = app.windows_mut()[1].tabs.iter_mut().find(|t| t.uid == moved_uid).expect("transferred tab");
    assert_eq!(transferred.text(), dirty_doc);
    assert!(transferred.is_dirty() && transferred.pinned);
    assert_eq!(transferred.caret, 3..9);
    assert_eq!(transferred.editor_scroll, Vec2::new(0.0, 72.0));
    assert!(transferred.bookmarks.contains(&2));
    transferred.undo();
    assert_eq!(transferred.text(), base_doc, "undo history must survive tab transfer");
    transferred.redo();
    assert_eq!(transferred.text(), dirty_doc, "redo history must survive tab transfer");
    let _ = drive_app_frame(&mut app, 1, &ctx1, size, Vec::new());

    // Close the last clean document in primary window 0 -> primary closes, secondary survives & promotes to root.
    app.windows_mut()[0].request_close_tab_for_test(0);
    let (_, close_reqs) = drive_app_frame(&mut app, 0, &ctx0, size, Vec::new());
    assert!(close_reqs.contains(&Request::Close(0)), "primary window must close");
    assert!(close_reqs.contains(&Request::Focus(1)), "survivor window must receive focus");
    assert!(!close_reqs.contains(&Request::Exit), "closing primary must not quit while secondary survives");
    assert!(!app.is_exiting_for_test());
    assert_eq!(app.windows().len(), 1);
    assert_eq!(app.windows()[0].key, 1);
    assert!(app.windows()[0].is_root, "survivor must be promoted to root window");

    let _ = drive_app_frame(&mut app, 1, &ctx1, size, Vec::new());
}

#[test]
fn cross_crate_pdf_encode_decode_to_paginated_preview_renders_headlessly() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.markdown", true);
    settings.set_builtin_enabled("drin.pdf", true);
    builtins::sync_registry(&settings);

    let source_md = "# Page 1\n\nAlpha paragraph.\n\n---\n\n# Page 2\n\nBeta paragraph.\n";
    let pdf_bytes = doc_codecs::pdf_writer::encode(source_md).expect("pdf encode");
    assert!(pdf_bytes.starts_with(b"%PDF-"));

    let decoded = doc_codecs::pdf_extract::decode(&pdf_bytes).expect("pdf decode");
    let pages = formats::preview::split_markdown_pages(&decoded.text);
    assert!(pages.len() >= 2, "expected multi-page PDF decode, got {} page(s): {:?}", pages.len(), decoded.text);

    // 1. Render Preview::Pages headlessly through app-ui's paginated viewer.
    let pages_ctx = Context::default();
    theme::apply(&pages_ctx, &settings);
    let mut page_texts = Vec::new();
    for _ in 0..2 {
        let mut out = pages_ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 680.0))),
                focused: true,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    crate::preview::pages::show(ui, 777, 1, &pages);
                });
            },
        );
        page_texts.clear();
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut page_texts);
        }
        out.textures_delta.clear();
    }
    assert!(
        page_texts.iter().any(|t| t.contains("Alpha")),
        "Preview::Pages must render decoded page 1 content: {page_texts:?}"
    );
    assert!(
        page_texts.iter().any(|t| t.contains("Page 1 of 2")),
        "Preview::Pages must render pagination footer: {page_texts:?}"
    );
    assert!(pages_ctx.data_mut(|d| crate::preview::pages::release_cached_in(d, 777)) > 0);
    crate::preview::pages::forget(&pages_ctx, 777);

    // 2. Open the encoded PDF on disk via EditorWindow -> native visual PDF viewer.
    let dir = tempfile::tempdir().unwrap();
    let pdf_path = dir.path().join("deck.pdf");
    std::fs::write(&pdf_path, &pdf_bytes).unwrap();

    let ctx = Context::default();
    theme::apply(&ctx, &settings);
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
    win.open_path_for_test(&pdf_path, &mut sh);
    wait_until(
        || {
            win.poll_open_jobs_for_test(&mut sh);
            !win.has_open_jobs_for_test()
        },
        "PDF open via doc-codecs",
    );
    assert_eq!(win.tab().codec.as_ref().map(|c| c.codec_id.as_str()), Some("pdf"));
    assert!(win.tab().native_doc.is_some(), "PDF tab must open in native visual PDF viewer");

    let mut rendered_texts = Vec::new();
    for _ in 0..3 {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
                focused: true,
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        rendered_texts.clear();
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut rendered_texts);
        }
        out.textures_delta.clear();
    }
    assert!(
        rendered_texts.iter().any(|t| t.contains("Alpha")),
        "Native PDF viewer page 1 must render Alpha: {rendered_texts:?}"
    );
    assert!(
        rendered_texts.iter().any(|t| t.contains("Page 1 / 2")),
        "Native PDF viewer must show pagination Page 1 / 2: {rendered_texts:?}"
    );

    // Switch to page 2 and verify Beta renders on the visual canvas.
    win.tab_mut().native_doc.as_mut().unwrap().pdf.set_page(1, 2);
    for _ in 0..2 {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
                focused: true,
                ..Default::default()
            },
            |ui| win.ui(ui, &mut sh),
        );
        rendered_texts.clear();
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut rendered_texts);
        }
        out.textures_delta.clear();
    }
    assert!(
        rendered_texts.iter().any(|t| t.contains("Beta")),
        "Native PDF viewer page 2 must render Beta: {rendered_texts:?}"
    );
}

#[cfg(feature = "plugins")]
#[test]
fn extension_sandbox_executes_off_ui_thread_applies_single_undo_and_discards_stale_revision() {
    let _serial = perfkit::serial();
    let _guard = RuntimeGuard;

    use extensions::{PolicyState, Runtime, StartOptions};
    use plugin_host::{
        package,
        testkit::{self, Reply, Script},
    };

    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let script = Script::new()
        .reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        .extra("(local.set $i (i32.const 0)) (block $d (loop $l (br_if $d (i32.ge_u (local.get $i) (i32.const 150000))) (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $l))) (local.set $i (i32.const 0))");
    let manifest = testkit::manifest("acme.e2e", "1.0.0");
    let unsigned = package::build(&script.wasm(), manifest.as_bytes()).unwrap();

    // Tampered / bogus signature must be rejected before install.
    let bad_signed = package::append_signature(&unsigned, &[0x11; 32], &[0x22; 64]);
    assert!(
        extensions::inspect_bytes(bad_signed, &[], &PolicyState::Absent).is_err(),
        "forged Ed25519 signature must be rejected"
    );

    // Valid SHA-256-pinned package installs into isolated runtime.
    let info = extensions::inspect_bytes(unsigned, &[], &PolicyState::Absent).unwrap();
    runtime.install(&info, false).unwrap();
    crate::ext::set_runtime(Some(runtime.clone()));
    let handle = crate::ext::table()[0].handle;

    // A thread marked as the UI thread must refuse direct guest calls.
    std::thread::scope(|s| {
        s.spawn(|| {
            plugin_host::slot::forbid_calls_on_this_thread();
            assert!(
                matches!(runtime.run_command(handle, "abc"), extensions::CommandResult::Failed(_)),
                "UI thread must never execute WASM guest code"
            );
        });
    });

    let ctx = Context::default();
    let mut win = EditorWindow::new(1, true, window_spec(None));
    win.attach_context(&ctx);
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

    // Execute off UI thread and apply to matching revision as ONE undo step.
    win.tab_mut().replace_text("hello world");
    win.tab_mut().doc.mark_saved();
    win.tab_mut().caret = 6..11;
    win.run_cmd_for_test(Command::Extension(handle), &mut sh);
    wait_until(
        || {
            win.poll_ext_jobs_for_test(&ctx, &sh);
            !win.has_ext_jobs_for_test()
        },
        "extension command completion",
    );
    assert_eq!(win.tab().text(), "hello WORLD");
    win.tab_mut().undo();
    assert_eq!(win.tab().text(), "hello world", "extension apply must revert in one undo step");
    win.tab_mut().redo();
    assert_eq!(win.tab().text(), "hello WORLD");

    // Stale document revision: mutate document while command is in flight -> result discarded cleanly.
    win.tab_mut().caret = 0..5;
    win.run_cmd_for_test(Command::Extension(handle), &mut sh);
    win.tab_mut().replace_text("newer user edit");
    wait_until(
        || {
            win.poll_ext_jobs_for_test(&ctx, &sh);
            !win.has_ext_jobs_for_test()
        },
        "stale extension command completion",
    );
    assert_eq!(win.tab().text(), "newer user edit", "stale extension result must never overwrite newer edits");
    assert!(win.toast_text().is_some_and(|m| m.contains("discarded")));
}
