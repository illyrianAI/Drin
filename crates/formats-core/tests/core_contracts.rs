//! Integration contract tests for `formats-core`: declarative grammars, registries,
//! syntax normalization, diagnostics, paginated Markdown previews, and packed JSON/CSV indices.

use editor_core::LineCol;
use formats_core::{
    diagnostics::Diagnostic,
    grammar::{Grammar, RuleSpec, MAX_COMPILED, MAX_LINE, MAX_WORD, MAX_WORDS},
    indexed_csv::{CellKind, IndexedCsvBuilder},
    indexed_json::{IndexedJson, MAX_DEPTH},
    languages::{self, Language, MAX_LANGUAGES},
    preview::split_markdown_pages,
    registry::{self, RegisterError, MAX_REGISTERED_FORMATS},
    syntax::{self, Kind},
    Format, FormatResult, Preview,
};
use regex_cursor::engines::meta::Regex as MetaRegex;
use serde_json::json;
use std::{
    borrow::Cow,
    sync::Arc,
    time::{Duration, Instant},
};

fn rule(kind: &str) -> RuleSpec {
    RuleSpec { kind: kind.into(), ..RuleSpec::default() }
}

struct DummyFormat {
    id: String,
    ext: &'static str,
}

impl Format for DummyFormat {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        "Dummy"
    }
    fn extensions(&self) -> Cow<'_, [&str]> {
        Cow::Borrowed(std::slice::from_ref(&self.ext))
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        Ok(text.to_owned())
    }
    fn preview(&self, _text: &str) -> FormatResult<Preview> {
        Ok(Preview::None)
    }
}

struct FormatCleanup(Vec<String>);
impl Drop for FormatCleanup {
    fn drop(&mut self) {
        for id in &self.0 {
            registry::unregister(id);
        }
    }
}

