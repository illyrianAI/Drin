//! Sandboxed `.dpx` extension: 22 line, case, slug, JSON escape, and URL transforms.

use drin_ext::{CommandResult, Context, Error, Extension, Settings};
use std::collections::HashSet;
use std::fmt::Write as _;

#[derive(Default)]
pub struct TextTools;

fn detect_eol(text: &str) -> &'static str {
    let mut crlf = 0usize;
    let mut lf = 0usize;
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
    }
    if crlf > 0 && crlf >= lf {
        "\r\n"
    } else {
        "\n"
    }
}

fn split_lines_keep_end(text: &str) -> (Vec<&str>, &'static str, bool) {
    let eol = detect_eol(text);
    let (body, nl) = if let Some(b) = text.strip_suffix("\r\n") {
        (b, true)
    } else if let Some(b) = text.strip_suffix('\n') {
        (b, true)
    } else {
        (text, false)
    };
    let lines = body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    (lines, eol, nl)
}

fn join_lines(lines: &[&str], eol: &str, nl: bool) -> String {
    let mut out = lines.join(eol);
    if nl {
        out.push_str(eol);
    }
    out
}

pub fn sort_lines(text: &str, desc: bool) -> String {
    let (mut lines, eol, nl) = split_lines_keep_end(text);
    lines.sort();
    if desc {
        lines.reverse();
    }
    join_lines(&lines, eol, nl)
}

pub fn dedupe_lines(text: &str) -> String {
    let (lines, eol, nl) = split_lines_keep_end(text);
    let mut seen = HashSet::new();
    let kept: Vec<&str> = lines.into_iter().filter(|l| seen.insert(*l)).collect();
    join_lines(&kept, eol, nl)
}

pub fn reverse_lines(text: &str) -> String {
    let (mut lines, eol, nl) = split_lines_keep_end(text);
    lines.reverse();
    join_lines(&lines, eol, nl)
}

pub fn trim_trailing(text: &str) -> String {
    let (lines, eol, nl) = split_lines_keep_end(text);
    let trimmed: Vec<&str> = lines.into_iter().map(|l| l.trim_end_matches([' ', '\t'])).collect();
    join_lines(&trimmed, eol, nl)
}

pub fn trim_both(text: &str) -> String {
    let (lines, eol, nl) = split_lines_keep_end(text);
    let trimmed: Vec<&str> = lines.into_iter().map(str::trim).collect();
    join_lines(&trimmed, eol, nl)
}

pub fn remove_empty_lines(text: &str) -> String {
    let (lines, eol, nl) = split_lines_keep_end(text);
    let kept: Vec<&str> = lines.into_iter().filter(|l| !l.trim().is_empty()).collect();
    join_lines(&kept, eol, nl && !kept.is_empty())
}

pub fn number_lines(text: &str) -> String {
    let (lines, eol, nl) = split_lines_keep_end(text);
    let width = lines.len().max(1).to_string().len();
    let numbered: Vec<String> =
        lines.iter().enumerate().map(|(i, l)| format!("{:>width$}: {l}", i + 1)).collect();
    let refs: Vec<&str> = numbered.iter().map(String::as_str).collect();
    join_lines(&refs, eol, nl)
}

pub fn join_with_spaces(text: &str) -> String {
    let (lines, _, _) = split_lines_keep_end(text);
    lines.into_iter().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word_start = true;
    let mut prev_alnum = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() {
            if word_start {
                out.extend(c.to_uppercase());
                word_start = false;
            } else {
                out.extend(c.to_lowercase());
            }
            prev_alnum = true;
        } else if matches!(c, '\'' | '\u{2019}') && prev_alnum && chars.peek().is_some_and(|n| n.is_alphanumeric()) {
            out.push(c);
            prev_alnum = false;
        } else {
            out.push(c);
            word_start = true;
            prev_alnum = false;
        }
    }
    out
}

fn split_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let prev = i.checked_sub(1).and_then(|j| chars.get(j).copied());
        let next = chars.get(i + 1).copied();
        let boundary = c.is_uppercase()
            && !cur.is_empty()
            && (prev.is_some_and(char::is_lowercase)
                || prev.is_some_and(char::is_numeric)
                || (prev.is_some_and(char::is_uppercase) && next.is_some_and(char::is_lowercase)));
        if boundary {
            words.push(std::mem::take(&mut cur));
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn cap_first(w: &str) -> String {
    let mut chars = w.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(w.len());
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

pub fn to_snake_case(s: &str) -> String {
    split_words(s).join("_")
}

pub fn to_kebab_case(s: &str) -> String {
    split_words(s).join("-")
}

pub fn to_constant_case(s: &str) -> String {
    split_words(s).into_iter().map(|w| w.to_uppercase()).collect::<Vec<_>>().join("_")
}

pub fn to_pascal_case(s: &str) -> String {
    split_words(s).iter().map(|w| cap_first(w)).collect()
}

pub fn to_camel_case(s: &str) -> String {
    let words = split_words(s);
    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        if i == 0 {
            out.push_str(w);
        } else {
            out.push_str(&cap_first(w));
        }
    }
    out
}

pub fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else {
            dash = true;
        }
    }
    out
}

