//! The Extensions panel and its log, drawn headlessly through the real window. Set `DRIN_TEST_PNG=<dir>` (in a
//! `dev-tools` build) to also rasterise the frames with the CPU renderer for visual review.
#![cfg(feature = "plugins")]

use super::EditorWindow;
use crate::{commands::Command, ext, panels::side::SideMode, shared::Shared};
use egui::{epaint::Shape, Context, Pos2, RawInput, Rect, Vec2};
use extensions::{PolicyState, Runtime, StartOptions};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};

const SIZE: Vec2 = Vec2::new(1200.0, 760.0);

fn texts(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Text(t) => out.push(t.galley.text().to_owned()),
        Shape::Vec(shapes) => shapes.iter().for_each(|s| texts(s, out)),
        _ => {}
    }
}

struct Frames {
    ctx: Context,
    /// Seconds of simulated time, so egui's fade-ins finish.
    time: f64,
    events: Vec<egui::Event>,
    labels: Vec<(String, Pos2)>,
    #[cfg(feature = "dev-tools")]
    renderer: softrender::EguiSoftwareRender,
}

impl Frames {
    fn new() -> Self {
        Self {
            ctx: Context::default(),
            time: 0.0,
            events: Vec::new(),
            labels: Vec::new(),
            #[cfg(feature = "dev-tools")]
            renderer: softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba),
        }
    }

    /// Draws one frame of `w` and returns every text it painted; optionally writes it as `name.png`.
    fn frame(&mut self, w: &mut EditorWindow, sh: &mut Shared, png: Option<&str>) -> Vec<String> {
        self.time += 0.25;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            focused: true,
            time: Some(self.time),
            events: std::mem::take(&mut self.events),
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(input, |ui| w.ui(ui, sh));
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        self.labels.clear();
        fn positions(shape: &Shape, out: &mut Vec<(String, Pos2)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5)),
                Shape::Vec(shapes) => shapes.iter().for_each(|s| positions(s, out)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| positions(&s.shape, &mut self.labels));
        #[cfg(feature = "dev-tools")]
        {
            let (width, height) = (SIZE.x as usize, SIZE.y as usize);
            let mut pixels = vec![[0u8; 4]; width * height];
            let prims = self.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
            let mut buffer = softrender::BufferMutRef::new(&mut pixels, width, height);
            self.renderer.render(&mut buffer, &prims, &out.textures_delta, out.pixels_per_point);
            if let (Some(name), Some(dir)) = (png, std::env::var_os("DRIN_TEST_PNG")) {
                let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                let file = std::fs::File::create(path).unwrap();
                let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                let data: Vec<u8> = pixels.iter().flatten().copied().collect();
                encoder.write_header().unwrap().write_image_data(&data).unwrap();
            }
        }
        #[cfg(not(feature = "dev-tools"))]
        let _ = png;
        out.textures_delta.clear();
        found
    }
}

