//! JSON with comments and trailing commas (`.jsonc`, not JSON5). Previews parse a bounded copy where comments and
//! trailing commas are blanked; formatting preserves the original source, including comment contents.

use crate::{write_failed, Diagnostic, Format, FormatLimits, FormatResult, Preview};
use std::fmt::Write;

pub struct Jsonc;

/// Replaces comments and trailing commas with spaces (newlines kept) so error positions match the source.
pub fn blank_extras(text: &str) -> Result<String, Diagnostic> {
    if text.len() > 5 * 1024 * 1024 {
        return Err(Diagnostic::new("JSONC exceeds the parsing budget"));
    }
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let (mut i, mut in_str) = (0, false);
    let mut has_item = false;
    let mut last_comma: Option<usize> = None;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 1;
            } else if c == b'"' {
                in_str = false;
                has_item = true;
            }
        } else if c == b'"' {
            in_str = true;
            last_comma = None;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            loop {
                match (b.get(i), b.get(i + 1)) {
                    (Some(b'*'), Some(b'/')) => break,
                    (Some(_), _) => i += 1,
                    (None, _) => return Err(Diagnostic::at_offset("unterminated block comment", text, start)),
                }
            }
            i += 2;
            for o in out.iter_mut().take(i).skip(start) {
                if *o != b'\n' {
                    *o = b' ';
                }
            }
            continue;
        } else if c == b'{' || c == b'[' {
            has_item = false;
            last_comma = None;
        } else if c == b',' {
            if has_item {
                last_comma = Some(i);
                has_item = false;
            } else {
                last_comma = None;
            }
        } else if c == b'}' || c == b']' {
            if let Some(at) = last_comma.take() {
                out[at] = b' ';
            }
            has_item = true;
        } else if !c.is_ascii_whitespace() {
            last_comma = None;
            has_item = true;
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| Diagnostic::new("invalid UTF-8"))
}

impl Format for Jsonc {
    fn id(&self) -> &str {
        "jsonc"
    }
    fn name(&self) -> &str {
        "JSON with Comments"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["jsonc"])
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        self.validate(text)?;
        out.write_str(text).map_err(write_failed)
    }
    fn validate(&self, text: &str) -> FormatResult<()> {
        crate::json_stream::validate(&blank_extras(text)?)
    }
    fn preview(&self, text: &str) -> FormatResult<Preview> {
        if text.len() > self.limits().max_preview_bytes {
            return Err(Diagnostic::new("JSONC preview exceeds the byte budget"));
        }
        crate::json::Json.preview(&blank_extras(text)?)
    }
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 5 * 1024 * 1024, ..FormatLimits::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "{\n  // c\n  \"a\": 1, /* b */\n  \"u\": \"//x\",\n}\n";

    #[test]
    fn comments_and_trailing_commas_are_accepted_and_kept() {
        assert!(Jsonc.validate(SRC).is_ok());
        let Preview::Tree(v) = Jsonc.preview(SRC).unwrap() else { panic!() };
        assert_eq!(v["a"], 1);
        assert_eq!(v["u"], "//x", "comment markers inside strings survive");
        assert_eq!(Jsonc.format(SRC).unwrap(), SRC);
        assert!(!Jsonc.matches_extension("json5"));
    }

    #[test]
    fn errors_keep_their_line_and_unterminated_comments_are_reported() {
        assert_eq!(Jsonc.validate("{\n // c\n \"a\": ,\n}").unwrap_err().pos.unwrap().line, 4);
        assert!(Jsonc.validate("{ /* x").unwrap_err().message.contains("unterminated"));
        for bad in ["[1,,]", "[,]", "{,}", "[ , ]", "[1, [,]]", "{\"a\": ,}"] {
            assert!(Jsonc.validate(bad).is_err(), "{bad}");
            assert!(Jsonc.preview(bad).is_err(), "{bad}");
        }
        assert!(Jsonc.validate("[1, [2,],]").is_ok());
    }

    #[test]
    fn blanking_preserves_length_and_lines() {
        let out = blank_extras(SRC).unwrap();
        assert_eq!(out.len(), SRC.len());
        assert_eq!(out.matches('\n').count(), SRC.matches('\n').count());
    }
}
