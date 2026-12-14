//! Full-window pointer and keyboard routing regressions for the rope editor.
use super::EditorWindow;
use crate::{shared::Shared, tab::Tab};
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

struct Rig {
    ctx: Context,
    window: EditorWindow,
    settings: app_io::Settings,
    time: f64,
    other_bytes: usize,
}
impl Rig {
    fn new(bytes: usize) -> Self {
        let mut tab = Tab::untitled(1);
        let mut text = "hello world\n".to_owned();
        text.push_str(&"padding\n".repeat(bytes / 8 + 1));
        text.truncate(bytes);
        tab.replace_text(&text);
        tab.doc.mark_saved();
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100.0, 750.0]));
        window.tabs = vec![tab];
        Self { ctx: Context::default(), window, settings: app_io::Settings::default(), time: 0.0, other_bytes: 0 }
    }
    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.time += 0.05;
        let mut spawn = Vec::new();
        let mut shared = Shared {
            settings: &mut self.settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: self.other_bytes,
        };
        let mut out = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 750.0))),
                time: Some(self.time),
                events,
                focused: true,
                ..Default::default()
            },
            |ui| self.window.ui(ui, &mut shared),
        );
        out.textures_delta.clear();
        out
    }
    fn click_editor(&mut self) {
        self.frame(vec![]);
        self.frame(vec![]);
        let tab = self.window.tab();
        let id =
            if tab.is_large() { crate::large_view::widget_id(tab.uid) } else { crate::editor_view::widget_id(tab.uid) };
        let rect = self.ctx.read_response(id).expect("editor registered").rect;
        let pos = rect.min + Vec2::new(120.0, 10.0);
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        assert!(self.ctx.memory(|m| m.has_focus(id)), "click must focus the document");
    }
}
fn assert_insertion(rig: &mut Rig, event: Event, text: &str) {
    let before = rig.window.tab().doc.buffer().clone();
    let at = rig.window.tab().caret.end;
    rig.frame(vec![event]);
    let tab = rig.window.tab();
    assert_eq!(tab.doc.buffer().len(), before.len() + text.len());
    assert_eq!(tab.doc.buffer().slice_string(at..at + text.len()), text);
    assert!(tab.is_dirty());
    rig.window.tab_mut().undo();
    assert_eq!(rig.window.tab().doc.buffer().chunks().collect::<String>(), before.chunks().collect::<String>());
    rig.window.tab_mut().redo();
    assert_eq!(rig.window.tab().doc.buffer().slice_string(at..at + text.len()), text);
}

#[test]
fn typing_and_history_work_through_the_complete_window_at_editor_thresholds() {
    let _serial = perfkit::serial();
    for size in [crate::tab::LARGE_FILE_BYTES - 1, crate::tab::LARGE_FILE_BYTES + 1, 1024 * 1024, 40 * 1024 * 1024] {
        let mut rig = Rig::new(size);
        rig.click_editor();
        assert_insertion(&mut rig, Event::Text("é\u{6f22}".into()), "é\u{6f22}");
    }
}

#[test]
fn an_extremely_long_line_accepts_ime_commits_and_paste() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(1024 * 1024);
    rig.window.tab_mut().replace_text(&"x".repeat(1024 * 1024));
    rig.click_editor();
    assert_insertion(&mut rig, Event::Ime(egui::ImeEvent::Commit("\u{6f22}".into())), "\u{6f22}");
    assert_insertion(&mut rig, Event::Paste("pasted\r\n".into()), "pasted\n");
}

#[test]
fn asynchronously_opened_large_document_is_editable_after_clicking() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.txt");
    std::fs::write(&path, "hello world\n".repeat(100_000)).unwrap();
    let canonical = app_io::files::canonicalize_clean(&path).unwrap();
    let mut rig = Rig::new(100);
    rig.frame(vec![]);
    rig.window.queue_open(path.clone(), None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rig.window.tab().path() != Some(canonical.as_path()) && std::time::Instant::now() < deadline {
        rig.frame(vec![]);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(rig.window.tab().path(), Some(canonical.as_path()));
    assert!(rig.window.viewer.is_none());
    rig.click_editor();
    assert_insertion(&mut rig, Event::Text("INSERTED".into()), "INSERTED");
    assert_eq!(std::fs::metadata(path).unwrap().len(), 1_200_000, "typing never writes the source file");
}

#[test]
fn find_input_does_not_edit_the_large_document() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(1024 * 1024);
    rig.click_editor();
    let before = rig.window.tab().doc.buffer().clone();
    rig.window.find.open(false, None);
    for _ in 0..3 {
        rig.frame(vec![]);
    }
    rig.frame(vec![Event::Text("query".into())]);
    assert_eq!(rig.window.find.query.pattern, "query");
    assert_eq!(rig.window.tab().doc.buffer().chunks().collect::<String>(), before.chunks().collect::<String>());
}

