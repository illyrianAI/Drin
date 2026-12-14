//! Serialising the tree: indented HTML text and the JSON preview. Recursion depth is bounded by `MAX_DEPTH`.

use super::tree::{Kind, Node, Tree};
use serde_json::{json, Map, Value};
use std::{borrow::Cow, fmt};

/// Elements whose content is kept exactly as written.
const RAW: [&str; 4] = ["script", "style", "pre", "textarea"];
const SPACES: &str = "                                                                ";

fn is_raw(name: &str) -> bool {
    RAW.iter().any(|r| name.eq_ignore_ascii_case(r))
}

fn write_pad(out: &mut dyn fmt::Write, depth: usize) -> fmt::Result {
    let mut remaining = depth * 2;
    while remaining > 0 {
        let n = remaining.min(SPACES.len());
        out.write_str(&SPACES[..n])?;
        remaining -= n;
    }
    Ok(())
}

/// Writes `s` with ASCII uppercase letters lowercased, without allocating a `String`.
fn write_ascii_lowercase(out: &mut dyn fmt::Write, s: &str) -> fmt::Result {
    let mut rest = s;
    while let Some(pos) = rest.bytes().position(|b| b.is_ascii_uppercase()) {
        if pos > 0 {
            out.write_str(&rest[..pos])?;
        }
        out.write_char(char::from(rest.as_bytes()[pos].to_ascii_lowercase()))?;
        rest = &rest[pos + 1..];
    }
    if !rest.is_empty() {
        out.write_str(rest)?;
    }
    Ok(())
}

/// Whitespace runs become single spaces; leading/trailing whitespace is dropped.
fn write_collapsed(out: &mut dyn fmt::Write, text: &str) -> fmt::Result {
    for (i, word) in text.split_whitespace().enumerate() {
        if i > 0 {
            out.write_char(' ')?;
        }
        out.write_str(word)?;
    }
    Ok(())
}

fn collapsed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let _ = write_collapsed(&mut out, text);
    out
}

/// Children that carry content: non-blank text, elements, comments, doctype.
fn meaningful<'t>(tree: &'t Tree, node: &Node) -> impl Iterator<Item = &'t Node> + use<'t> {
    let mut at = node.first;
    std::iter::from_fn(move || {
        while let Some(n) = tree.node(at) {
            at = n.next;
            let keep = match n.kind {
                Kind::Text => !n.span.get(tree.src).trim().is_empty(),
                Kind::Element | Kind::Comment | Kind::Doctype => true,
                Kind::Root => false,
            };
            if keep {
                return Some(n);
            }
        }
        None
    })
}

fn write_open_tag(tree: &Tree, node: &Node, out: &mut dyn fmt::Write) -> fmt::Result {
    out.write_char('<')?;
    write_ascii_lowercase(out, tree.name(node))?;
    for attr in tree.attributes(node) {
        out.write_char(' ')?;
        write_ascii_lowercase(out, attr.name.get(tree.src))?;
        out.write_str("=\"")?;
        let mut val = attr.value.map_or("", |v| v.get(tree.src));
        while let Some(q) = val.find('"') {
            out.write_str(&val[..q])?;
            out.write_str("&quot;")?;
            val = &val[q + 1..];
        }
        out.write_str(val)?;
        out.write_char('"')?;
    }
    out.write_char('>')
}

/// Indented, normalised HTML streamed directly into `out`.
pub fn format_to(tree: &Tree, out: &mut dyn fmt::Write) -> fmt::Result {
    for node in meaningful(tree, tree.root()) {
        write_node(tree, node, 0, out)?;
    }
    Ok(())
}

fn write_node(tree: &Tree, node: &Node, depth: usize, out: &mut dyn fmt::Write) -> fmt::Result {
    write_pad(out, depth)?;
    match node.kind {
        Kind::Text => {
            write_collapsed(out, node.span.get(tree.src))?;
            out.write_char('\n')
        }
        Kind::Comment => {
            out.write_str("<!--")?;
            out.write_str(node.span.get(tree.src))?;
            out.write_str("-->\n")
        }
        Kind::Doctype => {
            let text = node.span.get(tree.src).trim();
            out.write_str("<!DOCTYPE")?;
            if !text.is_empty() {
                out.write_char(' ')?;
                if text.eq_ignore_ascii_case("html") {
                    out.write_str("html")?;
                } else {
                    out.write_str(text)?;
                }
            }
            out.write_str(">\n")
        }
        Kind::Element => write_element(tree, node, depth, out),
        Kind::Root => Ok(()),
    }
}

fn write_element(tree: &Tree, node: &Node, depth: usize, out: &mut dyn fmt::Write) -> fmt::Result {
    let name = tree.name(node);
    write_open_tag(tree, node, out)?;
    if super::tree::is_void(name) {
        return out.write_char('\n');
    }
    if is_raw(name) {
        out.write_str(node.inner.get(tree.src))?;
        return close_tag(name, out);
    }
    if meaningful(tree, node).all(|k| k.kind == Kind::Text) {
        for (i, k) in meaningful(tree, node).enumerate() {
            if i > 0 {
                out.write_char(' ')?;
            }
            write_collapsed(out, k.span.get(tree.src))?;
        }
        close_tag(name, out)
    } else {
        out.write_char('\n')?;
        for k in meaningful(tree, node) {
            write_node(tree, k, depth + 1, out)?;
        }
        write_pad(out, depth)?;
        close_tag(name, out)
    }
}

fn close_tag(name: &str, out: &mut dyn fmt::Write) -> fmt::Result {
    out.write_str("</")?;
    write_ascii_lowercase(out, name)?;
    out.write_str(">\n")
}

/// The common character references; anything else is left as written.
pub fn decode_entities(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let decoded = rest.as_bytes().iter().take(11).position(|&b| b == b';').and_then(|semi| {
            let body = &rest[1..semi];
            let ch = match body {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                "copy" => Some('©'),
                "reg" => Some('®'),
                "hellip" => Some('…'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                _ => body.strip_prefix('#').and_then(|n| {
                    match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => n.parse().ok(),
                    }
                    .and_then(char::from_u32)
                }),
            };
            ch.map(|c| (c, semi))
        });
        match decoded {
            Some((c, semi)) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The preview tree: `{tag, attrs?, children?}` objects, text as strings, comments as `{comment}`.
pub fn preview(tree: &Tree) -> Value {
    Value::Array(meaningful(tree, tree.root()).filter_map(|n| to_value(tree, n)).collect())
}

fn to_value(tree: &Tree, node: &Node) -> Option<Value> {
    match node.kind {
        Kind::Text => Some(Value::String(decode_entities(&collapsed(node.span.get(tree.src))).into_owned())),
        Kind::Comment => Some(json!({ "comment": node.span.get(tree.src) })),
        Kind::Element => {
            let mut obj = Map::new();
            obj.insert("tag".into(), tree.name(node).to_ascii_lowercase().into());
            let attrs: Map<String, Value> = tree
                .attributes(node)
                .iter()
                .map(|a| {
                    let value = decode_entities(a.value.map_or("", |v| v.get(tree.src))).into_owned();
                    (a.name.get(tree.src).to_ascii_lowercase(), Value::String(value))
                })
                .collect();
            if !attrs.is_empty() {
                obj.insert("attrs".into(), Value::Object(attrs));
            }
            let children: Vec<Value> = meaningful(tree, node).filter_map(|n| to_value(tree, n)).collect();
            if !children.is_empty() {
                obj.insert("children".into(), Value::Array(children));
            }
            Some(Value::Object(obj))
        }
        Kind::Doctype | Kind::Root => None,
    }
}
