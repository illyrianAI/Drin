//! Typing of YAML scalars (the 1.2 core schema): plain `null`/`true`/`12`/`1.5` become JSON values, anything quoted,
//! block-styled or tagged `!!str` stays a string.

use saphyr_parser::{ScalarStyle, Tag};
use serde_json::{Number, Value};

pub fn resolve(text: &str, style: ScalarStyle, tag: Option<&Tag>) -> Value {
    let plain = matches!(style, ScalarStyle::Plain);
    match tag.map(|t| t.suffix.as_str()) {
        Some("str") => return Value::String(text.to_owned()),
        Some("int") | Some("float") | Some("bool") | Some("null") => return typed(text),
        Some(_) => return Value::String(text.to_owned()), // custom tags: show the text
        None => {}
    }
    if plain {
        typed(text)
    } else {
        Value::String(text.to_owned())
    }
}

fn typed(text: &str) -> Value {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => number(text).unwrap_or_else(|| Value::String(text.to_owned())),
    }
}

fn number(text: &str) -> Option<Value> {
    if let Some(hex) = text.strip_prefix("0x") {
        return u64::from_str_radix(hex, 16).ok().map(Value::from);
    }
    if let Some(oct) = text.strip_prefix("0o") {
        return u64::from_str_radix(oct, 8).ok().map(Value::from);
    }
    if !looks_numeric(text) {
        return None;
    }
    let digits = text.strip_prefix('+').unwrap_or(text);
    if let Ok(i) = digits.parse::<i64>() {
        return Some(Value::from(i));
    }
    if let Ok(u) = digits.parse::<u64>() {
        return Some(Value::from(u));
    }
    digits.parse::<f64>().ok().and_then(Number::from_f64).map(Value::Number)
}

/// `[-+]? (digits [. digits*] | . digits) ([eE] [-+]? digits)?` — a plain `1_000`, `1.2.3` or `inf` is text.
fn looks_numeric(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    let int_digits = b.get(i..).map_or(0, |r| r.iter().take_while(|c| c.is_ascii_digit()).count());
    i += int_digits;
    let mut frac_digits = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        frac_digits = b.get(i..).map_or(0, |r| r.iter().take_while(|c| c.is_ascii_digit()).count());
        i += frac_digits;
    }
    if int_digits + frac_digits == 0 {
        return false;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'-' | b'+')) {
            i += 1;
        }
        let exp = b.get(i..).map_or(0, |r| r.iter().take_while(|c| c.is_ascii_digit()).count());
        if exp == 0 {
            return false;
        }
        i += exp;
    }
    i == b.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plain(s: &str) -> Value {
        resolve(s, ScalarStyle::Plain, None)
    }

    #[test]
    fn plain_scalars_are_typed() {
        for null in ["", "~", "null", "Null", "NULL"] {
            assert_eq!(plain(null), Value::Null, "{null:?}");
        }
        assert_eq!((plain("true"), plain("False"), plain("TRUE")), (json!(true), json!(false), json!(true)));
        assert_eq!((plain("42"), plain("-7"), plain("+3"), plain("007")), (json!(42), json!(-7), json!(3), json!(7)));
        assert_eq!(
            (plain("1.5"), plain("-0.25"), plain(".5"), plain("2e3"), plain("1.")),
            (json!(1.5), json!(-0.25), json!(0.5), json!(2000.0), json!(1.0))
        );
        assert_eq!((plain("0x1F"), plain("0o17")), (json!(31), json!(15)));
        assert_eq!(plain("18446744073709551615"), json!(18_446_744_073_709_551_615u64));
    }

    #[test]
    fn things_that_only_look_numeric_stay_text() {
        for text in [
            "1_000", "1.2.3", "inf", ".inf", ".nan", "e5", "-", "+", ".", "1e", "1e+", "0xZZ", "12abc", "yes", "no",
            "on", "1 2",
        ] {
            assert_eq!(plain(text), json!(text), "{text:?}");
        }
        assert_eq!(plain("1e999"), json!("1e999"), "a float JSON cannot hold stays text");
    }

    #[test]
    fn quoted_block_and_str_tagged_scalars_are_strings() {
        for style in [ScalarStyle::SingleQuoted, ScalarStyle::DoubleQuoted, ScalarStyle::Literal, ScalarStyle::Folded] {
            assert_eq!(resolve("123", style, None), json!("123"));
            assert_eq!(resolve("true", style, None), json!("true"));
        }
        let tag = |s: &str| Tag { handle: "tag:yaml.org,2002:".into(), suffix: s.into() };
        assert_eq!(resolve("123", ScalarStyle::Plain, Some(&tag("str"))), json!("123"));
        assert_eq!(resolve("123", ScalarStyle::DoubleQuoted, Some(&tag("int"))), json!(123));
        assert_eq!(resolve("true", ScalarStyle::Plain, Some(&tag("custom"))), json!("true"));
    }
}
