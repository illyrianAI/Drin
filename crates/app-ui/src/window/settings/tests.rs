use super::*;
use crate::{
    actions::Action,
    commands::Command,
    shared::Shared,
    window::{EditorWindow, Page},
};
use egui::{epaint::Shape, Context, Pos2, RawInput, Rect};

fn texts(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Text(t) => out.push(t.galley.text().to_owned()),
        Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
        _ => {}
    }
}

fn run_settings(
    ctx: &Context,
    state: &mut SettingsState,
    settings: &mut Settings,
    actions: &mut Actions,
) -> Vec<String> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780.0, 540.0))),
        focused: true,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| show_page(ui, state, settings, actions, &editor::DocumentScope::default()));
    out.textures_delta.clear();
    let mut found = Vec::new();
    out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
    found
}

#[test]
fn recovery_status_reflects_journal_availability() {
    let _serial = perfkit::serial();
    let ctx = Context::default();
    let mut state = SettingsState { query: "Recovery journal".into(), ..SettingsState::default() };
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    for unavailable in [true, false] {
        state.journal_unavailable = unavailable;
        let labels = run_settings(&ctx, &mut state, &mut settings, &mut actions);
        assert_eq!(labels.iter().any(|t| t == "Unavailable"), unavailable);
        assert_eq!(labels.iter().any(|t| t == "On"), !unavailable);
    }
}

#[test]
fn the_form_lists_every_option_and_leaves_settings_alone_until_changed() {
    let mut settings = Settings::default();
    let before = settings.clone();
    let ctx = Context::default();
    let mut actions = Actions::new();
    let mut found = Vec::new();
    for sec in Section::ALL {
        let mut state = SettingsState { section: sec, ..SettingsState::default() };
        found.extend(run_settings(&ctx, &mut state, &mut settings, &mut actions));
    }
    for needle in [
        "Appearance",
        "Theme",
        "Interface zoom",
        "Font size",
        "Word wrap",
        "Line numbers",
        "Smart typing",
        "Spell check",
    ] {
        assert!(found.iter().any(|t| t.contains(needle)), "{needle} missing");
    }
    for needle in [
        "Default view mode",
        "Show sidebar",
        "Primary side bar position",
        "Show secondary side bar",
        "Show bottom panel",
        "Show breadcrumbs",
        "Show activity bar",
        "Show status bar",
        "Workspace",
        "Recent files",
        "Safety and privacy",
        "About",
    ] {
        assert!(found.iter().any(|t| t.contains(needle)), "{needle} missing");
    }
    assert_eq!(settings, before);
}

#[test]
fn visible_options_finds_every_option_and_filters_by_title_and_help() {
    assert_eq!(visible_options("").len(), ALL_OPTIONS.len());
    let wrap = visible_options("wrap");
    assert!(wrap.iter().any(|o| o.id == OptionId::WordWrap));
    let gutter = visible_options("gutter");
    assert_eq!(gutter.len(), 1);
    assert_eq!(gutter[0].id, OptionId::LineNumbers);
    assert!(visible_options("zzzz-nonexistent").is_empty());
}

#[test]
fn section_selection_and_arrow_keys_move_between_sections() {
    assert_eq!(Section::Appearance.prev(), Section::Appearance);
    assert_eq!(Section::Appearance.next(), Section::Editor);
    assert_eq!(Section::About.next(), Section::About);

    let ctx = Context::default();
    let mut state = SettingsState::default();
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780.0, 540.0))),
        focused: true,
        events: vec![egui::Event::Key {
            key: Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let mut out = ctx
        .run_ui(input, |ui| show_page(ui, &mut state, &mut settings, &mut actions, &editor::DocumentScope::default()));
    out.textures_delta.clear();
    assert_eq!(state.section, Section::Editor);
}

#[test]
fn search_filters_across_sections_and_shows_empty_state() {
    let ctx = Context::default();
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::Appearance, query: "spell".into(), ..SettingsState::default() };
    let shown = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(shown.iter().any(|t| t.contains("Spell check")));
    assert!(!shown.iter().any(|t| t.contains("Font size")));

    state.query = "no-such-option-xyz".into();
    let empty = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(empty.iter().any(|t| t.contains("No settings match")));
}

