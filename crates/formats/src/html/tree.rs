//! A compact arena tree built from the token stream. Building is iterative (an explicit stack of open elements), the
//! nesting depth is capped, and text/names/attributes stay as ranges into the source.

use super::lex::{Attr, Lexer, Span, Token};

pub const NONE: u32 = u32::MAX;
/// Deeper nesting is refused: real pages stay far below this, and it bounds every later recursive walk.
pub const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Root,
    Text,
    Comment,
    Doctype,
    Element,
}

#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub kind: Kind,
    /// Text/comment/doctype content, or the element's tag name (as written).
    pub span: Span,
    /// Elements: range into `Tree::attrs`.
    pub attrs: (u32, u32),
    /// Elements: the source between the start tag and the end tag (raw, for `pre`/`script`/`style`).
    pub inner: Span,
    pub first: u32,
    pub last: u32,
    pub next: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BuildError {
    TooDeep,
    TooLarge,
}

impl BuildError {
    pub fn message(&self) -> String {
        match self {
            Self::TooDeep => format!("HTML is nested more than {MAX_DEPTH} levels deep"),
            Self::TooLarge => "HTML is too large to process".to_owned(),
        }
    }
}

pub struct Tree<'a> {
    pub src: &'a str,
    pub nodes: Vec<Node>,
    pub attrs: Vec<Attr>,
}

const VOID: [&str; 14] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "param"];

const CLOSES_P: [&str; 28] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "div",
    "dl",
    "fieldset",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

fn is(name: &str, list: &[&str]) -> bool {
    list.iter().any(|n| name.eq_ignore_ascii_case(n))
}

pub fn is_void(name: &str) -> bool {
    is(name, &VOID)
}

/// Does a new `<new>` start implicitly end the open `<open>` element (HTML's optional end tags)?
fn implicitly_closes(open: &str, new: &str) -> bool {
    if open.eq_ignore_ascii_case("li") {
        is(new, &["li"])
    } else if open.eq_ignore_ascii_case("dt") || open.eq_ignore_ascii_case("dd") {
        is(new, &["dt", "dd"])
    } else if open.eq_ignore_ascii_case("p") {
        is(new, &CLOSES_P)
    } else if open.eq_ignore_ascii_case("option") {
        is(new, &["option", "optgroup"])
    } else if open.eq_ignore_ascii_case("optgroup") {
        is(new, &["optgroup"])
    } else if open.eq_ignore_ascii_case("tr") {
        is(new, &["tr", "tbody", "thead", "tfoot"])
    } else if open.eq_ignore_ascii_case("td") || open.eq_ignore_ascii_case("th") {
        is(new, &["td", "th", "tr", "tbody", "thead", "tfoot"])
    } else if open.eq_ignore_ascii_case("thead")
        || open.eq_ignore_ascii_case("tbody")
        || open.eq_ignore_ascii_case("tfoot")
    {
        is(new, &["tbody", "thead", "tfoot"])
    } else if open.eq_ignore_ascii_case("head") {
        is(new, &["body"])
    } else {
        false
    }
}

impl<'a> Tree<'a> {
    pub fn root(&self) -> &Node {
        &self.nodes[0]
    }

    pub fn node(&self, id: u32) -> Option<&Node> {
        self.nodes.get(id as usize)
    }