pub fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

pub fn unescape_json(s: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('b') => out.push('\u{0008}'),
            Some('f') => out.push('\u{000C}'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if hex.len() != 4 {
                    return Err(Error::new("incomplete \\uXXXX escape"));
                }
                let code = u32::from_str_radix(&hex, 16).map_err(|_| Error::new("invalid \\uXXXX hex"))?;
                let ch = char::from_u32(code).ok_or_else(|| Error::new("invalid Unicode scalar"))?;
                out.push(ch);
            }
            Some(other) => return Err(Error::new(format!("unknown escape \\{other}"))),
            None => return Err(Error::new("trailing backslash")),
        }
    }
    Ok(out)
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn url_decode(s: &str) -> Result<String, Error> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(Error::new("incomplete %XX sequence"));
                }
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| Error::new("invalid %XX"))?;
                let val = u8::from_str_radix(hex, 16).map_err(|_| Error::new("invalid %XX hex"))?;
                out.push(val);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| Error::new("decoded URL bytes are not valid UTF-8"))
}

impl Extension for TextTools {
    fn activate(&mut self, _settings: &Settings, _cx: &mut Context) -> Result<(), Error> {
        Ok(())
    }

    fn command(&mut self, id: &str, input: &str, _cx: &mut Context) -> CommandResult {
        let out = match id {
            "sort-asc" => sort_lines(input, false),
            "sort-desc" => sort_lines(input, true),
            "dedupe" => dedupe_lines(input),
            "reverse" => reverse_lines(input),
            "trim" => trim_trailing(input),
            "upper" => input.to_uppercase(),
            "lower" => input.to_lowercase(),
            "title" => title_case(input),
            "snake-case" => to_snake_case(input),
            "kebab-case" => to_kebab_case(input),
            "camel-case" => to_camel_case(input),
            "pascal-case" => to_pascal_case(input),
            "constant-case" => to_constant_case(input),
            "slugify" => slugify(input),
            "trim-lines" => trim_both(input),
            "remove-empty-lines" => remove_empty_lines(input),
            "number-lines" => number_lines(input),
            "join-lines" => join_with_spaces(input),
            "escape-json" => escape_json(input),
            "unescape-json" => match unescape_json(input) {
                Ok(v) => v,
                Err(e) => return CommandResult::Error(e),
            },
            "url-encode" => url_encode(input),
            "url-decode" => match url_decode(input) {
                Ok(v) => v,
                Err(e) => return CommandResult::Error(e),
            },
            other => return CommandResult::Error(Error::new(format!("unknown command `{other}`"))),
        };
        if out == input {
            CommandResult::Message("No changes needed.".into())
        } else {
            CommandResult::Replace(out)
        }
    }
}

drin_ext::export!(TextTools);

#[cfg(test)]
mod tests {
    use super::*;
    use drin_ext::testing;

    #[test]
    fn transforms_lines_and_case() {
        let mut host = testing::host();
        let mut ext = TextTools;
        assert_eq!(
            ext.command("sort-asc", "c\na\nb\n", &mut host.context()),
            CommandResult::Replace("a\nb\nc\n".into())
        );
        assert_eq!(ext.command("sort-desc", "a\nc\nb", &mut host.context()), CommandResult::Replace("c\nb\na".into()));
        assert_eq!(ext.command("dedupe", "a\nb\na\n", &mut host.context()), CommandResult::Replace("a\nb\n".into()));
        assert_eq!(
            ext.command("reverse", "1\n2\n3\n", &mut host.context()),
            CommandResult::Replace("3\n2\n1\n".into())
        );
        assert_eq!(ext.command("trim", "hi  \t\n", &mut host.context()), CommandResult::Replace("hi\n".into()));
        assert_eq!(ext.command("upper", "hello", &mut host.context()), CommandResult::Replace("HELLO".into()));
        assert_eq!(ext.command("lower", "HELLO", &mut host.context()), CommandResult::Replace("hello".into()));
        assert_eq!(
            ext.command("title", "hello_world foo", &mut host.context()),
            CommandResult::Replace("Hello_World Foo".into())
        );
    }

    #[test]
    fn preserves_crlf_across_line_commands() {
        assert_eq!(sort_lines("c\r\na\r\nb\r\n", false), "a\r\nb\r\nc\r\n");
        assert_eq!(sort_lines("b\r\na", false), "a\r\nb");
        assert_eq!(sort_lines("a\r\nc\r\nb", true), "c\r\nb\r\na");
        assert_eq!(reverse_lines("1\r\n2\r\n3\r\n"), "3\r\n2\r\n1\r\n");
        assert_eq!(reverse_lines("1\r\n2\r\n3"), "3\r\n2\r\n1");
        assert_eq!(trim_trailing("hi  \t\r\nbye \r\n"), "hi\r\nbye\r\n");
        assert_eq!(trim_trailing("hi  \r\nbye\t"), "hi\r\nbye");
        assert_eq!(dedupe_lines("a\r\nb\r\na\r\n"), "a\r\nb\r\n");
        assert_eq!(dedupe_lines("a\r\nb\r\na"), "a\r\nb");
    }

