//! Explicit JSON key sorting, preserving all scalar and key lexemes. Duplicate decoded keys are refused.
//! Validation is delegated to the same parser as the ordinary JSON formatter.
use crate::{json_stream, write_failed, Diagnostic, FormatResult};
use std::fmt::{self, Write};

pub const MAX_INPUT: usize = 1024 * 1024;
const MAX_NODES: usize = 32 * 1024;
const MAX_DEPTH: usize = 64;

enum Node<'a> {
    Leaf(&'a str),
    Array(Vec<Node<'a>>),
    Object(Vec<Member<'a>>),
}

struct Member<'a> {
    decoded: String,
    key: &'a str,
    value: Node<'a>,
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    nodes: usize,
}

fn invalid() -> Diagnostic {
    Diagnostic::new("Cannot sort malformed JSON")
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip(&mut self) {
        while self.peek().is_some_and(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, token: u8) -> bool {
        self.skip();
        if self.peek() == Some(token) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> FormatResult<&'a str> {
        self.skip();
        let start = self.at;
        if !self.eat(b'"') {
            return Err(invalid());
        }
        loop {
            match self.peek().ok_or_else(invalid)? {
                b'"' => {
                    self.at += 1;
                    return self.text.get(start..self.at).ok_or_else(invalid);
                }
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
    }

    fn value(&mut self, depth: usize) -> FormatResult<Node<'a>> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(Diagnostic::new("JSON exceeds the key-sort nesting or node budget"));
        }
        self.skip();
        match self.peek().ok_or_else(invalid)? {
            b'{' => {
                self.at += 1;
                let mut members = Vec::new();
                if !self.eat(b'}') {
                    loop {
                        let key = self.string()?;
                        let decoded: String = serde_json::from_str(key).map_err(|e| Diagnostic::new(e.to_string()))?;
                        if !self.eat(b':') {
                            return Err(invalid());
                        }
                        let value = self.value(depth + 1)?;
                        members.push(Member { decoded, key, value });
                        if self.eat(b'}') {
                            break;
                        }
                        if !self.eat(b',') {
                            return Err(invalid());
                        }
                    }
                }
                members.sort_unstable_by(|a, b| a.decoded.cmp(&b.decoded));
                if members.windows(2).any(|m| m[0].decoded == m[1].decoded) {
                    return Err(Diagnostic::new("JSON contains duplicate object keys; sorting would be ambiguous"));
                }
                Ok(Node::Object(members))
            }
            b'[' => {
                self.at += 1;
                let mut values = Vec::new();
                if !self.eat(b']') {
                    loop {
                        values.push(self.value(depth + 1)?);
                        if self.eat(b']') {
                            break;
                        }
                        if !self.eat(b',') {
                            return Err(invalid());
                        }
                    }
                }
                Ok(Node::Array(values))
            }
            b'"' => Ok(Node::Leaf(self.string()?)),
            _ => {
                let start = self.at;
                while self.peek().is_some_and(|b| !matches!(b, b' ' | b'\n' | b'\r' | b'\t' | b',' | b']' | b'}')) {
                    self.at += 1;
                }
                if start == self.at {
                    return Err(invalid());
                }
                Ok(Node::Leaf(self.text.get(start..self.at).ok_or_else(invalid)?))
            }
        }
    }
}

fn indent(out: &mut dyn Write, depth: usize) -> fmt::Result {
    out.write_char('\n')?;
    for _ in 0..depth {
        out.write_str("  ")?;
    }
    Ok(())
}

fn print(node: &Node<'_>, out: &mut dyn Write, depth: usize) -> fmt::Result {
    match node {
        Node::Leaf(raw) => out.write_str(raw),
        Node::Array(values) => {
            out.write_char('[')?;
            for (i, value) in values.iter().enumerate() {
                if i > 0 {
                    out.write_char(',')?;
                }
                indent(out, depth + 1)?;
                print(value, out, depth + 1)?;
            }
            if !values.is_empty() {
                indent(out, depth)?;
            }
            out.write_char(']')
        }
        Node::Object(members) => {
            out.write_char('{')?;
            for (i, member) in members.iter().enumerate() {
                if i > 0 {
                    out.write_char(',')?;
                }
                indent(out, depth + 1)?;
                out.write_str(member.key)?;
                out.write_str(": ")?;
                print(&member.value, out, depth + 1)?;
            }
            if !members.is_empty() {
                indent(out, depth)?;
            }
            out.write_char('}')
        }
    }
}

/// Sort every object's decoded keys, retain array order and preserve original scalar spelling.
/// Nothing is emitted until the entire bounded document has been validated and checked for duplicates.
pub fn sort_keys_to(text: &str, out: &mut dyn Write) -> FormatResult<()> {
    if text.len() > MAX_INPUT {
        return Err(Diagnostic::new("JSON key sorting is limited to 1 MiB"));
    }
    json_stream::validate(text)?;
    let mut parser = Parser { text, at: 0, nodes: 0 };
    let node = parser.value(0)?;
    parser.skip();
    if parser.at != text.len() {
        return Err(invalid());
    }
    print(&node, out, 0).and_then(|_| out.write_char('\n')).map_err(write_failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursively_sorts_keys_without_changing_numbers_escapes_or_array_order() {
        let src = r#"{"z":[{"b":1E+2,"a":-0.0},2],"\u0061":"\n","big":12345678901234567890123}"#;
        let mut out = String::new();
        sort_keys_to(src, &mut out).unwrap();
        assert!(out.starts_with("{\n  \"\\u0061\": \"\\n\",\n  \"big\": 12345678901234567890123"));
        assert!(out.contains("\"a\": -0.0,\n      \"b\": 1E+2"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(src).unwrap(),
            serde_json::from_str::<serde_json::Value>(&out).unwrap()
        );
        let mut again = String::new();
        sort_keys_to(&out, &mut again).unwrap();
        assert_eq!(again, out);
    }

    #[test]
    fn duplicate_decoded_keys_invalid_documents_and_budgets_are_rejected_before_output() {
        for src in [r#"{"a":1,"\u0061":2}"#, r#"{"a": ["#] {
            let mut out = String::new();
            assert!(sort_keys_to(src, &mut out).is_err());
            assert!(out.is_empty());
        }
        let mut out = String::new();
        let deep = format!("{}0{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(sort_keys_to(&deep, &mut out).is_err());
        assert!(out.is_empty());
        assert!(sort_keys_to(&" ".repeat(MAX_INPUT + 1), &mut out).is_err());
    }
}
