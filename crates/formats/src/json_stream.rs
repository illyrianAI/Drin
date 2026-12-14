//! Streaming JSON validation, pretty-printing and minifying.
//!
//! Validation is a single-pass RFC 8259 streaming state machine directly over borrowed `&str` chunks
//! (zero value tree, zero heap allocation, O(1) stack with a 128-level nesting cap, 1-based line/column
//! errors). Printing copies validated tokens verbatim in large staged chunks, so numbers (`1e5`,
//! 40-digit integers), string escapes, key order and duplicate keys are preserved exactly.

use crate::{write_failed, Diagnostic, FormatResult};
use editor_core::Buffer;
use std::fmt::{self, Write};

/// Output is staged in a buffer this big before being handed to the sink.
const STAGE: usize = 32 * 1024;
/// Matches serde_json's default nesting limit.
const MAX_DEPTH: usize = 128;
/// Newline followed by 64 spaces (32 two-space indent levels) for single-copy indentation.
const INDENT_SLICE: &str = "\n                                                                ";

/// True for bytes valid inside a JSON string without escape handling (`>= 0x20`, not `"` or `\`).
const STR_PLAIN: [bool; 256] = {
    let mut t = [true; 256];
    let mut i = 0;
    while i < 0x20 {
        t[i] = false;
        i += 1;
    }
    t[b'"' as usize] = false;
    t[b'\\' as usize] = false;
    t
};

/// True for bytes copied verbatim inside a validated JSON string without stopping for `"` or `\`.
const PRINT_STR_PLAIN: [bool; 256] = {
    let mut t = [true; 256];
    t[b'"' as usize] = false;
    t[b'\\' as usize] = false;
    t
};

/// True for bytes outside a string that minify copies verbatim (neither whitespace nor `"`).
const MINIFY_COPY: [bool; 256] = {
    let mut t = [true; 256];
    t[b' ' as usize] = false;
    t[b'\t' as usize] = false;
    t[b'\n' as usize] = false;
    t[b'\r' as usize] = false;
    t[b'"' as usize] = false;
    t
};

