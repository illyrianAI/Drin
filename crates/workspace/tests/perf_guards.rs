//! Wall-clock guards (ignored by default; `cargo test --release -- --ignored`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::SearchQuery;
use perfkit::{data, MB};
use std::{sync::atomic::AtomicBool, time::Instant};
use workspace::{search_folder, SearchOptions};

#[test]
#[ignore = "timing guard: cargo test --release -- --ignored"]
fn folder_search_over_many_hits_is_linear() {
    let dir = tempfile::tempdir().unwrap();
    // ~40 MB where every line matches: tens of thousands of hits in one file.
    std::fs::write(dir.path().join("a.txt"), data::text(40 * MB)).unwrap();
    let opts = SearchOptions { max_file_bytes: 100 * MB as u64, max_results: 1_000_000, ..Default::default() };
    let query = SearchQuery { pattern: "fox".into(), ..Default::default() };
    let start = Instant::now();
    let found = search_folder(dir.path(), &query, &opts, &AtomicBool::new(false)).unwrap();
    let took = start.elapsed().as_millis();
    assert!(found[0].hits.len() > 500_000);
    assert!(took < 5000, "searching 40 MB with {} hits took {took} ms", found[0].hits.len());
}
