# Final verification — 2026-11-27

Status: required local verification, post-fix native inspection, and paired resource follow-up completed.
External/platform gaps are explicit below.

The final serial workspace run (`x11-workspace.log`) completed with **922 passed, 0 failed, 9 ignored**.
Formatting, default/all-feature Clippy, and the built-in-only check passed again. The 29 focused extension tests
include lifecycle/revision controls, bounded worker execution, and rendered panels. Exact commands and exit statuses
are retained in the final matrix JSON files; earlier failed checkpoints are not substituted for final outcomes.

The post-render-fix release ignored suite passed all nine tests. Corrected opsbench sizes 1/10/50, rssbench 40 --trim,
ordinary release build/install and cargo-deny all passed. Target and installed binary SHA-256 match
`41ba141de45e8f9325e75ffd48f055ea15004f1716e380e33663bb9275b8dda2`.
The executable examples' native tests/release-WASM builds and actual base64/tasks/wordtools sandbox cases passed.
Data-only paper-theme/sql-language package checks and highlighting passed. Source artifact selection now names the
current `drin_*` modules explicitly; retained `drin_*` modules are not silently selected or skipped.

All four fuzz campaigns completed 901 seconds with exit 0 and no crash artifact or sanitizer finding. Cargo-deny
advisories/bans/licenses/sources and locked fuzz-target compilation passed. Foundational llvm-cov completed; it covers
four libraries and includes in-source test code, not the full application. See [tooling](tooling-followup.md).

The managed security scan could not launch: its worker requires a managed filesystem permission profile. Setup
validated the project limits (8 audits / 2 hours / 4 no-new / 3 consecutive errors), but **zero audits ran**. No permission
bypass was attempted. Cross-target Windows/macOS compilation passed again on the final source; this is compile evidence
only, and native platform behavior still requires native runners.

Linux native scratch-file format/minify/undo/redo/save checks previously preserved exact UTF-8, UTF-8 BOM, UTF-16LE,
and UTF-16BE/CRLF bytes. Their elapsed script durations are not startup or operation performance measurements.
Current ordinary-release X11/Xwayland probes completed 40 runs across eight cases (empty, small, large, long-line,
background-large, lazy-session, multi-window, and extension-enabled). Every expected window mapped and every process
exited cleanly; measurements were intentionally background/unfocused. Window-map time is an OS mapping observation,
not first paint or document readiness. The close value includes a deliberate 0.3 s harness sleep and is not a
shutdown-latency measurement. No matched pre-review native binary exists, so these are current characterization values,
not before/after improvements. Original user settings, documents and running Drin processes were not used or terminated.

The native rendering defect was reproduced by visual inspection of the large-file screenshot and by the two-frame
reused-surface regression: the old code failed (`/tmp/drin-engineering-review/render-before.log`), while the fixed
code passed (`render-after.log`). The fix clears the existing framebuffer before each non-skipped render. Its
ordinary release install, complete matrix, and forty post-fix native probes passed. The large-file screenshot
was inspected: the old Welcome pixels are absent. A follow-up paired RSS investigation is recorded separately. Compact evidence is archived at
`/home/et/.local/state/drin-reviews/2026-11-27-01a21baf`.

Resource-label limitation: `window/ui_frame.rs` schedules five-second status-bar polling only while focused. An
unfocused window can retain an old resource label (the large-file screenshot still shows its startup sample).
The independent `/proc` measurements are authoritative for these background probes. CPU values are one-core
shares; divide by eight logical CPUs for this machine's total-capacity share. With 100 Hz ticks and five-second
samples, one tick is about 0.2 percentage points of one core; tiny CPU differences are not evidence of improvement.

The corrected same-filesystem memory follow-up completed twenty alternating runs, all exit 0. Anonymous-memory
ranges overlap and shared-memory PSS matches; file-backed residency/accounting varies. Neither idle RAM savings nor
idle CPU improvement is established. See PERF and `native-clear-paired{,-summary}.json` for exact ranges.

Release assessment: a Linux beta is supportable with these disclosed limitations. This is not cross-platform stable
release sign-off. Native Windows/macOS runtime checks, foreground interaction performance, power-loss/directory
sync semantics, aggregate memory admission, broader storage/lifecycle fault matrices and the managed scan remain.

Cleanup: the final review-only build cache and comparison-binary staging directory were removed after verification,
recovering another 1,949,196,288 bytes. Together with the earlier cleanup this review recovered 13,171,093,504 bytes.
Filesystem available space was 76,097,519,616 bytes at final cleanup; additional changes in free space came from
outside this review and are not credited to it. The ordinary release remains installed. Before/final executables,
source snapshots, hashes, seed archive and logs are retained privately outside the repository. Exact cleanup paths
are in `final-cleanup.json`; deleted caches are reproducible build outputs, not user text/settings.
