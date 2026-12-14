//! Small built-in syntax highlighters (GUI-free): text in, coloured byte ranges out.
//!
//! One scanner core handles strings, comments, numbers and keywords; each language only picks its settings
//! and, for line-oriented formats, how to recognise keys and headings. Spans never overlap and are sorted.

#[cfg(test)]
use formats_core::syntax::normalize;
pub use formats_core::syntax::{Kind, Span, GRAMMAR_PREFIX};
use std::ops::Range;

/// Languages with a built-in highlighter; anything else gets no spans (or an extension grammar, see `grammar:`).
pub fn supported(lang: &str) -> bool {
    matches!(lang, "json" | "toml" | "yaml" | "markdown" | "html" | "code")
}

/// Highlights `text`. `lang` is a format id (`json`, `toml`, `yaml`, `markdown`, `html`) or `code` for
/// C-like/script sources (comments `//` `#` `/* */`, strings, numbers, common keywords).
pub fn highlight(lang: &str, text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    match lang {
        "json" => scan(text, 0, &JSON, &mut out),
        "code" => scan(text, 0, &CODE, &mut out),
        "toml" => lines(text, &mut out, toml_line),
        "yaml" => lines(text, &mut out, yaml_line),
        "markdown" => markdown(text, &mut out),
        "html" => html(text, &mut out),
        _ => return formats_core::syntax::highlight_grammar(lang, text),
    }
    formats_core::syntax::normalize(text, out)
}

struct Cfg {
    line_comments: &'static [&'static str],
    block_comments: bool,
    /// Strictly sorted in ascending lexicographical order for binary search.
    keywords: &'static [&'static str],
    keys: bool,
}

const JSON: Cfg = Cfg { line_comments: &[], block_comments: false, keywords: &["false", "null", "true"], keys: true };
const VALUE: Cfg = Cfg {
    line_comments: &["#"],
    block_comments: false,
    keywords: &["false", "no", "null", "off", "on", "true", "yes"],
    keys: false,
};
const CODE: Cfg = Cfg {
    line_comments: &["//", "#"],
    block_comments: true,
    keywords: &[
        "None",
        "and",
        "as",
        "async",
        "await",
        "bool",
        "break",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "continue",
        "def",
        "do",
        "done",
        "echo",
        "else",
        "enum",
        "esac",
        "false",
        "fi",
        "fn",
        "for",
        "from",
        "function",
        "if",
        "impl",
        "import",
        "in",
        "int",
        "interface",
        "is",
        "let",
        "loop",
        "match",
        "mod",
        "mut",
        "new",
        "not",
        "null",
        "or",
        "package",
        "pub",
        "return",
        "self",
        "static",
        "struct",
        "then",
        "throw",
        "trait",
        "true",
        "try",
        "type",
        "use",
        "var",
        "void",
        "while",
    ],
    keys: false,
};

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Core scanner over `text`; reported ranges are shifted by `base` (for scanning a part of a line).
fn scan(text: &str, base: usize, cfg: &Cfg, out: &mut Vec<Span>) {
    let b = text.as_bytes();
    let mut i = 0;
    let push = |out: &mut Vec<Span>, s: usize, e: usize, kind| out.push(Span { range: base + s..base + e, kind });
    while i < b.len() {
        let rest = &text[i..];
        if cfg.line_comments.iter().any(|m| rest.starts_with(m)) {
            let end = rest.find('\n').map_or(text.len(), |n| i + n);
            push(out, i, end, Kind::Comment);
            i = end;
        } else if cfg.block_comments && rest.starts_with("/*") {
            let end = rest[2..].find("*/").map_or(text.len(), |n| i + 2 + n + 2);
            push(out, i, end, Kind::Comment);
            i = end;
        } else if b[i] == b'"' || b[i] == b'\'' {
            let end = string_end(text, i);
            let is_key = cfg.keys && text[end..].trim_start_matches([' ', '\t']).starts_with(':');
            push(out, i, end, if is_key { Kind::Key } else { Kind::String });
            i = end;
        } else if b[i].is_ascii_digit() || (b[i] == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'.' | b'_' | b'+' | b'-')) {
                i += 1;
            }
            push(out, start, i, Kind::Number);
        } else if let Some(c) = rest.chars().next().filter(|c| is_word(*c)) {
            let len = rest.find(|c: char| !is_word(c)).unwrap_or(rest.len());
            if cfg.keywords.binary_search(&&rest[..len]).is_ok() {
                push(out, i, i + len, Kind::Keyword);
            }
            i += len.max(c.len_utf8());
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
}

