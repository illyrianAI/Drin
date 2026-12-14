//! Source-backed JSON preview. A preorder index can skip a whole subtree in constant time.

use crate::FormatLimits;
use std::{borrow::Cow, collections::HashSet, ops::Range};

/// Keep recursion in the indexed renderer bounded. Deeper documents use the existing tree path.
pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedJson {
    source: Box<str>,
    spans: Vec<Span>,
    lines: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: u32,
    end: u32,
    next: u32,
    children: u32,
}

#[derive(Clone, Copy)]
pub struct Node<'a> {
    tree: &'a IndexedJson,
    index: usize,
}

#[derive(Clone, Copy)]
pub struct Key<'a>(Node<'a>);

impl<'a> Key<'a> {
    pub fn text(self) -> &'a str {
        let quoted = self.0.tree.text(self.0.span());
        &quoted[1..quoted.len() - 1]
    }

    pub fn source_range(self) -> Range<usize> {
        self.0.source_range()
    }
}

impl Span {
    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

pub enum Scalar<'a> {
    String(Cow<'a, str>),
    Number(Cow<'a, str>),
    Bool(&'a str),
    Null,
}

impl IndexedJson {
    /// Returns the original source on fallback so the normal parser can supply its usual model or diagnostic.
    pub fn try_build_with(source: Cow<'_, str>, validate: impl Fn(&str) -> bool) -> Result<Self, Cow<'_, str>> {
        if source.len() <= FormatLimits::default().max_preview_bytes {
            if let Some(spans) = build_spans(&source, &validate) {
                return Ok(Self { source: source.into_owned().into_boxed_str(), spans, lines: false });
            }
        }
        Err(source)
    }

    /// Indexes JSON Lines with a synthetic array root and original document byte ranges.
    pub fn try_build_lines_with(
        source: Cow<'_, str>,
        max_records: usize,
        validate: impl Fn(&str) -> bool,
    ) -> Result<Self, Cow<'_, str>> {
        if source.len() <= FormatLimits::default().max_preview_bytes {
            if let Some(spans) = build_line_spans(&source, max_records, &validate) {
                return Ok(Self { source: source.into_owned().into_boxed_str(), spans, lines: true });
            }
        }
        Err(source)
    }

    /// Builds the ordinary value on explicit export, including the array wrapper for JSON Lines.
    pub fn to_value(&self) -> serde_json::Result<serde_json::Value> {
        if self.lines {
            self.source
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(serde_json::from_str)
                .collect::<Result<Vec<_>, _>>()
                .map(serde_json::Value::Array)
        } else {
            serde_json::from_str(&self.source)
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn root(&self) -> Node<'_> {
        // Only a validated document with a nonempty index can construct this type.
        Node { tree: self, index: 0 }
    }

    fn text(&self, span: Span) -> &str {
        &self.source[span.range()]
    }
}

impl<'a> Node<'a> {
    fn span(self) -> Span {
        self.tree.spans[self.index]
    }

    /// Exact UTF-8 byte bounds of this value in the source snapshot.
    pub fn source_range(self) -> Range<usize> {
        self.span().range()
    }

    /// Raw JSON slice for this value in the source snapshot.
    pub fn source_text(self) -> &'a str {
        self.tree.text(self.span())
    }

    pub fn is_synthetic(self) -> bool {
        self.tree.lines && self.index == 0
    }

    pub fn container(self) -> Option<(bool, usize)> {
        let span = self.span();
        if self.is_synthetic() {
            return Some((false, span.children as usize));
        }
        match self.tree.source.as_bytes()[span.start as usize] {
            b'{' => Some((true, span.children as usize / 2)),
            b'[' => Some((false, span.children as usize)),
            _ => None,
        }
    }

    /// Yields children in source order. An object key borrows the unescaped spelling between its quotes.
    pub fn children(self) -> impl Iterator<Item = (Option<&'a str>, Self)> {
        self.keyed_children().map(|(key, child)| (key.map(Key::text), child))
    }

    /// As with children, retaining the source bounds of an object key.
    pub fn keyed_children(self) -> impl Iterator<Item = (Option<Key<'a>>, Self)> {
        let object = self.container().is_some_and(|(object, _)| object);
        let limit = self.span().next as usize;
        let mut at = self.index + 1;
        std::iter::from_fn(move || {
            if at >= limit {
                return None;
            }
            let key = if object {
                let key = Key(Self { tree: self.tree, index: at });
                at += 1;
                Some(key)
            } else {
                None
            };
            let child = Self { tree: self.tree, index: at };
            at = child.span().next as usize;
            Some((key, child))
        })
    }

    pub fn scalar(self) -> Option<Scalar<'a>> {
        if self.is_synthetic() {
            return None;
        }
        let raw = self.tree.text(self.span());
        Some(match raw.as_bytes().first()? {
            b'{' | b'[' => return None,
            b'"' if raw.contains('\\') => Scalar::String(serde_json::from_str::<String>(raw).ok()?.into()),
            b'"' => Scalar::String(raw[1..raw.len() - 1].into()),
            b't' | b'f' => Scalar::Bool(raw),
            b'n' => Scalar::Null,
            // Preserve the tree parser's exponent spelling, including its normalised sign and case.
            _ if raw.contains(['e', 'E']) => {
                Scalar::Number(serde_json::from_str::<serde_json::Number>(raw).ok()?.to_string().into())
            }
            _ => Scalar::Number(raw.into()),
        })
    }
}

fn build_spans(source: &str, validate: &impl Fn(&str) -> bool) -> Option<Vec<Span>> {
    let mut spans = Vec::new();
    append_spans(source, 0, &mut spans, &mut Vec::new(), validate)?;
    supports_keys(source, &spans, 0).then_some(spans)
}

fn build_line_spans(source: &str, max_records: usize, validate: &impl Fn(&str) -> bool) -> Option<Vec<Span>> {
    let mut spans = vec![Span { start: 0, end: source.len() as u32, next: 0, children: 0 }];
    let mut open = Vec::new();
    let mut offset = 0;
    let mut records = 0;
    for line in source.split_inclusive('\n') {
        if !line.trim().is_empty() {
            if records == max_records {
                return None;
            }
            append_spans(line, offset, &mut spans, &mut open, validate)?;
            records += 1;
        }
        offset += line.len();
    }
    if !supports_keys(source, &spans, 1) {
        return None;
    }
    spans[0].next = spans.len() as u32;
    spans[0].children = records as u32;
    Some(spans)
}

fn append_spans(
    source: &str,
    offset: usize,
    spans: &mut Vec<Span>,
    open: &mut Vec<usize>,
    validate: &impl Fn(&str) -> bool,
) -> Option<()> {
    // Validate grammar without allocating a value tree. The scanner only records token boundaries.
    if !validate(source) {
        return None;
    }
    let bytes = source.as_bytes();
    let previous = spans.len();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let start = at;
        at += 1;
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' | b',' | b':' => continue,
            b']' | b'}' => {
                let next = spans.len() as u32;
                let parent = spans.get_mut(open.pop()?)?;
                parent.end = (offset + at) as u32;
                parent.next = next;
                continue;
            }
            b'"' => at = string_end(source, start, at)?,
            b'[' | b'{' => {}
            _ => {
                while bytes.get(at).is_some_and(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}')) {
                    at += 1;
                }
            }
        }
        if let Some(&parent) = open.last() {
            spans.get_mut(parent)?.children += 1;
        }
        let index = spans.len();
        spans.push(Span {
            start: (offset + start) as u32,
            end: (offset + at) as u32,
            next: index as u32 + 1,
            children: 0,
        });
        if matches!(byte, b'[' | b'{') {
            if open.len() == MAX_DEPTH {
                return None;
            }
            open.push(index);
        }
    }
    (spans.len() > previous && open.is_empty()).then_some(())
}

