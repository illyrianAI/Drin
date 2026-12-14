//! Terminal screen buffer: primary + alternate grid, scrollback ring, CSI/ESC/OSC state.

use super::{
    cell::{char_display_width, AttrFlags, Cell, Color, Row},
    parser::Performer,
};
use std::collections::VecDeque;

pub const DEFAULT_SCROLLBACK: usize = 5_000;
pub const MAX_SCROLLBACK: usize = 50_000;

/// Visual cursor shape preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Bar,
    Underline,
}

impl CursorStyle {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "bar" => Self::Bar,
            "underline" => Self::Underline,
            _ => Self::Block,
        }
    }
}

/// Active TUI mouse reporting mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MouseMode {
    #[default]
    None,
    /// DECSET 1000: press & release events.
    Click,
    /// DECSET 1002: press, release & button-drag motion.
    Drag,
    /// DECSET 1003: all motion events.
    Any,
}

/// Terminal DECSET / private modes controlled by the running shell or TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalModes {
    pub cursor_visible: bool,
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub alt_screen: bool,
    pub mouse_mode: MouseMode,
    pub mouse_sgr: bool,
    pub auto_wrap: bool,
    /// DECSET 2026: Synchronized Output (batch repaints until reset).
    pub synchronized_output: bool,
}

