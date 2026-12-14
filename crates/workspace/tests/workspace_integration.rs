//! Cross-crate integration tests covering `editor-core` + `app-io` + `workspace`:
//! atomic save/reload round-trips, recovery streaming, ignore/tree rules, large-file streaming search,
//! cancellation, confirmed replace safety, trailing-slash globs, and security boundaries.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use app_io::{files, recovery::Recovery, FileStamp, IoError};
use editor_core::{decode_text, Document, LineCol, LineEnding, SearchQuery, TextEncoding};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use workspace::{
    ignore::{is_dimmed_dir, is_hidden, is_skipped_dir, is_vcs_dir, looks_binary},
    list_dir, list_dir_for_explorer, list_files_recursive, replace_confirmed,
    search::{matches_glob, search_folder, FileHits, Hit, SearchOptions},
};

fn q(pattern: &str) -> SearchQuery {
    SearchQuery { pattern: pattern.into(), ..Default::default() }
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, bytes).unwrap();
    p
}

#[test]
fn cross_crate_atomic_save_reload_roundtrip_all_encodings_and_concurrent_edit() {
    let dir = tempfile::tempdir().unwrap();
    let sample = "héllo world\n日本語 😀 line\nlast line\n";

    for enc in [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
        for le in [LineEnding::Lf, LineEnding::CrLf] {
            let path = dir.path().join(format!("{enc:?}_{le:?}.txt"));
            let mut doc = Document::from_bytes(sample.as_bytes(), Some(path.clone()));
            doc.encoding = enc;
            doc.line_ending = le;

            let saved_stamp = files::write_atomic_checked_with(&path, None, |w| doc.write_to(w)).unwrap();
            assert_eq!(saved_stamp, FileStamp::of(&path));

            let (reloaded, read_stamp) = files::read_with(&path, files::MAX_READ_BYTES, |reader, _| {
                Document::from_reader_limited(reader, Some(path.clone()), 1024 * 1024)
            })
            .unwrap();
            assert_eq!(read_stamp, saved_stamp);
            assert_eq!(reloaded.encoding, enc);
            assert_eq!(reloaded.line_ending, le);
            assert!(!reloaded.lossy);
            assert_eq!(reloaded.to_text(), sample);

            // Concurrent external edit during checked save returns IoError::Changed and preserves disk file.
            let mut edited = reloaded;
            edited.replace_range(0..5, "LOCAL");
            let conflict = files::write_atomic_checked_with(&path, read_stamp, |w| {
                std::fs::write(&path, b"EXTERNAL DISK VERSION\n")?;
                edited.write_to(w)
            });
            assert!(matches!(conflict, Err(IoError::Changed { .. })));
            assert_eq!(std::fs::read(&path).unwrap(), b"EXTERNAL DISK VERSION\n");
        }
    }
}

#[test]
fn cross_crate_crash_journal_streaming_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("recovery_root");
    let orig_utf16 = dir.path().join("utf16.txt");
    let orig_lossy = dir.path().join("lossy.txt");

    {
        let rec = Recovery::isolated(root.clone()).unwrap();

        let mut doc = Document::from_bytes("héllo\n日本😀\n".as_bytes(), Some(orig_utf16.clone()));
        doc.encoding = TextEncoding::Utf16Be;
        doc.line_ending = LineEnding::CrLf;
        rec.save_with("doc-utf16", Some(&orig_utf16), |w| doc.write_to(w)).unwrap();

        // Raw invalid UTF-8 bytes preserve lossy flag upon recovery through Document::from_bytes.
        rec.save("doc-lossy", Some(&orig_lossy), b"ok \xFF\xFE\r\nend\r\n").unwrap();
        // Drop `rec` without discarding to simulate an abrupt crash.
    }

    let recovered = Recovery::isolated(root).unwrap();
    let entries = recovered.list();
    assert_eq!(entries.len(), 2);

    let e_utf16 = entries.iter().find(|e| e.id.ends_with("/doc-utf16")).unwrap();
    let d_utf16 = Document::from_bytes(&e_utf16.bytes, e_utf16.original.clone());
    assert_eq!(d_utf16.encoding, TextEncoding::Utf16Be);
    assert_eq!(d_utf16.line_ending, LineEnding::CrLf);
    assert!(!d_utf16.lossy);
    assert_eq!(d_utf16.to_text(), "héllo\n日本😀\n");
    assert_eq!(d_utf16.path.as_deref(), Some(orig_utf16.as_path()));

    let e_lossy = entries.iter().find(|e| e.id.ends_with("/doc-lossy")).unwrap();
    let d_lossy = Document::from_bytes(&e_lossy.bytes, e_lossy.original.clone());
    assert!(d_lossy.lossy);
    assert_eq!(d_lossy.line_ending, LineEnding::CrLf);
    assert_eq!(d_lossy.path.as_deref(), Some(orig_lossy.as_path()));
}

