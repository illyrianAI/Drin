# Drin performance

How much RAM and CPU every user-visible operation needs, what was changed to lower it, and how it is kept that way.

## Summary of the review

| Area | Problem found | Fix |
|---|---|---|
| Open | bytes + decoded copy + CRLF copy + rope = 3.1× the file | borrow when decoding, build the rope straight from the text: **1.1×** |
| Save | three whole-file copies (3.5×) | stream rope chunks through line-ending/encoding into the temp file: **≈0** extra |
| Dirty flag, undo | compared whole texts; bulk edits copied the changed text twice | save-point in the undo history (O(1)); bulk edits are O(1) rope snapshots; history has a memory budget |
| Find next / previous / count | every match collected, regex recompiled per call, whole-text `String` per call on large files | compiled `Searcher` over the rope (`regex-cursor`): **≈0** extra, stops at the first hit |
| Replace-all, replace-one | 4.4× (+ two history copies) | in-place splices on a clone sharing unchanged chunks: **1.2×**, undo/redo **≈0** |
| Format / minify JSON | value tree: 22–23× the file | one-pass streaming scanner into the new rope: **2.2–3.4×**; also now byte-exact for numbers, escapes, key order |
| Format CSV | all records collected: 6.5× | record-by-record stream: **2.4–2.7×** |
| TOML / YAML / Markdown / HTML | 30–60× (parse trees) | cannot stream; now **refuse above a size limit** with a clear message (see below) |
| Previews | re-parsed every keystroke up to 256 KB; Markdown re-parsed every frame; CSV unbounded | per-format size limits with a visible notice, 250 ms debounce above 64 KB, CSV capped at 50 000 rows |
| Typing in the text widget | egui re-lays-out the whole text per keystroke (~0.3 ms and ~0.2 KB per KB of text) | files over **48 KiB** use the rope editor; per-frame O(n) work removed; layout cached while idle |
| Folder search / replace | whole `Document` per file (4.1×), O(n) line lookup per hit (quadratic) | decode + compiled searcher on `&str` (**1.0×**), incremental line locator, binary files rejected from their first 8 KB |
| Idle | 1 s full-UI poll even in the background; per-frame allocations (shortcut table, file tree, search results) | 2 s focused / 10 s background, cached tables, virtualised results |
| RSS after big operations | glibc keeps freed memory: 225 MB held after everything was dropped | `malloc_trim` after heavy work (debounced): **4 MB** held |

## Before / after (peak extra heap per operation)


Peak extra heap and wall time per operation, from `cargo run --release -p opsbench` on identical synthetic documents.
*×size* is how many times the file's own size the operation needs on top of the file (lower is better).

| operation | size MB | before MB | before ×size | **after MB** | **after ×size** | after ms |
|---|---|---|---|---|---|---|
| open | 1 | 3.1 | 3.13 | **1.1** | **1.13** | 1 |
| save (stream to sink) | 1 | 3.9 | 3.92 | **0.0** | **0.00** | 0 |
| find-next | 1 | 2.9 | 2.88 | **0.0** | **0.00** | 0 |
| count (cap 10k) | 1 | 2.9 | 2.88 | **0.0** | **0.00** | 0 |
| replace-all (every line) | 1 | 5.0 | 5.04 | **1.2** | **1.22** | 15 |
| undo replace-all | 1 | 2.0 | 2.00 | **0.0** | **0.00** | 0 |
| folder search (1 file) | 1 | 4.1 | 4.14 | **1.0** | **1.01** | 1 |
| format json | 1 | 23.5 | 23.54 | **3.8** | **3.79** | 7 |
| minify json | 1 | 22.0 | 22.04 | **2.9** | **2.94** | 6 |
| format csv | 1 | 7.2 | 7.23 | **3.1** | **3.11** | 7 |
| preview csv | 1 | 6.1 | 6.09 | **6.0** | **6.01** | 15 |
| format markdown | 1 | 37.9 | 37.93 | **37.9** | **37.93** | 127 |
| format html | 1 | 29.6 | 29.64 | **29.6** | **29.64** | 79 |
| format toml | 1 | 38.6 | 38.64 | **38.6** | **38.64** | 31 |
| format yaml | 1 | 42.0 | 41.96 | **38.3** | **38.34** | 73 |
| open | 10 | 31.4 | 3.14 | **11.4** | **1.14** | 6 |
| save (stream to sink) | 10 | 35.4 | 3.54 | **0.0** | **0.00** | 0 |
| find-next | 10 | 23.1 | 2.31 | **0.0** | **0.00** | 2 |
| count (cap 10k) | 10 | 23.1 | 2.31 | **0.0** | **0.00** | 1 |
| replace-all (every line) | 10 | 46.5 | 4.65 | **12.4** | **1.24** | 154 |
| undo replace-all | 10 | 20.0 | 2.00 | **0.0** | **0.00** | 0 |
| folder search (1 file) | 10 | 41.4 | 4.14 | **10.0** | **1.00** | 10 |
| format json | 10 | 227.5 | 22.75 | **33.5** | **3.35** | 60 |
| minify json | 10 | 227.5 | 22.75 | **25.2** | **2.52** | 58 |
| format csv | 10 | 65.0 | 6.50 | **26.8** | **2.68** | 73 |
| preview csv | 10 | 57.1 | 5.71 | **7.2** | **0.72** | 19 |
| open | 50 | 156.8 | 3.14 | **56.8** | **1.14** | 31 |
| save (stream to sink) | 50 | 161.5 | 3.23 | **0.0** | **0.00** | 2 |
| find-next | 50 | 92.3 | 1.85 | **0.0** | **0.00** | 9 |
| count (cap 10k) | 50 | 92.3 | 1.85 | **0.0** | **0.00** | 9 |
| replace-all (every line) | 50 | 217.5 | 4.35 | **60.0** | **1.20** | 880 |
| undo replace-all | 50 | 100.0 | 2.00 | **0.0** | **0.00** | 0 |
| folder search (1 file) | 50 | 206.8 | 4.14 | **50.0** | **1.00** | 62 |
| format json | 50 | 1162.7 | 23.25 | **151.4** | **3.03** | 348 |
| minify json | 50 | 1066.7 | 21.33 | **110.9** | **2.22** | 306 |
| format csv | 50 | 298.8 | 5.98 | **118.3** | **2.37** | 378 |

### New or newly measured

| operation | size MB | peak MB | ×size | ms |
|---|---|---|---|---|
| find-prev | 1 | 0.0 | 0.00 | 0 |
| redo replace-all | 1 | 0.0 | 0.00 | 0 |
| find-prev | 10 | 0.0 | 0.00 | 1 |
| redo replace-all | 10 | 0.0 | 0.00 | 0 |
| find-prev | 50 | 0.0 | 0.00 | 12 |
| preview csv | 50 | 7.2 | 0.14 | 22 |
| redo replace-all | 50 | 0.0 | 0.00 | 0 |


*Markdown, HTML, TOML and YAML formatting need a parse tree and are not faster; their cost is bounded by size limits instead:
HTML 4 MB, Markdown 3 MB, TOML 5 MB, YAML 3 MB (worst case ≈ limit × 30–60 ≈ 120–240 MB). JSON, CSV and plain text have no format limit.*

## Allocator experiment (`rssbench`)

40 MB document, heavy operations in sequence, everything dropped after each step; resident memory (MB) after the last step:

| allocator | RSS after everything dropped | peak RSS during the run |
|---|---|---|
| glibc (system) | 225 MB (222 above start) | 305 MB |
| mimalloc | 306 MB (299 above start) | 306 MB |
| **glibc + `malloc_trim` after heavy work** | **4 MB (1 above start)** | 84 MB |

mimalloc retained *more* memory, so it was rejected (the agreed rule was to adopt it only if it freed ≥10% more). `memtrim`
calls glibc's `malloc_trim` instead (a single isolated FFI call, a no-op on other platforms); the app requests it after
heavy operations and runs it once things have been quiet for a second.

## Text-widget cost per keystroke (historical calibration)

Measured in a release build, one typed character:

| document | peak | time |
|---|---|---|
| 32 KB | 6.6 MB | 11 ms |
| 64 KB | 13 MB | 19 ms |
| 128 KB | 26 MB | 40 ms |
| 256 KB | 52 MB | 97 ms |
| 400 KB | 81 MB | 133 ms |

egui lays out the whole text for any change, so the cost is linear. The current editor switches above 48 KiB (the measurements below were made with the older 128 KB threshold). It uses the rope editor
(`large_view.rs`), whose per-keystroke cost does not depend on the file size (30 keystrokes in an 8 MB file peak under 1 MB).

## How it is kept this way

* **Memory-budget tests** (`tests/memory_*.rs`, always run): load/save, history, search/replace, format/minify, folder
  search, and headless UI frames, using the tracking allocator in `perfkit`.
* **Differential tests**: rope search vs `&str` search vs the `regex` crate (including matches straddling rope chunk
  boundaries); streaming JSON vs serde_json; streaming `write_to` vs a naive encoder; the O(1) dirty flag vs comparing
  texts over random edit/undo/redo/save sequences.
* **Timing guards** (`tests/perf_guards.rs`, opt-in with wide margins): `cargo test --release -- --ignored`.
* **Benchmarks**: `cargo run --release -p opsbench -- --sizes 1,10,50` (per-operation peak/time),
  `cargo run --release -p rssbench [-- 40 --trim]` (resident memory after operations). Raw runs are in `docs/perf-data/`.

## What did not change

The older roughly 120 MB GPU-backed empty-window floor no longer describes the current CPU-only shell.
Current native samples and their configuration are recorded below. egui's own text widget
still copies the whole text two to three times per focused frame (hence the 128 KB switch to the rope editor).

## End-to-end check of the memory trim (running app)

Build the developer binary with `cargo build --release -p drin --features dev-tools` before using the environment
hooks below. Ordinary release builds do not contain these hooks.
`DRIN_SCRIPT=format,minify,save,close drin big.json` drives the development-enabled release app through those commands and prints
its resident memory before each step (`DRIN_NO_TRIM=1` disables the trim for comparison). A 33 MB JSON file:

| | before format | before minify | before close | **after closing the document** |
|---|---|---|---|---|
| trim off (3 runs) | 162 MB | 219 MB | 310 MB | **310 MB** |
| trim on (7 completed runs) | 162 MB | 219 MB | 310 MB | **121 MB** |

(One in about eight runs stalls in this sandbox because the compositor sends a hidden window no frame callbacks; it
happens with the trim on or off and the process is idle, not hung.)

## Decisions on the remaining plan items

* **128 KB switch** (not in the original plan): kept. Files of 128–512 KB use the plain rope editor (no syntax colours or
  word wrap) because egui costs ~40 ms and ~26 MB per keystroke at 128 KB. The threshold is `LARGE_FILE_BYTES` in
  `app-ui/src/tab/mod.rs`.