#[test]
fn the_extensions_panel_shows_state_permissions_contributions_settings_and_log() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let manifest = testkit::manifest("acme.panel", "1.2.0")
        .replacen("\"permissions\":[", "\"permissions\":[\"storage\",", 1)
        .replacen(
            "\"contributes\":{",
            "\"contributes\":{\"settings\":[{\"id\":\"wrap\",\"title\":\"Wrap column\",\"type\":\"int\",\"default\":76,\"min\":0,\"max\":200}],",
            1,
        );
    let script = Script::new()
        .import(r#"(import "drin" "log" (func $log (param i32 i32 i32)))"#)
        .data(8192, b"hello from the sandbox")
        .reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        .extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (call $log (i32.const 1) (i32.const 8192) (i32.const 22))))");
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    let handle = runtime.commands()[0].handle;
    assert!(matches!(runtime.run_command(handle, "abc"), extensions::CommandResult::Replace(_)));
    ext::set_runtime(Some(runtime));

    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("[x] Write the docs\n[ ] Ship\n");
    w.side.mode = SideMode::Extensions;
    w.side.ext.expanded = Some("acme.panel".into());
    w.side.ext.log_for = Some("acme.panel".into());
    let mut settings = app_io::Settings {
        show_sidebar: true,
        primary_sidebar_width: 320.0,
        developer_mode: true,
        ..Default::default()
    };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let mut frames = Frames::new();
    for _ in 0..3 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, Some("extensions-panel"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    for needle in [
        "Install",
        "Dev",
        "Test acme.panel",
        "1.2.0",
        "active",
        "Unsigned (pinned by hash)",
        "Permissions: storage, document:read, document:replace",
        "Command: Test Command",
        "Format: Test Format (.fmtpanel)",
        "Wrap column",
        "calls",
        "Disable",
        "Uninstall",
        "Hide log",
        "hello from the sandbox",
        "command cmd:",
    ] {
        assert!(has(needle), "`{needle}` missing from the panel: {shown:?}");
    }

    // The install dialog for a new, unsigned package.
    let manifest = testkit::manifest("acme.dialog", "2.0.0")
        .replace("\"api\":1,", "\"api\":1,\"description\":\"Tidy task lists.\",");
    let bytes = package::build(&Script::new().wasm(), manifest.as_bytes()).unwrap();
    let info = extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    let action = ext::runtime().unwrap().plan(&info).unwrap();
    w.ext.consent = Some(super::ext_jobs::Consent {
        info,
        action,
        trust_signer: false,
        added_permissions: Vec::new(),
        internet: None,
    });
    for _ in 0..2 {
        frames.frame(&mut w, &mut sh, None); // egui sizes a new window invisibly first
    }
    let shown = frames.frame(&mut w, &mut sh, Some("install-dialog"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    for needle in [
        "Install extension?",
        "Test acme.dialog 2.0.0 (new)",
        "Publisher: acme",
        "UNSIGNED",
        "Tidy task lists.",
        "Permission: document:read",
        "Permission: document:replace",
        "Format: Test Format for .fmtdialog",
        "SHA-256:",
        "not signed",
        "Install",
        "Cancel",
    ] {
        assert!(has(needle), "`{needle}` missing from the install dialog: {shown:?}");
    }
    // An update that asks for a new permission marks it with "+".
    if let Some(mut consent) = w.ext.consent.take() {
        consent.info.manifest.permissions = vec!["storage".into()];
        consent.added_permissions = vec!["storage".into()];
        let lines = super::ext_consent::summary(&consent);
        assert!(lines.iter().any(|l| l.starts_with("Permission: + storage")), "{lines:?}");
        consent.added_permissions.clear();
        assert!(super::ext_consent::summary(&consent).iter().any(|l| l.starts_with("Permission: storage")));
    }
    ext::set_runtime(None);
}

const THEME: &str = r##"{"schema":1,"id":"acme.paper","version":"1.0.0","name":"Paper Theme","api":1,
"contributes":{"themes":[{"id":"paper","name":"Paper","dark":false,
 "colors":{"bg":"#f4ecd8","surface":"#fbf6ea","row":"#ebe2cc","line":"#ddd3ba","fg":"#2b2622","dim":"#5f5548",
  "faint":"#7d7262","accent":"#c2541b","accent_text":"#9a3f10"},
 "syntax":{"comment":"#7a7062","keyword":"#8a2f62","string":"#2f6b3a","number":"#a4520e","key":"#9a3f10"}}],
 "languages":[{"id":"tql","name":"TQL","extensions":["tql"],"line_comment":"--",
  "grammar":[{"kind":"comment","match":"--.*$"},{"kind":"keyword","words":["select","from","where"]},
   {"kind":"string","match":"'[^']*'"},{"kind":"number","match":"\\b\\d+\\b"}]}]}}"##;

#[test]
fn an_extension_theme_and_grammar_restyle_the_editor_and_fall_back_when_disabled() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let bytes = package::build(&package::EMPTY_MODULE, THEME.as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    ext::set_runtime(Some(runtime.clone()));

    let mut settings = app_io::Settings { show_sidebar: true, ..Default::default() };
    assert_eq!(crate::theme::fingerprint(&settings), 0);
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    let mut frames = Frames::new();
    {
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        w.apply_all(vec![crate::actions::Action::SetTheme(Some("acme.paper/paper".into()), false)], &mut sh);
    }
    assert!(!settings.dark_mode && settings.theme.as_deref() == Some("acme.paper/paper"));
    assert_ne!(crate::theme::fingerprint(&settings), 0);
    crate::theme::apply(&frames.ctx, &settings);
    assert_eq!(crate::theme::palette_for(false).bg, egui::Color32::from_rgb(0xf4, 0xec, 0xd8));
    assert_eq!(crate::theme::palette_for(true).bg, crate::theme::DARK.bg, "the other mode keeps the built-in theme");
    let keyword = formats::syntax::Kind::Keyword;
    assert_eq!(crate::highlight::color(keyword, false), egui::Color32::from_rgb(0x8a, 0x2f, 0x62));
    let path = dir.path().join("report.tql");
    std::fs::write(&path, "-- monthly totals\nselect name, 42 from sales where region = 'north'\n").unwrap();
    assert_eq!(
        crate::highlight::language_for(formats::registry::by_id("plain").unwrap().as_ref(), Some(&path)),
        "grammar:acme.paper/tql"
    );
    {
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        w.open_path(&path, &mut sh);
        w.side.mode = SideMode::Extensions;
        w.side.ext.expanded = Some("acme.paper".into());
        for _ in 0..3 {
            frames.frame(&mut w, &mut sh, None);
        }
        let shown = frames.frame(&mut w, &mut sh, Some("paper-theme"));
        assert!(shown.iter().any(|t| t.contains("Theme: Paper (light)")), "{shown:?}");
        assert!(shown.iter().any(|t| t.contains("data only")), "{shown:?}");
    }

    runtime.set_enabled("acme.paper", false).unwrap();
    assert_eq!(crate::theme::fingerprint(&settings), 0, "a disabled theme falls back to the built-in one");
    crate::theme::apply(&frames.ctx, &settings);
    assert_eq!(crate::theme::palette_for(false).bg, crate::theme::LIGHT.bg);
    assert_ne!(crate::highlight::color(keyword, false), egui::Color32::from_rgb(0x8a, 0x2f, 0x62));
    ext::set_runtime(None);
}

#[test]
fn the_completion_popup_draws_its_items() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    ext::set_runtime(Some(runtime));
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("say pri");
    w.ext.completion.popup = Some(super::ext_complete::Popup::for_test(
        &w,
        0..7,
        vec![("println", Some("macro")), ("print", None), ("private", Some("keyword"))],
    ));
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
    let mut frames = Frames::new();
    for _ in 0..3 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, Some("completion-popup"));
    for needle in ["println", "macro", "print", "private", "keyword"] {
        assert!(shown.iter().any(|t| t == needle), "`{needle}` missing: {shown:?}");
    }
    ext::set_runtime(None);
}