#[test]
fn ignore_rules_and_binary_sniff_boundaries() {
    // 0-byte is not binary.
    assert!(!looks_binary(b""));
    assert!(!looks_binary(b"plain utf-8 text\n"));

    // NUL at index 8191 (inside 8 KiB sniff window) -> binary; NUL at index 8192 -> not binary.
    let mut nul_at_8191 = vec![b'a'; 8192];
    nul_at_8191[8191] = 0;
    assert!(looks_binary(&nul_at_8191));

    let mut nul_at_8192 = vec![b'a'; 8193];
    nul_at_8192[8192] = 0;
    assert!(!looks_binary(&nul_at_8192));

    // UTF-16LE and UTF-16BE BOMs contain NUL bytes for ASCII chars but are NOT binary.
    assert!(!looks_binary(&[0xFF, 0xFE, b'h', 0x00, b'i', 0x00]));
    assert!(!looks_binary(&[0xFE, 0xFF, 0x00, b'h', 0x00, b'i']));
    // UTF-8 BOM + NUL IS binary.
    assert!(looks_binary(&[0xEF, 0xBB, 0xBF, 0x00]));

    for vcs in [".git", ".hg", ".svn"] {
        assert!(is_vcs_dir(vcs));
        assert!(is_skipped_dir(vcs));
        assert!(!is_dimmed_dir(vcs));
    }
    for dimmed in ["node_modules", "target", ".idea", ".vscode"] {
        assert!(is_dimmed_dir(dimmed));
        assert!(is_skipped_dir(dimmed));
        assert!(!is_vcs_dir(dimmed));
    }
    assert!(!is_vcs_dir("src") && !is_dimmed_dir("src") && !is_skipped_dir("src"));
    assert!(is_hidden(Path::new(".env")));
    assert!(is_hidden(Path::new("a/b/.gitignore")));
    assert!(!is_hidden(Path::new("a/b/main.rs")));
}

#[test]
fn tree_explorer_listing_and_symlink_behavior() {
    let dir = tempfile::tempdir().unwrap();
    for d in [".git", ".hg", ".svn", "target", "node_modules", ".vscode", "src"] {
        std::fs::create_dir(dir.path().join(d)).unwrap();
    }
    write_file(dir.path(), "src/lib.rs", b"pub fn x() {}\n");
    write_file(dir.path(), "target/out.txt", b"build\n");
    write_file(dir.path(), "node_modules/pkg.js", b"js\n");
    write_file(dir.path(), ".env", b"SECRET=1\n");

    let explorer_visible: Vec<String> =
        list_dir_for_explorer(dir.path(), false).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(explorer_visible, ["node_modules", "src", "target"]);

    let explorer_hidden: Vec<String> =
        list_dir_for_explorer(dir.path(), true).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(explorer_hidden, [".vscode", "node_modules", "src", "target", ".env"]);

    // Standard list_dir skips target and node_modules as well.
    let standard: Vec<String> = list_dir(dir.path(), false).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(standard, ["src"]);

    // list_files_recursive skips VCS/build dirs and hidden files on all platforms.
    let recursive_all = list_files_recursive(dir.path(), false, 100);
    assert_eq!(recursive_all, [dir.path().join("src").join("lib.rs")]);

    #[cfg(unix)]
    {
        let target_file = write_file(dir.path(), "real.txt", b"hi");
        let link_file = dir.path().join("link_file.txt");
        let link_dir = dir.path().join("link_src");
        std::os::unix::fs::symlink(&target_file, &link_file).unwrap();
        std::os::unix::fs::symlink(dir.path().join("src"), &link_dir).unwrap();

        let listed = list_dir(dir.path(), false).unwrap();
        assert!(listed.iter().any(|e| e.name == "link_file.txt" && !e.is_dir));
        assert!(listed.iter().any(|e| e.name == "link_src" && e.is_dir));

        let recursive = list_files_recursive(dir.path(), false, 100);
        assert!(!recursive.contains(&link_file), "recursive listing skips file symlinks");
        assert!(recursive.iter().all(|p| !p.starts_with(&link_dir)), "recursive listing skips directory symlinks");
    }
}

