use super::*;
use crate::{panels::tab_drop, tab::Tab};
fn strip(app: &mut DrinApp, index: usize) {
    let ctx = Context::default();
    app.windows[index].attach_context(&ctx);
    tab_drop::store(
        &ctx,
        tab_drop::Zone {
            rect: egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(800.0, 60.0)),
            tabs: app.windows[index]
                .tabs
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    (
                        t.uid,
                        egui::Rect::from_min_max(
                            egui::pos2(i as f32 * 100.0, 20.0),
                            egui::pos2((i + 1) as f32 * 100.0, 60.0),
                        ),
                    )
                })
                .collect(),
        },
    );
}
#[test]
fn visible_detach_is_provisional_and_cancel_restores_order_and_history() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.windows[0].tabs[0].replace_text("before");
    a.windows[0].tabs[0].replace_text("unsaved");
    a.windows[0].tabs[0].editor_scroll = egui::vec2(10.0, 120.0);
    a.windows[0].tabs[0].view.offset = egui::vec2(15.0, 240.0);
    let uid = a.windows[0].tabs[0].uid;
    a.windows[0].tabs.push(Tab::untitled(2));
    let second = a.windows[0].tabs[1].uid;
    strip(&mut a, 0);
    a.begin_drag(0, uid);
    assert!(a.drag_motion(Some((0, egui::pos2(100.0, 30.0))), true).is_empty());
    let requests = a.drag_motion(None, true);
    assert!(matches!(requests.as_slice(), [Request::Open(1, _), Request::AttachDrag(1)]));
    assert_eq!(a.windows[0].tabs[0].uid, uid);
    let requests = a.window_opened(1, &Context::default());
    assert!(!requests.contains(&Request::Close(0)));
    assert_eq!(a.windows.len(), 2);
    assert_eq!(a.windows[1].tabs[0].uid, uid);
    assert!(!a.windows[0].drag_window);
    assert!(a.windows[1].drag_window);
    a.windows[1].tabs[0].editor_scroll = egui::Vec2::ZERO;
    a.windows[1].tabs[0].view.offset = egui::Vec2::ZERO;
    let requests = a.end_drag(true, None);
    assert!(requests.contains(&Request::Close(1)));
    assert_eq!(a.windows.len(), 1);
    assert_eq!(a.windows[0].tabs.iter().map(|t| t.uid).collect::<Vec<_>>(), vec![uid, second]);
    assert_eq!(a.windows[0].tabs[0].text(), "unsaved");
    assert!(!a.windows[0].drag_window);
    assert_eq!(a.windows[0].tabs[0].editor_scroll, egui::vec2(10.0, 120.0));
    assert_eq!(a.windows[0].tabs[0].view.offset, egui::vec2(15.0, 240.0));
    a.windows[0].tabs[0].undo();
    assert_eq!(a.windows[0].tabs[0].text(), "before");
}
#[test]
fn last_document_uses_existing_window_and_fallback_waits_for_release() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.windows[0].tabs[0].replace_text("only document");
    let uid = a.windows[0].tabs[0].uid;
    a.begin_drag(0, uid);
    assert!(a.drag_motion(None, false).is_empty());
    assert_eq!(a.windows.len(), 1);
    assert_eq!(a.drag_motion(None, true), vec![Request::AttachDrag(0)]);
    a.end_drag(false, None);
    assert_eq!(a.windows.len(), 1);
    assert_eq!(a.windows[0].tabs[0].uid, uid);
    a.begin_drag(0, uid);
    let requests = a.end_drag(false, None);
    assert!(matches!(requests.as_slice(), [Request::Open(1, _)]));
}
#[test]
fn native_failure_keeps_document_and_cross_window_commit_moves_it_once() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.windows[0].tabs[0].replace_text("valuable");
    a.windows[0].tabs.push(Tab::untitled(2));
    let uid = a.windows[0].tabs[0].uid;
    a.begin_drag(0, uid);
    a.drag_motion(None, true);
    assert!(a.cancel_transfer_window(1, "create failed"));
    a.end_drag(true, None);
    assert_eq!(a.windows[0].tabs[0].text(), "valuable");
    a.add_window(window_spec(None));
    strip(&mut a, 1);
    a.begin_drag(0, uid);
    a.end_drag(false, Some((2, egui::pos2(20.0, 30.0))));
    assert_eq!(a.windows.iter().flat_map(|w| &w.tabs).filter(|t| t.uid == uid).count(), 1);
    assert_eq!(a.windows[1].tabs[0].uid, uid);
}
#[test]
fn drops_deduplicate_across_windows_without_replacing_dirty_text() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.add_window(window_spec(None));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ë.txt");
    std::fs::write(&path, "disk").unwrap();
    let canonical = app_io::files::canonicalize_clean(&path).unwrap();
    a.windows[0].tabs[0] = Tab::open(&canonical, 1).unwrap();
    a.windows[0].tabs[0].replace_text("unsaved");
    let requests = a.accept_drop(1, vec![path]);
    assert!(requests.contains(&Request::Focus(0)));
    assert_eq!(a.windows[0].tabs[0].text(), "unsaved");
    assert!(a.windows[1].session_state().files.is_empty());
    a.accept_drop(1, vec![dir.path().to_owned(), PathBuf::from("https://host/file")]);
    assert!(a.windows[1].session_state().files.is_empty());
}

