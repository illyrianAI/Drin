# Engineering review — November 27, 2026

Status: local review deliverable, justified fixes and required local verification complete, with the limitations below.
This is an evidence ledger, not a claim of exhaustive correctness or full security.

## Scope and baseline

The reviewed implementation baseline is `ccaa6e5`; the older planning checkpoint `a4a7f6f` is historical. Existing
user work was preserved; no reset, stash, commit, or publication was performed. Host metadata and raw logs are in
`/tmp/drin-engineering-review`; those temporary artifacts are evidence aids, not a permanent archive.

The host is Linux x86-64 (Intel i5-9300H, 4 physical/8 logical CPUs), Rust 1.100 stable. Native Windows/macOS
runtime and filesystem behavior are not verified. `getconf` reports eight logical CPUs, while
`usage.rs::Sampler::update` reports one-core percentage: 81.5% / 8 = 10.1875%, consistent with an approximately
10.0% screenshot taken over a different five-second interval. This is explanatory agreement, not a paired live
measurement; no CPU-accounting defect is established.

## Findings and resolutions

Severity reflects the original impact. “Focused” means the listed regression passed; it does not mean every schedule
or integration path is proven.

| Severity / finding | Source path and impact | Resolution and evidence |
|---|---|---|
| P1 — X11 application launch failed | `app-shell/Cargo.toml` enabled X11 windows and dynamic loading but omitted Softbuffer's actual X11 backend. Ordinary release exited with unsupported Xlib before mapping a window. | Enable the existing backend feature; no new package/version. Policy contract fails before/passes after; native X11 open/close smoke exits 0. See [X11 follow-up](x11-backend-followup.md). |
| P1 — large-editor IME commit loss | `app-ui/src/large_view.rs::handle_keys` discarded `Event::Ime::Commit`, so large documents silently ignored committed Unicode text. | Bounded preedit overlay, budgeted commit/delete-surrounding, and one-step history transaction. Focused interaction and memory regressions pass; see [IME follow-up](ime-followup.md). Native candidate-window ordering remains unverified. |
| P1 — HTML export overwrite/staleness | `app-ui/src/window/apply.rs::export_preview_html` previously wrote a sibling destination without consent and could use stale/failed previews. | Destination picker, source-alias refusal, overwrite/stamp checks, tab UID/revision/format binding, and successful-write preservation. Nine export regressions pass; see [export follow-up](export-followup.md). |
| P1 — selection-scoped replacement escaped its scope | `FindState` retained unbound ranges and fell back to whole-document operations on an absent scope; current/next/previous paths disagreed. | Fail-closed UID/revision-bound scope, bounded navigation/replacement and collapse/edit/tab-switch regressions. See [selection follow-up](selection-followup.md). |
| P2 — private JSON directory exposure | `app-io/src/store.rs::JsonStore::save` created private files in commonly searchable `0755` directories. | `ensure_private_dir` now gives explicit application-owned parents `0700`, files remain `0600`; bare relative names do not chmod the working directory. App-io suite and mode regression pass; see [I/O follow-up](io-followup.md). Parent-chain races and encrypted journals are not claimed. |
| P2 — ignored save permission errors | `app-io/src/files.rs::write_atomic_access` ignored permission-copy failures before replacing the destination. | Propagate errors before rename. Injected flush/sync/permission/rename failures preserve original bytes and clean temp files; failed-save close continuation retains dirty text. See [I/O follow-up](io-followup.md). |
| P2 — provider budget admission race | `extensions/src/providers.rs::Runtime::call_provider` released the budget lock between admission and fuel charging, allowing concurrent bypass. | Admission, execution, and accounting share one critical section. Eight-worker regression gives exactly one admission/seven refusals across five runs; see [extensions follow-up](extensions-followup.md). An admitted call may still finish above the threshold by contract. |
| P2 — workspace metadata/open FIFO race | `workspace/src/search.rs` checked metadata then opened by path, allowing substitution with a blocking FIFO. | Bounded opened-handle reader, nonblocking Unix open, stamp checks, and binary sniff. FIFO, regular-file, symlink, and workspace tests pass; see [workspace follow-up](workspace-followup.md). Parent-directory races and hard cancellation latency remain open. |
| P2 — legacy discovery blocking read | `plugin-host/src/discover.rs` legacy `read_regular` could block during startup. | Trusted bounded `app-io` reader and scoped startup worker; focused plugin-host/runtime-operation tests pass; see [legacy follow-up](legacy-followup.md). Parent-chain races and resource-exhaustion worker failure remain unverified. |
| P2 — extension results outlived revocation/revision | Queued command/completion output could be accepted after disable; insight checked UID without revision. | Coherent runtime-instance/result-generation binding, stale-result rejection, cache invalidation and bounded pending-job ownership. Three executable old-condition controls fail; fixed focused suite passes. See [lifecycle follow-up](extension-lifecycle-followup.md). |
| P2 — provider thread admission exceeded CPU count | Insight spawned one thread per provider, independent of available CPUs/input work. | Work-adaptive scoped execution capped at available CPUs, serial small work, ordered results, spawn fallback and joined panic handling. Controlled 32-item reference uses 32 execution threads; bounded cases use 8/2/1. This is not a native speed/RSS claim. See [provider follow-up](provider-concurrency-followup.md). |
| P2 — strict SDK JSON parsing | `sdk/drin-ext/src/json.rs` independently decoded surrogate halves, accepted raw controls/invalid numbers, and repeatedly validated UTF-8. | Parser extracted to `json/parser.rs`; strict numbers/strings, surrogate pairs, controls, and VT/FF rejection. Three focused SDK tests pass; see [core contracts](core-contracts-followup.md). |
| P2 — format capability confusion | `extkit`/`drin-mcp` format calls used package IDs rather than declared format IDs and were ambiguous for multi-format packages. | Explicit `format <id>`/`--format`, declared-capability resolution, ambiguity and unknown-ID rejection. Extkit/MCP focused tests pass; public CLI/API migration is intentional and documented in [core contracts](core-contracts-followup.md). |
| P2 — Quick Open depth traversal loss | `workspace/src/tree.rs::list_files_recursive` could abort the whole traversal at an over-depth branch, losing shallow siblings. | Over-depth branches are skipped while traversal continues; tree-depth regression passes. |
| P2 — Unicode snippet suffix corruption | `editor-core/src/snippet.rs` advanced placeholder bodies by byte count and could delete following characters. | Character-boundary advancement and UTF-8 regressions for Japanese/selection/suffix cases pass; see [core contracts](core-contracts-followup.md). |
| P2 — NDJSON whole-input copy | `formats` inherited whole-buffer `to_string()` for unlimited JSONL formatting. | Borrowed rope-line streaming plus contiguous-record fast path. Five same-binary paired runs reduce 50 MiB peak extra heap 96,731,264 → 37,280 bytes while median time rises 485.26 → 602.16 ms; this is a memory/CPU tradeoff, not a speedup. See [NDJSON follow-up](ndjson-followup.md). |
| P2 — harness measurement validity | `opsbench` discarded formatter errors and conflated in-memory work with file I/O. | Outcomes are checked, streamed file-open/atomic-save rows are distinct, and filtered undo/redo build their own history. Corrected release runs pass; no controlled before/after performance claim is made. RSS checks also now require successful search/preview/undo operations and keep preview input inside the advertised UI limit. |
| P2 — clipboard fallback state | `app-shell/src/clipboard.rs::set_text` silently dropped OS write errors after Cut had already removed the selection. Undo remained available. | Retain the failed payload for Paste in the same window and show a failure toast; clear it after a successful copy. Six focused tests pass; see [clipboard follow-up](clipboard-followup.md). This does not acknowledge OS success before Cut. |
| P2 — extension key generation recovery | `extkit/src/pack.rs::keygen` checked existence before unconditional replacement, so concurrent calls could overwrite keys and produce a mismatched pair. | Atomic no-replace publication claims the secret first; partial publication retains it with explicit recovery guidance. Barrier-controlled concurrency and failure tests pass; see [keygen follow-up](keygen-followup.md). |
| P2 — reused surface retained stale pixels | `app-shell/src/frame.rs::paint` cleared a surface only when it was resized, while the direct CPU renderer blends translucent primitives. Opening a file after the Welcome page therefore left Welcome pixels visible beneath translucent UI. The two-frame regression fails with the old code (`/tmp/drin-engineering-review/render-before.log`) and passes after the fix (`render-after.log`). | `prepare_surface` clears the existing surface before every frame that is actually rendered; identical-frame hash skips still avoid a repaint. This adds a bounded framebuffer fill and no allocation. Native inspection confirmed the original artifact and its removal after the fix; the final matrix passed. See [framebuffer follow-up](render-surface-followup.md). |