struct LangCleanup(&'static str);
impl Drop for LangCleanup {
    fn drop(&mut self) {
        languages::unregister_prefix(self.0);
    }
}

#[test]
fn grammar_redos_patterns_run_in_linear_time_on_4kib_lines() {
    let patterns = ["(a+)+$", "([a-zA-Z]+)*$", "(a|aa)+b"];
    let hostile = format!("{}!", "a".repeat(MAX_LINE - 1));
    assert_eq!(hostile.len(), MAX_LINE);

    for pat in patterns {
        let g = Grammar::compile(&[RuleSpec { pattern: Some(pat.into()), ..rule("keyword") }]).unwrap();
        let start = Instant::now();
        let mut out = Vec::new();
        let state = g.line(&hostile, None, 0, &mut out);
        assert_eq!(state, None, "pattern `{pat}` should not open a region");
        assert!(out.is_empty(), "non-matching hostile line for `{pat}`");
        assert!(start.elapsed() < Duration::from_secs(2), "pattern `{pat}` took too long: {:?}", start.elapsed());
    }
}

#[test]
fn grammar_fallback_path_when_combined_nfa_exceeds_budget() {
    // Find a Unicode `\w{n}` repetition whose single NFA fits in `MAX_COMPILED` (1 MiB)
    // while 24 distinct rules exceed the combined `MAX_COMPILED * 4` (4 MiB) budget.
    let rep = [80usize, 60, 40, 28, 20, 14]
        .into_iter()
        .find(|&n| {
            let single = format!(r"\w{{{n}}}tok0");
            let single_ok = MetaRegex::builder()
                .configure(MetaRegex::config().nfa_size_limit(Some(MAX_COMPILED)))
                .build(&single)
                .is_ok();
            if !single_ok {
                return false;
            }
            let many: Vec<String> = (0..24).map(|i| format!(r"\w{{{n}}}tok{i}")).collect();
            MetaRegex::builder()
                .configure(MetaRegex::config().nfa_size_limit(Some(MAX_COMPILED * 4)))
                .build_many(&many)
                .is_err()
        })
        .expect("expected a repetition count that triggers per-rule fallback");

    let mut specs = vec![
        RuleSpec { begin: Some(r"/\*".into()), end: Some(r"\*/".into()), ..rule("comment") },
        RuleSpec { pattern: Some(r"\bhit\b".into()), ..rule("keyword") },
        RuleSpec { pattern: Some("z*".into()), ..rule("number") },
    ];
    for i in 0..24 {
        specs.push(RuleSpec { pattern: Some(format!(r"\w{{{rep}}}tok{i}")), ..rule("attr") });
    }

    let g = Grammar::compile(&specs).expect("individual rules fit so fallback compilation must succeed");
    let src = "hit /* inline */ zz /* open\nstill open */ hit";
    let spans = g.highlight(src);
    let slices: Vec<(&str, Kind)> = spans.iter().map(|s| (&src[s.range.clone()], s.kind)).collect();
    assert_eq!(
        slices,
        [
            ("hit", Kind::Keyword),
            ("/* inline */", Kind::Comment),
            ("zz", Kind::Number),
            ("/* open", Kind::Comment),
            ("still open */", Kind::Comment),
            ("hit", Kind::Keyword),
        ]
    );
}

#[test]
fn grammar_word_pattern_and_region_validation_boundaries() {
    // Exact MAX_WORDS succeeds; MAX_WORDS + 1 fails.
    let ok_words: Vec<String> = (0..MAX_WORDS).map(|i| format!("w{i}")).collect();
    assert!(Grammar::compile(&[RuleSpec { words: Some(ok_words.clone()), ..rule("keyword") }]).is_ok());

    let mut too_many_words = ok_words;
    too_many_words.push("overflow".into());
    assert!(Grammar::compile(&[RuleSpec { words: Some(too_many_words), ..rule("keyword") }]).is_err());

    // Exact MAX_WORD chars (ASCII and multi-byte) succeeds; MAX_WORD + 1 fails.
    let word64_ascii = "a".repeat(MAX_WORD);
    let word64_utf8 = "é".repeat(MAX_WORD);
    assert!(Grammar::compile(&[RuleSpec { words: Some(vec![word64_ascii, word64_utf8]), ..rule("keyword") }]).is_ok());
    let word65 = "a".repeat(MAX_WORD + 1);
    assert!(Grammar::compile(&[RuleSpec { words: Some(vec![word65]), ..rule("keyword") }]).is_err());

    // Empty word, empty pattern/begin/end, and invalid region end regex are refused.
    let rejected = [
        RuleSpec { words: Some(vec!["".into()]), ..rule("keyword") },
        RuleSpec { pattern: Some("".into()), ..rule("keyword") },
        RuleSpec { begin: Some("".into()), end: Some("end".into()), ..rule("comment") },
        RuleSpec { begin: Some("start".into()), end: Some("".into()), ..rule("comment") },
        RuleSpec { begin: Some(r"/\*".into()), end: Some("[unclosed".into()), ..rule("comment") },
    ];
    for spec in rejected {
        assert!(Grammar::compile(std::slice::from_ref(&spec)).is_err(), "expected error for {spec:?}");
    }
}

#[test]
fn grammar_regions_zero_width_truncation_and_unicode_base_offsets() {
    let g = Grammar::compile(&[
        RuleSpec { begin: Some(r"/\*".into()), end: Some(r"\*/".into()), ..rule("comment") },
        RuleSpec { words: Some(vec!["key".into()]), ..rule("keyword") },
        RuleSpec { pattern: Some(r"\b\d+\b".into()), ..rule("number") },
    ])
    .unwrap();

    // Region opening and closing on the same line returns None state.
    let mut out = Vec::new();
    let line = "key /* mid */ 7 /* two */";
    assert_eq!(g.line(line, None, 0, &mut out), None);
    let parts: Vec<(&str, Kind)> = out.iter().map(|s| (&line[s.range.clone()], s.kind)).collect();
    assert_eq!(
        parts,
        [("key", Kind::Keyword), ("/* mid */", Kind::Comment), ("7", Kind::Number), ("/* two */", Kind::Comment)]
    );

    // Unclosed region at EOF carries state across every line to EOF.
    let mut eof_out = Vec::new();
    let st = g.line("/* open", None, 0, &mut eof_out);
    assert_eq!(st, Some(0));
    let st2 = g.line("still open", st, 8, &mut eof_out);
    assert_eq!(st2, Some(0));
    assert_eq!(eof_out.len(), 2);

    // Zero-width region end regexes (`a*` and `$`) never stall on opening or carried-over lines.
    for end_pat in ["a*", "$"] {
        let zg =
            Grammar::compile(&[RuleSpec { begin: Some(r"/\*".into()), end: Some(end_pat.into()), ..rule("comment") }])
                .unwrap();
        let mut zout = Vec::new();
        let st = zg.line("x /* abc /* def", None, 0, &mut zout);
        assert_eq!(st, None);
        assert!(!zout.is_empty());
        let mut carry_out = Vec::new();
        let st_carry = zg.line("carried text", Some(0), 10, &mut carry_out);
        assert_eq!(st_carry, None);
        assert!(carry_out.iter().all(|s| s.range.start >= 10));
    }

    // MAX_LINE truncation inside an open region with a multi-byte char straddling byte 4096.
    // "a" (1 byte) + 2048 * "é" (4096 bytes) => byte 4096 is inside the last 'é'; "*/" is past MAX_LINE.
    let long_utf8 = format!("a{}*/", "é".repeat(MAX_LINE / 2));
    assert!(!long_utf8.is_char_boundary(MAX_LINE));
    let mut trunc_out = Vec::new();
    let next_state = g.line(&long_utf8, Some(0), 25, &mut trunc_out);
    assert_eq!(next_state, Some(0), "closer past MAX_LINE keeps region open");
    assert_eq!(trunc_out.len(), 1);
    let span_end = trunc_out[0].range.end - 25;
    assert_eq!(span_end, MAX_LINE - 1);
    assert!(long_utf8.is_char_boundary(span_end));

    // Unicode combining marks, RTL Arabic, and emoji with `base > 0`.
    let uni = "مرحبا e\u{0301} 🚀 key 42";
    let base = 137;
    let mut uni_out = Vec::new();
    assert_eq!(g.line(uni, None, base, &mut uni_out), None);
    let uni_parts: Vec<(&str, Kind)> = uni_out
        .iter()
        .map(|s| {
            let local = (s.range.start - base)..(s.range.end - base);
            assert!(uni.is_char_boundary(local.start) && uni.is_char_boundary(local.end));
            (&uni[local], s.kind)
        })
        .collect();
    assert_eq!(uni_parts, [("key", Kind::Keyword), ("42", Kind::Number)]);
}

#[test]
fn registry_lifecycle_duplicates_cap_and_retired_weak_slot_accounting() {
    let mut cleanup = FormatCleanup(Vec::new());

    // Built-in ID duplication is refused.
    assert_eq!(
        registry::register(Arc::new(DummyFormat { id: "json".into(), ext: "ccj" })),
        Err(RegisterError::DuplicateId("json".into()))
    );

    // Basic register / lookup / duplicate / unregister lifecycle.
    let first_id = "core_contracts.first".to_owned();
    cleanup.0.push(first_id.clone());
    registry::register(Arc::new(DummyFormat { id: first_id.clone(), ext: "ccfirst" })).unwrap();
    assert_eq!(registry::by_id(&first_id).unwrap().id(), first_id);
    assert_eq!(registry::by_extension("CCFIRST").unwrap().id(), first_id);
    assert_eq!(
        registry::register(Arc::new(DummyFormat { id: first_id.clone(), ext: "ccdup" })),
        Err(RegisterError::DuplicateId(first_id.clone()))
    );
    assert!(registry::unregister(&first_id));
    assert!(!registry::unregister(&first_id));
    assert!(registry::by_id(&first_id).is_none());
    assert!(registry::by_extension("ccfirst").is_none());

    // Fill all MAX_REGISTERED_FORMATS slots, holding one Arc handle to test retired-slot accounting.
    let mut ids = Vec::with_capacity(MAX_REGISTERED_FORMATS);
    for i in 0..MAX_REGISTERED_FORMATS {
        let id = format!("core_contracts.slot_{i}");
        cleanup.0.push(id.clone());
        registry::register(Arc::new(DummyFormat { id: id.clone(), ext: "ccslot" })).unwrap();
        ids.push(id);
    }

    // 33rd format hits RegisterError::Limit.
    assert_eq!(
        registry::register(Arc::new(DummyFormat { id: "core_contracts.overflow".into(), ext: "ccovf" })),
        Err(RegisterError::Limit)
    );

    // Hold a strong handle to slot 0 and unregister it: discovery stops, but retired slot stays counted!
    let held = registry::by_id(&ids[0]).expect("slot 0 must exist");
    assert!(registry::unregister(&ids[0]));
    assert!(registry::by_id(&ids[0]).is_none());
    assert_eq!(
        registry::register(Arc::new(DummyFormat { id: "core_contracts.while_held".into(), ext: "ccheld" })),
        Err(RegisterError::Limit),
        "held retired handle must still occupy a registry slot"
    );

    // Dropping the held Arc frees the retired slot so registration succeeds again.
    drop(held);
    let replacement = "core_contracts.after_drop".to_owned();
    cleanup.0.push(replacement.clone());
    registry::register(Arc::new(DummyFormat { id: replacement.clone(), ext: "ccfree" })).unwrap();
    assert_eq!(registry::by_id(&replacement).unwrap().id(), replacement);
}

#[test]
fn languages_cap_and_unregister_prefix_cleanup() {
    const PREFIX: &str = "core_contracts.cap/";
    let _cleanup = LangCleanup(PREFIX);

    for i in 0..MAX_LANGUAGES {
        languages::register(Language {
            key: format!("{PREFIX}l{i}"),
            name: format!("Lang {i}"),
            extensions: vec![format!("ccl{i}")],
            line_comment: Some("#".into()),
            grammar: None,
        })
        .unwrap();
    }

    let err = languages::register(Language {
        key: format!("{PREFIX}overflow"),
        name: "Overflow".into(),
        extensions: vec!["cclovf".into()],
        line_comment: None,
        grammar: None,
    })
    .unwrap_err();
    assert!(err.contains("limit"), "unexpected error: {err}");

    assert_eq!(languages::unregister_prefix(PREFIX), MAX_LANGUAGES);
    assert!(languages::by_key(&format!("{PREFIX}l0")).is_none());

    // After cleanup, registering succeeds again.
    languages::register(Language {
        key: format!("{PREFIX}after"),
        name: "After".into(),
        extensions: vec!["cclafter".into()],
        line_comment: None,
        grammar: None,
    })
    .unwrap();
    assert!(languages::by_extension("CCLAFTER").is_some());
}

#[test]
fn syntax_kind_round_trip_and_highlight_grammar() {
    assert_eq!(Kind::ALL.len(), 11);
    for kind in Kind::ALL {
        assert_eq!(Kind::from_name(kind.name()), Some(kind), "round-trip failed for {kind:?}");
    }
    for invalid in ["", "Comment", "KEYWORD", "unknown", "key "] {
        assert_eq!(Kind::from_name(invalid), None, "expected None for {invalid:?}");
    }

    const PREFIX: &str = "core_contracts.syn/";
    let _cleanup = LangCleanup(PREFIX);

    let g = Grammar::compile(&[RuleSpec { words: Some(vec!["fn".into()]), ..rule("keyword") }]).unwrap();
    languages::register(Language {
        key: format!("{PREFIX}with_grammar"),
        name: "WithGrammar".into(),
        extensions: vec!["ccwg".into()],
        line_comment: None,
        grammar: Some(g),
    })
    .unwrap();
    languages::register(Language {
        key: format!("{PREFIX}no_grammar"),
        name: "NoGrammar".into(),
        extensions: vec!["ccng".into()],
        line_comment: Some("//".into()),
        grammar: None,
    })
    .unwrap();

    let spans = syntax::highlight_grammar(&format!("grammar:{PREFIX}with_grammar"), "fn main");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].kind, Kind::Keyword);
    assert_eq!(spans[0].range, 0..2);

    assert!(syntax::highlight_grammar(&format!("grammar:{PREFIX}no_grammar"), "fn main").is_empty());
    assert!(syntax::highlight_grammar("grammar:core_contracts.syn/missing", "fn main").is_empty());
    assert!(syntax::highlight_grammar("not_prefixed", "fn main").is_empty());
}

