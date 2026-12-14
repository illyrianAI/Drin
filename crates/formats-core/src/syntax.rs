//! Shared syntax token kinds, span normalization, and declarative grammar highlighting.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Comment,
    String,
    Number,
    Keyword,
    Key,
    Punct,
    Heading,
    Emphasis,
    Code,
    Tag,
    Attr,
}

impl Kind {
    pub const ALL: [Kind; 11] = [
        Kind::Comment,
        Kind::String,
        Kind::Number,
        Kind::Keyword,
        Kind::Key,
        Kind::Punct,
        Kind::Heading,
        Kind::Emphasis,
        Kind::Code,
        Kind::Tag,
        Kind::Attr,
    ];

    /// The lowercase name grammars and themes use (`comment`, `string`, …).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Comment => "comment",
            Kind::String => "string",
            Kind::Number => "number",
            Kind::Keyword => "keyword",
            Kind::Key => "key",
            Kind::Punct => "punct",
            Kind::Heading => "heading",
            Kind::Emphasis => "emphasis",
            Kind::Code => "code",
            Kind::Tag => "tag",
            Kind::Attr => "attr",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: Kind,
}

/// Prefix of the language key for an extension grammar: `grammar:<language key>`.
pub const GRAMMAR_PREFIX: &str = "grammar:";

/// Highlights `text` using a registered extension grammar (`grammar:<extension>/<language>`).
pub fn highlight_grammar(lang: &str, text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    if let Some(g) = lang.strip_prefix(GRAMMAR_PREFIX).and_then(crate::languages::by_key) {
        if let Some(grammar) = &g.grammar {
            out = grammar.highlight(text);
        }
    }
    normalize(text, out)
}

/// Enforces the contract callers rely on (they slice the text with these ranges): sorted, non-overlapping,
/// non-empty, inside the text and on character boundaries. A scanner that produces an overlap loses the overlapping
/// part of the later span instead of corrupting the layout.
pub fn normalize(text: &str, mut spans: Vec<Span>) -> Vec<Span> {
    let len = text.len();
    let mut pos = 0;
    let already_valid = spans.iter().all(|s| {
        let ok = s.range.start >= pos
            && s.range.start < s.range.end
            && s.range.end <= len
            && text.is_char_boundary(s.range.start)
            && text.is_char_boundary(s.range.end);
        pos = s.range.end;
        ok
    });
    if already_valid {
        return spans;
    }

    let is_sorted = spans.windows(2).all(|w| (w[0].range.start, w[0].range.end) <= (w[1].range.start, w[1].range.end));
    if !is_sorted {
        spans.sort_by_key(|s| (s.range.start, s.range.end));
    }
    pos = 0;
    spans.retain_mut(|span| {
        let mut start = span.range.start.max(pos).min(len);
        let mut end = span.range.end.min(len);
        while start < len && !text.is_char_boundary(start) {
            start += 1;
        }
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if start < end {
            span.range = start..end;
            pos = end;
            true
        } else {
            false
        }
    });
    spans
}