/// True for bytes that can continue an unquoted JSON atom (number, `true`, `false`, `null`).
const ATOM_BYTE: [bool; 256] = {
    let mut t = [true; 256];
    t[b' ' as usize] = false;
    t[b'\t' as usize] = false;
    t[b'\n' as usize] = false;
    t[b'\r' as usize] = false;
    t[b',' as usize] = false;
    t[b':' as usize] = false;
    t[b'{' as usize] = false;
    t[b'}' as usize] = false;
    t[b'[' as usize] = false;
    t[b']' as usize] = false;
    t[b'"' as usize] = false;
    t
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Array,
    Object,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    Value,
    ArrayFirst,
    ObjectFirst,
    ObjectKey,
    ObjectColon,
    AfterValue,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StrMode {
    Normal,
    Escape,
    Hex { left: u8, code: u16, expecting_low: bool },
    NeedLowSlash,
    NeedLowU,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumState {
    Minus,
    Zero,
    Int,
    Dot,
    Frac,
    ExpSign,
    ExpFirst,
    Exp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    None,
    String { is_key: bool, mode: StrMode },
    Literal { target: &'static [u8], pos: u8 },
    Number(NumState),
}

struct Validator {
    stack: [Container; MAX_DEPTH],
    depth: usize,
    expect: Expect,
    token: Token,
    line: usize,
    col_base: usize,
    saw_space: bool,
}

impl Validator {
    fn new() -> Self {
        Self {
            stack: [Container::Array; MAX_DEPTH],
            depth: 0,
            expect: Expect::Value,
            token: Token::None,
            line: 1,
            col_base: 1,
            saw_space: false,
        }
    }

    fn err(&self, msg: &'static str, bytes: &[u8], line_start: Option<usize>, at: usize) -> Diagnostic {
        let col = match line_start {
            Some(start) => 1 + count_utf8_chars(&bytes[start..at]),
            None => self.col_base + count_utf8_chars(&bytes[..at]),
        };
        Diagnostic::at(msg, self.line, col)
    }

    fn feed(&mut self, chunk: &str) -> FormatResult<()> {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        let mut line_start: Option<usize> = None;

        // Resume any token split across the previous chunk boundary once at chunk entry.
        match self.token {
            Token::None => {}
            Token::String { is_key, mut mode } => {
                i = self.scan_string(bytes, i, &mut mode, line_start)?;
                if i < bytes.len() && matches!(mode, StrMode::Normal) && bytes[i] == b'"' {
                    i += 1;
                    self.token = Token::None;
                    self.expect = if is_key { Expect::ObjectColon } else { Expect::AfterValue };
                } else {
                    self.token = Token::String { is_key, mode };
                    self.col_base += bytes.len();
                    return Ok(());
                }
            }
            Token::Literal { target, mut pos } => {
                while i < bytes.len() && (pos as usize) < target.len() {
                    if bytes[i] != target[pos as usize] {
                        return Err(self.err("expected literal", bytes, line_start, i));
                    }
                    i += 1;
                    pos += 1;
                }
                if (pos as usize) == target.len() {
                    self.token = Token::None;
                    self.expect = Expect::AfterValue;
                } else {
                    self.token = Token::Literal { target, pos };
                    self.col_base += bytes.len();
                    return Ok(());
                }
            }
            Token::Number(mut state) => {
                let (next_i, done) = self.scan_number(bytes, i, &mut state, line_start)?;
                i = next_i;
                if done {
                    self.token = Token::None;
                    self.expect = Expect::AfterValue;
                } else {
                    self.token = Token::Number(state);
                    self.col_base += bytes.len();
                    return Ok(());
                }
            }
        }

        while i < bytes.len() {
            let b = bytes[i];
            if b <= b' ' && is_space(b) {
                self.saw_space = true;
                while i < bytes.len() {
                    let s = bytes[i];
                    if s == b'\n' {
                        self.line += 1;
                        line_start = Some(i + 1);
                    } else if !is_space(s) {
                        break;
                    }
                    i += 1;
                }
                continue;
            }

            match self.expect {
                Expect::Value | Expect::ArrayFirst => match b {
                    b']' if self.expect == Expect::ArrayFirst => {
                        self.depth -= 1;
                        self.expect = Expect::AfterValue;
                        i += 1;
                    }
                    b'[' => {
                        if self.depth == MAX_DEPTH {
                            return Err(self.err("recursion limit exceeded", bytes, line_start, i));
                        }
                        self.stack[self.depth] = Container::Array;
                        self.depth += 1;
                        self.expect = Expect::ArrayFirst;
                        i += 1;
                    }
                    b'{' => {
                        if self.depth == MAX_DEPTH {
                            return Err(self.err("recursion limit exceeded", bytes, line_start, i));
                        }
                        self.stack[self.depth] = Container::Object;
                        self.depth += 1;
                        self.expect = Expect::ObjectFirst;
                        i += 1;
                    }
                    b'"' => {
                        i += 1;
                        while i < bytes.len() && STR_PLAIN[bytes[i] as usize] {
                            i += 1;
                        }
                        if i < bytes.len() && bytes[i] == b'"' {
                            i += 1;
                            self.expect = Expect::AfterValue;
                        } else {
                            let mut mode = StrMode::Normal;
                            i = self.scan_string(bytes, i, &mut mode, line_start)?;
                            if i < bytes.len() && matches!(mode, StrMode::Normal) && bytes[i] == b'"' {
                                i += 1;
                                self.expect = Expect::AfterValue;
                            } else {
                                self.token = Token::String { is_key: false, mode };
                                break;
                            }
                        }
                    }
                    b'-' | b'0'..=b'9' => {
                        let mut state = match b {
                            b'-' => NumState::Minus,
                            b'0' => NumState::Zero,
                            _ => NumState::Int,
                        };
                        let (next_i, done) = self.scan_number(bytes, i + 1, &mut state, line_start)?;
                        i = next_i;
                        if done {
                            self.expect = Expect::AfterValue;
                        } else {
                            self.token = Token::Number(state);
                            break;
                        }
                    }
                    b't' => {
                        if bytes[i..].starts_with(b"true") {
                            i += 4;
                            self.expect = Expect::AfterValue;
                        } else if b"true".starts_with(&bytes[i..]) {
                            self.token = Token::Literal { target: b"true", pos: (bytes.len() - i) as u8 };
                            break;
                        } else {
                            return Err(self.err("expected literal", bytes, line_start, i));
                        }
                    }
                    b'f' => {
                        if bytes[i..].starts_with(b"false") {
                            i += 5;
                            self.expect = Expect::AfterValue;
                        } else if b"false".starts_with(&bytes[i..]) {
                            self.token = Token::Literal { target: b"false", pos: (bytes.len() - i) as u8 };
                            break;
                        } else {
                            return Err(self.err("expected literal", bytes, line_start, i));
                        }
                    }
                    b'n' => {
                        if bytes[i..].starts_with(b"null") {
                            i += 4;
                            self.expect = Expect::AfterValue;
                        } else if b"null".starts_with(&bytes[i..]) {
                            self.token = Token::Literal { target: b"null", pos: (bytes.len() - i) as u8 };
                            break;
                        } else {
                            return Err(self.err("expected literal", bytes, line_start, i));
                        }
                    }
                    _ => return Err(self.err("expected value", bytes, line_start, i)),
                },
                Expect::ObjectFirst | Expect::ObjectKey => {
                    if b == b'"' {
                        i += 1;
                        while i < bytes.len() && STR_PLAIN[bytes[i] as usize] {
                            i += 1;
                        }
                        if i < bytes.len() && bytes[i] == b'"' {
                            i += 1;
                            if i < bytes.len() && bytes[i] == b':' {
                                i += 1;
                                self.expect = Expect::Value;
                            } else {
                                self.expect = Expect::ObjectColon;
                            }
                        } else {
                            let mut mode = StrMode::Normal;
                            i = self.scan_string(bytes, i, &mut mode, line_start)?;
                            if i < bytes.len() && matches!(mode, StrMode::Normal) && bytes[i] == b'"' {
                                i += 1;
                                if i < bytes.len() && bytes[i] == b':' {
                                    i += 1;
                                    self.expect = Expect::Value;
                                } else {
                                    self.expect = Expect::ObjectColon;
                                }
                            } else {
                                self.token = Token::String { is_key: true, mode };
                                break;
                            }
                        }
                    } else if b == b'}' && self.expect == Expect::ObjectFirst {
                        self.depth -= 1;
                        self.expect = Expect::AfterValue;
                        i += 1;
                    } else if self.expect == Expect::ObjectFirst {
                        return Err(self.err("expected object key or `}`", bytes, line_start, i));
                    } else {
                        return Err(self.err("expected object key", bytes, line_start, i));
                    }
                }
                Expect::ObjectColon => {
                    if b == b':' {
                        self.expect = Expect::Value;
                        i += 1;
                    } else {
                        return Err(self.err("expected `:`", bytes, line_start, i));
                    }
                }
                Expect::AfterValue => {
                    if self.depth == 0 {
                        return Err(self.err("trailing characters", bytes, line_start, i));
                    }
                    match (self.stack[self.depth - 1], b) {
                        (Container::Array, b',') => {
                            self.expect = Expect::Value;
                            i += 1;
                        }
                        (Container::Array, b']') => {
                            self.depth -= 1;
                            i += 1;
                        }
                        (Container::Object, b',') => {
                            self.expect = Expect::ObjectKey;
                            i += 1;
                        }
                        (Container::Object, b'}') => {
                            self.depth -= 1;
                            i += 1;
                        }
                        (Container::Array, _) => return Err(self.err("expected `,` or `]`", bytes, line_start, i)),
                        (Container::Object, _) => return Err(self.err("expected `,` or `}`", bytes, line_start, i)),
                    }
                }
            }
        }

        if let Some(start) = line_start {
            self.col_base = 1 + count_utf8_chars(&bytes[start..]);
        } else {
            self.col_base += bytes.len();
        }
        Ok(())
    }

    fn scan_string(
        &self,
        bytes: &[u8],
        mut i: usize,
        mode: &mut StrMode,
        line_start: Option<usize>,
    ) -> FormatResult<usize> {
        while i < bytes.len() {
            match *mode {
                StrMode::Normal => {
                    while i < bytes.len() && STR_PLAIN[bytes[i] as usize] {
                        i += 1;
                    }
                    if i == bytes.len() {
                        return Ok(i);
                    }
                    match bytes[i] {
                        b'"' => return Ok(i),
                        b'\\' => {
                            *mode = StrMode::Escape;
                            i += 1;
                        }
                        _ => return Err(self.err("control character in string", bytes, line_start, i)),
                    }
                }
                StrMode::Escape => {
                    match bytes[i] {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                            *mode = StrMode::Normal;
                        }
                        b'u' => {
                            *mode = StrMode::Hex { left: 4, code: 0, expecting_low: false };
                        }
                        _ => return Err(self.err("invalid escape sequence", bytes, line_start, i)),
                    }
                    i += 1;
                }
                StrMode::NeedLowSlash => {
                    if bytes[i] != b'\\' {
                        return Err(self.err("lone leading surrogate in hex escape", bytes, line_start, i));
                    }
                    *mode = StrMode::NeedLowU;
                    i += 1;
                }
                StrMode::NeedLowU => {
                    if bytes[i] != b'u' {
                        return Err(self.err("lone leading surrogate in hex escape", bytes, line_start, i));
                    }
                    *mode = StrMode::Hex { left: 4, code: 0, expecting_low: true };
                    i += 1;
                }
                StrMode::Hex { mut left, mut code, expecting_low } => {
                    while i < bytes.len() && left > 0 {
                        let Some(digit) = hex_val(bytes[i]) else {
                            return Err(self.err("invalid unicode escape", bytes, line_start, i));
                        };
                        code = (code << 4) | digit;
                        left -= 1;
                        i += 1;
                    }
                    if left > 0 {
                        *mode = StrMode::Hex { left, code, expecting_low };
                        return Ok(i);
                    }
                    if expecting_low {
                        if !(0xDC00..=0xDFFF).contains(&code) {
                            return Err(self.err("invalid trailing surrogate in hex escape", bytes, line_start, i - 1));
                        }
                        *mode = StrMode::Normal;
                    } else if (0xD800..=0xDBFF).contains(&code) {
                        *mode = StrMode::NeedLowSlash;
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        return Err(self.err("unexpected trailing surrogate in hex escape", bytes, line_start, i - 1));
                    } else {
                        *mode = StrMode::Normal;
                    }
                }
            }
        }
        Ok(i)
    }

    fn scan_number(
        &self,
        bytes: &[u8],
        mut i: usize,
        state: &mut NumState,
        line_start: Option<usize>,
    ) -> FormatResult<(usize, bool)> {
        while i < bytes.len() {
            let b = bytes[i];
            match *state {
                NumState::Minus => match b {
                    b'0' => {
                        *state = NumState::Zero;
                        i += 1;
                    }
                    b'1'..=b'9' => {
                        *state = NumState::Int;
                        i += 1;
                    }
                    _ => return Err(self.err("invalid number", bytes, line_start, i)),
                },
                NumState::Zero => match b {
                    b'.' => {
                        *state = NumState::Dot;
                        i += 1;
                    }
                    b'e' | b'E' => {
                        *state = NumState::ExpSign;
                        i += 1;
                    }
                    b'0'..=b'9' => return Err(self.err("leading zero in number", bytes, line_start, i)),
                    _ => return Ok((i, true)),
                },
                NumState::Int => {
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == bytes.len() {
                        return Ok((i, false));
                    }
                    match bytes[i] {
                        b'.' => {
                            *state = NumState::Dot;
                            i += 1;
                        }
                        b'e' | b'E' => {
                            *state = NumState::ExpSign;
                            i += 1;
                        }
                        _ => return Ok((i, true)),
                    }
                }
                NumState::Dot => {
                    if b.is_ascii_digit() {
                        *state = NumState::Frac;
                        i += 1;
                    } else {
                        return Err(self.err("invalid number", bytes, line_start, i));
                    }
                }
                NumState::Frac => {
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == bytes.len() {
                        return Ok((i, false));
                    }
                    match bytes[i] {
                        b'e' | b'E' => {
                            *state = NumState::ExpSign;
                            i += 1;
                        }
                        _ => return Ok((i, true)),
                    }
                }
                NumState::ExpSign => match b {
                    b'+' | b'-' => {
                        *state = NumState::ExpFirst;
                        i += 1;
                    }
                    b'0'..=b'9' => {
                        *state = NumState::Exp;
                        i += 1;
                    }
                    _ => return Err(self.err("invalid number", bytes, line_start, i)),
                },
                NumState::ExpFirst => {
                    if b.is_ascii_digit() {
                        *state = NumState::Exp;
                        i += 1;
                    } else {
                        return Err(self.err("invalid number", bytes, line_start, i));
                    }
                }
                NumState::Exp => {
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    return Ok((i, i < bytes.len()));
                }
            }
        }
        Ok((i, false))
    }

    fn finish(mut self) -> FormatResult<bool> {
        match self.token {
            Token::None => {}
            Token::Number(NumState::Zero | NumState::Int | NumState::Frac | NumState::Exp) => {
                self.expect = Expect::AfterValue;
            }
            Token::Number(_) => return Err(Diagnostic::at("unexpected end of number", self.line, self.col_base)),
            Token::String { .. } | Token::Literal { .. } => {
                return Err(Diagnostic::at("EOF while parsing a value", self.line, self.col_base));
            }
        }
        if self.depth == 0 && self.expect == Expect::AfterValue {
            Ok(self.saw_space)
        } else {
            Err(Diagnostic::at("EOF while parsing a value", self.line, self.col_base))
        }
    }
}

fn hex_val(b: u8) -> Option<u16> {
    match b {
        b'0'..=b'9' => Some(u16::from(b - b'0')),
        b'a'..=b'f' => Some(u16::from(b - b'a' + 10)),
        b'A'..=b'F' => Some(u16::from(b - b'A' + 10)),
        _ => None,
    }
}

fn count_utf8_chars(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| (b & 0xC0) != 0x80).count()
}

fn validate_chunks_inner<'a>(chunks: impl Iterator<Item = &'a str>) -> FormatResult<bool> {
    let mut v = Validator::new();
    for chunk in chunks {
        v.feed(chunk)?;
    }
    v.finish()
}

