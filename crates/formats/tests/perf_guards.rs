//! Wall-clock guards (ignored by default; `cargo test --release -- --ignored`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use formats::registry;
use perfkit::{data, MB};
use std::{fmt::Write, time::Instant};

struct Null;

impl Write for Null {
    fn write_str(&mut self, _: &str) -> std::fmt::Result {
        Ok(())
    }
}

fn within(label: &str, limit_ms: u128, f: impl FnOnce()) {
    let start = Instant::now();
    f();
    let took = start.elapsed().as_millis();
    assert!(took <= limit_ms, "{label} took {took} ms (guard {limit_ms} ms)");
}

#[test]
#[ignore = "timing guard: cargo test --release -- --ignored"]
fn streaming_formatters_process_large_files_quickly() {
    let json = data::json(20 * MB);
    let f = registry::by_id("json").unwrap();
    within("format 20 MB JSON", 2500, || f.format_to(&json, &mut Null).unwrap());
    within("minify 20 MB JSON", 2500, || f.minify_to(&json, &mut Null).unwrap());
    within("validate 20 MB JSON", 2000, || f.validate(&json).unwrap());

    let csv = data::csv(20 * MB);
    let c = registry::by_id("csv").unwrap();
    within("format 20 MB CSV", 3000, || c.format_to(&csv, &mut Null).unwrap());
    within("preview 20 MB CSV (row cap)", 300, || {
        c.preview(&csv).unwrap();
    });

    let text = data::text(50 * MB);
    let p = registry::by_id("plain").unwrap();
    within("normalise whitespace of 50 MB", 1000, || p.format_to(&text, &mut Null).unwrap());
}

#[test]
#[ignore = "timing guard: cargo test --release -- --ignored"]
fn an_extension_grammar_highlights_the_largest_highlighted_document_quickly() {
    use formats::grammar::{Grammar, RuleSpec};
    let rule = |kind: &str| RuleSpec { kind: kind.into(), ..RuleSpec::default() };
    let words: Vec<String> = ["def", "class", "return", "if", "else", "for", "while", "import", "from", "with"]
        .iter()
        .map(|w| (*w).to_owned())
        .collect();
    let grammar = Grammar::compile(&[
        RuleSpec { pattern: Some("#.*$".into()), ..rule("comment") },
        RuleSpec { begin: Some("\"\"\"".into()), end: Some("\"\"\"".into()), ..rule("string") },
        RuleSpec { pattern: Some(r#""(?:[^"\\]|\\.)*""#.into()), ..rule("string") },
        RuleSpec { words: Some(words), ..rule("keyword") },
        RuleSpec { pattern: Some(r"\b\d+(?:\.\d+)?\b".into()), ..rule("number") },
        RuleSpec { pattern: Some(r"[()\[\]{}:,.=+\-*/]".into()), ..rule("punct") },
    ])
    .unwrap();
    let line = "    if total > 42: return compute(items[3], \"label\", 1.5)  # running total\n";
    let text = line.repeat(64 * 1024 / line.len());
    let start = std::time::Instant::now();
    let spans = grammar.highlight(&text);
    let took = start.elapsed();
    println!("grammar: {} spans over {} KiB in {took:?}", spans.len(), text.len() / 1024);
    assert!(spans.len() > 10_000);
    assert!(took.as_millis() <= 200, "{took:?} (budget 20 ms, guard 200 ms)");
}
