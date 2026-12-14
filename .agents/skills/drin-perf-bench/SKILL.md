---
name: drin-perf-bench
description: >-
  Measures and enforces Drin's RAM, peak heap, RSS, binary size, idle CPU,
  repaint loops, frame latency, and widget/tab memory retention using opsbench,
  rssbench, perfkit, idle_tests/frame_tests, and dev-tools hooks. Use when
  optimizing hot paths, changing buffer/search/formatting/rendering/UI code,
  or updating docs/PERF.md.
---

# Drin Performance & Low-Compute Engineering

## Resource envelope (reference: `docs/PERF.md`)
* **Idle footprint:** ~20.8 MiB RSS, ~3.8 MiB anon PSS, **1 idle thread**, ~0.1% idle CPU, ~46 ms Welcome window map.
* **Binary & rendering:** ~12.7 MB release binary (`opt-level = "s"` + LTO + strip; `opt-level = 3` for `softrender`, `editor-core`, `formats`, `workspace`), ~5 ms CPU frame time, **0 GPU / 0 VRAM**.
* **Operation ratios:** Open ~1.1× file · Save ~0 extra · Find / Undo / Redo ~0 · Replace-all ~1.14× · JSON format/minify ~1.8× / 1.0× · CSV format ~1.14× (chunk-streamed from `Buffer`).
* **Thresholds & polling:** Rope editor at `LARGE_FILE_BYTES` (48 KiB, per-visible-line highlighting); file polling 2 s focused / 10 s unfocused; status-bar `/proc` polling 5 s (`show_resource_usage` toggle).

## Idle-CPU, frame-reuse & memory-leak test suite
Run these whenever changing editor views, scheduling, repaints, tabs, or memory paths:
```bash
# Zero caret-blink, parked pointer, unfocused status bar, huge doc settling:
cargo test --locked -p app-ui idle_tests -- --test-threads=1

# Cached layout reuse on idle/caret/scroll/pointer, O(1) rope typing, bounded Find, closed-tab cleanup:
cargo test --locked -p app-ui frame_tests -- --test-threads=1

# Background tabs drop laid-out text, closing/promoting tabs drops widget state, no egui undo pile-up:
cargo test --locked -p app-ui tab_memory_tests -- --test-threads=1

# Typing latency at 1 KiB & 1 MiB:
cargo test --locked --release -p app-ui --lib input_frame_measurement -- --ignored --nocapture --test-threads=1
```
Workspace memory-budget integration suites (`perfkit::measure` + `perfkit::serial()`):
* `editor-core`: `memory_history`, `memory_io`, `memory_search`
* `formats`: `memory_format`, `memory_ndjson`
* `memtrim`: `rss_after_trim`
* `extensions`: `budgets`

## Parallelism & memory rules
* Use workload-adaptive multi-CPU via `std::thread::scope`, scaling `(work / unit).clamp(1, available_parallelism())` — zero persistent idle threads, zero `unsafe`, zero new crates.
* Single-file parallel thresholds: `replace_all` >= 4 MiB, `count` >= 8 MiB.
* Serialize large per-file buffers (> 256 KiB) to stay within peak RAM budgets.
* Memory-budget tests must use `perfkit::measure` in dedicated binaries and acquire `perfkit::serial()` first.

## Benchmark commands
```bash
cargo run --locked --release -p opsbench -- --sizes 1,10,50   # add --only <filter> for targeted runs
cargo run --locked --release -p rssbench -- 40 --trim
cargo test --locked --release --workspace -- --ignored --test-threads=1
```

## Developer profiling hooks (`--features dev-tools`)
Build with `cargo build --locked --release -p drin --features dev-tools` (ordinary release builds ignore these env vars). Always set `XDG_CONFIG_HOME=$(mktemp -d)` or `DRIN_DEV_CONFIG_HOME=/abs/tmp/dir` so experiments never touch real settings/session.
* `DRIN_SCREENSHOT=out.png drin file...` — render one frame to PNG and exit (or after `DRIN_SCRIPT` finishes).
* `DRIN_SCRIPT=wait,theme,wrap,preview,zoomin,zoomout,format,minify,undo,redo,save,close,extensions drin file` — scripted run printing RSS before each step (do not measure idle CPU while scripting).
* `DRIN_FRAME_STATS=1` — print avg/worst frame time every 2 s (`[throttled]` when repaint governor engages).
* `DRIN_REPAINT_CAUSES=1` — print what triggered each repaint (diagnose idle CPU).
* `DRIN_NO_TRIM=1` — disable post-operation `malloc_trim` for A/B comparison.
* `DRIN_DEV_READY=1` — print readiness marker after first window frame.

Update `docs/PERF.md` with before/after measurements for any performance-sensitive change.
