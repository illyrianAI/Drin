//! Decoding/encoding of file bytes (UTF-8, UTF-8 BOM, UTF-16). Decoding borrows when it can and
//! encoding streams, so large files are never copied just to change their byte representation.

use std::{
    borrow::Cow,
    io::{self, Write},
};

const BOM_UTF8: [u8; 3] = [0xEF, 0xBB, 0xBF];
const BOM_UTF16LE: [u8; 2] = [0xFF, 0xFE];
const BOM_UTF16BE: [u8; 2] = [0xFE, 0xFF];
/// Bytes buffered on the stack when transcoding to UTF-16.
const UTF16_BUF: usize = 4096;

/// The result of decoding file bytes.
#[derive(Debug)]
pub struct Decoded<'a> {
    pub text: Cow<'a, str>,
    pub encoding: TextEncoding,
    /// True when some bytes were not valid in the encoding and were replaced by U+FFFD.
    pub lossy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

impl TextEncoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }

    /// Decodes bytes, detecting the encoding by BOM. Borrows from `bytes` when they are valid UTF-8; invalid
    /// sequences become U+FFFD (see [`Self::decode_checked`] to learn whether that happened).
    pub fn decode(bytes: &[u8]) -> (Cow<'_, str>, Self) {
        let d = Self::decode_checked(bytes);
        (d.text, d.encoding)
    }

    /// Like [`Self::decode`], and says whether any byte could not be represented (so writing the text back would
    /// change the file).
    pub fn decode_checked(bytes: &[u8]) -> Decoded<'_> {
        match bytes {
            [0xEF, 0xBB, 0xBF, rest @ ..] => decode_utf8(rest, Self::Utf8Bom),
            [0xFF, 0xFE, rest @ ..] => decode_utf16(rest, u16::from_le_bytes, Self::Utf16Le),
            [0xFE, 0xFF, rest @ ..] => decode_utf16(rest, u16::from_be_bytes, Self::Utf16Be),
            _ => decode_utf8(bytes, Self::Utf8),
        }
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len() + 3);
        // Writing to a `Vec` is infallible, so there is no error to report.
        let _ = self.write_bom(&mut out).and_then(|()| self.write_str(&mut out, text));
        out
    }

    /// Writes the byte-order mark, if this encoding has one.
    pub fn write_bom<W: Write + ?Sized>(self, w: &mut W) -> io::Result<()> {
        match self {
            Self::Utf8 => Ok(()),
            Self::Utf8Bom => w.write_all(&BOM_UTF8),
            Self::Utf16Le => w.write_all(&BOM_UTF16LE),
            Self::Utf16Be => w.write_all(&BOM_UTF16BE),
        }
    }

    /// Writes `text` in this encoding. Call repeatedly for consecutive pieces (pieces must split at char boundaries).
    pub fn write_str<W: Write + ?Sized>(self, w: &mut W, text: &str) -> io::Result<()> {
        match self {
            Self::Utf8 | Self::Utf8Bom => w.write_all(text.as_bytes()),
            Self::Utf16Le => write_utf16(w, text, u16::to_le_bytes),
            Self::Utf16Be => write_utf16(w, text, u16::to_be_bytes),
        }
    }
}

fn decode_utf8(bytes: &[u8], encoding: TextEncoding) -> Decoded<'_> {
    let text = String::from_utf8_lossy(bytes);
    // `from_utf8_lossy` only allocates when something had to be replaced.
    let lossy = matches!(text, Cow::Owned(_));
    Decoded { text, encoding, lossy }
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16, encoding: TextEncoding) -> Decoded<'static> {
    let mut out = String::with_capacity(bytes.len() / 2 + 1);
    let mut lossy = false;
    let (pairs, _) = bytes.as_chunks::<2>();
    let units = pairs.iter().map(|pair| unit(*pair));
    for decoded in char::decode_utf16(units) {
        out.push(decoded.unwrap_or_else(|_| {
            lossy = true;
            char::REPLACEMENT_CHARACTER
        }));
    }
    if bytes.len() % 2 == 1 {
        out.push(char::REPLACEMENT_CHARACTER); // a dangling half code unit
        lossy = true;
    }
    Decoded { text: Cow::Owned(out), encoding, lossy }
}

