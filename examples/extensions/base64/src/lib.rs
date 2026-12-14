//! Example extension: Base64 encode/decode (standard, URL-safe, JWT inspection) with line-wrap & URL-pad settings.

use drin_ext::{CommandResult, Context, Error, Extension, Settings};
use std::fmt::Write as _;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const INVALID: u8 = 0xFF;

const DECODE_LUT: [u8; 128] = {
    let mut lut = [INVALID; 128];
    let mut i = 0;
    while i < 64 {
        lut[ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    lut[b'-' as usize] = 62;
    lut[b'_' as usize] = 63;
    lut
};

#[derive(Default)]
pub struct Base64 {
    wrap: usize,
    url_pad: bool,
}

fn encode_impl(data: &[u8], alphabet: &[u8; 64], pad: bool, wrap: usize) -> String {
    let raw_len = if pad {
        data.len().div_ceil(3) * 4
    } else {
        (data.len() / 3) * 4
            + match data.len() % 3 {
                0 => 0,
                1 => 2,
                _ => 3,
            }
    };
    let newlines = if wrap > 0 && raw_len > wrap { (raw_len - 1) / wrap } else { 0 };
    let mut out = String::with_capacity(raw_len + newlines);
    let mut col = 0usize;
    let mut push = |ch: char| {
        if wrap > 0 && col == wrap {
            out.push('\n');
            col = 0;
        }
        out.push(ch);
        col += 1;
    };
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                push(alphabet[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else if pad {
                push('=');
            }
        }
    }
    out
}

pub fn encode(data: &[u8]) -> String {
    encode_impl(data, ALPHABET, true, 0)
}

pub fn encode_url(data: &[u8]) -> String {
    encode_impl(data, URL_ALPHABET, false, 0)
}

pub fn decode(text: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits, mut data_chars, mut padding) = (0u32, 0u32, 0usize, 0usize);
    for (i, c) in text.bytes().enumerate() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            padding += 1;
            continue;
        }
        let v = if c < 128 { DECODE_LUT[c as usize] } else { INVALID };
        if v == INVALID {
            let ch = text[i..].chars().next().unwrap_or('\u{FFFD}');
            return Err(Error::new(format!("`{ch}` at offset {i} is not Base64")));
        }
        if padding > 0 {
            return Err(Error::new("data after padding"));
        }
        data_chars += 1;
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    if padding > 2 {
        return Err(Error::new("too much padding"));
    }
    if data_chars % 4 == 1 {
        return Err(Error::new("invalid Base64 length"));
    }
    if padding > 0 && (data_chars == 0 || (data_chars + padding) % 4 != 0) {
        return Err(Error::new("invalid Base64 padding"));
    }
    if bits > 0 && (acc & ((1 << bits) - 1)) != 0 {
        return Err(Error::new("non-canonical trailing bits"));
    }
    Ok(out)
}

fn hex_summary(bytes: &[u8]) -> String {
    let mut hex = String::new();
    for (i, b) in bytes.iter().take(16).enumerate() {
        if i > 0 {
            hex.push(' ');
        }
        let _ = write!(hex, "{b:02x}");
    }
    let ellipsis = if bytes.len() > 16 { " ..." } else { "" };
    format!("decoded data is binary ({} bytes: {hex}{ellipsis}); nothing replaced", bytes.len())
}

fn decode_jwt(input: &str) -> Result<String, Error> {
    let trimmed = input.trim();
    let mut parts = trimmed.split('.');
    let header_b64 = parts.next().filter(|s| !s.is_empty()).ok_or_else(|| Error::new("not a JWT: missing header"))?;
    let payload_b64 =
        parts.next().filter(|s| !s.is_empty()).ok_or_else(|| Error::new("not a JWT: missing payload"))?;
    let sig_b64 = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err(Error::new("not a JWT: expected 2 or 3 dot-separated segments"));
    }
    let header = String::from_utf8(decode(header_b64)?).map_err(|_| Error::new("JWT header is not UTF-8"))?;
    let payload = String::from_utf8(decode(payload_b64)?).map_err(|_| Error::new("JWT payload is not UTF-8"))?;
    Ok(format!("Header:\n{header}\n\nPayload:\n{payload}\n\nSignature: {} chars", sig_b64.len()))
}