/// End of the quoted string starting at `start` (handles `\` escapes; stops at the end of the line if unclosed).
fn string_end(text: &str, start: usize) -> usize {
    let b = text.as_bytes();
    let quote = b[start];
    let mut i = start + 1;
    while i < b.len() && b[i] != b'\n' {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    i.min(b.len())
}

/// Calls `f(line, offset, out)` for every line.
fn lines(text: &str, out: &mut Vec<Span>, f: impl Fn(&str, usize, &mut Vec<Span>)) {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        f(line.trim_end_matches(['\n', '\r']), offset, out);
        offset += line.len();
    }
}

fn toml_line(line: &str, at: usize, out: &mut Vec<Span>) {
    let t = line.trim_start();
    let lead = line.len() - t.len();
    if t.starts_with('[') {
        let end = t.find('#').unwrap_or(t.len());
        out.push(Span { range: at + lead..at + lead + t[..end].trim_end().len(), kind: Kind::Heading });
        scan(&t[end..], at + lead + end, &VALUE, out);
    } else if let Some(eq) = t.find('=').filter(|_| !t.starts_with('#')) {
        out.push(Span { range: at + lead..at + lead + t[..eq].trim_end().len(), kind: Kind::Key });
        scan(&t[eq + 1..], at + lead + eq + 1, &VALUE, out);
    } else {
        scan(t, at + lead, &VALUE, out);
    }
}

fn yaml_line(line: &str, at: usize, out: &mut Vec<Span>) {
    let t = line.trim_start();
    let lead = line.len() - t.len();
    let body = t.strip_prefix("- ").unwrap_or(t);
    let skip = lead + (t.len() - body.len());
    if t.starts_with("- ") {
        out.push(Span { range: at + lead..at + lead + 1, kind: Kind::Punct });
    }
    let key_end = body.find(": ").or_else(|| body.strip_suffix(':').map(str::len));
    match key_end.filter(|_| !body.starts_with('#') && !body.starts_with(['"', '\''])) {
        Some(k) => {
            out.push(Span { range: at + skip..at + skip + k, kind: Kind::Key });
            scan(&body[k + 1..], at + skip + k + 1, &VALUE, out);
        }
        None => scan(body, at + skip, &VALUE, out),
    }
}

fn markdown(text: &str, out: &mut Vec<Span>) {
    let mut in_fence = false;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\n', '\r']);
        let t = line.trim_start();
        let span = |r: Range<usize>, kind| Span { range: offset + r.start..offset + r.end, kind };
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            out.push(span(0..line.len(), Kind::Code));
        } else if in_fence {
            out.push(span(0..line.len(), Kind::Code));
        } else if is_markdown_heading(t) {
            out.push(span(0..line.len(), Kind::Heading));
        } else {
            let lead = line.len() - t.len();
            let mut inline_from = 0;
            if t.starts_with("> ") || t == ">" {
                out.push(span(lead..lead + 1, Kind::Punct));
                inline_from = (lead + 2).min(line.len());
            } else if let Some(m) = ["- ", "* ", "+ "].iter().find(|m| t.starts_with(**m)) {
                out.push(span(lead..lead + m.len() - 1, Kind::Punct));
                inline_from = lead + m.len(); // the list marker is not the start of an emphasis
                let after = &t[m.len()..];
                if ["[ ]", "[x]", "[X]"].iter().any(|box_str| {
                    after.starts_with(box_str) && after.as_bytes().get(3).is_none_or(|b| *b == b' ' || *b == b'\t')
                }) {
                    out.push(span(inline_from..inline_from + 3, Kind::Punct));
                    inline_from = (inline_from + 4).min(line.len());
                }
            }
            inline_markdown(line.get(inline_from..).unwrap_or(""), offset + inline_from, out);
        }
        offset += raw.len();
    }
}

fn is_markdown_heading(trimmed: &str) -> bool {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes).is_none_or(|&b| b == b' ' || b == b'\t')
}