#[test]
fn search_folder_large_streamed_paths_fallbacks_and_hit_limit_drain() {
    const STREAM_CHUNK: usize = 256 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let opts = SearchOptions { max_file_bytes: 4 * 1024 * 1024, ..Default::default() };
    let none = AtomicBool::new(false);

    // 1. UTF-8 BOM > 256 KiB (streamed path strips BOM and preserves exact line/col/range).
    let mut bom_body = String::from("prefix NEEDLE here\n");
    while bom_body.len() < STREAM_CHUNK + 1024 {
        bom_body.push_str("filler line 0123456789abcdef\n");
    }
    bom_body.push_str("after chunk NEEDLE end\n");
    let bom_bytes = TextEncoding::Utf8Bom.encode(&bom_body);
    let bom_path = write_file(dir.path(), "01_bom.txt", &bom_bytes);

    // 2. UTF-16LE > 256 KiB (fallback from streamed to whole-file guarded path).
    let mut utf16_body = String::from("first NEEDLE\n");
    while utf16_body.len() < STREAM_CHUNK / 2 + 1024 {
        utf16_body.push_str("utf16 filler line 0123456789\n");
    }
    utf16_body.push_str("tail NEEDLE\n");
    let utf16_bytes = TextEncoding::Utf16Le.encode(&utf16_body);
    assert!(utf16_bytes.len() > STREAM_CHUNK);
    let utf16_path = write_file(dir.path(), "02_utf16.txt", &utf16_bytes);

    // 3. Invalid UTF-8 > 256 KiB (fallback on invalid byte after first chunk).
    let mut invalid_bytes = b"top NEEDLE\n".to_vec();
    while invalid_bytes.len() < STREAM_CHUNK + 512 {
        invalid_bytes.extend_from_slice(b"valid ascii line 0123456789\n");
    }
    invalid_bytes.extend_from_slice(b"bad \xFF byte NEEDLE\n");
    let invalid_path = write_file(dir.path(), "03_invalid.txt", &invalid_bytes);

    // 4. CRLF straddling exact 256 KiB chunk boundary (byte 262143 = '\r', byte 262144 = '\n').
    let mut crlf_bytes = b"line1 NEEDLE 0123456789abcdef01\r\n".to_vec(); // 33 bytes
    assert_eq!(crlf_bytes.len(), 33);
    for _ in 0..8190 {
        crlf_bytes.extend_from_slice(b"0123456789abcdef0123456789abcd\r\n"); // 32 bytes each
    }
    assert_eq!(crlf_bytes.len(), STREAM_CHUNK - 31);
    crlf_bytes.extend_from_slice(b"boundary NEEDLE 0123456789abcd\r\n"); // \r at 262143, \n at 262144
    assert_eq!(crlf_bytes[STREAM_CHUNK - 1], b'\r');
    assert_eq!(crlf_bytes[STREAM_CHUNK], b'\n');
    crlf_bytes.extend_from_slice(b"nextline NEEDLE\r\n");
    let crlf_path = write_file(dir.path(), "04_crlf.txt", &crlf_bytes);

    // Verify all 4 files match an independent decode_text oracle for ranges and line/col.
    let results = search_folder(dir.path(), &q("NEEDLE"), &opts, &none).unwrap();
    assert_eq!(results.len(), 4);
    for (path, raw, expected_hits) in [
        (&bom_path, bom_bytes.as_slice(), 2usize),
        (&utf16_path, utf16_bytes.as_slice(), 2usize),
        (&invalid_path, invalid_bytes.as_slice(), 2usize),
        (&crlf_path, crlf_bytes.as_slice(), 3usize),
    ] {
        let fh = results.iter().find(|f| &f.path == path).unwrap();
        assert_eq!(fh.hits.len(), expected_hits, "path={}", path.display());
        let decoded = decode_text(raw);
        for hit in &fh.hits {
            assert_eq!(&decoded.text[hit.range.clone()], "NEEDLE", "range mismatch for {}", path.display());
            assert_eq!(hit.pos, LineCol::from_offset(&decoded.text, hit.range.start));
        }
    }

    // 5. Multiline regex fallback & single-line > 256 KiB fallback.
    let multiline_dir = tempfile::tempdir().unwrap();
    let mut ml = "pad line 0123456789abcdef\n".repeat(11_000); // > 256 KiB
    ml.push_str("ALPHA\nBETA\n");
    write_file(multiline_dir.path(), "ml.txt", ml.as_bytes());
    let mut long_line = "x".repeat(STREAM_CHUNK + 1024);
    long_line.push_str("OMEGA");
    write_file(multiline_dir.path(), "long.txt", long_line.as_bytes());

    let ml_query = SearchQuery { pattern: r"ALPHA\nBETA".into(), use_regex: true, ..Default::default() };
    let ml_res = search_folder(multiline_dir.path(), &ml_query, &opts, &none).unwrap();
    assert_eq!(ml_res.len(), 1);
    assert_eq!(ml_res[0].hits.len(), 1);

    let ll_res = search_folder(multiline_dir.path(), &q("OMEGA"), &opts, &none).unwrap();
    assert_eq!(ll_res.len(), 1);
    assert_eq!(ll_res[0].hits[0].range, (STREAM_CHUNK + 1024)..(STREAM_CHUNK + 1029));

    // 6. Hit-limit mid-file drain on a >256 KiB streamed file.
    let drain_dir = tempfile::tempdir().unwrap();
    let mut drain_text = "hit 1\nhit 2\nhit 3\nhit 4\n".to_owned();
    drain_text.push_str(&"filler 0123456789abcdef\n".repeat(12_000));
    drain_text.push_str("hit 5\n");
    write_file(drain_dir.path(), "drain.txt", drain_text.as_bytes());
    let cap_opts = SearchOptions { max_results: 3, ..opts };
    let drained = search_folder(drain_dir.path(), &q("hit"), &cap_opts, &none).unwrap();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].hits.len(), 3);
    assert!(drained[0].stamp.is_some());
}