pub fn validate(text: &str) -> FormatResult<()> {
    validate_chunks_inner(std::iter::once(text)).map(|_| ())
}

pub fn validate_buffer(buffer: &Buffer) -> FormatResult<()> {
    validate_chunks(buffer.chunks())
}

/// Validates JSON supplied as borrowed chunks without joining them into a `String`.
pub(crate) fn validate_chunks<'a>(chunks: impl Iterator<Item = &'a str>) -> FormatResult<()> {
    validate_chunks_inner(chunks).map(|_| ())
}

/// Validates, then writes `text` indented with two spaces and a final newline.
pub fn pretty_to(text: &str, out: &mut dyn Write) -> FormatResult<()> {
    validate(text)?;
    let cap = text.len().saturating_mul(2).min(STAGE + 4096);
    print_pretty_chunks(std::iter::once(text), cap, out).map_err(write_failed)
}

/// Validates, then writes `text` with all insignificant whitespace removed.
pub fn minify_to(text: &str, out: &mut dyn Write) -> FormatResult<()> {
    let saw_space = validate_chunks_inner(std::iter::once(text))?;
    if !saw_space {
        return out.write_str(text).map_err(write_failed);
    }
    print_minify_chunks(std::iter::once(text), text.len().min(STAGE + 4096), out).map_err(write_failed)
}

