//! Terminal cell representation, SGR colors, and style bitflags.

/// Terminal color value (theme-independent until painted by the UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    DefaultFg,
    DefaultBg,
    /// Standard 16 ANSI colors (0..=7 normal, 8..=15 bright).
    Ansi(u8),
    /// 256-color palette index (0..=255).
    Indexed(u8),
    /// 24-bit truecolor RGB.
    Rgb(u8, u8, u8),
}

/// Bitflags for SGR cell attributes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttrFlags(pub u16);

impl AttrFlags {
    pub const EMPTY: Self = Self(0);
    pub const BOLD: Self = Self(1 << 0);
    pub const DIM: Self = Self(1 << 1);
    pub const ITALIC: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const INVERSE: Self = Self(1 << 4);
    pub const STRIKETHROUGH: Self = Self(1 << 5);
    pub const HIDDEN: Self = Self(1 << 6);
    pub const WIDE: Self = Self(1 << 7);
    pub const WIDE_CONT: Self = Self(1 << 8);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

/// A single character cell in the terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: AttrFlags,
}

impl Default for Cell {
    fn default() -> Self {
        Self::BLANK
    }
}

impl Cell {
    pub const BLANK: Self = Self { ch: ' ', fg: Color::DefaultFg, bg: Color::DefaultBg, flags: AttrFlags::EMPTY };

    pub const fn blank_with(fg: Color, bg: Color) -> Self {
        Self { ch: ' ', fg, bg, flags: AttrFlags::EMPTY }
    }
}

/// One row of terminal cells plus soft-wrap metadata and mutation generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
    pub dirty_gen: u64,
}

impl Row {
    pub fn blank(cols: usize) -> Self {
        Self { cells: vec![Cell::BLANK; cols], wrapped: false, dirty_gen: 0 }
    }

    pub fn clear_with(&mut self, cell: Cell) {
        self.cells.fill(cell);
        self.wrapped = false;
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }

    pub fn resize(&mut self, cols: usize) {
        self.cells.resize(cols, Cell::BLANK);
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }

    /// Plain text of the row with trailing blank spaces trimmed.
    pub fn text(&self) -> String {
        let mut s = String::with_capacity(self.cells.len());
        self.write_text(&mut s);
        s
    }

    /// Reuse Find's line buffer and report whether byte offsets equal cell columns.
    pub(super) fn write_text(&self, s: &mut String) -> bool {
        s.clear();
        let mut simple = true;
        for c in &self.cells {
            if c.flags.contains(AttrFlags::WIDE_CONT) {
                simple = false;
            } else {
                simple &= c.ch.is_ascii();
                s.push(c.ch);
            }
        }
        s.truncate(s.trim_end_matches(' ').len());
        simple
    }
}

/// Returns the terminal cell display width (`0`, `1`, or `2`) for `ch` without external crates.
///
/// Covers C0/C1 controls, combining marks, zero-width format characters (`0`), East Asian Wide /
/// Fullwidth characters, and wide Emoji presentation blocks (`2`).
pub fn char_display_width(ch: char) -> usize {
    let cp = ch as u32;
    if cp < 0x7F {
        return usize::from(cp >= 0x20);
    }
    if is_zero_width(cp) {
        return 0;
    }
    if is_wide(cp) {
        return 2;
    }
    1
}

fn is_zero_width(cp: u32) -> bool {
    matches!(
        cp,
        0x007F..=0x009F
            | 0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x0900..=0x0902
            | 0x093A
            | 0x093C
            | 0x0941..=0x0948
            | 0x094D
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    )
}

fn is_wide(cp: u32) -> bool {
    matches!(
        cp,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F200..=0x1F2FF
            | 0x1F300..=0x1F64F
            | 0x1F680..=0x1F6FF
            | 0x1F900..=0x1F9FF
            | 0x1FA00..=0x1FAFF
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    )
}