#[test]
fn theme_card_click_emits_set_theme() {
    let ctx = Context::default();
    let settings = Settings { dark_mode: true, ..Default::default() };
    let mut actions = Actions::new();
    let mut light_pos = Pos2::ZERO;
    let frame = |events: Vec<egui::Event>, actions: &mut Actions, light_pos: &mut Pos2| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 200.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            theme_cards::show(ui, &settings, actions);
            // Second card fills the right half of the two-column responsive row.
            *light_pos = egui::pos2(ui.min_rect().left() + ui.min_rect().width() * 0.75, ui.min_rect().top() + 50.0);
        });
        out.textures_delta.clear();
    };
    frame(vec![], &mut actions, &mut light_pos);
    let target = light_pos;
    let click = |pressed| egui::Event::PointerButton {
        pos: target,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![egui::Event::PointerMoved(target), click(true)], &mut actions, &mut light_pos);
    frame(vec![click(false)], &mut actions, &mut light_pos);
    assert_eq!(actions, vec![Action::SetTheme(None, false)]);
}

#[test]
fn a_click_on_the_switch_flips_the_value() {
    let ctx = Context::default();
    let mut on = false;
    let mut at = Pos2::ZERO;
    let frame = |ctx: &Context, events: Vec<egui::Event>, on: &mut bool, at: &mut Pos2| {
        let input = RawInput { events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let r = toggle(ui, on);
            *at = r.rect.center();
        });
        out.textures_delta.clear();
    };
    frame(&ctx, vec![], &mut on, &mut at);
    let target = at;
    let click = |pressed| egui::Event::PointerButton {
        pos: target,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, vec![egui::Event::PointerMoved(target), click(true)], &mut on, &mut at);
    frame(&ctx, vec![click(false)], &mut on, &mut at);
    assert!(on);
}

#[test]
fn the_command_opens_activates_and_closes_the_settings_tab() {
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    w.tab_mut().replace_text("keep me");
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
    assert!(!w.settings_open);
    w.run(Command::Settings, &mut sh);
    assert!(w.settings_open);
    assert_eq!(w.page, Some(Page::Settings));
    // Switching back to the document tab leaves Settings open in the tab strip.
    w.apply_all(vec![Action::Activate(0)], &mut sh);
    assert!(w.settings_open);
    assert_eq!(w.page, None);
    // Running Command::Settings again re-activates it.
    w.run(Command::Settings, &mut sh);
    assert_eq!(w.page, Some(Page::Settings));
    // Closing returns to the previous document tab; session restore never includes Settings.
    w.run(Command::CloseTab, &mut sh);
    assert!(!w.settings_open);
    assert_eq!(w.page, None);
    assert_eq!(w.tab().text(), "keep me");
    assert!(w.session_state().files.is_empty());
}

#[test]
fn welcome_is_a_non_document_tab_ignored_by_session_restore() {
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    assert_eq!(w.page, Some(Page::Welcome));
    assert!(!w.has_dirty());
    assert!(w.session_state().files.is_empty());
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
    let uid = w.tab().uid;
    w.apply_all(vec![Action::CloseWelcome], &mut sh);
    assert!(!w.welcome_dismissed);
    assert_eq!(w.page, Some(Page::Welcome));
    w.run(crate::commands::Command::CloseTab, &mut sh);
    assert_eq!(w.tab().uid, uid);
    assert!(!w.welcome_dismissed);
    assert_eq!(w.page, Some(Page::Welcome));
    w.settings_open = true;
    w.apply_all(vec![Action::CloseWelcome], &mut sh);
    assert!(w.welcome_dismissed);
    assert_eq!(w.page, None);
}

#[test]
fn settings_renders_in_dark_and_light() {
    let _serial = perfkit::serial();
    for (dark, name) in [(true, "settings-dark"), (false, "settings-light")] {
        let ctx = Context::default();
        let mut settings = Settings { dark_mode: dark, ..Default::default() };
        theme::apply(&ctx, &settings);
        let mut state = SettingsState::default();
        let mut actions = Actions::new();
        let size = vec2(800.0, 560.0);
        #[cfg(feature = "dev-tools")]
        let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba);
        for step in 0..3 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                focused: true,
                time: Some(step as f64 * 0.25),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show_page(ui, &mut state, &mut settings, &mut actions, &editor::DocumentScope::default())
                });
            });
            #[cfg(feature = "dev-tools")]
            {
                let (w, h) = (size.x as usize, size.y as usize);
                let mut pixels = vec![[0u8; 4]; w * h];
                let prims = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
                let mut buffer = softrender::BufferMutRef::new(&mut pixels, w, h);
                renderer.render(&mut buffer, &prims, &out.textures_delta, out.pixels_per_point);
                if step == 2 {
                    if let Some(dir) = std::env::var_os("DRIN_TEST_PNG") {
                        let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                        let file = std::fs::File::create(path).unwrap();
                        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
                        enc.set_color(png::ColorType::Rgba);
                        enc.set_depth(png::BitDepth::Eight);
                        let data: Vec<u8> = pixels.iter().flatten().copied().collect();
                        enc.write_header().unwrap().write_image_data(&data).unwrap();
                    }
                }
            }
            #[cfg(not(feature = "dev-tools"))]
            let _ = name;
            out.textures_delta.clear();
        }
    }
}