/// Validates and pretty-prints `buffer` directly from its rope chunks (zero whole-text copy).
pub fn pretty_buffer_to(buffer: &Buffer, out: &mut dyn Write) -> FormatResult<()> {
    validate_buffer(buffer)?;
    let cap = buffer.len().saturating_mul(2).min(STAGE + 4096);
    print_pretty_chunks(buffer.chunks(), cap, out).map_err(write_failed)
}

/// Validates and minifies `buffer` directly from its rope chunks (zero whole-text copy).
pub fn minify_buffer_to(buffer: &Buffer, out: &mut dyn Write) -> FormatResult<()> {
    let saw_space = validate_chunks_inner(buffer.chunks())?;
    let cap = buffer.len().min(STAGE + 4096);
    if !saw_space {
        return copy_staged(buffer.chunks(), cap, out).map_err(write_failed);
    }
    print_minify_chunks(buffer.chunks(), cap, out).map_err(write_failed)
}

/// Validates and minifies borrowed JSON chunks reusing a caller-owned staging buffer.
pub(crate) fn minify_chunks_with_stage<'a, I, F>(
    make_chunks: F,
    stage_buf: &mut String,
    out: &mut dyn Write,
) -> FormatResult<()>
where
    I: Iterator<Item = &'a str>,
    F: Fn() -> I,
{
    let saw_space = validate_chunks_inner(make_chunks())?;
    if !saw_space {
        return copy_staged_with_buf(make_chunks(), stage_buf, out).map_err(write_failed);
    }
    print_minify_chunks_with_buf(make_chunks(), stage_buf, out).map_err(write_failed)
}