#[test]
fn clicking_another_large_tab_routes_typing_only_to_that_document() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(1024 * 1024);
    rig.click_editor();
    let original = rig.window.tab().doc.buffer().clone();
    let mut other = Tab::untitled(2);
    other.replace_text(&"another line\n".repeat(5000));
    other.doc.mark_saved();
    rig.window.tabs.push(other);
    rig.window.active = 1;
    rig.click_editor();
    assert_insertion(&mut rig, Event::Text("second".into()), "second");
    assert_eq!(rig.window.tabs[0].doc.buffer().chunks().collect::<String>(), original.chunks().collect::<String>());
    assert!(!rig.window.tabs[0].is_dirty());
}

#[test]
fn file_type_indentation_applies_to_typing_in_both_editors() {
    let _serial = perfkit::serial();
    use app_io::editor_settings::{EditorOverrides, EditorScope, Indentation};
    for size in [100, crate::tab::LARGE_FILE_BYTES + 1] {
        let mut rig = Rig::new(size);
        assert!(rig.settings.set_editor_at(
            EditorScope::FileType,
            None,
            Some("txt"),
            EditorOverrides { indentation: Some(Indentation::Spaces), tab_width: Some(3), ..Default::default() },
        ));
        rig.click_editor();
        assert_insertion(
            &mut rig,
            Event::Key {
                key: egui::Key::Tab,
                physical_key: Some(egui::Key::Tab),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            "   ",
        );
    }
}

#[test]
fn a_preview_source_jump_focuses_the_editor_and_copies_the_selected_token() {
    use egui::{OutputCommand, Shape};
    use std::time::{Duration, Instant};

    fn target(shape: &Shape) -> Option<Pos2> {
        match shape {
            Shape::Text(t) if t.galley.text() == "tail:" => Some(t.pos + t.galley.size() * 0.5),
            Shape::Vec(shapes) => shapes.iter().find_map(target),
            _ => None,
        }
    }

    let _serial = perfkit::serial();
    formats::registry::set_disabled([]);
    for padding in [0, 72 * 1024] {
        let mut rig = Rig::new(100);
        let source = format!("{{\"rows\":[{}],\"tail\":\"café\"}}", "\n".repeat(padding));
        let tab = rig.window.tab_mut();
        tab.format = formats::registry::by_id("json").unwrap();
        tab.replace_text(&source);
        tab.doc.mark_saved();
        tab.settle_for_test();
        tab.view_mode = app_io::editor_settings::ViewMode::Split;
        let deadline = Instant::now() + Duration::from_secs(5);
        let pos = loop {
            if let Some(pos) = rig.frame(vec![]).shapes.iter().find_map(|shape| target(&shape.shape)) {
                break pos;
            }
            assert!(Instant::now() < deadline, "the indexed preview must display the tail");
            std::thread::sleep(Duration::from_millis(2));
        };
        let modifiers = Modifiers::COMMAND;
        rig.frame(vec![Event::PointerMoved(pos), Event::ModifiersChanged(modifiers)]);
        for pressed in [true, false] {
            rig.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }]);
        }
        rig.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        let tab = rig.window.tab();
        let id =
            if tab.is_large() { crate::large_view::widget_id(tab.uid) } else { crate::editor_view::widget_id(tab.uid) };
        assert!(rig.ctx.memory(|memory| memory.has_focus(id)));
        assert_eq!(tab.doc.buffer().slice_string(tab.caret.clone()), "\"tail\"");
        let copy = rig.frame(vec![Event::Copy]);
        assert!(
            copy.platform_output.commands.contains(&OutputCommand::CopyText("\"tail\"".into())),
            "unexpected clipboard output for {padding}: {:?}, focus {:?}, selection {:?}",
            copy.platform_output.commands,
            rig.ctx.memory(|memory| memory.focused()),
            rig.window.tab().caret
        );
        assert!(!rig.window.tab().is_dirty());
    }
}

#[test]
fn wrapped_rope_editor_moves_by_display_rows_and_scrolls_to_end() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(60_000);
    rig.window.tab_mut().replace_text(&format!("{}\n{}", "word ".repeat(120), "extra\n".repeat(10_000)));
    rig.settings.word_wrap = true;
    rig.click_editor();
    let initial = rig.window.tab().caret.end;
    let press = |key, modifiers| Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers };
    rig.frame(vec![press(egui::Key::ArrowDown, Modifiers::NONE)]);
    let now = rig.window.tab().caret.end;
    assert!(now > initial);
    assert_eq!(rig.window.tab().doc.buffer().line_of(now), 0, "Down follows continuation rows");
    rig.frame(vec![press(egui::Key::End, Modifiers::COMMAND)]);
    let tab = rig.window.tab();
    assert_eq!(tab.caret.end, tab.doc.buffer().len());
    assert_eq!(tab.visible.end, tab.doc.buffer().len(), "the last display row is visible");
}

