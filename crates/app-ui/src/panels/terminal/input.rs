//! Keyboard and clipboard input translation for a focused terminal pane.

use super::TerminalPane;
use egui::{Event, Key, Modifiers};
use terminal::{encode_ctrl_char, encode_key, encode_paste, KeyMods, TermKey};

/// High-level action requested by terminal keyboard shortcuts (handled by the panel/window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InputOutcome {
    None,
    OpenFind,
    CopySelection,
    RequestPaste,
    SentBytes,
}

/// Processes `egui` input events for a focused terminal pane, returning any UI-level outcome.
pub(super) fn handle_keyboard(
    ctx: &egui::Context,
    pane: &mut TerminalPane,
    app_cursor: bool,
    bracketed_paste: bool,
) -> InputOutcome {
    let events: Vec<Event> = ctx.input(|i| i.events.clone());
    let (mut bytes, mut outcome) = translate_events(&events, pane.selection.is_some(), app_cursor, bracketed_paste);
    if outcome == InputOutcome::CopySelection && !pane.copy_selection(ctx) {
        // Output may have evicted the selection since it was painted. Reapply
        // the original shortcut (including Ctrl+Shift+C and Copy deduplication).
        pane.selection = None;
        pane.selecting = false;
        (bytes, outcome) = translate_events(&events, false, app_cursor, bracketed_paste);
    }
    if !bytes.is_empty() {
        pane.scroll_offset = 0;
        let _ = pane.session.write(&bytes);
    }
    outcome
}

/// Pure translation of a frame's `egui::Event` slice into PTY bytes and a UI-level outcome.
///
/// Deduplicates `Event::Copy` and `Event::Key(Ctrl+C)` emitted together in the same frame so
/// `SIGINT` (`0x03`) is never sent twice.
fn translate_events(
    events: &[Event],
    has_selection: bool,
    app_cursor: bool,
    bracketed_paste: bool,
) -> (Vec<u8>, InputOutcome) {
    let mut out_bytes = Vec::new();
    let mut outcome = InputOutcome::None;
    let mut handled_ctrl_c = false;

    for event in events {
        match event {
            Event::Text(text) => {
                if !text.is_empty() {
                    out_bytes.extend_from_slice(text.as_bytes());
                    outcome = InputOutcome::SentBytes;
                }
            }
            Event::Paste(text) => {
                if !text.is_empty() {
                    let bytes = encode_paste(text, bracketed_paste);
                    out_bytes.extend_from_slice(&bytes);
                    outcome = InputOutcome::SentBytes;
                }
            }
            Event::Copy => {
                if handled_ctrl_c {
                    continue;
                }
                handled_ctrl_c = true;
                if has_selection {
                    outcome = InputOutcome::CopySelection;
                } else {
                    out_bytes.push(0x03);
                    outcome = InputOutcome::SentBytes;
                }
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                let key = *key;
                let modifiers = *modifiers;
                // Leave Drin app-level chords untouched so the window command dispatcher handles them.
                if is_drin_reserved_chord(key, modifiers) {
                    continue;
                }
                // Ctrl+F opens Find in Terminal.
                if modifiers.command && !modifiers.shift && !modifiers.alt && key == Key::F {
                    outcome = InputOutcome::OpenFind;
                    continue;
                }
                // Ctrl+Shift+C always copies selection.
                if modifiers.command && modifiers.shift && !modifiers.alt && key == Key::C {
                    handled_ctrl_c = true;
                    if has_selection {
                        outcome = InputOutcome::CopySelection;
                    }
                    continue;
                }
                // Ctrl+Shift+V or Ctrl+V pastes.
                if modifiers.command && !modifiers.alt && key == Key::V {
                    outcome = InputOutcome::RequestPaste;
                    continue;
                }
                // Smart Ctrl+C: copy if selected, else send SIGINT (0x03).
                if modifiers.ctrl && !modifiers.shift && !modifiers.alt && key == Key::C {
                    if handled_ctrl_c {
                        continue;
                    }
                    handled_ctrl_c = true;
                    if has_selection {
                        outcome = InputOutcome::CopySelection;
                    } else {
                        out_bytes.push(0x03);
                        outcome = InputOutcome::SentBytes;
                    }
                    continue;
                }

                let mods = KeyMods { shift: modifiers.shift, alt: modifiers.alt, ctrl: modifiers.ctrl };
                if let Some(tk) = map_special_key(key) {
                    let bytes = encode_key(tk, mods, app_cursor);
                    if !bytes.is_empty() {
                        out_bytes.extend_from_slice(&bytes);
                        outcome = InputOutcome::SentBytes;
                    }
                    continue;
                }

                // Ctrl+A..Z and Ctrl+[ \ ] ^ _
                if modifiers.ctrl && !modifiers.alt {
                    if let Some(ch) = key_to_ascii(key) {
                        if let Some(ctrl_byte) = encode_ctrl_char(ch) {
                            out_bytes.push(ctrl_byte);
                            outcome = InputOutcome::SentBytes;
                        }
                    }
                } else if modifiers.alt && !modifiers.ctrl {
                    if let Some(ch) = key_to_ascii(key) {
                        let out = if modifiers.shift { ch.to_ascii_uppercase() } else { ch.to_ascii_lowercase() };
                        out_bytes.push(0x1b);
                        out_bytes.push(out as u8);
                        outcome = InputOutcome::SentBytes;
                    }
                }
            }
            _ => {}
        }
    }
    (out_bytes, outcome)
}