/// Copies chunks straight through a caller-owned staging buffer when no whitespace needs stripping.
fn copy_staged_with_buf<'a>(
    chunks: impl Iterator<Item = &'a str>,
    buf: &mut String,
    out: &mut dyn Write,
) -> fmt::Result {
    let mut chunks = chunks;
    let Some(first) = chunks.next() else {
        return Ok(());
    };
    let Some(second) = chunks.next() else {
        return out.write_str(first);
    };
    buf.clear();
    let mut st = StageRef { out, buf };
    st.push(first)?;
    st.push(second)?;
    for chunk in chunks {
        st.push(chunk)?;
    }
    st.flush()
}

struct StageRef<'a> {
    out: &'a mut dyn Write,
    buf: &'a mut String,
}

impl StageRef<'_> {
    fn push(&mut self, s: &str) -> fmt::Result {
        if self.buf.is_empty() && s.len() >= STAGE {
            return self.out.write_str(s);
        }
        self.buf.push_str(s);
        if self.buf.len() >= STAGE {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> fmt::Result {
        if !self.buf.is_empty() {
            self.out.write_str(self.buf)?;
            self.buf.clear();
        }
        Ok(())
    }
}

fn print_minify_chunks_with_buf<'a>(
    chunks: impl Iterator<Item = &'a str>,
    buf: &mut String,
    out: &mut dyn Write,
) -> fmt::Result {
    buf.clear();
    let mut st = StageRef { out, buf };
    let mut in_string = false;
    let mut escape_next = false;

    for chunk in chunks {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if !in_string {
                while i < bytes.len() && is_space(bytes[i]) {
                    i += 1;
                }
                if i == bytes.len() {
                    break;
                }
            }
            let run_start = i;
            while i < bytes.len() {
                if in_string {
                    if escape_next {
                        escape_next = false;
                        i += 1;
                    }
                    i = scan_string_piece(bytes, i, &mut in_string, &mut escape_next);
                } else {
                    while i < bytes.len() && MINIFY_COPY[bytes[i] as usize] {
                        i += 1;
                    }
                    if i >= bytes.len() || bytes[i] != b'"' {
                        break;
                    }
                    in_string = true;
                    i = scan_string_piece(bytes, i + 1, &mut in_string, &mut escape_next);
                }
            }
            st.push(&chunk[run_start..i])?;
        }
    }
    st.flush()
}

/// Collects staged output and flushes it to the sink in large pieces.
struct Stage<'a> {
    out: &'a mut dyn Write,
    buf: String,
}

impl<'a> Stage<'a> {
    fn new(out: &'a mut dyn Write, cap: usize) -> Self {
        Self { out, buf: String::with_capacity(cap) }
    }

    fn push(&mut self, s: &str) -> fmt::Result {
        if self.buf.is_empty() && s.len() >= STAGE {
            return self.out.write_str(s);
        }
        self.buf.push_str(s);
        if self.buf.len() >= STAGE {
            self.flush()?;
        }
        Ok(())
    }