#[test]
fn language_and_resource_usage_options_search_and_render_in_multiple_languages() {
    struct ResetLocale;
    impl Drop for ResetLocale {
        fn drop(&mut self) {
            crate::i18n::set_active(None);
        }
    }
    let _serial = perfkit::serial();
    let _reset = ResetLocale;
    crate::i18n::set_active(None);

    let ctx = Context::default();
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::Appearance, ..SettingsState::default() };
    let appearance = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(appearance.iter().any(|t| t == "Language"), "{appearance:?}");

    state.section = Section::PreviewAndSidebar;
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 900.0))),
            focused: true,
            ..Default::default()
        },
        |ui| show_page(ui, &mut state, &mut settings, &mut actions, &editor::DocumentScope::default()),
    );
    out.textures_delta.clear();
    let mut preview = Vec::new();
    out.shapes.iter().for_each(|s| texts(&s.shape, &mut preview));
    assert!(preview.iter().any(|t| t == "Show RAM and CPU"), "{preview:?}");

    assert!(visible_options("ram").iter().any(|o| o.id == OptionId::ShowResourceUsage));
    crate::i18n::set_active(Some("sq"));
    assert!(visible_options("gjuha").iter().any(|o| o.id == OptionId::Language));
    assert!(visible_options("language").iter().any(|o| o.id == OptionId::Language));
    assert!(visible_options("settings.opt.").is_empty(), "internal i18n keys must not match user search");
}

#[test]
fn settings_renders_cleanly_at_narrow_mobile_width() {
    let ctx = Context::default();
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::Editor, ..SettingsState::default() };
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 560.0))),
        focused: true,
        ..Default::default()
    };
    let mut out = ctx
        .run_ui(input, |ui| show_page(ui, &mut state, &mut settings, &mut actions, &editor::DocumentScope::default()));
    let mut found = Vec::new();
    out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
    out.textures_delta.clear();
    assert!(!out.shapes.is_empty());
    // Narrow mode collapses to top section selector showing only the active section (not all 8 sidebar nav items).
    assert!(found.iter().any(|t| t == "Editor"), "{found:?}");
    assert!(found.iter().any(|t| t == "Word wrap"), "{found:?}");
    assert!(!found.iter().any(|t| t == "Safety and privacy"), "narrow mode should collapse sidebar nav: {found:?}");
}

#[test]
fn modified_only_empty_state_shows_message_instead_of_blank_page() {
    let ctx = Context::default();
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::Appearance, modified_only: true, ..SettingsState::default() };
    let shown = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(
        shown.iter().any(|t| t.contains("No modified settings in this section")),
        "expected modified empty state: {shown:?}"
    );

    state.query = "wrap".into();
    let search_shown = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(
        search_shown.iter().any(|t| t.contains("No modified settings match")),
        "expected modified search empty state: {search_shown:?}"
    );
}

#[test]
fn settings_search_finds_keyboard_shortcuts_and_sidebar_hint_uses_keybindings() {
    let ctx = Context::default();
    let mut settings = Settings::default();
    settings.shortcuts.insert("toggle-sidebar".into(), vec!["Ctrl+Alt+B".into()]);
    let mut keybindings = crate::keybindings::State::default();
    keybindings.sync(&ctx, &settings);

    let show_sidebar = ALL_OPTIONS.iter().find(|o| o.id == OptionId::ShowSidebar).unwrap();
    let help = show_sidebar.display_help_for(&ctx);
    assert!(help.contains("Ctrl+Alt+B"), "expected rebound shortcut hint, got: {help}");
    assert!(!help.contains("Ctrl+B"), "hardcoded Ctrl+B should be replaced: {help}");

    let mut actions = Actions::new();
    let mut state =
        SettingsState { section: Section::Appearance, query: "Ctrl+Alt+B".into(), ..SettingsState::default() };
    let by_key = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(by_key.iter().any(|t| t.contains("KEYBOARD SHORTCUTS")), "{by_key:?}");
    assert!(by_key.iter().any(|t| t.contains("Toggle Sidebar")), "{by_key:?}");

    state.query = "keyboard".into();
    let by_section = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(by_section.iter().any(|t| t.contains("Open keyboard shortcuts")), "{by_section:?}");
}

