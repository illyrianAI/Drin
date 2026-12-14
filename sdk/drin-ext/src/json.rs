//! A small JSON value with a writer and a depth-limited reader: enough for metas, settings and preview trees,
//! without pulling a dependency into every extension.

use std::fmt::Write as _;

mod parser;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    /// Keys in insertion order.
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn object(pairs: impl IntoIterator<Item = (impl Into<String>, Json)>) -> Json {
        Json::Object(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Number(n) if n.fract() == 0.0 && n.abs() < 9.0e15 => Some(*n as i64),
            _ => None,
        }
    }

    /// Compact JSON text.
    pub fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Number(n) if n.is_finite() => {
                let _ = write!(out, "{n}");
            }
            Json::Number(_) => out.push_str("null"),
            Json::String(s) => write_str(s, out),
            Json::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Json::Object(pairs) => {
                out.push('{');
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_str(k, out);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }

    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    /// Parses JSON text; `None` for anything malformed or nested deeper than 64 levels.
    pub fn parse(text: &str) -> Option<Json> {
        parser::parse(text)
    }
}

impl From<&str> for Json {
    fn from(s: &str) -> Self {
        Json::String(s.to_owned())
    }
}
impl From<String> for Json {
    fn from(s: String) -> Self {
        Json::String(s)
    }
}
impl From<bool> for Json {
    fn from(b: bool) -> Self {
        Json::Bool(b)
    }
}
impl From<i64> for Json {
    fn from(n: i64) -> Self {
        Json::Number(n as f64)
    }
}
impl From<f64> for Json {
    fn from(n: f64) -> Self {
        Json::Number(n)
    }
}

fn write_str(s: &str, out: &mut String) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let escaped = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0..=0x1f => {
                if i > start {
                    out.push_str(&s[start..i]);
                }
                let _ = write!(out, "\\u{:04x}", b);
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        if i > start {
            out.push_str(&s[start..i]);
        }
        out.push_str(escaped);
        start = i + 1;
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_values_and_escapes() {
        let v = Json::object([
            ("s", Json::from("a\"b\\c\nd\u{1}é")),
            ("n", Json::from(-12)),
            ("f", Json::from(1.5)),
            ("b", Json::from(true)),
            ("z", Json::Null),
            ("a", Json::Array(vec![Json::from(1), Json::object([("k", Json::from("v"))])])),
        ]);
        let text = v.to_json();
        assert_eq!(Json::parse(&text), Some(v.clone()));
        assert_eq!(v.get("n").and_then(Json::as_i64), Some(-12));
        assert_eq!(v.get("b").and_then(Json::as_bool), Some(true));
        assert_eq!(v.get("s").and_then(Json::as_str), Some("a\"b\\c\nd\u{1}é"));
        assert_eq!(Json::Number(f64::NAN).to_json(), "null");
    }

    #[test]
    fn parses_host_metas_and_refuses_garbage() {
        let v = Json::parse(r#" {"settings": {"wrap": 76, "on": false, "name": "x\u00e9"}} "#).unwrap();
        assert_eq!(v.get("settings").and_then(|s| s.get("wrap")).and_then(Json::as_i64), Some(76));
        assert_eq!(v.get("settings").and_then(|s| s.get("name")).and_then(Json::as_str), Some("xé"));
        for bad in ["", "{", "[1,]", "{\"a\" 1}", "tru", "\"unterminated", "{} x", "\"\\q\""] {
            assert_eq!(Json::parse(bad), None, "{bad:?}");
        }
        let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
        assert_eq!(Json::parse(&deep), None, "depth limit");
        assert_eq!(Json::parse("[]"), Some(Json::Array(vec![])));
    }

    #[test]
    fn enforces_json_number_string_and_surrogate_grammar() {
        for bad in [
            "\u{b}0",
            "0\u{c}",
            "+1",
            "01",
            "-",
            "1.",
            "1e",
            "1e+",
            "1e999",
            "\"raw\u{1}\"",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
        ] {
            assert_eq!(Json::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Json::parse("1"), Some(Json::Number(1.0)));
        assert_eq!(Json::parse("-0.25e+2"), Some(Json::Number(-25.0)));
        assert_eq!(Json::parse("\"\\ud834\\udd1e\""), Some(Json::from("𝄞")));
        for text in ["aéé", "éa界", "a界é", "𐀀éa", "界𐀀é"] {
            let value = Json::from(text);
            assert_eq!(Json::parse(&value.to_json()), Some(value), "{text:?}");
        }
    }
}
