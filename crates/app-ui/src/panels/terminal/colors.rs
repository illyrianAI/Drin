//! Maps terminal ANSI / 256-color / RGB values onto Drin Pro's `theme::Palette`.

use crate::theme::Palette;
use egui::Color32;
use terminal::Color;

/// Resolves a terminal `Color` against the active Drin Pro `Palette`.
///
/// `is_bg` distinguishes foreground vs background so ANSI White (`7`) and Bright White (`15`) —
/// commonly emitted by PowerShell PSReadLine and CLI tools for normal text — stay legible on
/// Light themes instead of turning white-on-white.
pub(super) fn resolve(color: Color, p: Palette, is_bg: bool) -> Color32 {
    match color {
        Color::DefaultFg => p.fg,
        Color::DefaultBg => p.bg,
        Color::Ansi(idx) => ansi_16(idx, p, is_bg),
        Color::Indexed(idx) => indexed_256(idx, p, is_bg),
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn ansi_16(idx: u8, p: Palette, is_bg: bool) -> Color32 {
    let dark = p.is_dark();
    match idx {
        0 => {
            if dark {
                p.row
            } else {
                p.fg
            }
        }
        1 => p.danger(),
        2 => p.ok(),
        3 => p.warn(),
        4 => {
            if dark {
                Color32::from_rgb(0x60, 0xA5, 0xFA)
            } else {
                Color32::from_rgb(0x25, 0x63, 0xEB)
            }
        }
        5 => {
            if dark {
                Color32::from_rgb(0xC0, 0x84, 0xFC)
            } else {
                Color32::from_rgb(0x93, 0x33, 0xEA)
            }
        }
        6 => p.accent_text,
        7 => {
            if dark {
                p.dim
            } else if is_bg {
                p.row
            } else {
                p.dim
            }
        }
        8 => p.faint,
        9 => brighten(p.danger(), dark),
        10 => brighten(p.ok(), dark),
        11 => brighten(p.warn(), dark),
        12 => {
            if dark {
                Color32::from_rgb(0x93, 0xC5, 0xFD)
            } else {
                Color32::from_rgb(0x1D, 0x4E, 0xD8)
            }
        }
        13 => {
            if dark {
                Color32::from_rgb(0xD8, 0xB4, 0xFE)
            } else {
                Color32::from_rgb(0x7E, 0x22, 0xCE)
            }
        }
        14 => p.accent,
        15 => {
            if dark {
                p.fg
            } else if is_bg {
                p.surface
            } else {
                p.fg
            }
        }
        _ => p.fg,
    }
}

fn brighten(c: Color32, dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(c.r().saturating_add(28), c.g().saturating_add(28), c.b().saturating_add(28))
    } else {
        Color32::from_rgb(c.r().saturating_sub(20), c.g().saturating_sub(20), c.b().saturating_sub(20))
    }
}

fn indexed_256(idx: u8, p: Palette, is_bg: bool) -> Color32 {
    match idx {
        0..=15 => ansi_16(idx, p, is_bg),
        16..=231 => {
            let n = idx - 16;
            let r = cube_component(n / 36);
            let g = cube_component((n / 6) % 6);
            let b = cube_component(n % 6);
            Color32::from_rgb(r, g, b)
        }
        232..=255 => {
            let v = 8 + (idx - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

const fn cube_component(step: u8) -> u8 {
    if step == 0 {
        0
    } else {
        55 + step * 40
    }
}
