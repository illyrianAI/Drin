use super::*;
use app_io::Settings;

fn window() -> EditorWindow {
    EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]))
}

macro_rules! shared {
    ($settings:ident, $spawn:ident) => {
        Shared {
            settings: &mut $settings,
            spawn: &mut $spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        }
    };
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn saving_an_untitled_tab_opens_the_dialog_and_saves_when_it_is_accepted() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    w.tab_mut().replace_text("hello");
    assert!(w.tab().is_dirty());
    assert!(!w.save_tab(0, false, &mut sh), "the answer comes later");
    assert!(w.has_dialog() && w.has_prompt());

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.txt");
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    assert!(!w.tab().is_dirty());
    let target = app_io::files::canonicalize_or_clean(&target);
    assert_eq!(w.tab().path(), Some(target.as_path()));
    assert!(sh.settings.recent_files.contains(&target));
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn save_all_prompts_for_each_untitled_file_without_losing_a_dialog() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    w.tab_mut().replace_text("first");
    w.tabs.push(crate::tab::Tab::untitled(2));
    w.tabs[1].replace_text("second");
    let first = Purpose::SaveTab { uid: w.tabs[0].uid, revision: w.tabs[0].revision };
    let second = Purpose::SaveTab { uid: w.tabs[1].uid, revision: w.tabs[1].revision };
    assert!(!w.save_all(&mut sh));
    assert_eq!(w.dialog.as_ref().unwrap().purpose, first);
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    w.dialog = None;
    w.finish_dialog(first, vec![a.clone()], None, &mut sh);
    assert_eq!(w.dialog.as_ref().unwrap().purpose, second);
    w.dialog = None;
    w.finish_dialog(second, vec![b.clone()], None, &mut sh);
    assert!(!w.has_dirty());
    assert_eq!(std::fs::read_to_string(a).unwrap(), "first");
    assert_eq!(std::fs::read_to_string(b).unwrap(), "second");
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn close_window_waits_for_the_last_save_dialog() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    w.tab_mut().replace_text("important notes");
    assert!(!w.save_all_then(true, &mut sh));
    assert!(!w.closed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![path.clone()], None, &mut sh);
    assert!(w.closed);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "important notes");
}

#[test]
fn an_answer_for_a_tab_that_was_closed_meanwhile_writes_nothing() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("ghost.txt");
    w.finish_dialog(Purpose::SaveTab { uid: u64::MAX, revision: 0 }, vec![target.clone()], None, &mut sh);
    assert!(!target.exists());
    w.finish_dialog(Purpose::SaveTab { uid: w.tab().uid, revision: w.tab().revision }, vec![], None, &mut sh);
    assert_eq!(w.tabs.len(), 1);
}

#[test]
fn the_save_answer_follows_the_tab_even_after_tabs_before_it_close() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    w.tabs.push(crate::tab::Tab::untitled(2));
    w.tabs[1].replace_text("second");
    let purpose = Purpose::SaveTab { uid: w.tabs[1].uid, revision: w.tabs[1].revision };
    w.tabs.remove(0); // the index of the tab changed
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("second.txt");
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "second");
}

#[test]
fn open_answers_open_every_file_and_folder_answers_set_the_workspace() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    std::fs::write(&a, "A").unwrap();
    std::fs::write(&b, "B").unwrap();
    w.finish_dialog(Purpose::Open, vec![a, b], None, &mut sh);
    assert_eq!(w.tabs.len(), 2, "the pristine untitled tab was replaced");
    w.finish_dialog(Purpose::Folder, vec![dir.path().to_owned()], None, &mut sh);
    let expected = app_io::files::canonicalize_clean(dir.path()).unwrap();
    assert_eq!(sh.settings.workspace_root.as_deref(), Some(expected.as_path()));
    assert!(sh.settings.show_sidebar);
    w.finish_dialog(Purpose::Folder, vec![], None, &mut sh);
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn open_and_open_folder_start_the_in_house_dialog_without_blocking() {
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    w.open_dialog(&mut sh);
    assert!(w.has_dialog());
    w.dialog = None;
    w.open_folder_dialog(&mut sh);
    assert!(w.has_dialog());
}

#[test]
fn open_viewer_dialog_toasts_immediately_when_viewer_is_already_open() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.log");
    std::fs::write(&path, "hello").unwrap();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let sh = shared!(settings, spawn);
    let mut w = window();
    w.open_jobs.context = Some(egui::Context::default());
    w.open_viewer(path);
    assert!(w.viewer.is_some());

    w.open_viewer_dialog(&sh);
    assert!(!w.has_dialog(), "must not open a file dialog when a viewer is already open");
    assert!(
        w.toast.as_ref().is_some_and(|(msg, _)| msg.contains("Close the current read-only viewer first")),
        "expected immediate viewer toast, got {:?}",
        w.toast
    );
}

#[test]
fn stale_save_picker_cannot_overwrite_or_close_a_reloaded_tab() {
    let _serial = perfkit::serial();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let target = dir.path().join("target.txt");
    std::fs::write(&source, "before").unwrap();
    std::fs::write(&target, "keep").unwrap();
    w.open_path(&source, &mut sh);
    let uid = w.tab().uid;
    assert!(!w.save_tab(0, true, &mut sh));
    let purpose = w.dialog.take().unwrap().purpose;
    w.save_continuation = Some(SaveContinuation::CloseTab);
    std::fs::write(&source, "adjusted on disk").unwrap();
    w.tab_mut().reload().unwrap();
    assert_eq!(w.tab().uid, uid);
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "keep");
    assert_eq!(w.tab().text(), "adjusted on disk");
    assert!(w.save_continuation.is_none() && w.save_flow_failed);
    assert!(!w.has_save_pending());
}