#[test]
fn diagnostics_clamp_zero_coords_and_handle_multibyte_and_oob_offsets() {
    assert_eq!(Diagnostic::at("m", 0, 0).pos, Some(LineCol { line: 1, col: 1 }));
    assert_eq!(Diagnostic::at("m", 0, 5).pos, Some(LineCol { line: 1, col: 5 }));
    assert_eq!(Diagnostic::at("m", 3, 0).pos, Some(LineCol { line: 3, col: 1 }));

    let text = "a\né🚀b\nc";
    // Line 1: "a\n" (bytes 0..2)
    // Line 2: "é" (bytes 2..4), "🚀" (bytes 4..8), "b" (byte 8), "\n" (byte 9)
    // Line 3: "c" (byte 10)
    assert_eq!(Diagnostic::at_offset("at é", text, 2).pos, Some(LineCol { line: 2, col: 1 }));
    // Mid-char byte offset inside 'é' (byte 3) snaps down to start of 'é'.
    assert_eq!(Diagnostic::at_offset("mid é", text, 3).pos, Some(LineCol { line: 2, col: 1 }));
    assert_eq!(Diagnostic::at_offset("at rocket", text, 4).pos, Some(LineCol { line: 2, col: 2 }));
    assert_eq!(Diagnostic::at_offset("at b", text, 8).pos, Some(LineCol { line: 2, col: 3 }));
    assert_eq!(Diagnostic::at_offset("at c", text, 10).pos, Some(LineCol { line: 3, col: 1 }));

    // Out-of-bounds offsets clamp cleanly to EOF without panicking.
    let eof = LineCol { line: 3, col: 2 };
    assert_eq!(Diagnostic::at_offset("at len", text, text.len()).pos, Some(eof));
    assert_eq!(Diagnostic::at_offset("past len", text, text.len() + 500).pos, Some(eof));
    assert_eq!(Diagnostic::at_offset("max", text, usize::MAX).pos, Some(eof));
}