impl Extension for Base64 {
    fn activate(&mut self, settings: &Settings, _cx: &mut Context) -> Result<(), Error> {
        self.wrap = settings.int("wrap").unwrap_or(0).clamp(0, 1000) as usize;
        self.url_pad = settings.bool("url_pad").unwrap_or(false);
        Ok(())
    }

    fn command(&mut self, id: &str, input: &str, cx: &mut Context) -> CommandResult {
        match id {
            "encode" => {
                drin_ext::log!(cx, "encoding {} bytes", input.len());
                CommandResult::Replace(encode_impl(input.as_bytes(), ALPHABET, true, self.wrap))
            }
            "encode-url" => {
                drin_ext::log!(cx, "encoding {} bytes (url-safe)", input.len());
                CommandResult::Replace(encode_impl(input.as_bytes(), URL_ALPHABET, self.url_pad, self.wrap))
            }
            "decode" | "decode-url" => match decode(input) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => CommandResult::Replace(text),
                    Err(e) => CommandResult::Message(hex_summary(e.as_bytes())),
                },
                Err(e) => CommandResult::Error(e),
            },
            "decode-jwt" => match decode_jwt(input) {
                Ok(out) => CommandResult::Replace(out),
                Err(e) => CommandResult::Error(e),
            },
            other => CommandResult::Error(Error::new(format!("unknown command `{other}`"))),
        }
    }
}

drin_ext::export!(Base64);

#[cfg(test)]
mod tests {
    use super::*;
    use drin_ext::{testing, Json};

    #[test]
    fn round_trips_rfc4648_vectors() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(encode(plain.as_bytes()), coded);
            assert_eq!(decode(coded).unwrap(), plain.as_bytes());
        }
        assert!(decode("Zm9v!").is_err());
        assert!(decode("Zg==Zg").is_err());
    }

    #[test]
    fn rejects_invalid_length_padding_and_trailing_bits() {
        for bad in ["A", "Zm9vA", "=", "==", "===", "====", "Zg=", "Zm8==", "Zm9v=", "Zh==", "Zm9="] {
            assert!(decode(bad).is_err(), "expected error for `{bad}`");
        }
        assert_eq!(decode("Zg").unwrap(), b"f");
        assert_eq!(decode("Zm8").unwrap(), b"fo");
    }

    #[test]
    fn supports_url_safe_and_utf8_error_reporting() {
        let bytes = [0xfb, 0xff, 0xfe];
        assert_eq!(encode(&bytes), "+//+");
        assert_eq!(encode_url(&bytes), "-__-");
        assert_eq!(decode("-__-").unwrap(), bytes);
        assert_eq!(encode_url(b"f"), "Zg");
        assert_eq!(decode("Zg").unwrap(), b"f");

        let err = decode("Zm9v\u{00e9}").unwrap_err();
        assert!(err.message.contains('é'), "expected actual UTF-8 char, got: {}", err.message);
        let err_cjk = decode("日").unwrap_err();
        assert!(err_cjk.message.contains('日'), "expected actual UTF-8 char, got: {}", err_cjk.message);
    }

    #[test]
    fn commands_wrap_url_pad_jwt_and_binary_hex_report() {
        let mut host = testing::host();
        let mut ext = Base64::default();
        let settings = Settings(Json::object([("wrap", Json::from(4))]));
        ext.activate(&settings, &mut host.context()).unwrap();
        assert_eq!(ext.command("encode", "foobar", &mut host.context()), CommandResult::Replace("Zm9v\nYmFy".into()));
        assert_eq!(ext.command("decode", "Zm9v\nYmFy", &mut host.context()), CommandResult::Replace("foobar".into()));
        assert_eq!(ext.command("encode-url", "f", &mut host.context()), CommandResult::Replace("Zg".into()));
        assert_eq!(ext.command("decode-url", "Zg", &mut host.context()), CommandResult::Replace("f".into()));
        let bin = ext.command("decode", "/w==", &mut host.context());
        assert!(matches!(bin, CommandResult::Message(ref m) if m.contains("ff")));
        assert_eq!(host.fake.logs.len(), 2);

        let token = format!("{}.{}.sig", encode_url(br#"{"alg":"HS256"}"#), encode_url(br#"{"sub":"42"}"#));
        let CommandResult::Replace(jwt) = ext.command("decode-jwt", &token, &mut host.context()) else { panic!() };
        assert!(jwt.contains(r#"{"alg":"HS256"}"#) && jwt.contains(r#"{"sub":"42"}"#));
    }
}
