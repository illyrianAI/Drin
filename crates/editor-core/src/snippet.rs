//! Snippet bodies: `$1`, `${1:placeholder}` and `$0` tab stops, `\$` for a literal dollar. Expansion yields the text
//! to insert and the range to select afterwards (the first placeholder, else `$0`, else the end).

use std::ops::Range;

/// The inserted text, the first byte range to select, and all ordered tab stops (`$1`, `$2`, ..., `$0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    pub text: String,
    pub select: Range<usize>,
    pub stops: Vec<Range<usize>>,
}

/// Expands `body`; `indent` (the current line's leading whitespace) is added after every line break so a multi-line
/// snippet lines up with where it was inserted.
pub fn expand(body: &str, indent: &str) -> Expansion {
    expand_with_filename(body, indent, None)
}

/// Expands `body` with optional `$TM_FILENAME` / `${TM_FILENAME}` substitution and ordered tab stops.
pub fn expand_with_filename(body: &str, indent: &str, filename: Option<&str>) -> Expansion {
    let mut text = String::with_capacity(body.len());
    let mut raw_stops: Vec<(u32, Range<usize>)> = Vec::new();
    let mut pos = 0;
    while let Some(c) = body[pos..].chars().next() {
        let i = pos;
        pos += c.len_utf8();
        match c {
            '\\' if body.get(pos..).is_some_and(|rest| rest.starts_with('$')) => {
                text.push('$');
                pos += 1;
            }
            '\n' => {
                text.push('\n');
                text.push_str(indent);
            }
            '$' => {
                let rest = &body[i + 1..];
                if let Some(after) = rest.strip_prefix("TM_FILENAME") {
                    if !after.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_') {
                        text.push_str(filename.unwrap_or(""));
                        pos = i + 1 + "TM_FILENAME".len();
                        continue;
                    }
                } else if rest.starts_with("{TM_FILENAME}") {
                    text.push_str(filename.unwrap_or(""));
                    pos = i + 1 + "{TM_FILENAME}".len();
                    continue;
                }
                let digits: String = rest.chars().take_while(char::is_ascii_digit).take(3).collect();
                if let (false, Ok(n)) = (digits.is_empty(), digits.parse::<u32>()) {
                    pos += digits.len();
                    raw_stops.push((n, text.len()..text.len()));
                } else if let Some(inner) = rest.strip_prefix('{').and_then(|r| {
                    let close = r.find('}')?;
                    let (n, placeholder) = r[..close].split_once(':').unwrap_or((&r[..close], ""));
                    Some((n.parse::<u32>().ok()?, placeholder, close))
                }) {
                    let (n, placeholder, close) = inner;
                    let start = text.len();
                    text.push_str(placeholder);
                    raw_stops.push((n, start..text.len()));
                    // `close` is a byte offset in `rest`; consume the complete UTF-8 token
                    // by bytes, rather than pretending it is a character count.
                    pos = i + 2 + close + 1;
                } else {
                    text.push('$');
                }
            }
            c => text.push(c),
        }
    }
    let mut numbered: Vec<(u32, Range<usize>)> = raw_stops.iter().filter(|(n, _)| *n > 0).cloned().collect();
    numbered.sort_by_key(|(n, _)| *n);
    let mut stops: Vec<Range<usize>> = numbered.into_iter().map(|(_, r)| r).collect();
    if let Some((_, r)) = raw_stops.iter().find(|(n, _)| *n == 0) {
        stops.push(r.clone());
    }
    let end = text.len();
    let select = stops.first().cloned().unwrap_or(end..end);
    Expansion { select, stops, text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_stops_escapes_and_indent() {
        let e = expand("fn ${1:name}() {\n    $0\n}", "  ");
        assert_eq!(e.text, "fn name() {\n      \n  }");
        assert_eq!(&e.text[e.select.clone()], "name");
        assert_eq!(e.stops.len(), 2);
        let e = expand("select * from $0;", "");
        assert_eq!((e.text.as_str(), e.select.clone()), ("select * from ;", 14..14));
        let e = expand("a $2 b ${1:x} c", "");
        assert_eq!(&e.text[e.select.clone()], "x", "the lowest numbered stop wins");
        let e = expand("cost: \\$5 and $ alone and ${oops", "");
        assert_eq!(e.text, "cost: $5 and $ alone and ${oops");
        assert_eq!(e.select, e.text.len()..e.text.len());
        let e = expand("é${1:ü}", "");
        assert_eq!(&e.text[e.select.clone()], "ü");
        let e = expand("${1:ü}abc", "");
        assert_eq!(e.text, "üabc");
        assert_eq!(&e.text[e.select], "ü");
        let e = expand("${1:日本語}—$0", "");
        assert_eq!(e.text, "日本語—");
        assert_eq!(&e.text[e.select], "日本語");

        let e = expand_with_filename("// $TM_FILENAME\nfn ${1:a}(${2:b}) { $0 }", "", Some("main.rs"));
        assert_eq!(e.text, "// main.rs\nfn a(b) {  }");
        assert_eq!(e.stops.len(), 3);
        assert_eq!(&e.text[e.stops[0].clone()], "a");
        assert_eq!(&e.text[e.stops[1].clone()], "b");
        assert_eq!(&e.text[e.stops[2].clone()], "");
    }
}