#[test]
fn a_drag_reserves_the_source_against_concurrent_external_opens() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    let uid = a.windows[0].tabs[0].uid;
    a.begin_drag(0, uid);
    let mut requests = Vec::new();
    assert!(a.accept_external(&[PathBuf::from("/pending.txt")], &mut requests).is_err());
    a.accept_drop(0, vec![PathBuf::from("/pending.txt")]);
    assert!(a.windows[0].session_state().files.is_empty());
    a.end_drag(true, None);
    assert!(a.accept_external(&[PathBuf::from("/pending.txt")], &mut requests).is_ok());
}

#[test]
fn thumbnail_is_requested_only_for_the_starting_frame_and_window() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    assert!(a.drag_preview_rect(0).is_none());
    strip(&mut a, 0);
    a.windows[0].begin_drag = Some(a.windows[0].tabs[0].uid);
    assert_eq!(a.drag_preview_rect(0).unwrap().top(), 20.0);
    assert!(a.drag_preview_rect(999).is_none());
    a.windows[0].begin_drag.take();
    assert!(a.drag_preview_rect(0).is_none());
}

#[test]
fn a_pending_open_must_finish_before_starting_a_drag() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.windows[0].queue_open(PathBuf::from("/loading.txt"), None);
    assert!(!a.windows[0].can_begin_drag());
    a.begin_drag(0, a.windows[0].tabs[0].uid);
    assert!(a.drag.is_none());
}

#[test]
fn fallback_release_over_source_editor_detaches_instead_of_cancelling() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.windows[0].tabs[0].replace_text("document");
    strip(&mut a, 0);
    let uid = a.windows[0].tabs[0].uid;
    a.begin_drag(0, uid);
    let position = Some((0, egui::pos2(100.0, 300.0)));
    assert!(a.drag_motion(position, false).is_empty());
    assert!(matches!(a.end_drag(false, position).as_slice(), [Request::Open(1, _)]));
}

#[test]
fn the_held_window_starts_with_tabs_and_restores_its_menu_afterwards() {
    let _serial = perfkit::serial();
    let mut a = tests::app();
    a.windows[0].tabs[0].replace_text("document");
    let ctx = Context::default();
    let top = |a: &mut DrinApp| {
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                    ..Default::default()
                },
                |ui| a.ui(0, ui),
            );
            output.textures_delta.clear();
        }
        tab_drop::strip_top(&ctx).unwrap()
    };
    let normal_top = top(&mut a);
    a.windows[0].drag_window = true;
    let held_top = top(&mut a);
    assert!(normal_top >= 25.0 && held_top <= 1.0, "menu/tab positions: {normal_top}, {held_top}");
    a.windows[0].drag_window = false;
    assert_eq!(top(&mut a), normal_top);
}