    #[test]
    fn title_case_handles_contractions_and_quotes() {
        assert_eq!(title_case("don't stop it's o'clock"), "Don't Stop It's O'clock");
        assert_eq!(title_case("we\u{2019}re here"), "We\u{2019}re Here");
        assert_eq!(title_case("'quoted' rock 'n' roll"), "'Quoted' Rock 'N' Roll");
    }

    #[test]
    fn new_case_json_url_and_line_transforms_work() {
        assert_eq!(to_snake_case("helloWorldHTTP"), "hello_world_http");
        assert_eq!(to_kebab_case("helloWorld"), "hello-world");
        assert_eq!(to_camel_case("hello_world-test"), "helloWorldTest");
        assert_eq!(to_pascal_case("hello_world"), "HelloWorld");
        assert_eq!(to_constant_case("maxRetryCount"), "MAX_RETRY_COUNT");
        assert_eq!(slugify("Hello, World! 2026"), "hello-world-2026");
        assert_eq!(remove_empty_lines("a\n\n  \nb\n"), "a\nb\n");
        assert_eq!(number_lines("a\nb"), "1: a\n2: b");
        assert_eq!(join_with_spaces("  a \n b \n"), "a b");
        let esc = escape_json("a\n\"b\"\\c");
        assert_eq!(esc, r#"a\n\"b\"\\c"#);
        assert_eq!(unescape_json(&esc).unwrap(), "a\n\"b\"\\c");
        let enc = url_encode("hello world/a?b=1");
        assert_eq!(enc, "hello%20world%2Fa%3Fb%3D1");
        assert_eq!(url_decode(&enc).unwrap(), "hello world/a?b=1");
    }

    #[test]
    fn trim_lines_and_full_command_dispatch_work() {
        let mut host = testing::host();
        let mut ext = TextTools;
        assert_eq!(trim_both("  alpha \t\n\t beta  \n"), "alpha\nbeta\n");
        assert_eq!(trim_both("  one \r\n two  "), "one\r\ntwo");
        assert_eq!(
            ext.command("trim-lines", "  hello  \n\t world\t\n", &mut host.context()),
            CommandResult::Replace("hello\nworld\n".into())
        );
        assert_eq!(
            ext.command("remove-empty-lines", "a\n\n  \nb\n", &mut host.context()),
            CommandResult::Replace("a\nb\n".into())
        );
        assert_eq!(
            ext.command("number-lines", "x\ny", &mut host.context()),
            CommandResult::Replace("1: x\n2: y".into())
        );
        assert_eq!(
            ext.command("join-lines", "  a \n b \n", &mut host.context()),
            CommandResult::Replace("a b".into())
        );
        assert_eq!(
            ext.command("snake-case", "helloWorld", &mut host.context()),
            CommandResult::Replace("hello_world".into())
        );
        assert_eq!(
            ext.command("kebab-case", "helloWorld", &mut host.context()),
            CommandResult::Replace("hello-world".into())
        );
        assert_eq!(
            ext.command("camel-case", "hello_world", &mut host.context()),
            CommandResult::Replace("helloWorld".into())
        );
        assert_eq!(
            ext.command("pascal-case", "hello_world", &mut host.context()),
            CommandResult::Replace("HelloWorld".into())
        );
        assert_eq!(
            ext.command("constant-case", "helloWorld", &mut host.context()),
            CommandResult::Replace("HELLO_WORLD".into())
        );
        assert_eq!(
            ext.command("slugify", "Hello, Drin!", &mut host.context()),
            CommandResult::Replace("hello-drin".into())
        );
        assert_eq!(
            ext.command("escape-json", "a\"b\nc", &mut host.context()),
            CommandResult::Replace(r#"a\"b\nc"#.into())
        );
        assert_eq!(
            ext.command("unescape-json", r#"a\"b\nc"#, &mut host.context()),
            CommandResult::Replace("a\"b\nc".into())
        );
        assert_eq!(
            ext.command("url-encode", "a b/c", &mut host.context()),
            CommandResult::Replace("a%20b%2Fc".into())
        );
        assert_eq!(
            ext.command("url-decode", "a%20b%2Fc", &mut host.context()),
            CommandResult::Replace("a b/c".into())
        );

        // No-op returns Message rather than Replace; invalid escapes/URLs & unknown command return Error.
        assert_eq!(
            ext.command("upper", "ALREADY", &mut host.context()),
            CommandResult::Message("No changes needed.".into())
        );
        assert!(matches!(ext.command("unescape-json", r"\q", &mut host.context()), CommandResult::Error(_)));
        assert!(matches!(ext.command("url-decode", "%ZZ", &mut host.context()), CommandResult::Error(_)));
        assert!(matches!(ext.command("unknown-op", "x", &mut host.context()), CommandResult::Error(_)));
    }
}
