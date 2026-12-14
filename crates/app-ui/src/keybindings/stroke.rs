use egui::{Key, Modifiers};
use std::fmt;

pub(super) fn modifier_key(key: Key) -> bool {
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stroke {
    key: Key,
    ctrl: bool,
    cmd: bool,
    alt: bool,
    shift: bool,
}

impl Stroke {
    pub fn new(key: Key, mods: Modifiers) -> Self {
        let mac = cfg!(target_os = "macos");
        Self {
            key,
            ctrl: mods.ctrl || (!mac && mods.command),
            cmd: mac && (mods.mac_cmd || mods.command),
            alt: mods.alt,
            shift: mods.shift,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (prefix, key) = if let Some(prefix) = text.strip_suffix("++") {
            (prefix, "+")
        } else {
            text.rsplit_once('+').unwrap_or(("", text))
        };
        let key = Key::from_name(key.trim())?;
        let mut mods = Modifiers::NONE;
        for token in prefix.split('+').filter(|_| !prefix.is_empty()) {
            let flag = match token.to_ascii_lowercase().as_str() {
                "ctrl" => &mut mods.ctrl,
                "cmd" if cfg!(target_os = "macos") => &mut mods.mac_cmd,
                "primary" => &mut mods.command,
                "alt" => &mut mods.alt,
                "shift" => &mut mods.shift,
                _ => return None,
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        let stroke = Self::new(key, mods);
        stroke.can_bind().then_some(stroke)
    }

    pub fn can_bind(self) -> bool {
        let modifiers = Modifiers {
            ctrl: self.ctrl,
            mac_cmd: self.cmd,
            command: if cfg!(target_os = "macos") { self.cmd } else { self.ctrl },
            alt: self.alt,
            shift: self.shift,
        };
        // Clipboard keys are handled by the native shell, and plain text belongs to the focused widget.
        !modifier_key(self.key)
            && self.key != Key::Escape
            && (self.ctrl || self.cmd || self.alt || (Key::F1..=Key::F35).contains(&self.key))
            && !app_shell::is_clipboard_shortcut(modifiers, self.key)
    }
}

impl fmt::Display for Stroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (used, name) in [(self.ctrl, "Ctrl+"), (self.cmd, "Cmd+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if used {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sequence(pub Stroke, pub Option<Stroke>);

impl Sequence {
    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        let first = Stroke::parse(words.next()?)?;
        let second = match words.next() {
            Some(word) => Some(Stroke::parse(word)?),
            None => None,
        };
        words.next().is_none().then_some(Self(first, second))
    }

    pub fn conflicts(self, other: Self) -> bool {
        self.0 == other.0 && (self.1.is_none() || other.1.is_none() || self.1 == other.1)
    }
}

impl fmt::Display for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        if let Some(second) = self.1 {
            write!(f, " {second}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_requires_a_safe_stroke_and_detects_prefix_conflicts() {
        let single = Sequence::parse("Primary+K").unwrap();
        let chord = Sequence::parse("Primary+K Primary+D").unwrap();
        assert!(single.conflicts(chord));
        assert!(!chord.conflicts(Sequence::parse("Primary+K Primary+B").unwrap()));
        assert_eq!(Sequence::parse(&chord.to_string()), Some(chord));
        assert!(Sequence::parse("A").is_none());
        assert!(Sequence::parse("Ctrl+Escape").is_none());
        assert!(Sequence::parse("Ctrl+K A").is_none());
        assert!(Sequence::parse("Ctrl+").is_none());
        assert!(Sequence::parse("Ctrl++").is_some());
        assert!(Sequence::parse("Shift+F12").is_some());
        for clipboard in ["Primary+C", "Primary+X", "Primary+V", "Primary+K Primary+C"] {
            assert!(Sequence::parse(clipboard).is_none(), "{clipboard}");
        }
    }
}