#[test]
fn save_picker_refuses_another_open_tab_before_hygiene() {
    let _serial = perfkit::serial();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    sh.settings.insert_final_newline = true;
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.txt");
    std::fs::write(&target, "keep").unwrap();
    w.open_path(&target, &mut sh);
    w.tab_mut().replace_text("other draft");
    w.tabs.push(crate::tab::Tab::untitled(2));
    w.tabs[1].replace_text("my draft");
    assert!(!w.save_tab(1, true, &mut sh));
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "keep");
    assert_eq!(w.tabs[0].text(), "other draft");
    assert_eq!(w.tabs[1].text(), "my draft");
    assert!(w.tabs[1].path().is_none() && w.tabs[1].is_dirty());
    assert!(w.save_flow_failed);
}

#[cfg(unix)]
#[test]
fn save_picker_uses_open_identity_for_a_symlink_destination() {
    let _serial = perfkit::serial();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.txt");
    let alias = dir.path().join("alias.txt");
    std::fs::write(&target, "old").unwrap();
    std::os::unix::fs::symlink("target.txt", &alias).unwrap();
    w.tab_mut().replace_text("first");
    assert!(!w.save_tab(0, true, &mut sh));
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![alias.clone()], app_io::FileStamp::of(&alias), &mut sh);
    assert!(alias.is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
    w.tabs.push(crate::tab::Tab::untitled(2));
    w.tabs[1].replace_text("second");
    assert!(!w.save_tab(1, true, &mut sh));
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
    assert_eq!(w.tabs[0].path(), Some(target.canonicalize().unwrap().as_path()));
    assert_eq!(w.tabs[0].title(), "target.txt");
    assert!(w.tabs[1].is_dirty() && w.tabs[1].path().is_none());
}

#[test]
fn save_picker_cannot_replace_a_file_changed_after_confirmation() {
    let _serial = perfkit::serial();
    for existing in [true, false] {
        let (mut settings, mut spawn) = (Settings::default(), Vec::new());
        let mut sh = shared!(settings, spawn);
        let mut w = window();
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        if existing {
            std::fs::write(&target, "before").unwrap();
        }
        let approved = app_io::FileStamp::of(&target);
        w.tab_mut().replace_text("my draft");
        assert!(!w.save_all_then(true, &mut sh));
        let purpose = w.dialog.take().unwrap().purpose;
        std::fs::write(&target, "updated on disk").unwrap();
        w.finish_dialog(purpose, vec![target.clone()], approved, &mut sh);
        assert_eq!(std::fs::read_to_string(target).unwrap(), "updated on disk");
        assert!(w.save_flow_failed && !w.closed);
        assert!(w.tab().path().is_none() && w.tab().is_dirty());
        assert_eq!(w.tab().text(), "my draft");
    }
}

#[test]
fn save_picker_protects_files_in_other_windows() {
    let _serial = perfkit::serial();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.txt");
    std::fs::write(&target, "keep").unwrap();
    sh.dirty_paths = std::slice::from_ref(&target);
    w.tab_mut().replace_text("my draft");
    assert!(!w.save_tab(0, true, &mut sh));
    assert!(w.save_picker_pending());
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "keep");
    assert!(w.tab().path().is_none() && w.tab().is_dirty());
    assert!(w.save_flow_failed);
}

#[test]
fn conversion_picker_cannot_export_reloaded_content_under_the_same_tab_id() {
    let _serial = perfkit::serial();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.md");
    std::fs::write(&target, "unchanged destination").unwrap();
    w.tab_mut().replace_text("before reload");
    let uid = w.tab().uid;
    w.start_export_converted("md");
    let purpose = w.dialog.take().unwrap().purpose;
    w.tab_mut().apply_reload(crate::tab::Tab::scratch("after reload", 2));
    assert_eq!(w.tab().uid, uid);
    w.finish_dialog(purpose, vec![target.clone()], app_io::FileStamp::of(&target), &mut sh);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "unchanged destination");
    assert!(!w.has_export_pending());

    let current = dir.path().join("current.md");
    w.start_export_converted("md");
    let purpose = w.dialog.take().unwrap().purpose;
    w.finish_dialog(purpose, vec![current.clone()], None, &mut sh);
    assert_eq!(std::fs::read_to_string(current).unwrap(), "after reload");
}

#[test]
fn image_picker_cannot_insert_into_a_reloaded_document() {
    let _serial = perfkit::serial();
    let (mut settings, mut spawn) = (Settings::default(), Vec::new());
    let mut sh = shared!(settings, spawn);
    let mut w = window();
    let office = |text: &str| {
        crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(
            doc_codecs::rich::RichDoc::from_markdown(text),
        ))
    };
    w.tab_mut().native_doc = Some(office("before"));
    let uid = w.tab().uid;
    w.start_insert_doc_image(uid, 1, &sh);
    let purpose = w.dialog.take().unwrap().purpose;
    let mut replacement = crate::tab::Tab::untitled(2);
    replacement.native_doc = Some(office("after"));
    w.tab_mut().apply_reload(replacement);
    assert_eq!(w.tab().uid, uid);
    let revision = w.tab().revision;
    w.open_jobs.context = Some(egui::Context::default());
    w.finish_dialog(purpose, vec!["should-not-be-read.bmp".into()], None, &mut sh);
    assert!(!w.has_export_pending());
    assert_eq!(w.tab().revision, revision);
    assert!(!w.tab().is_dirty());
    assert!(w.toast.as_ref().is_some_and(|(text, _)| text.contains("changed or closed")));
}