#[test]
fn split_markdown_pages_handles_tilde_fences_utf8_title_truncation_and_rules() {
    // `~~~` fences hide `---` and `# headings`, and ``` does not close a `~~~` fence.
    let tilde = "~~~txt\n---\n```\n# inside fence\n~~~\n\n## Real Title\n\n---\n\nPage 2";
    let pages = split_markdown_pages(tilde);
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0].title.as_deref(), Some("Real Title"));
    assert!(pages[0].markdown.contains("# inside fence"));
    assert_eq!(pages[1].markdown, "Page 2");

    // >160-byte multi-byte UTF-8 heading truncates safely on a char boundary.
    let long_heading = format!("# a{}", "🚀".repeat(50)); // 1 + 200 bytes > 160
    let pages = split_markdown_pages(&long_heading);
    assert_eq!(pages.len(), 1);
    let title = pages[0].title.as_deref().expect("heading must be extracted");
    assert!(title.len() <= 160, "title bytes={} > 160", title.len());
    // 1 byte for 'a' + 39 * 4 = 156 bytes = 157 bytes total (40th rocket would be 161).
    assert_eq!(title.len(), 157);
    assert!(title.starts_with("a🚀"));

    // 7 hashes and `#nospace` are NOT valid ATX headings.
    let not_headings = "####### Seven Hashes\n\n#nospace\n\nBody";
    let pages = split_markdown_pages(not_headings);
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].title, None);

    // Consecutive `---` rules skip empty pages cleanly.
    let consecutive = "---\n---\nPage One\n---\n---\n   \n---\nPage Two\n---\n";
    let pages = split_markdown_pages(consecutive);
    assert_eq!(pages.len(), 2);
    assert_eq!((pages[0].number, pages[0].markdown.as_str()), (1, "Page One"));
    assert_eq!((pages[1].number, pages[1].markdown.as_str()), (2, "Page Two"));
}

