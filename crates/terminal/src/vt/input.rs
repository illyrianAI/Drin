//! Key, paste, and mouse-to-VT byte sequence encoder.

/// Modifier keys for terminal input encoding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyMods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl KeyMods {
    fn xterm_param(self) -> Option<u8> {
        let mut v = 1u8;
        if self.shift {
            v += 1;
        }
        if self.alt {
            v += 2;
        }
        if self.ctrl {
            v += 4;
        }
        (v > 1).then_some(v)
    }
}

/// Special non-character keys forwarded to the PTY.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermKey {
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    F(u8),
}

/// Encodes a special key press into VT/xterm escape bytes.
pub fn encode_key(key: TermKey, mods: KeyMods, app_cursor: bool) -> Vec<u8> {
    let mp = mods.xterm_param();
    match key {
        TermKey::Enter => {
            if mods.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        TermKey::Tab => {
            if mods.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        TermKey::Backspace => {
            if mods.alt {
                b"\x1b\x7f".to_vec()
            } else if mods.ctrl {
                b"\x08".to_vec()
            } else {
                b"\x7f".to_vec()
            }
        }
        TermKey::Escape => b"\x1b".to_vec(),
        TermKey::Up => encode_cursor(b'A', mp, app_cursor),
        TermKey::Down => encode_cursor(b'B', mp, app_cursor),
        TermKey::Right => encode_cursor(b'C', mp, app_cursor),
        TermKey::Left => encode_cursor(b'D', mp, app_cursor),
        TermKey::Home => encode_cursor(b'H', mp, app_cursor),
        TermKey::End => encode_cursor(b'F', mp, app_cursor),
        TermKey::Insert => encode_tilde(2, mp),
        TermKey::Delete => encode_tilde(3, mp),
        TermKey::PageUp => encode_tilde(5, mp),
        TermKey::PageDown => encode_tilde(6, mp),
        TermKey::F(n) => match n {
            1 => encode_ss3_or_csi(b'P', mp),
            2 => encode_ss3_or_csi(b'Q', mp),
            3 => encode_ss3_or_csi(b'R', mp),
            4 => encode_ss3_or_csi(b'S', mp),
            5 => encode_tilde(15, mp),
            6 => encode_tilde(17, mp),
            7 => encode_tilde(18, mp),
            8 => encode_tilde(19, mp),
            9 => encode_tilde(20, mp),
            10 => encode_tilde(21, mp),
            11 => encode_tilde(23, mp),
            12 => encode_tilde(24, mp),
            _ => Vec::new(),
        },
    }
}

/// Encodes Ctrl+ASCII letter/symbol (`Ctrl+A` -> `0x01`, `Ctrl+C` -> `0x03`, etc.).
pub fn encode_ctrl_char(ch: char) -> Option<u8> {
    let b = ch.to_ascii_uppercase() as u32;
    match b {
        0x40..=0x5F => Some((b - 0x40) as u8), // @, A..Z, [, \, ], ^, _
        0x20 => Some(0x00),                    // Ctrl+Space
        _ => None,
    }
}

/// Encodes pasted text, wrapping in bracketed paste markers when enabled by the TUI.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Strip embedded bracketed-paste end sequences to prevent paste injection.
    let clean = text.replace("\x1b[201~", "").replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let mut out = Vec::with_capacity(clean.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(clean.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        clean.into_bytes()
    }
}

/// Mouse button / scroll wheel action for TUI mouse reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

/// Encodes a mouse press/release/motion event in SGR 1006 or legacy X10 format.
pub fn encode_mouse(
    button: MouseButton,
    col: usize,
    row: usize,
    pressed: bool,
    motion: bool,
    mods: KeyMods,
    sgr: bool,
) -> Option<Vec<u8>> {
    let mut cb: u8 = match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::WheelUp => 64,
        MouseButton::WheelDown => 65,
    };
    if motion {
        cb |= 32;
    }
    if mods.shift {
        cb |= 4;
    }
    if mods.alt {
        cb |= 8;
    }
    if mods.ctrl {
        cb |= 16;
    }
    let cx = col.saturating_add(1);
    let cy = row.saturating_add(1);
    if sgr {
        let suffix = if pressed || matches!(button, MouseButton::WheelUp | MouseButton::WheelDown) { 'M' } else { 'm' };
        Some(format!("\x1b[<{cb};{cx};{cy}{suffix}").into_bytes())
    } else {
        if cx > 223 || cy > 223 {
            return None;
        }
        let code = if !pressed && !matches!(button, MouseButton::WheelUp | MouseButton::WheelDown) {
            3 | (cb & 0xFC)
        } else {
            cb
        };
        Some(vec![
            0x1b,
            b'[',
            b'M',
            code.saturating_add(32),
            (cx as u8).saturating_add(32),
            (cy as u8).saturating_add(32),
        ])
    }
}

fn encode_cursor(final_byte: u8, mp: Option<u8>, app_cursor: bool) -> Vec<u8> {
    if let Some(m) = mp {
        format!("\x1b[1;{m}{}", final_byte as char).into_bytes()
    } else if app_cursor {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

fn encode_ss3_or_csi(final_byte: u8, mp: Option<u8>) -> Vec<u8> {
    if let Some(m) = mp {
        format!("\x1b[1;{m}{}", final_byte as char).into_bytes()
    } else {
        vec![0x1b, b'O', final_byte]
    }
}

fn encode_tilde(code: u8, mp: Option<u8>) -> Vec<u8> {
    if let Some(m) = mp {
        format!("\x1b[{code};{m}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}