    fn newline(&mut self, depth: usize) -> fmt::Result {
        let spaces = depth * 2;
        if spaces <= 64 {
            self.buf.push_str(&INDENT_SLICE[..1 + spaces]);
        } else {
            self.buf.push_str(INDENT_SLICE);
            let mut rem = spaces - 64;
            while rem >= 64 {
                self.buf.push_str(&INDENT_SLICE[1..]);
                rem -= 64;
            }
            if rem > 0 {
                self.buf.push_str(&INDENT_SLICE[1..1 + rem]);
            }
        }
        if self.buf.len() >= STAGE {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> fmt::Result {
        if !self.buf.is_empty() {
            self.out.write_str(&self.buf)?;
            self.buf.clear();
        }
        Ok(())
    }
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn scan_string_piece(bytes: &[u8], mut i: usize, in_string: &mut bool, escape_next: &mut bool) -> usize {
    loop {
        while i < bytes.len() && PRINT_STR_PLAIN[bytes[i] as usize] {
            i += 1;
        }
        if i >= bytes.len() {
            return i;
        }
        if bytes[i] == b'"' {
            *in_string = false;
            return i + 1;
        }
        // bytes[i] == b'\\'
        if i + 1 < bytes.len() {
            i += 2;
        } else {
            *escape_next = true;
            return i + 1;
        }
    }
}

/// Copies chunks straight through a staging buffer when no whitespace needs stripping.
fn copy_staged<'a>(chunks: impl Iterator<Item = &'a str>, cap: usize, out: &mut dyn Write) -> fmt::Result {
    let mut chunks = chunks;
    let Some(first) = chunks.next() else {
        return Ok(());
    };
    let Some(second) = chunks.next() else {
        return out.write_str(first);
    };
    let mut st = Stage::new(out, cap);
    st.push(first)?;
    st.push(second)?;
    for chunk in chunks {
        st.push(chunk)?;
    }
    st.flush()
}

/// Streams minified JSON across arbitrary UTF-8 chunk boundaries by bulk-copying non-whitespace runs.
fn print_minify_chunks<'a>(chunks: impl Iterator<Item = &'a str>, cap: usize, out: &mut dyn Write) -> fmt::Result {
    let mut st = Stage::new(out, cap);
    let mut in_string = false;
    let mut escape_next = false;

    for chunk in chunks {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if !in_string {
                while i < bytes.len() && is_space(bytes[i]) {
                    i += 1;
                }
                if i == bytes.len() {
                    break;
                }
            }
            let run_start = i;
            while i < bytes.len() {
                if in_string {
                    if escape_next {
                        escape_next = false;
                        i += 1;
                    }
                    i = scan_string_piece(bytes, i, &mut in_string, &mut escape_next);
                } else {
                    while i < bytes.len() && MINIFY_COPY[bytes[i] as usize] {
                        i += 1;
                    }
                    if i >= bytes.len() || bytes[i] != b'"' {
                        break;
                    }
                    in_string = true;
                    i = scan_string_piece(bytes, i + 1, &mut in_string, &mut escape_next);
                }
            }
            st.push(&chunk[run_start..i])?;
        }
    }
    st.flush()
}

/// Streams pretty-printed JSON across arbitrary UTF-8 chunk boundaries.
fn print_pretty_chunks<'a>(chunks: impl Iterator<Item = &'a str>, cap: usize, out: &mut dyn Write) -> fmt::Result {
    let mut st = Stage::new(out, cap);
    let mut depth = 0usize;
    let mut just_opened = false;
    let mut in_string = false;
    let mut escape_next = false;
    let mut in_atom = false;

    for chunk in chunks {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if in_string {
                let start = i;
                if escape_next {
                    escape_next = false;
                    i += 1;
                }
                i = scan_string_piece(bytes, i, &mut in_string, &mut escape_next);
                st.push(&chunk[start..i])?;
                continue;
            }
            let b = bytes[i];
            if b <= b' ' && is_space(b) {
                in_atom = false;
                while i < bytes.len() && is_space(bytes[i]) {
                    i += 1;
                }
                continue;
            }
            match b {
                b'"' => {
                    in_atom = false;
                    if std::mem::take(&mut just_opened) {
                        st.newline(depth)?;
                    }
                    in_string = true;
                    let start = i;
                    i = scan_string_piece(bytes, i + 1, &mut in_string, &mut escape_next);
                    st.push(&chunk[start..i])?;
                }
                b'{' | b'[' => {
                    in_atom = false;
                    if std::mem::take(&mut just_opened) {
                        st.newline(depth)?;
                    }
                    st.buf.push(b as char);
                    depth += 1;
                    just_opened = true;
                    i += 1;
                }
                b'}' | b']' => {
                    in_atom = false;
                    depth = depth.saturating_sub(1);
                    if just_opened {
                        just_opened = false; // empty container stays `{}` / `[]`
                    } else {
                        st.newline(depth)?;
                    }
                    st.buf.push(b as char);
                    if st.buf.len() >= STAGE {
                        st.flush()?;
                    }
                    i += 1;
                }
                b',' => {
                    in_atom = false;
                    st.buf.push(',');
                    st.newline(depth)?;
                    i += 1;
                }
                b':' => {
                    in_atom = false;
                    st.buf.push_str(": ");
                    i += 1;
                }
                _ => {
                    if !in_atom {
                        if std::mem::take(&mut just_opened) {
                            st.newline(depth)?;
                        }
                        in_atom = true;
                    }
                    let start = i;
                    while i < bytes.len() && ATOM_BYTE[bytes[i] as usize] {
                        i += 1;
                    }
                    if i < bytes.len() {
                        in_atom = false;
                    }
                    st.push(&chunk[start..i])?;
                }
            }
        }
    }
    st.buf.push('\n');
    st.flush()
}

