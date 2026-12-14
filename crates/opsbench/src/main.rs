//! Prints peak heap, wall time and RSS for every user-visible editor operation at several file sizes,
//! using the same code paths the app uses.
//!
//! `cargo run --release -p opsbench -- [--sizes 1,10,50] [--only format]`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // measurement tool: not product code, aborting on a broken setup is right

use editor_core::{Document, SearchQuery};
use formats::{check_format_size, registry};
use perfkit::{data, measure, rss_bytes, Stats, MB};
use std::sync::atomic::AtomicBool;

struct Bench {
    sizes: Vec<usize>,
    only: Option<String>,
}

impl Bench {
    fn from_args() -> Self {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
        let sizes = value("--sizes").map_or(vec![1, 10], |s| s.split(',').filter_map(|n| n.parse().ok()).collect());
        Self { sizes, only: value("--only") }
    }

    fn selected(&self, op: &str, mb: usize, cap_mb: usize) -> bool {
        mb <= cap_mb && self.only.as_ref().is_none_or(|filter| op.contains(filter.as_str()))
    }

    /// Runs one measured operation if it passes the filter and the per-op size cap.
    fn run(&self, op: &str, mb: usize, cap_mb: usize, f: impl FnOnce() -> Stats) {
        if !self.selected(op, mb, cap_mb) {
            return;
        }
        let s = f();
        let rss = rss_bytes().map_or(0.0, |b| b as f64 / MB as f64);
        println!("| {op} | {mb} | {:.1} | {:.2} | {:.0} | {rss:.0} |", s.peak_mb(), s.peak_mb() / mb as f64, s.ms());
    }
}

fn doc_of(text: &str) -> Document {
    Document::from_bytes(text.as_bytes(), None)
}

fn needle() -> SearchQuery {
    SearchQuery { pattern: data::NEEDLE.into(), case_sensitive: true, ..Default::default() }
}

fn bench_core(b: &Bench, mb: usize) {
    let text = data::text(mb * MB);
    let bytes = text.clone().into_bytes();
    // This is an in-memory decode benchmark, not a filesystem open. Keep the distinction
    // explicit so the table cannot be read as measuring metadata, I/O, or atomicity.
    b.run("open (in-memory bytes)", mb, 200, || measure(|| Document::from_bytes(&bytes, None)).1);
    let mut doc = doc_of(&text);
    b.run("save (stream to sink)", mb, 200, || {
        let (result, stats) = measure(|| doc.write_to(&mut std::io::sink()));
        assert!(result.is_ok(), "streamed save failed: {result:?}");
        stats
    });
    let searcher = needle().searcher().unwrap();
    b.run("find-next", mb, 200, || {
        let (result, stats) = measure(|| searcher.find_next(doc.buffer(), 0));
        assert!(result.is_some(), "generated benchmark text did not contain the needle");
        stats
    });
    b.run("find-prev", mb, 200, || {
        let (result, stats) = measure(|| searcher.find_prev(doc.buffer(), doc.buffer().len()));
        assert!(result.is_some(), "generated benchmark text did not contain the needle");
        stats
    });
    b.run("count (cap 10k)", mb, 200, || {
        let (result, stats) = measure(|| searcher.count(doc.buffer(), 10_000, &AtomicBool::new(false)));
        assert!(result.count <= 10_000, "count exceeded its cap: {result:?}");
        stats
    });
    let word = SearchQuery { pattern: "fox".into(), ..Default::default() }.searcher().unwrap();
    b.run("replace-all (every line)", mb, 200, || {
        let (result, stats) = measure(|| word.replace_all_in(&mut doc, "cat"));
        assert!(result.expect("replace-all failed") > 0, "generated benchmark had no replace matches");
        stats
    });
    if b.selected("undo replace-all", mb, 200) && !b.selected("replace-all (every line)", mb, 200) {
        word.replace_all_in(&mut doc, "cat").expect("replace-all prerequisite failed");
    }
    b.run("undo replace-all", mb, 200, || {
        let (result, stats) = measure(|| doc.undo());
        assert!(result.is_some(), "replace-all did not create an undo step");
        stats
    });
    if b.selected("redo replace-all", mb, 200) && !b.selected("undo replace-all", mb, 200) {
        if !b.selected("replace-all (every line)", mb, 200) {
            word.replace_all_in(&mut doc, "cat").expect("replace-all prerequisite failed");
        }
        assert!(doc.undo().is_some(), "undo prerequisite failed");
    }
    b.run("redo replace-all", mb, 200, || {
        let (result, stats) = measure(|| doc.redo());
        assert!(result.is_some(), "undo did not create a redo step");
        stats
    });
    let tmp = tempfile::tempdir().unwrap();
    let input_path = tmp.path().join("a.txt");
    // Keep the atomic-save target outside the searched folder: folder-search must remain a one-file workload.
    let save_tmp = tempfile::tempdir().unwrap();
    let output_path = save_tmp.path().join("saved.txt");
    std::fs::write(&input_path, &text).unwrap();
    let open_limit = 400 * MB as u64;
    b.run("open (streamed file)", mb, 200, || {
        let (result, stats) = measure(|| {
            app_io::files::read_with(&input_path, open_limit, |reader, _| {
                Document::from_reader_limited(reader, None, open_limit as usize)
            })
        });
        let (opened, _) = result.expect("streamed file open failed");
        assert_eq!(opened.buffer().len(), text.len(), "streamed open changed the decoded text length");
        stats
    });
    b.run("save (atomic file)", mb, 200, || {
        let (result, stats) = measure(|| app_io::files::write_atomic_with(&output_path, |writer| doc.write_to(writer)));
        assert!(result.is_ok(), "atomic file save failed: {result:?}");
        assert_eq!(std::fs::read(&output_path).expect("atomic save output disappeared"), doc.to_bytes());
        stats
    });
    let opts = workspace::SearchOptions { max_file_bytes: 400 * MB as u64, ..Default::default() };
    b.run("folder search (1 file)", mb, 200, || {
        let (result, stats) =
            measure(|| workspace::search_folder(tmp.path(), &needle(), &opts, &AtomicBool::new(false)));
        let hits = result.expect("folder search failed");
        assert!(!hits.is_empty(), "generated benchmark text did not contain the needle");
        stats
    });
}

