use super::*;

fn window(key: u64) -> EditorWindow {
    EditorWindow::new(key, key == 0, app_shell::WindowSpec::new("Drin", "drin", [800.0, 600.0]))
}

#[test]
fn a_prompt_or_full_destination_keeps_the_original_tab_untouched() {
    let _serial = perfkit::serial();
    let mut source = window(0);
    let mut destination = window(1);
    source.tabs[0].replace_text("unsaved");
    let uid = source.tabs[0].uid;
    source.prompt = Some(Prompt::CloseWindow);
    assert!(!source.take_transferred(uid, &mut destination));
    source.prompt = None;
    destination.prompt = Some(Prompt::CloseWindow);
    assert!(!source.take_transferred(uid, &mut destination));
    destination.prompt = None;
    while destination.tabs.len() < files::MAX_LOADED_TABS {
        destination.tabs.push(Tab::untitled(1));
    }
    assert!(!source.take_transferred(uid, &mut destination));
    assert_eq!(source.tabs[0].text(), "unsaved");
    assert!(source.tabs[0].is_dirty());
    assert!(!source.closed);
}

#[test]
fn queued_files_keep_the_source_window_and_transfer_is_not_a_recently_closed_file() {
    let _serial = perfkit::serial();
    let mut source = window(0);
    let mut destination = window(1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.txt");
    std::fs::write(&path, "original").unwrap();
    source.tabs[0] = Tab::open(&path, 1).unwrap();
    source.queue_open(dir.path().join("pending.txt"), None);
    let uid = source.tabs[0].uid;
    assert!(source.take_transferred(uid, &mut destination));
    assert!(!source.closed);
    assert_eq!(source.tabs.len(), 1);
    assert!(source.closed_paths.is_empty());
    assert_eq!(destination.tabs[0].uid, uid);
    assert!(!source.take_transferred(u64::MAX, &mut destination));
}

#[test]
fn drop_reordering_respects_pinned_groups_and_the_active_document() {
    let _serial = perfkit::serial();
    let mut w = window(0);
    w.tabs[0].pinned = true;
    w.tabs.push(Tab::untitled(2));
    w.tabs.push(Tab::untitled(3));
    let ids: Vec<_> = w.tabs.iter().map(|t| t.uid).collect();
    w.active = 1;
    w.reorder_dropped(ids[2], Some(ids[0]));
    assert_eq!(w.tabs.iter().map(|t| t.uid).collect::<Vec<_>>(), [ids[0], ids[2], ids[1]]);
    assert_eq!(w.tab().uid, ids[1]);
    w.reorder_dropped(ids[0], None);
    assert_eq!(w.tabs[0].uid, ids[0]);
    w.reorder_dropped(u64::MAX, None);
    assert_eq!(w.tabs.len(), 3);
}

#[test]
fn transferred_unsaved_documents_keep_unique_titles_and_ids() {
    let _serial = perfkit::serial();
    let mut source = window(0);
    let mut destination = window(1);
    source.tabs[0].replace_text("source");
    destination.tabs[0].replace_text("target");
    let uid = source.tabs[0].uid;
    assert!(source.take_transferred(uid, &mut destination));
    assert_eq!(destination.tab().uid, uid);
    assert_eq!(destination.tab().text(), "source");
    assert_ne!(destination.tabs[0].title(), destination.tabs[1].title());
}

#[test]
fn transferred_preview_restarts_in_the_destination_context() {
    let _serial = perfkit::serial();
    formats::registry::set_disabled([]);
    let mut source = window(0);
    let mut dest = window(1);
    let tab = source.tab_mut();
    tab.format = formats::registry::by_id("json").unwrap();
    tab.replace_text(&perfkit::data::json(100 * 1024));
    tab.settle_for_test();
    let uid = tab.uid;
    assert!(tab.preview_background(&egui::Context::default()).is_err());
    assert!(tab.has_preview_cache());
    assert!(source.take_transferred(uid, &mut dest));
    assert!(!dest.tab().has_preview_cache());
    let ctx = egui::Context::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !dest.tab().preview_is_current() && std::time::Instant::now() < deadline {
        let _ = dest.tab_mut().preview_background(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(dest.tab().preview_is_current());
}
