//! Extension commands in the UI's terms: menu, egui shortcut (unless it collides with a built-in) and label.

#[cfg(feature = "plugins")]
use crate::commands;
use crate::commands::Menu;
use egui::{Key, KeyboardShortcut, Modifiers};

#[derive(Debug, Clone, PartialEq)]
pub struct ExtCommand {
    pub handle: u32,
    pub id: String,
    /// What the palette and menus show: the title, then the extension in brackets.
    pub label: String,
    pub extension: String,
    pub menu: Option<Menu>,
    pub shortcut: Option<KeyboardShortcut>,
    /// The declared shortcut was dropped because Drin already uses it.
    pub conflict: Option<String>,
    #[cfg(feature = "plugins")]
    pub toolbar: Option<extensions::manifest::ToolbarSpec>,
}

/// Maps a GUI-neutral shortcut to egui; `None` for keys egui does not know.
pub fn to_egui(ctrl: bool, alt: bool, shift: bool, key: &str) -> Option<KeyboardShortcut> {
    let key = Key::from_name(key)?;
    let modifiers = Modifiers { alt, shift, command: ctrl, ..Modifiers::NONE };
    Some(KeyboardShortcut::new(modifiers, key))
}

fn same(a: &KeyboardShortcut, b: &KeyboardShortcut) -> bool {
    let m = |s: &KeyboardShortcut| (s.modifiers.alt, s.modifiers.shift, s.modifiers.command || s.modifiers.ctrl);
    a.logical_key == b.logical_key && m(a) == m(b)
}

/// An extra shortcut for a built-in command, from an extension keymap.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyBinding {
    pub extension_name: String,
    pub command: Option<crate::commands::Command>,
    pub shortcut: Option<KeyboardShortcut>,
    /// Why the binding is ignored.
    pub problem: Option<String>,
}

/// Resolves keymap entries: unknown commands and keys already in use (built-in shortcuts, extension commands,
/// earlier bindings) are ignored with a reason.
#[cfg(feature = "plugins")]
pub fn keymap(entries: &[extensions::KeyEntry], commands: &[ExtCommand]) -> Vec<KeyBinding> {
    let mut taken: Vec<KeyboardShortcut> =
        commands::ALL.iter().filter_map(|c| c.shortcut).chain(commands.iter().filter_map(|c| c.shortcut)).collect();
    entries
        .iter()
        .map(|e| {
            let command = commands::by_id(&e.command);
            let wanted = to_egui(e.shortcut.ctrl, e.shortcut.alt, e.shortcut.shift, &e.shortcut.key);
            let problem = match (command, wanted) {
                (None, _) => Some(format!("{}: no built-in command `{}`", e.shortcut, e.command)),
                (_, None) => Some(format!("{}: unsupported key", e.shortcut)),
                (_, Some(w)) if taken.iter().any(|t| same(t, &w)) => Some(format!("{} is already used", e.shortcut)),
                _ => None,
            };
            let shortcut = wanted.filter(|_| problem.is_none());
            if let Some(s) = shortcut {
                taken.push(s);
            }
            KeyBinding { extension_name: e.extension_name.clone(), command, shortcut, problem }
        })
        .collect()
}

