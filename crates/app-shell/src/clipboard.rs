//! Plain-text OS clipboard integration without image decoders.
//!
//! Using `arboard` with `default-features = false` avoids pulling `image`, `png`, `tiff`, `zune-jpeg`, and
//! ~20 transitive image/codec crates into Drin when only plain UTF-8 text is ever copied or pasted.

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
use arboard::{GetExtLinux, LinuxClipboardKind, SetExtLinux};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
enum Backend {
    Unopened,
    Unavailable,
    Ready(arboard::Clipboard),
}

/// Process/window clipboard wrapper that handles OS clipboard text (and Linux primary selection)
/// and degrades to an in-memory buffer in headless environments without a display server.
pub struct TextClipboard {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    backend: Backend,
    fallback: String,
    primary_fallback: String,
    /// Payload from the most recent failed OS write. It is deliberately transient and is
    /// preferred for the next paste so a cut cannot lose text when the backend is unavailable.
    failed_write: Option<String>,
    #[cfg(test)]
    fail_next_write: bool,
    #[cfg(test)]
    headless: bool,
}

impl TextClipboard {
    pub fn new() -> Self {
        Self {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            backend: Backend::Unopened,
            fallback: String::new(),
            primary_fallback: String::new(),
            failed_write: None,
            #[cfg(test)]
            fail_next_write: false,
            #[cfg(test)]
            headless: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn headless() -> Self {
        Self {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            backend: Backend::Unavailable,
            fallback: String::new(),
            primary_fallback: String::new(),
            failed_write: None,
            fail_next_write: false,
            headless: true,
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn backend(&mut self) -> Option<&mut arboard::Clipboard> {
        if matches!(self.backend, Backend::Unopened) {
            self.backend = arboard::Clipboard::new().map_or(Backend::Unavailable, Backend::Ready);
        }
        match &mut self.backend {
            Backend::Ready(clipboard) => Some(clipboard),
            _ => None,
        }
    }

    pub fn get_text(&mut self) -> Option<String> {
        if let Some(text) = &self.failed_write {
            return Some(text.clone());
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(cb) = self.backend() {
            return cb.get_text().ok();
        }
        (!self.fallback.is_empty()).then(|| self.fallback.clone())
    }

    /// Writes text to the OS clipboard, retaining a failed payload for an internal paste retry.
    /// Returns whether the external clipboard accepted the text.
    pub fn set_text(&mut self, text: String) -> bool {
        #[cfg(test)]
        if self.fail_next_write {
            self.fail_next_write = false;
            self.failed_write = Some(text);
            return false;
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(cb) = self.backend() {
            if cb.set_text(text.as_str()).is_err() {
                self.failed_write = Some(text);
                return false;
            }
            self.failed_write = None;
            return true;
        }
        #[cfg(test)]
        if self.headless {
            self.failed_write = None;
            self.fallback = text;
            return true;
        }
        self.failed_write = Some(text);
        false
    }

    #[cfg(test)]
    pub(crate) fn fail_next_write(&mut self) {
        self.fail_next_write = true;
    }

    pub fn get_primary_text(&mut self) -> Option<String> {
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
        if let Some(cb) = self.backend() {
            return cb.get().clipboard(LinuxClipboardKind::Primary).text().ok();
        }
        #[cfg(test)]
        if !self.primary_fallback.is_empty() {
            return Some(self.primary_fallback.clone());
        }
        None
    }

    pub fn set_primary_text(&mut self, text: String) {
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
        if let Some(cb) = self.backend() {
            let _ = cb.set().clipboard(LinuxClipboardKind::Primary).text(text);
            return;
        }
        self.primary_fallback = text;
    }
}

impl Default for TextClipboard {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_newlines(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n")
    } else {
        text
    }
}

fn is_cut(modifiers: egui::Modifiers, key: egui::Key) -> bool {
    key == egui::Key::Cut
        || (modifiers.command_only() && key == egui::Key::X)
        || (cfg!(not(target_os = "macos"))
            && modifiers.shift
            && !modifiers.ctrl
            && !modifiers.alt
            && key == egui::Key::Delete)
}

fn is_copy(modifiers: egui::Modifiers, key: egui::Key) -> bool {
    key == egui::Key::Copy
        || (modifiers.command_only() && key == egui::Key::C)
        || (cfg!(not(target_os = "macos"))
            && modifiers.ctrl
            && !modifiers.shift
            && !modifiers.alt
            && key == egui::Key::Insert)
}

fn is_paste(modifiers: egui::Modifiers, key: egui::Key) -> bool {
    key == egui::Key::Paste
        || (modifiers.command_only() && key == egui::Key::V)
        || (cfg!(not(target_os = "macos"))
            && modifiers.shift
            && !modifiers.ctrl
            && !modifiers.alt
            && key == egui::Key::Insert)
}

/// Native clipboard keys are consumed by the shell before widgets or app shortcuts see them.
pub fn is_clipboard_shortcut(modifiers: egui::Modifiers, key: egui::Key) -> bool {
    is_cut(modifiers, key) || is_copy(modifiers, key) || is_paste(modifiers, key)
}

/// Converts platform clipboard shortcuts and middle-click primary pastes in `events` using `cb`.
pub fn rewrite_input_events(events: &mut Vec<egui::Event>, cb: &mut TextClipboard) {
    let mut out = Vec::with_capacity(events.len());
    for event in std::mem::take(events) {
        match event {
            egui::Event::Key { key, modifiers, pressed: true, .. } if is_cut(modifiers, key) => {
                out.push(egui::Event::Cut);
            }
            egui::Event::Key { key, modifiers, pressed: true, .. } if is_copy(modifiers, key) => {
                out.push(egui::Event::Copy);
            }
            egui::Event::Key { key, modifiers, pressed: true, .. } if is_paste(modifiers, key) => {
                if let Some(raw) = cb.get_text() {
                    let clean = normalize_newlines(raw);
                    if !clean.is_empty() {
                        out.push(egui::Event::Paste(clean));
                    }
                }
            }
            egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed: true, .. } => {
                out.push(event);
                if let Some(raw) = cb.get_primary_text() {
                    let clean = normalize_newlines(raw);
                    if !clean.is_empty() {
                        out.push(egui::Event::MiddleClickPaste { pos, text: clean });
                    }
                }
            }
            other => out.push(other),
        }
    }
    *events = out;
}

/// Handles `CopyText` and `TextSelectionSettled` output commands using `cb`, removing them from `commands`.
pub fn handle_output_commands(commands: &mut Vec<egui::OutputCommand>, cb: &mut TextClipboard) -> bool {
    let mut remaining = Vec::with_capacity(commands.len());
    let mut failed = false;
    for cmd in std::mem::take(commands) {
        match cmd {
            egui::OutputCommand::CopyText(text) => failed |= !cb.set_text(text),
            egui::OutputCommand::TextSelectionSettled(text) => cb.set_primary_text(text),
            other => remaining.push(other),
        }
    }
    *commands = remaining;
    failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, OutputCommand, PointerButton, Pos2};

    fn key(k: Key, modifiers: Modifiers) -> Event {
        Event::Key { key: k, physical_key: Some(k), pressed: true, repeat: false, modifiers }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn constructing_a_clipboard_and_rewriting_copy_keys_do_not_open_it() {
        let mut clipboard = TextClipboard::new();
        let mut events = vec![key(Key::C, Modifiers::COMMAND)];
        rewrite_input_events(&mut events, &mut clipboard);
        assert_eq!(events, vec![Event::Copy]);
        assert!(matches!(clipboard.backend, Backend::Unopened));
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    #[ignore = "Requires an isolated desktop clipboard"]
    fn native_clipboard_first_use_round_trip() {
        if std::env::var_os("DRIN_TEST_OS_CLIPBOARD").is_none() {
            return;
        }
        let mut writer = TextClipboard::new();
        let payload = "Drin clipboard Ω 雪";
        assert!(writer.set_text(payload.to_owned()));
        let mut reader = TextClipboard::new();
        assert_eq!(reader.get_text().as_deref(), Some(payload));
    }

    #[test]
    fn shortcuts_rewrite_to_cut_copy_paste_with_crlf_normalized() {
        let mut cb = TextClipboard::headless();
        let mut cmds = vec![
            OutputCommand::CopyText("hello\r\nworld".to_owned()),
            OutputCommand::OpenUrl(egui::OpenUrl::same_tab("https://example.invalid")),
        ];
        assert!(!handle_output_commands(&mut cmds, &mut cb));
        assert_eq!(cmds.len(), 1, "CopyText consumed, unrelated commands kept");

        let mut events =
            vec![key(Key::C, Modifiers::COMMAND), key(Key::X, Modifiers::COMMAND), key(Key::V, Modifiers::COMMAND)];
        rewrite_input_events(&mut events, &mut cb);
        assert_eq!(events, vec![Event::Copy, Event::Cut, Event::Paste("hello\nworld".to_owned())]);
    }

    #[test]
    fn middle_click_emits_primary_selection_paste() {
        let mut cb = TextClipboard::headless();
        assert!(!handle_output_commands(
            &mut vec![OutputCommand::TextSelectionSettled("primary\r\ntext".to_owned())],
            &mut cb
        ));
        let pos = Pos2::new(10.0, 20.0);
        let mut events = vec![Event::PointerButton {
            pos,
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        }];
        rewrite_input_events(&mut events, &mut cb);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1], Event::MiddleClickPaste { pos, text: "primary\ntext".to_owned() });
    }

    #[test]
    fn failed_write_is_the_next_paste_and_unicode_is_exact() {
        let mut cb = TextClipboard::headless();
        cb.fail_next_write();
        let payload = "ქალაქი 👋\r\n世界".to_owned();
        assert!(handle_output_commands(&mut vec![OutputCommand::CopyText(payload.clone())], &mut cb));
        let mut events = vec![key(Key::V, Modifiers::COMMAND)];
        rewrite_input_events(&mut events, &mut cb);
        assert_eq!(events, vec![Event::Paste("ქალაქი 👋\n世界".to_owned())]);
    }

    #[test]
    fn successful_copy_clears_failed_payload_and_empty_text_does_not_paste() {
        let mut cb = TextClipboard::headless();
        cb.fail_next_write();
        assert!(handle_output_commands(&mut vec![OutputCommand::CopyText("stale".into())], &mut cb));
        assert!(!handle_output_commands(&mut vec![OutputCommand::CopyText("fresh".into())], &mut cb));
        let mut events = vec![key(Key::V, Modifiers::COMMAND)];
        rewrite_input_events(&mut events, &mut cb);
        assert_eq!(events, vec![Event::Paste("fresh".into())]);
        assert!(!handle_output_commands(&mut vec![OutputCommand::CopyText(String::new())], &mut cb));
        let mut events = vec![key(Key::V, Modifiers::COMMAND)];
        rewrite_input_events(&mut events, &mut cb);
        assert!(events.is_empty());
    }

    #[test]
    fn missing_native_backend_reports_failure_and_retains_the_payload() {
        let mut cb = TextClipboard::headless();
        cb.headless = false;
        assert!(!cb.set_text("recover me".into()));
        assert_eq!(cb.get_text().as_deref(), Some("recover me"));
    }

    #[test]
    fn failed_empty_write_suppresses_stale_clipboard_text() {
        let mut cb = TextClipboard::headless();
        assert!(!handle_output_commands(&mut vec![OutputCommand::CopyText("old".into())], &mut cb));
        cb.fail_next_write();
        assert!(handle_output_commands(&mut vec![OutputCommand::CopyText(String::new())], &mut cb));
        let mut events = vec![key(Key::V, Modifiers::COMMAND)];
        rewrite_input_events(&mut events, &mut cb);
        assert!(events.is_empty());
    }

    #[test]
    fn consecutive_failed_writes_retain_latest_payload_and_recover_on_success() {
        let mut cb = TextClipboard::headless();
        cb.fail_next_write();
        assert!(!cb.set_text("first".into()));
        assert_eq!(cb.get_text().as_deref(), Some("first"));

        cb.fail_next_write();
        assert!(!cb.set_text("second".into()));
        assert_eq!(cb.get_text().as_deref(), Some("second"));

        assert!(cb.set_text("recovered".into()));
        assert_eq!(cb.get_text().as_deref(), Some("recovered"));
        assert!(cb.failed_write.is_none());
    }

    #[test]
    fn normalize_newlines_handles_mixed_crlf_lf_lone_cr_and_empty() {
        assert_eq!(normalize_newlines(String::new()), "");
        assert_eq!(normalize_newlines("a\nb\nc".into()), "a\nb\nc");
        assert_eq!(normalize_newlines("a\r\nb\r\n".into()), "a\nb\n");
        assert_eq!(normalize_newlines("\r\n\r\n".into()), "\n\n");
        assert_eq!(normalize_newlines("a\rb\r\nc".into()), "a\rb\nc");
    }

    #[test]
    fn shortcut_detection_and_key_release_handling() {
        assert!(is_clipboard_shortcut(Modifiers::COMMAND, Key::C));
        assert!(is_clipboard_shortcut(Modifiers::COMMAND, Key::X));
        assert!(is_clipboard_shortcut(Modifiers::COMMAND, Key::V));
        assert!(is_clipboard_shortcut(Modifiers::NONE, Key::Copy));
        assert!(is_clipboard_shortcut(Modifiers::NONE, Key::Cut));
        assert!(is_clipboard_shortcut(Modifiers::NONE, Key::Paste));
        assert!(!is_clipboard_shortcut(Modifiers::COMMAND | Modifiers::SHIFT, Key::C));
        assert!(!is_clipboard_shortcut(Modifiers::ALT, Key::V));

        #[cfg(not(target_os = "macos"))]
        {
            assert!(is_clipboard_shortcut(Modifiers::SHIFT, Key::Delete));
            assert!(is_clipboard_shortcut(Modifiers::CTRL, Key::Insert));
            assert!(is_clipboard_shortcut(Modifiers::SHIFT, Key::Insert));
        }

        // Released clipboard keys and middle-button releases must pass through unchanged.
        let mut cb = TextClipboard::headless();
        cb.set_text("secret".into());
        cb.set_primary_text("primary".into());
        let release_v = Event::Key {
            key: Key::V,
            physical_key: Some(Key::V),
            pressed: false,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        let release_mid = Event::PointerButton {
            pos: Pos2::new(1.0, 2.0),
            button: PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        };
        let mut events = vec![release_v.clone(), release_mid.clone()];
        rewrite_input_events(&mut events, &mut cb);
        assert_eq!(events, vec![release_v, release_mid]);

        // Empty primary selection does not synthesize MiddleClickPaste.
        cb.set_primary_text(String::new());
        let press_mid = Event::PointerButton {
            pos: Pos2::new(3.0, 4.0),
            button: PointerButton::Middle,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        let mut events = vec![press_mid.clone()];
        rewrite_input_events(&mut events, &mut cb);
        assert_eq!(events, vec![press_mid]);
    }
}
