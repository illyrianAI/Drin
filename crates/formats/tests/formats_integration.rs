//! Comprehensive integration tests covering all 11 built-in formats, registry detection,
//! streaming/buffer round-trips, budget guards, and syntax delegation.

use editor_core::{Buffer, Document, LineCol};
use formats::{
    csv_format::{
        read::{Reader, Record},
        write::write_record_delimited,
        Csv, Tsv,
    },
    grammar::{Grammar, RuleSpec},
    html::HtmlFormat,
    ini::Ini,
    json::Json,
    json_sort,
    jsonc::{self, Jsonc},
    languages::{self, Language},
    markdown::Markdown,
    ndjson::Ndjson,
    plain::Plain,
    registry,
    syntax::{self, Kind},
    toml_format::Toml,
    yaml::Yaml,
    Format, Preview,
};
use serde_json::json;
use std::path::Path;

struct ResetDisabled;
impl Drop for ResetDisabled {
    fn drop(&mut self) {
        registry::set_disabled([]);
    }
}

struct LangCleanup(&'static str);
impl Drop for LangCleanup {
    fn drop(&mut self) {
        languages::unregister_prefix(self.0);
    }
}

#[test]
fn all_11_builtin_formats_round_trip_capabilities_previews_and_diagnostics() {
    let _serial = perfkit::serial();
    let _reset = ResetDisabled;
    registry::set_disabled([]);

    let cases: &[(&str, &str, bool)] = &[
        ("json", "{\"b\":1,\"a\":[2,3]}", true),
        ("jsonc", "{\n  // note\n  \"a\": 1,\n}\n", false),
        ("ndjson", "{ \"a\" : 1 }\n[ 2 , 3 ]\n", true),
        ("csv", "a,b\r\n1,\"x\"\r\n", false),
        ("tsv", "a\tb\r\n1\t\"x\"\r\n", false),
        ("markdown", "Title\n=====\n\n* item\n", false),
        ("toml", "# comment\na = 1   \n\n", false),
        ("yaml", "a: 1   \n\n", false),
        ("html", "<div><p>hi</p></div>", false),
        ("ini", "[sec]\nk = v\n", false),
        ("plain", "hello   \n\n\n", false),
    ];

    assert_eq!(registry::all().len(), 11);
    for &(id, src, expected_minify) in cases {
        let fmt = registry::by_id(id).unwrap_or_else(|| panic!("missing format `{id}`"));
        assert!(fmt.can_format(), "{id} should support format");
        assert_eq!(fmt.can_minify(), expected_minify, "{id} can_minify mismatch");
        if !expected_minify {
            assert!(fmt.minify(src).is_err(), "{id} minify must error when unsupported");
        }

        let formatted = fmt.format(src).unwrap_or_else(|e| panic!("{id} format failed: {e}"));
        let mut streamed = String::new();
        fmt.format_to(src, &mut streamed).unwrap();
        assert_eq!(streamed, formatted, "{id}: format_to must equal format");

        // Document::replace_with + format_buffer_to round-trip.
        let mut doc = Document::from_bytes(src.as_bytes(), None);
        let snap = doc.buffer().clone();
        let before_text = snap.to_string();
        doc.replace_with(|w| fmt.format_buffer_to(&snap, w)).unwrap();
        assert_eq!(doc.buffer().to_string(), formatted, "{id}: buffer replace_with mismatch");
        if formatted != before_text {
            assert!(doc.undo().is_some(), "{id}: changed format should be undoable");
            assert_eq!(doc.buffer().to_string(), before_text, "{id}: undo must restore original");
        }

        // Preview variant checks.
        let preview = fmt.preview(src).unwrap_or_else(|e| panic!("{id} preview failed: {e}"));
        match id {
            "plain" => assert_eq!(preview, Preview::None),
            "markdown" => assert!(matches!(preview, Preview::Markdown(_))),
            "csv" | "tsv" => assert!(matches!(preview, Preview::IndexedCsv(_))),
            _ => assert!(matches!(preview, Preview::Tree(_)), "{id}: expected Preview::Tree"),
        }
    }

    // Exact diagnostic (line, col) verification across structured formats.
    assert_eq!(Json.validate("{\n  \"a\": ]\n}").unwrap_err().pos, Some(LineCol { line: 2, col: 8 }));
    assert_eq!(Jsonc.validate("{\n  /* open").unwrap_err().pos, Some(LineCol { line: 2, col: 3 }));
    assert_eq!(Ndjson.validate("{\"ok\":1}\n\n{\"bad\":}\n").unwrap_err().pos, Some(LineCol { line: 3, col: 8 }));
    assert_eq!(Toml.validate("a = 1\nd = 2024-02-30\n").unwrap_err().pos, Some(LineCol { line: 2, col: 5 }));
    assert_eq!(Yaml.validate("a: 1\n\tb: 2\n").unwrap_err().pos, Some(LineCol { line: 1, col: 4 }));
    assert_eq!(Ini.validate("a = 1\n[bad\n").unwrap_err().pos, Some(LineCol { line: 2, col: 4 }));
    assert_eq!(Plain.preview("anything").unwrap(), Preview::None);
}

#[test]
fn registry_detect_handles_json_arrays_html_leading_ws_and_disabled_json() {
    let _serial = perfkit::serial();
    let _reset = ResetDisabled;
    registry::set_disabled([]);

    assert_eq!(registry::detect(None, "[1, 2]").id(), "json");
    assert_eq!(registry::detect(None, " \r\n\t[1, 2]").id(), "json");
    assert_eq!(registry::detect(None, "  \n<!DOCTYPE html><html></html>").id(), "html");
    assert_eq!(registry::detect(None, "\t\r\n<html lang=\"en\"></html>").id(), "html");

    registry::set_disabled(["json"]);
    assert_eq!(registry::detect(Some(Path::new("data.json")), "{\"a\":1}").id(), "plain");
    assert_eq!(registry::detect(None, "{\"a\": 1}").id(), "plain");
    assert_eq!(registry::detect(None, "[1, 2]").id(), "plain");
}

#[test]
fn jsonc_budgets_comments_in_strings_and_crlf_preservation() {
    // 5 MiB blank_extras budget error.
    let over_5m = " ".repeat(5 * 1024 * 1024 + 1);
    let err = jsonc::blank_extras(&over_5m).unwrap_err();
    assert!(err.message.contains("budget"), "{err}");

    // 512 KiB preview limit boundary.
    let preview_limit = Jsonc.limits().max_preview_bytes;
    assert_eq!(preview_limit, 512 * 1024);
    let exact_512k = format!("{}{}", " ".repeat(preview_limit - 2), "{}");
    assert_eq!(exact_512k.len(), preview_limit);
    assert!(matches!(Jsonc.preview(&exact_512k).unwrap(), Preview::Tree(_)));
    let over_512k = format!("{}{}", " ".repeat(preview_limit - 1), "{}");
    assert!(Jsonc.preview(&over_512k).unwrap_err().message.contains("budget"));

    // Comments inside strings with escaped quotes survive intact.
    let tricky = r#"{"s": "\"//not comment /* also not */", /* real */ "n": 1,}"#;
    let Preview::Tree(v) = Jsonc.preview(tricky).unwrap() else { panic!("expected tree") };
    assert_eq!(v["s"], "\"//not comment /* also not */");
    assert_eq!(v["n"], 1);

    // CRLF line preservation and line-accurate errors.
    let crlf = "{\r\n  // c1\r\n  /* c2\r\n     c3 */\r\n  \"a\": 1,\r\n}\r\n";
    let blanked = jsonc::blank_extras(crlf).unwrap();
    assert_eq!(blanked.len(), crlf.len());
    assert_eq!(blanked.matches('\n').count(), crlf.matches('\n').count());
    let crlf_bad = "{\r\n  // c1\r\n  /* c2\r\n     c3 */\r\n  \"a\": ]\r\n}\r\n";
    assert_eq!(Jsonc.validate(crlf_bad).unwrap_err().pos.unwrap().line, 5);
}

#[test]
fn ndjson_limits_empty_crlf_and_minify_buffer_line_accuracy() {
    // 512 KiB preview byte limit.
    let over_512k = format!("\"{}\"\n", "a".repeat(512 * 1024));
    assert!(Ndjson.preview(&over_512k).unwrap_err().message.contains("byte budget"));

    // Exact 10,000 records succeeds; 10,001 exceeds the record budget.
    let ok_10k = "0\n".repeat(10_000);
    let Preview::Tree(arr) = Ndjson.preview(&ok_10k).unwrap() else { panic!("expected array") };
    assert_eq!(arr.as_array().map(Vec::len), Some(10_000));
    let over_10k = "0\n".repeat(10_001);
    assert!(Ndjson.preview(&over_10k).unwrap_err().message.contains("record budget"));

    // 0-byte and whitespace-only inputs.
    for empty in ["", "   \r\n\t\n  "] {
        assert!(Ndjson.validate(empty).is_ok());
        assert_eq!(Ndjson.format(empty).unwrap(), "");
        assert_eq!(Ndjson.preview(empty).unwrap(), Preview::Tree(json!([])));
    }

    // CRLF records format and buffer-stream identically.
    let crlf = "{ \"a\" : 1 }\r\n\r\n[ 2 , 3 ]\r\n";
    assert_eq!(Ndjson.format(crlf).unwrap(), "{\"a\":1}\n[2,3]\n");
    let buf = Buffer::from_text(crlf);
    let mut out = String::new();
    Ndjson.format_buffer_to(&buf, &mut out).unwrap();
    assert_eq!(out, "{\"a\":1}\n[2,3]\n");
    assert_eq!(Ndjson.preview(crlf).unwrap(), Preview::Tree(json!([{"a": 1}, [2, 3]])));

    // minify_buffer_to error line accuracy (line 5 after blank line 4).
    let bad_buf = Buffer::from_text("{\"a\":1}\n[2]\ntrue\n\n{\"bad\":}\n");
    let mut minified = String::new();
    let err = Ndjson.minify_buffer_to(&bad_buf, &mut minified).unwrap_err();
    assert_eq!(err.pos.unwrap().line, 5);
}

#[test]
fn ini_budget_section_edges_merging_empty_and_format_rollback() {
    // 512 KiB budget error.
    let over_512k = format!("k = {}\n", "a".repeat(512 * 1024));
    assert!(Ini.preview(&over_512k).unwrap_err().message.contains("budget"));
    assert!(Ini.format(&over_512k).unwrap_err().message.contains("budget"));

    // Empty section `[]` and whitespace-only `[   ]`.
    for bad in ["[]\na = 1\n", "a = 1\n[   ]\n"] {
        let err = Ini.validate(bad).unwrap_err();
        assert!(err.message.contains("invalid or conflicting section name"), "{err}");
    }

    // Section colliding with existing root key.
    let collision = "dup = 1\n[dup]\nk = 2\n";
    let err = Ini.validate(collision).unwrap_err();
    assert_eq!(err.pos.unwrap().line, 2);
    assert!(err.message.contains("invalid or conflicting section name"), "{err}");

    // Repeated section merging succeeds for distinct keys and rejects duplicate keys.
    let merged = "[sec]\na = 1\n[other]\nx = 9\n[sec]\nb = 2\n";
    let Preview::Tree(v) = Ini.preview(merged).unwrap() else { panic!("expected tree") };
    assert_eq!(v, json!({"sec": {"a": "1", "b": "2"}, "other": {"x": "9"}}));
    let dup_across = "[sec]\na = 1\n[other]\nx = 9\n[sec]\na = 2\n";
    let err = Ini.validate(dup_across).unwrap_err();
    assert_eq!(err.pos.unwrap().line, 6);
    assert!(err.message.contains("duplicate"), "{err}");

    // Empty and comments-only inputs.
    assert_eq!(Ini.format("").unwrap(), "");
    assert_eq!(Ini.preview("").unwrap(), Preview::Tree(json!({})));
    assert_eq!(Ini.preview("; c1\n# c2\n\n").unwrap(), Preview::Tree(json!({})));

    // format_to writes nothing on error.
    let mut out = String::new();
    assert!(Ini.format_to("[ok]\na = 1\n[unclosed\n", &mut out).is_err());
    assert!(out.is_empty(), "format_to must not emit partial output on error");
}

#[test]
fn json_sort_node_cap_empty_containers_scalars_and_unicode_order() {
    // MAX_NODES = 32_768: 1 array + 32_767 leaves = 32_768 succeeds; +1 leaf fails with empty output.
    let ok_nodes = format!("[{}]", vec!["0"; 32_767].join(","));
    let mut out = String::new();
    json_sort::sort_keys_to(&ok_nodes, &mut out).unwrap();
    assert!(out.starts_with("[\n  0,"));

    let over_nodes = format!("[{}]", vec!["0"; 32_768].join(","));
    let mut err_out = String::new();
    let err = json_sort::sort_keys_to(&over_nodes, &mut err_out).unwrap_err();
    assert!(err.message.contains("budget"), "{err}");
    assert!(err_out.is_empty());

    // Empty containers and scalar roots.
    for (src, expected) in
        [("{}", "{}\n"), ("[]", "[]\n"), ("42", "42\n"), ("true", "true\n"), ("null", "null\n"), ("\"hi\"", "\"hi\"\n")]
    {
        let mut s = String::new();
        json_sort::sort_keys_to(src, &mut s).unwrap();
        assert_eq!(s, expected, "src={src}");
    }

    // Unicode key ordering (UTF-8 / Unicode scalar codepoint order: "a" < "é" < "Ω" < "日" < "😀").
    let uni = r#"{"😀":5,"日":4,"Ω":3,"é":2,"a":1}"#;
    let mut sorted = String::new();
    json_sort::sort_keys_to(uni, &mut sorted).unwrap();
    let pos_a = sorted.find("\"a\"").unwrap();
    let pos_e = sorted.find("\"é\"").unwrap();
    let pos_omega = sorted.find("\"Ω\"").unwrap();
    let pos_cjk = sorted.find("\"日\"").unwrap();
    let pos_emoji = sorted.find("\"😀\"").unwrap();
    assert!(pos_a < pos_e && pos_e < pos_omega && pos_omega < pos_cjk && pos_cjk < pos_emoji, "{sorted}");
}

#[test]
fn toml_recursion_overflows_datetime_nested_aot_and_inline_dotted_keys() {
    // Recursion depth > 128 rejected without stack overflow.
    let deep = format!("a = {}1{}\n", "[".repeat(135), "]".repeat(135));
    assert!(Toml.validate(&deep).is_err());

    // Binary and octal i64 boundary & overflow.
    let bin_max = format!("b = 0b{}\n", "1".repeat(63));
    let bin_ovf = format!("b = 0b1{}\n", "0".repeat(63));
    assert!(Toml.validate(&bin_max).is_ok());
    assert!(Toml.validate(&bin_ovf).unwrap_err().message.contains("integer out of range"));

    let oct_max = "o = 0o777777777777777777777\n";
    let oct_ovf = "o = 0o1000000000000000000000\n";
    assert!(Toml.validate(oct_max).is_ok());
    assert!(Toml.validate(oct_ovf).unwrap_err().message.contains("integer out of range"));

    // Invalid datetime exact diagnostic (line, col).
    let bad_dt = "ok = 1\nwhen = 2024-02-30\n";
    let err_v = Toml.validate(bad_dt).unwrap_err();
    let err_p = Toml.preview(bad_dt).unwrap_err();
    assert_eq!(err_v.pos, Some(LineCol { line: 2, col: 8 }));
    assert_eq!(err_p.pos, Some(LineCol { line: 2, col: 8 }));

    // Nested array-of-tables.
    let aot = "[[a]]\nname = \"first\"\n[[a.b]]\nv = 1\n[[a.b]]\nv = 2\n[[a]]\nname = \"second\"\n[[a.b]]\nv = 3\n";
    assert!(Toml.validate(aot).is_ok());
    let Preview::Tree(v) = Toml.preview(aot).unwrap() else { panic!("expected tree") };
    assert_eq!(v["a"][0]["b"][1]["v"], 2);
    assert_eq!(v["a"][1]["name"], "second");
    assert_eq!(v["a"][1]["b"][0]["v"], 3);

    // Inline table duplicate dotted keys.
    for bad in ["t = { a.b = 1, a.b = 2 }\n", "t = { a = 1, a.b = 2 }\n", "t = { a.b = 1, a = 2 }\n"] {
        assert!(Toml.validate(bad).is_err(), "validate should reject: {bad}");
        assert!(Toml.preview(bad).is_err(), "preview should reject: {bad}");
    }
}

#[test]
fn yaml_tree_cost_guard_alias_depth_amplification_and_doc_anchor_reset() {
    // Non-string mapping key 6x amplification triggers MAX_TREE_COST (64 MiB) far below MAX_NODES (1M).
    // 100 strings of 1000 bytes (~106 KiB) * 7x per non-string key usage * 100 maps ≈ 74 MiB > 64 MiB, ~10k nodes.
    let big_str = "x".repeat(1000);
    let mut yaml = String::from("a: &a\n");
    for _ in 0..100 {
        yaml.push_str("  - ");
        yaml.push_str(&big_str);
        yaml.push('\n');
    }
    yaml.push_str("maps:\n");
    for _ in 0..100 {
        yaml.push_str("  - ? *a\n    : 1\n");
    }
    let err = Yaml.preview(&yaml).unwrap_err();
    assert!(err.message.contains("memory budget"), "expected MAX_TREE_COST error, got: {err}");

    // Event::Alias nesting depth amplification: anchor depth 130 referenced inside 130 nested lists > 256.
    let depth_amp =
        format!("a: &a {}1{}\nb: {}*a{}\n", "[".repeat(130), "]".repeat(130), "[".repeat(130), "]".repeat(130));
    let depth_err = Yaml.preview(&depth_amp).unwrap_err();
    assert!(depth_err.message.contains("nested more than"), "expected depth error, got: {depth_err}");

    // Multi-document anchor reset: document 2 cannot alias document 1's anchor.
    let cross_doc = "a: &shared 42\n---\nb: *shared\n";
    let anchor_err = Yaml.preview(cross_doc).unwrap_err();
    assert!(anchor_err.message.contains("unknown anchor"), "got: {anchor_err}");
}

#[test]
fn markdown_large_refs_frontmatter_fences_crlf_and_empty() {
    // >64 KiB doc with footnotes and reference links defined at the end (must not split across refs).
    let mut with_refs = String::from("# Intro\n\nSee [guide][g] and note[^1].\n\n");
    for i in 0..40 {
        with_refs.push_str(&format!("## Section {i}\n\n{}\n\n", "word ".repeat(360)));
    }
    with_refs.push_str("[g]: https://example.com/guide\n\n[^1]: Footnote body.\n");
    assert!(with_refs.len() > 64 * 1024);
    let formatted_refs = Markdown.format(&with_refs).unwrap();
    assert!(formatted_refs.contains("https://example.com/guide"), "reference link must survive");
    assert!(formatted_refs.contains("Footnote body."), "footnote must survive");

    // >64 KiB doc with YAML frontmatter, `~~~` fences, and 4-backtick fences hiding inner ``` and `#`.
    let mut fenced = String::from("---\ntitle: Spec\n---\n\n# Start\n\n");
    fenced.push_str("~~~md\n# Not a heading inside tilde\n~~~\n\n");
    fenced.push_str("````md\n```rust\n# Not a heading inside 4-backtick\n```\n````\n\n");
    for i in 0..40 {
        fenced.push_str(&format!("# Chapter {i}\n\n{}\n\n", "filler ".repeat(260)));
    }
    assert!(fenced.len() > 64 * 1024);
    let out_fenced = Markdown.format(&fenced).unwrap();
    assert!(out_fenced.starts_with("---\ntitle: Spec\n---"), "frontmatter lost: {}", &out_fenced[..80]);
    assert!(out_fenced.contains("# Not a heading inside tilde"));
    assert!(out_fenced.contains("# Not a heading inside 4-backtick"));
    // Verify exact parity with whole-doc cmark.
    let opts = pulldown_cmark::Options::ENABLE_TABLES
        | pulldown_cmark::Options::ENABLE_STRIKETHROUGH
        | pulldown_cmark::Options::ENABLE_TASKLISTS
        | pulldown_cmark::Options::ENABLE_FOOTNOTES
        | pulldown_cmark::Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut whole = String::with_capacity(fenced.len());
    pulldown_cmark_to_cmark::cmark(pulldown_cmark::Parser::new_ext(&fenced, opts), &mut whole, opts).unwrap();
    whole.push('\n');
    assert_eq!(out_fenced, whole);

    // CRLF and empty input.
    assert_eq!(Markdown.format("# Title\r\n\r\n- a\r\n- b\r\n").unwrap(), "# Title\n\n* a\n* b\n");
    assert_eq!(Markdown.format("").unwrap(), "\n");
}

#[test]
fn csv_tsv_record_cell_limits_preview_bytes_cap_chunk_streaming_and_fast_path_parity() {
    let _serial = perfkit::serial();

    // MAX_CELL_BYTES (8 MiB) rejection.
    let huge_cell = "a".repeat(8 * 1024 * 1024 + 1);
    assert!(Csv.format(&huge_cell).unwrap_err().message.contains("size limit"));
    drop(huge_cell);

    // MAX_RECORD_BYTES (16 MiB) rejection with 3 cells each < 8 MiB (6 MiB * 3 = 18 MiB).
    let cell_6m = "b".repeat(6 * 1024 * 1024);
    let huge_record = format!("{cell_6m},{cell_6m},{cell_6m}\n");
    drop(cell_6m);
    assert!(Csv.format(&huge_record).unwrap_err().message.contains("size limit"));
    drop(huge_record);

    // PREVIEW_TEXT_BYTES (8 MiB) truncation (~85 rows * 100 KiB = 8.5 MiB, well below row/cell caps).
    let payload_100k = "x".repeat(100 * 1024);
    let mut big_preview = String::from("id,body\n");
    for i in 0..90 {
        big_preview.push_str(&format!("{i},{payload_100k}\n"));
    }
    let Preview::IndexedCsv(idx) = Csv.preview(&big_preview).unwrap() else { panic!("expected IndexedCsv") };
    assert!(idx.truncated(), "preview must truncate at PREVIEW_TEXT_BYTES");
    assert!(idx.row_count() > 0 && idx.row_count() < 90, "row_count={}", idx.row_count());
    drop(big_preview);

    // TSV format_buffer_to across multi-chunk rope buffer.
    let mut tsv_src = String::from("col1\tcol2\tcol3\r\n");
    for i in 0..300 {
        tsv_src.push_str(&format!("{i}\t\"val\t{i}\"\t\"say \"\"hi\"\" é\"\r\n"));
    }
    let expected_tsv = Tsv.format(&tsv_src).unwrap();
    let tsv_buf = Buffer::from_text(&tsv_src);
    let mut via_buf = String::new();
    Tsv.format_buffer_to(&tsv_buf, &mut via_buf).unwrap();
    assert_eq!(via_buf, expected_tsv);

    // Plain-line fast-path vs slow-path parity with `\r`, `""`, blank lines, and long lines.
    let mixed = format!(
        "\n\r\na,b,c\n1,2,3\r\n4,\"5,6\",7\nplain1,plain2\rplain3,plain4\n\"a\"\"b\",c\n{}\n",
        "x".repeat(17_000)
    );
    let fast_out = Csv.format(&mixed).unwrap();
    let mut slow_out = String::new();
    let mut reader = Reader::with_delimiter(&mixed, b',');
    let mut rec = Record::default();
    while reader.read_record(&mut rec).unwrap() {
        write_record_delimited(&mut slow_out, rec.iter(), b',');
    }
    assert_eq!(fast_out, slow_out);
}

#[test]
fn html_deep_padding_custom_doctype_and_entities() {
    // Depth > 32 padding exercises write_pad loop past its 64-space constant chunk.
    let depth = 40usize;
    let deep = format!("{}<p>leaf</p>{}", "<div>".repeat(depth), "</div>".repeat(depth));
    let formatted = HtmlFormat.format(&deep).unwrap();
    let leaf_line = formatted.lines().find(|l| l.contains("<p>leaf</p>")).unwrap();
    assert_eq!(leaf_line, format!("{}<p>leaf</p>", " ".repeat(depth * 2)));

    // Custom <!DOCTYPE> preserved verbatim vs <!DOCTYPE HTML> normalized to lowercase html.
    let custom = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN"><p>x</p>"#;
    assert!(HtmlFormat.format(custom).unwrap().starts_with(r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN">"#));
    assert!(HtmlFormat.format("<!DOCTYPE HTML><p>x</p>").unwrap().starts_with("<!DOCTYPE html>\n"));
    assert!(HtmlFormat.format("<!DOCTYPE><p>x</p>").unwrap().starts_with("<!DOCTYPE>\n"));

    // Entities &reg;, &hellip;, &mdash;, &ndash;, and invalid surrogate &#xD800;.
    let html_ent = "<p>&reg;&hellip;&mdash;&ndash;&#xD800;</p>";
    let Preview::Tree(v) = HtmlFormat.preview(html_ent).unwrap() else { panic!("expected tree") };
    assert_eq!(v[0]["children"][0], "®…—–&#xD800;");
}

#[test]
fn syntax_grammar_delegation_and_code_unicode_raw_strings() {
    const PREFIX: &str = "formats_int.syn/";
    let _cleanup = LangCleanup(PREFIX);

    let g = Grammar::compile(&[
        RuleSpec { words: Some(vec!["rule".into()]), kind: "keyword".into(), ..RuleSpec::default() },
        RuleSpec { pattern: Some(r"\b\d+\b".into()), kind: "number".into(), ..RuleSpec::default() },
    ])
    .unwrap();
    languages::register(Language {
        key: format!("{PREFIX}dsl"),
        name: "DSL".into(),
        extensions: vec!["fidsl".into()],
        line_comment: Some("#".into()),
        grammar: Some(g),
    })
    .unwrap();

    let dsl_src = "rule 42";
    let spans = syntax::highlight(&format!("grammar:{PREFIX}dsl"), dsl_src);
    let pairs: Vec<(&str, Kind)> = spans.iter().map(|s| (&dsl_src[s.range.clone()], s.kind)).collect();
    assert_eq!(pairs, [("rule", Kind::Keyword), ("42", Kind::Number)]);

    // Code highlighting with RTL Arabic, combining marks, raw-like strings, and escapes.
    let code = "let s = r#\"مرحبا e\u{0301} \\\"quoted\\\"\"#; // تعليق e\u{0301}\nreturn 'x';\n";
    let code_spans = syntax::highlight("code", code);
    let mut prev_end = 0usize;
    for s in &code_spans {
        assert!(s.range.start >= prev_end && s.range.start < s.range.end && s.range.end <= code.len());
        assert!(code.is_char_boundary(s.range.start) && code.is_char_boundary(s.range.end));
        prev_end = s.range.end;
    }
    let code_pairs: Vec<(&str, Kind)> = code_spans.iter().map(|s| (&code[s.range.clone()], s.kind)).collect();
    assert!(code_pairs.contains(&("let", Kind::Keyword)));
    assert!(code_pairs.contains(&("return", Kind::Keyword)));
    assert!(code_pairs.contains(&("'x'", Kind::String)));
    assert!(code_pairs.iter().any(|(t, k)| *k == Kind::Comment && t.contains("تعليق")));
}
