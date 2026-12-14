//! File bytes → LF-normalised text plus the metadata needed to write it back unchanged.

use crate::{LineEnding, TextEncoding};
use std::borrow::Cow;

#[derive(Debug)]
pub struct DecodedText<'a> {
    /// Text with `\n` line endings; borrowed from the input when no conversion was needed.
    pub text: Cow<'a, str>,
    pub encoding: TextEncoding,
    pub line_ending: LineEnding,
    /// True when invalid bytes were replaced by U+FFFD: writing this text back would change the file.
    pub lossy: bool,
}

pub fn decode_text(bytes: &[u8]) -> DecodedText<'_> {
    let decoded = TextEncoding::decode_checked(bytes);
    let line_ending = LineEnding::detect(&decoded.text);
    DecodedText {
        text: LineEnding::normalize_cow(decoded.text),
        encoding: decoded.encoding,
        line_ending,
        lossy: decoded.lossy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_utf8_lf_is_zero_copy() {
        let bytes = b"one\ntwo\n";
        let d = decode_text(bytes);
        assert!(matches!(d.text, Cow::Borrowed(_)));
        assert_eq!(d.text.as_ptr(), bytes.as_ptr());
        assert_eq!((d.encoding, d.line_ending), (TextEncoding::Utf8, LineEnding::Lf));
    }

    #[test]
    fn crlf_and_utf16_are_normalised() {
        let d = decode_text(b"a\r\nb\r\n");
        assert_eq!((&*d.text, d.line_ending), ("a\nb\n", LineEnding::CrLf));
        let utf16 = TextEncoding::Utf16Be.encode("x\r\ny");
        let d = decode_text(&utf16);
        assert_eq!((&*d.text, d.encoding, d.line_ending), ("x\ny", TextEncoding::Utf16Be, LineEnding::CrLf));
    }
}