### Structural-risk item

Markdown preview parsing/rendering (`app-ui/src/preview/markdown.rs`) previously built recursive quote/list trees without
a structural bound. The current parser caps block nesting at 64 and uses iterative depth accounting, including malformed
boundaries. The corrected focused tests assert maximum depth rather than requiring a single Notice block. The older
`markdown-depth-final.log` records a pre-correction assertion and is historical. No measured stack-abort reproduction
was obtained, so this remains a structural-risk mitigation, not a demonstrated stack-exhaustion exploit.

### Fixture and evidence defects

The Base64 decode fixture encoded `Hello, Drin!` while expecting `Hello, Drin!`; the encoded input was corrected.
This was a test-fixture defect, not an application decoder defect. Earlier detached fuzz wrappers left stale `.exit`
markers; final retained terminal `Done` summaries are authoritative. No actual paired native baseline binary was found,
so none is claimed. The NDJSON comparison is valid because both old and streaming paths ran in the same binary.

## Coverage ledger

| Area | Execution paths and evidence | Remaining gap |
|---|---|---|
| Lifecycle/recovery | `app::restore`, frame loop, journal, open/save jobs, session/settings; serial workspace/app-io suites and recovery/save regressions pass. | Native crash/power-loss recovery, simultaneous independent processes, and broader injected close failures. Forty scratch native processes closed cleanly. |
| Files/persistence | Atomic write/read, stamps, private store, recovery, save continuation; app-io unit/integration tests and fault seams pass. | Parent-chain races, post-rename directory durability, worker creation failure, platform metadata policy. |
| Editing/search/IME | Rope `Buffer`/`Document`/`Searcher`, parallel search, scoped selection, snippets, large-editor IME; differential, memory, focused action and IME tests pass. | Full Unicode/grapheme parity, native IME composition, cancellation latency and aggregate memory. |
| Formats/previews | Registry, streaming JSON/CSV/NDJSON, all eleven formatter sinks, Markdown depth, preview cache; sink/error/atomic and focused preview tests pass. | Every malformed semantic matrix, all threshold cases, measured stack-abort reproduction. |
| Workspace | Tree traversal, bounded reads, FIFO substitution, 100/10,000-file search, caps and Unicode positions; focused workspace suite passes. | Parent-directory race closure, hard cancellation guarantee, and repeated large-workspace native responsiveness. |
| UI/rendering | Menus/panels/settings/i18n, frame scheduling, large view, usage polling; headless dev-tools tests and the reused-surface regression pass. Five-run ordinary-release X11/Xwayland probes cover empty, small, large, long-line, lazy-session, multi-window, background-large, and extension-enabled cases; all mapped windows closed cleanly. | The probes were background/unfocused; window-map time is not first-paint/document-ready time, and the close metric includes a deliberate 0.3 s harness sleep, so neither is a startup/shutdown latency claim. Native scroll/wrap/zoom/IME/texture behavior and Windows/macOS runtime remain unverified. |
| Extensions/plugins | Package/import/slot/install/update/rollback, providers, legacy ABI, SDK/extkit/MCP; lifecycle/provider/sandbox/fuzz and focused contract tests pass. | Full disk-fault/concurrent lifecycle matrix, live policy reload, full-app reachability, native platform behavior. |
| Architecture/tooling/security | Policy, cargo-deny, dependency/features, fuzz targets, foundational llvm-cov, benchmark harness; cargo-deny and four fuzz campaigns pass. | Managed security scan is blocked by permission profile; no full-app coverage/security proof or unused-code audit. |

