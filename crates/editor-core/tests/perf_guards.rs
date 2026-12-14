//! Wall-clock guards with wide (≥10×) margins. Ignored by default so `cargo test` stays deterministic; run with
//! `cargo test --release -- --ignored`. They exist to catch accidental O(n²) behaviour or per-operation O(n) copies.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::{Document, SearchQuery};
use perfkit::{data, MB};
use std::{sync::atomic::AtomicBool, time::Instant};

fn within(label: &str, limit_ms: u128, f: impl FnOnce()) {
    let start = Instant::now();
    f();
    let took = start.elapsed().as_millis();
    assert!(took <= limit_ms, "{label} took {took} ms (guard {limit_ms} ms)");
}

#[test]
#[ignore = "timing guard: cargo test --release -- --ignored"]
fn large_document_operations_stay_fast() {
    let text = data::text(50 * MB);
    let mut doc = None;
    within("open 50 MB", 1500, || doc = Some(Document::from_bytes(text.as_bytes(), None)));
    let mut doc = doc.unwrap();
    within("save 50 MB to a sink", 1500, || doc.write_to(&mut std::io::sink()).unwrap());

    let needle =
        SearchQuery { pattern: data::NEEDLE.into(), case_sensitive: true, ..Default::default() }.searcher().unwrap();
    within("find-next in 50 MB (match at 90%)", 400, || assert!(needle.find_next(doc.buffer(), 0).is_some()));
    within("find-prev in 50 MB", 400, || assert!(needle.find_prev(doc.buffer(), doc.buffer().len()).is_some()));
    within("count (cap 10k) in 50 MB", 400, || {
        assert_eq!(needle.count(doc.buffer(), 10_000, &AtomicBool::new(false)).count, 1)
    });

    let mid = doc.buffer().len() / 2;
    within("1000 keystrokes in 50 MB", 500, || {
        for i in 0..1000 {
            doc.edit(mid + i..mid + i, "x", true);
        }
    });
    within("undo of those keystrokes", 100, || {
        doc.undo();
    });
    let fox = SearchQuery { pattern: "fox".into(), ..Default::default() }.searcher().unwrap();
    within("replace-all on every line of 50 MB", 6000, || {
        assert!(fox.replace_all_in(&mut doc, "cat").unwrap() > 500_000)
    });
    within("undo replace-all", 50, || {
        doc.undo();
    });
}