fn is_drin_reserved_chord(key: Key, m: Modifiers) -> bool {
    if m.command && !m.alt && key == Key::Backtick {
        return true; // ToggleTerminal / NewTerminal
    }
    if m.command && m.shift && !m.alt && matches!(key, Key::P | Key::Num5) {
        return true; // Command Palette / SplitTerminal
    }
    if m.command && m.alt && key == Key::J {
        return true; // ToggleBottomPanel
    }
    if m.command && !m.shift && !m.alt && matches!(key, Key::Equals | Key::Minus | Key::Num0) {
        return true; // ZoomIn / ZoomOut / ZoomReset
    }
    false
}

fn map_special_key(key: Key) -> Option<TermKey> {
    Some(match key {
        Key::Enter => TermKey::Enter,
        Key::Tab => TermKey::Tab,
        Key::Backspace => TermKey::Backspace,
        Key::Escape => TermKey::Escape,
        Key::ArrowUp => TermKey::Up,
        Key::ArrowDown => TermKey::Down,
        Key::ArrowLeft => TermKey::Left,
        Key::ArrowRight => TermKey::Right,
        Key::Home => TermKey::Home,
        Key::End => TermKey::End,
        Key::Insert => TermKey::Insert,
        Key::Delete => TermKey::Delete,
        Key::PageUp => TermKey::PageUp,
        Key::PageDown => TermKey::PageDown,
        Key::F1 => TermKey::F(1),
        Key::F2 => TermKey::F(2),
        Key::F3 => TermKey::F(3),
        Key::F4 => TermKey::F(4),
        Key::F5 => TermKey::F(5),
        Key::F6 => TermKey::F(6),
        Key::F7 => TermKey::F(7),
        Key::F8 => TermKey::F(8),
        Key::F9 => TermKey::F(9),
        Key::F10 => TermKey::F(10),
        Key::F11 => TermKey::F(11),
        Key::F12 => TermKey::F(12),
        _ => return None,
    })
}

fn key_to_ascii(key: Key) -> Option<char> {
    Some(match key {
        Key::A => 'a',
        Key::B => 'b',
        Key::C => 'c',
        Key::D => 'd',
        Key::E => 'e',
        Key::F => 'f',
        Key::G => 'g',
        Key::H => 'h',
        Key::I => 'i',
        Key::J => 'j',
        Key::K => 'k',
        Key::L => 'l',
        Key::M => 'm',
        Key::N => 'n',
        Key::O => 'o',
        Key::P => 'p',
        Key::Q => 'q',
        Key::R => 'r',
        Key::S => 's',
        Key::T => 't',
        Key::U => 'u',
        Key::V => 'v',
        Key::W => 'w',
        Key::X => 'x',
        Key::Y => 'y',
        Key::Z => 'z',
        Key::OpenBracket => '[',
        Key::Backslash => '\\',
        Key::CloseBracket => ']',
        Key::Space => ' ',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl_c_key() -> Event {
        Event::Key {
            key: Key::C,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers { ctrl: true, command: true, ..Modifiers::NONE },
        }
    }

    #[test]
    fn ctrl_c_deduplicates_copy_and_key_events_in_same_frame() {
        let (bytes1, out1) = translate_events(&[Event::Copy, ctrl_c_key()], false, false, false);
        assert_eq!(bytes1, vec![0x03], "SIGINT must be sent exactly once when Copy precedes Key(Ctrl+C)");
        assert_eq!(out1, InputOutcome::SentBytes);

        let (bytes2, out2) = translate_events(&[ctrl_c_key(), Event::Copy], false, false, false);
        assert_eq!(bytes2, vec![0x03], "SIGINT must be sent exactly once when Key(Ctrl+C) precedes Copy");
        assert_eq!(out2, InputOutcome::SentBytes);

        let (bytes3, out3) = translate_events(&[Event::Copy, ctrl_c_key()], true, false, false);
        assert!(bytes3.is_empty(), "selection copy must not send SIGINT");
        assert_eq!(out3, InputOutcome::CopySelection);
    }
}