/// Caps (MB) for the format / minify / preview rows of one format; the generator builds the document.
fn bench_format(b: &Bench, mb: usize, id: &str, caps: [usize; 3], make: fn(usize) -> String) {
    let fmt = registry::by_id(id).unwrap();
    let text = make(mb * MB);
    let allowed = check_format_size(fmt.as_ref(), text.len()).is_ok();
    // Exactly what Tab::transform does: stream the formatter's output into a new rope from buffer chunks.
    let mut doc = doc_of(&text);
    b.run(&format!("format {id}"), mb, if allowed { caps[0] } else { 0 }, || {
        measure(|| {
            let before = doc.buffer().clone();
            doc.replace_with(|sink| fmt.format_buffer_to(&before, sink)).expect("format failed");
            assert!(!doc.buffer().is_empty(), "format produced an empty document");
        })
        .1
    });
    if !allowed {
        println!("| format {id} | {mb} | refused: over the {id} format limit | | | |");
    }
    let mut doc = doc_of(&text);
    if fmt.can_minify() {
        b.run(&format!("minify {id}"), mb, caps[1], || {
            measure(|| {
                let before = doc.buffer().clone();
                doc.replace_with(|sink| fmt.minify_buffer_to(&before, sink)).expect("minify failed");
                assert!(!doc.buffer().is_empty(), "minify produced an empty document");
            })
            .1
        });
    }
    let preview_ok = text.len() <= fmt.limits().max_preview_bytes;
    b.run(&format!("preview {id}"), mb, if preview_ok { caps[2] } else { 0 }, || {
        measure(|| {
            fmt.preview(&text).expect("preview failed");
        })
        .1
    });
}

fn main() {
    let b = Bench::from_args();
    println!("| operation | size MB | peak extra MB | peak / size | ms | RSS MB |");
    println!("|---|---|---|---|---|---|");
    for &mb in &b.sizes {
        bench_core(&b, mb);
        bench_format(&b, mb, "json", [200, 200, 10], data::json);
        bench_format(&b, mb, "csv", [200, 1, 200], data::csv);
        bench_format(&b, mb, "markdown", [4, 1, 4], data::markdown);
        bench_format(&b, mb, "html", [4, 1, 4], data::html);
        bench_format(&b, mb, "toml", [20, 1, 4], data::toml);
        bench_format(&b, mb, "yaml", [20, 1, 4], data::yaml);
    }
}