#[test]
fn cancellation_in_search_folder_and_replace_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..40 {
        write_file(dir.path(), &format!("f_{i:02}.txt"), b"alpha beta alpha\n");
    }
    let opts = SearchOptions::default();
    let query = q("alpha");

    // Pre-cancelled search_folder returns empty immediately.
    let cancelled_search = search_folder(dir.path(), &query, &opts, &AtomicBool::new(true)).unwrap();
    assert!(cancelled_search.is_empty());

    let results = search_folder(dir.path(), &query, &opts, &AtomicBool::new(false)).unwrap();
    assert_eq!(results.len(), 40);

    // Pre-cancelled replace_confirmed sets report.cancelled == true and modifies nothing.
    let report = replace_confirmed(&results, &query, "gamma", &opts, &[], &AtomicBool::new(true)).unwrap();
    assert!(report.cancelled);
    assert!(report.changed.is_empty());
    assert!(report.skipped.is_empty());
    assert_eq!(std::fs::read_to_string(dir.path().join("f_00.txt")).unwrap(), "alpha beta alpha\n");

    // Concurrent mid-run cancellation in both search_folder and replace_confirmed stays consistent.
    let search_cancel = AtomicBool::new(false);
    std::thread::scope(|s| {
        let h = s.spawn(|| search_folder(dir.path(), &query, &opts, &search_cancel).unwrap());
        search_cancel.store(true, Ordering::Relaxed);
        let partial = h.join().unwrap();
        assert!(partial.len() <= 40);
    });

    let rep_cancel = AtomicBool::new(false);
    let report = std::thread::scope(|s| {
        let h = s.spawn(|| replace_confirmed(&results, &query, "gamma", &opts, &[], &rep_cancel).unwrap());
        rep_cancel.store(true, Ordering::Relaxed);
        h.join().unwrap()
    });
    for (p, _) in &report.changed {
        assert_eq!(std::fs::read_to_string(p).unwrap(), "gamma beta gamma\n");
    }
    if report.cancelled {
        assert!(report.changed.len() < 40);
    }
}