* **`arbitrary_precision` kept**: removing it changes the JSON preview's memory by 1.6% (9.21 → 9.06 MB for a 500 KB
  file) and would lose digits in the tree, so there is nothing to gain.
* **Markdown preview as `Arc<str>`**: not needed; the renderer borrows the preview and nothing clones it. Markdown
  previews are capped at 256 KB.
* **Streaming JSON input from rope chunks for large tabs**: not done on purpose. It would save one copy (about 1 of
  ~3.7× the file) for formatting a large JSON file and needs a chunk-aware validator and scanner; the cost outweighs it.
* Markdown/HTML/TOML/YAML formatting stays bounded by size limits rather than made cheaper.

## Update: CPU renderer, own highlighting, large edits

* **No GPU.** Windows are drawn on the CPU (`app-shell` + `softrender`), so no GL/Vulkan/LLVM driver libraries are loaded.
  Empty window **28 MB** RSS (was 120 MB, of which ~82 MB was the GPU driver's shader compiler); two windows 36 MB; a markdown
  file 29 MB after replacing syntect with `formats::syntax` (was 48 MB). Frames average ~5 ms at 1100×750 (9.5 ms in the large-file editor).
  The release binary is 13.6 MB; the dependency tree is 283 crates.
* **Large edits no longer copy text (reported: 268 MB file → 1.27 GB).** Select-all + Delete, cut and big pastes used to store the
  removed text as a copy in undo history, and copying the selection duplicated it again in the clipboard. Now such edits are
  O(1) rope snapshots (`Document::edit`), clipboard copies are capped at 32 MB (a cut that cannot be copied is refused), and
  heavy edits/closing a tab ask for a `malloc_trim`. Opening that 268 MB file takes 340 MB; closing it returns to 29 MB.
* **Undo can legitimately pin memory.** After deleting all text the old text stays alive for Ctrl+Z. The status bar shows
  `undo holds N MB` above 32 MB and **Edit ▸ Clear Undo History** releases it (undo is then lost).

## Update: why toggling theme/wrap/zoom used more RAM, and the fix

Measured by driving the real app (`DRIN_SCRIPT=theme,theme,...`) on a 100 KB JSON file:

| change | before | after |
|---|---|---|
| theme toggles | 45 → 68 MB | **22 MB flat** |
| wrap toggles | 36 → 46 MB | 22 MB flat |
| zoom in/out | 36 → 47 MB | 22–23 MB |
| format/minify cycles | 35 → 46 MB | 22 MB flat |

Causes and fixes:
1. **The CPU renderer's per-primitive pixel cache** held ~15 MB and made frames 2.5× slower (5.5 ms vs 2 ms). It is now off.
2. **egui's text widget lays out the whole document** (~100 bytes of glyph mesh per character, in caches that are rebuilt on every
   restyle/edit; glibc then keeps the freed pages). Fix: files over **48 KB** (was 128 KB) use the virtualised rope editor, which now
   draws **syntax colours for the visible lines**. At the time this was measured, wrap was disabled for these files.
   Restyling and edits ask for a debounced `malloc_trim`.
3. The status bar now shows live **RAM and CPU** at its far left (`app-ui/src/usage.rs`, `/proc` on Linux; nothing on other platforms yet).

## Update: idle CPU and the repaint governor

A user reported ~102% CPU while idle on a very large file. It did not reproduce: unattended, the real app idles at 0.2–1.6% for
empty, small, 100 KB, 4 MB and 268 MB files, and headless tests (`app-ui/src/idle_tests.rs`) show the window settles with the
pointer parked over the editor, gutter, status bar, menu bar and scrollbar, with a focused caret, and when scrolled 1.3 million
lines deep. (A first "reproduction" was an artifact: the `DRIN_SCRIPT` hook repaints every frame.)

As a safety net, `app-shell` now has a **repaint governor** (`schedule::Governor`): after 30 consecutive frames with no input,
immediate-repaint requests are spaced to 10 fps until the next real input. A forced runaway loop dropped from 101% to ~11–25%.
If idle CPU is still high, run `DRIN_FRAME_STATS=1 DRIN_REPAINT_CAUSES=1 drin <file> 2> log.txt` and look at the causes.


## Deep review, 2026-11 (before: `docs/perf-data/baseline-2026-11-24.txt`)

| Area | Problem found | Fix | Result |
|---|---|---|---|
| Long lines | every visible row, click, End and Enter copied the whole line (twice) | `Buffer::line_len` / `line_prefix` (O(log n)) | 8 MB single line, same frames/clicks/keys: 12 MB peak and 3.4 s → < 2 MB and 0.15 s |
| 20 MB single-line file, idle | 3% CPU, 104 MB RSS, 34 ms frames | as above, plus no caret blink | 0.1% CPU, 46 MB RSS, 3.9 ms frames |
| Wakeups (sample.json, 20 s) | 59 | caret blink removed; status readout every 2 s and only while focused | 24 |
| Hidden preview pane | a full preview tree was built on every keystroke for the error marker | `Format::validate` only | JSON validate ≈ 2× text vs preview ≈ 20× |
| Caret keys | arrows/Home/End re-laid-out and re-highlighted the whole text | only text-changing keys invalidate the layout | 40 arrow frames: 8.6 MB → 0.17 MB |
| Tabs | background tabs kept their laid-out text; egui kept 100 undo copies per editor and state of closed tabs | dropped on leaving/closing/promotion | tested |
| Markdown preview | whole document parsed and laid out every frame | viewport cache | 20 idle frames of 150 KB: 820 ms → 150 ms (≈ 8 MB more transient memory) |
| Tree preview | two open levels = up to 250 000 labels per frame | one open level | tested |
| Find in files | line excerpt and column recounted per hit (quadratic on a minified file) | windowed excerpt, incremental columns | 400 000 hits on one line, linear |
| Redraws | no cap on input-driven frames | ≥ 16 ms apart (OS expose still paints at once) | `schedule::pace` |
| HTML format (1 MB) | 29.6 MB, 76 ms (scraper DOM) | in-house arena tree | 11.4 MB, 16 ms |
| YAML validate (1 MB) | 38.3 MB (value tree) | event check, no values | 3.2 MB |

### Zoom (Ctrl +) memory
egui keeps the glyphs of every font size it has drawn, and the renderer keeps a copy of that atlas. Zooming through the sizes
grew RSS from 31 to 40 MB (small file) and never gave it back. After each zoom the atlas is now rebuilt (`theme::reset_font_atlas`):
RSS stays at 21–22 MB through a full zoom in/out cycle; egui's kept heap after zooming through every size went from 4.1 MB to 0.24 MB.
Guards: `zoom_tests`, and `leak_tests` (theme, wrap, line numbers, preview, sidebar, focus, tabs, find bar, resize, format/undo, zoom).
Also: the undo-budget check no longer walks the whole history on every edit (`history::enforce_budget`).

Decided not to do: skipping identical frames (idle is ~0.1% CPU and frames are only requested every 2 s; a primitive hash costs about as
much as it saves), `egui-winit` without its `wayland` feature (clipboard/app_id cannot be verified headlessly), lazy loading of restored
tabs (a placeholder tab that a save could write out empty is a data-loss risk that outweighs a startup saving).

## November 25, 2026 hardening checkpoint

Linux x86-64, Rust 1.100.0, release profile, synthetic inputs: `opsbench --sizes 1,10,50`. These are measurements
of the current build in an isolated execution environment, not a controlled same-machine before/after comparison.

| Operation (50 MiB document) | Peak extra heap (MiB) | Time (ms) |
|---|---:|---:|
| Open | 56.3 | 58 |
| Save to sink | 0.0 (rounded) | 2 |
| Find next | 0.0 (rounded) | 6 |
| Find previous | 0.0 (rounded) | 9 |
| Count | 0.0 (rounded) | 7 |
| Replace every line | 59.5 | 1417 |
| Undo / redo | 0.0 (rounded) | 0 (rounded) |
| JSON format | 151.2 | 286 |
| CSV format | 118.3 | 770 |
| CSV preview | 7.2 | 13 |

`rssbench 40 --trim` reported 2 MiB initial RSS and 3 MiB after all synthetic inputs and documents were dropped.
The normal stripped binary was approximately 14 MiB. The Linux normal-dependency tree contains 180 unique packages
(including workspace crates); the built-in-only `--no-default-features` tree contains 172. PNG remains transitive
through the native clipboard integration even when developer screenshots are excluded. Native GUI idle CPU, startup,
very large files and the other supported OSes still require direct measurement.

Follow-up: the incremental file-open integration test opened and edited a 144 MiB plain-text file, then undid the
edit. Peak extra heap during open was 162 MiB (~1.13x input), with no complete source-file allocation. The previous
128 MiB admission cap is replaced by a decoded-text budget, allowing approximately 409 MiB for a single document in
an otherwise empty session (subject to file encoding and available admission budget).
Controlled 8 MiB file-open comparison in the same test process: former full-read path peak extra heap
17,846,013 bytes versus streamed path 9,511,933 bytes (~47% lower). This measures opening, not live desktop idle RSS.

Later checkpoint: the 144 MiB open/edit/undo integration test again passed in release mode at 162 MiB peak
additional heap. Before laying out a large paste, the small editor now promotes to the rope editor; a 256 KiB
paste over selected text peaked at 819,775 additional heap bytes in a headless frame test and was undoable.
The read-only viewer inspected the end of a 5 GiB sparse file using a single 8 KiB page, and can follow the
last 8 KiB of changing logs without loading the document. Open, reload, save, journal, formatting, and larger
structured preview work use bounded background jobs. These are allocator and functional measurements, not
new desktop-wide RSS or idle CPU measurements. Aggregate multi-window and real platform measurements remain open.

## Extensions (2026-11-25)

Linux x86-64, Rust 1.97.0. `crates/extensions/tests/budgets.rs` (memory checks run on every `cargo test`; the timing
guard runs with `cargo test --release -- --ignored`) and `extkit run` on the two example packages.

| Measure | Budget | Measured |
|---|---|---|
| Installed but unused extension (heap held by the runtime) | ≤ 50 KiB | **3 KiB** (98 KiB for 32) |
| Start-up with 32 installed extensions (nothing is loaded) | ≤ 5 ms | **0.7 ms** |
| First use of a 40 KiB module (read, hash check, compile, instantiate, activate) | ≤ 50 ms | **1.3 ms** |
| Call overhead (empty command, warm instance) | ≤ 1 ms | **1.6 µs** |
| Heap of one loaded instance of that module / left after an idle unload | returns to baseline | 538 KiB / **0 KiB** |
| Example packages (`base64` 90 KB, `tasks` 103 KB): one real call | — | 0.16–0.56 ms, 1.1 MiB linear memory |

