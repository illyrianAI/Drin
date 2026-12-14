use super::*;
use crate::panels::palette::PaletteState;
use extensions::{PolicyState, Runtime, StartOptions};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};

/// Installs a scripted extension into a fresh process-wide runtime; cleared again when the guard drops.
struct Installed {
    _dir: tempfile::TempDir,
}

impl Drop for Installed {
    fn drop(&mut self) {
        ext::set_runtime(None);
    }
}

fn install(id: &str, manifest_edit: impl Fn(String) -> String, script: &Script) -> Installed {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let manifest = manifest_edit(testkit::manifest(id, "1.0.0"));
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    let info = extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    runtime.install(&info, false).unwrap();
    ext::set_runtime(Some(runtime));
    Installed { _dir: dir }
}

fn window() -> EditorWindow {
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    w.open_jobs.context = Some(egui::Context::default());
    w
}

fn with_shared<T>(f: impl FnOnce(&mut Shared) -> T) -> T {
    let mut settings = app_io::Settings::default();
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    f(&mut sh)
}

fn wait(w: &mut EditorWindow, sh: &Shared) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while w.ext.command.is_some() || w.ext.task.is_some() {
        assert!(std::time::Instant::now() < deadline, "extension job did not finish");
        let ctx = w.open_jobs.context.clone().unwrap_or_default();
        w.poll_ext_jobs(&ctx, sh);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn handle() -> u32 {
    ext::table()[0].handle
}

#[test]
fn a_command_replaces_the_selection_as_one_undo_step() {
    let _serial = perfkit::serial();
    let _ext = install(
        "acme.wup",
        |m| m,
        &Script::new().reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#)),
    );
    let mut w = window();
    w.tab_mut().replace_text("hello world");
    w.tab_mut().doc.mark_saved();
    w.tab_mut().caret = 6..11;
    with_shared(|sh| {
        w.run(Command::Extension(handle()), sh);
        wait(&mut w, sh);
    });
    assert_eq!(w.tab().text(), "hello WORLD");
    w.tab_mut().undo();
    assert_eq!(w.tab().text(), "hello world");
    // No selection: the whole document (input defaults to selection-or-document).
    w.tab_mut().caret = 0..0;
    with_shared(|sh| {
        w.run(Command::Extension(handle()), sh);
        wait(&mut w, sh);
    });
    assert_eq!(w.tab().text(), "HELLO WORLD");
}

#[test]
fn results_for_a_changed_document_are_discarded() {
    let _serial = perfkit::serial();
    let script = Script::new()
        .reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        // Burn a little time so the edit below lands first.
        .extra("(local.set $i (i32.const 0)) (block $d (loop $l (br_if $d (i32.ge_u (local.get $i) (i32.const 200000))) (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $l))) (local.set $i (i32.const 0))");
    let _ext = install("acme.wstale", |m| m, &script);
    let mut w = window();
    w.tab_mut().replace_text("abc");
    with_shared(|sh| {
        w.run(Command::Extension(handle()), sh);
        w.tab_mut().replace_text("typed meanwhile");
        wait(&mut w, sh);
    });
    assert_eq!(w.tab().text(), "typed meanwhile");
    assert!(w.debug_status().contains("discarded"));
}

#[test]
fn queued_command_result_is_rejected_after_extension_disable() {
    let _serial = perfkit::serial();
    let _ext = install("acme.lifecycle", |m| m, &Script::new());
    let mut w = window();
    w.tab_mut().replace_text("abc");
    let runtime_generation = ext::runtime_key();
    let runtime = ext::runtime().unwrap();
    runtime.set_enabled("acme.lifecycle", false).unwrap();
    let ctx = w.open_jobs.context.clone().unwrap_or_default();
    for result in [
        CommandResult::Replace("changed".into()),
        CommandResult::Message("stale guest".into()),
        CommandResult::Failed("stale guest".into()),
    ] {
        let (send, receive) = mpsc::sync_channel(1);
        send.send(result).unwrap();
        w.ext.command = Some(CommandJob {
            handle: 0,
            title: "Test".into(),
            uid: w.tab().uid,
            revision: w.tab().revision,
            runtime_generation,
            range: 0..3,
            cancel: Arc::default(),
            receive,
        });
        with_shared(|sh| w.poll_ext_jobs(&ctx, sh));
        assert_eq!(w.tab().text(), "abc");
        assert!(w.debug_status().contains("runtime changed"));
        assert!(!w.debug_status().contains("stale guest"));
    }
}

#[test]
fn codec_results_cannot_cross_a_package_replacement() {
    use crate::tab::{SaveOutcome, Tab};
    let _serial = perfkit::serial();
    let codec = |m: String| {
        let bin = r#"{"id":"binpack","name":"BinPack","extensions":["bpk"],"decode":true,"encode":true}"#;
        m.replace(r#""commands":["#, &format!(r#""codecs":[{bin}],"commands":["#))
    };
    let script = Script::new()
        .reply(testkit::KIND_DECODE, Reply::text(r#"{"lossy":false}"#, "# Decoded\n"))
        .reply(testkit::KIND_ENCODE, Reply::bytes("{}", vec![1, 2]));
    let _ext = install("acme.codec", codec, &script);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.bpk");
    std::fs::write(&path, b"original").unwrap();
    let opened = Tab::open_cancellable(&path, 4096, &AtomicBool::new(false)).unwrap();
    let key = opened.1.unwrap();
    let mut w = window();
    w.tab_mut().replace_text("data");
    let save = w.tab_mut().prepare_save_as(path.clone()).unwrap();

    let rt = ext::runtime().unwrap();
    let update = |manifest: String| {
        let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
        let info = extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
        rt.install(&info, false).unwrap();
    };
    update(testkit::manifest("acme.unrelated", "1.0.0"));
    key.verify(&path).unwrap();
    update(codec(testkit::manifest("acme.codec", "2.0.0")));
    assert!(Tab::finish_open(&path, opened).is_err());
    assert!(matches!(w.tab_mut().complete_save(save.write()), SaveOutcome::Failed(_)));
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
}

#[test]
fn completion_closes_on_pages_and_rechecks_the_shared_budget() {
    let _serial = perfkit::serial();
    let _ext = install("acme.complete", |m| m, &Script::new());
    let mut w = window();
    w.tab_mut().replace_text("pri");
    w.tab_mut().caret = 3..3;
    let popup = |w: &EditorWindow| super::super::ext_complete::Popup::for_test(w, 0..3, vec![("println", None)]);
    w.ext.completion.popup = Some(popup(&w));
    w.page = Some(crate::window::Page::Settings);
    w.poll_completion();
    assert!(w.ext.completion.popup.is_none());
    with_shared(|sh| {
        w.ext.completion.popup = Some(popup(&w));
        w.accept_completion(0, sh);
        assert_eq!(w.tab().text(), "pri");
        w.page = None;
        w.tab_mut().set_edit_budget(1000);
        sh.other_document_bytes = usize::MAX;
        w.ext.completion.popup = Some(popup(&w));
        w.accept_completion(0, sh);
        assert_eq!(w.tab().text(), "pri");
        sh.other_document_bytes = 0;
        w.ext.completion.popup = Some(popup(&w));
        w.accept_completion(0, sh);
        assert_eq!(w.tab().text(), "println");
    });
}

#[test]
fn cancellation_wins_even_if_a_replacement_is_already_queued() {
    let _serial = perfkit::serial();
    let _ext = install("acme.cancel", |m| m, &Script::new());
    let mut w = window();
    w.tab_mut().replace_text("original");
    let (send, receive) = mpsc::sync_channel(1);
    send.send(CommandResult::Replace("queued".into())).unwrap();
    w.ext.command = Some(CommandJob {
        handle: handle(),
        title: "Cancel".into(),
        uid: w.tab().uid,
        revision: w.tab().revision,
        runtime_generation: ext::runtime_key(),
        range: 0..8,
        cancel: Arc::default(),
        receive,
    });
    w.cancel_ext_command();
    with_shared(|sh| w.poll_ext_jobs(&egui::Context::default(), sh));
    assert_eq!(w.tab().text(), "original");
    assert!(w.ext.command.is_none());
}

#[test]
fn switching_to_settings_cancels_an_in_flight_command_before_it_can_edit() {
    let _serial = perfkit::serial();
    let _ext = install(
        "acme.hidden",
        |m| m,
        &Script::new().reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#)),
    );
    let mut w = window();
    w.tab_mut().replace_text("original");
    with_shared(|sh| {
        w.run(Command::Extension(handle()), sh);
        assert!(w.ext.command.is_some());
        w.page = Some(crate::window::Page::Settings);
        wait(&mut w, sh);
        w.run(Command::Extension(handle()), sh);
        assert!(w.ext.command.is_none());
    });
    assert_eq!(w.tab().text(), "original");
}

#[test]
fn an_open_completion_does_not_edit_after_a_caret_move_or_tab_switch() {
    let _serial = perfkit::serial();
    let _ext = install("acme.caret", |m| m, &Script::new());
    let mut w = window();
    w.tab_mut().replace_text("abc");
    w.tab_mut().caret = 3..3;
    w.ext.completion.popup = Some(super::super::ext_complete::Popup::for_test(&w, 0..3, vec![("changed", None)]));
    w.tab_mut().caret = 1..3;
    with_shared(|sh| w.accept_completion(0, sh));
    assert_eq!(w.tab().text(), "abc");
    w.ext.completion.popup = Some(super::super::ext_complete::Popup::for_test(&w, 0..3, vec![("changed", None)]));
    with_shared(|sh| w.run(Command::NewTab, sh));
    with_shared(|sh| w.accept_completion(0, sh));
    assert_eq!(w.tabs[0].text(), "abc");
}

#[test]
fn lifecycle_change_keeps_pending_command_receiver_until_completion() {
    let _serial = perfkit::serial();
    let _ext = install("acme.pending", |m| m, &Script::new());
    let mut w = window();
    w.sync_ext_lifecycle();
    let (_send, receive) = std::sync::mpsc::sync_channel(1);
    w.ext.command = Some(super::CommandJob {
        handle: 0,
        title: "Test".into(),
        uid: w.tab().uid,
        revision: w.tab().revision,
        runtime_generation: ext::runtime_key(),
        range: 0..0,
        cancel: Arc::default(),
        receive,
    });
    ext::runtime().unwrap().set_enabled("acme.pending", false).unwrap();
    w.sync_ext_lifecycle();
    assert!(w.ext.command.is_some(), "lifecycle changes must not drop in-flight workers");
}

#[test]
fn completion_popup_cannot_be_accepted_after_extension_disable() {
    let _serial = perfkit::serial();
    let _ext = install("acme.popup", |m| m, &Script::new());
    let mut w = window();
    w.tab_mut().replace_text("abc");
    w.ext.completion.popup = Some(super::super::ext_complete::Popup::for_test(&w, 0..3, vec![("changed", None)]));
    ext::runtime().unwrap().set_enabled("acme.popup", false).unwrap();
    with_shared(|sh| w.accept_completion(0, sh));
    assert_eq!(w.tab().text(), "abc");
}

#[test]
fn selection_only_commands_need_a_selection_and_messages_become_toasts() {
    let _serial = perfkit::serial();
    let selection_only =
        |m: String| m.replace(r#""title":"Test Command""#, r#""title":"Test Command","input":"selection""#);
    let _ext = install(
        "acme.wsel",
        selection_only,
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"hi"}"#)),
    );
    let mut w = window();
    w.tab_mut().replace_text("abc");
    with_shared(|sh| w.run(Command::Extension(handle()), sh));
    assert!(w.ext.command.is_none() && w.debug_status().contains("Select some text first"));
    w.tab_mut().caret = 0..1;
    with_shared(|sh| {
        w.run(Command::Extension(handle()), sh);
        wait(&mut w, sh);
    });
    assert!(w.debug_status().contains("hi"), "{}", w.debug_status());
    assert_eq!(w.tab().text(), "abc");
    with_shared(|sh| w.run(Command::Extension(987_654), sh));
    assert!(w.debug_status().contains("no longer available"));

    let mut native = window();
    let rich = doc_codecs::rich::RichDoc::from_markdown("Keep this");
    native.tab_mut().native_doc = Some(crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(rich)));
    with_shared(|sh| native.insert_snippet(handle(), sh));
    assert_eq!(native.tab().doc.buffer().len(), 0);
    assert!(native.tab().native_export_markdown().contains("Keep this"));
}

#[test]
fn extension_commands_appear_in_the_palette_and_the_panel_actions_apply() {
    let _serial = perfkit::serial();
    let _ext = install("acme.wpal", |m| m, &Script::new());
    let mut palette = PaletteState::default();
    palette.open();
    let items = palette.matching(None);
    assert!(items
        .iter()
        .any(|i| i.label == "Test Command [Test acme.wpal]" && i.command == Command::Extension(handle())));
    let mut w = window();
    with_shared(|sh| {
        w.ext_action(ExtAction::SetEnabled("acme.wpal".into(), false), sh);
        wait(&mut w, sh);
        assert!(ext::table().is_empty(), "disabling removes its commands");
        w.ext_action(ExtAction::SetEnabled("acme.wpal".into(), true), sh);
        wait(&mut w, sh);
        assert_eq!(ext::table().len(), 1);
        w.ext_action(ExtAction::SetDeveloperMode(true), sh);
        assert!(sh.settings.developer_mode);
        w.ext_action(ExtAction::Uninstall("acme.wpal".into()), sh);
        wait(&mut w, sh);
        assert!(ext::table().is_empty() && w.debug_status().contains("Uninstalled"));
        w.ext_action(ExtAction::Rollback("acme.wpal".into()), sh);
        wait(&mut w, sh);
        assert!(w.debug_status().contains("not installed"));
    });
}

#[test]
fn install_flow_inspects_off_thread_then_asks() {
    let _serial = perfkit::serial();
    let _ext = install("acme.wflow", |m| m, &Script::new());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.dpx");
    std::fs::write(
        &path,
        package::build(&Script::new().wasm(), testkit::manifest("acme.wnew", "2.1.0").as_bytes()).unwrap(),
    )
    .unwrap();
    let mut w = window();
    w.ext_file_chosen(false, path);
    with_shared(|sh| wait(&mut w, sh));
    let consent = w.ext.consent.take().unwrap();
    let lines = crate::window::ext_consent::summary(&consent);
    assert_eq!(lines[0], "Test acme.wnew 2.1.0 (new)");
    assert!(lines.contains(&"UNSIGNED".to_owned()));
    assert!(lines.iter().any(|l| l.starts_with("Permission: document:read")));
    assert!(lines.iter().any(|l| l.starts_with("Permission: document:replace")));
    assert!(lines.iter().any(|l| l == "Command: Test Command"));
    assert!(lines.iter().any(|l| l.starts_with("SHA-256: ") && l.len() == 9 + 64));
    w.confirm_install(consent);
    with_shared(|sh| wait(&mut w, sh));
    assert!(w.debug_status().contains("Installed Test acme.wnew 2.1.0"));
    assert_eq!(ext::table().len(), 2);
    w.ext_file_chosen(false, dir.path().join("missing.dpx"));
    with_shared(|sh| wait(&mut w, sh));
    assert!(w.ext.consent.is_none() && w.debug_status().contains("Cannot install"));
}

#[test]
fn snippets_are_offered_for_their_file_types_and_insert_at_the_caret() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let manifest = r#"{"schema":1,"id":"acme.snips","version":"1.0.0","name":"Snips","api":1,"contributes":{"snippets":[
        {"prefix":"sel","title":"Select all","body":"select * from ${1:table}","extensions":["sql"]},
        {"prefix":"hi","title":"Greeting","body":"hello $0!"}]}}"#;
    let bytes = package::build(&package::EMPTY_MODULE, manifest.as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    ext::set_runtime(Some(runtime));
    let _guard = Installed { _dir: dir };
    let mut palette = PaletteState::default();
    palette.open_with("snippet: ");
    let labels = |ext| palette.matching(ext).into_iter().map(|i| i.label.into_owned()).collect::<Vec<_>>();
    assert_eq!(labels(Some("sql")), ["Snippet: Select all (sel) [Snips]", "Snippet: Greeting (hi) [Snips]"]);
    assert_eq!(labels(Some("txt")), ["Snippet: Greeting (hi) [Snips]"], "file-type snippets stay with their type");
    let Command::Snippet(handle) = palette.matching(Some("sql"))[0].command else { panic!("a snippet row") };
    let mut w = window();
    w.tab_mut().replace_text("-- q\n");
    w.tab_mut().caret = 5..5;
    with_shared(|sh| w.run(Command::Snippet(handle), sh));
    assert_eq!(w.tab().text(), "-- q\nselect * from table");
    assert_eq!(w.tab().pending_select, Some(19..24));
    with_shared(|sh| w.run(Command::InsertSnippet, sh));
    assert!(w.palette.open);
    with_shared(|sh| w.run(Command::Snippet(424_242), sh));
    assert!(w.debug_status().contains("no longer available"));
}