## Current verification status

Final verification passed: formatting, default/all-feature Clippy, built-in-only check, **922 workspace tests
(0 failed, 9 ignored)**, all nine release ignored guards, corrected opsbench 1/10/50, rssbench 40 --trim, extkit,
executable/declarative examples, cargo-deny and final Windows/macOS cross-compilation. Four seeded 901-second fuzz
campaigns and foundational coverage passed earlier; late shell changes do not extend those into native platform proof.
Forty post-fix X11 probes and twenty corrected alternating before/after framebuffer probes exited cleanly. The
post-fix image was inspected and stale Welcome pixels are gone. No idle RAM/CPU saving is established; full ranges
and the small clear-time cost are in [PERF](../PERF.md). An initial tmpfs-executable comparison was excluded.

The ordinary release (developer hooks disabled) is installed with matching target/installed SHA-256. Running user
Drin processes were not restarted. The managed security worker remains blocked before discovery by its required
managed filesystem permission profile: **zero audits ran**. Native Windows/macOS execution and the coverage gaps
above remain unverified. Evidence and compact snapshots are retained at
`/home/et/.local/state/drin-reviews/2026-11-27-01a21baf`.

Fresh foundational coverage completed with exit 0; exact percentages and raw artifacts are in [tooling follow-up](tooling-followup.md).
The app-io result reflects the final report with integration-test-only lines excluded. No settings/session schema or host/guest ABI changes were introduced. One existing Softbuffer backend feature and its already-locked dependency edge were enabled; package sets and versions are unchanged. `Runtime::result_generation` is an additive Rust accessor that excludes idle-unload-only view changes. The public Rust legacy-reader migration is
intentional and documented in [legacy follow-up](legacy-followup.md).

## Historical checkpoint appendix

The original baseline serial workspace result was 849 passed/8 ignored; a later post-change checkpoint was 851 passed/8
ignored, with the release ignored suite at 8 passed. These are historical checkpoints, not final current-state results.
Those historical outcomes are superseded by the final matrix above. This review supports an isolated Linux beta;
a cross-platform stable-release assurance still requires native Windows/macOS save/recovery/IME/clipboard/window
checks, focused interaction performance, fault-injection expansion and the blocked managed scan. No publication or
commit was performed.
