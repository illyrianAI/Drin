//! Memory budgets for searching and replacing. This binary must contain only measured tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::{Buffer, Document, SearchQuery};
use perfkit::{data, measure, serial, MB};
use std::sync::atomic::AtomicBool;

const SIZE: usize = 20 * MB;

fn query(pattern: &str) -> SearchQuery {
    SearchQuery { pattern: pattern.into(), case_sensitive: true, ..Default::default() }
}

#[test]
fn next_prev_count_and_range_searches_allocate_almost_nothing_on_a_large_buffer() {
    let _serial = serial();
    let buffer = Buffer::from_text(&data::text(SIZE));
    let searcher = query(data::NEEDLE).searcher().unwrap();
    let regex =
        SearchQuery { pattern: r"NEEDLE_\w+".into(), use_regex: true, ..Default::default() }.searcher().unwrap();

    for (label, s) in [("literal", &searcher), ("regex", &regex)] {
        let (hit, next) = measure(|| s.find_next(&buffer, 0));
        assert!(hit.is_some());
        assert!(next.peak_extra < 256 * 1024, "{label} find_next allocated {} bytes", next.peak_extra);

        let (hit, prev) = measure(|| s.find_prev(&buffer, buffer.len()));
        assert!(hit.is_some());
        assert!(prev.peak_extra < 256 * 1024, "{label} find_prev allocated {} bytes", prev.peak_extra);

        let (n, count) = measure(|| s.count(&buffer, 10_000, &AtomicBool::new(false)));
        assert_eq!(n.count, 1);
        assert!(count.peak_extra < 256 * 1024, "{label} count allocated {} bytes", count.peak_extra);
    }

    let (found, range) = measure(|| searcher.find_in_range(&buffer, 0..buffer.len(), 5000));
    assert_eq!(found.len(), 1);
    assert!(range.peak_extra < 64 * 1024);
}

#[test]
fn bounded_navigation_does_not_collect_high_match_scopes() {
    let _serial = serial();
    let buffer = Buffer::from_text(&"a ".repeat(4 * MB));
    let searcher = query("a").searcher().unwrap();
    let (next, next_stats) = measure(|| searcher.find_next_in_range(&buffer, 0..buffer.len(), buffer.len() / 2));
    assert_eq!(next, Some(buffer.len() / 2..buffer.len() / 2 + 1));
    assert!(next_stats.peak_extra < MB, "bounded next allocated {} bytes", next_stats.peak_extra);
    let (prev, prev_stats) = measure(|| searcher.find_prev_in_range(&buffer, 0..buffer.len(), buffer.len() / 2));
    assert!(prev.is_some());
    assert!(prev_stats.peak_extra < MB, "bounded prev allocated {} bytes", prev_stats.peak_extra);
}

#[test]
fn replacing_a_rare_match_in_a_large_document_rebuilds_only_the_touched_chunks() {
    let _serial = serial();
    let mut doc = Document::from_bytes(data::text(SIZE).as_bytes(), None);
    let searcher = query(data::NEEDLE).searcher().unwrap();
    let (n, stats) = measure(|| searcher.replace_all_in(&mut doc, "REPLACED_MARK").unwrap());
    assert_eq!(n, 1);
    assert!(doc.history.pinned_bytes() > 0 && doc.history.pinned_bytes() < 16 * 1024);
    assert!(stats.peak_extra < 128 * 1024, "one replacement in 20 MB allocated {} bytes", stats.peak_extra);
    let (_, undo) = measure(|| doc.undo());
    assert!(undo.peak_extra < 64 * 1024);
}

#[test]
fn replacing_in_every_line_stays_near_one_new_copy_of_the_text() {
    let _serial = serial();
    let size = 8 * MB;
    let mut doc = Document::from_bytes(data::text(size).as_bytes(), None);
    let searcher = query("fox").searcher().unwrap();
    let (n, stats) = measure(|| searcher.replace_all_in(&mut doc, "cat").unwrap());
    assert!(n > 100_000, "{n}");
    assert!(doc.history.pinned_bytes() >= size, "a broad replace must charge the old rope to history");
    let ratio = stats.peak_extra as f64 / size as f64;
    assert!(ratio < 1.8, "replace-all (every line) peaked at {ratio:.2}× the text (was 4.4× before)");
    let (_, undo) = measure(|| doc.undo());
    assert!(undo.peak_extra < 64 * 1024, "undo copied {} bytes", undo.peak_extra);
}

#[test]
fn compiling_and_matching_repeatedly_does_not_leak() {
    let _serial = serial();
    let buffer = Buffer::from_text(&data::text(MB));
    let q = query("lazy dog");
    let (_, stats) = measure(|| {
        for _ in 0..200 {
            let s = q.searcher().unwrap();
            assert!(s.find_next(&buffer, 0).is_some());
        }
    });
    assert!(stats.retained < 64 * 1024, "retained {} bytes after 200 compiles", stats.retained);
}