#[test]
fn indexed_csv_header_ranges_oob_edits_quoting_tsv_and_to_table() {
    // Empty table.
    let empty = IndexedCsvBuilder::new(b',').finish(Cow::Borrowed(""), false);
    assert_eq!(empty.header_source_range(0), None);
    assert_eq!(empty.edit_cell_patch(0, 0, "x"), None);
    let empty_table = empty.to_table();
    assert!(empty_table.headers.is_empty() && empty_table.rows.is_empty() && empty_table.columns == 0);

    // Ragged TSV table built directly with IndexedCsvBuilder.
    let src = "h1\th2\th3\na\nb\tc\td\n";
    let mut b = IndexedCsvBuilder::new(b'\t');
    // Header: "h1"(0..2), "h2"(3..5), "h3"(6..8)
    b.push_cell(0, 2, CellKind::Unquoted, "").unwrap();
    b.push_cell(3, 5, CellKind::Unquoted, "").unwrap();
    b.push_cell(6, 8, CellKind::Unquoted, "").unwrap();
    b.end_row(3, (0, 8)).unwrap();
    // Row 0 (ragged, 1 col): "a"(9..10)
    b.push_cell(9, 10, CellKind::Unquoted, "").unwrap();
    b.end_row(1, (9, 10)).unwrap();
    // Row 1 (3 cols): "b"(11..12), "c"(13..14), "d"(15..16)
    b.push_cell(11, 12, CellKind::Unquoted, "").unwrap();
    b.push_cell(13, 14, CellKind::Unquoted, "").unwrap();
    b.push_cell(15, 16, CellKind::Unquoted, "").unwrap();
    b.end_row(3, (11, 16)).unwrap();

    let idx = b.finish(Cow::Borrowed(src), false);
    assert_eq!(idx.header_source_range(0), Some(0..2));
    assert_eq!(idx.header_source_range(2), Some(6..8));
    assert_eq!(idx.header_source_range(3), None);

    // Out-of-bounds edit_cell_patch returns None.
    assert_eq!(idx.edit_cell_patch(2, 0, "x"), None);
    assert_eq!(idx.edit_cell_patch(0, 3, "x"), None);

    // Quotes, newlines, and TSV tabs are quoted/escaped properly.
    assert_eq!(idx.edit_cell_patch(1, 1, "say \"hi\""), Some((13..14, "\"say \"\"hi\"\"\"".into())));
    assert_eq!(idx.edit_cell_patch(1, 1, "line1\nline2"), Some((13..14, "\"line1\nline2\"".into())));
    assert_eq!(idx.edit_cell_patch(1, 1, "tab\there"), Some((13..14, "\"tab\there\"".into())));
    // Commas do NOT require quoting under TSV delimiter.
    assert_eq!(idx.edit_cell_patch(1, 1, "a,b"), Some((13..14, "a,b".into())));
    // Ragged row padding inserts tab delimiters.
    assert_eq!(idx.edit_cell_patch(0, 2, "x\ty"), Some((10..10, "\t\t\"x\ty\"".into())));

    // to_table preserves ragged row lengths and columns count.
    let tbl = idx.to_table();
    assert_eq!(tbl.headers, ["h1", "h2", "h3"]);
    assert_eq!(tbl.rows, vec![vec!["a"], vec!["b", "c", "d"]]);
    assert_eq!(tbl.columns, 3);
}

