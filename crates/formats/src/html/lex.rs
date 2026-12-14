//! HTML tokenizer: source text in, tokens out. Lenient (never fails), iterative, linear time. Tokens carry byte
//! ranges into the source, so nothing is copied. Every delimiter is ASCII, so all ranges fall on char boundaries.

/// A byte range (`u32`: the tree stores millions of these, and inputs are far below 4 GiB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start: start as u32, end: end as u32 }
    }

    pub fn get(self, src: &str) -> &str {
        src.get(self.start as usize..self.end as usize).unwrap_or("")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Attr {
    pub name: Span,
    pub value: Option<Span>,
}

#[derive(Debug, Clone, Copy)]
pub enum Token {
    Text(Span),
    Comment(Span),
    Doctype(Span),
    /// `start`/`end` are the byte offsets of the whole tag; `attrs` indexes the shared attribute vector.
    Start {
        name: Span,
        attrs: (usize, usize),
        self_closing: bool,
        start: usize,
        end: usize,
    },
    End {
        name: Span,
        start: usize,
    },
}

/// Elements whose content is raw text up to the matching end tag.
const RAW_TEXT: [&str; 4] = ["script", "style", "textarea", "title"];

pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    raw_until: Option<&'static str>,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self { src, pos: 0, raw_until: None }
    }

    fn bytes(&self) -> &'a [u8] {
        self.src.as_bytes()
    }

    /// True if a tag, comment, doctype or end tag starts at `lt` (a `<`).
    fn tag_starts_at(&self, lt: usize) -> bool {
        match self.bytes().get(lt + 1) {
            Some(b) if b.is_ascii_alphabetic() || *b == b'!' || *b == b'?' => true,
            Some(b'/') => self.bytes().get(lt + 2).is_some_and(u8::is_ascii_alphabetic),
            _ => false,
        }
    }

    /// Next token, or `None` at the end. Attributes of start tags are appended to `attrs`.
    pub fn next(&mut self, attrs: &mut Vec<Attr>) -> Option<Token> {
        let len = self.src.len();
        if self.pos >= len {
            return None;
        }
        if let Some(name) = self.raw_until.take() {
            let start = self.pos;
            let end = find_end_tag(self.bytes(), start, name).unwrap_or(len);
            if end > start {
                self.pos = end;
                return Some(Token::Text(Span::new(start, end)));
            }
        }
        let start = self.pos;
        let mut i = start;
        while let Some(rel) = self.bytes().get(i..).and_then(|rest| rest.iter().position(|b| *b == b'<')) {
            let lt = i + rel;
            if self.tag_starts_at(lt) {
                i = lt;
                break;
            }
            i = lt + 1;
        }
        let at_tag = self.bytes().get(i) == Some(&b'<') && self.tag_starts_at(i);
        if !at_tag {
            i = len; // the rest is text
        }
        if i > start {
            self.pos = i;
            return Some(Token::Text(Span::new(start, i)));
        }
        Some(self.tag(attrs))
    }

    fn tag(&mut self, attrs: &mut Vec<Attr>) -> Token {
        let (src, b, len, at) = (self.src, self.bytes(), self.src.len(), self.pos);
        if src.get(at..).is_some_and(|s| s.starts_with("<!--")) {
            let from = at + 4;
            let end = find(b, from, b"-->").unwrap_or(len);
            self.pos = (end + 3).min(len);
            return Token::Comment(Span::new(from, end));
        }
        let second = b.get(at + 1).copied();
        if second == Some(b'!') || second == Some(b'?') {
            let gt = b.get(at..).and_then(|r| r.iter().position(|c| *c == b'>')).map_or(len, |n| at + n);
            self.pos = (gt + 1).min(len);
            let is_doctype = src.get(at..at + 9).is_some_and(|s| s.eq_ignore_ascii_case("<!doctype"));
            return if is_doctype {
                Token::Doctype(Span::new(at + 9, gt))
            } else {
                Token::Comment(Span::new(at + 2, gt))
            };
        }
        if second == Some(b'/') {
            let name_start = at + 2;
            let name_end = scan_name(b, name_start);
            let gt = b.get(name_end..).and_then(|r| r.iter().position(|c| *c == b'>')).map_or(len, |n| name_end + n);
            self.pos = (gt + 1).min(len);
            return Token::End { name: Span::new(name_start, name_end), start: at };
        }
        let name_start = at + 1;
        let name_end = scan_name(b, name_start);
        let first_attr = attrs.len();
        let (mut i, mut slash, mut closed) = (name_end, false, false);
        while i < len {
            match b.get(i).copied() {
                Some(c) if is_space(c) => i += 1,
                Some(b'/') => {
                    slash = true;
                    i += 1;
                }
                Some(b'>') => {
                    i += 1;
                    closed = true;
                    break;
                }
                _ => {
                    slash = false;
                    i = self.attribute(i, attrs);
                }
            }
        }
        let _ = closed;
        self.pos = i.min(len);
        let name = Span::new(name_start, name_end);
        let tag_name = name.get(src);
        if !slash {
            self.raw_until = RAW_TEXT.iter().copied().find(|raw| tag_name.eq_ignore_ascii_case(raw));
        }
        Token::Start { name, attrs: (first_attr, attrs.len()), self_closing: slash, start: at, end: self.pos }
    }

    /// Parses one attribute starting at `i`; returns the position after it. Always makes progress.
    fn attribute(&self, mut i: usize, attrs: &mut Vec<Attr>) -> usize {
        let (b, len) = (self.bytes(), self.src.len());
        let name_start = i;
        if b.get(i) == Some(&b'=') {
            i += 1; // a leading `=` belongs to the name
        }
        while i < len && !b.get(i).is_some_and(|c| is_space(*c) || matches!(c, b'=' | b'>' | b'/')) {
            i += 1;
        }
        let name = Span::new(name_start, i);
        let mut j = i;
        while b.get(j).is_some_and(|c| is_space(*c)) {
            j += 1;
        }
        let mut value = None;
        if b.get(j) == Some(&b'=') {
            j += 1;
            while b.get(j).is_some_and(|c| is_space(*c)) {
                j += 1;
            }
            match b.get(j).copied() {
                Some(q @ (b'"' | b'\'')) => {
                    let from = j + 1;
                    let end = b.get(from..).and_then(|r| r.iter().position(|c| *c == q)).map_or(len, |n| from + n);
                    value = Some(Span::new(from, end));
                    i = (end + 1).min(len);
                }
                _ => {
                    let from = j;
                    let mut k = j;
                    while k < len && !b.get(k).is_some_and(|c| is_space(*c) || *c == b'>') {
                        k += 1;
                    }
                    value = Some(Span::new(from, k));
                    i = k;
                }
            }
        }
        attrs.push(Attr { name, value });
        i.max(name_start + 1)
    }
}