#[cfg(test)]
fn print_chunks<'a>(chunks: impl Iterator<Item = &'a str>, pretty: bool, out: &mut dyn Write) -> fmt::Result {
    if pretty {
        print_pretty_chunks(chunks, STAGE + 4096, out)
    } else {
        print_minify_chunks(chunks, STAGE + 4096, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn pretty(text: &str) -> String {
        let mut s = String::new();
        pretty_to(text, &mut s).unwrap();
        s
    }

    fn mini(text: &str) -> String {
        let mut s = String::new();
        minify_to(text, &mut s).unwrap();
        s
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    fn random_value(rng: &mut Rng, depth: usize) -> Value {
        match if depth > 4 { rng.below(5) } else { rng.below(8) } {
            0 => Value::Null,
            1 => Value::Bool(rng.below(2) == 0),
            2 => json!(rng.below(1_000_000) as i64 - 500_000),
            3 => json!((rng.below(10_000) as f64) / 7.0),
            4 => json!(["", "plain", "quote\" back\\slash", "tab\t nl\n", "é日本😀", "{[,:]}"][rng.below(6)]),
            5 | 6 => Value::Array((0..rng.below(5)).map(|_| random_value(rng, depth + 1)).collect()),
            _ => Value::Object((0..rng.below(5)).map(|i| (format!("k{i}é"), random_value(rng, depth + 1))).collect()),
        }
    }

    #[test]
    fn matches_serde_json_exactly_on_random_documents() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF1);
        for _ in 0..300 {
            let value = random_value(&mut rng, 0);
            let compact = serde_json::to_string(&value).unwrap();
            let expected_pretty = serde_json::to_string_pretty(&value).unwrap() + "\n";
            assert_eq!(pretty(&compact), expected_pretty, "{compact}");
            assert_eq!(mini(&expected_pretty), compact);
            // Reformatting from any whitespace layout converges to the same output.
            assert_eq!(pretty(&expected_pretty), expected_pretty);
            assert_eq!(mini(&compact), compact);
        }
    }

    #[test]
    fn preserves_numbers_escapes_key_order_and_duplicates_exactly() {
        let src = r#"{ "b" : 1e5, "a":12345678901234567890123, "dup":1, "dup":2, "u":"é\n", "f":0.10, "neg":-0.0, "E":1E+2 }"#;
        assert_eq!(
            mini(src),
            r#"{"b":1e5,"a":12345678901234567890123,"dup":1,"dup":2,"u":"é\n","f":0.10,"neg":-0.0,"E":1E+2}"#
        );
        assert!(pretty(src).contains("  \"b\": 1e5,\n"));
    }

    #[test]
    fn empty_containers_and_scalars() {
        assert_eq!(pretty("{}"), "{}\n");
        assert_eq!(pretty("[ ]"), "[]\n");
        assert_eq!(pretty(r#"{"a":[],"b":{}}"#), "{\n  \"a\": [],\n  \"b\": {}\n}\n");
        assert_eq!(pretty(" 42 "), "42\n");
        assert_eq!(pretty(r#""x""#), "\"x\"\n");
        assert_eq!(mini("[ [ ] , { } ]"), "[[],{}]");
        assert_eq!(pretty("true"), "true\n");
    }

    #[test]
    fn strings_containing_structural_characters_are_untouched() {
        let src = r#"["a,b", "c:d", "{e}", "[f]", "g\"h", "tab\\"]"#;
        assert_eq!(mini(src), r#"["a,b","c:d","{e}","[f]","g\"h","tab\\"]"#);
    }

    #[test]
    fn errors_report_line_and_column_and_leave_the_sink_untouched() {
        let mut out = String::from("untouched");
        let err = pretty_to("{\n  \"a\": ,\n}", &mut out).unwrap_err();
        assert_eq!(err.pos.map(|p| p.line), Some(2));
        assert_eq!(out, "untouched");
        for bad in ["", "   ", "{", "[1,]", "{\"a\":1} extra", "nul", "[1 2]", "'x'"] {
            assert!(validate(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn deeply_nested_documents_work_within_serde_limits() {
        let deep = format!("{}1{}", "[".repeat(100), "]".repeat(100));
        assert_eq!(mini(&pretty(&deep)), deep);
    }

    #[test]
    fn output_is_staged_in_large_pieces_not_per_token() {
        struct CountingSink(usize, usize);
        impl Write for CountingSink {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                self.0 += 1;
                self.1 += s.len();
                Ok(())
            }
        }
        let big = format!("[{}0]", "1,".repeat(200_000));
        let mut sink = CountingSink(0, 0);
        minify_to(&big, &mut sink).unwrap();
        assert_eq!(sink.1, big.len());
        assert!(sink.0 < 40, "{} writes for {} bytes", sink.0, sink.1);
    }

    #[test]
    fn buffer_streaming_matches_string_streaming_across_tiny_chunk_boundaries() {
        let mut rng = Rng(0xDEAD_BEEF_CAFE_BABEu64);
        let hand_crafted = [
            "{}",
            "[\n]",
            r#"{"a":"\"\\\"\\","b":12345.678e-9,"c":true,"d":null,"e":[1,2,3]}"#,
            r#"{"u":"é日本😀\u0061","nested":{"empty":{},"arr":[]}}"#,
        ];
        for src in hand_crafted {
            let expected_pretty = pretty(src);
            let expected_mini = mini(src);
            let buf = Buffer::from_text(src);
            let (mut bp, mut bm) = (String::new(), String::new());
            pretty_buffer_to(&buf, &mut bp).unwrap();
            minify_buffer_to(&buf, &mut bm).unwrap();
            assert_eq!(bp, expected_pretty);
            assert_eq!(bm, expected_mini);

            // Split cleanly at every char step of 1 and 3 chars to stress every boundary transition.
            for step in [1usize, 2, 3, 7] {
                let chars: Vec<char> = src.chars().collect();
                let pieces: Vec<String> = chars.chunks(step).map(|c| c.iter().collect()).collect();
                let mut sp = String::new();
                let mut sm = String::new();
                print_chunks(pieces.iter().map(String::as_str), true, &mut sp).unwrap();
                print_chunks(pieces.iter().map(String::as_str), false, &mut sm).unwrap();
                assert_eq!(sp, expected_pretty, "step={step} src={src}");
                assert_eq!(sm, expected_mini, "step={step} src={src}");
            }
        }
        for _ in 0..80 {
            let v = random_value(&mut rng, 0);
            let raw = serde_json::to_string_pretty(&v).unwrap();
            let buf = Buffer::from_text(&raw);
            let (mut bp, mut bm) = (String::new(), String::new());
            pretty_buffer_to(&buf, &mut bp).unwrap();
            minify_buffer_to(&buf, &mut bm).unwrap();
            assert_eq!(bp, pretty(&raw));
            assert_eq!(bm, mini(&raw));
        }
        assert!(validate_buffer(&Buffer::from_text("{\n  \"a\": ,\n}")).unwrap_err().pos.map(|p| p.line) == Some(2));
    }

    #[test]
    fn rfc8259_validator_accepts_and_rejects_edge_cases_including_1_byte_chunks() {
        let valid = [
            "0",
            "-0",
            "0.0",
            "-0.0",
            "1e5",
            "1E+05",
            "1e-05",
            "123456789012345678901234567890",
            "1e999",
            "true",
            "false",
            "null",
            r#""\u0041\b\f\n\r\t\"\\\/""#,
            r#""\uD83D\uDE00""#,
            "\"\x7F\"",
            " \t\r\n{\"a\" : [ true , false , null , -0.25e+2 ] }\r\n",
        ];
        for src in valid {
            assert!(validate(src).is_ok(), "should accept {src:?}");
            // Validate across 1-char chunk splits to exercise every resume path.
            let pieces: Vec<String> = src.chars().map(|c| c.to_string()).collect();
            assert!(validate_chunks(pieces.iter().map(String::as_str)).is_ok(), "1-char chunks failed for {src:?}");
        }

        let invalid = [
            "",
            " \t\r\n",
            "\x0B1",
            "\x0C1",
            "\u{FEFF}1",
            "\u{00A0}1",
            "+1",
            "01",
            "-01",
            "00",
            ".5",
            "-.5",
            "1.",
            "1e",
            "1E",
            "1e+",
            "1e-",
            "-",
            "1.2.3",
            "1e2e3",
            "NaN",
            "Infinity",
            "\"unterminated",
            "\"raw\nnewline\"",
            "\"raw\ttab\"",
            "\"raw\x00nul\"",
            "\"raw\x1Fctl\"",
            r#""\a""#,
            r#""\'""#,
            r#""\x20""#,
            r#""\u123""#,
            r#""\u123G""#,
            r#""\uD800""#,
            r#""\uD800a""#,
            r#""\uD800\n""#,
            r#""\uD800\u0041""#,
            r#""\uD800\uD800""#,
            r#""\uDC00""#,
            "{]",
            "[}",
            "[1,]",
            r#"{"a":1,}"#,
            "[,]",
            "{,}",
            "[1 2]",
            r#"{"a":1 "b":2}"#,
            r#"{"a" 1}"#,
            r#"{"a":}"#,
            "{1:2}",
            "1 2",
            "{} {}",
            "truefalse",
            "tru",
            "fals",
            "nul",
        ];
        for src in invalid {
            assert!(validate(src).is_err(), "should reject {src:?}");
            let pieces: Vec<String> = src.chars().map(|c| c.to_string()).collect();
            assert!(validate_chunks(pieces.iter().map(String::as_str)).is_err(), "1-char chunks accepted {src:?}");
        }

        // Nesting limit: 128 levels accepted, 129 rejected.
        let at_limit = format!("{}0{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        let over_limit = format!("{}0{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(validate(&at_limit).is_ok());
        assert!(validate(&over_limit).is_err());

        // Error line and column stay accurate across chunk boundaries.
        let bad = "{\n  \"ok\": true,\n  \"bad\": 01\n}";
        let err = validate(bad).unwrap_err();
        assert_eq!(err.pos.map(|p| (p.line, p.col)), Some((3, 11)));
        let pieces: Vec<String> = bad.chars().map(|c| c.to_string()).collect();
        let chunk_err = validate_chunks(pieces.iter().map(String::as_str)).unwrap_err();
        assert_eq!(chunk_err.pos, err.pos);
    }

    #[test]
    fn already_minified_inputs_preserve_exact_bytes_including_spaces_in_strings() {
        let src = r#"{"msg":"hello   world\t\n","arr":[1,2,{"k":"a b"}]}"#;
        assert_eq!(mini(src), src);
        let buf = Buffer::from_text(src);
        let mut out = String::new();
        minify_buffer_to(&buf, &mut out).unwrap();
        assert_eq!(out, src);

        // Also check staging when whitespace IS stripped from a large document.
        struct CountingSink(usize, usize);
        impl Write for CountingSink {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                self.0 += 1;
                self.1 += s.len();
                Ok(())
            }
        }
        let spaced = format!("[ {} 0 ]", "1, ".repeat(100_000));
        let mut sink = CountingSink(0, 0);
        minify_to(&spaced, &mut sink).unwrap();
        assert_eq!(sink.1, 200_003);
        assert!(sink.0 < 20, "expected staged writes, got {}", sink.0);
    }
}
