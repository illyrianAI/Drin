//! Cross-platform HiDPI atlas stability, keybinding rebinding/persistence, built-in gating
//! (`drin.terminal` / `drin.agent`), mobile memory eviction, narrow viewports, and Arabic RTL rendering.

use crate::{
    actions::Actions,
    app::{
        preferences::{Preferences, Status as PrefStatus},
        window_spec, DrinApp,
    },
    builtins,
    commands::Command,
    dialog::{self, FileDialog, Mode as DialogMode},
    i18n, keybindings,
    panels::{banner, find_bar, palette::PaletteState},
    shared::Shared,
    theme,
    window::{settings::shortcuts::ShortcutEditor, EditorWindow},
};
use app_io::{editor_settings::ViewMode, store::JsonStore, ExternalChange, Settings};
use app_shell::Host;
use egui::{
    epaint::Shape, Context, Event, FontId, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, ViewportId,
    ViewportInfo,
};
use std::time::{Duration, Instant};

struct RegistryGuard;
impl Drop for RegistryGuard {
    fn drop(&mut self) {
        formats::registry::set_disabled([]);
        doc_codecs::set_enabled(false, false);
    }
}

struct LocaleGuard;
impl Drop for LocaleGuard {
    fn drop(&mut self) {
        i18n::set_active(None);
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

fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Pos2> {
    fn walk(shape: &Shape, needle: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(t) if t.galley.text() == needle => Some(t.pos + t.galley.size() * 0.5),
            Shape::Vec(list) => list.iter().find_map(|s| walk(s, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|s| walk(&s.shape, needle))
}

fn key_press(key: Key, modifiers: Modifiers) -> Vec<Event> {
    vec![
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers },
        Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
    ]
}

fn primary_mod() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE }
    } else {
        Modifiers { ctrl: true, command: true, ..Modifiers::NONE }
    }
}

#[test]
fn hidpi_scale_cycling_with_atlas_reset_keeps_memory_and_metrics_bounded() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;

    let ctx = Context::default();
    let mut settings = Settings::default();
    theme::apply(&ctx, &settings);
    let mut win = EditorWindow::new(1, true, window_spec(None));
    win.attach_context(&ctx);
    win.tab_mut().replace_text(&"The quick brown fox jumps over the lazy dog 0123456789 {}[]()<>;:,.\n".repeat(120));

    let mut spawn = Vec::new();
    let mut run_at_dpi = |ppp: f32, reset: bool| -> usize {
        if reset {
            theme::reset_font_atlas(&ctx);
            for tab in &mut win.tabs {
                tab.layout_cache = None;
            }
        }
        ctx.set_pixels_per_point(ppp);
        let mut viewports = egui::ViewportIdMap::default();
        viewports.insert(ViewportId::ROOT, ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() });
        let mut atlas_bytes = 0usize;
        for _ in 0..2 {
            let mut sh = Shared {
                settings: &mut settings,
                spawn: &mut spawn,
                quitting: false,
                request_quit: false,
                dirty_paths: &[],
                other_document_bytes: 0,
            };
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                    focused: true,
                    viewports: viewports.clone(),
                    ..Default::default()
                },
                |ui| win.ui(ui, &mut sh),
            );
            for deltas in out.textures_delta.set.values() {
                for delta in deltas.iter().filter(|d| d.pos.is_none()) {
                    atlas_bytes = delta.image.width() * delta.image.height() * 4;
                }
            }
            out.textures_delta.clear();
        }
        atlas_bytes
    };

    let atlas_at_1x = run_at_dpi(1.0, false);
    let font = FontId::monospace(14.0);
    let width_before = ctx.fonts_mut(|f| f.glyph_width(&font, 'W'));
    assert!(width_before > 0.0 && atlas_at_1x > 0);

    let (last_atlas_bytes, stats) = perfkit::measure(|| {
        let _ = run_at_dpi(2.0, true);
        let _ = run_at_dpi(1.5, true);
        run_at_dpi(1.0, true)
    });
    let width_after = ctx.fonts_mut(|f| f.glyph_width(&font, 'W'));
    assert!(
        (width_after - width_before).abs() < 0.01,
        "DPI cycling must preserve glyph width: before={width_before}, after={width_after}"
    );
    assert!(
        last_atlas_bytes <= atlas_at_1x * 2,
        "returning from 2.0x to 1.0x with atlas reset must bound texture size: now={last_atlas_bytes}, base={atlas_at_1x}"
    );
    assert!(stats.retained < 4 * 1024 * 1024, "DPI cycling retained too much heap: {} bytes", stats.retained);
}

