use super::*;
use serde_json::json;

fn value(text: &str) -> Value {
    let Preview::Tree(v) = Yaml.preview(text).unwrap() else { panic!("not a tree") };
    v
}

#[test]
fn preview_and_errors() {
    let v = value("a:\n  - 1\n  - x\n");
    assert_eq!(v["a"][1], "x");
    assert!(Yaml.validate("a: [1, 2\n").is_err());
    assert!(Yaml.preview("a: [1, 2\n").is_err());
}

#[test]
fn format_keeps_comments() {
    assert_eq!(Yaml.format("# c\na: 1   \n\n\n").unwrap(), "# c\na: 1\n");
    assert!(Yaml.format("a: [1, 2\n").is_err());
}

#[test]
fn format_preserves_block_scalar_content() {
    let text = "text: |+\n  hello  \n  world\n\n";
    assert_eq!(Yaml.format(text).unwrap(), text);
}

#[test]
fn a_realistic_document_becomes_the_expected_tree() {
    let text = "name: Drin\nversion: 1.5\ncount: 3\nok: true\nnothing: ~\nlist:\n  - a\n  - 'b'\n  - \"c\"\n  - {x: 1, y: [2, 3]}\ntext: |\n  line1\n  line2\nfolded: >\n  a\n  b\n";
    assert_eq!(
        value(text),
        json!({
            "name": "Drin", "version": 1.5, "count": 3, "ok": true, "nothing": null,
            "list": ["a", "b", "c", {"x": 1, "y": [2, 3]}],
            "text": "line1\nline2\n", "folded": "a b\n"
        })
    );
}

#[test]
fn key_order_is_preserved_and_non_string_keys_become_text() {
    let v = value("z: 1\na: 2\nm: 3\n1: one\ntrue: yes\n? [a, b]\n: pair\n");
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["z", "a", "m", "1", "true", "[\"a\",\"b\"]"]);
}

#[test]
fn anchors_and_aliases_expand_and_merge_keys_stay_visible() {
    let v = value("base: &b {x: 1, y: [1, 2]}\ncopy: *b\nlist: [&s text, *s, *s]\nmerged:\n  <<: *b\n  z: 3\n");
    assert_eq!(v["copy"], json!({"x": 1, "y": [1, 2]}));
    assert_eq!(v["list"], json!(["text", "text", "text"]));
    assert_eq!(v["merged"]["z"], 3);
    assert!(v["merged"].get("<<").is_some(), "merge keys are shown, not applied");
}

#[test]
fn several_documents_become_an_array_and_empty_input_is_null() {
    assert_eq!(value("a: 1\n---\nb: 2\n"), json!([{"a": 1}, {"b": 2}]));
    assert_eq!(value("---\nonly\n"), json!("only"));
    assert_eq!(value(""), Value::Null);
    assert_eq!(value("# just a comment\n"), Value::Null);
    assert!(Yaml.validate("a: 1\n---\nb: 2\n").is_ok());
}

#[test]
fn errors_carry_a_one_based_line_and_column() {
    let err = Yaml.validate("a: 1\nb: [1, 2\nc: 3\n").unwrap_err();
    let pos = err.pos.expect("a position");
    assert!(pos.line >= 2 && pos.col >= 1, "{err:?}");
    // Leading tab at root is accepted by saphyr-parser as a sequence, while tab indentation inside a mapping errors.
    assert!(Yaml.validate("\t- bad tab").is_ok());
    assert_eq!(value("\t- bad tab"), json!(["bad tab"]));
    let tab_err = Yaml.validate("a: 1\n\tb: 2\n").unwrap_err();
    let tab_pos = tab_err.pos.expect("tab error carries a position");
    assert_eq!((tab_pos.line, tab_pos.col), (1, 4), "{tab_err:?}");
    assert!(tab_err.message.contains("tab"), "{tab_err:?}");
}

#[test]
fn duplicate_keys_are_reported_by_both_validate_and_preview() {
    for text in [
        "a: 1\nb: 2\na: 3\n",
        "{a: 1, a: 2}",
        "x:\n  k: 1\n  k: 2\n",
        "a: &k foo\n*k : 1\n*k : 2\n",
        "a: &k foo\nfoo: 1\n*k : 2\n",
    ] {
        let a = Yaml.validate(text).unwrap_err();
        let b = Yaml.preview(text).unwrap_err();
        assert!(a.message.contains("duplicate") && b.message.contains("duplicate"), "{text:?}: {a:?} {b:?}");
    }
    assert!(Yaml.validate("a:\n  k: 1\nb:\n  k: 2\n").is_ok(), "the same key in different maps is fine");
    assert!(Yaml.validate("- a: 1\n- a: 2\n").is_ok());
}

#[test]
fn unknown_aliases_are_errors() {
    assert!(Yaml.preview("a: *nope\n").is_err());
}

#[test]
fn alias_amplification_is_stopped_by_the_node_budget() {
    // One anchored list of 12 000 items, named 6 000 times: ~72 million values if expanded.
    let items = vec!["x"; 12_000].join(", ");
    let uses = vec!["*a"; 6_000].join(", ");
    let text = format!("a: &a [{items}]\nb: [{uses}]\n");
    assert!(text.len() < 64 * 1024);
    let start = std::time::Instant::now();
    let err = Yaml.preview(&text).unwrap_err();
    assert!(err.message.contains("expands"), "{}", err.message);
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(Yaml.validate(&text).is_ok(), "checking does not expand aliases, so it stays cheap");
}

