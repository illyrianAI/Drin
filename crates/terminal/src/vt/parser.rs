//! Streaming VT500 / xterm byte-stream parser with incremental UTF-8 decoding.

const MAX_PARAMS: usize = 32;
const MAX_OSC_LEN: usize = 4096;

/// Actions emitted by the VT parser to the terminal grid.
pub trait Performer {
    fn print(&mut self, ch: char);
    fn execute(&mut self, byte: u8);
    fn esc_dispatch(&mut self, intermediate: Option<u8>, final_byte: u8);
    fn csi_dispatch(
        &mut self,
        params: &[u16],
        subparams: &[bool],
        private: Option<u8>,
        intermediate: Option<u8>,
        final_byte: u8,
    );
    fn osc_dispatch(&mut self, params: &[&str]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIgnore,
    OscString,
    OscEsc,
    DcsIgnore,
    DcsEsc,
}

/// Stateful streaming VT100/xterm parser.
pub struct Parser {
    state: State,
    params: [u16; MAX_PARAMS],
    /// `subparams[i]` is `true` when `params[i]` was introduced by `:` (ITU T.416 subparameter).
    subparams: [bool; MAX_PARAMS],
    param_count: usize,
    param_has_digits: bool,
    private: Option<u8>,
    intermediate: Option<u8>,
    osc_buf: Vec<u8>,
    utf8_buf: [u8; 4],
    utf8_len: usize,
    utf8_expected: usize,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            params: [0; MAX_PARAMS],
            subparams: [false; MAX_PARAMS],
            param_count: 0,
            param_has_digits: false,
            private: None,
            intermediate: None,
            osc_buf: Vec::new(),
            utf8_buf: [0; 4],
            utf8_len: 0,
            utf8_expected: 0,
        }
    }

    pub fn advance(&mut self, bytes: &[u8], performer: &mut impl Performer) {
        for &b in bytes {
            self.advance_byte(b, performer);
        }
    }

    fn reset_params(&mut self) {
        self.params = [0; MAX_PARAMS];
        self.subparams = [false; MAX_PARAMS];
        self.param_count = 0;
        self.param_has_digits = false;
        self.private = None;
        self.intermediate = None;
    }

    fn advance_byte(&mut self, b: u8, performer: &mut impl Performer) {
        // CAN (0x18) and SUB (0x1A) abort any escape sequence immediately.
        if b == 0x18 || b == 0x1A {
            self.utf8_len = 0;
            self.utf8_expected = 0;
            self.state = State::Ground;
            return;
        }
        // ESC (0x1B) starts a new escape sequence (except when terminating OSC/DCS as ST = ESC \).
        if b == 0x1B {
            self.utf8_len = 0;
            self.utf8_expected = 0;
            match self.state {
                State::OscString => self.state = State::OscEsc,
                State::DcsIgnore => self.state = State::DcsEsc,
                _ => {
                    self.reset_params();
                    self.state = State::Escape;
                }
            }
            return;
        }

        match self.state {
            State::Ground => self.ground(b, performer),
            State::Escape => self.escape(b, performer),
            State::EscapeIntermediate => self.escape_intermediate(b, performer),
            State::CsiEntry => self.csi_entry(b, performer),
            State::CsiParam => self.csi_param(b, performer),
            State::CsiIgnore => {
                if (0x40..=0x7E).contains(&b) {
                    self.state = State::Ground;
                }
            }
            State::OscString => {
                if b == 0x07 {
                    self.dispatch_osc(performer);
                    self.state = State::Ground;
                } else if self.osc_buf.len() < MAX_OSC_LEN {
                    self.osc_buf.push(b);
                }
            }
            State::OscEsc => {
                if b == b'\\' {
                    self.dispatch_osc(performer);
                    self.state = State::Ground;
                } else {
                    self.osc_buf.clear();
                    self.reset_params();
                    self.state = State::Escape;
                    self.escape(b, performer);
                }
            }
            State::DcsIgnore => {}
            State::DcsEsc => {
                if b == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::DcsIgnore;
                }
            }
        }
    }

    fn ground(&mut self, b: u8, performer: &mut impl Performer) {
        if self.utf8_expected > 0 {
            if (b & 0xC0) == 0x80 {
                self.utf8_buf[self.utf8_len] = b;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_expected {
                    if let Ok(s) = std::str::from_utf8(&self.utf8_buf[..self.utf8_len]) {
                        for ch in s.chars() {
                            performer.print(ch);
                        }
                    } else {
                        performer.print('\u{FFFD}');
                    }
                    self.utf8_len = 0;
                    self.utf8_expected = 0;
                }
                return;
            }
            // Interrupted UTF-8 sequence: emit replacement and fall through to handle `b`.
            self.utf8_len = 0;
            self.utf8_expected = 0;
            performer.print('\u{FFFD}');
        }

        if b < 0x20 || b == 0x7F {
            performer.execute(b);
        } else if b < 0x80 {
            performer.print(b as char);
        } else if (b & 0xE0) == 0xC0 {
            self.utf8_buf[0] = b;
            self.utf8_len = 1;
            self.utf8_expected = 2;
        } else if (b & 0xF0) == 0xE0 {
            self.utf8_buf[0] = b;
            self.utf8_len = 1;
            self.utf8_expected = 3;
        } else if (b & 0xF8) == 0xF0 {
            self.utf8_buf[0] = b;
            self.utf8_len = 1;
            self.utf8_expected = 4;
        } else {
            performer.print('\u{FFFD}');
        }
    }

    fn escape(&mut self, b: u8, performer: &mut impl Performer) {
        match b {
            b'[' => {
                self.reset_params();
                self.state = State::CsiEntry;
            }
            b']' => {
                self.osc_buf.clear();
                self.state = State::OscString;
            }
            b'P' | b'^' | b'_' => {
                self.state = State::DcsIgnore;
            }
            0x20..=0x2F => {
                self.intermediate = Some(b);
                self.state = State::EscapeIntermediate;
            }
            0x30..=0x7E => {
                performer.esc_dispatch(None, b);
                self.state = State::Ground;
            }
            _ => {
                self.state = State::Ground;
            }
        }
    }

    fn escape_intermediate(&mut self, b: u8, performer: &mut impl Performer) {
        if (0x20..=0x2F).contains(&b) {
            self.intermediate = Some(b);
        } else if (0x30..=0x7E).contains(&b) {
            performer.esc_dispatch(self.intermediate, b);
            self.state = State::Ground;
        } else {
            self.state = State::Ground;
        }
    }

    fn csi_entry(&mut self, b: u8, performer: &mut impl Performer) {
        match b {
            0x00..=0x1F => performer.execute(b),
            b'<'..=b'?' => {
                self.private = Some(b);
                self.state = State::CsiParam;
            }
            b'0'..=b'9' | b';' | b':' => {
                self.state = State::CsiParam;
                self.csi_param(b, performer);
            }
            0x20..=0x2F => {
                self.intermediate = Some(b);
                self.state = State::CsiParam;
            }
            0x40..=0x7E => {
                performer.csi_dispatch(&[], &[], self.private, self.intermediate, b);
                self.state = State::Ground;
            }
            _ => self.state = State::CsiIgnore,
        }
    }

    fn csi_param(&mut self, b: u8, performer: &mut impl Performer) {
        match b {
            0x00..=0x1F => performer.execute(b),
            b'0'..=b'9' => {
                if self.param_count < MAX_PARAMS {
                    let digit = u16::from(b - b'0');
                    self.params[self.param_count] =
                        self.params[self.param_count].saturating_mul(10).saturating_add(digit);
                    self.param_has_digits = true;
                }
            }
            b';' | b':' => {
                if self.param_count < MAX_PARAMS {
                    self.param_count += 1;
                    if self.param_count < MAX_PARAMS {
                        self.subparams[self.param_count] = b == b':';
                    }
                }
                self.param_has_digits = false;
            }
            0x20..=0x2F => {
                self.intermediate = Some(b);
            }
            0x40..=0x7E => {
                let count = if self.param_has_digits || self.param_count > 0 {
                    (self.param_count + 1).min(MAX_PARAMS)
                } else {
                    0
                };
                performer.csi_dispatch(
                    &self.params[..count],
                    &self.subparams[..count],
                    self.private,
                    self.intermediate,
                    b,
                );
                self.state = State::Ground;
            }
            _ => self.state = State::CsiIgnore,
        }
    }

    fn dispatch_osc(&mut self, performer: &mut impl Performer) {
        if let Ok(text) = std::str::from_utf8(&self.osc_buf) {
            let parts: Vec<&str> = text.split(';').collect();
            if !parts.is_empty() {
                performer.osc_dispatch(&parts);
            }
        }
        self.osc_buf.clear();
    }
}
