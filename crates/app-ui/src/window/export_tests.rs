use super::{export::ExportRequest, EditorWindow};
use crate::tab::Tab;
#[cfg(not(any(windows, target_os = "macos")))]
use crate::{commands::Command, shared::Shared};
use app_io::FileStamp;
#[cfg(not(any(windows, target_os = "macos")))]
use app_io::Settings;
use app_shell::WindowSpec;

fn window() -> EditorWindow {
    formats::registry::set_disabled([]);
    EditorWindow::new(1, true, WindowSpec::new("test", "test", [800.0, 600.0]))
}
#[cfg(not(any(windows, target_os = "macos")))]
fn shared<'a>(settings: &'a mut Settings, spawn: &'a mut Vec<Vec<std::path::PathBuf>>) -> Shared<'a> {
    Shared { settings, spawn, quitting: false, request_quit: false, dirty_paths: &[], other_document_bytes: 0 }
}
fn ready_tab() -> Tab {
    formats::registry::set_disabled([]);
    let mut tab = Tab::untitled(1);
    tab.format = formats::registry::by_id("markdown").unwrap();
    tab.replace_text("# export\n");
    assert!(tab.preview().is_ok());
    tab
}
fn pending(w: &mut EditorWindow) {
    let tab = w.tab();
    w.pending_export = Some(ExportRequest { uid: tab.uid, revision: tab.revision, format: tab.format.clone() });
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn export_command_opens_save_dialog_without_writing_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("notes.md");
    let sibling = dir.path().join("notes.html");
    std::fs::write(&source, "# source\n").unwrap();
    std::fs::write(&sibling, "valuable existing HTML").unwrap();
    let mut w = window();
    w.tabs[0] = Tab::open(&source, 1).unwrap();
    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.export-html", true);
    let mut spawn = Vec::new();
    w.debug_run(Command::ExportHtml, &mut shared(&mut settings, &mut spawn));
    assert!(w.has_dialog() && w.pending_export.is_some());
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "valuable existing HTML");
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "# source\n");
}

#[test]
fn confirmed_destination_writes_html_and_preserves_document_state() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("out.html");
    let mut w = window();
    w.tabs[0] = ready_tab();
    let before = w.tab().doc.buffer().to_string();
    let revision = w.tab().revision;
    pending(&mut w);
    w.finish_export(vec![destination.clone()], FileStamp::of(&destination));
    assert!(std::fs::read_to_string(destination).unwrap().contains("<!DOCTYPE html>"));
    assert_eq!(w.tab().doc.buffer().to_string(), before);
    assert_eq!(w.tab().revision, revision);
    assert!(w.tab().is_dirty(), "export preserves the pre-existing dirty state");
    assert!(w.pending_export.is_none());
}

#[test]
fn stale_or_invalid_preview_never_writes() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("changed.html");
    let mut w = window();
    w.tabs[0] = ready_tab();
    pending(&mut w);
    w.tab_mut().replace_text("# changed\n");
    w.finish_export(vec![destination.clone()], FileStamp::of(&destination));
    assert!(!destination.exists());

    let destination = dir.path().join("invalid.html");
    let mut invalid = window();
    let mut tab = Tab::untitled(1);
    tab.format = formats::registry::by_id("json").unwrap();
    tab.replace_text("{\"old\":true}");
    assert!(tab.preview().unwrap().preview.is_some());
    tab.replace_text("{");
    let state = tab.preview().unwrap();
    assert!(state.error.is_some() && state.preview.is_some(), "the last good tree is retained");
    invalid.tabs[0] = tab;
    pending(&mut invalid);
    invalid.finish_export(vec![destination.clone()], FileStamp::of(&destination));
    assert!(!destination.exists());
}

#[test]
fn cancelled_export_clears_pending_request() {
    let mut w = window();
    w.tabs[0] = ready_tab();
    pending(&mut w);
    w.finish_export(Vec::new(), None);
    assert!(w.pending_export.is_none());
}

#[test]
fn export_stays_bound_to_uid_revision_and_format() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("wrong.html");
    let mut w = window();
    w.tabs[0] = ready_tab();
    pending(&mut w);
    w.tab_mut().format = formats::registry::by_id("json").unwrap();
    w.finish_export(vec![destination.clone()], FileStamp::of(&destination));
    assert!(!destination.exists());
}

#[test]
fn active_tab_switch_still_exports_captured_uid() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("captured.html");
    let mut w = window();
    w.tabs[0] = ready_tab();
    let uid = w.tab().uid;
    let mut other = ready_tab();
    other.replace_text("# other document\n");
    w.tabs.push(other);
    pending(&mut w);
    w.active = 1;
    w.finish_export(vec![destination.clone()], FileStamp::of(&destination));
    let html = std::fs::read_to_string(&destination).unwrap();
    assert!(html.contains("<h1>export</h1>"));
    assert!(!html.contains("other document"));
    assert_eq!(w.tabs.iter().find(|t| t.uid == uid).unwrap().doc.buffer().to_string(), "# export\n");
}

