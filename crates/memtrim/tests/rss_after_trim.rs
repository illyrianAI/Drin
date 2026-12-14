//! The point of the crate, checked for real: resident memory drops after freeing lots of small allocations.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn trim_returns_freed_memory_to_the_os() {
    fn rss_bytes() -> usize {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
        statm.split_whitespace().nth(1).unwrap().parse::<usize>().unwrap() * 4096
    }

    // Millions of small allocations scatter across the heap, so glibc cannot give the pages back on its own.
    let mut keep_alive: Vec<Box<[u8; 64]>> = (0..2_000_000).map(|i| Box::new([i as u8; 64])).collect();
    let holding = rss_bytes();
    // Free most of them, leaving a sparse survivor in every region so the arena cannot shrink by itself.
    let mut i = 0;
    keep_alive.retain(|_| {
        i += 1;
        i % 5000 == 0
    });
    keep_alive.shrink_to_fit();
    let before_trim = rss_bytes();
    memtrim::trim();
    let after_trim = rss_bytes();

    assert!(holding > 100 * 1024 * 1024, "setup should hold >100 MB, held {holding}");
    assert!(after_trim < before_trim / 2, "trim should release most freed pages: {before_trim} -> {after_trim}");
    assert_eq!(keep_alive.len(), 400, "live data survives");
    assert_eq!(keep_alive[0][0], 4999u32 as u8);
}
