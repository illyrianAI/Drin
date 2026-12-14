//! Memory budgets for folder search/replace. This binary must contain only measured tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::SearchQuery;
use perfkit::{data, measure, serial, MB};
use std::sync::atomic::AtomicBool;
use workspace::{replace_in_folder, search_folder, SearchOptions};

const SIZE: usize = 8 * MB;

fn opts() -> SearchOptions {
    SearchOptions { max_file_bytes: 400 * MB as u64, ..Default::default() }
}

fn needle() -> SearchQuery {
    SearchQuery { pattern: data::NEEDLE.into(), case_sensitive: true, ..Default::default() }
}

#[test]
fn searching_a_file_costs_about_one_copy_of_it() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), data::text(SIZE)).unwrap();
    let (found, stats) = measure(|| search_folder(dir.path(), &needle(), &opts(), &AtomicBool::new(false)).unwrap());
    assert_eq!(found[0].hits.len(), 1);
    let ratio = stats.peak_extra as f64 / SIZE as f64;
    assert!(ratio < 1.3, "folder search peaked at {ratio:.2}× the file (was 4.1× before)");
}

#[test]
fn replacing_in_a_file_needs_the_bytes_plus_one_new_text_and_nothing_else() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, data::text(SIZE)).unwrap();
    let query = SearchQuery { pattern: "fox".into(), ..Default::default() };
    let (changed, stats) = measure(|| replace_in_folder(std::slice::from_ref(&path), &query, "cat", &opts()).unwrap());
    assert!(changed[0].1 > 100_000);
    let ratio = stats.peak_extra as f64 / SIZE as f64;
    assert!(ratio < 2.4, "folder replace peaked at {ratio:.2}× the file");
}

#[test]
fn a_huge_binary_file_is_rejected_without_being_read() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let mut blob = vec![b'a'; 60 * MB];
    blob[100] = 0; // NUL within the first 8 KiB marks it binary
    std::fs::write(dir.path().join("blob.bin"), &blob).unwrap();
    drop(blob);
    let (found, stats) = measure(|| search_folder(dir.path(), &needle(), &opts(), &AtomicBool::new(false)).unwrap());
    assert!(found.is_empty());
    assert!(stats.peak_extra < MB, "a 60 MB binary file allocated {} bytes", stats.peak_extra);
}

#[test]
fn many_small_files_do_not_accumulate_memory() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    for i in 0..300 {
        std::fs::write(dir.path().join(format!("f{i}.txt")), data::text(20_000)).unwrap();
    }
    let (found, stats) = measure(|| search_folder(dir.path(), &needle(), &opts(), &AtomicBool::new(false)).unwrap());
    assert_eq!(found.len(), 300);
    assert!(stats.peak_extra < 2 * MB, "300 files peaked at {} bytes", stats.peak_extra);
}

#[test]
fn read_limited_does_not_double_allocation_on_eof() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.txt");
    let data = vec![b'x'; SIZE];
    std::fs::write(&path, &data).unwrap();
    drop(data);
    let ((bytes, _), stats) = measure(|| app_io::files::read_limited(&path, SIZE as u64).unwrap());
    assert_eq!(bytes.len(), SIZE);
    let ratio = stats.peak_extra as f64 / SIZE as f64;
    assert!(ratio < 1.15, "read_limited peaked at {ratio:.2}× the file");
}
