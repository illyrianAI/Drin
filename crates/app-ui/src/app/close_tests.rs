use super::*;

fn finish(app: &mut DrinApp, key: WindowKey) -> Vec<Request> {
    let mut requests = app.close_finished_documents(key);
    requests.extend(app.finish_window_close(key));
    requests
}

fn close_document(app: &mut DrinApp, index: usize) {
    app.windows[index].tabs[0].replace_text("saved document");
    app.windows[index].tabs[0].doc.mark_saved();
    app.windows[index].request_close_tab(0);
}

#[test]
fn save_picker_protects_clean_and_dirty_peer_tabs_only_while_open() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.add_window(window_spec(None));
    let peer = PathBuf::from("peer.txt");
    app.windows[1].tab_mut().doc.path = Some(peer.clone());
    assert!(app.protected_paths(0, false).is_empty());
    assert!(app.protected_paths(0, true).is_empty());
    app.run_in_window_for_test(0, crate::commands::Command::SaveAs);
    assert_eq!(app.protected_paths(0, false), std::slice::from_ref(&peer));
    app.windows[1].tab_mut().replace_text("edits");
    assert_eq!(app.protected_paths(0, false), [peer]);
}

#[test]
fn unrequested_host_exit_preserves_the_latest_unsaved_revision() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    let dir = tempfile::tempdir().unwrap();
    let store = || app_io::recovery::Recovery::at(dir.path().join("journal"));
    app.journal = Journal::new(Some(store()));
    app.windows[0].tab_mut().replace_text("previous checkpoint");
    app.journal.sync(&app.windows);
    app.windows[0].tab_mut().replace_text("last edits");
    app.on_exit();
    let records = store().list();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].bytes, b"last edits");
    app.windows[0].discard_window_changes();
    finish(&mut app, 0);
    assert!(app.exit_requested);
    app.on_exit();
    assert!(store().list().is_empty());
}

#[test]
fn last_document_closes_either_window_and_promotes_the_survivor() {
    let _serial = perfkit::serial();
    for closing in [0, 1] {
        let mut app = tests::app();
        app.add_window(window_spec(None));
        // Deliberately stale UI counts must not control lifetime.
        app.windows[closing].set_window_position(1, 1);
        app.focused_window = Some(closing as u64);
        close_document(&mut app, closing);
        let requests = finish(&mut app, closing as u64);
        let survivor = 1 - closing as u64;
        assert!(requests.contains(&Request::Close(closing as u64)));
        assert!(requests.contains(&Request::Focus(survivor)));
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.windows[0].key, survivor);
        assert!(app.windows[0].is_root);
        assert_eq!(app.focused_window, Some(survivor));
        assert!(!app.exit_requested && !app.quitting);
    }
}

#[test]
fn the_last_window_retains_welcome_and_a_later_new_window_does_not_close_it() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.windows[0].set_window_position(1, 8);
    close_document(&mut app, 0);
    assert!(finish(&mut app, 0).is_empty());
    assert_eq!(app.windows.len(), 1);
    assert!(!app.windows[0].closed);
    assert!(crate::panels::welcome::applies(&app.windows[0].tabs));
    app.add_window(window_spec(None));
    assert!(finish(&mut app, 0).is_empty());
    assert!(finish(&mut app, 1).is_empty());
    assert_eq!(app.windows.len(), 2, "empty windows need an explicit last-document close event");
}

#[test]
fn closing_or_not_yet_created_windows_do_not_count_as_survivors() {
    let _serial = perfkit::serial();
    for pending in [false, true] {
        let mut app = tests::app();
        app.add_window(window_spec(None));
        if pending {
            app.pending_transfers.insert(1, (0, 123));
        } else {
            app.windows[1].closed = true;
        }
        close_document(&mut app, 0);
        assert!(finish(&mut app, 0).is_empty());
        assert!(!app.windows[0].closed);
    }
}