#[test]
fn font_size_has_no_duplicate_reset_button() {
    let ctx = Context::default();
    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::Appearance, ..SettingsState::default() };
    let unmodified = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(
        !unmodified.iter().any(|t| t == "Reset"),
        "unmodified Appearance options should not render an inline Reset button: {unmodified:?}"
    );

    settings.font_size = 18.0;
    let modified = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    let reset_count = modified.iter().filter(|t| t.as_str() == "Reset").count();
    assert_eq!(reset_count, 1, "modified FontSize should show exactly one Reset button: {modified:?}");
}

#[test]
fn at_modified_token_filters_to_modified_settings_and_guards_arrow_keys() {
    let ctx = Context::default();
    let mut settings = Settings { font_size: 18.0, ..Default::default() };
    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::Editor, query: "@modified".into(), ..SettingsState::default() };

    // ArrowDown must not switch sections while a search query is active.
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780.0, 540.0))),
        focused: true,
        events: vec![egui::Event::Key {
            key: Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let mut out = ctx
        .run_ui(input, |ui| show_page(ui, &mut state, &mut settings, &mut actions, &editor::DocumentScope::default()));
    let mut shown = Vec::new();
    out.shapes.iter().for_each(|s| texts(&s.shape, &mut shown));
    out.textures_delta.clear();

    assert_eq!(state.section, Section::Editor, "ArrowDown should be guarded while query is non-empty");
    assert!(
        shown.iter().any(|t| t.contains("Font size")),
        "expected modified Font size in @modified results: {shown:?}"
    );
    assert!(!shown.iter().any(|t| t == "Word wrap"), "unmodified Word wrap should be filtered out: {shown:?}");
}

#[test]
fn shortcuts_table_renders_columns_and_respects_modified_filter() {
    let ctx = Context::default();
    let mut settings = Settings::default();
    let mut keybindings = crate::keybindings::State::default();
    keybindings.sync(&ctx, &settings);

    let mut actions = Actions::new();
    let mut state = SettingsState { section: Section::KeyboardShortcuts, ..SettingsState::default() };
    let shown = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(shown.iter().any(|t| t == "COMMAND"), "expected COMMAND header: {shown:?}");
    assert!(shown.iter().any(|t| t == "KEYBINDING"), "expected KEYBINDING header: {shown:?}");
    assert!(shown.iter().any(|t| t == "SOURCE"), "expected SOURCE header: {shown:?}");

    state.modified_only = true;
    let empty = run_settings(&ctx, &mut state, &mut settings, &mut actions);
    assert!(
        empty.iter().any(|t| t.contains("No modified settings in this section")),
        "expected empty state when no shortcuts are customized: {empty:?}"
    );
}

#[test]
fn workbench_layout_options_track_modified_and_reset() {
    use app_io::settings::SidebarSide;

    let mut settings = Settings::default();
    let mut actions = Actions::new();
    let options = [
        OptionId::SidebarSide,
        OptionId::ShowSecondarySidebar,
        OptionId::ShowBottomPanel,
        OptionId::ShowBreadcrumbs,
        OptionId::ShowActivityBar,
        OptionId::ShowStatusBar,
    ];
    for id in options {
        assert!(!is_modified(&settings, id), "{id:?} should start unmodified");
    }

    settings.sidebar_side = SidebarSide::Right;
    settings.show_secondary_sidebar = true;
    settings.show_bottom_panel = true;
    settings.show_breadcrumbs = false;
    settings.show_activity_bar = false;
    settings.show_status_bar = false;

    for id in options {
        assert!(is_modified(&settings, id), "{id:?} should be marked modified");
        reset(&mut settings, id, &mut actions);
        assert!(!is_modified(&settings, id), "{id:?} should be reset to default");
    }
    assert_eq!(settings, Settings::default());
    assert!(actions.is_empty());
}
