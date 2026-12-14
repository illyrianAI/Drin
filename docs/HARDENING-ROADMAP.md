# Hardening implementation tracker

This tracker records completed changes and remaining acceptance criteria from the deep review. A phase is not
complete merely because some of its issues are fixed. The newer feature branch is not implicitly merged by this work.

## Phase 0 — Release safety and data integrity (in progress)

- [x] Isolate journals by running-instance lease, preserve abandoned and unknown records, stream encoded recovery writes.
- [x] Preserve recovery on abnormal shell exit; report unavailable journal storage and bounded startup recovery.
- [x] Recheck file identity/stamp before document commit; retain read stamps from the opened file.
- [x] Prevent Save As to the original file from bypassing confirmation; continue asynchronous save-all and close flows.
- [x] Apply exact confirmed folder matches using searched stamps, skip dirty open documents, report per-file results.
- [x] Preserve YAML and TOML formatting semantics; gate developer automation in ordinary builds.
- [x] Locked CI builds, cross-platform matrix, serial heap-sensitive tests and feature-variant checks.
- [x] Regular-file reads validate the opened handle; Unix nonblocking/no-controlling-terminal opens reuse the existing locked rustix dependency.
- [ ] Fully specified handle-safe writes and platform conflict/durability/metadata policies.
- [x] Active-first lazy session restoration with explicit unloaded paths, and initial admission limits across windows.
- [x] Budgeted direct text/paste, line and replace commands, reload admission, bounded recovery and background format/preview jobs.
- [ ] Complete aggregate resource enforcement on every mutation and end-to-end save/close failure injection.
- [ ] Review feature-branch hot exit, legacy encoding recovery, XML and plugin-only behavior before merging.
- [ ] Confirm dependency advisory gates and native desktop smoke tests on Linux, Windows and macOS.

## Phase 1 — Bounded memory and responsiveness (in progress)

- [x] Correct undo/redo history accounting and cap bulk replacement work with atomic document application.
- [x] Account for changed and deleted rope chunks in both undo/redo budgets and O(1) document footprint estimates; reject over-budget replace and line operations before document mutation.
- [x] Exact full-document search semantics for ranges and navigation; retain fast windows for unambiguous literals.
- [x] Stream workspace traversal, bound directory listings/cache/drawing, run confirmed replacements on a cancellable worker.
- [x] Bound YAML estimates, nesting and copying; CSV record, column, cell and cumulative-preview allocations.
- [x] Release hidden/background preview models and Markdown viewer caches; report only current diagnostics.
- [x] Avoid repeated session snapshots after an unchanged check and schedule pending recovery work explicitly.
- [x] Bound live registered plugins, startup scan work and interactive operation output/fuel.
- [x] Cap physical render surfaces and acknowledge texture deltas on skipped/error frames.
- [x] File open and active-first session loads use one cancellable background loader across windows, with admission rechecks before installing loaded documents.
- [x] Disk reloads share the loader and preserve stable tab identity; admission failure, changed revisions, and an explicit Keep mine decision cannot silently replace the live buffer.
- [x] Journal writes use bounded background batches of immutable rope snapshots; completion acknowledges only exact revisions.
- [x] Background formatting with bounded output, shared open/format worker admission and revision-bound result application.
- [x] Promote small editors before laying out a large direct paste; move owned input payloads without duplicating them, and reject text/paste that exceeds the current edit admission or per-insertion limit.
- [x] Background atomic saves use immutable rope snapshots without copying history; per-window continuations close only after a current revision has been saved, with saves serialized across windows.
- [x] Larger structured preview models are built on one debounced background worker, with bounded input, current-revision application and no hidden-tab retention.
- [ ] Shared aggregate resource service and robust cancellation inside long searches.
- [x] Incremental UTF-8/UTF-16 decoding directly into rope for file open and reload.
- [x] Huge-file read-only viewer with bounded 8 KiB text/hex pages, byte navigation, explicit refresh and fallback on editable memory admission failure.
- [x] Live log follow reads only the final 8 KiB on changes, including truncation and rotation, and polls less frequently when unfocused.
- [ ] Measured multi-window aggregate memory.

