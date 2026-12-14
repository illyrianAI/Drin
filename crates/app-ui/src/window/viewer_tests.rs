//! Paged-viewer and ordinary-open behavior tests.
use super::*;
use crate::shared::Shared;

#[test]
fn follow_mode_reads_new_log_text_without_loading_a_document() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.txt");
    std::fs::write(&path, "first").unwrap();
    let ctx = egui::Context::default();
    let mut viewer = Viewer::new(path.clone());
    viewer.follow = true;
    viewer.tick_follow(&ctx);
    drain(&mut viewer);
    assert_eq!(viewer.display, "first");
    std::fs::write(path, "first\nsecond").unwrap();
    viewer.next_follow = Instant::now();
    viewer.tick_follow(&ctx);
    drain(&mut viewer);
    assert_eq!(viewer.display, "first\nsecond");
    assert!(viewer.tail_stamp.is_some());
}

fn drain(viewer: &mut Viewer) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while viewer.receive.is_some() && Instant::now() < deadline {
        viewer.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(viewer.receive.is_none());
    assert!(viewer.error.is_none(), "{:?}", viewer.error);
}

#[test]
fn normal_open_never_silently_falls_back_to_read_only() {
    let _serial = perfkit::serial();
    for other_bytes in [super::super::files::DOCUMENT_BUDGET, super::super::files::DOCUMENT_BUDGET - 4096] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        let original = "hello\n".repeat(2048);
        std::fs::write(&path, &original).unwrap();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        window.tab_mut().replace_text("unsaved work");
        window.open_jobs.context = Some(egui::Context::default());
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: other_bytes,
        };
        window.open_path(&path, &mut sh);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while window.open_jobs.paths().next().is_some() && std::time::Instant::now() < deadline {
            window.poll_open_jobs(&mut sh);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(window.open_jobs.paths().next().is_none(), "open completed");
        assert!(window.viewer.is_none(), "ordinary Open must not create a read-only viewer");
        assert!(window.toast.is_some(), "explain why editable opening failed");
        assert_eq!(window.tabs.len(), 1);
        assert_eq!(window.tab().text(), "unsaved work");
        assert!(window.tab().is_dirty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }
}
#[test]
fn tab_limit_does_not_open_a_read_only_viewer() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.txt");
    std::fs::write(&path, "original").unwrap();
    let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    window.tab_mut().replace_text("unsaved work");
    window.tabs.extend((1..super::super::files::MAX_LOADED_TABS).map(|n| crate::tab::Tab::untitled(n as u32 + 1)));
    window.open_jobs.context = Some(egui::Context::default());
    let mut settings = app_io::Settings::default();
    let mut spawn = Vec::new();
    let mut shared = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    window.open_path(&path, &mut shared);
    window.poll_open_jobs(&mut shared);
    assert!(window.viewer.is_none());
    assert!(window.toast.as_ref().is_some_and(|(text, _)| text.contains("editing")));
    assert_eq!(window.tab().text(), "unsaved work");
    assert_eq!(window.tabs.len(), super::super::files::MAX_LOADED_TABS);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "original");
}

#[test]
fn explicitly_requested_viewer_keeps_text_and_hex_paging_available() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file.txt");
    std::fs::write(&path, "hello").unwrap();
    let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    window.tab_mut().replace_text("unsaved work");
    window.open_jobs.context = Some(egui::Context::default());
    window.open_viewer(path.clone());
    let viewer = window.viewer.as_mut().expect("explicit viewer");
    drain(viewer);
    assert_eq!(viewer.display, "hello");
    viewer.hex = true;
    viewer.render();
    assert!(viewer.display.contains("68 65 6c 6c 6f"));
    assert_eq!(window.tab().text(), "unsaved work");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "hello");
}

#[test]
fn viewer_go_to_byte_submits_on_enter_and_trims_whitespace() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bytes.txt");
    let mut data = vec![b'a'; PAGE_BYTES];
    data.extend_from_slice(b"SECOND_PAGE");
    std::fs::write(&path, &data).unwrap();
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx, &app_io::Settings::default());
    let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    window.open_jobs.context = Some(ctx.clone());
    window.open_viewer(path);
    drain(window.viewer.as_mut().unwrap());
    assert_eq!(window.viewer.as_ref().unwrap().page.as_ref().unwrap().offset, 0);

    let padded = format!("  {PAGE_BYTES}  ");
    window.viewer.as_mut().unwrap().offset = padded.clone();
    let mut offset_pos = egui::Pos2::ZERO;
    let run = |events: Vec<egui::Event>, window: &mut EditorWindow, offset_pos: &mut egui::Pos2| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = window.draw_viewer_page(ui);
            });
        });
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.text() == padded {
                    *offset_pos = t.pos + egui::vec2(6.0, 6.0);
                }
            }
        }
        out.textures_delta.clear();
    };
    run(vec![], &mut window, &mut offset_pos);
    assert_ne!(offset_pos, egui::Pos2::ZERO, "found Go to byte text field");
    let pos = offset_pos;
    run(
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        &mut window,
        &mut offset_pos,
    );
    run(
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        &mut window,
        &mut offset_pos,
    );
    drain(window.viewer.as_mut().unwrap());
    let viewer = window.viewer.as_ref().unwrap();
    assert_eq!(viewer.page.as_ref().unwrap().offset, PAGE_BYTES as u64);
    assert_eq!(viewer.display, "SECOND_PAGE");
}
