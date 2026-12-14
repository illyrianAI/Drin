//! Line-ending detection and normalisation. In memory text always uses `\n`.

use crate::TextEncoding;
use std::{
    borrow::Cow,
    io::{self, Write},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    pub const PLATFORM: LineEnding = if cfg!(windows) { LineEnding::CrLf } else { LineEnding::Lf };

    pub fn detect(text: &str) -> Self {
        match text.find('\n') {
            Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => LineEnding::CrLf,
            Some(_) => LineEnding::Lf,
            None => Self::PLATFORM,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        }
    }

    /// Converts any CRLF in `text` to `\n`; borrows when there is nothing to convert.
    pub fn normalize(text: &str) -> Cow<'_, str> {
        if text.contains('\r') {
            Cow::Owned(crlf_to_lf(text))
        } else {
            Cow::Borrowed(text)
        }
    }

    /// Like `normalize` but takes ownership, so already-owned text is not copied when it has no CR.
    pub fn normalize_cow(text: Cow<'_, str>) -> Cow<'_, str> {
        match text {
            Cow::Borrowed(s) => Self::normalize(s),
            Cow::Owned(s) if s.contains('\r') => Cow::Owned(crlf_to_lf(&s)),
            owned @ Cow::Owned(_) => owned,
        }
    }

    /// Writes in-memory (`\n`) text to `w` with this line ending and encoding, piece by piece.
    pub fn write_str<W: Write + ?Sized>(self, w: &mut W, encoding: TextEncoding, text: &str) -> io::Result<()> {
        match self {
            LineEnding::Lf => encoding.write_str(w, text),
            LineEnding::CrLf => match encoding {
                TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
                    let mut buf = [0u8; 4096];
                    let mut len = 0usize;
                    let flush = |w: &mut W, buf: &[u8], len: &mut usize| -> io::Result<()> {
                        if *len > 0 {
                            w.write_all(&buf[..*len])?;
                            *len = 0;
                        }
                        Ok(())
                    };
                    for segment in text.split_inclusive('\n') {
                        let (body, crlf) = match segment.strip_suffix('\n') {
                            Some(b) => (b.as_bytes(), true),
                            None => (segment.as_bytes(), false),
                        };
                        let need = body.len() + if crlf { 2 } else { 0 };
                        if need > buf.len() {
                            flush(w, &buf, &mut len)?;
                            w.write_all(body)?;
                            if crlf {
                                w.write_all(b"\r\n")?;
                            }
                        } else {
                            if len + need > buf.len() {
                                flush(w, &buf, &mut len)?;
                            }
                            buf[len..len + body.len()].copy_from_slice(body);
                            len += body.len();
                            if crlf {
                                buf[len] = b'\r';
                                buf[len + 1] = b'\n';
                                len += 2;
                            }
                        }
                    }
                    flush(w, &buf, &mut len)
                }
                TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
                    for segment in text.split_inclusive('\n') {
                        match segment.strip_suffix('\n') {
                            Some(body) => {
                                encoding.write_str(w, body)?;
                                encoding.write_str(w, "\r\n")?;
                            }
                            None => encoding.write_str(w, segment)?,
                        }
                    }
                    Ok(())
                }
            },
        }
    }
}

/// Exact-capacity CRLF → LF (`str::replace` grows by doubling, which transiently needs ~1.5× the text).
fn crlf_to_lf(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, part) in text.split("\r\n").enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_and_convert() {
        assert_eq!(LineEnding::detect("a\r\nb"), LineEnding::CrLf);
        assert_eq!(LineEnding::detect("a\nb"), LineEnding::Lf);
        assert_eq!(LineEnding::normalize("a\r\nb"), "a\nb");
        let mut out = Vec::new();
        LineEnding::CrLf.write_str(&mut out, TextEncoding::Utf8, "a\nb\n").unwrap();
        assert_eq!(out, b"a\r\nb\r\n");
    }

    #[test]
    fn normalize_only_allocates_when_needed() {
        assert!(matches!(LineEnding::normalize("no carriage returns\n"), Cow::Borrowed(_)));
        assert!(matches!(LineEnding::normalize("a\r\nb"), Cow::Owned(_)));
        let owned: Cow<str> = Cow::Owned("already owned\n".to_owned());
        let ptr = owned.as_ptr();
        assert_eq!(LineEnding::normalize_cow(owned).as_ptr(), ptr, "owned text without CR is passed through untouched");
    }
}