#[test]
fn shortcut_editor_persistence_preferences_platform_labels_and_command_palette() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;
    let _locale = LocaleGuard;

    let ctx = Context::default();
    let mut settings = Settings::default();
    theme::apply(&ctx, &settings);
    let mut kb = keybindings::State::default();
    let mut editor = ShortcutEditor::default();
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(820.0, 520.0));
    let mut time = 0.0;

    let mut run_editor = |editor: &mut ShortcutEditor,
                          kb: &mut keybindings::State,
                          settings: &mut Settings,
                          query: &str,
                          events: Vec<Event>|
     -> Vec<egui::epaint::ClippedShape> {
        time += 0.1;
        let mut out = ctx.run_ui(
            RawInput { screen_rect: Some(rect), focused: true, time: Some(time), events, ..Default::default() },
            |ui| {
                kb.sync(ui.ctx(), settings);
                editor.capture_input(ui.ctx());
                egui::CentralPanel::default().show(ui, |ui| {
                    editor.show(ui, settings, query, false);
                });
            },
        );
        out.textures_delta.clear();
        out.shapes
    };

    // 1. 2-stroke chord recording on "format-doc": Ctrl/Cmd+K then Ctrl/Cmd+M, confirmed with Enter.
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "format-doc", Vec::new());
    editor.begin_capture_for_test("format-doc");
    assert!(editor.recording());
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "format-doc", key_press(Key::K, primary_mod()));
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "format-doc", key_press(Key::M, primary_mod()));
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "format-doc", key_press(Key::Enter, Modifiers::NONE));
    assert!(!editor.recording());
    let expected_chord = if cfg!(target_os = "macos") { "Cmd+K Cmd+M" } else { "Ctrl+K Ctrl+M" };
    assert!(
        settings.shortcuts.get("format-doc").is_some_and(|v| v.iter().any(|s| s == expected_chord)),
        "expected 2-stroke chord {expected_chord} stored, got {:?}",
        settings.shortcuts.get("format-doc")
    );

    // 2. Conflict detection & override: bind Save's default shortcut (Ctrl/Cmd+S) to "toggle-wrap".
    editor.begin_capture_for_test("toggle-wrap");
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "toggle-wrap", key_press(Key::S, primary_mod()));
    let shapes = run_editor(&mut editor, &mut kb, &mut settings, "toggle-wrap", Vec::new());
    let mut modal_texts = Vec::new();
    for s in &shapes {
        collect_texts(&s.shape, &mut modal_texts);
    }
    assert!(modal_texts.iter().any(|t| t.contains("Conflicts with")), "conflict warning must render: {modal_texts:?}");
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "toggle-wrap", key_press(Key::Enter, Modifiers::NONE));
    assert!(!editor.recording());
    let expected_save = if cfg!(target_os = "macos") { "Cmd+S" } else { "Ctrl+S" };
    assert!(settings.shortcuts.get("toggle-wrap").is_some_and(|v| v.iter().any(|s| s == expected_save)));

    // 3. Escape cancels recording without mutating settings.
    let snapshot = settings.shortcuts.clone();
    editor.begin_capture_for_test("new-tab");
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "new-tab", key_press(Key::F9, Modifiers::NONE));
    let _ = run_editor(&mut editor, &mut kb, &mut settings, "new-tab", key_press(Key::Escape, Modifiers::NONE));
    assert!(!editor.recording(), "Escape must cancel recording");
    assert_eq!(settings.shortcuts, snapshot, "cancelled recording must not mutate shortcuts");

    // 4. Unbind (empty user list) & Reset-to-default via UI button.
    settings.shortcuts.insert("toggle-wrap".into(), Vec::new());
    let shapes = run_editor(&mut editor, &mut kb, &mut settings, "toggle-wrap", Vec::new());
    let mut texts = Vec::new();
    for s in &shapes {
        collect_texts(&s.shape, &mut texts);
    }
    assert!(texts.iter().any(|t| t == "Unbound"), "empty shortcut override must render as Unbound");
    let reset_pos = find_text_center(&shapes, "Reset").expect("Reset button must appear on modified row");
    let _ = run_editor(
        &mut editor,
        &mut kb,
        &mut settings,
        "toggle-wrap",
        vec![
            Event::PointerMoved(reset_pos),
            Event::PointerButton {
                pos: reset_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: reset_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(!settings.shortcuts.contains_key("toggle-wrap"), "Reset must restore default binding");

    // 5. End-to-end disk persistence + Preferences::{tick, flush_with} + Status::Unsupported (SettingsVersion).
    let dir = tempfile::tempdir().unwrap();
    let store = JsonStore::at(dir.path().join("settings.json"));
    settings.shortcuts.insert("toggle-wrap".into(), vec!["Primary+K Primary+W".into()]);
    let mut prefs = Preferences::new(&Settings::default());
    let now = Instant::now();
    assert!(prefs.changed(&settings, now));
    assert!(prefs.status == PrefStatus::Pending);
    assert_eq!(prefs.tick(now + Duration::from_secs(1), |s| s.save_to(&store)), None);
    assert!(prefs.status == PrefStatus::Saved);

    // Verify immediate flush path persists a subsequent tweak cleanly to disk.
    settings.word_wrap = !settings.word_wrap;
    prefs.flush_with(&settings, |s| s.save_to(&store));
    assert!(prefs.status == PrefStatus::Saved);

    let reloaded = Settings::load_from(&store);
    assert_eq!(reloaded.shortcuts.get("toggle-wrap"), Some(&vec!["Primary+K Primary+W".into()]));
    assert_eq!(reloaded.word_wrap, settings.word_wrap);

    // Newer settings schema version on disk triggers Status::Unsupported cleanly.
    let future_store = JsonStore::at(dir.path().join("future.json"));
    std::fs::write(dir.path().join("future.json"), r#"{"version": 999}"#).unwrap();
    let mut future_prefs = Preferences::new(&Settings::default());
    assert!(future_prefs.changed(&reloaded, now));
    assert_eq!(future_prefs.tick(now + Duration::from_secs(1), |s| s.save_to(&future_store)), None);
    assert!(future_prefs.status == PrefStatus::Unsupported);
    assert!(future_prefs.status.label().contains("newer version"));

    // 6. Rebuild keybindings::State from reloaded Settings & fire the 2-stroke chord!
    let mut kb2 = keybindings::State::default();
    let mut step_kb = |events: Vec<Event>| -> Vec<keybindings::Target> {
        time += 0.1;
        let mut fired = Vec::new();
        let mut out = ctx.run_ui(
            RawInput { screen_rect: Some(rect), focused: true, time: Some(time), events, ..Default::default() },
            |ui| {
                kb2.sync(ui.ctx(), &reloaded);
                kb2.dispatch(ui.ctx(), false, true, true, &mut fired);
            },
        );
        out.textures_delta.clear();
        fired
    };
    assert!(step_kb(key_press(Key::K, primary_mod())).is_empty(), "first stroke of chord must wait for second stroke");
    assert_eq!(step_kb(key_press(Key::W, primary_mod())), vec![keybindings::Target::Command(Command::ToggleWrap)]);

    // 7. Platform shortcut label check (Ctrl vs Cmd/⌘) & Command Palette filtering + headless render.
    let save_label = keybindings::command_label(&ctx, Command::Save).expect("Save shortcut label");
    if cfg!(target_os = "macos") {
        assert!(save_label.contains("Cmd+"), "macOS label must use Cmd+: {save_label}");
    } else {
        assert!(save_label.contains("Ctrl+"), "non-macOS label must use Ctrl+: {save_label}");
    }
    let mut pal = PaletteState::default();
    pal.open_with(">format");
    let items = pal.matching(None);
    assert!(items.iter().any(|i| i.command == Command::FormatDoc), "Command Palette must filter >format to FormatDoc");
    let mut actions = Actions::new();
    for _ in 0..2 {
        let mut out = ctx.run_ui(RawInput { screen_rect: Some(rect), focused: true, ..Default::default() }, |ui| {
            crate::panels::palette::show(ui.ctx(), &mut pal, None, None, &[], &[], &mut actions);
        });
        out.textures_delta.clear();
    }
}

#[test]
fn builtin_gating_terminal_and_agent_respect_default_safe_mode_admin_policy_and_zero_pty() {
    let _serial = perfkit::serial();
    #[cfg(feature = "plugins")]
    let _rt_guard = RuntimeGuard;

    let default_settings = Settings::default();
    assert!(!builtins::terminal_enabled(&default_settings), "drin.terminal must be off by default");
    assert!(!builtins::agent_enabled(&default_settings), "drin.agent must be off by default");

    // Verify locked-disabled status of drin.agent even if caller tries both API and direct vec mutation.
    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.terminal", true);
    settings.set_builtin_enabled("drin.agent", true);
    assert!(Settings::is_builtin_locked_disabled("drin.agent"));
    assert!(!settings.is_builtin_enabled("drin.agent"), "locked built-in must reject set_builtin_enabled");
    settings.enabled_builtins.push("drin.agent".into());
    assert!(!settings.is_builtin_enabled("drin.agent"), "locked built-in must stay disabled even on raw vec push");
    assert!(!builtins::agent_enabled(&settings));

    #[cfg(feature = "plugins")]
    {
        use extensions::{
            policy::{Policy, PolicyState, Switch},
            Runtime, StartOptions,
        };
        let dir = tempfile::tempdir().unwrap();

        // Normal runtime: terminal_enabled follows settings, agent_enabled stays locked off.
        let normal = Runtime::start(StartOptions {
            root: Some(dir.path().to_owned()),
            policy: Some(PolicyState::Absent),
            safe_mode: false,
            ..StartOptions::default()
        });
        crate::ext::set_runtime(Some(normal));
        assert!(!crate::panels::activity::safe_mode());
        assert!(builtins::terminal_enabled(&settings), "terminal enabled when opted in under normal runtime");
        assert!(!builtins::agent_enabled(&settings), "agent remains locked disabled");

        // --safe-mode runtime: activity::safe_mode() is true and blocks terminal & agent.
        let safe = Runtime::start(StartOptions {
            root: Some(dir.path().to_owned()),
            policy: Some(PolicyState::Absent),
            safe_mode: true,
            ..StartOptions::default()
        });
        crate::ext::set_runtime(Some(safe));
        assert!(crate::panels::activity::safe_mode(), "activity::safe_mode() must reflect safe_mode runtime");
        assert!(!builtins::terminal_enabled(&settings), "--safe-mode must block terminal");
        assert!(!builtins::agent_enabled(&settings), "--safe-mode must block agent");

        // Admin policy denying extensions: rt.disabled_reason().is_some() blocks terminal & agent.
        let denied = Runtime::start(StartOptions {
            root: Some(dir.path().to_owned()),
            policy: Some(PolicyState::Active(Policy { extensions: Switch::Deny, ..Policy::default() })),
            safe_mode: false,
            ..StartOptions::default()
        });
        assert!(denied.disabled_reason().is_some());
        crate::ext::set_runtime(Some(denied));
        assert!(!crate::panels::activity::safe_mode(), "admin policy deny is distinct from safe mode");
        assert!(!builtins::terminal_enabled(&settings), "admin policy must block terminal");
        assert!(!builtins::agent_enabled(&settings), "admin policy must block agent");
    }

    // Disabled terminal commands refuse, show toast, and spawn ZERO PTY sessions.
    let mut win = EditorWindow::new(1, true, window_spec(None));
    let ctx = Context::default();
    win.attach_context(&ctx);
    let mut off_settings = Settings::default();
    let mut spawn = Vec::new();
    let mut sh = Shared {
        settings: &mut off_settings,
        spawn: &mut spawn,
        quitting: false,
        request_quit: false,
        dirty_paths: &[],
        other_document_bytes: 0,
    };
    for run_fn in [
        EditorWindow::run_terminal_toggle_for_test,
        EditorWindow::run_terminal_new_for_test,
        EditorWindow::run_terminal_split_for_test,
    ] {
        win.clear_toast_for_test();
        run_fn(&mut win, &mut sh);
        assert!(win.toast_text().is_some(), "disabled terminal command must toast");
        #[cfg(not(target_os = "android"))]
        assert!(win.terminal_is_empty_for_test(), "disabled terminal must spawn zero PTYs");
    }
}

#[test]
fn memory_warning_evicts_rebuildable_caches_while_preserving_dirty_text_and_undo_history() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;

    let mut app = DrinApp::test_app();
    app.settings_mut().set_builtin_enabled("drin.markdown", true);
    builtins::sync_registry(app.settings_mut());

    let ctx = Context::default();
    let _ = app.window_opened(0, &ctx);
    {
        let tab = app.windows_mut()[0].tab_mut();
        tab.format = formats::registry::by_id("markdown").unwrap();
        tab.view_mode = ViewMode::Split;
        tab.replace_text("# Original\n\ninitial\n");
        tab.doc.mark_saved();
        tab.replace_text("# Updated\n\nunsaved body\n");
        let _ = tab.builtin_outline();
        let _ = tab.preview();
    }
    // Render one frame so layout_cache is also populated.
    let mut out = ctx.run_ui(
        RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 640.0))), ..Default::default() },
        |ui| app.ui(0, ui),
    );
    out.textures_delta.clear();

    assert!(app.windows()[0].tab().has_preview_cache(), "preview cache must be populated before memory warning");
    assert!(app.windows()[0].tab().has_outline_cache(), "outline cache must be populated before memory warning");
    assert!(app.windows()[0].tab().layout_cache.is_some(), "layout cache must be populated before memory warning");

    app.on_memory_warning();

    let tab = app.windows_mut()[0].tab_mut();
    assert!(!tab.has_preview_cache(), "on_memory_warning must evict preview cache");
    assert!(!tab.has_outline_cache(), "on_memory_warning must evict outline cache");
    assert!(tab.layout_cache.is_none(), "on_memory_warning must evict layout cache");
    assert!(tab.is_dirty(), "unsaved dirty state must survive memory warning");
    assert_eq!(tab.text(), "# Updated\n\nunsaved body\n", "unsaved text must survive memory warning");
    tab.undo();
    assert_eq!(tab.text(), "# Original\n\ninitial\n", "undo history must survive memory warning");
    tab.redo();
    assert_eq!(tab.text(), "# Updated\n\nunsaved body\n", "redo history must survive memory warning");
}

