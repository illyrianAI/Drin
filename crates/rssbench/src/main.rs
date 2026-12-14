//! Does the process give memory back after big operations? Runs heavy operations on a large document, drops
//! everything, and prints the resident set size that remains.
//!
//! `cargo run --release -p rssbench -- 40 --trim`. (A mimalloc comparison was run once and rejected, see
//! `docs/PERF.md`; the experiment's feature and dependency were removed.)
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // measurement tool: not product code, aborting on a broken setup is right

use editor_core::{Document, SearchQuery};
use formats::registry;
use perfkit::{data, rss_bytes, MB};
use std::sync::atomic::AtomicBool;

fn rss_mb() -> f64 {
    rss_bytes().map_or(0.0, |b| b as f64 / MB as f64)
}

fn step(name: &str, f: impl FnOnce()) -> f64 {
    let start = std::time::Instant::now();
    f();
    if std::env::args().any(|a| a == "--trim") {
        memtrim::trim();
    }
    let after = rss_mb();
    println!("| {name} | {after:.0} | {:.0} |", start.elapsed().as_secs_f64() * 1000.0);
    after
}

fn main() {
    let size = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(40) * MB;
    let allocator = "system (glibc)";
    let trim = if std::env::args().any(|a| a == "--trim") { ", malloc_trim after every step" } else { "" };
    println!("allocator: {allocator}{trim}, document size: {} MB\n", size / MB);
    println!("| after operation (fixtures retained until final row) | RSS MB | ms |\n|---|---|---|");
    let baseline = rss_mb();
    println!("| process start | {baseline:.0} | 0 |");
    let json = data::json(size);
    let text = data::text(size);
    step("open in-memory bytes + drop a document", || {
        let doc = Document::from_bytes(text.as_bytes(), None);
        assert_eq!(doc.buffer().len(), text.len());
    });
    step("format JSON (stream into a new rope), undo, drop", || {
        let mut doc = Document::from_bytes(json.as_bytes(), None);
        let f = registry::by_id("json").unwrap();
        let before = doc.buffer().clone();
        doc.replace_with(|sink| f.format_buffer_to(&before, sink)).unwrap();
        assert!(!doc.buffer().is_empty());
        assert!(doc.undo().is_some());
    });
    step("replace-all on every line, undo, redo, drop", || {
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        let s = SearchQuery { pattern: "fox".into(), ..Default::default() }.searcher().unwrap();
        let replacements = s.replace_all_in(&mut doc, "cat").unwrap();
        assert!(replacements > 0);
        assert!(doc.undo().is_some());
        assert!(doc.redo().is_some());
    });
    step("save (stream) + find + count, drop", || {
        let doc = Document::from_bytes(text.as_bytes(), None);
        doc.write_to(&mut std::io::sink()).unwrap();
        let s = SearchQuery { pattern: data::NEEDLE.into(), ..Default::default() }.searcher().unwrap();
        assert!(s.find_next(doc.buffer(), 0).is_some());
        assert_eq!(s.count(doc.buffer(), 10_000, &AtomicBool::new(false)).count, 1);
    });
    step("preview JSON tree (within UI size limit), drop", || {
        let format = registry::by_id("json").unwrap();
        // Leave room for the generator's final complete row and closing delimiter.
        let small = data::json(format.limits().max_preview_bytes / 2);
        assert!(small.len() <= format.limits().max_preview_bytes);
        let preview = format.preview(&small).expect("JSON preview failed");
        assert!(matches!(preview, formats::Preview::Tree(_)));
    });
    step("folder search of a large file, drop", || {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), &text).unwrap();
        let opts = workspace::SearchOptions { max_file_bytes: 400 * MB as u64, ..Default::default() };
        let q = SearchQuery { pattern: data::NEEDLE.into(), ..Default::default() };
        let results =
            workspace::search_folder(dir.path(), &q, &opts, &AtomicBool::new(false)).expect("folder search failed");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].hits.len(), 1);
    });
    drop((json, text));
    let end = step("drop the test inputs", || {});
    println!("\nresident memory retained after everything: {:.0} MB above process start", end - baseline);
}