#[test]
fn a_spelling_provider_underlines_misspellings_and_offers_suggestions() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let manifest = r#"{"schema":1,"id":"acme.spell","version":"1.0.0","name":"Speller","api":1,"permissions":["document:read"],"contributes":{"providers":[
        {"id":"dict","kind":"spelling","title":"Dict"}]}}"#;
    let script = Script::new().reply(
        testkit::KIND_SPELL,
        Reply::ok(r#"{"misspelled":[{"word":"teh","suggestions":["the","tech"]},{"word":"recieve","suggestions":["receive"]}]}"#),
    );
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    ext::set_runtime(Some(runtime));

    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("Please recieve teh package, then teh rest.\nA fine line.\n");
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
    let mut frames = Frames::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while w.tab().spell_marks().0 == 0 {
        assert!(std::time::Instant::now() < deadline, "no spelling answer");
        w.tab_mut().settle_for_test();
        frames.frame(&mut w, &mut sh, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (_, ranges) = w.tab().spell_marks();
    let text = w.tab().text().into_owned();
    let marked: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
    assert_eq!(marked, ["recieve", "teh", "teh"]);
    let shown = frames.frame(&mut w, &mut sh, Some("spelling"));
    assert!(shown.iter().any(|t| t.contains("recieve")));
    // Suggestions for the word at the caret replace it as one undo step.
    w.tab_mut().caret = ranges[1].start..ranges[1].start;
    w.run(Command::SpellSuggest, &mut sh);
    assert!(w.ext.completion.popup.is_some());
    w.accept_completion(1, &sh);
    assert!(w.tab().text().starts_with("Please recieve tech package"));
    assert_eq!(w.tab().spell_marks().0, 0, "an edit drops the marks until the next check");
    w.tab_mut().undo();
    assert!(w.tab().text().contains("recieve teh package"));
    // Off: nothing is marked and nothing is asked.
    w.tab_mut().caret = 0..0;
    w.run(Command::SpellSuggest, &mut sh);
    assert!(w.debug_status().contains("No misspelled word"));
    ext::set_runtime(None);
}

#[test]
fn status_text_and_the_outline_come_from_providers_and_jump_to_lines() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let manifest = r#"{"schema":1,"id":"acme.insight","version":"1.0.0","name":"Insight","api":1,"permissions":["document:read"],"contributes":{"providers":[
        {"id":"count","kind":"status","title":"Word count"},{"id":"toc","kind":"outline","title":"Contents"}]}}"#;
    let script = Script::new().reply(testkit::KIND_STATUS, Reply::ok(r#"{"text":"9 words"}"#)).reply(
        testkit::KIND_OUTLINE,
        Reply::ok(r#"{"items":[{"line":1,"level":1,"title":"Intro"},{"line":3,"level":2,"title":"Details"}]}"#),
    );
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    ext::set_runtime(Some(runtime));

    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("# Intro\ntext\n## Details\nmore\n");
    w.side.mode = SideMode::Outline;
    let mut settings = app_io::Settings { show_sidebar: true, ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let mut frames = Frames::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while w.ext_outline().is_empty() {
        assert!(std::time::Instant::now() < deadline, "no insight answer");
        w.tab_mut().settle_for_test();
        frames.frame(&mut w, &mut sh, None);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let snapshot = w.ext_outline_snapshot().unwrap();
    let shown = frames.frame(&mut w, &mut sh, Some("outline"));
    assert!(std::sync::Arc::ptr_eq(&snapshot, &w.ext_outline_snapshot().unwrap()));
    for needle in ["OUTLINE", "Intro", "Details", "9 words"] {
        assert!(shown.iter().any(|t| t.contains(needle)), "`{needle}` missing: {shown:?}");
    }
    w.apply_all(vec![crate::actions::Action::GoToLine(3)], &mut sh);
    assert_eq!(w.tab().pending_select, Some(13..13), "line 3 starts after `# Intro\\ntext\\n`");
    w.apply_all(vec![crate::actions::Action::GoToLine(9999)], &mut sh);
    assert!(w.tab().pending_select.is_some(), "an out-of-range line is clamped");
    // A different tab has its own (empty) insight until computed.
    w.run(Command::NewTab, &mut sh);
    w.tab_mut().settle_for_test();
    frames.frame(&mut w, &mut sh, None);
    assert!(w.ext_outline().is_empty());
    assert!(w.ext_outline_snapshot().is_none());
    assert_eq!(snapshot.len(), 2);
    ext::set_runtime(None);
}

#[test]
fn recovery_notice_remains_visible_without_an_automatic_large_file_warning() {
    let _serial = perfkit::serial();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.set_notice("Recovered 2 unsaved buffers from the last session. Save them to keep them.");
    w.tab_mut().replace_text(&"some line of text for the editor\n".repeat(4000));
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
    let mut frames = Frames::new();
    for _ in 0..3 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, Some("banners"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    assert!(w.tab().is_large());
    for needle in ["Recovered 2 unsaved buffers", "Dismiss"] {
        assert!(has(needle), "{needle} missing in {shown:?}");
    }
    assert!(!has("Large file mode"), "the implementation detail must not be a warning");
    assert!(!has("Open Read-Only instead"), "normal editing must not advertise a fallback");
}

#[test]
fn the_find_box_floats_over_the_editor_with_its_match_position() {
    let _serial = perfkit::serial();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("preview here\nand a preview there\nlast preview\n");
    w.find.open(true, Some("preview"));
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
    let mut frames = Frames::new();
    for _ in 0..3 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, Some("find-box"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    for needle in ["3 matches", "Prev", "Next", "Replace all", "Close"] {
        assert!(has(needle), "{needle} missing in {shown:?}");
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[test]
fn the_file_dialog_shows_places_and_size_and_modified_columns() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "hello").unwrap();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    let mut settings = app_io::Settings { workspace_root: Some(dir.path().to_owned()), ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    w.open_dialog(&mut sh);
    assert!(w.has_dialog());
    let mut frames = Frames::new();
    for _ in 0..3 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, Some("file-dialog"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    let root_place = if cfg!(windows) { ":\\" } else { "File system" };
    for needle in ["Open files", "PLACES", root_place, "Name", "Size", "Modified (UTC)", "notes.md", "5 B"] {
        assert!(has(needle), "{needle} missing in {shown:?}");
    }
}

#[test]
fn compare_opens_a_side_by_side_window_with_both_versions() {
    let _serial = perfkit::serial();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("[package]\nname = \"demo\"\nversion = \"0.1.0\"\nlto = \"thin\"\n");
    w.tabs.push(crate::tab::Tab::untitled(2));
    w.tabs[1].replace_text("[package]\nname = \"demo\"\nversion = \"0.2.0\"\nlto = \"fat\"\n");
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
    sh.settings.set_builtin_enabled("drin.split-compare", true);
    w.run(Command::CompareTab, &mut sh);
    let mut frames = Frames::new();
    for _ in 0..3 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, Some("compare"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    for needle in [
        "1 change",
        "Compare: Untitled 1 to Untitled 2",
        "Open as Unified Diff",
        "Close",
        "version = \"0.1.0\"",
        "version = \"0.2.0\"",
        "lto = \"fat\"",
    ] {
        assert!(has(needle), "{needle} missing in {shown:?}");
    }
}

#[test]
fn the_read_only_viewer_is_a_tab_next_to_the_documents() {
    use crate::actions::Action;
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server.log");
    std::fs::write(&path, "2026-11-03 INFO started\n2026-11-03 WARN slow\n").unwrap();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("my unsaved notes");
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
    let mut frames = Frames::new();
    frames.frame(&mut w, &mut sh, None); // gives the window its repaint context
    w.open_viewer(path);
    let mut shown = Vec::new();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        shown = frames.frame(&mut w, &mut sh, Some("viewer-tab"));
        if shown.iter().any(|t| t.contains("WARN slow")) {
            break;
        }
    }
    let has = |shown: &[String], needle: &str| shown.iter().any(|t| t.contains(needle));
    for needle in ["No edits are written", "server.log", "WARN slow", "Close viewer", "RO"] {
        assert!(has(&shown, needle), "{needle} missing in {shown:?}");
    }
    assert_eq!(w.tab().text(), "my unsaved notes", "the document tab is untouched");

    // Selecting the document tab brings the editor back; the viewer stays open as its own tab.
    w.apply_all(vec![Action::Activate(0)], &mut sh);
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(!has(&shown, "No edits are written") && has(&shown, "server.log"), "{shown:?}");
    w.apply_all(vec![Action::ActivateViewer], &mut sh);
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(has(&shown, "No edits are written"));
    w.apply_all(vec![Action::CloseViewer], &mut sh);
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(!has(&shown, "server.log") && !has(&shown, "No edits are written"), "{shown:?}");
}

#[test]
fn the_light_theme_draws_the_workbench_with_sidebar_preview_and_find_box() {
    let _serial = perfkit::serial();
    formats::registry::set_disabled(std::iter::empty::<&str>());
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().format = formats::registry::by_id("json").unwrap();
    w.tab_mut().view_mode = app_io::editor_settings::ViewMode::Split;
    w.tab_mut().replace_text("{\n  \"name\": \"Drin\",\n  \"tags\": [\"editor\", \"rust\"],\n  \"nested\": {\"a\": 1, \"b\": [true, null, 2.5]}\n}\n");
    w.tabs.push(crate::tab::Tab::untitled(2));
    w.find.open(true, Some("name"));
    let mut settings = app_io::Settings { dark_mode: false, show_sidebar: true, ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let mut frames = Frames::new();
    crate::theme::apply(&frames.ctx, sh.settings);
    for t in 0..8 {
        w.tab_mut().settle_for_test();
        frames.frame(&mut w, &mut sh, None);
        let _ = t;
    }
    let shown = frames.frame(&mut w, &mut sh, Some("light-workbench"));
    let has = |needle: &str| shown.iter().any(|t| t.contains(needle));
    for needle in ["Preview", "JSON", "Drin", "Next", "Replace all"] {
        assert!(has(needle), "{needle} missing in {shown:?}");
    }
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[test]
fn the_save_dialog_validates_the_name_live_and_warns_before_replacing() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "old").unwrap();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("x");
    let mut settings = app_io::Settings { workspace_root: Some(dir.path().to_owned()), ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    w.run(Command::SaveAs, &mut sh);
    assert!(w.has_dialog());
    let mut frames = Frames::new();
    let has = |shown: &[String], needle: &str| shown.iter().any(|t| t.contains(needle));
    let mut run = |w: &mut EditorWindow, sh: &mut Shared| {
        let mut shown = Vec::new();
        for _ in 0..6 {
            shown = frames.frame(w, sh, Some("save-dialog"));
        }
        shown
    };
    w.dialog_mut_for_test().name = "bad/name.md".into();
    let shown = run(&mut w, &mut sh);
    assert!(has(&shown, "cannot contain"), "live validation: {shown:?}");
    w.dialog_mut_for_test().name = "notes.md".into();
    let shown = run(&mut w, &mut sh);
    assert!(has(&shown, "Show hidden files"), "dialog drawn with a good name: {shown:?}");
    assert!(!has(&shown, "cannot contain"));
    assert!(w.has_dialog(), "still open before the overwrite check");
    assert_eq!(w.dialog_mut_for_test().confirm(), crate::dialog::Outcome::Pending);
    let shown = run(&mut w, &mut sh);
    assert!(w.has_dialog(), "the dialog closed by itself: {shown:?}");
    assert!(has(&shown, "exists. Replace it?") && has(&shown, "Replace"), "{shown:?}");
}

#[test]
fn regression_welcome_does_not_expose_the_internal_blank_document_tab() {
    let _serial = perfkit::serial();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    let placeholder = w.tab().title();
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
    let mut frames = Frames::new();
    let mut shown = Vec::new();
    for _ in 0..3 {
        shown = frames.frame(&mut w, &mut sh, None);
    }
    assert!(shown.iter().any(|s| s == "Welcome"));
    assert!(!shown.iter().any(|s| s == &placeholder), "{shown:?}");
    assert!(!shown.iter().any(|s| s == "×"), "sole Welcome must not have a close button: {shown:?}");
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[test]
fn git_package_asks_for_consent_and_controls_source_control_visibility() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    ext::set_runtime(Some(runtime.clone()));
    let manifest = include_bytes!("../../../../examples/extensions/git/extension.json");
    let bytes = package::build(&package::EMPTY_MODULE, manifest).unwrap();
    let info = extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.ext.consent = Some(super::ext_jobs::Consent {
        action: runtime.plan(&info).unwrap(),
        info: info.clone(),
        trust_signer: false,
        internet: None,
        added_permissions: Vec::new(),
    });
    let mut settings = app_io::Settings { show_sidebar: true, ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let mut frames = Frames::new();
    for _ in 0..2 {
        frames.frame(&mut w, &mut sh, None);
    }
    let shown = frames.frame(&mut w, &mut sh, None);
    for expected in ["Internet access", "Allow", "Deny", "Source Control: Git"] {
        assert!(shown.iter().any(|text| text == expected), "{expected}: {shown:?}");
    }

    w.ext.consent = None;
    runtime.install(&info, false).unwrap();
    w.side.mode = SideMode::SourceControl;
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(shown.iter().any(|text| text == "SOURCE CONTROL"));
    runtime.set_enabled(&info.manifest.id, false).unwrap();
    frames.frame(&mut w, &mut sh, None);
    assert_eq!(w.side.mode, SideMode::Files);
    ext::set_runtime(None);
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[test]
fn built_in_git_prompts_only_when_source_control_first_opens() {
    let _serial = perfkit::serial();
    struct ResetRuntime;
    impl Drop for ResetRuntime {
        fn drop(&mut self) {
            ext::set_runtime(None);
        }
    }
    let _reset = ResetRuntime;
    let dir = tempfile::tempdir().unwrap();
    let start = || {
        Runtime::start(StartOptions { root: Some(dir.path().to_owned()), builtin_git: true, ..StartOptions::default() })
    };
    let runtime = start();
    ext::set_runtime(Some(runtime.clone()));
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    let mut settings = app_io::Settings { show_sidebar: true, ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let mut frames = Frames::new();
    let question = "Allow Drin Git to access the internet?";
    let explorer = frames.frame(&mut w, &mut sh, None);
    assert!(!explorer.iter().any(|text| text == question));
    assert_eq!(runtime.git_first_internet_prompt(), Some(true));
    w.side.mode = SideMode::SourceControl;
    frames.frame(&mut w, &mut sh, None);
    let source_control = frames.frame(&mut w, &mut sh, Some("git-first-open"));
    for expected in [question, "Allow", "Deny"] {
        assert!(source_control.iter().any(|text| text == expected), "{expected}: {source_control:?}");
    }
    let position = frames.labels.iter().find(|(label, _)| label == "Deny").unwrap().1;
    frames.events.push(egui::Event::PointerMoved(position));
    for pressed in [true, false] {
        frames.events.push(egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        frames.frame(&mut w, &mut sh, None);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while runtime.git_first_internet_prompt().is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(runtime.git_first_internet_prompt(), None);
    ext::set_runtime(Some(start()));
    let reopened = frames.frame(&mut w, &mut sh, None);
    assert!(!reopened.iter().any(|text| text == question));
    assert!(reopened.iter().any(|text| text == "SOURCE CONTROL"));

    use git_companion::{Change, Commit, Status};
    let staged = Change {
        path: b"src/library.rs".to_vec(),
        index: b'M',
        worktree: b'.',
        conflicted: false,
        conflict: None,
        untracked: false,
        repository: false,
    };
    let working = Change { path: b"docs/notes.md".to_vec(), index: b'.', worktree: b'M', conflict: None, ..staged };
    let head = "a".repeat(40);
    w.side.tree.set_root(dir.path().to_owned());
    w.side.git.seed_review(
        Status {
            repository: serde_json::from_str(r#"{"worktree":[0,0],"git_dir":[0,0],"common_dir":[0,0]}"#).unwrap(),
            worktree_root: dir.path().to_owned(),
            merge: None,
            branch: "main".into(),
            ahead: 0,
            behind: 0,
            head: Some(head.clone()),
            changes: vec![staged, working],
            truncated: false,
        },
        vec![Commit {
            id: head,
            parents: Vec::new(),
            author: "Drin Test".into(),
            date: "2026-11-30".into(),
            summary: "Add the repository notes".into(),
            refs: Vec::new(),
        }],
    );
    let review = frames.frame(&mut w, &mut sh, Some("git-source-control"));
    let y = |label: &str| {
        frames.labels.iter().find(|(text, _)| text.contains(label)).unwrap_or_else(|| panic!("{label}: {review:?}")).1.y
    };
    assert!(y("Message (") < y("Staged Changes"));
    assert!(y("Staged Changes") < y("library.rs"));
    assert!(y("library.rs") < y("notes.md"));
    assert!(y("notes.md") < y("Commit Graph"));
    assert!(y("Commit Graph") < y("Add the repository notes"));
    assert!(!review.iter().any(|text| text == "Author email"));
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[test]
fn git_file_reviews_open_as_independent_editor_tabs() {
    use crate::{actions::Action, panels::source_control::GitReview};
    use git_companion::{Change, DiffKind, RepositoryKey, Status};

    let _serial = perfkit::serial();
    struct ResetRuntime;
    impl Drop for ResetRuntime {
        fn drop(&mut self) {
            ext::set_runtime(None);
        }
    }
    let _reset = ResetRuntime;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions {
        root: Some(dir.path().to_owned()),
        builtin_git: true,
        ..StartOptions::default()
    });
    runtime.decide_git_internet(false).unwrap();
    ext::set_runtime(Some(runtime));
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    w.tab_mut().replace_text("work in progress");
    w.side.mode = SideMode::SourceControl;
    let mut settings = app_io::Settings { show_sidebar: true, ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    let generation = ext::runtime_key();
    let repository: RepositoryKey =
        serde_json::from_str(r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3]}"#).unwrap();
    let apply = |w: &mut EditorWindow, sh: &mut Shared, action| {
        w.apply_all(vec![action], sh);
    };
    let open = |w: &mut EditorWindow, sh: &mut Shared, name: &str, text: &str| {
        apply(w, sh, Action::GitReviewReport {
            label: format!("src/{name}"),
            patch: format!("diff --git a/{name} b/{name}\nindex 1..2 100644\n--- a/{name}\n+++ b/{name}\n@@ -1 +1 @@\n-old\n+{text}\n"),
            single_file: true,
            review: Some(GitReview {
                root: dir.path().to_owned(), repository: repository.clone(),
                path: name.as_bytes().to_vec(), kind: DiffKind::Unstaged, generation,
            }),
            generation,
        });
    };
    w.side.tree.set_root(dir.path().to_owned());
    w.side.git.seed_review(
        Status {
            repository: repository.clone(),
            worktree_root: dir.path().to_owned(),
            merge: None,
            branch: "main".into(),
            ahead: 0,
            behind: 0,
            head: None,
            changes: ["src/first.rs", "src/second.rs"]
                .into_iter()
                .map(|path| Change {
                    path: path.as_bytes().to_vec(),
                    index: b'.',
                    worktree: b'M',
                    conflicted: false,
                    conflict: None,
                    untracked: false,
                    repository: false,
                })
                .collect(),
            truncated: false,
        },
        Vec::new(),
    );
    let mut frames = Frames::new();
    frames.frame(&mut w, &mut sh, None);
    open(&mut w, &mut sh, "first.rs", "first revision");
    let Some(super::Page::GitDiff(first)) = w.page else { panic!("expected an editor tab") };
    open(&mut w, &mut sh, "second.rs", "second revision");
    let Some(super::Page::GitDiff(second)) = w.page else { panic!("expected another editor tab") };
    assert_ne!(first, second);
    assert!(w.compare.is_none(), "Git reviews use the editor surface");
    assert_eq!(w.tabs.len(), 1);
    let shown = frames.frame(&mut w, &mut sh, Some("git-diff-tab"));
    for text in ["SOURCE CONTROL", "first.rs", "second.rs", "second revision", "Stage Hunk"] {
        assert!(shown.iter().any(|actual| actual == text), "{text}: {shown:?}");
    }
    let sidebar = frames.labels.iter().find(|(text, _)| text == "SOURCE CONTROL").unwrap().1.x;
    let revision = frames.labels.iter().find(|(text, _)| text == "second revision").unwrap().1.x;
    assert!(sidebar < revision);
    assert!(!shown.iter().any(|text| text.starts_with("Compare:")));

    open(&mut w, &mut sh, "first.rs", "updated first revision");
    assert_eq!(w.page, Some(super::Page::GitDiff(first)));
    assert_eq!(w.git_diffs.entries.len(), 2);
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(shown.iter().any(|text| text == "updated first revision"));
    apply(&mut w, &mut sh, Action::Run(Command::CloseTab));
    assert_eq!(w.page, Some(super::Page::GitDiff(second)));
    apply(&mut w, &mut sh, Action::CloseGitDiff(second));
    assert_eq!(w.page, None);
    assert_eq!(w.tab().text(), "work in progress");
    assert!(w.tab().is_dirty());
}

#[test]
fn unified_extensions_panel_shows_builtin_details_keyboard_nav_and_capability_summaries() {
    use crate::actions::Action;
    use app_io::editor_settings::ViewMode;

    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let bytes = package::build(&Script::new().wasm(), testkit::manifest("acme.wasm", "1.0.0").as_bytes()).unwrap();
    runtime.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    ext::set_runtime(Some(runtime));

    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [SIZE.x, SIZE.y]));
    let mut settings = app_io::Settings { show_sidebar: true, ..Default::default() };
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    w.side.mode = SideMode::Extensions;
    w.side.ext.filter = "@wasm acme".into();
    let mut frames = Frames::new();
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(shown.iter().any(|t| t.contains("acme.wasm")));
    assert!(!shown.iter().any(|t| t == "Markdown"));

    w.side.ext.filter = "@builtin markdown".into();
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(shown.iter().any(|t| t == "Markdown"));
    assert!(!shown.iter().any(|t| t.contains("acme.wasm")));

    // Focus the Extensions filter box, then ArrowDown + Enter selects Markdown and opens its unified details page.
    let filter_pos = frames
        .labels
        .iter()
        .find(|(text, _)| text == "@builtin markdown")
        .map(|(_, pos)| *pos)
        .expect("extensions filter text rendered");
    frames.events.push(egui::Event::PointerMoved(filter_pos));
    frames.events.push(egui::Event::PointerButton {
        pos: filter_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    frames.events.push(egui::Event::PointerButton {
        pos: filter_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    frames.frame(&mut w, &mut sh, None);
    frames.events.push(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    frames.events.push(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    frames.frame(&mut w, &mut sh, None);
    let shown = frames.frame(&mut w, &mut sh, None);
    for needle in ["Markdown", "drin.markdown", "Live preview in editor", "Default view mode", "CAPABILITY"] {
        assert!(shown.iter().any(|t| t.contains(needle)), "`{needle}` missing: {shown:?}");
    }

    // Render Light-theme JSON built-in details snapshot for visual verification (when DRIN_TEST_PNG is set).
    sh.settings.dark_mode = false;
    crate::theme::apply(&frames.ctx, sh.settings);
    w.side.ext.filter.clear();
    w.side.ext.selected = Some("drin.json".into());
    w.side.ext.expanded = Some("drin.json".into());
    w.apply_all(vec![Action::OpenExtDetails("drin.json".into())], &mut sh);
    for _ in 0..2 {
        frames.frame(&mut w, &mut sh, None);
    }
    frames.frame(&mut w, &mut sh, Some("extensions-clean-studio-light"));

    // Applying built-in & view-mode actions persists into Settings.
    w.apply_all(
        vec![
            Action::SetBuiltinSetting("drin.markdown".into(), "live_preview".into(), false.into()),
            Action::SetFileTypeViewMode("markdown".into(), Some(ViewMode::Edit)),
        ],
        &mut sh,
    );
    assert_eq!(sh.settings.builtin_setting("drin.markdown", "live_preview").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        sh.settings.editor_at(app_io::editor_settings::EditorScope::FileType, None, Some("markdown")).view_mode,
        Some(ViewMode::Edit)
    );

    // WASM .dpx details exposes plain-English capability summary.
    w.apply_all(vec![Action::OpenExtDetails("acme.wasm".into())], &mut sh);
    let shown = frames.frame(&mut w, &mut sh, None);
    assert!(shown.iter().any(|t| t.contains("Sandboxed WASM:")));

    ext::set_runtime(None);
}