#[test]
fn completion_asks_providers_on_a_worker_and_inserts_as_one_undo_step() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let manifest = r#"{"schema":1,"id":"acme.comp","version":"1.0.0","name":"Comp","api":1,"permissions":["document:read"],"contributes":{"providers":[
        {"id":"words","kind":"completion","title":"Words","extensions":["md"]}]}}"#;
    let script = Script::new().reply(
        testkit::KIND_COMPLETE,
        Reply::ok(r#"{"items":[{"label":"println","detail":"macro"},{"label":"print"}]}"#),
    );
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    ext::set_runtime(Some(runtime));
    let _guard = Installed { _dir: dir };
    let mut w = window();
    w.tab_mut().replace_text("say pri");
    w.tab_mut().caret = 7..7;
    with_shared(|sh| w.run(Command::Complete, sh));
    assert!(w.debug_status().contains("No completion provider"), "untitled files are not .md files");
    let path = tempfile::tempdir().unwrap();
    let file = path.path().join("a.md");
    std::fs::write(&file, "say pri").unwrap();
    with_shared(|sh| {
        w.open_path(&file, sh);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while w.tab().path().is_none() {
            assert!(std::time::Instant::now() < deadline, "the file did not open");
            w.poll_open_jobs(sh);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    w.tab_mut().caret = 7..7;
    with_shared(|sh| {
        w.run(Command::Complete, sh);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while w.ext.completion.popup.is_none() {
            assert!(std::time::Instant::now() < deadline, "no completion answer");
            w.poll_completion();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    let before = w.tab().revision;
    with_shared(|sh| w.accept_completion(0, sh));
    assert_eq!(w.tab().text(), "say println");
    assert!(w.ext.completion.popup.is_none());
    w.tab_mut().undo();
    assert_eq!(w.tab().text(), "say pri");
    assert!(w.tab().revision > before);
    // A popup for an old revision is closed instead of applied.
    with_shared(|sh| {
        w.tab_mut().caret = 7..7;
        w.run(Command::Complete, sh);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while w.ext.completion.popup.is_none() {
            assert!(std::time::Instant::now() < deadline);
            w.poll_completion();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    w.tab_mut().replace_text("typed meanwhile");
    w.poll_completion();
    assert!(w.ext.completion.popup.is_none());
}

#[test]
fn replacement_runtime_with_same_generation_rejects_old_results() {
    let _serial = perfkit::serial();
    let runtime = Runtime::start(StartOptions::default());
    let generation = runtime.generation();
    ext::set_runtime(Some(runtime));
    let _guard = Installed { _dir: tempfile::tempdir().unwrap() };
    let mut w = window();
    w.tab_mut().replace_text("original");
    let (send, receive) = mpsc::sync_channel(1);
    let old_key = ext::runtime_key();
    send.send(CommandResult::Replace("stale".into())).unwrap();
    w.ext.command = Some(CommandJob {
        handle: 0,
        title: "Test".into(),
        uid: w.tab().uid,
        revision: w.tab().revision,
        runtime_generation: old_key,
        range: 0..8,
        cancel: Arc::default(),
        receive,
    });
    let replacement = Runtime::start(StartOptions::default());
    assert_eq!(replacement.generation(), generation);
    ext::set_runtime(Some(replacement));
    assert_ne!(ext::runtime_key(), old_key);
    let ctx = w.open_jobs.context.clone().unwrap_or_default();
    with_shared(|sh| w.poll_ext_jobs(&ctx, sh));
    assert_eq!(w.tab().text(), "original");
}

#[test]
fn context_menu_entries_filter_by_slot() {
    let _serial = perfkit::serial();
    let add_menus =
        |m: String| m.replace(r#""title":"Test Command""#, r#""title":"Test Command","context_menu":["editor","tab"]"#);
    let _ext = install("acme.cmenu", add_menus, &Script::new());
    let ed = ext::context_menu(extensions::manifest::ContextMenuSlot::Editor);
    assert_eq!(ed.len(), 1);
    assert_eq!(ed[0].1, "Test Command");
    let tb = ext::context_menu(extensions::manifest::ContextMenuSlot::Tab);
    assert_eq!(tb.len(), 1);
    assert_eq!(tb[0].1, "Test Command");
    let ex = ext::context_menu(extensions::manifest::ContextMenuSlot::Explorer);
    assert!(ex.is_empty());
}

#[test]
fn tab_document_meta_populates_language_and_caret() {
    let mut w = window();
    w.tab_mut().replace_text("first line\nsecond line");
    w.tab_mut().caret = 14..14;
    let meta = super::tab_document_meta(w.tab());
    assert_eq!(meta.caret_line, Some(2));
    assert_eq!(meta.caret_col, Some(4));
    assert_eq!(meta.selection_len, Some(0));
}

#[test]
fn contributed_view_renders_and_converts_model() {
    let _serial = perfkit::serial();
    let add_view = |m: String| {
        m.replace(
            r#""commands":["#,
            r#""views":[{"id":"board","title":"Board","default_slot":"primary","icon":"list"}],"commands":["#,
        )
    };
    let _ext = install("acme.view", add_view, &Script::new());
    let views = ext::views();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].title, "Board");
    assert_eq!(super::super::ext_views::dock_id(&views[0]), "ext:acme.view/board");
}
