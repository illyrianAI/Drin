//! Keyboard shortcuts declared by extensions, in a GUI-neutral form the UI maps to its own key type.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// `A`–`Z`, `0`–`9` or `F1`–`F20`.
    pub key: String,
}

impl Shortcut {
    /// Parses `Ctrl+Alt+B` style text. Letters and digits need Ctrl or Alt so an extension cannot capture typing.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut s = Shortcut { ctrl: false, alt: false, shift: false, key: String::new() };
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let Some((key, modifiers)) = parts.split_last() else { return Err("empty shortcut".into()) };
        for m in modifiers {
            let flag = match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" => &mut s.ctrl,
                "alt" | "option" => &mut s.alt,
                "shift" => &mut s.shift,
                other => return Err(format!("unknown modifier `{other}`")),
            };
            if std::mem::replace(flag, true) {
                return Err(format!("modifier `{m}` repeated"));
            }
        }
        let upper = key.to_ascii_uppercase();
        let function =
            upper.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=20).contains(&n));
        let plain = upper.len() == 1 && upper.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        if !function && !plain {
            return Err(format!("unsupported key `{key}` (use A-Z, 0-9 or F1-F20)"));
        }
        if !function && !s.ctrl && !s.alt {
            return Err("letter and digit shortcuts need Ctrl or Alt".into());
        }
        s.key = upper;
        Ok(s)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                f.write_str(name)?;
            }
        }
        f.write_str(&self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalises() {
        let s = Shortcut::parse("ctrl + alt+b").unwrap();
        assert_eq!(s, Shortcut { ctrl: true, alt: true, shift: false, key: "B".into() });
        assert_eq!(s.to_string(), "Ctrl+Alt+B");
        assert_eq!(Shortcut::parse("Shift+F7").unwrap().to_string(), "Shift+F7");
        assert_eq!(Shortcut::parse("F12").unwrap().key, "F12");
        assert_eq!(Shortcut::parse("Cmd+Option+Shift+9").unwrap().to_string(), "Ctrl+Alt+Shift+9");
    }

    #[test]
    fn refuses_typing_keys_unknown_keys_and_modifiers() {
        for bad in
            ["", "B", "Shift+B", "Ctrl+Ctrl+B", "Super+B", "Ctrl+Enter", "Ctrl+F21", "Ctrl+F0", "Ctrl+", "Ctrl+BB"]
        {
            assert!(Shortcut::parse(bad).is_err(), "{bad:?}");
        }
    }
}