#[test]
fn simultaneous_last_document_closes_leave_one_welcome_window() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.add_window(window_spec(None));
    close_document(&mut app, 0);
    close_document(&mut app, 1);
    assert!(finish(&mut app, 0).contains(&Request::Close(0)));
    assert!(finish(&mut app, 1).is_empty());
    assert_eq!(app.windows.len(), 1);
    assert!(!app.windows[0].closed && !app.quitting);
}

#[test]
fn external_files_join_the_survivor_after_the_original_window_closes() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.add_window(window_spec(None));
    app.focused_window = Some(0);
    close_document(&mut app, 0);
    finish(&mut app, 0);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("next.txt");
    let mut requests = Vec::new();
    app.accept_external(std::slice::from_ref(&file), &mut requests).unwrap();
    assert_eq!(app.windows[0].key, 1);
    assert!(app.windows[0].session_state().files.contains(&file));
    assert!(requests.contains(&Request::Focus(1)));
}

#[test]
fn closing_a_secondary_window_requests_memtrim() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.add_window(window_spec(None));
    app.windows[1].closed = true;
    let _ = memtrim::take_requested();
    let requests = app.finish_window_close(1);
    assert!(requests.contains(&Request::Close(1)));
    assert_eq!(app.windows.len(), 1);
    assert!(memtrim::take_requested(), "closing a secondary window must schedule memtrim");
}

#[test]
fn final_window_close_rechecks_edits_after_save_completion() {
    let _serial = perfkit::serial();
    for secondary in [false, true] {
        let mut app = tests::app();
        if secondary {
            app.add_window(window_spec(None));
        }
        let w = &mut app.windows[usize::from(secondary)];
        let key = w.key;
        w.tab_mut().replace_text("saved");
        w.tab_mut().doc.mark_saved();
        w.closed = true;
        // Simulate a queued edit applied later in the same frame as poll_save.
        w.tab_mut().replace_text("newer edit");
        assert!(app.finish_window_close(key).is_empty());
        assert!(!app.quitting && !app.exit_requested);
        let w = &app.windows[usize::from(secondary)];
        assert!(!w.closed && w.has_prompt());
        assert_eq!(w.tab().text(), "newer edit");
    }
}

#[test]
fn discard_authorizes_only_the_reviewed_revisions() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.add_window(window_spec(None));
    let w = &mut app.windows[1];
    w.tab_mut().replace_text("discarded");
    w.discard_window_changes();
    w.tab_mut().replace_text("newer edit");
    assert!(app.finish_window_close(1).is_empty());
    assert!(!app.windows[1].closed);
    assert_eq!(app.windows[1].tab().text(), "newer edit");
    app.windows[1].discard_window_changes();
    assert!(app.finish_window_close(1).contains(&Request::Close(1)));
    assert_eq!(app.windows.len(), 1);
}

#[test]
fn quit_and_save_all_wait_for_a_secondary_transform() {
    let _serial = perfkit::serial();
    let mut app = tests::app();
    app.add_window(window_spec(None));
    let ctx = Context::default();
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
    let w = &mut app.windows[1];
    w.activate_document(0);
    w.attach_context(&ctx);
    w.tab_mut().replace_text("{\"x\":1}");
    w.tab_mut().doc.mark_saved();
    w.tab_mut().format = formats::registry::by_id("json").unwrap();
    w.run_cmd_for_test(crate::commands::Command::FormatDoc, &mut sh);
    assert!(w.has_transform_job_for_test());
    app.request_quit = true;
    app.process_quit_request();
    assert!(!app.quitting && !app.exit_requested);
    app.quit_prompt = true;
    app.quit_after_save = true;
    assert!(!app.after_frame(0, &ctx).contains(&Request::Exit));
    assert!(app.quit_after_save);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.windows[1].has_transform_job_for_test() && std::time::Instant::now() < deadline {
        app.windows[1].poll_transform_for_test(&mut sh);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(app.windows[1].has_dirty());
    assert!(!app.after_frame(1, &ctx).contains(&Request::Exit));
    assert!(!app.quit_after_save && app.quit_prompt);
}