## Phase 2 — Unified editor and product correctness (not complete)

- [x] Indexed horizontal slices for long lines, with bounded layout and reachable end-of-line selection.
- [ ] Finish Unicode/grapheme, measured tab stops, IME, wrapping and selection parity (long-line tabs use a single visible glyph for now).
- [x] Shared opt-in smart typing rules for both editors, without reordering mixed input batches.
- [ ] Unified edit transaction path, incrementally maintained syntax and folding metadata.
- [ ] Remove the small-document text mirror only after parity; consolidate duplicated command paths and shared document identity.
- [ ] Accessibility, reference-render equivalence, physical surface and texture lifecycle across real OS windows.

## Phase 3 — Native features and dependency minimization (in progress)

- [x] Reference-counted owned plugin registry; duplicate registration is atomic, live runtime registrations are capped.
- [x] Optional developer tools and a built-in-only application build without the WASM host; ordinary builds retain plugins.
- [x] Immediate revocation and an approval (install consent) UI: installable, signed, hash-pinned extensions with an
  admin policy (see [extensions/roadmap.md](extensions/roadmap.md), phases 0–1).
- [x] Optional completion/spelling interfaces with cumulative budgets (extension phase 3).
- [x] Port bounded duplicate/move/delete/join/indent/comment/sort/deduplicate/trim line commands from feature/editor-batch.
- [x] Port JSON Lines and TSV using existing streaming JSON and bounded delimited-table engines.
- [x] Port bounded JSONC preview/validation, preserving comment source verbatim and not claiming JSON5 support.
- [x] Port explicit JSON key sorting with 1 MiB and node/depth budgets, preserving raw scalar/key lexemes and refusing duplicate decoded keys before any document mutation.
- [x] Port basic INI inspection without modifying config source or claiming other dialects.
- [x] Port comparison against disk/next tab, verifying unchanged line ranges exactly and bounding input, work and report size.
- [x] Native position navigation (line:column and normalized UTF-8 byte offsets) bound to the originating tab, plus bounded matching-bracket navigation.
- [ ] Native bookmarks, advanced selections, outline/folding, completion and encoding tools.
- [ ] Finish the dead-code/DRY and dependency audit, preserving established parsers and OS interfaces where safer.

## Phase 4 — Release and maintenance (not complete)

- [x] Desktop CI smoke for window startup, formatting, saving, crash recovery and first-use OS clipboard.
  The Linux job also drives native tab drag, window transfer and single-instance forwarding under Xvfb.
- [x] CI artifacts record ordinary release bytes, developer-build idle RSS and headless editor input timing per platform.
- [ ] Dev-only fuzzing, failure injection, long-running soak tests and platform smoke tests.
- [ ] Reproducible resource baselines and release gates; advisory audits, SBOM, signing and update/recovery documentation.
- [ ] Confirm all acceptance criteria on actual supported platforms before claiming release readiness.

See [PERF.md](PERF.md) for measured resource data and [SECURITY.md](SECURITY.md) for current defensive limits and residual risks.

### Verification of the November 25, 2026 checkpoint

- Linux: 564 workspace tests passed in serial mode, with no failures. Two Unix-socket fixture tests were excluded
  because the execution environment denies socket creation; they remain enabled in normal CI. The three ignored
  timing guards and the 144 MiB editable-file integration test were run separately in release mode and all passed
  (568 tests executed successfully in total).
- `cargo fmt --all --check`, workspace-wide Clippy with all features and warnings denied, and the built-in-only
  `cargo check` passed. The release application built and was installed in the execution environment.
- These results do not establish Windows/macOS smoke-test results or a live Linux desktop session. Native UI and
  cross-platform filesystem behavior remain acceptance criteria.