#[test]
fn replace_confirmed_safety_edges_and_encoding_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let opts = SearchOptions::default();
    let none = AtomicBool::new(false);
    let query = q("hello");

    let changed_disk = write_file(dir.path(), "01_changed.txt", b"hello world\n");
    let lossy_file = write_file(dir.path(), "02_lossy.txt", b"hello \xFF bad\n");
    let overlap_file = write_file(dir.path(), "03_overlap.txt", b"hello hello\n");
    let stale_range_file = write_file(dir.path(), "04_stale.txt", b"hello world\n");
    let noop_file = write_file(dir.path(), "05_noop.txt", b"hello world\n");
    let dirty_file = write_file(dir.path(), "06_dirty.txt", b"hello world\n");
    let utf16_file = write_file(dir.path(), "07_utf16.txt", &TextEncoding::Utf16Be.encode("hello\r\nworld\r\n"));
    let bom_file = write_file(dir.path(), "08_bom.txt", &TextEncoding::Utf8Bom.encode("hello\r\nworld\r\n"));

    let mut found = search_folder(dir.path(), &query, &opts, &none).unwrap();

    // Mutate 01_changed.txt after search to invalidate its FileStamp.
    std::fs::write(&changed_disk, b"external edit\n").unwrap();

    // Corrupt hit ranges for overlap & stale tests while keeping their valid FileStamp.
    if let Some(fh) = found.iter_mut().find(|f| f.path == overlap_file) {
        fh.hits = vec![
            Hit { pos: LineCol { line: 1, col: 1 }, range: 0..5, line_text: "hello hello".into() },
            Hit { pos: LineCol { line: 1, col: 4 }, range: 3..8, line_text: "hello hello".into() },
        ];
    }
    if let Some(fh) = found.iter_mut().find(|f| f.path == stale_range_file) {
        fh.hits = vec![Hit { pos: LineCol { line: 1, col: 7 }, range: 6..11, line_text: "hello world".into() }];
    }

    // Separate check for no-op replacement: must not rewrite or report as changed/skipped.
    let noop_before = FileStamp::of(&noop_file).unwrap();
    let noop_entry: Vec<FileHits> = found.iter().filter(|f| f.path == noop_file).cloned().collect();
    let noop_report = replace_confirmed(&noop_entry, &query, "hello", &opts, &[], &none).unwrap();
    assert!(noop_report.changed.is_empty() && noop_report.skipped.is_empty());
    assert_eq!(FileStamp::of(&noop_file).unwrap(), noop_before, "no-op replacement must not rewrite file");

    // Run replace_confirmed on remaining files with dirty_file marked dirty.
    let batch: Vec<FileHits> = found.into_iter().filter(|f| f.path != noop_file).collect();
    let report = replace_confirmed(&batch, &query, "HOWDY", &opts, std::slice::from_ref(&dirty_file), &none).unwrap();

    let changed_paths: Vec<&Path> = report.changed.iter().map(|(p, _)| p.as_path()).collect();
    assert_eq!(changed_paths, [utf16_file.as_path(), bom_file.as_path()]);
    assert_eq!(report.skipped.len(), 5);
    assert!(report.skipped.iter().any(|(p, r)| p == &changed_disk && r.contains("changed")));
    assert!(report.skipped.iter().any(|(p, r)| p == &lossy_file && r.contains("undecodable")));
    assert!(report.skipped.iter().any(|(p, r)| p == &overlap_file && r.contains("range")));
    assert!(report.skipped.iter().any(|(p, r)| p == &stale_range_file && r.contains("no longer exists")));
    assert!(report.skipped.iter().any(|(p, r)| p == &dirty_file && r.contains("unsaved")));

    // Verify skipped files untouched and replaced files preserved UTF-16BE / UTF-8 BOM / CRLF.
    assert_eq!(std::fs::read(&changed_disk).unwrap(), b"external edit\n");
    assert_eq!(std::fs::read(&lossy_file).unwrap(), b"hello \xFF bad\n");
    assert_eq!(std::fs::read(&overlap_file).unwrap(), b"hello hello\n");
    assert_eq!(std::fs::read(&stale_range_file).unwrap(), b"hello world\n");
    assert_eq!(std::fs::read(&dirty_file).unwrap(), b"hello world\n");
    assert_eq!(std::fs::read(&utf16_file).unwrap(), TextEncoding::Utf16Be.encode("HOWDY\r\nworld\r\n"));
    assert_eq!(std::fs::read(&bom_file).unwrap(), TextEncoding::Utf8Bom.encode("HOWDY\r\nworld\r\n"));
}

