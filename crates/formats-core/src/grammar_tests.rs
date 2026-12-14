use super::*;

fn rule(kind: &str) -> RuleSpec {
    RuleSpec { kind: kind.into(), ..RuleSpec::default() }
}

fn python() -> Grammar {
    Grammar::compile(&[
        RuleSpec { pattern: Some("#.*$".into()), ..rule("comment") },
        RuleSpec { begin: Some("\"\"\"".into()), end: Some("\"\"\"".into()), ..rule("string") },
        RuleSpec { pattern: Some(r#""(?:[^"\\]|\\.)*""#.into()), ..rule("string") },
        RuleSpec { words: Some(vec!["def".into(), "return".into(), "class".into()]), ..rule("keyword") },
        RuleSpec { pattern: Some(r"\b\d+(?:\.\d+)?\b".into()), ..rule("number") },
    ])
    .unwrap()
}

fn kinds(text: &str, g: &Grammar) -> Vec<(String, Kind)> {
    g.highlight(text).into_iter().map(|s| (text[s.range].to_owned(), s.kind)).collect()
}

#[test]
fn highlights_comments_strings_words_and_numbers() {
    let g = python();
    let got = kinds("def f(x): return x + 42  # done\ns = \"a#b\"", &g);
    assert_eq!(
        got,
        [
            ("def".into(), Kind::Keyword),
            ("return".into(), Kind::Keyword),
            ("42".into(), Kind::Number),
            ("# done".into(), Kind::Comment),
            ("\"a#b\"".into(), Kind::String),
        ]
    );
    assert!(kinds("undefined returns", &g).is_empty(), "words match whole words only");
}

#[test]
fn regions_span_lines_through_the_carried_state() {
    let g = python();
    let text = "x = \"\"\"start\nmiddle # not a comment\nend\"\"\" + 1\n";
    let got = kinds(text, &g);
    assert_eq!(got[0], ("\"\"\"start".into(), Kind::String));
    assert_eq!(got[1], ("middle # not a comment".into(), Kind::String));
    assert_eq!(got[2], ("end\"\"\"".into(), Kind::String));
    assert_eq!(got[3], ("1".into(), Kind::Number));
    let mut out = Vec::new();
    assert_eq!(g.line("a \"\"\" b", None, 0, &mut out), Some(1), "open region carries over");
    assert_eq!(g.line("still", Some(1), 0, &mut out), Some(1));
    assert_eq!(g.line("\"\"\" done", Some(1), 0, &mut out), None);
    assert_eq!(g.line("x", Some(99), 0, &mut out), None, "an impossible state is dropped, not trusted");
}

#[test]
fn empty_matches_and_crlf_never_stall_or_leak_into_spans() {
    let g = Grammar::compile(&[RuleSpec { pattern: Some("x*".into()), ..rule("keyword") }]).unwrap();
    let spans = g.highlight("abxxc\r\nxx\r\n");
    let text = "abxxc\r\nxx\r\n";
    assert_eq!(spans.iter().map(|s| &text[s.range.clone()]).collect::<Vec<_>>(), ["xx", "xx"]);
}

#[test]
fn hostile_grammars_are_refused_with_reasons() {
    let bad: Vec<(Vec<RuleSpec>, &str)> = vec![
        (vec![], "1-64 rules"),
        ((0..=MAX_RULES).map(|_| RuleSpec { pattern: Some("a".into()), ..rule("comment") }).collect(), "1-64 rules"),
        (vec![RuleSpec { pattern: Some("a".into()), ..rule("sparkle") }], "unknown kind"),
        (vec![rule("comment")], "exactly one"),
        (vec![RuleSpec { pattern: Some("a".into()), words: Some(vec!["b".into()]), ..rule("comment") }], "exactly one"),
        (vec![RuleSpec { begin: Some("a".into()), ..rule("string") }], "exactly one"),
        (vec![RuleSpec { pattern: Some("(".into()), ..rule("comment") }], "pattern `(`"),
        (vec![RuleSpec { pattern: Some("a".repeat(MAX_PATTERN + 1)), ..rule("comment") }], "1-512 bytes"),
        (vec![RuleSpec { pattern: Some("\\w{1000}\\w{1000}\\w{1000}".into()), ..rule("comment") }], "pattern"),
        (vec![RuleSpec { words: Some(vec!["two words".into()]), ..rule("keyword") }], "without spaces"),
        (vec![RuleSpec { words: Some(vec![]), ..rule("keyword") }], "without spaces"),
    ];
    for (specs, needle) in bad {
        let err = Grammar::compile(&specs).unwrap_err();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
    }
}

#[test]
fn words_with_regex_characters_are_literal() {
    let g = Grammar::compile(&[RuleSpec { words: Some(vec!["c++".into(), "a.b".into()]), ..rule("keyword") }]).unwrap();
    assert_eq!(kinds("a.b axb", &g), [("a.b".to_owned(), Kind::Keyword)]);
}

#[test]
fn long_lines_and_span_counts_are_capped() {
    let g = Grammar::compile(&[RuleSpec { pattern: Some("x".into()), ..rule("keyword") }]).unwrap();
    let line = "x".repeat(MAX_LINE * 2);
    let mut out = Vec::new();
    g.line(&line, None, 0, &mut out);
    assert_eq!(out.len(), MAX_SPANS_PER_LINE);
    assert!(out.iter().all(|s| s.range.end <= MAX_LINE));
    let multibyte = "é".repeat(MAX_LINE);
    let mut out = Vec::new();
    g.line(&multibyte, None, 0, &mut out); // the cut lands inside a character: no panic
}

#[test]
fn case_insensitive_words_match_any_casing() {
    let ci = Grammar::compile(&[RuleSpec {
        words: Some(vec!["select".into(), "from".into()]),
        case_insensitive: true,
        ..rule("keyword")
    }])
    .unwrap();
    assert_eq!(
        kinds("SELECT id From users", &ci),
        [("SELECT".to_owned(), Kind::Keyword), ("From".to_owned(), Kind::Keyword)]
    );

    let cs = Grammar::compile(&[RuleSpec {
        words: Some(vec!["select".into(), "from".into()]),
        case_insensitive: false,
        ..rule("keyword")
    }])
    .unwrap();
    assert!(kinds("SELECT From", &cs).is_empty());
    assert_eq!(kinds("select from", &cs), [("select".to_owned(), Kind::Keyword), ("from".to_owned(), Kind::Keyword)]);
}