#[cfg(feature = "plugins")]
pub fn build(entries: &[extensions::CommandEntry]) -> Vec<ExtCommand> {
    use extensions::manifest::MenuKind;
    let builtin: Vec<KeyboardShortcut> = commands::ALL.iter().filter_map(|c| c.shortcut).collect();
    let mut taken: Vec<KeyboardShortcut> = Vec::new();
    entries
        .iter()
        .map(|e| {
            let wanted = e.shortcut.as_ref().and_then(|s| to_egui(s.ctrl, s.alt, s.shift, &s.key));
            let clash = wanted.filter(|w| builtin.iter().chain(taken.iter()).any(|b| same(b, w)));
            let shortcut = wanted.filter(|_| clash.is_none());
            if let Some(s) = shortcut {
                taken.push(s);
            }
            ExtCommand {
                handle: e.handle,
                id: format!("{}/{}", e.extension, e.id),
                label: format!("{} [{}]", e.title, e.extension_name),
                extension: e.extension.clone(),
                menu: match e.menu {
                    MenuKind::None => None,
                    MenuKind::Edit => Some(Menu::Edit),
                    MenuKind::Format => Some(Menu::Edit),
                    MenuKind::View => Some(Menu::View),
                },
                conflict: clash
                    .and(e.shortcut.as_ref())
                    .map(|s| format!("{s} is already used; the shortcut is ignored")),
                shortcut,
                toolbar: e.toolbar.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
#[cfg(feature = "plugins")]
mod tests {
    use super::*;
    use crate::commands::Command;
    use extensions::{
        manifest::{InputKind, MenuKind},
        CommandEntry, Shortcut,
    };

    fn entry(handle: u32, key: Option<&str>) -> CommandEntry {
        CommandEntry {
            handle,
            extension: "a.b".into(),
            extension_name: "AB".into(),
            id: format!("c{handle}"),
            title: format!("Cmd {handle}"),
            menu: MenuKind::Format,
            shortcut: key.map(|k| Shortcut::parse(k).unwrap()),
            input: InputKind::Selection,
            toolbar: None,
        }
    }

    #[test]
    fn built_in_shortcuts_win_and_duplicates_are_dropped() {
        let _serial = perfkit::serial();
        // Ctrl+S is Save; Ctrl+Alt+U is free; the second Ctrl+Alt+U loses to the first.
        let table = build(&[
            entry(1, Some("Ctrl+S")),
            entry(2, Some("Ctrl+Alt+U")),
            entry(3, Some("Ctrl+Alt+U")),
            entry(4, None),
        ]);
        assert!(table[0].shortcut.is_none() && table[0].conflict.as_deref().unwrap().contains("Ctrl+S"));
        assert_eq!(table[1].shortcut, to_egui(true, true, false, "U"));
        assert!(table[1].conflict.is_none());
        assert!(table[2].shortcut.is_none() && table[2].conflict.is_some());
        assert!(table[3].shortcut.is_none() && table[3].conflict.is_none());
        assert_eq!((table[1].menu, table[1].label.as_str()), (Some(Menu::Edit), "Cmd 2 [AB]"));
    }

    #[test]
    fn keymaps_bind_free_keys_to_built_in_commands_only() {
        let _serial = perfkit::serial();
        let key = |command: &str, k: &str| extensions::KeyEntry {
            extension_name: "Keys".into(),
            command: command.into(),
            shortcut: Shortcut::parse(k).unwrap(),
        };
        let commands = build(&[entry(1, Some("Ctrl+Alt+U"))]);
        let map = keymap(
            &[
                key("format-doc", "Ctrl+Alt+L"),
                key("format-doc", "Ctrl+S"),
                key("nope", "Ctrl+Alt+N"),
                key("undo", "Ctrl+Alt+U"),
                key("redo", "Ctrl+Alt+L"),
            ],
            &commands,
        );
        assert_eq!((map[0].command, map[0].shortcut), (Some(Command::FormatDoc), to_egui(true, true, false, "L")));
        assert!(map[1].problem.as_deref().unwrap().contains("already used"), "built-in Save keeps Ctrl+S");
        assert!(map[2].problem.as_deref().unwrap().contains("no built-in command"));
        assert!(map[3].problem.is_some(), "an extension command's shortcut is taken");
        assert!(map[4].problem.is_some(), "the first binding of a key wins");
    }

    #[test]
    fn neutral_shortcuts_map_to_egui_keys() {
        assert_eq!(to_egui(false, false, true, "F7").unwrap().logical_key, Key::F7);
        assert_eq!(to_egui(true, false, false, "9").unwrap().logical_key, Key::Num9);
        assert!(to_egui(true, false, false, "NotAKey").is_none());
    }
}