/// `code`, **strong**, __strong__, ~~strike~~, *emphasis*, and [label](url) inside one line.
fn inline_markdown(line: &str, base: usize, out: &mut Vec<Span>) {
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        if let Some(after_open) = rest.strip_prefix('[') {
            if let Some(close_bracket) = after_open.find("](") {
                let label = &after_open[..close_bracket];
                let url_body_start = 1 + close_bracket + 2;
                if !label.contains('[') {
                    if let Some(close_paren) = rest[url_body_start..].find(')') {
                        let label_end = 1 + close_bracket + 1;
                        let url_end = url_body_start + close_paren + 1;
                        out.push(Span { range: base + i..base + i + label_end, kind: Kind::Key });
                        out.push(Span { range: base + i + label_end..base + i + url_end, kind: Kind::Punct });
                        i += url_end;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }
        let (open, kind) = if rest.starts_with('`') {
            ("`", Kind::Code)
        } else if rest.starts_with("**") {
            ("**", Kind::Emphasis)
        } else if rest.starts_with("__") {
            ("__", Kind::Emphasis)
        } else if rest.starts_with("~~") {
            ("~~", Kind::Emphasis)
        } else if rest.starts_with('*') || rest.starts_with('_') {
            (&rest[..1], Kind::Emphasis)
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let is_underscore = open == "_" || open == "__";
        if is_underscore && line[..i].chars().next_back().is_some_and(char::is_alphanumeric) {
            while line.as_bytes().get(i) == Some(&b'_') {
                i += 1;
            }
            continue;
        }
        let close = if is_underscore {
            let mut search = open.len();
            loop {
                let Some(rel) = rest[search..].find(open) else { break None };
                let n = search - open.len() + rel;
                let end = i + open.len() + n + open.len();
                if n > 0 && line[end..].chars().next().is_none_or(|c| !c.is_alphanumeric()) {
                    break Some(end);
                }
                search += rel + open.len();
            }
        } else {
            rest[open.len()..].find(open).filter(|n| *n > 0).map(|n| i + open.len() + n + open.len())
        };
        match close {
            Some(end) => {
                out.push(Span { range: base + i..base + end, kind });
                i = end;
            }
            None => i += open.len(),
        }
    }
}

fn html(text: &str, out: &mut Vec<Span>) {
    let mut i = 0;
    while let Some(lt) = text[i..].find('<').map(|n| i + n) {
        if text[lt..].starts_with("<!--") {
            let end = text[lt..].find("-->").map_or(text.len(), |n| lt + n + 3);
            out.push(Span { range: lt..end, kind: Kind::Comment });
            i = end;
            continue;
        }
        let end = text[lt..].find('>').map_or(text.len(), |n| lt + n + 1);
        tag(&text[lt..end], lt, out);
        i = end;
    }
}

/// One `<tag attr="v">`: name as Tag, attribute names as Attr, quoted values as String.
fn tag(src: &str, at: usize, out: &mut Vec<Span>) {
    let from = if src[1..].starts_with('/') { 2 } else { 1 };
    let name_end = src
        .get(from..)
        .and_then(|r| r.find(|c: char| c.is_whitespace() || c == '>' || c == '/'))
        .map_or(src.len(), |n| n + from);
    out.push(Span { range: at..at + name_end, kind: Kind::Tag });
    let mut i = name_end;
    while i < src.len() {
        let rest = &src[i..];
        let c = rest.chars().next().unwrap_or(' ');
        if c == '"' || c == '\'' {
            let end = string_end(src, i);
            out.push(Span { range: at + i..at + end, kind: Kind::String });
            i = end;
        } else if is_word(c) || c == '-' {
            let len = rest.find(|c: char| !(is_word(c) || c == '-' || c == ':')).unwrap_or(rest.len());
            out.push(Span { range: at + i..at + i + len, kind: Kind::Attr });
            i += len;
        } else {
            i += c.len_utf8();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lang: &str, text: &str) -> Vec<(&'static str, String)> {
        highlight(lang, text)
            .into_iter()
            .map(|s| {
                let k = match s.kind {
                    Kind::Comment => "comment",
                    Kind::String => "string",
                    Kind::Number => "number",
                    Kind::Keyword => "keyword",
                    Kind::Key => "key",
                    Kind::Punct => "punct",
                    Kind::Heading => "heading",
                    Kind::Emphasis => "emph",
                    Kind::Code => "code",
                    Kind::Tag => "tag",
                    Kind::Attr => "attr",
                };
                (k, text[s.range].to_owned())
            })
            .collect()
    }

    fn well_formed(lang: &str, text: &str) {
        let spans = highlight(lang, text);
        let mut end = 0;
        for s in &spans {
            assert!(s.range.start >= end && s.range.end <= text.len(), "{lang}: {s:?} overlaps/out of range");
            assert!(text.is_char_boundary(s.range.start) && text.is_char_boundary(s.range.end), "{lang}: {s:?}");
            end = s.range.end;
        }
    }

    #[test]
    fn json_keys_strings_numbers_keywords() {
        let k = kinds("json", r#"{"a": [1, -2.5e3, "x", true, null]}"#);
        assert_eq!(k[0], ("key", "\"a\"".into()));
        assert!(k.contains(&("number", "-2.5e3".into())) && k.contains(&("string", "\"x\"".into())));
        assert!(k.contains(&("keyword", "true".into())) && k.contains(&("keyword", "null".into())));
    }

    #[test]
    fn json_escaped_quote_does_not_end_the_string() {
        assert_eq!(kinds("json", r#""a\"b""#), vec![("string", r#""a\"b""#.into())]);
    }

    #[test]
    fn toml_tables_keys_values_and_comments() {
        let k = kinds("toml", "[package] # c\nname = \"x\"\nn = 3\n");
        assert_eq!(k[0], ("heading", "[package]".into()));
        assert!(k.contains(&("comment", "# c".into())) && k.contains(&("key", "name".into())));
        assert!(k.contains(&("string", "\"x\"".into())) && k.contains(&("number", "3".into())));
    }

    #[test]
    fn yaml_keys_lists_and_values() {
        let k = kinds("yaml", "a:\n  - x: 1\n  - true\n# note\n");
        assert!(k.contains(&("key", "a".into())) && k.contains(&("key", "x".into())));
        assert!(k.contains(&("punct", "-".into())) && k.contains(&("number", "1".into())));
        assert!(k.contains(&("keyword", "true".into())) && k.contains(&("comment", "# note".into())));
    }

    #[test]
    fn markdown_headings_fences_lists_and_inline() {
        let k = kinds("markdown", "# T\n- **b** and `c` and *e*\n```rust\nfn x\n```\n");
        assert_eq!(k[0], ("heading", "# T".into()));
        assert!(k.contains(&("punct", "-".into())) && k.contains(&("emph", "**b**".into())));
        assert!(k.contains(&("code", "`c`".into())) && k.contains(&("emph", "*e*".into())));
        assert!(k.contains(&("code", "fn x".into())), "fenced lines are code");
    }

    #[test]
    fn html_tags_attributes_values_and_comments() {
        let k = kinds("html", "<!-- c --><a href=\"u\" id=x>t</a>");
        assert_eq!(k[0], ("comment", "<!-- c -->".into()));
        assert!(k.contains(&("tag", "<a".into())) && k.contains(&("attr", "href".into())));
        assert!(k.contains(&("string", "\"u\"".into())) && k.contains(&("tag", "</a".into())));
    }

    #[test]
    fn code_comments_strings_numbers_keywords() {
        let k = kinds("code", "fn main() { // hi\n let s = \"a\"; /* x */ 42 }\n# py\n");
        assert!(k.contains(&("keyword", "fn".into())) && k.contains(&("comment", "// hi".into())));
        assert!(k.contains(&("string", "\"a\"".into())) && k.contains(&("comment", "/* x */".into())));
        assert!(k.contains(&("number", "42".into())) && k.contains(&("comment", "# py".into())));
        assert!(!k.iter().any(|(_, t)| t == "main"), "identifiers are not highlighted");
    }

    #[test]
    fn unknown_language_and_empty_text_give_no_spans() {
        assert!(highlight("klingon", "x = 1").is_empty() && highlight("json", "").is_empty());
        assert!(supported("json") && supported("code") && !supported("plain"));
    }

    #[test]
    fn spans_are_sorted_non_overlapping_and_on_char_boundaries_even_for_hostile_text() {
        let samples = [
            "\"unterminated",
            "/* open",
            "<a href=\"x",
            "`open",
            "**",
            "é日本😀 \"é\" 1é",
            "[x",
            "k: \"v",
            "<",
            "<!--",
            "\\",
            "'\\",
            "- ",
            "#",
            "a:",
            "\u{0}\"\u{0}",
            "* a *b*",
            "- *a* b",
            "+ _x_ _y_",
            "  * **x** y",
            "* ",
            "***",
        ];
        for lang in ["json", "toml", "yaml", "markdown", "html", "code"] {
            for s in samples {
                well_formed(lang, s);
            }
        }
    }

    #[test]
    fn a_list_marker_never_overlaps_the_emphasis_that_follows_it() {
        let k = kinds("markdown", "* a *b*\n");
        assert_eq!(k, vec![("punct", "*".into()), ("emph", "*b*".into())]);
        let k = kinds("markdown", "  - **x** and _y_\n");
        assert!(k.contains(&("punct", "-".into())) && k.contains(&("emph", "**x**".into())));
    }

    #[test]
    fn markdown_blockquotes_tasks_strikethrough_and_links() {
        let k = kinds("markdown", "> quoted ~~old~~ [doc](https://example.com)\n- [x] **done**\n");
        assert!(k.contains(&("punct", ">".into())));
        assert!(k.contains(&("emph", "~~old~~".into())));
        assert!(k.contains(&("key", "[doc]".into())));
        assert!(k.contains(&("punct", "(https://example.com)".into())));
        assert!(k.contains(&("punct", "-".into())));
        assert!(k.contains(&("punct", "[x]".into())));
        assert!(k.contains(&("emph", "**done**".into())));
    }

    #[test]
    fn keyword_tables_are_strictly_sorted_for_binary_search() {
        for (name, words) in [("JSON", JSON.keywords), ("VALUE", VALUE.keywords), ("CODE", CODE.keywords)] {
            for w in words.windows(2) {
                assert!(w[0] < w[1], "{name}.keywords not strictly sorted at {w:?}");
            }
            for &kw in words {
                assert!(words.binary_search(&kw).is_ok(), "{name}.keywords binary_search missed {kw:?}");
            }
        }
    }

    #[test]
    fn normalize_sorts_clips_overlaps_and_snaps_to_character_boundaries() {
        let text = "aé日b";
        let span = |a, b| Span { range: a..b, kind: Kind::Code };
        let out = normalize(text, vec![span(3, 5), span(0, 2), span(1, 4), span(40, 50), span(2, 2), span(4, 4)]);
        let ranges: Vec<_> = out.iter().map(|s| s.range.clone()).collect();
        assert_eq!(ranges, [0..1, 1..3], "ends inside a character snap down; overlaps and empties vanish");
        assert!(out.iter().all(|s| text.is_char_boundary(s.range.start) && text.is_char_boundary(s.range.end)));
        assert!(normalize("", vec![span(0, 5)]).is_empty());

        // Fast path: already sorted and valid spans reuse the input Vec without reallocating.
        let valid = vec![span(0, 1), span(1, 3), span(3, 6)];
        let ptr = valid.as_ptr();
        let kept = normalize(text, valid);
        assert_eq!(kept.as_ptr(), ptr);
        assert_eq!(kept.iter().map(|s| s.range.clone()).collect::<Vec<_>>(), [0..1, 1..3, 3..6]);

        // Sorted input with an overlap still compacts in-place without a second Vec.
        let sorted_overlap = vec![span(0, 3), span(1, 6), span(6, 6)];
        let ptr2 = sorted_overlap.as_ptr();
        let compacted = normalize(text, sorted_overlap);
        assert_eq!(compacted.as_ptr(), ptr2);
        assert_eq!(compacted.iter().map(|s| s.range.clone()).collect::<Vec<_>>(), [0..3, 3..6]);
    }

    #[test]
    fn markdown_underscores_require_word_boundaries_and_headings_require_space_or_eol() {
        // Identifiers with underscores must never be italicized or bolded.
        for ident in ["snake_case", "SCREAMING_SNAKE_CASE", "a_b_c", "foo__bar__baz", "foo___bar_baz", "_private_var"] {
            assert!(
                !kinds("markdown", ident).iter().any(|(k, _)| *k == "emph"),
                "{ident:?} should not produce emphasis spans: {:?}",
                kinds("markdown", ident)
            );
        }
        // Valid underscore emphasis at non-alphanumeric boundaries still highlights.
        let k = kinds("markdown", "foo_bar _italic_ (_wrapped_) __bold__ baz_qux");
        assert!(k.contains(&("emph", "_italic_".into())));
        assert!(k.contains(&("emph", "_wrapped_".into())));
        assert!(k.contains(&("emph", "__bold__".into())));
        assert_eq!(k.iter().filter(|(kind, _)| *kind == "emph").count(), 3);

        // `#hashtag` and >6 hashes are not ATX headings; inline formatting still runs on that line.
        let tag_line = kinds("markdown", "#hashtag **bold**\n##tag\n####### too_many\n");
        assert!(!tag_line.iter().any(|(k, _)| *k == "heading"));
        assert!(tag_line.contains(&("emph", "**bold**".into())));

        // Valid ATX headings require space, tab, or EOL after 1..=6 `#` characters.
        let headings = kinds("markdown", "# Title\n##\tTabbed\n###\n");
        assert_eq!(
            headings,
            vec![("heading", "# Title".into()), ("heading", "##\tTabbed".into()), ("heading", "###".into())]
        );
    }

    #[test]
    fn random_hostile_text_never_breaks_the_span_contract_or_panics() {
        let alphabet: Vec<char> = "*_`-+ #\"'/<>:\\\n\t\r[]{}=!é日😀a1".chars().collect();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..400 {
            let len = (next() % 48) as usize;
            let text: String = (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            for lang in ["json", "toml", "yaml", "markdown", "html", "code"] {
                well_formed(lang, &text);
            }
        }
    }
}