#[test]
fn both_editors_keep_selection_and_history_through_ime_and_primary_paste() {
    let _serial = perfkit::serial();
    for size in [100, crate::tab::LARGE_FILE_BYTES + 1] {
        let mut rig = Rig::new(size);
        rig.click_editor();
        let original = rig.window.tab().text().into_owned();
        rig.window.tab_mut().pending_select = Some(0..5);
        rig.frame(vec![]);
        let uid = rig.window.tab().uid;
        let id = if rig.window.tab().is_large() {
            crate::large_view::widget_id(uid)
        } else {
            crate::editor_view::widget_id(uid)
        };
        rig.frame(vec![Event::Ime(egui::ImeEvent::Commit("\u{96ea}".into()))]);
        assert!(rig.window.tab().text().starts_with("\u{96ea} world\n"));
        rig.window.tab_mut().undo();
        assert_eq!(rig.window.tab().text(), original);
        rig.frame(vec![]);
        let bounds = rig.ctx.read_response(id).unwrap().rect;
        let pos = bounds.min + Vec2::new(100.0, 8.0);
        rig.frame(vec![Event::PointerMoved(pos)]);
        rig.frame(vec![
            Event::PointerButton { pos, button: PointerButton::Middle, pressed: true, modifiers: Modifiers::NONE },
            Event::MiddleClickPaste { pos, text: "paste\u{1f33f}".into() },
        ]);
        assert!(rig.window.tab().text().contains("paste\u{1f33f}"));
        assert!(rig.ctx.memory(|memory| memory.has_focus(id)));
        rig.window.tab_mut().undo();
        assert_eq!(rig.window.tab().text(), original);
    }
}

#[test]
fn both_editors_reject_an_ime_commit_that_exceeds_the_document_budget() {
    let _serial = perfkit::serial();
    for size in [100, crate::tab::LARGE_FILE_BYTES + 1] {
        let mut rig = Rig::new(size);
        rig.click_editor();
        let original = rig.window.tab().text().into_owned();
        rig.other_bytes = super::files::DOCUMENT_BUDGET;
        rig.frame(vec![Event::Ime(egui::ImeEvent::Commit("too large".into()))]);
        assert_eq!(rig.window.tab().text(), original);
        assert!(!rig.window.tab().is_dirty());
    }
}

#[test]
fn large_editor_normalizes_crlf_ime_commits_and_enforces_budget_on_enter_and_smart_input() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(crate::tab::LARGE_FILE_BYTES + 1);
    rig.window.tab_mut().format = formats::registry::by_id("json").unwrap();
    rig.settings.smart_typing = true;
    rig.click_editor();
    let at = rig.window.tab().caret.end;
    rig.frame(vec![Event::Ime(egui::ImeEvent::Commit("a\r\nb".into()))]);
    assert_eq!(rig.window.tab().doc.buffer().slice_string(at..at + 3), "a\nb");

    let len = rig.window.tab().doc.buffer().len();
    rig.other_bytes = super::files::DOCUMENT_BUDGET;
    let enter = Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    rig.frame(vec![enter]);
    assert_eq!(rig.window.tab().doc.buffer().len(), len);
    assert!(rig.window.debug_status().contains("exceeds the document memory"));

    rig.frame(vec![Event::Text("{".into())]);
    assert_eq!(rig.window.tab().doc.buffer().len(), len);
}

#[test]
fn split_editor_secondary_pane_surfaces_clipboard_rejection_toast() {
    let _serial = perfkit::serial();
    let mut rig = Rig::new(100);
    let mut big = Tab::untitled(2);
    big.replace_text(&"x".repeat(crate::large_view::MAX_CLIPBOARD_BYTES + 128));
    big.view.sel = editor_core::Selection { anchor: 0, head: big.doc.buffer().len() };
    rig.window.tabs.push(big);
    rig.window.active = 0;
    rig.settings.set_builtin_enabled("drin.split-compare", true);
    rig.window.split_editor = true;
    rig.frame(vec![]);
    rig.frame(vec![]);
    let split_id = crate::large_view::widget_id(rig.window.tabs[1].uid);
    rig.ctx.memory_mut(|m| m.request_focus(split_id));
    rig.frame(vec![Event::Copy]);
    assert!(rig.window.debug_status().contains("32 MiB clipboard limit"));
}

#[test]
#[ignore = "Collects editor input processing time without imposing a hardware-specific gate"]
fn input_frame_measurement() {
    let _serial = perfkit::serial();
    for size in [1024, 1024 * 1024] {
        let mut rig = Rig::new(size);
        rig.click_editor();
        let mut micros = Vec::new();
        for _ in 0..40 {
            let start = std::time::Instant::now();
            rig.frame(vec![Event::Text("x".into())]);
            micros.push(start.elapsed().as_micros());
        }
        micros.sort_unstable();
        assert_eq!(rig.window.tab().doc.buffer().len(), size + 40);
        println!("editor_input bytes={size} median_us={} p95_us={}", micros[20], micros[37]);
    }
}