#[test]
fn indexed_json_source_text_to_value_exact_depth_escapes_and_lines() {
    let valid = |s: &str| serde_json::from_str::<serde_json::Value>(s).is_ok();
    let src = r#"{"a": [1, "hi"], "b": true}"#;
    let indexed = IndexedJson::try_build_with(Cow::Borrowed(src), valid).unwrap();
    assert_eq!(indexed.root().source_text(), src);
    let children: Vec<_> = indexed.root().children().collect();
    assert_eq!(children[0].0, Some("a"));
    assert_eq!(children[0].1.source_text(), r#"[1, "hi"]"#);
    assert_eq!(children[1].0, Some("b"));
    assert_eq!(children[1].1.source_text(), "true");
    assert_eq!(indexed.to_value().unwrap(), json!({"a": [1, "hi"], "b": true}));

    // Exact MAX_DEPTH (64) succeeds; MAX_DEPTH + 1 (65) is rejected.
    let at_cap = format!("{}0{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
    assert!(IndexedJson::try_build_with(Cow::Borrowed(&at_cap), valid).is_ok());
    let over_cap = format!("{}0{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
    assert!(IndexedJson::try_build_with(Cow::Borrowed(&over_cap), valid).is_err());

    // Malformed string escapes are rejected even if the caller's validator is permissive.
    for bad in [r#""\uZZZZ""#, r#""\uD800""#, r#""\q""#, "\"unclosed\\"] {
        assert!(IndexedJson::try_build_with(Cow::Borrowed(bad), |_| true).is_err(), "expected Err for {bad:?}");
    }

    // try_build_lines_with: blank/CRLF lines + exact max_records boundary + to_value.
    let lines_src = "\r\n{\"k\":1}\r\n  \n\r\n[2,3]\r\n\"ok\"\r\n";
    let exact = IndexedJson::try_build_lines_with(Cow::Borrowed(lines_src), 3, valid).unwrap();
    assert_eq!(exact.root().source_text(), lines_src);
    assert_eq!(exact.to_value().unwrap(), json!([{"k": 1}, [2, 3], "ok"]));

    // Exceeding max_records by 1 returns Err with original source.
    let over = IndexedJson::try_build_lines_with(Cow::Borrowed(lines_src), 2, valid).unwrap_err();
    assert_eq!(over, lines_src);
}
