//! Reproducible large-workspace checks; corpus setup is outside the measured search.
use editor_core::SearchQuery;
use perfkit::{measure, serial};
use std::sync::atomic::AtomicBool;
use workspace::{search_folder, SearchOptions};

#[test]
fn wide_workspaces_preserve_exact_results_and_global_caps() {
    let _serial = serial();
    for files in [100, 10_000] {
        let root = tempfile::tempdir().unwrap();
        for dir in 0..files / 100 {
            let folder = root.path().join(format!("d{dir:03}"));
            std::fs::create_dir(&folder).unwrap();
            for file in 0..100 {
                std::fs::write(folder.join(format!("f{file:03}.txt")), "héllo needle\r\nsecond line\r\n").unwrap();
            }
        }
        let query = SearchQuery { pattern: "needle".into(), ..Default::default() };
        let opts = SearchOptions { max_results: files + 1, ..Default::default() };
        let (found, stats) = measure(|| search_folder(root.path(), &query, &opts, &AtomicBool::new(false)).unwrap());
        assert_eq!(found.len(), files);
        assert!(found.windows(2).all(|pair| pair[0].path < pair[1].path));
        for file in &found {
            assert_eq!(file.hits.len(), 1);
            assert_eq!(file.hits[0].range, 7..13);
            assert_eq!(file.hits[0].pos, editor_core::LineCol { line: 1, col: 7 });
        }
        println!(
            "files={files} search_ms={:.3} peak_extra_bytes={} retained_bytes={}",
            stats.ms(),
            stats.peak_extra,
            stats.retained
        );
        let opts = SearchOptions { max_results: 73, ..opts };
        let capped = search_folder(root.path(), &query, &opts, &AtomicBool::new(false)).unwrap();
        assert_eq!(capped.iter().map(|file| file.hits.len()).sum::<usize>(), 73);
        assert!(search_folder(root.path(), &query, &opts, &AtomicBool::new(true)).unwrap().is_empty());
    }
}