fn string_end(source: &str, start: usize, mut at: usize) -> Option<usize> {
    let mut escaped = false;
    while let Some(&byte) = source.as_bytes().get(at) {
        at += 1;
        match byte {
            b'\\' => {
                escaped = true;
                at += 1;
            }
            b'"' => {
                // IgnoredAny may skip Unicode escape decoding. Apply normal string validation when needed.
                if escaped {
                    serde_json::from_str::<String>(source.get(start..at)?).ok()?;
                }
                return Some(at);
            }
            _ => {}
        }
    }
    None
}

fn supports_keys(source: &str, spans: &[Span], first: usize) -> bool {
    let mut seen = HashSet::new();
    for (position, span) in spans.iter().enumerate().skip(first) {
        if source.as_bytes()[span.start as usize] != b'{' {
            continue;
        }
        seen.clear();
        let mut at = position + 1;
        while at < span.next as usize {
            let Some(key) = spans.get(at) else { return false };
            let Some(quoted) = source.get(key.start as usize..key.end as usize) else { return false };
            // The ordinary Value parser handles escaped and repeated keys, plus reserved serde representations.
            if quoted.contains('\\') || quoted.starts_with("\"$serde_json::private::") || !seen.insert(quoted) {
                return false;
            }
            let Some(value) = spans.get(at + 1) else { return false };
            at = value.next as usize;
        }
    }
    true
}