impl Default for TerminalModes {
    fn default() -> Self {
        Self {
            cursor_visible: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            alt_screen: false,
            mouse_mode: MouseMode::None,
            mouse_sgr: false,
            auto_wrap: true,
            synchronized_output: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SavedCursor {
    row: usize,
    col: usize,
    fg: Color,
    bg: Color,
    flags: AttrFlags,
}

impl SavedCursor {
    fn blank() -> Self {
        Self { row: 0, col: 0, fg: Color::DefaultFg, bg: Color::DefaultBg, flags: AttrFlags::EMPTY }
    }
}

/// Stateful VT100/xterm screen buffer with bounded scrollback and alternate screen.
pub struct Grid {
    cols: usize,
    rows: usize,
    scrollback_limit: usize,
    scrollback: VecDeque<Row>,
    // Absolute sequence number of the oldest retained history row. Rows in history
    // are immutable. This permits incremental Find even with a full ring.
    pub(super) history_origin: u64,
    screen: Vec<Row>,
    alt_screen_buf: Vec<Row>,
    saved_primary_cursor: SavedCursor,
    saved_cursor: SavedCursor,
    cursor_row: usize,
    cursor_col: usize,
    wrap_pending: bool,
    scroll_top: usize,
    scroll_bottom: usize,
    fg: Color,
    bg: Color,
    flags: AttrFlags,
    pub modes: TerminalModes,
    /// Optional cursor shape override set by `DECSCUSR` (`CSI Ps SP q`).
    pub cursor_style_override: Option<CursorStyle>,
    pub title: Option<String>,
    pub osc_cwd: Option<String>,
    /// Queued terminal responses (e.g. DSR cursor position reply) to write back to the PTY.
    pub pending_responses: Vec<Vec<u8>>,
    /// Monotonic counter stamped onto `Row::dirty_gen` on every row mutation/creation.
    next_row_gen: u64,
}

impl Grid {
    pub fn new(cols: usize, rows: usize, scrollback_limit: usize) -> Self {
        let cols = cols.clamp(2, 500);
        let rows = rows.clamp(1, 200);
        let scrollback_limit = scrollback_limit.min(MAX_SCROLLBACK);
        let mut next_row_gen = 1u64;
        let screen = (0..rows)
            .map(|_| {
                let mut r = Row::blank(cols);
                r.dirty_gen = next_row_gen;
                next_row_gen += 1;
                r
            })
            .collect();
        Self {
            cols,
            rows,
            scrollback_limit,
            scrollback: VecDeque::new(),
            history_origin: 0,
            screen,
            // Allocated lazily only when an alternate-screen app (vim, less, htop) actually enters alt-screen.
            alt_screen_buf: Vec::new(),
            saved_primary_cursor: SavedCursor::blank(),
            saved_cursor: SavedCursor::blank(),
            cursor_row: 0,
            cursor_col: 0,
            wrap_pending: false,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            fg: Color::DefaultFg,
            bg: Color::DefaultBg,
            flags: AttrFlags::EMPTY,
            modes: TerminalModes::default(),
            cursor_style_override: None,
            title: None,
            osc_cwd: None,
            pending_responses: Vec::new(),
            next_row_gen,
        }
    }

    fn alloc_row_gen(&mut self) -> u64 {
        let g = self.next_row_gen;
        self.next_row_gen = self.next_row_gen.wrapping_add(1).max(1);
        g
    }

    fn blank_row_stamped(&mut self, cols: usize, blank: Cell) -> Row {
        let mut r = Row::blank(cols);
        r.clear_with(blank);
        r.dirty_gen = self.alloc_row_gen();
        r
    }

    fn touch_cursor_row(&mut self) {
        let g = self.alloc_row_gen();
        if let Some(row) = self.screen.get_mut(self.cursor_row) {
            row.dirty_gen = g;
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    pub fn scrollback_len(&self) -> usize {
        if self.modes.alt_screen {
            0
        } else {
            self.scrollback.len()
        }
    }

    /// Sequence number of the oldest retained history row, shared by Find and selection tracking.
    pub fn history_origin(&self) -> u64 {
        self.history_origin
    }

    pub fn total_rows(&self) -> usize {
        self.scrollback_len() + self.rows
    }

    pub fn abs_row(&self, abs_row: usize) -> Option<&Row> {
        let sb = self.scrollback_len();
        if abs_row < sb {
            self.scrollback.get(abs_row)
        } else {
            self.screen.get(abs_row - sb)
        }
    }

    pub fn set_scrollback_limit(&mut self, limit: usize) {
        self.scrollback_limit = limit.min(MAX_SCROLLBACK);
        let mut shrunk = false;
        while self.scrollback.len() > self.scrollback_limit {
            self.scrollback.pop_front();
            self.history_origin = self.history_origin.wrapping_add(1);
            shrunk = true;
        }
        if shrunk {
            self.scrollback.shrink_to_fit();
        }
    }

    fn erase_display(&mut self, clear_history: bool) {
        if clear_history {
            self.history_origin = self.history_origin.wrapping_add(self.scrollback.len() as u64);
            self.scrollback.clear();
            self.scrollback.shrink_to_fit();
        }
        let blank = self.blank_cell();
        for row in &mut self.screen {
            row.clear_with(blank);
            row.dirty_gen = self.next_row_gen;
            self.next_row_gen = self.next_row_gen.wrapping_add(1).max(1);
        }
    }

    pub fn clear_all(&mut self) {
        self.erase_display(true);
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.wrap_pending = false;
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.clamp(2, 500);
        let rows = rows.clamp(1, 200);
        if cols == self.cols && rows == self.rows {
            return;
        }
        for row in &mut self.screen {
            row.resize(cols);
            row.dirty_gen = self.next_row_gen;
            self.next_row_gen = self.next_row_gen.wrapping_add(1).max(1);
        }
        for row in &mut self.alt_screen_buf {
            row.resize(cols);
        }
        if rows < self.rows {
            let excess = self.rows - rows;
            for _ in 0..excess {
                if self.cursor_row >= rows && !self.modes.alt_screen {
                    let top = self.screen.remove(0);
                    self.push_scrollback(top);
                    self.cursor_row = self.cursor_row.saturating_sub(1);
                } else {
                    self.screen.pop();
                }
            }
            if !self.alt_screen_buf.is_empty() {
                self.alt_screen_buf.truncate(rows);
            }
        } else {
            while self.screen.len() < rows {
                let fresh = self.blank_row_stamped(cols, Cell::BLANK);
                self.screen.push(fresh);
            }
            if !self.alt_screen_buf.is_empty() {
                while self.alt_screen_buf.len() < rows {
                    self.alt_screen_buf.push(Row::blank(cols));
                }
            }
        }
        self.cols = cols;
        self.rows = rows;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.cursor_row = self.cursor_row.min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
        self.wrap_pending = false;
    }

    /// Extracts plain text between two inclusive `(abs_row, col)` endpoints.
    pub fn extract_text(&self, start: (usize, usize), end: (usize, usize)) -> String {
        let ((r0, c0), (r1, c1)) = if start <= end { (start, end) } else { (end, start) };
        let mut out = String::new();
        for abs_r in r0..=r1 {
            let Some(row) = self.abs_row(abs_r) else { continue };
            let from = if abs_r == r0 { c0.min(row.cells.len()) } else { 0 };
            let to = if abs_r == r1 { c1.saturating_add(1).min(row.cells.len()) } else { row.cells.len() };
            let mut line = String::new();
            for cell in &row.cells[from..to] {
                if !cell.flags.contains(AttrFlags::WIDE_CONT) {
                    line.push(cell.ch);
                }
            }
            if abs_r != r1 {
                let trimmed = line.trim_end_matches(' ');
                out.push_str(trimmed);
                if !row.wrapped {
                    out.push('\n');
                }
            } else {
                out.push_str(line.trim_end_matches(' '));
            }
        }
        out
    }

    fn push_scrollback(&mut self, mut row: Row) {
        if self.scrollback_limit == 0 || self.modes.alt_screen {
            return;
        }
        if self.scrollback.len() >= self.scrollback_limit {
            self.scrollback.pop_front();
            self.history_origin = self.history_origin.wrapping_add(1);
        }
        // Trim trailing default-blank cells to cut scrollback memory footprint.
        let keep = row.cells.iter().rposition(|c| *c != Cell::BLANK).map_or(0, |i| i + 1);
        row.cells.truncate(keep);
        row.cells.shrink_to_fit();
        self.scrollback.push_back(row);
    }

    fn blank_cell(&self) -> Cell {
        Cell::blank_with(self.fg, self.bg)
    }

    fn scroll_up(&mut self, top: usize, bottom: usize, count: usize) {
        let bottom = bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let count = count.min(region_len);
        let blank = self.blank_cell();
        for _ in 0..count {
            let removed = self.screen.remove(top);
            if top == 0 && bottom == self.rows - 1 {
                self.push_scrollback(removed);
            }
            let fresh = self.blank_row_stamped(self.cols, blank);
            self.screen.insert(bottom, fresh);
        }
    }

    fn scroll_down(&mut self, top: usize, bottom: usize, count: usize) {
        let bottom = bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let count = count.min(region_len);
        let blank = self.blank_cell();
        for _ in 0..count {
            self.screen.remove(bottom);
            let fresh = self.blank_row_stamped(self.cols, blank);
            self.screen.insert(top, fresh);
        }
    }

    fn line_feed(&mut self) {
        self.wrap_pending = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up(self.scroll_top, self.scroll_bottom, 1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.wrap_pending = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_down(self.scroll_top, self.scroll_bottom, 1);
        } else {
            self.cursor_row = self.cursor_row.saturating_sub(1);
        }
    }

    fn enter_alt_screen(&mut self, save_cursor: bool) {
        if self.modes.alt_screen {
            return;
        }
        if save_cursor {
            self.saved_primary_cursor =
                SavedCursor { row: self.cursor_row, col: self.cursor_col, fg: self.fg, bg: self.bg, flags: self.flags };
        }
        let cols = self.cols;
        let rows = self.rows;
        self.alt_screen_buf.clear();
        self.alt_screen_buf.reserve_exact(rows);
        for _ in 0..rows {
            let fresh = self.blank_row_stamped(cols, Cell::BLANK);
            self.alt_screen_buf.push(fresh);
        }
        std::mem::swap(&mut self.screen, &mut self.alt_screen_buf);
        self.modes.alt_screen = true;
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.wrap_pending = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
    }

    fn leave_alt_screen(&mut self, restore_cursor: bool) {
        if !self.modes.alt_screen {
            return;
        }
        std::mem::swap(&mut self.screen, &mut self.alt_screen_buf);
        self.alt_screen_buf.clear();
        self.alt_screen_buf.shrink_to_fit();
        for row in &mut self.screen {
            row.dirty_gen = self.next_row_gen;
            self.next_row_gen = self.next_row_gen.wrapping_add(1).max(1);
        }
        self.modes.alt_screen = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        if restore_cursor {
            let s = self.saved_primary_cursor;
            self.cursor_row = s.row.min(self.rows - 1);
            self.cursor_col = s.col.min(self.cols - 1);
            self.fg = s.fg;
            self.bg = s.bg;
            self.flags = s.flags;
        }
        self.wrap_pending = false;
    }

    fn apply_sgr(&mut self, params: &[u16], subparams: &[bool]) {
        if params.is_empty() {
            self.fg = Color::DefaultFg;
            self.bg = Color::DefaultBg;
            self.flags = AttrFlags::EMPTY;
            return;
        }
        let mut i = 0;
        while i < params.len() {
            let sub_rest = subparams.get(i + 1..).unwrap_or(&[]);
            let sub_len = sub_rest.iter().take_while(|&&s| s).count();
            match params[i] {
                0 => {
                    self.fg = Color::DefaultFg;
                    self.bg = Color::DefaultBg;
                    self.flags = AttrFlags::EMPTY;
                }
                1 => self.flags.insert(AttrFlags::BOLD),
                2 => self.flags.insert(AttrFlags::DIM),
                3 => self.flags.insert(AttrFlags::ITALIC),
                4 => {
                    if sub_len > 0 {
                        if params.get(i + 1).copied().unwrap_or(0) == 0 {
                            self.flags.remove(AttrFlags::UNDERLINE);
                        } else {
                            self.flags.insert(AttrFlags::UNDERLINE);
                        }
                        i += sub_len;
                    } else {
                        self.flags.insert(AttrFlags::UNDERLINE);
                    }
                }
                7 => self.flags.insert(AttrFlags::INVERSE),
                8 => self.flags.insert(AttrFlags::HIDDEN),
                9 => self.flags.insert(AttrFlags::STRIKETHROUGH),
                22 => {
                    self.flags.remove(AttrFlags::BOLD);
                    self.flags.remove(AttrFlags::DIM);
                }
                23 => self.flags.remove(AttrFlags::ITALIC),
                24 => self.flags.remove(AttrFlags::UNDERLINE),
                27 => self.flags.remove(AttrFlags::INVERSE),
                28 => self.flags.remove(AttrFlags::HIDDEN),
                29 => self.flags.remove(AttrFlags::STRIKETHROUGH),
                30..=37 => self.fg = Color::Ansi((params[i] - 30) as u8),
                38 => {
                    if let Some((color, consumed)) = parse_extended_color(&params[i + 1..], sub_rest) {
                        self.fg = color;
                        i += consumed;
                    } else {
                        i += sub_len;
                    }
                }
                39 => self.fg = Color::DefaultFg,
                40..=47 => self.bg = Color::Ansi((params[i] - 40) as u8),
                48 => {
                    if let Some((color, consumed)) = parse_extended_color(&params[i + 1..], sub_rest) {
                        self.bg = color;
                        i += consumed;
                    } else {
                        i += sub_len;
                    }
                }
                49 => self.bg = Color::DefaultBg,
                90..=97 => self.fg = Color::Ansi((params[i] - 90 + 8) as u8),
                100..=107 => self.bg = Color::Ansi((params[i] - 100 + 8) as u8),
                _ => {
                    i += sub_len;
                }
            }
            i += 1;
        }
    }

    fn apply_dec_mode(&mut self, params: &[u16], enable: bool) {
        for &mode in params {
            match mode {
                1 => self.modes.app_cursor_keys = enable,
                7 => self.modes.auto_wrap = enable,
                25 => self.modes.cursor_visible = enable,
                47 | 1047 => {
                    if enable {
                        self.enter_alt_screen(false);
                    } else {
                        self.leave_alt_screen(false);
                    }
                }
                1049 => {
                    if enable {
                        self.enter_alt_screen(true);
                    } else {
                        self.leave_alt_screen(true);
                    }
                }
                1000 => self.modes.mouse_mode = if enable { MouseMode::Click } else { MouseMode::None },
                1002 => self.modes.mouse_mode = if enable { MouseMode::Drag } else { MouseMode::None },
                1003 => self.modes.mouse_mode = if enable { MouseMode::Any } else { MouseMode::None },
                1006 => self.modes.mouse_sgr = enable,
                2004 => self.modes.bracketed_paste = enable,
                2026 => self.modes.synchronized_output = enable,
                _ => {}
            }
        }
    }
}

impl Performer for Grid {
    fn print(&mut self, ch: char) {
        let width = char_display_width(ch);
        if width == 0 {
            return;
        }
        if self.wrap_pending {
            if self.modes.auto_wrap {
                if let Some(row) = self.screen.get_mut(self.cursor_row) {
                    row.wrapped = true;
                }
                self.cursor_col = 0;
                self.line_feed();
            } else {
                self.wrap_pending = false;
            }
        }
        if width == 2 && self.cols >= 2 {
            if self.cursor_col + 1 >= self.cols {
                if self.modes.auto_wrap {
                    if let Some(row) = self.screen.get_mut(self.cursor_row) {
                        clear_wide_partner(row, self.cursor_col);
                        if let Some(cell) = row.cells.get_mut(self.cursor_col) {
                            *cell = Cell::blank_with(self.fg, self.bg);
                        }
                        row.wrapped = true;
                    }
                    self.touch_cursor_row();
                    self.cursor_col = 0;
                    self.line_feed();
                } else {
                    self.cursor_col = self.cols - 2;
                }
            }
            let col = self.cursor_col.min(self.cols - 2);
            if let Some(row) = self.screen.get_mut(self.cursor_row) {
                clear_wide_partner(row, col);
                clear_wide_partner(row, col + 1);
                let mut wide_flags = self.flags;
                wide_flags.insert(AttrFlags::WIDE);
                let mut cont_flags = self.flags;
                cont_flags.insert(AttrFlags::WIDE_CONT);
                if let Some(cell) = row.cells.get_mut(col) {
                    *cell = Cell { ch, fg: self.fg, bg: self.bg, flags: wide_flags };
                }
                if let Some(cont) = row.cells.get_mut(col + 1) {
                    *cont = Cell { ch: ' ', fg: self.fg, bg: self.bg, flags: cont_flags };
                }
            }
            self.touch_cursor_row();
            if col + 2 >= self.cols {
                self.cursor_col = self.cols - 1;
                self.wrap_pending = true;
            } else {
                self.cursor_col = col + 2;
            }
            return;
        }

        let col = self.cursor_col.min(self.cols - 1);
        if let Some(row) = self.screen.get_mut(self.cursor_row) {
            clear_wide_partner(row, col);
            if let Some(cell) = row.cells.get_mut(col) {
                *cell = Cell { ch, fg: self.fg, bg: self.bg, flags: self.flags };
            }
        }
        self.touch_cursor_row();
        if self.cursor_col + 1 >= self.cols {
            self.wrap_pending = true;
        } else {
            self.cursor_col += 1;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                // BS
                self.wrap_pending = false;
                self.cursor_col = self.cursor_col.saturating_sub(1);
            }
            0x09 => {
                // HT (next 8-col tab stop)
                self.wrap_pending = false;
                let next = ((self.cursor_col / 8) + 1) * 8;
                self.cursor_col = next.min(self.cols - 1);
            }
            0x0A..=0x0C => self.line_feed(),
            0x0D => {
                // CR
                self.wrap_pending = false;
                self.cursor_col = 0;
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, _intermediate: Option<u8>, final_byte: u8) {
        match final_byte {
            b'7' => {
                self.saved_cursor = SavedCursor {
                    row: self.cursor_row,
                    col: self.cursor_col,
                    fg: self.fg,
                    bg: self.bg,
                    flags: self.flags,
                };
            }
            b'8' => {
                let s = self.saved_cursor;
                self.cursor_row = s.row.min(self.rows - 1);
                self.cursor_col = s.col.min(self.cols - 1);
                self.fg = s.fg;
                self.bg = s.bg;
                self.flags = s.flags;
                self.wrap_pending = false;
            }
            b'D' => self.line_feed(),
            b'E' => {
                self.cursor_col = 0;
                self.line_feed();
            }
            b'M' => self.reverse_index(),
            b'c' => {
                // RIS (full reset)
                let (cols, rows, limit) = (self.cols, self.rows, self.scrollback_limit);
                let origin = self.history_origin.wrapping_add(self.scrollback.len() as u64);
                let next = self.next_row_gen;
                *self = Self::new(cols, rows, limit);
                self.history_origin = origin;
                self.next_row_gen = next;
                self.clear_all();
            }
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &[u16],
        subparams: &[bool],
        private: Option<u8>,
        intermediate: Option<u8>,
        final_byte: u8,
    ) {
        let p0 = |default: usize| params.first().copied().filter(|&v| v > 0).map_or(default, usize::from);
        let p_raw = |idx: usize| params.get(idx).copied().unwrap_or(0);

        if private == Some(b'?') {
            match final_byte {
                b'h' => self.apply_dec_mode(params, true),
                b'l' => self.apply_dec_mode(params, false),
                _ => {}
            }
            return;
        }
        if private.is_some() {
            return;
        }
        // DECSCUSR: `CSI Ps SP q` sets cursor shape (0 = default, 1/2 = Block, 3/4 = Underline, 5/6 = Bar).
        if intermediate == Some(b' ') && final_byte == b'q' {
            self.cursor_style_override = match p_raw(0) {
                0 => None,
                1 | 2 => Some(CursorStyle::Block),
                3 | 4 => Some(CursorStyle::Underline),
                5 | 6 => Some(CursorStyle::Bar),
                _ => self.cursor_style_override,
            };
            return;
        }

        match final_byte {
            b'A' => {
                self.wrap_pending = false;
                self.cursor_row = self.cursor_row.saturating_sub(p0(1));
            }
            b'B' | b'e' => {
                self.wrap_pending = false;
                self.cursor_row = (self.cursor_row + p0(1)).min(self.rows - 1);
            }
            b'C' | b'a' => {
                self.wrap_pending = false;
                self.cursor_col = (self.cursor_col + p0(1)).min(self.cols - 1);
            }
            b'D' => {
                self.wrap_pending = false;
                self.cursor_col = self.cursor_col.saturating_sub(p0(1));
            }
            b'E' => {
                self.wrap_pending = false;
                self.cursor_row = (self.cursor_row + p0(1)).min(self.rows - 1);
                self.cursor_col = 0;
            }
            b'F' => {
                self.wrap_pending = false;
                self.cursor_row = self.cursor_row.saturating_sub(p0(1));
                self.cursor_col = 0;
            }
            b'G' | b'`' => {
                self.wrap_pending = false;
                self.cursor_col = p0(1).saturating_sub(1).min(self.cols - 1);
            }
            b'd' => {
                self.wrap_pending = false;
                self.cursor_row = p0(1).saturating_sub(1).min(self.rows - 1);
            }
            b'H' | b'f' => {
                self.wrap_pending = false;
                let r = params.first().copied().filter(|&v| v > 0).map_or(1, usize::from);
                let c = params.get(1).copied().filter(|&v| v > 0).map_or(1, usize::from);
                self.cursor_row = (r - 1).min(self.rows - 1);
                self.cursor_col = (c - 1).min(self.cols - 1);
            }
            b'J' => {
                let blank = self.blank_cell();
                match p_raw(0) {
                    0 => {
                        if let Some(row) = self.screen.get_mut(self.cursor_row) {
                            for c in &mut row.cells[self.cursor_col..] {
                                *c = blank;
                            }
                        }
                        self.touch_cursor_row();
                        for r in (self.cursor_row + 1)..self.rows {
                            self.screen[r].clear_with(blank);
                            self.screen[r].dirty_gen = self.alloc_row_gen();
                        }
                    }
                    1 => {
                        for r in 0..self.cursor_row {
                            self.screen[r].clear_with(blank);
                            self.screen[r].dirty_gen = self.alloc_row_gen();
                        }
                        if let Some(row) = self.screen.get_mut(self.cursor_row) {
                            let end = (self.cursor_col + 1).min(self.cols);
                            for c in &mut row.cells[..end] {
                                *c = blank;
                            }
                        }
                        self.touch_cursor_row();
                    }
                    2 => self.erase_display(false),
                    3 => self.erase_display(true),
                    _ => {}
                }
            }
            b'K' => {
                let blank = self.blank_cell();
                if let Some(row) = self.screen.get_mut(self.cursor_row) {
                    match p_raw(0) {
                        0 => {
                            for c in &mut row.cells[self.cursor_col..] {
                                *c = blank;
                            }
                        }
                        1 => {
                            let end = (self.cursor_col + 1).min(self.cols);
                            for c in &mut row.cells[..end] {
                                *c = blank;
                            }
                        }
                        2 => row.clear_with(blank),
                        _ => {}
                    }
                }
                self.touch_cursor_row();
            }
            b'L' => self.scroll_down(self.cursor_row.max(self.scroll_top), self.scroll_bottom, p0(1)),
            b'M' => self.scroll_up(self.cursor_row.max(self.scroll_top), self.scroll_bottom, p0(1)),
            b'P' => {
                let n = p0(1);
                let blank = self.blank_cell();
                if let Some(row) = self.screen.get_mut(self.cursor_row) {
                    let count = n.min(self.cols - self.cursor_col);
                    row.cells.drain(self.cursor_col..self.cursor_col + count);
                    row.cells.resize(self.cols, blank);
                }
                self.touch_cursor_row();
            }
            b'@' => {
                let n = p0(1);
                let blank = self.blank_cell();
                if let Some(row) = self.screen.get_mut(self.cursor_row) {
                    let count = n.min(self.cols - self.cursor_col);
                    for _ in 0..count {
                        row.cells.insert(self.cursor_col, blank);
                    }
                    row.cells.truncate(self.cols);
                }
                self.touch_cursor_row();
            }
            b'X' => {
                let n = p0(1);
                let blank = self.blank_cell();
                if let Some(row) = self.screen.get_mut(self.cursor_row) {
                    let end = (self.cursor_col + n).min(self.cols);
                    for c in &mut row.cells[self.cursor_col..end] {
                        *c = blank;
                    }
                }
                self.touch_cursor_row();
            }
            b'S' => self.scroll_up(self.scroll_top, self.scroll_bottom, p0(1)),
            b'T' => self.scroll_down(self.scroll_top, self.scroll_bottom, p0(1)),
            b'm' => self.apply_sgr(params, subparams),
            b'r' => {
                let top = params.first().copied().filter(|&v| v > 0).map_or(1, usize::from) - 1;
                let bot = params.get(1).copied().filter(|&v| v > 0).map_or(self.rows, usize::from) - 1;
                if top < bot && bot < self.rows {
                    self.scroll_top = top;
                    self.scroll_bottom = bot;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = self.rows - 1;
                }
                self.cursor_row = 0;
                self.cursor_col = 0;
                self.wrap_pending = false;
            }
            b'n' if p_raw(0) == 6 => {
                let reply = format!("\x1b[{};{}R", self.cursor_row + 1, self.cursor_col + 1);
                self.pending_responses.push(reply.into_bytes());
            }
            b's' => {
                self.saved_cursor = SavedCursor {
                    row: self.cursor_row,
                    col: self.cursor_col,
                    fg: self.fg,
                    bg: self.bg,
                    flags: self.flags,
                };
            }
            b'u' => {
                let s = self.saved_cursor;
                self.cursor_row = s.row.min(self.rows - 1);
                self.cursor_col = s.col.min(self.cols - 1);
                self.wrap_pending = false;
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&str]) {
        match params.first().copied() {
            Some("0") | Some("2") => {
                if let Some(title) = params.get(1) {
                    self.title = Some((*title).to_owned());
                }
            }
            Some("7") => {
                if let Some(uri) = params.get(1) {
                    if let Some(path) = parse_osc7_cwd(uri) {
                        self.osc_cwd = Some(path);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Clears the partner cell if overwriting one half of a 2-column `WIDE` character.
fn clear_wide_partner(row: &mut Row, col: usize) {
    let Some(cell) = row.cells.get(col) else { return };
    if cell.flags.contains(AttrFlags::WIDE) {
        if let Some(next) = row.cells.get_mut(col + 1) {
            if next.flags.contains(AttrFlags::WIDE_CONT) {
                *next = Cell::BLANK;
            }
        }
    } else if cell.flags.contains(AttrFlags::WIDE_CONT) && col > 0 {
        if let Some(prev) = row.cells.get_mut(col - 1) {
            if prev.flags.contains(AttrFlags::WIDE) {
                *prev = Cell::BLANK;
            }
        }
    }
}

fn parse_extended_color(rest: &[u16], sub_rest: &[bool]) -> Option<(Color, usize)> {
    let sub_len = sub_rest.iter().take_while(|&&s| s).count();
    if sub_len > 0 {
        return match rest.first().copied() {
            Some(5) if sub_len >= 2 => Some((Color::Indexed((rest[1] & 0xFF) as u8), sub_len)),
            // ITU T.416 `38:2:colorspace:R:G:B` (5+ subparams) vs `38:2:R:G:B` (4 subparams).
            Some(2) if sub_len >= 5 => {
                Some((Color::Rgb((rest[2] & 0xFF) as u8, (rest[3] & 0xFF) as u8, (rest[4] & 0xFF) as u8), sub_len))
            }
            Some(2) if sub_len == 4 => {
                Some((Color::Rgb((rest[1] & 0xFF) as u8, (rest[2] & 0xFF) as u8, (rest[3] & 0xFF) as u8), sub_len))
            }
            _ => None,
        };
    }
    match rest.first().copied() {
        Some(5) => rest.get(1).map(|&idx| (Color::Indexed((idx & 0xFF) as u8), 2)),
        Some(2) => {
            if rest.len() >= 4 {
                Some((Color::Rgb((rest[1] & 0xFF) as u8, (rest[2] & 0xFF) as u8, (rest[3] & 0xFF) as u8), 4))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_osc7_cwd(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let path = &rest[slash..];
    // On Windows, OSC 7 may emit `/C:/Users/...`; strip leading slash before drive letter.
    let cleaned = if path.as_bytes().get(2) == Some(&b':') && path.starts_with('/') { &path[1..] } else { path };
    Some(percent_decode(cleaned))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_osc7_cwd_handles_posix_windows_percent_encoding_and_invalid_uris() {
        assert_eq!(parse_osc7_cwd("file://myhost/home/user/proj").as_deref(), Some("/home/user/proj"));
        assert_eq!(parse_osc7_cwd("file:///tmp/my%20dir/sub").as_deref(), Some("/tmp/my dir/sub"));
        assert_eq!(parse_osc7_cwd("file://host/tmp/caf%C3%A9").as_deref(), Some("/tmp/café"));
        assert_eq!(
            parse_osc7_cwd("file://WINHOST/C:/Users/Alice/My%20Docs").as_deref(),
            Some("C:/Users/Alice/My Docs")
        );
        assert_eq!(parse_osc7_cwd("file:///D:/work/repo").as_deref(), Some("D:/work/repo"));
        // Invalid percent sequence is left literal rather than panicking.
        assert_eq!(parse_osc7_cwd("file://host/tmp/%ZZ/dir").as_deref(), Some("/tmp/%ZZ/dir"));
        // Missing scheme or missing path slash returns None.
        assert_eq!(parse_osc7_cwd("http://host/path"), None);
        assert_eq!(parse_osc7_cwd("file://host-without-slash"), None);
        assert_eq!(parse_osc7_cwd(""), None);
    }
}