How it stays this way:

* Nothing is compiled or instantiated at start-up; only `state.json` (cached manifests) is read. Each extension
  loads on first use and unloads after five idle minutes (the window repaints once a minute only while an instance
  is loaded, and not at all otherwise).
* Each instance owns its own wasmi `Engine`: wasmi's compiled code is append-only per engine, so this is what lets an
  unload give memory back. `memtrim` runs after unloads.
* Requests write the document straight into guest memory (header, meta and payload written separately): no
  concatenated copy of large documents and no JSON escaping of bulk text.
* Sandboxed formats never run on the UI thread (validation used to; it now runs on a debounced worker), and command
  results are applied only to the document revision they were computed for.

Interactive providers (extension phase 3): `extkit run` on `examples/extensions/wordtools`, release build.

| Call | Input | Fuel | Time |
|---|---|---:|---:|
| status (word count) | 230 KB document | 10.7 M | 5.0 ms |
| outline (Markdown headings) | 230 KB document | 1.8 M | 1.3 ms |
| spell (180 distinct, all misspelled, with suggestions) | 1 KB | 32 M | 7.3 ms |
| completion / status host overhead (`budgets.rs`, trivial module) | 6 B / 250 KB | — | 4 µs / 29 µs |

All run on workers after typing pauses (500 ms) or on request, never per keystroke or on the UI thread, so typing
latency is unchanged; the per-extension rolling budget (300 M fuel per 10 s) bounds the CPU any provider can take.
An early version of the example ran a 230 KB status call out of its 20 M fuel budget (and would have been disabled in
the app); the example was made efficient and the status and spell budgets were set to 50 M and 100 M.

## Moving a built-in parser into the sandbox (extension phase 4 pilot)