#[test]
fn source_aliases_are_refused_including_deleted_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("note.md");
    std::fs::write(&source, "# source\n").unwrap();
    let mut w = window();
    w.tabs[0] = Tab::open(&source, 1).unwrap();
    pending(&mut w);
    w.finish_export(vec![source.clone()], FileStamp::of(&source));
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "# source\n");
    std::fs::remove_file(&source).unwrap();
    pending(&mut w);
    w.finish_export(vec![source.clone()], FileStamp::of(&source));
    assert!(!source.exists());
    #[cfg(unix)]
    {
        let alias = dir.path().join("alias.md");
        std::fs::write(&source, "# source\n").unwrap();
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        pending(&mut w);
        w.finish_export(vec![alias.clone()], FileStamp::of(&alias));
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "# source\n");
        std::fs::remove_file(&alias).unwrap();
        let hard = dir.path().join("hard.md");
        std::fs::hard_link(&source, &hard).unwrap();
        pending(&mut w);
        w.finish_export(vec![hard.clone()], FileStamp::of(&hard));
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "# source\n");
    }
}

#[test]
fn untitled_export_accepts_confirmed_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("existing.html");
    std::fs::write(&destination, "old").unwrap();
    let mut w = window();
    w.tabs[0] = ready_tab();
    pending(&mut w);
    w.finish_export(vec![destination.clone()], FileStamp::of(&destination));
    assert!(std::fs::read_to_string(destination).unwrap().contains("<!DOCTYPE html>"));
}

#[test]
fn changed_destination_stamp_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("race.html");
    std::fs::write(&destination, "before").unwrap();
    let old = FileStamp::of(&destination);
    std::fs::write(&destination, "after").unwrap();
    let mut tab = ready_tab();
    let result = super::export::write_export(&mut tab, &destination, old);
    assert!(result.is_err());
    let mut w = window();
    w.tabs[0] = tab;
    pending(&mut w);
    w.finish_export(vec![destination.clone()], old);
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), "after");
    w.finish_export_converted(w.tab().uid, "md", vec![destination.clone()], old);
    assert_eq!(std::fs::read_to_string(destination).unwrap(), "after");
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn sandboxed_export_never_runs_on_forbid_ui_thread_and_writes_in_background() {
    use formats::{Diagnostic, Format, FormatResult, Preview};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    struct SandboxedFormat {
        called_on_ui_thread: AtomicBool,
    }
    impl Format for SandboxedFormat {
        fn id(&self) -> &str {
            "sandboxed-test"
        }
        fn name(&self) -> &str {
            "Sandboxed"
        }
        fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
            std::borrow::Cow::Borrowed(&[])
        }
        fn is_sandboxed(&self) -> bool {
            true
        }
        fn format(&self, text: &str) -> FormatResult<String> {
            Ok(text.to_owned())
        }
        fn preview(&self, text: &str) -> FormatResult<Preview> {
            if plugin_host::slot::calls_forbidden_here() {
                self.called_on_ui_thread.store(true, Ordering::SeqCst);
                return Err(Diagnostic::new("refused on UI thread"));
            }
            Ok(Preview::Markdown(format!("# {text}")))
        }
        fn validate(&self, _: &str) -> FormatResult<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("sandboxed.html");
    let format = Arc::new(SandboxedFormat { called_on_ui_thread: AtomicBool::new(false) });
    let format_handle: formats::registry::FormatHandle = format.clone();
    std::thread::spawn(move || {
        plugin_host::slot::forbid_calls_on_this_thread();
        let mut w = window();
        w.open_jobs.context = Some(egui::Context::default());
        w.tab_mut().format = format_handle;
        w.tab_mut().replace_text("hello");
        assert!(super::export::write_export(w.tab_mut(), &destination, None).is_err());
        assert!(!format.called_on_ui_thread.load(Ordering::SeqCst));

        w.start_export_html();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while w.has_export_pending() && !w.has_dialog() && std::time::Instant::now() < deadline {
            w.poll_export(0);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(w.has_dialog() && w.pending_export.is_some());
        assert!(!format.called_on_ui_thread.load(Ordering::SeqCst));
        w.dialog = None;
        w.finish_export(vec![destination.clone()], FileStamp::of(&destination));
        while w.has_export_pending() && std::time::Instant::now() < deadline {
            w.poll_export(0);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!format.called_on_ui_thread.load(Ordering::SeqCst));
        let html = std::fs::read_to_string(&destination).unwrap();
        assert!(html.contains("<h1>hello</h1>"));
    })
    .join()
    .unwrap();
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn export_shares_cached_preview_arc_without_deep_clone_and_trims_on_cancel() {
    let _serial = perfkit::serial();
    let mut w = window();
    w.tabs[0] = ready_tab();
    let tab_arc = w.tab().preview_if_current().and_then(|s| s.preview.clone()).expect("cached preview");
    w.start_export_html();
    let export_arc = w.export_preview.as_ref().map(|(_, _, _, p)| std::sync::Arc::clone(p)).expect("export preview");
    assert!(std::sync::Arc::ptr_eq(&tab_arc, &export_arc), "export_preview must share the tab's Arc<Preview>");
    assert_eq!(std::sync::Arc::strong_count(&tab_arc), 4);
    drop(export_arc);

    let _ = memtrim::take_requested();
    w.finish_export(Vec::new(), None);
    assert!(w.export_preview.is_none());
    assert!(memtrim::take_requested(), "dropping export_preview on cancel must request memtrim");
}