#[test]
fn trailing_slash_globs_pathological_glob_depth_cap_symlinks_and_weird_names() {
    let dir = tempfile::tempdir().unwrap();
    let none = AtomicBool::new(false);
    write_file(dir.path(), "tests/a.rs", b"needle\n");
    write_file(dir.path(), "tests/sub/b.rs", b"needle\n");
    write_file(dir.path(), "tests_other/c.rs", b"needle\n");
    write_file(dir.path(), "src/lib.rs", b"needle\n");
    write_file(dir.path(), "docs/guide.md", b"needle\n");
    write_file(dir.path(), "empty.txt", b"");
    write_file(dir.path(), "my notes file.txt", b"needle\n");
    write_file(dir.path(), "日本語 файл 🚀.txt", b"needle\n");

    // Trailing-slash include/exclude globs must match files under tests/ consistently with matches_glob.
    let inc_tests = search_folder(
        dir.path(),
        &q("needle"),
        &SearchOptions { include: "tests/".into(), ..Default::default() },
        &none,
    )
    .unwrap();
    let inc_rel: Vec<String> = inc_tests
        .iter()
        .map(|f| f.path.strip_prefix(dir.path()).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(inc_rel, ["tests/a.rs", "tests/sub/b.rs"]);

    let inc_backslash = search_folder(
        dir.path(),
        &q("needle"),
        &SearchOptions { include: r"tests\, docs/".into(), ..Default::default() },
        &none,
    )
    .unwrap();
    assert_eq!(inc_backslash.len(), 3);

    let exc_tests = search_folder(
        dir.path(),
        &q("needle"),
        &SearchOptions { exclude: "tests/".into(), ..Default::default() },
        &none,
    )
    .unwrap();
    assert!(exc_tests.iter().all(|f| !f.path.strip_prefix(dir.path()).unwrap().starts_with("tests")));
    assert!(exc_tests.iter().any(|f| f.path.ends_with("c.rs")), "tests_other/ must not be excluded by tests/");
    assert!(exc_tests.iter().any(|f| f.path.ends_with("my notes file.txt")));
    assert!(exc_tests.iter().any(|f| f.path.ends_with("日本語 файл 🚀.txt")));
    assert!(exc_tests.iter().all(|f| !f.path.ends_with("empty.txt")));

    // Pathological glob stays linear (never exponential backtracking).
    let start = Instant::now();
    let long_b = "b".repeat(200);
    assert!(!matches_glob("**/**/**/**/**/**a", &long_b));
    assert!(matches_glob("**/**/**/**/**/**a", &format!("{long_b}a")));
    let _ = search_folder(
        dir.path(),
        &q("needle"),
        &SearchOptions { include: "**/**/**/**/**/**a".into(), ..Default::default() },
        &none,
    )
    .unwrap();
    assert!(start.elapsed() < Duration::from_secs(2), "pathological glob took {:?}", start.elapsed());

    // MAX_WALK_DEPTH (128) cap: shallow file is found, file beyond 128 nested directories is skipped.
    let depth_dir = tempfile::tempdir().unwrap();
    let root_path = std::fs::canonicalize(depth_dir.path()).unwrap();
    write_file(&root_path, "shallow.txt", b"depth_needle\n");
    let mut cur = root_path.clone();
    for _ in 0..132 {
        cur = cur.join("d");
        std::fs::create_dir(&cur).unwrap();
    }
    std::fs::write(cur.join("too_deep.txt"), b"depth_needle\n").unwrap();
    let depth_hits = search_folder(&root_path, &q("depth_needle"), &SearchOptions::default(), &none).unwrap();
    assert_eq!(depth_hits.len(), 1);
    assert!(depth_hits[0].path.ends_with("shallow.txt"));
    // Clean up long path explicitly via verbatim/canonical root so Windows TempDir drop never leaves orphans.
    let _ = std::fs::remove_dir_all(root_path.join("d"));

    // Symlink directory cycles and outside-root symlink escapes are skipped cleanly on Unix.
    #[cfg(unix)]
    {
        let root_td = tempfile::tempdir().unwrap();
        let outside_td = tempfile::tempdir().unwrap();
        write_file(root_td.path(), "inside/ok.txt", b"secret_needle\n");
        let outside_file = write_file(outside_td.path(), "leak.txt", b"secret_needle\n");
        std::os::unix::fs::symlink(root_td.path(), root_td.path().join("inside/cycle")).unwrap();
        std::os::unix::fs::symlink(outside_td.path(), root_td.path().join("escape_dir")).unwrap();
        std::os::unix::fs::symlink(&outside_file, root_td.path().join("escape_file.txt")).unwrap();

        let res = search_folder(root_td.path(), &q("secret_needle"), &SearchOptions::default(), &none).unwrap();
        assert_eq!(res.len(), 1);
        assert!(res[0].path.ends_with("ok.txt"));
    }
}