`examples/extensions/ini-pilot` wraps `formats::ini` (release builds, `extkit run` against native timings in a
scratch program). Format 64 KB: 0.63 ms native, 10.1 ms sandboxed (22 M fuel, 1.5 MiB linear memory). Preview 64 KB:
0.45 vs 10.5 ms. At 240 KB, format is 2.7 vs 24 ms and the sandboxed preview exceeds its 100 M fuel budget. That is
16–23× at 64 KB and ≈ 9× at 240 KB against a gate of ≤ 5×, so INI stays native; TOML, YAML and HTML (heavier parsers)
are not moved. Above 512 KB (INI's format limit) both versions refuse.

Crash attribution (extension phase 5): every tracked call records its extension id in `inflight.json` and removes it
afterwards (an owner-only write and a delete). The empty-command call overhead therefore went from 1.6 µs to about
0.59 ms (budget 1 ms); start-up with 32 extensions installed 2.2 ms, first use 2.4 ms. Provider calls are not tracked.

## Footprint, streaming & localisation overhaul (2026-11-26)

Linux x86-64 release build (`target/release/drin`): **12,125,056 bytes**, **150** unique runtime crates (`315` total
entries in `Cargo.lock`, down from 330/371).

Key changes measured afterwards:
* **Dependency & UI asset trimming**: removed `tempfile` from `app-io` runtime deps, switched `app-shell` to text-only
  clipboard (`arboard` without image codecs or `egui-winit/clipboard`, removing `smithay-clipboard` and `image` from the
  app build), disabled `egui`/`softrender` `default_fonts` (`epaint_default_fonts`) so only bundled `Inter` and
  `JetBrains Mono` load via `FontDefinitions::empty()`, and replaced `egui_extras` / `egui_commonmark` with virtualised
  in-house CSV tables (`show_rows`) and a built-in `pulldown-cmark` Markdown previewer.
* **Chunk-streamed JSON/CSV formatting**: `Format::format_buffer_to` and `Format::minify_buffer_to` stream `Buffer`
  rope chunks directly into the scanner/formatter without cloning large files into a contiguous `String`.
* **Adaptive single-file multi-CPU search**: `Searcher::count` (`>= 8 MiB`) and `Searcher::replace_all_in_scoped_budget`
  (`>= 4 MiB`) fan out across scoped line-aligned worker threads, using sparse rope splicing for `<= 128` global hits.
* **Idle & i18n overhead**: status-bar `/proc` sampling slowed to **5 s** (`usage::REFRESH`) with an opt-out setting
  (`show_resource_usage`); built-in UI locales (`en`, `sq`, `de`, `fr`, `es`) use static sorted slices with an atomic
  zero-alloc English fast path plus declarative `.dpx` `contributes.locales` packs.

`cargo run --release -p opsbench -- --sizes 1,10,50` (highlights at 50 MB):

| operation (50 MB) | peak extra MB | peak / size | ms |
|---|---:|---:|---:|
| open | 56.8 | 1.14 | 71 |
| save (stream to sink) | 0.0 | 0.00 | 2 |
| count (cap 10k) | 0.0 | 0.00 | 7 |
| replace-all (every line) | 56.8 | 1.14 | 479 |
| format json | 89.9 | 1.80 | 721 |
| minify json | 49.4 | 0.99 | 588 |
| format csv | 56.8 | 1.14 | 445 |
| preview csv | 7.2 | 0.14 | 36 |

`cargo run --release -p rssbench -- 40 --trim` (40 MB document, glibc `malloc_trim`): process start **3 MB**, peak
during ops **86 MB**, after dropping test inputs **5 MB** (**2 MB** above process start).

## Engineering review evidence status (2026-11-27)

The current engineering review uses commit `ccaa6e5` as its source baseline. Earlier tables above are historical,
not controlled before/after measurements for this review. The benchmark harness now distinguishes in-memory
decoding, streamed file opening, sink saves and atomic filesystem saves; old rows cannot establish durable-save latency.
Benchmark success must be checked before interpreting a timing. Exploratory runs overlapping compilation are
not suitable for claiming speedups. See `review/engineering-review.md` for the coverage ledger and unresolved checks.
No performance improvement is claimed by this checkpoint.

Single exploratory native Linux safe-mode samples (ordinary release, isolated XDG directories, 3 s settle then
5 s `/proc` sampling; no script hook; other verification work was active):

| Input | Input bytes | RSS MiB | CPU, one core | CPU, all 8 logical CPUs |
|---|---:|---:|---:|---:|
| Empty | 0 | 20.92 | 0.0% | 0.0% |
| Multiline text | 43,400,000 | 68.81 | 0.2% | 0.025% |
| Single line | 20,971,520 | 44.29 | 0.2% | 0.025% |

These are one sample per workload, not medians, startup timings, extension-enabled measurements or evidence of
a speedup. Processes were terminated after sampling; normal close/save behavior was not exercised. Raw results
and successful corrected `opsbench` / `rssbench` output are retained under `docs/review/`.

## Measured JSON Lines memory/CPU tradeoff (goal follow-up)

Release, same binary, five pairs per input, alternating order, on the recorded i5-9300H host. The legacy route
explicitly executes the former trait default (`format_to(&buffer.to_string(), sink)`). The new route streams borrowed
chunks by line. Inputs, rope construction and corpus allocation are outside the measured closure; output is counted
without retaining a formatted document. No competing review/fuzz/coverage workload was executing during this run.

| Input bytes | Legacy median ms (range) | Streaming median ms (range) | Legacy peak extra bytes | Streaming peak extra bytes | Time change |
|---|---:|---:|---:|---:|---:|
| 1,048,580 | 9.66 (7.80–9.94) | 11.74 (10.24–12.03) | 3,022,912 | 37,088 | +21.6% |
| 10,485,763 | 96.67 (95.22–102.09) | 119.23 (118.29–126.85) | 24,182,848 | 37,120 | +23.3% |
| 52,428,815 | 485.26 (465.55–513.63) | 602.16 (584.84–624.11) | 96,731,264 | 37,280 | +24.1% |

This counting-sink benchmark isolates formatter/input-copy overhead; applying output in the editor also allocates a replacement rope. It does not measure total in-editor edit peak or process RSS.

This is a footprint improvement, **not a speedup**: at 50 MiB, peak extra heap falls 99.96%, while wall time rises
about 24%. Retained extra heap is zero for both routes. The streaming route is retained under the project's
no-whole-text-copy constraint. A borrowed contiguous-record fast path and sequential rope traversal avoid the
much larger slowdown found in an initial implementation. The 8 MiB single-record memory guard passes as well.

Reproduce with `cargo test --locked --release -p formats --test memory_ndjson paired_resource_measurements -- --ignored --test-threads=1 --nocapture` on a quiet host. Raw paired data and summary live in `docs/review/ndjson-paired.{log,json}`. Exact generated input sizes and SHA-256 hashes are recorded in `docs/review/ndjson-inputs.json`.


## Engineering review operation checks — 2026-11-27

The corrected `cargo run --locked --release -p opsbench -- --sizes 1,10,50` completed successfully.
These are single-run characterization/check results, not matched before/after comparisons or a speedup claim.
The harness labels binary MiB as MB and rounds elapsed time to integer milliseconds. Its RSS column is a process
reading after the operation, including retained test corpora; it is not per-operation peak RSS.

| Operation, 50 MiB requested input | Peak extra heap (MiB, rounded) | Time (ms, rounded) |
|---|---:|---:|
| Streamed filesystem open | 56.8 | 89 |
| Atomic filesystem save | 0.3 | 23 |
| Replace all, every line | 56.8 | 253 |
| Undo replacement | 0.0 | 0 |
| JSON format | 89.9 | 552 |
| JSON minify | 49.4 | 501 |
| CSV format | 56.8 | 373 |

A zero in this table means below the displayed precision. Atomic saves include file flush/sync/rename through
`app_io::files`; directory crash durability remains a separate unresolved contract. Output bytes and operation
success are checked outside timing. Filesystem caches were not cleared. Reproduce using the command above;
full input sizes/rows and process readings are in `docs/review/matrix-opsbench.log`.

`cargo run --locked --release -p rssbench -- 40 --trim` also passed: process start 3 MiB, 5 MiB after test inputs
and operation results were dropped, **2 MiB retained above start**. Intermediate 83–85 MiB readings include live test
inputs. This is a single current-process check with glibc trimming, not a desktop-window or peak-RSS comparison.
Raw output is in `docs/review/matrix-rssbench.log`.

## Correct framebuffer reuse — 2026-11-27

The native shell previously blended translucent primitives into pixels retained from older frames. It now clears
its existing framebuffer before every changed frame; identical-frame skips still return before clearing. This is a
correctness fix, with a measured bandwidth cost, not a rendering speedup. No buffer or allocation was added.

Five alternating clear/no-clear microbenchmark repetitions, 200 operations each, Rust 1.100 `-C opt-level=3` on the
recorded i5-9300H, without concurrent review builds/scans:

| Surface | Existing buffer bytes | Clear median ms | Clear range ms |
|---|---:|---:|---:|
| 1100 × 750 | 3,300,000 | 0.0722 | 0.0650–0.1241 |
| 1920 × 1080 | 8,294,400 | 0.3032 | 0.2610–0.3613 |
| 3840 × 2160 | 33,177,600 | 1.4483 | 1.1640–1.5355 |

The no-clear reference costs approximately 0.000001–0.000003 ms in this harness (only a black-box slice barrier),
but produces incorrect reused-frame output. A percentage against that reference would be misleading. These are
added clear costs, not full egui frames, foreground responsiveness or startup measurements. Reproduction source,
raw data and the two-scene regression are in [the framebuffer follow-up](review/render-surface-followup.md).

## Final ordinary-release background-window characterization

Five fresh processes per case, X11/Xwayland, isolated XDG roots, 3 s settle then 5 s sampling, no script hooks.
All 40 runs mapped the expected windows and closed with exit 0; input hashes were unchanged. All windows were
unfocused (the background-large case was additionally minimized). RSS is the median of each run’s maximum sampled
RSS; peak includes process VmHWM. CPU uses 100 Hz ticks and eight logical CPUs. These are current readings, not
a comparison with the original review baseline. Exact bytes, ranges, geometry, build hashes and load are in
`review/native-probes.json` and `review/native-summary.json`.

| Case | RSS median bytes (range) | Peak RSS bytes | One-core CPU median (range) | Total-machine CPU median |
|---|---:|---:|---:|---:|
| empty | 20,303,872 (20,250,624–20,328,448) | 21,651,456 | 0.000% (0.000–0.000%) | 0.000% |
| small | 20,762,624 (20,623,360–20,869,120) | 21,016,576 | 0.199% (0.199–0.199%) | 0.025% |
| large | 69,496,832 (69,484,544–69,783,552) | 69,783,552 | 0.199% (0.199–0.397%) | 0.025% |
| long-line | 44,859,392 (44,802,048–45,023,232) | 45,023,232 | 0.199% (0.199–0.398%) | 0.025% |
| background-large | 69,558,272 (69,423,104–69,722,112) | 69,722,112 | 0.199% (0.199–0.199%) | 0.025% |
| lazy-session | 19,918,848 (19,701,760–19,931,136) | 20,185,088 | 0.199% (0.000–0.199%) | 0.025% |
| multi-window | 101,466,112 (101,236,736–101,502,976) | 102,051,840 | 0.596% (0.397–0.795%) | 0.075% |
| extension-enabled | 69,857,280 (69,709,824–69,939,200) | 69,939,200 | 0.199% (0.199–0.397%) | 0.025% |

Inputs: small 6,000 bytes, large 42,500,000 bytes, long-line 20,971,520 bytes. Lazy restoration has the small tab active
and two deferred paths; multi-window restores one document per each of three windows. Extension-enabled means
Base64 installed/enabled but not invoked, not a loaded-guest soak. Window-map time is not first paint or document
readiness. Close timing includes 0.3 s harness sleep and is not a shutdown-latency measurement. The unfocused status
bar can display an old sample because periodic refresh is focus-gated; `/proc` is authoritative here.

The first sequential pre/post framebuffer-fix sets showed +0.2–0.7 MB RSS. A follow-up used five alternating pairs
for empty/large windows with both executables on the same SSD. The initial follow-up used a tmpfs baseline binary
and is excluded from comparisons. The corrected pairs gave:

| Case | Before clear-fix RSS median bytes | After RSS median bytes | Before/after anonymous PSS bytes | Before/after one-core CPU median |
|---|---:|---:|---:|---:|
| empty | 21,696,512 | 20,426,752 | 3,158,016 / 3,162,112 | 0.000% / 0.000% |
| large | 70,676,480 | 69,586,944 | 52,166,656 / 52,170,752 | 0.199% / 0.199% |

Anonymous PSS ranges overlap; shared-memory PSS is exactly 1,650,688 bytes in every corrected pair. The changed RSS
lies in file-backed residency/accounting, with the opposite sign from the sequential sets. No idle RAM reduction,
CPU improvement, or additional anonymous-memory retention is established. Do not interpret mapped-file residency
as an allocator saving. CPU differences below a tick (~0.2 one-core percentage points per sample) are unresolved.
Raw paired ranges and memory breakdowns: `review/native-clear-paired{,-summary}.json`. The only controlled native
before binary is the build immediately before the framebuffer fix; no pre-review baseline executable exists.


## Large-file UI/open follow-up

The automatic size-mode banner/status warning and automatic read-only fallback were removed after the review.
This changes the open/UI policy, not document backing, loading thresholds, rendering algorithms or extension limits.
Existing resource tables above describe their recorded binaries and are not new before/after measurements for this
follow-up. No speed or RAM improvement is claimed. See [editing verification](review/large-file-editing-followup.md).


## 2026-11-27 — Single instance and movable document tabs

Moving an existing **9 MiB** rope between windows used **1,056 bytes** peak extra heap. The regression guard
allows at most 64 KiB, independently of document size. Transfer preserves the document/history rather than
serializing or rereading it. Scroll positions travel with the document; persisted scroll widgets remain bounded
across closed tabs. No runtime dependency or persistent IPC thread was added.

The following executable snapshots opened the same three-line text file on an isolated Xvfb display, settled
for four seconds, then sampled `/proc` for ten seconds:

| executable | binary bytes | settled RSS (MiB) | threads | CPU seconds over 10 s idle |
|---|---:|---:|---:|---:|
| before | 12,179,640 | 19.65 | 2 | 0.00 |
| after | 12,267,648 | 20.61 | 2 | 0.01 |

“Before” is the pre-existing release executable; the workspace already had other pending UI changes. These
are executable snapshot measurements, not an isolated attribution of every byte to this feature. CPU samples
are clock-tick quantized: 0.01 s over ten seconds is approximately 0.1% of one core.

The required 1/10/50 MB operation rerun and 40 MB RSS rerun completed. The latter retained **2 MB** above process
start after dropping all fixtures. Raw evidence: [operations](perf-data/2026-11-27-tab-windows-opsbench.md),
[RSS](perf-data/2026-11-27-tab-windows-rssbench.md), and [UI snapshots and binary hashes](perf-data/2026-11-27-tab-windows-ui.json).
Native interaction evidence is in [the window review](review/tab-windows.md).

### Empty-window closure follow-up

The required 1/10/50 MB operation and 40 MB RSS checks were repeated after centralizing window retirement.
Raw [operations](review/empty-window-close/opsbench.log) and [RSS](review/empty-window-close/rssbench.log) results
accompany the [lifecycle regression evidence](review/empty-window-close.md). The transfer memory guard also
passed; this change adds no document copies, persistent threads or dependencies.

### Tab-only drag previews (2026-11-27)

An isolated 1800×1000 Xvfb desktop compared the previously installed native-DND release
(`ce6fbb3`) with the half-opacity tab-only preview. Both processes used fresh profiles and
the same two small files. Samples were taken after settling. Short CPU samples do not
establish a speedup or an idle regression.

| snapshot | binary bytes | one window RSS MiB | two windows RSS MiB | held RSS MiB | held windows | idle CPU ticks / 3 s |
|---|---:|---:|---:|---:|---:|---:|
| before | 12,427,240 | 19.82 | 24.00 | 24.00 | 2 | 1 |
| after | 12,426,848 | 20.29 | 24.56 | 20.40 | 1 | 2 |

The executable decreased by 392 bytes. At equal window counts, RSS varied by 0.47–0.56 MiB;
the held gesture used 3.60 MiB less because it retains one editor window and displays only
a bounded 256×64 tab cursor/icon. Pixels are captured once per gesture with alpha 128.
No document-text copies, dependencies, GPU contexts or persistent workers were added.

The required 1/10/50 MB operation and 40 MB RSS reruns passed; the latter retained **2 MB**
above process start after dropping fixtures. [Raw footprint](review/native-dnd/footprint.json),
[binary hashes](review/native-dnd/binaries.json), [operations](review/native-dnd/opsbench.log)
and [RSS](review/native-dnd/rssbench.log) accompany the [native DND review](review/native-dnd.md).
The installed executable matches the release artifact. Cargo.lock remains at 316 packages.
The earlier [9 MiB transfer measurement](review/native-dnd/transfer-memory.log) recorded
1,056 bytes of peak extra heap; the same transfer memory guard passed again in this workspace run.

## Settings, shortcuts, and locale packs (2026-11-29)

Linux x86-64 release binary size increased from 12,426,848 to 12,590,152 bytes (+1.31%).
The Simplified Chinese and Japanese fonts ship in separate 1.60–1.68 MB packs. Font bytes are loaded for the
selected locale, and additional tab-width font definitions are requested when a displayed document needs one.

An isolated Xvfb probe alternated the prior installed release and the new build for three runs each, with a fresh
config, English, and resource sampling off. At a three-second settle, median process RSS was 15.57 MiB before and
19.87 MiB after. Median anonymous RSS was 3.34 and 3.36 MiB, respectively. The difference in total RSS came from
file-backed and shared mappings, with file-backed RSS increasing and shared RSS decreasing. Median window-map samples
were 46.53 and 45.76 ms, with roughly 40 ms probe granularity. These samples do not resolve a latency change or measure
frame time.

The 50 MiB `opsbench` run measured 1.14× additional heap for streamed file opening, replace-all, and CSV formatting,
1.80× for JSON formatting, and 0.99× for JSON minify. The 40 MiB `rssbench --trim` run reported 86 MiB peak process RSS
and 2 MiB above process start after dropping the inputs. Operation timings are single-run checks.

### Arabic layout and large-file wrapping

The Linux x86-64 release increased from 12,590,152 to 12,695,320 bytes (+0.84%) after adding
bidirectional layout and large-file wrap. The Arabic font ships in a separate 273,963-byte pack.

On an isolated Xvfb desktop, three alternating English launches per build with fresh profiles and resource sampling
disabled had median settled RSS of 19.79 MiB before and 20.25 MiB after. Median anonymous RSS was 3.36 and 3.37 MiB,
respectively. The window-map samples do not resolve a startup latency difference.

Wrapping keeps the viewport and only the row boundaries it needs. The 8 MiB single-line test bounds the extra heap
for jumping from the first to the last display row to 64 KiB. The visible byte range used for match highlighting keeps
the existing 256 KiB scan cap. The 1/10/50 MiB operation suite and 40 MiB RSS rerun retained the documented allocation
ratios, with 2 MiB of RSS above process start after dropping all fixtures.

## Source-backed JSON previews (2026-11-29)

For JSON documents over 64 KiB within the existing 512 KiB preview limit, the compact tree keeps an immutable
source snapshot and a preorder index of token spans. The preview worker transfers its input to the model.
Small documents, duplicate or escaped object keys, and deeper nesting use the standard tree. The two models
share the renderer. HTML export converts the indexed source only when requested.

Linux x86-64 comparison against `ac00031` on an isolated Xvfb display. Each fixture was a compact array of
objects with an integer, a string, a boolean and a decimal. Each row reports the median of seven fresh launches
per build with resource sampling disabled. PSS is the editor's proportional resident memory with the preview open.

| JSON source | Baseline PSS (MiB) | Indexed PSS (MiB) | Baseline app CPU per open (ms) | Indexed app CPU per open (ms) |
|---|---:|---:|---:|---:|
| 196,891 bytes | 21.35 | 18.28 | 160 | 170 |
| 472,891 bytes | 26.48 | 19.98 | 160 | 160 |

The displayed preview matched pixel for pixel on both fixtures with the first object collapsed and expanded.
Time from opening the preview to its first matching frame overlapped across runs. The executable grew from
12,694,536 to 12,712,152 bytes. The indexed model's peak heap stayed below half that of the normal tree in the
192 KiB regression fixture. The 40 MiB RSS benchmark retained 2 MiB above process start after dropping its inputs.

## Viewport-only structured previews (2026-11-29)

The structured preview walks expanded-branch metadata to determine the scroll extent and creates widgets for
visible rows plus one extra row. Long values scroll horizontally. Fixed-height rows display embedded line breaks
as escapes. The existing per-branch display cap and Expand all budget still apply.

Linux x86-64 release comparison against `6d1a762` on an Intel Core i5-9300H. Both workloads expanded the same
472,891-byte JSON array of 7,900 four-field records. Results are medians of five alternating runs per build.
The 1100×750 Xvfb window received 56 wheel steps down and 56 up over about 4.4 s. App CPU uses process user and
system time. The 600×400 headless run timed 144 scroll frames including widget layout, tessellation and CPU
rasterization. Temporary heap is peak extra allocation over the start of each headless frame.

| Measure | Before | After |
|---|---:|---:|
| Native app CPU during scrolling | 3.76 s | 1.54 s |
| Native RSS after scrolling | 28.07 MiB | 23.28 MiB |
| Native anonymous PSS after scrolling | 11.48 MiB | 6.34 MiB |
| Headless p95 frame time | 10.10 ms | 1.28 ms |
| Headless p95 temporary heap | 1,024,492 bytes | 1,019,029 bytes |
| Release executable | 12,712,152 bytes | 12,720,920 bytes |

Native runs verified individual branch toggles, Expand all, scrolling, Collapse all and reopening the root.
The headless regression also checks access to the last displayed row and caps extra heap for a warm viewport
over a 500-row list at 512 KiB. The release adds no runtime dependencies.

### JSON source navigation and live Find counts

The editor can select a JSON key or value directly from its byte range in the source index. Supported small JSON
previews use the same index as large previews. A stale or invalid revision can still show its last good tree while
source navigation waits for a valid index of the current text.

A large-document Find count keeps its worker slot until it finishes. A changed document or query cancels the
obsolete worker, and the newest request gets the slot after the old snapshot is released. Count scans check
cancellation as they advance through both rope and string chunks, including scans with zero matches.

Seven alternating Linux x86-64 release runs compared the search core at `f7913bc` with the new implementation.
The workload counted `[ab]+[cd]` over a 64 MiB rope with zero matches. A second thread raised the stop flag after
an 8 ms sleep in the cancellation case.

| Measure | Before | After |
|---|---:|---:|
| Complete scan wall time, median | 163.72 ms | 152.61 ms |
| Time from stop signal until return, median | 156.94 ms | 0.09 ms |
| Complete scan peak extra heap | 560 bytes | 560 bytes |

All seven new runs returned a cancelled count. The complete-scan timing ranges overlapped.

The release executable grew from 12,720,920 to 12,866,456 bytes. Repeating the native 7,900-record scroll probe
with five alternating runs gave 1.39 s and 1.59 s median process CPU. The ranges overlapped
(1.33–1.89 s before, 1.43–2.17 s after). Median RSS after scrolling was 22.51 MiB and 23.55 MiB, with
6.36 MiB median anonymous PSS in both builds.

The Linux release selected and copied the exact source bytes of a key and a Unicode value from a 41-byte
document. It also scrolled to and copied a key from the end of a 198,737-byte document. Both files kept their
original checksums. Full-window tests cover selection and clipboard output in both editor paths.

### Long Markdown and compact JSONC and JSON Lines previews

Markdown lays out top-level blocks and top-level list items as they enter the viewport. The scrollbar uses
estimated heights for unseen content. A visible code fence, table or nested block still uses its normal layout.
JSONC uses a byte-aligned snapshot with comments and trailing commas blanked. JSON Lines indexes each record at
its original offset under a synthetic array root. Both use the existing tree renderer and ordinary-value fallback.

Five alternating Linux release runs scrolled the same 102,923-byte Markdown list of 2,100 items in an isolated
Xvfb window. Each run sent 54 wheel steps down. Median app CPU during the scroll fell from 1.91 s to 1.28 s.
Median process RSS afterwards fell from 47.48 MiB to 22.52 MiB. The release grew from 12,866,456 to
12,871,928 bytes. Native JSONC and JSON Lines checks copied the expected tokens and verified file checksums.

Median results from five optimized headless runs. The Markdown fixture was a warm frame of a 2,500-item list.
The JSONC and JSON Lines fixtures contained 2,400 records each.

| Operation | Extra peak heap before | Extra peak heap after | Time before | Time after |
|---|---:|---:|---:|---:|
| Markdown viewport layout | 3,434,996 bytes | 32,468 bytes | 16.96 ms | 0.22 ms |
| JSONC preview build | 2,500,827 bytes | 940,067 bytes | 5.68 ms | 2.18 ms |
| JSON Lines preview build | 2,347,224 bytes | 786,464 bytes | 3.33 ms | 1.21 ms |

A separate TOML prototype serialized the parsed table directly into an indexed preview. On a 176,980-byte
fixture, seven release runs measured 1,846,260 bytes retained by the existing tree and 706,869 bytes by the
prototype. Both peaked at 8,065,304 bytes during TOML parsing. The prototype remains experimental because
the parsing peak is still the same and delivery would require a second representation for TOML values.

### Startup, editor behavior, and desktop checks

The CPU renderer builds Vello's 8-bit pipeline. The shell opens its OS clipboard on the first clipboard read
or write. Linux X11 tests copied text through the native clipboard, pasted externally supplied text, and
verified tab drag, window transfer and single-instance forwarding. A Sway smoke run exercised clipboard
copy and paste, tab drag and external file drop. Settings screenshots matched pixel for pixel in English,
Arabic, Japanese and Simplified Chinese.

Three alternating Linux x86-64 release runs compared the previous local build with the startup and editor changes.

| Measure | Before | After |
|---|---:|---:|
| Release executable | 12,871,928 bytes | 12,673,688 bytes |
| Idle Welcome threads | 2 | 1 |
| Idle Welcome RSS | 19.95 MiB | 20.76 MiB |
| Idle Welcome anonymous PSS | 3.84 MiB | 3.82 MiB |
| Welcome window map, median | 44.64 ms | 46.11 ms |

The map-time ranges overlapped. The 8 MiB editor scroll probe used 0.84 s and 0.81 s median process CPU.
The editor widgets share byte-range normalization, and both exercise IME commit admission, middle-click paste
and undo in the full-window tests. The rope editor publishes its settled primary selection on Linux with
an automatic-copy limit of 48 KiB.

The CI matrix uploads ordinary release size, first-frame time and idle RSS from an isolated developer build,
and median and p95 headless editor input processing time at 1 KiB and 1 MiB. The desktop harness also checks
explicit saves and journal recovery after a forced exit. Cross-compiled binaries and headless editor timings
provide separate evidence from actual desktop input. Linux additionally runs the native X11 clipboard and
tab-drag checks.

## Cross-subsystem resource pass (2026-12)

A coordinated RAM, CPU, and SSD pass on top of `20af986` (`c66c8f3`) landed across `softrender`, `app-shell`,
`app-ui`, `app-io`, `editor-core`, `formats`, `workspace`, and `extensions` with zero new dependencies and zero
new `unsafe`:

* **CPU rasteriser & shell (`softrender`, `app-shell`)**: monochrome 1-byte `Alpha` texture storage (promoting to
  RGBA only on colored deltas), zero-`unsafe` 64-bit SWAR opaque-tint glyph blending, bilinear zero-texel early-out,
  deferred triangle winding normalization, deduplicated `draw_rect` monomorphizations, parallel per-band framebuffer
  clears (replacing single-threaded `prepare_surface` and eliding clears on opaque full-band fills), and higher
  `prepared_meshes` scratch retention (`32,768` vertices / `49,152` indices).
* **UI frame reuse, startup & cache retention (`app-ui`)**: `Tab::set_visible` repaints gated on active visible-range
  consumers; bounded `RowCache` (`64` rows) and snapshotted syntax palettes in `large_view`/`highlight`; cache eviction
  when an active tab is covered by `ViewMode::Preview` or a `PageTab`; `preview::release_cached_state` shrinking
  derived table/tree search state on hide/background and clearing `hscroll_id` in `table::forget`; `Arc<Preview>`
  zero-clone HTML export; `memtrim::after_work` on secondary window close and export completion; `ParsedMarkdown`
  borrowing preview text instead of duplicating up to 256 KiB; early font initialization in `window_opened` without an
  extra startup repaint; bounded `line_prefix` in `compare_view`; lazy tooltips/status popups and cached
  menubar/theme-fingerprint lookups.
* **Core search, workspace & formatters (`editor-core`, `workspace`, `formats`)**: batched atomic counters and
  calling-thread slice execution in parallel search/replace; single `std::thread::scope` per `search_folder` paired
  with `app_io::files::read_nofollow_with` and `large_lock` serialization only for `> 256 KiB` text files; 8-byte
  packed `CellSpan` with zero-copy simple quoted cells and in-place `IndexedCsv::build_cow`; single-pass RFC 8259
  streaming JSON validator with split pretty/minify writers; single-pass normalized-whitespace YAML formatting with
  inline small-map key sets; streaming `HtmlFormat::format_to`; by-value `toml::Value` conversion in `Toml::preview`;
  and binary-search syntax keyword lookup with in-place span normalization.
* **SSD / disk I/O (`app-io`, `extensions`, `app-ui`)**: trailing-edge crash-journal debounce (`2 s` pause, `15 s` /
  `30 s` hard cap) and `session.json` debounce (`2 s` structural, `15 s` cosmetic, settling to 0% idle CPU);
  unsynced atomic `0600` writes for ephemeral `inflight.json` crash markers and single-instance `.req`/`.ack` IPC
  files (plus `unique_token()` replacing throwaway `client-*` directories and single-pass orphan reaping);
  `ensure_private_dir` skipping redundant `fchmod` when already `0700`; and focused `poll_disk` scoped to visible
  tabs with immediate checks on tab activation.

Same-machine Linux x86-64 release measurements (`opt-level = "s"`, uncontended sequential runs) comparing `20af986`
with `c66c8f3`:

| Measure | Before (`20af986`) | After (`c66c8f3`) | Delta |
|---|---:|---:|---:|
| Release executable (`target/release/drin`) | 13,952,792 bytes | 14,093,288 bytes | +140,496 bytes (+1.01%) |
| `input_frame_measurement`, 1 KiB (median / p95) | 250 / 310 µs | 244 / 313 µs | -2.4% / +1.0% |
| `input_frame_measurement`, 1 MiB (median / p95) | 309 / 409 µs | 284 / 397 µs | -8.1% / -2.9% |
| `rssbench 40 --trim` (peak / final / retained above start) | 86 / 6 / +2 MB | 86 / 5 / +2 MB | -1 MB final |
| `opsbench` 50 MB `format json` (peak / ms) | 89.9 MB (1.80×) / 520 ms | 89.9 MB (1.80×) / 322 ms | -38.1% time |
| `opsbench` 50 MB `minify json` (peak / ms) | 49.4 MB (0.99×) / 488 ms | 49.4 MB (0.99×) / 232 ms | -52.5% time |
| `opsbench` 50 MB `replace-all` (peak / ms) | 56.8 MB (1.14×) / 259 ms | 56.8 MB (1.14×) / 219 ms | -15.4% time |
| `opsbench` 50 MB `folder search` (peak / ms) | 50.0 MB (1.00×) / 89 ms | 50.0 MB (1.00×) / 78 ms | -12.4% time |
| `opsbench` 50 MB `preview csv` (peak / ms) | 8.3 MB (0.17×) / 11 ms | 4.3 MB (0.09×) / 9 ms | -48.2% heap, -18.2% time |
| `opsbench` 1 MB `preview csv` (peak / ms) | 8.3 MB (8.25×) / 9 ms | 3.8 MB (3.81×) / 6 ms | -54.2% heap, -33.3% time |
| `opsbench` 1 MB `format html` (peak / ms) | 11.4 MB (11.42×) / 16 ms | 9.7 MB (9.74×) / 15 ms | -14.9% heap, -6.3% time |
| `opsbench` 1 MB `format yaml` (peak / ms) | 4.1 MB (4.06×) / 149 ms | 3.1 MB (3.06×) / 51 ms | -24.4% heap, -65.8% time |
| `extensions::budgets` (10k soak / 32 idle / unload) | 115 / 136 / 0 KiB | 115 / 136 / 0 KiB | unchanged |

**`opt-level = "z"` vs `"s"` A/B experiment (rejected):** switching `[profile.release]` to `opt-level = "z"` (with
`softrender`, `editor-core`, `formats`, and `workspace` still at `opt-level = 3`) reduced `target/release/drin` by
522,352 bytes (`14,093,288` → `13,570,936` bytes, -3.71%), but regressed `input_frame_measurement` (`244→346 µs`
median at 1 KiB, `284→352 µs` at 1 MiB) and slowed several `opsbench` workloads (`open` 50 MB `44→78 ms`, `folder
search` 50 MB `78→116 ms`, `format markdown` 1 MB `146→211 ms`, `format toml` 1 MB `35→48 ms`) because hot
transitive dependencies inherit the workspace default `opt-level`. `[profile.release]` remains on `opt-level = "s"`.

## 2026-12 cross-platform core & extensions audit (Windows 11 x86-64 MSVC host + Android cross-check)

Same-machine Windows 11 x86-64 MSVC release measurements (`rustc 1.100.1`, 12-CPU Intel Alder Lake P+E, uncontended sequential runs) comparing `055565d` with the post-audit tree:

| Measure | Before (`055565d`) | After | Delta |
|---|---:|---:|---:|
| Release executable (`target/release/drin.exe`) | 16,279,040 B (16.28 MB) | 15,008,256 B (15.01 MB) | **-1,270,784 B (-7.8%)** |
| `Cargo.lock` / `docs/SBOM.txt` packages | 323 lines | 311 lines | **-12 crates** |
| `input_frame_measurement`, 1 KiB (median / p95) | 237 / 300 µs | 212 / 268 µs | **-10.5% / -10.7%** |
| `input_frame_measurement`, 1 MiB (median / p95) | 203 / 267 µs | 176 / 240 µs | **-13.3% / -10.1%** |
| `extensions::budgets`: empty command call | 728.8 µs | 34.2 µs | **-95.3% (21.3× faster)** |
| `extensions::budgets`: 32-ext startup | 10.49 ms | 8.77 ms | **-16.4%** |
| `extensions::budgets`: 32 unused RAM | 152 KiB | 113 KiB | **-25.7%** |
| `extensions::budgets`: loaded peak / unload | 687 / 0 KiB | 646 / 0 KiB | **-6.0% peak / 0 KiB** |
| `extensions::budgets`: 10k calls / 200 unloads soak | 115 KiB | 19 KiB | **-83.5%** |
| `opsbench` 50 MB `folder search` (peak / ms) | 50.0 MB / 72 ms | 0.3 MB / 16 ms | **-99.4% heap, -77.8% time** |
| `opsbench` 50 MB `replace-all` (peak / ms) | 56.8 MB / 207 ms | 56.8 MB / 49 ms | **-76.3% time (4.2× faster)** |
| `opsbench` 50 MB `open (streamed)` (peak / ms) | 56.8 MB / 71 ms | 56.8 MB / 52 ms | **-26.8% time** |
| `opsbench` 50 MB `save (atomic)` (peak / ms) | 0.3 MB / 55 ms | 0.1 MB / 55 ms | **-66.7% heap** |
| `opsbench` 50 MB `find-prev` / `count` | 17 / 5 ms | 13 / 3 ms | **-23.5% / -40.0% time** |
| `opsbench` 50 MB `format json` / `minify json` | 277 / 179 ms | 221 / 164 ms | **-20.2% / -8.4% time** |
| `opsbench` 50 MB `format csv` / `preview csv` | 335 / 11 ms | 213 / 5 ms | **-36.4% / -54.5% time** |
| `opsbench` 1 MB `format markdown` (peak) | 37.9 MB | 5.2 MB | **-86.3% heap (7.3× less)** |
| `opsbench` 1 MB `format toml` (peak / ms) | 38.6 MB / 30 ms | 23.1 MB / 26 ms | **-40.2% heap, -13.3% time** |
| `rssbench 40 --trim` (open / JSON fmt / replace-all / folder search) | 46 / 357 / 237 / 122 ms | 42 / 257 / 111 / 82 ms | **-8.7% to -53.2% time** |

**Key changes:**
- **I/O & Extensions (`app-io`, `extensions`, `plugin-host`, `sdk/drin-ext`):** `SyncMode::{None, Data, All}`, slice-direct writes without `BufWriter`, owner-only in-place `PrivateMarkerFile` (eliminating per-call temp-file create/rename/unlink + Defender scan on Windows), cached `dir_ensured`, aged `mtime` pre-check on `Instance::receive()`, `Arc<Manifest>` & `Arc<BTreeMap>` sharing, skipping `ExtensionSlot` for data-only packs, batched startup rebuild, `LogRing` byte accounting, `wasmi::Config::ignore_custom_sections(true)`, `[profile.release.package.{wasmi,wasmparser}] opt-level = "z"`, and guest small-buffer reuse.
- **Core Text, Search & Formats (`editor-core`, `workspace`, `formats-core`, `formats`):** 32 KiB `BufferSink` staging, `ForwardByteCursor`, dynamic ~2 MiB work-stealing parallel search (capped 8 desktop / 4 mobile), `REGEX_CACHE_LIMIT = 2 MiB`, `line_safe` `\n`-snapping, 256 KiB chunked streaming folder search with reused scratch and Windows `WIN32_FIND_DATAW` size pre-filter, `Grammar` `Regex::build_many` + 256 KiB hybrid cache, chunked ATX-section Markdown formatting, streaming `toml_parser` `EventReceiver` validator (removing unused `serde` from `formats`), and single-pass `memchr3` CSV plain-line fast path.
- **Codecs, Git & Terminal (`doc-codecs`, `git-companion`, `terminal`, `panels/terminal`):** PDF cross-page `PdfFontCache` & `/ToUnicode` CMap caching + compact `CMapRange` + `Cow` `decompress_stream`, lazy streaming XML `Tokenizer`, 256-entry const LUT `crc32`, unpinned large `.docx`/`.odt` archives (`> 256 KiB` re-read on save worker), inline empty-`stdin` drop & Windows `wait_until` yield-spin, `OnceLock` `find_git()`, cached Linux `bwrap` `CONFIG` `memfd`, in-process bounded `.git/config` parser (`openat2` NOFOLLOW on Linux, `symlink_metadata` on portable), Windows direct in-process built-in Git dispatch, lazy terminal `alt_screen_buf`, per-row `dirty_gen` incremental `RowGalleyCache`, frame-paced ~16 ms reader wake coalescing, hidden-pane wake gating, `partition_point` Find highlights, and cached `Ctrl+Hover` link detection.
- **Rendering, Shell, UI & Binary Size (`epaint`, `softrender`, `app-shell`, `app-ui`, `app`):** replaced `vello_cpu` in monochrome outline glyph rasterization with a zero-`unsafe` analytic scanline coverage `skrifa::outline::OutlinePen` (removing 12 crates from `Cargo.lock` / `docs/SBOM.txt`), 4-vertex/6-index opaque square-rect fast path in `Tessellator::tessellate_rect`, multi-panel union in `band_is_covered_opaquely`, fixed `raster/rect.rs` off-by-one, capped parallel bands (6 desktop / 4 mobile), `viewport_dirty` gating `update_viewport_info`, `age() == 0` clear skip on Apple/Android, scoped `SurfaceShrink` strictly to X11/Wayland (fixing macOS/iOS `CALayer` leak), `Occluded(true)` early return, `memory_warning` & Android/iOS `on_suspend` cache eviction, zero-clone `clipboard::set_text`, cached `Tab::foldable_ranges` & `measure_menu_strip_width`, fixed `preview/pages.rs` `release_cached_in` & `palette.rs` `clear_files()`, 8 s journal idle debounce for `> 1 MiB` buffers, and PNG-encoded 128/256 Win32 ICO entries.
- **Reverted experiments:** `yaml/build.rs` `KeySet::Large(HashSet<Cow>)` regressed 1 MB YAML peak heap (`3.1 → 5.0 MB`) and was reverted; `json_stream.rs` `memchr2`/SWAR string scan regressed 50 MB JSON/minify time (`277→314 ms` / `179→231 ms`) due to call overhead on short keys and was reverted.
- **Cross-platform verification scope:** Host-verified on Windows 11 x86-64 MSVC and Linux WSL2 Ubuntu (`x86_64-unknown-linux-gnu`, full workspace `clippy -D warnings` + unit/memory/bwrap/PTY/UI tests); cross-compiled via `cargo check --locked --target aarch64-linux-android -p drin-android` (Android); macOS and iOS code paths verified via unit tests and static `cfg` audit (Apple toolchains not installed on this host).

## Native saves, recovery and editor resource use (2026-12-10)

The comparison starts at `98eec0f` on Linux x86-64 with the locked release profile. Measurements use generated documents and a headless editor. Times in the first table are median microseconds per warm operation over 21 samples. Allocation counters describe the specific operation, excluding the already-open source document. The numbers do not predict a constant percentage reduction in whole-process CPU or RAM.

| Workload | Before | After | What changed |
|---|---:|---:|---|
| Office frame, 4,000 short paragraphs | 19,095 µs | 125 µs | Only the visible rows and focused editor need layout |
| 128 cached 2×2 image hits | 1,487 µs | 17 µs | Borrow the map and clone one handle per hit |
| Worksheet frame, 1,000 × 128 cells, no filter | 2,625 µs | 176 µs | Clip columns as well as rows |
| Same sheet with a repeated no-match filter | 9,507 µs | 47 µs | Reuse the scan result or pending job. This excludes time to finish the first search |
| Explicit rebuild of a session with 256 paths | 1,976 µs | 74 µs | Ordered deduplication. Peak scratch space rose from 18,944 to 30,432 B on rebuild. Unchanged sessions compare borrowed paths |
| Prepare a native Save As with 4 MiB of media | 117 µs | 1 µs | Preparation only. Encoding runs on a worker |
| Retained heap for 40 Office undo snapshots sharing a 4 MiB image | 167,793,296 B | 14,416 B | Immutable payload and block sharing |
| Worksheet decode with 1,024 references to one 8 KiB shared string | 17,195,150 B | 114,894 B | Retained heap. Repeated cell text shares storage |
| One undo snapshot for that workbook | 16,900,974 B | 9,094 B | Retained heap. Edited rows detach on mutation |

### Whole-window checks

The two release test binaries ran on the same logical CPU in the order base, patch, patch, base, base, patch. Each batch has eight warmup frames and 256 measured frames. The table shows the median of the batch medians, the median of the batch p95s, and process CPU ticks for a 256-frame batch. Extension panel workloads include three cycles of 16 and 32 installed test packs per process. The session probe includes the original unconditional rebuild or the replacement unchanged-session check after geometry stabilizes. No display server, GPU, desktop compositor or physical keyboard was involved.

| Workload | Median µs before → after | p95 µs before → after | CPU ticks before → after |
|---|---:|---:|---:|
| 32 packs, panel closed | 107 → 106 | 203 → 176 | 3 → 3 |
| 16 packs, panel open | 550 → 262 | 809 → 383 | 15 → 7 |
| 32 packs, panel open | 850 → 263 | 1,100 → 376 | 23 → 7 |
| 1 named tab | 99 → 98 | 188 → 139 | 3 → 3 |
| 64 named tabs | 496 → 366 | 747 → 597 | 14 → 10 |
| 256 named tabs | 3,092 → 1,163 | 3,669 → 1,505 | 81 → 32 |
| Typing in 1 KiB | 204 → 198 | 340 → 295 | 6 → 6 |
| Typing in 1 MiB | 190 → 184 | 329 → 253 | 5 → 5 |
| Typing in 50 MiB | 193 → 186 | 333 → 262 | 5 → 5 |

All five release extension budget checks passed, including the timing tests. With 32 packages installed and none activated, the test retained 112 KiB. The 10,000-call and 200-unload soak retained 19 KiB. The panel measurement uses synthetic packages and includes UI layout. Third-party guest execution depends on the extension.

### Writes, durability and disk space

Four successive one-byte replacements at the beginning of an 8 MiB UTF-8/LF document, each followed by a forced journal sync, fell from 33,554,488 to 8,388,746 application bytes written. Four unchanged syncs wrote zero bytes. The counter is Linux `/proc/self/io` `wchar`. Filesystem caching, device writes and flash wear are separate quantities. A private base stays on disk while the checkpoint needs it, so a reduction in writes does not imply the same reduction in occupied space.

Only one text tab per journal can hold a shared anchor. Eligibility requires more than 1 MiB and at most 16 MiB of UTF-8/LF text, with at most 256 KiB inserted into one contiguous splice. A failed or ineligible splice falls back to the full writer. Each manifest refers directly to a verified private base. Recovery never depends on reopening the user's source path. The 2 s and 8 s quiet periods and 15 s and 30 s maximum intervals are unchanged.

A native recovery entry includes its codec. PDF checkpoints pair the exact original with bounded, editable page operations, including Unicode notes and stamp data. Other native formats use their own container encoders and must pass a reopen check. Unsupported encodings can leave the prior checkpoint in place and show recovery as unavailable. Reopening a file cannot certify fidelity for every feature of every third-party document. A recovered tab has no automatic destination.

Drin changed A1 from 2 to 3 in two fixtures generated and verified with openpyxl 3.1.5. The formula in B1, value 987654321 at A5001, hidden second row of the untouched sheet, its height 27 and the styled empty cell all survived. Poppler 25.03.0 extracted each successive note exactly once from five saved PDFs. A 1,144-byte source ended at 1,784 bytes. The application still atomically replaces the whole file on explicit save. Streaming reduces peak buffers, while a successful replacement still writes the full destination.

### Release footprint and repeatable checks

The stripped, ordinary Linux executable grew from 19,300,192 to 19,602,672 bytes (+302,480 bytes, 1.57%). The isolated installed copy matched the build. With `rssbench 40 --trim`, both runs finished 2 MB above process start after releasing all fixtures. In `opsbench`, formatting 1 MB of TOML took 23.1 → 22.5 MB peak extra heap and 25 → 36 ms in a single run. There is no demonstrated TOML speedup. These results support narrower claims about repeated work and retained allocations.

The microbenchmarks above used a temporary test module with generated fixtures. Actual timings vary across machines and runs. The repository includes correctness tests in the affected modules and the following independent checks.

```sh
cargo test --locked -p doc-codecs -- --test-threads=1
cargo test --locked -p app-ui --lib -- journal:: native_tests:: idle_tests:: --test-threads=1
cargo test --locked --release -p extensions --test budgets -- --include-ignored --test-threads=1
cargo build --locked --release -p drin -p opsbench -p rssbench
target/release/opsbench --sizes 1,10,50
target/release/rssbench 40 --trim
```

### Coverage and remaining boundaries

| Review items | Implemented behavior | Guard or remaining cost |
|---|---|---|
| D01, D13 | Common native snapshot for periodic and last-chance recovery, checked text replay | Storage errors retry. A deterministic encoding failure waits for a new revision |
| D02–D04 | Per-cell XML edits, shared strings, decoding budgets, admission using retained models, originals and history | 96 MiB workbook model ceiling and 64 MiB projected export ceiling. Temporary worker, allocator and texture memory can add to process RSS |
| D05, D06, D11, D14 | Immutable PDF base, shared media and rows, worker-side conversions, streamed PDF and XLSX output | Save results are revision-checked. Current encoders still materialize modified XML or the incremental PDF section. Unsupported PDF overlay glyphs and stamps fail explicitly |
| D07, D15, D18, D19 | Indexed lengths, range reads, backpressure, limited checkpoint and history storage, cached chat layout | The Agent remains disabled in production. Initial layout still measures messages. Thread and index writes are separately atomic |
| D08–D10, D12 | Visible Office and sheet work, shared image keys, negative caching and bounded decode jobs | Keep the focused editor alive. Very large images remain subject to the 32 MiB decode limit |
| D16, D17 | Borrow session paths, defer palette and outline data, evict hidden caches on visibility changes | Visible tab chrome and ordered path comparison still scale with tab count |
| D20, D25, D26 | Background comparison and duplication, shorter terminal snapshot locks, incremental Find, cached Git graph | First terminal search can still scan history. Git sandbox, timeouts and approval checks stay in force |
| D21–D24 | Versioned extension catalog, visible panel rows, deadline-based unloading, bounded log selection and provider work | Keep WASM fuel, permissions, request limits and stale-result checks. Development-mode package changes still require filesystem checks |
| D27, D28 | Cache available CPU count for 30 s, share Linux process samples, schedule redraw only on a changed readout, probe hidden files in a cancellable batch | Visible and newly activated files retain immediate checks. The instance mailbox keeps its non-rendering poll |
| D29–D31 | Cancel stale previews, restrict wide CSV layout, use compact TOML tables, stream long literal lines with overlap | Regex, whole-word, UTF-16 and unusually large patterns retain the guarded fallback |
| D32, D33 | Evict reconstructible caches under memory pressure, bound MCP line selection and formatted output | Keep dirty buffers, recovery and history. Physical Android memory and desktop display tests need real platform runs |

### Review follow-up on PR 2

Compared with `7913de5`, the editor keeps the single background preview slot and the 32 MiB decoded texture budget per tab. A tab leaving the foreground now releases its preview job even if its text layout stays visible in the other pane. When an image needs space, the editor checks which textures were visible at the end of the frame and requests a retry only when it can free enough space. The desktop software renderer accepts textures up to 4,096 pixels per side. The decoder also respects a smaller limit reported by the host.

On Linux x86-64 with Rust 1.100.0, the release test `input_frame_measurement` simulated 40 keystrokes per input. Each result below is the median of 12 runs pinned to the same logical CPU, alternating the order of the two builds after warm-up. The test measures headless input processing. The host was shared and the individual results overlapped. These measurements show no consistent speedup.

| Measurement | 7913de5 | Revised editor |
|---|---:|---:|
| 1 KiB input, median / p95 | 164 / 321.5 µs | 169 / 296.5 µs |
| 1 MiB input, median / p95 | 156.5 / 281.5 µs | 155.5 / 304.5 µs |
| 144 MiB editable text open, peak extra heap | 162 MiB | 162 MiB |

The UI measurements preceded the final extension log retention adjustment. The large-file test verifies an edit and undo. Peak extra heap excludes the desktop compositor and operating system file cache.

The workbook comparison path stops expanding shared strings at 32 MiB per input before the combined diff check and checks cancellation while writing cells. Converted exports reject source text, expanded Markdown or final outputs over 32 MiB, and a separate estimate limits the cost of parsing dense Markdown. The PDF and spreadsheet preservation suites exercise malformed records, ambiguous writes and metadata retention. Of the 22 cases using APIs present in both builds, the earlier build passed six, failed 15 cases and exceeded the five-second timeout on one malformed PDF. The revised build passed all 22. The additional workbook expansion test uses the new bounded conversion API.

```sh
cargo test --locked --release -p app-ui --lib -- --ignored --nocapture --test-threads=1
cargo test --locked -p doc-codecs --test xlsx_preserve --test pdf_preservation -- --test-threads=1
```

## Pre-beta editor measurements, 2026-12-13

The editor now uses rope metadata to check a line's length before case conversion. Insert Line Above
and Insert Line Below walk only the initial tabs and spaces, even when the line contains megabytes of
text. They check the existing 32 MiB input budget before building the replacement. Trimming streams
lines into one output string. Typing avoids redundant conversions between byte offsets and character
indices. Ordinary letters skip the bracket and quote checks.

| Core operation | Peak extra heap before (bytes) | After (bytes) | Median before (µs) | After (µs) |
|---|---:|---:|---:|---:|
| Prepare Insert Line Below | 24,182,848 | 64 | 4,939.2 | 9.3 |
| Prepare Insert Line Above | 24,182,848 | 64 | 4,104.3 | 1.4 |
| Reject over-limit Uppercase | 24,182,848 | 0 | 4,708.1 | 1.3 |
| Trim trailing whitespace on 98,304 lines | 5,292,029 | 688,128 | 3,748.5 | 2,114.8 |
| Insert 10,000 letters with coalescing | 43,233 | 43,233 | 38,896.2 | 8,328.7 |
| Check 10,000 ordinary letters for automatic pairing | 8 | 0 | 37,676.6 | 100.7 |

[Raw samples](perf-data/2026-12-13-editor.csv) compare `2cdead0` with this editor change. A temporary
Rust driver linked `editor-core` and `perfkit` with the same dependency versions as the workspace.
Both builds used Rust 1.100.1 on Linux x86-64, Cargo release defaults with `opt-level = "s"` and
`opt-level = 3` for `editor-core`, without LTO. Each ran pinned to CPU 3 of a shared Core i5-9300H.
Four paired runs alternated build order. Each run measured 12 iterations and discarded iteration
zero as warm-up, leaving 44 samples per build. Numbers cover the core operation alone. Desktop
rendering, document construction, undo and disk I/O fall outside these timings.

The fixture was one 8 MiB line starting with a tab and two spaces, filled with `x`, with a caret at
4 MiB. The trim fixture repeated `"alpha  \nbeta\t\n"` 49,152 times. Under `perfkit::serial()`, the
driver used `perfkit::measure` for each operation in table order. It called `Document::edit` at
successive byte offsets starting at 4 MiB, inserting `"x"` with coalescing, then checked that one undo
restored the entire document. The last row measures `smart::type_char` with `'x'` at the same offsets
and `std::hint::black_box` on the returned option. It excludes insertion. Shared-host timings varied.
The deterministic heap guards run with
`cargo test --locked -p editor-core --test memory_history -- --test-threads=1`.

### Selection boundaries and regular expressions

Find and Replace All in Selection use the document's match order. Starting inside a hit can otherwise
create a new overlapping match, such as the second `ana` in `banana`. Ending the search input at the
selection can shorten a greedy match such as `a+`. Drin therefore keeps the full document available
for general regular expressions and filters the results to complete matches inside the selection.
Line-safe literals can use a smaller search window.

The scanner checks the selection end before discarding zero-length matches. In
`scoped_replacement_stops_at_empty_matches_before_visiting_the_suffix`, the pattern `^` searches
the first two bytes of 16,384 lines of `x\n`. With the initial full-context implementation,
the test cursor recorded 13 advance checks on a plain replacement. With the corrected ordering,
it recorded zero for both plain and capture templates. Neither path changes the document.
The check counts cursor advances, which can include revisiting a chunk.

A small selection still has no fixed latency bound. A general expression may require scanning from
the document start to establish match order, or reading to the end to determine a greedy match
or confirm that no later match exists. The measurements above do not cover that cost.

### Workspace search excerpts

A temporary Rust driver compared the two versions of `workspace::search::line_at` on a
single UTF-8 line made by repeating `"é needle "` 400,000 times. It used byte offsets
`10 * i + 3`, consumed the returned strings with `black_box`, and summed their byte lengths.
Both implementations returned 88,799,502 bytes in each trial. They also agreed at every
character boundary of fixtures with ASCII, accented text, emoji, whitespace and line breaks.
The new version uses the existing memchr dependency for line boundaries and copies the
first 200 characters into a right-sized string.

On the same Linux host, Rust 1.100.1 with `-C opt-level=3` and CPU affinity 3, six alternating
pairs gave medians of 937.8 ms before and 747.4 ms after. In the [samples](perf-data/2026-12-13-excerpt.csv)
version 0 is the baseline and 1 is the candidate. Two short unoptimized trials were inconclusive.
This measures excerpt generation alone. Folder traversal, decoding and matching have separate costs.

### First use of an extension codec, 2026-12-14

The PDF example failed to decode its own 1,170-byte output. With wasmi 2.0.3, translating
a cold function can fail when a partly spent fuel slice has less fuel than translation
requires. Guest execution never gets to the next slice. The host now translates a module
when loading it on the worker. The execution slices, deadlines, memory and capability limits
are unchanged. Both raw modules and packages have the same 8 MiB input ceiling.
Compilation uses host resources outside the linear-memory and per-call counters.

The [paired measurements](perf-data/2026-12-14-codec.csv) isolate this fix. Both release builds
of extkit used the same patched dependencies and the same PDF package. Each process encoded
the workflow's short Markdown sample once. A small native Linux driver timed fork through
exit using CLOCK_MONOTONIC and recorded child CPU and maximum RSS using wait4. Each version
had a warm-up before eight pairs in alternating order on CPU 3. Every output hash matched.

| Fresh process, PDF encode | Lazy translation | Eager translation |
|---|---:|---:|
| Median elapsed time | 32.38 ms | 62.75 ms |
| Median process CPU time | 30.13 ms | 60.46 ms |
| Median peak RSS | 5,978 KiB | 6,594 KiB |

This is a real cold-load regression accepted for correct codec execution. Loaded extensions
reuse their engine. Loading a different module can have a different cost. A comparison of
successful PDF decoding times is unavailable because the original request trapped.

### Extension packaging

The packer and signer now write directly from the read-only inspected package. Signing also
uses the validated digest. The inspection test verifies the input allocation is retained.
In [eight alternating pairs](perf-data/2026-12-14-pack.csv) with one warm-up per version,
extkit packed the Simplified Chinese manifest and font as a data-only package. The native
driver and CPU affinity were the same as in the codec measurement. All 1,709,367 output
bytes matched in every run. Median peak RSS was 9,582 KiB before and 9,328 KiB after.
Median child CPU time fell from 59.11 to 58.37 ms. Wall time rose from 60.48 to 61.65 ms.
This eliminates an explicit full-buffer copy. It does not establish a time saving.

### Bulk operations

The [raw operations](perf-data/2026-12-14-operations.csv) cover the original and revised
editor, formats, I/O and workspace libraries. Both release builds ran with
`taskset -c 3` and `opsbench --sizes 1,10,50`, then `rssbench 40 --trim` in reverse build
order. The allocators and trim policy matched. Tests ran once per build while other work
was competing for CPU. The same format size limits applied. At 50 MiB, peak extra memory
was 56.8 MiB for a full replacement, 0.1 MiB for atomic save and 0.3 MiB for one-file
folder search on both runs. RSS after dropping the 40 MiB fixtures was 4 MiB in each,
1 MiB over process start. The timing samples moved in both directions. For example,
50 MiB replace-all took 3,881 and 4,582 ms and JSON formatting took 2,200 and 1,110 ms.
The single samples cannot establish a speedup or regression for either operation.

### Linux desktop lifecycle, 2026-12-14

[Raw samples](perf-data/2026-12-14-desktop.csv) compare `drin-before` at `2cdead0`
with `drin-reap` at `b4a87f3`. The following commit changes only Windows code.
Both were fresh locked offline builds using Rust 1.100.1, a separate empty target
directory and `cargo build --locked --release -p drin -j4`. Cargo's registry cache
was populated. The machine and flags matched. Concurrent compiler and test load
varied, so the elapsed build times (638.614 and 366.840 seconds) are observations
from a shared host. The executables measured 20,045,976 and 16,900,800 bytes.

An isolated Xvfb screen measured 1800 × 1000 at 24 bits. Each launch started
without a file or Wayland display and used an empty temporary XDG config, data
and cache directory. Each binary had one warm-up. Six measured pairs alternated
launch order. Two earlier attempts lost the X connection between clients and produced
no usable pairs. The final run used Xvfb's `-noreset` option for both builds and
left a 350 ms gap before timing each launch. The driver used a monotonic clock and polled `xdotool search --onlyvisible`
by PID with a 2 ms sleep until the window was mapped. It focused that window, waited
one second, then measured five seconds of inactivity. Ctrl+Q through xdotool and
the wait for a clean process exit are both included in the shutdown time.

| Median per build | Before | After |
|---|---:|---:|
| Visible window | 21.245 ms | 21.205 ms |
| Quit | 40.640 ms | 38.105 ms |
| RSS | 23,378 KiB | 22,722 KiB |
| Anonymous PSS | 3,916 KiB | 3,744 KiB |

The driver sampled Linux `/proc` process statistics, `smaps_rollup`, I/O, task count
and open descriptors. Each process had one idle thread and zero additional
`write_bytes`. CPU time totaled 7 and 7 ticks respectively at 100 Hz
over 30.002 and 30.004 idle seconds. This sample cannot establish zero
CPU use. Neither build had a DRI descriptor open. GPU use was unmeasured.
Window mapping measures neither first paint nor full editor readiness. An earlier
paired run with X server resets enabled before the terminal fixes measured
68.93 and 71.89 ms to map. The two protocols are not directly comparable.
Timing differences at this scale need replication on an idle native desktop.

See the [audit and release gates](review/pre-beta.md) for the remaining limits.

## CI scheduling and build time

The [initial CI run](https://github.com/illyrianAI/Drin/actions/runs/49367986909/attempts/1)
spent 6 min 38 s compiling Windows workspace tests within a 10 min 07 s test step.
The subsequent Agent test build took 1 min 24 s. These are first-run timings.

The [CI workflow](../.github/workflows/ci.yml) chains all ten jobs and keeps separate
test and release dependency caches per OS. A failure in the first job skips nine jobs.
A macOS test failure skips all four package jobs. Successful runs may take longer
because jobs no longer overlap. Queue time depends on runner availability.
