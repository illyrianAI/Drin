use super::*;
use egui::{Modifiers, RawInput};

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }
}

fn frame(
    ctx: &Context,
    state: &mut State,
    settings: &Settings,
    time: f64,
    mut events: Vec<Event>,
    blocked: bool,
) -> (Vec<Target>, Vec<Event>) {
    let releases: Vec<_> = events
        .iter()
        .filter_map(|event| match *event {
            Event::Key { key, physical_key, modifiers, pressed: true, .. } => {
                Some(Event::Key { key, physical_key, modifiers, pressed: false, repeat: false })
            }
            _ => None,
        })
        .collect();
    events.extend(releases);
    let mut hits = Vec::new();
    let mut remaining = Vec::new();
    let mut frame = ctx.run_ui(RawInput { events, time: Some(time), focused: true, ..RawInput::default() }, |_| {
        state.sync(ctx, settings);
        state.dispatch(ctx, blocked, true, true, &mut hits);
        remaining = ctx.input(|input| {
            input.events.iter().filter(|event| !matches!(event, Event::Key { pressed: false, .. })).cloned().collect()
        });
    });
    frame.textures_delta.clear();
    (hits, remaining)
}

#[test]
fn defaults_unbind_and_users_override_conflicting_default_and_display_the_binding() {
    let ctx = Context::default();
    let mut state = State::default();
    let mut settings = Settings::default();
    let save = Target::Command(Command::Save);
    assert_eq!(frame(&ctx, &mut state, &settings, 0.0, vec![key(Key::S, Modifiers::COMMAND)], false).0, [save]);
    settings.shortcuts.insert("save".into(), Vec::new());
    assert!(frame(&ctx, &mut state, &settings, 0.1, vec![key(Key::S, Modifiers::COMMAND)], false).0.is_empty());
    assert_eq!(label(&ctx, Command::Save, None), None);
    settings.shortcuts.insert("save".into(), vec!["Primary+W".into()]);
    assert_eq!(frame(&ctx, &mut state, &settings, 0.2, vec![key(Key::W, Modifiers::COMMAND)], false).0, [save]);
    assert_eq!(label(&ctx, Command::CloseTab, None), None);
    assert_eq!(
        label(&ctx, Command::Save, None).as_deref(),
        Some(if cfg!(target_os = "macos") { "Cmd+W" } else { "Ctrl+W" })
    );
}

#[test]
fn chords_timeout_and_cancel_for_modal_input_ime_and_escape() {
    let ctx = Context::default();
    let mut state = State::default();
    let mut settings = Settings::default();
    settings.shortcuts.insert("save".into(), vec!["Primary+K Primary+M".into()]);
    let mut press = |time, key_code, blocked| {
        frame(
            &ctx,
            &mut state,
            &settings,
            time,
            vec![key(Key::ControlLeft, Modifiers::NONE), key(key_code, Modifiers::COMMAND)],
            blocked,
        )
    };
    assert!(press(0.0, Key::K, false).0.is_empty());
    assert_eq!(press(0.2, Key::M, false).0, [Target::Command(Command::Save)]);
    assert!(press(0.4, Key::K, false).0.is_empty());
    assert!(press(1.7, Key::M, false).0.is_empty());
    assert!(press(1.9, Key::K, false).0.is_empty());
    assert!(!press(2.0, Key::Escape, false).1.iter().any(|event| matches!(event, Event::Key { key: Key::Escape, .. })));
    assert!(press(2.1, Key::M, false).0.is_empty());
    assert!(press(2.2, Key::K, false).0.is_empty());
    assert!(press(2.3, Key::M, true).0.is_empty());
    assert!(press(2.4, Key::M, false).0.is_empty());
    assert!(press(2.5, Key::K, false).0.is_empty());
    let ime = Event::Ime(ImeEvent::Preedit { text: "input".into(), active_range_chars: None });
    let (hits, remaining) =
        frame(&ctx, &mut state, &settings, 2.6, vec![ime.clone(), key(Key::M, Modifiers::COMMAND)], false);
    assert!(hits.is_empty());
    assert_eq!(remaining[0], ime);
    assert!(frame(&ctx, &mut state, &settings, 2.7, vec![key(Key::M, Modifiers::COMMAND)], false).0.is_empty());
}

#[test]
fn altgr_does_not_trigger_ctrl_alt_bindings() {
    let ctx = Context::default();
    let mut state = State::default();
    let mut settings = Settings::default();
    settings.shortcuts.insert("save".into(), vec!["Ctrl+Alt+E".into()]);
    let modifiers = Modifiers { ctrl: true, alt: true, ..Modifiers::NONE };
    let (hits, remaining) = frame(
        &ctx,
        &mut state,
        &settings,
        0.0,
        vec![key(Key::AltRight, Modifiers::CTRL), key(Key::E, modifiers)],
        false,
    );
    assert!(hits.is_empty());
    assert!(remaining.iter().any(|event| matches!(event, Event::Key { key: Key::E, .. })));
    assert_eq!(
        frame(&ctx, &mut state, &settings, 0.2, vec![key(Key::E, modifiers)], false).0,
        [Target::Command(Command::Save)]
    );
}

#[test]
fn ctrl_plus_and_alt_bindings_round_trip_and_non_document_blocks_edits() {
    assert!(Sequence::parse("Ctrl++").is_some(), "Ctrl++ must parse");
    assert!(Sequence::parse("Ctrl+Shift++").is_some(), "Ctrl+Shift++ must parse");
    assert!(Sequence::parse("Alt+Z").is_some(), "Alt+Z must parse");
    assert!(Sequence::parse("Alt+ArrowUp").is_some(), "Alt+ArrowUp must parse");

    let ctx = Context::default();
    let mut state = State::default();
    let settings = Settings::default();
    let mut hits = Vec::new();
    let mut out = ctx.run_ui(
        RawInput {
            events: vec![key(Key::Z, Modifiers::COMMAND)],
            time: Some(0.1),
            focused: true,
            ..RawInput::default()
        },
        |_| {
            state.sync(&ctx, &settings);
            state.dispatch(&ctx, false, false, false, &mut hits);
        },
    );
    out.textures_delta.clear();
    assert!(hits.is_empty(), "Undo must not fire when document_active is false");
}

#[test]
fn shortcuts_before_first_frame_use_the_platform_command_key() {
    let ctx = Context::default();
    let expected = if cfg!(target_os = "macos") { "Cmd+N" } else { "Ctrl+N" };
    for context in [None, Some(&ctx)] {
        assert_eq!(command_label_opt(context, Command::NewTab).as_deref(), Some(expected));
    }
}