fn scan_name(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| !(is_space(*c) || matches!(c, b'/' | b'>'))) {
        i += 1;
    }
    i
}

fn find(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    b.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|n| from + n)
}

/// Start of `</name` (ASCII case-insensitive, followed by a space, `/`, `>` or the end) at or after `from`.
fn find_end_tag(b: &[u8], from: usize, name: &str) -> Option<usize> {
    let mut i = from;
    while let Some(p) = find(b, i, b"</") {
        let after = p + 2 + name.len();
        let same = b.get(p + 2..after).is_some_and(|s| s.eq_ignore_ascii_case(name.as_bytes()));
        if same && b.get(after).is_none_or(|c| is_space(*c) || matches!(c, b'/' | b'>')) {
            return Some(p);
        }
        i = p + 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(src: &str) -> Vec<String> {
        let mut lexer = Lexer::new(src);
        let mut attrs = Vec::new();
        let mut out = Vec::new();
        while let Some(t) = lexer.next(&mut attrs) {
            out.push(match t {
                Token::Text(s) => format!("text:{}", s.get(src)),
                Token::Comment(s) => format!("comment:{}", s.get(src)),
                Token::Doctype(s) => format!("doctype:{}", s.get(src).trim()),
                Token::Start { name, attrs: (a, b), self_closing, .. } => {
                    let list: Vec<String> = attrs[a..b]
                        .iter()
                        .map(|x| format!("{}={}", x.name.get(src), x.value.map_or("<none>", |v| v.get(src))))
                        .collect();
                    format!("start:{}[{}]{}", name.get(src), list.join(","), if self_closing { "/" } else { "" })
                }
                Token::End { name, .. } => format!("end:{}", name.get(src)),
            });
        }
        out
    }

    #[test]
    fn tags_attributes_text_comments_and_doctype() {
        assert_eq!(
            lex("<!DOCTYPE html><p class=a id='b c' hidden data-x=\"1>2\">hi<!-- c --></p>"),
            ["doctype:html", "start:p[class=a,id=b c,hidden=<none>,data-x=1>2]", "text:hi", "comment: c ", "end:p"]
        );
    }

    #[test]
    fn self_closing_and_stray_angle_brackets_are_text() {
        assert_eq!(lex("<br/><img src=x />a < b > c"), ["start:br[]/", "start:img[src=x]/", "text:a < b > c"]);
        assert_eq!(lex("1 <2 and <3"), ["text:1 <2 and <3"]);
    }

    #[test]
    fn script_style_textarea_and_title_content_is_raw_until_their_end_tag() {
        assert_eq!(
            lex("<script>if (a<b && c>d) { x = '</div>'; }</SCRIPT ><p>"),
            ["start:script[]", "text:if (a<b && c>d) { x = '</div>'; }", "end:SCRIPT", "start:p[]"]
        );
        assert_eq!(lex("<title><b>not a tag</title>"), ["start:title[]", "text:<b>not a tag", "end:title"]);
        assert_eq!(lex("<style>a{}"), ["start:style[]", "text:a{}"], "an unclosed raw element runs to the end");
        assert_eq!(lex("<script/>x"), ["start:script[]/", "text:x"], "self-closing is not raw text");
    }

    #[test]
    fn unterminated_constructs_run_to_the_end_without_panicking() {
        for src in [
            "<!--",
            "<!-- x",
            "<!doctype",
            "<a",
            "<a href=\"x",
            "<a b=",
            "</",
            "</a",
            "<?php",
            "<!",
            "<",
            "<a =",
            "<a =b>",
        ] {
            let _ = lex(src);
        }
        assert_eq!(lex("<!-- open"), ["comment: open"]);
        assert_eq!(lex("<a href=\"x"), ["start:a[href=x]"]);
    }

    #[test]
    fn multibyte_text_and_attributes_keep_valid_boundaries() {
        let src = "<p título=\"日本\">é😀</p>é";
        assert_eq!(lex(src), ["start:p[título=日本]", "text:é😀", "end:p", "text:é"]);
    }

    #[test]
    fn spans_outside_the_text_read_as_empty() {
        assert_eq!(Span::new(5, 9).get("abc"), "");
        assert_eq!(Span::new(1, 2).get("é"), "", "not on a boundary");
    }
}
