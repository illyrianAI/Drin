use super::*;
use serde_json::Value;

fn as_value(node: Node<'_>) -> Value {
    if let Some((object, _)) = node.container() {
        if object {
            return Value::Object(node.children().map(|(k, v)| (k.unwrap().to_owned(), as_value(v))).collect());
        }
        return Value::Array(node.children().map(|(_, v)| as_value(v)).collect());
    }
    match node.scalar().unwrap() {
        Scalar::String(s) => Value::String(s.into_owned()),
        Scalar::Number(n) => serde_json::from_str(&n).unwrap(),
        Scalar::Bool(b) => Value::Bool(b == "true"),
        Scalar::Null => Value::Null,
    }
}

#[test]
fn indexed_nodes_match_the_value_tree_and_keep_object_order() {
    for text in [
        "0",
        "-0",
        "-0.0",
        "1E28",
        "1e-02",
        "true",
        "false",
        "null",
        "[]",
        "{}",
        r#""plain""#,
        r#""\uD83D\uDE00\u2603\n\"quoted\"\\""#,
        r#"{"β":[100,{"key":"a\nb","empty":{}},[],true,-0],"a":12345678901234567890123}"#,
    ] {
        let tree = try_build(Cow::Borrowed(text)).unwrap();
        let wanted = serde_json::from_str::<Value>(text).unwrap();
        assert_eq!(as_value(tree.root()), wanted, "{text}");
        assert_eq!(tree.source(), text);
        assert_eq!(tree.root().children().count(), tree.root().container().map_or(0, |(_, n)| n));
        if text.starts_with("{\"β") {
            assert_eq!(tree.root().children().map(|(key, _)| key.unwrap()).collect::<Vec<_>>(), ["β", "a"]);
        }
    }
    let exponent = try_build(Cow::Borrowed("1E28")).unwrap();
    let Some(Scalar::Number(label)) = exponent.root().scalar() else { panic!("expected number") };
    assert_eq!(label, serde_json::from_str::<Value>("1E28").unwrap().to_string());
}

#[test]
fn fallback_keeps_the_original_source_for_unsupported_or_invalid_input() {
    for text in [
        "",
        "{",
        "[1,2,]",
        r#"{"x":1,"x":2}"#,
        r#"{"\u0078":1}"#,
        r#"{"$serde_json::private::Number":"1"}"#,
        r#""\uD800""#,
        r#"{"a":"\uD800"}"#,
    ] {
        let rejected = try_build(Cow::Borrowed(text)).unwrap_err();
        assert_eq!(rejected, text);
    }
    let deep = format!("{}null{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
    let limit = FormatLimits::default().max_preview_bytes;
    for text in [deep, " ".repeat(limit + 1)] {
        assert_eq!(try_build(Cow::Owned(text.clone())).unwrap_err(), text);
    }
}

#[test]
fn key_and_value_ranges_follow_the_exact_source_bytes() {
    let source = r#" {"é": [0, {"é": "same"}], "β": "same"} "#;
    let tree = try_build(source.into()).unwrap();
    let root = tree.root();
    let (key, array) = root.keyed_children().next().unwrap();
    let key = key.unwrap();
    assert_eq!(key.text(), "é");
    assert_eq!(&source[key.source_range()], r#""é""#);
    assert_eq!(&source[array.source_range()], r#"[0, {"é": "same"}]"#);
    let object = array.keyed_children().nth(1).unwrap();
    assert!(object.0.is_none());
    let (nested, value) = object.1.keyed_children().next().unwrap();
    let (last_key, last_value) = root.keyed_children().nth(1).unwrap();
    assert_eq!(&source[nested.unwrap().source_range()], r#""é""#);
    assert_eq!(&source[last_key.unwrap().source_range()], r#""β""#);
    assert_eq!(&source[value.source_range()], r#""same""#);
    assert_eq!(&source[last_value.source_range()], r#""same""#);
    assert!(value.source_range().end < last_value.source_range().start);
}

#[test]
fn json_lines_index_keeps_offsets_and_exports_the_original_values() {
    use crate::Format;

    let input = "\r\n{\"β\": [true, null]}\r\n\n 42 \n\"雪\"";
    let indexed = try_build_lines(input.into()).unwrap();
    let root = indexed.root();
    assert!(root.is_synthetic());
    assert_eq!(root.container(), Some((false, 3)));
    let records: Vec<_> = root.children().map(|(_, child)| &input[child.source_range()]).collect();
    assert_eq!(records, ["{\"β\": [true, null]}", "42", "\"雪\""]);
    let crate::Preview::Tree(wanted) = crate::ndjson::Ndjson.preview(input).unwrap() else { panic!() };
    assert_eq!(indexed.to_value().unwrap(), wanted);
    assert_eq!(try_build_lines(" \r\n".into()).unwrap().root().container(), Some((false, 0)));

    for bad in ["{}\n{bad}\n", "1 2\n", "[\n1\n]\n", "{\"x\":1,\"x\":2}\n"] {
        assert_eq!(try_build_lines(Cow::Borrowed(bad)).unwrap_err(), bad);
    }
    let too_many = "0\n".repeat(crate::ndjson::PREVIEW_RECORDS + 1);
    assert!(try_build_lines(too_many.into()).is_err());
}