#[test]
fn the_classic_billion_laughs_is_refused_quickly() {
    let mut text = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x]\n");
    for i in 1..10 {
        let refs = vec![format!("*a{}", i - 1); 9].join(", ");
        text.push_str(&format!("a{i}: &a{i} [{refs}]\n"));
    }
    assert!(Yaml.preview(&text).is_err());
}

#[test]
fn deep_nesting_is_an_error_not_a_stack_overflow_even_on_a_tiny_stack() {
    let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || (Yaml.validate(&deep).is_err(), Yaml.preview(&deep).is_err()))
        .unwrap();
    assert_eq!(handle.join().unwrap(), (true, true));
    let ok = format!("{}1{}", "[".repeat(200), "]".repeat(200));
    assert!(Yaml.preview(&ok).is_ok());
}

#[test]
fn hostile_inputs_never_panic() {
    for text in [
        "",
        ":",
        "- ",
        "? ",
        "&a",
        "*a",
        "!!",
        "!tag",
        "{",
        "}",
        "[",
        "]",
        "'",
        "\"",
        "|",
        ">",
        "---",
        "...",
        "a: |\n",
        "\u{0}",
        "a: \"\\u{ZZ}\"",
        "\t",
        "- - - -",
        "{a: [}",
        "key: &x\n",
        "%YAML 1.2\n---\n",
        "é: 日本\n😀: x\n",
    ] {
        let _ = Yaml.validate(text);
        let _ = Yaml.preview(text);
        let _ = Yaml.format(text);
    }
}

#[test]
fn a_big_flat_document_is_checked_in_linear_time() {
    let text: String = (0..60_000).map(|i| format!("key{i}: value {i}\n")).collect();
    let start = std::time::Instant::now();
    assert!(Yaml.validate(&text).is_ok());
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn identity_and_limits() {
    assert_eq!((Yaml.id(), Yaml.name()), ("yaml", "YAML"));
    assert_eq!(Yaml.extensions().as_ref(), ["yaml", "yml"]);
    assert_eq!(Yaml.limits().max_format_bytes, 3 * 1024 * 1024);
}

#[test]
fn is_normalized_whitespace_matches_normalize_whitespace_across_random_inputs() {
    let fixed = [
        "",
        "\n",
        "\n\n",
        " \n",
        "\r\n",
        "a",
        "a\n",
        "a \n",
        "a\r\n",
        "a\rb\n",
        "a\r",
        "a\n\n",
        "\n\na\n",
        "\n\na\n\n\nb\n",
        "a\n \n",
        " \n a\n",
        "a\u{000B}\n",
        "a\u{00A0}\n",
        "  a\n",
    ];
    for s in fixed {
        let normalized = crate::text_util::normalize_whitespace(s);
        assert_eq!(is_normalized_whitespace(s), normalized == s, "mismatch on {s:?}");
    }

    let pieces = ["a", " ", "\t", "\n", "\n\n", "word  ", "é ", "\r\n", "\r", "\u{00A0}", "x"];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..2000 {
        let mut s = String::new();
        for _ in 0..(seed % 12) {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            s.push_str(pieces[(seed % pieces.len() as u64) as usize]);
        }
        let normalized = crate::text_util::normalize_whitespace(&s);
        assert_eq!(is_normalized_whitespace(&s), normalized == s, "mismatch on {s:?}");
    }
}

#[test]
fn format_handles_normalized_changed_diverging_and_late_error_inputs() {
    // Already normalized: fast single-pass path keeps output identical.
    let clean = "# header\na: 1\nb:\n  - x\n";
    assert_eq!(Yaml.format(clean).unwrap(), clean);

    // Trailing spaces & CRLF: normalized when events remain equivalent.
    assert_eq!(Yaml.format("a: 1  \r\nb: 2\t\r\n\r\n").unwrap(), "a: 1\nb: 2\n");

    // Block scalar with trailing spaces: normalized candidate diverges in parser events,
    // so formatting preserves original verbatim — yet a later duplicate key or syntax error
    // MUST still be caught and reported.
    let dup_after_block = "text: |+\n  hello  \n\na: 1\na: 2\n";
    let err = Yaml.format(dup_after_block).unwrap_err();
    assert!(err.message.contains("duplicate"), "{err:?}");

    let bad_after_block = "text: |+\n  hello  \n\nbad: [1, 2\n";
    assert!(Yaml.format(bad_after_block).is_err());
}

#[test]
fn duplicate_key_detection_works_across_small_promoted_and_reused_maps() {
    // Sibling sub-maps must reuse slots without leaking keys from previous siblings.
    let siblings = "m1:\n  a: 1\n  b: 2\nm2:\n  a: 3\n  b: 4\nm3:\n  a: 5\n  a: 6\n";
    let err = Yaml.validate(siblings).unwrap_err();
    assert!(err.message.contains("duplicate"), "{err:?}");

    // Map crossing the Small -> Large promotion threshold (16 -> 17+ keys).
    let mut big_ok = String::new();
    for i in 0..40 {
        big_ok.push_str(&format!("k{i}: {i}\n"));
    }
    assert!(Yaml.validate(&big_ok).is_ok());

    let mut dup_at_boundary = big_ok.clone();
    dup_at_boundary.push_str("k0: 999\n");
    assert!(Yaml.validate(&dup_at_boundary).unwrap_err().message.contains("duplicate"));

    let mut dup_after_promotion = big_ok;
    dup_after_promotion.push_str("k35: 999\n");
    assert!(Yaml.validate(&dup_after_promotion).unwrap_err().message.contains("duplicate"));
}