#[test]
fn narrow_mobile_viewports_and_arabic_rtl_render_all_surfaces_without_panics_or_missing_glyphs() {
    let _serial = perfkit::serial();
    let _guard = RegistryGuard;
    let _locale = LocaleGuard;
    #[cfg(feature = "plugins")]
    let _rt_guard = RuntimeGuard;

    let mut settings = Settings::default();
    settings.set_builtin_enabled("drin.markdown", true);
    builtins::sync_registry(&settings);

    // 1. Narrow mobile phone viewports (360x640 and 320x568): Welcome, Editor, Preview, Find/Replace, Settings, Dialog.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.md"), "# Phone\n\nHello mobile!\n").unwrap();
    settings.workspace_root = Some(dir.path().to_owned());

    for size in [Vec2::new(360.0, 640.0), Vec2::new(320.0, 568.0)] {
        let ctx = Context::default();
        theme::apply(&ctx, &settings);
        let mut win = EditorWindow::new(1, true, window_spec(None));
        win.attach_context(&ctx);
        win.tab_mut().format = formats::registry::by_id("markdown").unwrap();
        win.tab_mut().replace_text("# Mobile Heading\n\nBody paragraph with searchable text.\n");
        let pump = |win: &mut EditorWindow, settings: &mut Settings| {
            let mut count = 0usize;
            let mut spawn = Vec::new();
            for _ in 0..2 {
                let mut sh = Shared {
                    settings,
                    spawn: &mut spawn,
                    quitting: false,
                    request_quit: false,
                    dirty_paths: &[],
                    other_document_bytes: 0,
                };
                let mut out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        focused: true,
                        ..Default::default()
                    },
                    |ui| win.ui(ui, &mut sh),
                );
                count = out.shapes.len();
                out.textures_delta.clear();
            }
            assert!(count > 0, "expected painted shapes at {}x{}", size.x, size.y);
        };

        // Welcome
        win.show_welcome_for_test();
        pump(&mut win, &mut settings);
        // Editor + floating Find/Replace
        win.tab_mut().view_mode = ViewMode::Edit;
        win.find_mut_for_test().open(true, Some("searchable"));
        let mut act_spawn = Vec::new();
        win.apply_actions_for_test(
            vec![crate::actions::Action::Activate(0)],
            &mut Shared {
                settings: &mut settings,
                spawn: &mut act_spawn,
                quitting: false,
                request_quit: false,
                dirty_paths: &[],
                other_document_bytes: 0,
            },
        );
        pump(&mut win, &mut settings);
        // Preview
        win.tab_mut().view_mode = ViewMode::Preview;
        pump(&mut win, &mut settings);
        // Settings
        win.open_settings_for_test();
        pump(&mut win, &mut settings);
        // File Dialog
        let mut dlg = FileDialog::new(DialogMode::OpenFiles, "Open files", Some(dir.path()), "");
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let _ = dialog::show(ui.ctx(), &mut dlg);
                },
            );
            assert!(!out.shapes.is_empty());
            out.textures_delta.clear();
        }
    }

    // 2. Arabic RTL pack: render dialog/view, find_bar, banner, and editor headlessly with zero missing glyphs.
    #[cfg(feature = "plugins")]
    {
        use plugin_host::package::{build_with_font, EMPTY_MODULE};
        let rt_dir = tempfile::tempdir().unwrap();
        let rt = extensions::Runtime::start(extensions::StartOptions {
            root: Some(rt_dir.path().to_owned()),
            ..Default::default()
        });
        let manifest = include_bytes!("../../../examples/extensions/locale-ar/extension.json");
        let font_bytes = include_bytes!("../../../examples/extensions/locale-ar/ui.ttf");
        let bytes = build_with_font(&EMPTY_MODULE, manifest, Some(font_bytes)).unwrap();
        let info = extensions::inspect_bytes(bytes, &[], &extensions::policy::PolicyState::Absent).unwrap();
        rt.install(&info, false).unwrap();
        crate::ext::set_runtime(Some(rt));
        i18n::set_active(Some("drin.locale-ar/ar"));
        assert!(i18n::is_rtl(), "Arabic locale pack must activate RTL mode");

        let ctx = Context::default();
        theme::apply(&ctx, &settings);
        let rtl_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 560.0));
        let mut dlg =
            FileDialog::new(DialogMode::OpenFiles, &i18n::tr("dialog.open", "Open files"), Some(dir.path()), "");
        let mut find = find_bar::FindState::default();
        find.open(true, Some("\u{0645}\u{0631}\u{062d}\u{0628}\u{0627}"));
        let mut win = EditorWindow::new(2, true, window_spec(None));
        win.attach_context(&ctx);
        win.tab_mut().replace_text(
            "\u{0645}\u{0631}\u{062d}\u{0628}\u{0627} \u{0628}\u{0627}\u{0644}\u{0639}\u{0627}\u{0644}\u{0645} 123\n",
        );
        win.tab_mut().external = Some(ExternalChange::Modified);

        let mut painted = Vec::new();
        let mut spawn = Vec::new();
        for _ in 0..2 {
            let mut actions = Actions::new();
            let mut sh = Shared {
                settings: &mut settings,
                spawn: &mut spawn,
                quitting: false,
                request_quit: false,
                dirty_paths: &[],
                other_document_bytes: 0,
            };
            let mut out =
                ctx.run_ui(RawInput { screen_rect: Some(rtl_rect), focused: true, ..Default::default() }, |ui| {
                    win.ui(ui, &mut sh);
                    banner::show(ui, 0, win.tab(), &mut actions);
                    find_bar::show_floating(ui.ctx(), rtl_rect, &mut find, &mut actions);
                    let _ = dialog::show(ui.ctx(), &mut dlg);
                });
            painted.clear();
            for s in &out.shapes {
                collect_texts(&s.shape, &mut painted);
            }
            out.textures_delta.clear();
        }
        assert!(!painted.is_empty());
        let font = FontId::proportional(14.0);
        let mut verify_out = ctx.run_ui(RawInput::default(), |ui| {
            for text in &painted {
                let printable: String = text.chars().filter(|c| !c.is_control()).collect();
                assert!(
                    ui.fonts_mut(|f| f.has_glyphs(&font, &printable)),
                    "missing RTL glyph in painted text: {printable:?}"
                );
            }
        });
        verify_out.textures_delta.clear();
    }
}