fn write_utf16<W: Write + ?Sized>(w: &mut W, text: &str, to_bytes: fn(u16) -> [u8; 2]) -> io::Result<()> {
    let mut buf = [0u8; UTF16_BUF];
    let mut len = 0usize;
    for unit in text.encode_utf16() {
        let pair = to_bytes(unit);
        buf[len] = pair[0];
        buf[len + 1] = pair[1];
        len += 2;
        if len == buf.len() {
            w.write_all(&buf)?;
            len = 0;
        }
    }
    if len > 0 {
        w.write_all(&buf[..len])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [TextEncoding; 4] =
        [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be];

    #[test]
    fn roundtrip_all() {
        for enc in ALL {
            let bytes = enc.encode("héllo\n日本😀");
            let (s, detected) = TextEncoding::decode(&bytes);
            assert_eq!((&*s, detected), ("héllo\n日本😀", enc));
        }
    }

    #[test]
    fn utf8_decoding_borrows_instead_of_copying() {
        let bytes = "plain ascii and é".as_bytes();
        assert!(matches!(TextEncoding::decode(bytes).0, Cow::Borrowed(_)));
        let with_bom = TextEncoding::Utf8Bom.encode("x");
        assert!(matches!(TextEncoding::decode(&with_bom).0, Cow::Borrowed(_)), "BOM is skipped without copying");
        assert!(matches!(TextEncoding::decode(&TextEncoding::Utf16Le.encode("x")).0, Cow::Owned(_)));
    }

    #[test]
    fn piecewise_writing_equals_one_shot() {
        let text = "ab😀cd日本".repeat(5000); // longer than the UTF-16 buffer
        for enc in ALL {
            let mut pieces = Vec::new();
            enc.write_bom(&mut pieces).unwrap();
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let mut cut = rest.len().min(777);
                while !rest.is_char_boundary(cut) {
                    cut -= 1;
                }
                enc.write_str(&mut pieces, &rest[..cut]).unwrap();
                rest = &rest[cut..];
            }
            assert_eq!(pieces, enc.encode(&text), "{enc:?}");
        }
    }

    #[test]
    fn utf16_matches_std_encoder() {
        let text = "a😀日";
        let expected: Vec<u8> =
            [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(TextEncoding::Utf16Le.encode(text), expected);
    }

    fn lossy_of(bytes: &[u8]) -> (String, bool) {
        let d = TextEncoding::decode_checked(bytes);
        (d.text.into_owned(), d.lossy)
    }

    #[test]
    fn valid_input_of_every_encoding_is_not_lossy() {
        for enc in ALL {
            let (text, lossy) = lossy_of(&enc.encode("héllo 😀"));
            assert_eq!((text.as_str(), lossy), ("héllo 😀", false), "{enc:?}");
        }
        assert_eq!(lossy_of(b""), (String::new(), false));
    }

    #[test]
    fn invalid_utf8_is_replaced_and_reported() {
        assert_eq!(lossy_of(b"ab\xFFcd"), ("ab\u{FFFD}cd".to_owned(), true));
        assert_eq!(lossy_of(b"\xC3"), ("\u{FFFD}".to_owned(), true), "a truncated sequence");
        assert_eq!(lossy_of(b"\xEF\xBB\xBF\xFE"), ("\u{FFFD}".to_owned(), true), "invalid after a BOM");
    }

    #[test]
    fn utf16_edge_cases_never_panic_and_are_reported() {
        assert_eq!(lossy_of(&[0xFF, 0xFE]), (String::new(), false), "a BOM-only file is empty, not lossy");
        assert_eq!(lossy_of(&[0xFE, 0xFF]), (String::new(), false));
        assert_eq!(lossy_of(&[0xFF, 0xFE, b'a']), ("\u{FFFD}".to_owned(), true), "odd length");
        assert_eq!(lossy_of(&[0xFF, 0xFE, b'a', 0, b'b']), ("a\u{FFFD}".to_owned(), true));
        assert_eq!(lossy_of(&[0xFF, 0xFE, 0x00, 0xD8, b'x', 0]), ("\u{FFFD}x".to_owned(), true), "lone high surrogate");
        assert_eq!(lossy_of(&[0xFF, 0xFE, 0x00, 0xDC]), ("\u{FFFD}".to_owned(), true), "lone low surrogate");
        assert_eq!(lossy_of(&[0xFE, 0xFF, 0xD8, 0x3D, 0xDE, 0x00]), ("😀".to_owned(), false), "BE surrogate pair");
    }

    #[test]
    fn decode_matches_decode_checked() {
        for bytes in [&b"plain"[..], b"\xFFx", &[0xFF, 0xFE, b'a', 0]] {
            let (text, enc) = TextEncoding::decode(bytes);
            let d = TextEncoding::decode_checked(bytes);
            assert_eq!((&*text, enc), (&*d.text, d.encoding));
        }
    }
}