    pub fn name(&self, node: &Node) -> &'a str {
        node.span.get(self.src)
    }

    pub fn attributes(&self, node: &Node) -> &[Attr] {
        self.attrs.get(node.attrs.0 as usize..node.attrs.1 as usize).unwrap_or(&[])
    }

    /// Child ids in order.
    #[cfg(test)]
    pub fn children(&self, node: &Node) -> impl Iterator<Item = (u32, &Node)> {
        let mut at = node.first;
        std::iter::from_fn(move || {
            let id = at;
            let n = self.node(id)?;
            at = n.next;
            Some((id, n))
        })
    }

    pub fn build(src: &'a str) -> Result<Self, BuildError> {
        if src.len() >= u32::MAX as usize / 2 {
            return Err(BuildError::TooLarge);
        }
        let mut tree = Self { src, nodes: Vec::new(), attrs: Vec::new() };
        tree.nodes.push(Node {
            kind: Kind::Root,
            span: Span::default(),
            attrs: (0, 0),
            inner: Span::new(0, src.len()),
            first: NONE,
            last: NONE,
            next: NONE,
        });
        let mut open: Vec<u32> = Vec::new(); // element ids, innermost last
        let mut lexer = Lexer::new(src);
        let mut attrs = Vec::new();
        while let Some(token) = lexer.next(&mut attrs) {
            match token {
                Token::Text(span) => tree.leaf(&open, Kind::Text, span),
                Token::Comment(span) => tree.leaf(&open, Kind::Comment, span),
                Token::Doctype(span) => tree.leaf(&open, Kind::Doctype, span),
                Token::Start { name, attrs: (from, to), self_closing, start, end } => {
                    let new_name = name.get(src);
                    while let Some(&top) = open.last() {
                        let top_name = tree.nodes.get(top as usize).map_or("", |n| n.span.get(src));
                        if !implicitly_closes(top_name, new_name) {
                            break;
                        }
                        tree.close(top, start);
                        open.pop();
                    }
                    let first_attr = tree.attrs.len() as u32;
                    tree.attrs.extend(attrs.get(from..to).unwrap_or(&[]));
                    let id = tree.nodes.len() as u32;
                    let leaf = self_closing || is_void(new_name);
                    tree.nodes.push(Node {
                        kind: Kind::Element,
                        span: name,
                        attrs: (first_attr, tree.attrs.len() as u32),
                        inner: Span::new(end, if leaf { end } else { src.len() }),
                        first: NONE,
                        last: NONE,
                        next: NONE,
                    });
                    tree.append(open.last().copied().unwrap_or(0), id);
                    if !leaf {
                        open.push(id);
                        if open.len() > MAX_DEPTH {
                            return Err(BuildError::TooDeep);
                        }
                    }
                    attrs.clear();
                }
                Token::End { name, start } => {
                    let wanted = name.get(src);
                    let found = open.iter().rposition(|id| {
                        tree.nodes.get(*id as usize).is_some_and(|n| n.span.get(src).eq_ignore_ascii_case(wanted))
                    });
                    if let Some(index) = found {
                        for id in open.drain(index..).rev() {
                            tree.close(id, start);
                        }
                    }
                }
            }
        }
        Ok(tree)
    }

    fn close(&mut self, id: u32, at: usize) {
        if let Some(node) = self.nodes.get_mut(id as usize) {
            node.inner.end = at as u32;
        }
    }

    fn leaf(&mut self, open: &[u32], kind: Kind, span: Span) {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node {
            kind,
            span,
            attrs: (0, 0),
            inner: Span::default(),
            first: NONE,
            last: NONE,
            next: NONE,
        });
        self.append(open.last().copied().unwrap_or(0), id);
    }

    fn append(&mut self, parent: u32, child: u32) {
        let last = self.nodes.get(parent as usize).map_or(NONE, |p| p.last);
        if let Some(l) = self.nodes.get_mut(last as usize) {
            l.next = child;
        } else if let Some(p) = self.nodes.get_mut(parent as usize) {
            p.first = child;
        }
        if let Some(p) = self.nodes.get_mut(parent as usize) {
            p.last = child;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tag(child child)` outline of the whole tree.
    fn outline(src: &str) -> String {
        fn walk(t: &Tree, node: &Node, out: &mut String) {
            let kids: Vec<_> = t.children(node).collect();
            for (i, (_, k)) in kids.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                match k.kind {
                    Kind::Element => {
                        out.push_str(&t.name(k).to_ascii_lowercase());
                        if k.first != NONE {
                            out.push('(');
                            walk(t, k, out);
                            out.push(')');
                        }
                    }
                    Kind::Text => out.push_str(&format!("{:?}", k.span.get(t.src))),
                    Kind::Comment => out.push_str("<!>"),
                    Kind::Doctype => out.push_str("<doctype>"),
                    Kind::Root => {}
                }
            }
        }
        let tree = Tree::build(src).unwrap();
        let mut out = String::new();
        walk(&tree, tree.root(), &mut out);
        out
    }

    #[test]
    fn nesting_void_elements_and_stray_end_tags() {
        assert_eq!(outline("<div><p>a<br>b</p></div></span>"), "div(p(\"a\" br \"b\"))");
        assert_eq!(outline("<a><b></a>x"), "a(b) \"x\"", "an end tag closes everything above its element");
        assert_eq!(outline("<A><B></b></a>"), "a(b)", "tag names are case-insensitive");
    }

    #[test]
    fn optional_end_tags_close_elements_implicitly() {
        assert_eq!(outline("<ul><li>a<li>b</ul>"), "ul(li(\"a\") li(\"b\"))");
        assert_eq!(outline("<p>a<p>b<div>c</div>"), "p(\"a\") p(\"b\") div(\"c\")");
        assert_eq!(outline("<table><tr><td>1<td>2<tr><td>3</table>"), "table(tr(td(\"1\") td(\"2\")) tr(td(\"3\")))");
        assert_eq!(outline("<dl><dt>a<dd>b<dt>c</dl>"), "dl(dt(\"a\") dd(\"b\") dt(\"c\"))");
        assert_eq!(outline("<select><option>a<option>b</select>"), "select(option(\"a\") option(\"b\"))");
        assert_eq!(outline("<head><title>t</title><body>x"), "head(title(\"t\")) body(\"x\")");
    }

    #[test]
    fn raw_ranges_cover_the_source_between_the_tags() {
        let src = "<pre>a <b>b</b>\n c</pre><p>x";
        let t = Tree::build(src).unwrap();
        let pre = t.children(t.root()).next().unwrap().1;
        assert_eq!(pre.inner.get(src), "a <b>b</b>\n c");
        let p = t.children(t.root()).nth(1).unwrap().1;
        assert_eq!(p.inner.get(src), "x", "an unclosed element runs to the end");
    }

    #[test]
    fn comments_doctype_and_self_closing_tags() {
        assert_eq!(outline("<!doctype html><!--c--><svg><path/></svg>"), "<doctype> <!> svg(path)");
    }

    #[test]
    fn nesting_beyond_the_cap_is_an_error_not_a_stack_overflow() {
        let deep = "<div>".repeat(MAX_DEPTH + 1);
        assert_eq!(Tree::build(&deep).err(), Some(BuildError::TooDeep));
        let ok = "<div>".repeat(MAX_DEPTH);
        assert!(Tree::build(&ok).is_ok());
        let huge = "<b>".repeat(2_000_000);
        assert_eq!(
            Tree::build(&huge).err(),
            Some(BuildError::TooDeep),
            "refused after 257 levels, not after reading it all"
        );
        assert!(!BuildError::TooDeep.message().is_empty() && !BuildError::TooLarge.message().is_empty());
    }

    #[test]
    fn a_hundred_thousand_flat_siblings_build_in_linear_memory_and_time() {
        let src = "<i>x</i>".repeat(100_000);
        let start = std::time::Instant::now();
        let t = Tree::build(&src).unwrap();
        assert_eq!(t.children(t.root()).count(), 100_000);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn attributes_are_stored_per_element() {
        let src = "<a href=x id=y><b c=d></b></a>";
        let t = Tree::build(src).unwrap();
        let a = t.children(t.root()).next().unwrap().1;
        let names: Vec<_> = t.attributes(a).iter().map(|x| x.name.get(src)).collect();
        assert_eq!(names, ["href", "id"]);
        let b = t.children(a).next().unwrap().1;
        assert_eq!(t.attributes(b).len(), 1);
    }
}
