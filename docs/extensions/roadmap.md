# Extension roadmap

Order of priorities, as everywhere in Drin: security, stability, footprint, extensibility. Every phase ships with
tests, documentation and re-measured numbers in [../PERF.md](../PERF.md).

## Phase 0: groundwork (done)

* Each loaded extension owns its own wasmi `Engine`. wasmi's compiled-code map is append-only and only freed when the
  engine is dropped, so a per-extension engine (rather than one shared engine) is what lets an unload actually return
  memory.
* `ExtensionSlot`: lazy load, idle unload after five minutes, immediate revocation, `catch_unwind`, and a refusal to
  run on the UI thread.
* Sandboxed formats validate and preview on background threads only (previously `validate` could run on the UI thread).
* A tab whose format was revoked falls back to automatic detection.

## Phase 1: installable extensions (done)

`.dpx` packages, ABI v1, manifest, install/update/rollback/uninstall, consent dialog, Ed25519 signatures with hash
pinning, admin policy, Extensions panel with log and metrics, developer mode with automatic reload, safe mode,
`drin-ext` SDK, `extkit` CLI, and two examples (`base64`, `tasks`). Measured: 3 KiB per installed but unused
extension, 0.7 ms start-up with 32 installed, 1.3 ms first use of a 40 KiB module, 1.6 µs per call, and nothing left
behind after an idle unload (`crates/extensions/tests/budgets.rs`).

## Phase 2: declarative contributions (done)

Data-only packages (no code at all), themes (View → Theme, contrast-checked, fallback when removed), languages with
grammars on the linear-time regex engine (64 KiB highlighted in 3.3 ms) and line-comment tokens, snippets with
placeholders in the palette, keymaps for built-in commands (`format-doc`, …), `extkit pack --data-only` and
`extkit highlight`, and two data-only examples (`paper-theme`, `sql-language`). The original plan follows.

### Plan

* **Themes**: colour tokens for `theme::Palette`, validated (all tokens present, contrast checked).
* **Grammars**: a native, bounded line-state rule engine in `formats::syntax` using the linear-time `regex-cursor` crate.
  Caps on rules, states, pattern size and scanned line length. It works with per-visible-line highlighting in the rope
  editor, giving syntax colours for languages Drin does not know.
* **Snippets, keymaps, language configuration** (comment tokens and bracket pairs, replacing the hard-coded
  `comment_prefix`).

## Phase 3: interactive providers (done)

Completion popup, spell checking with underlines and suggestions, status-bar text and the Outline tab, all on workers
with rolling per-extension CPU budgets (a provider over budget is refused, not disabled). Example `wordtools` uses all
four. Measured: a status call over 250 KB takes 5 ms (10.7 M fuel), an outline 1.3 ms, 180 misspelled words 7 ms
(32 M fuel), a completion call 4 µs of host overhead. The original plan follows.

### Plan

Completion popup, batched spell checking of the visible range, status-bar items and an outline, with cumulative
per-second CPU budgets so typing latency is unaffected. A problems list shows every diagnostic, not just the first.

## Phase 4: moving built-in parsers into the sandbox (measurement-gated; INI measured: stays native)

The INI pilot (`examples/extensions/ini-pilot`, a wrapper over the same `formats::ini` code) failed the gate:

| INI document | Native | Sandboxed | Ratio |
|---|---|---|---|
| format, 64 KB | 0.63 ms | 10.1 ms | 16× |
| preview, 64 KB | 0.45 ms | 10.5 ms | 23× |
| format, 240 KB | 2.7 ms | 24 ms (81 M fuel) | 9× |
| preview, 240 KB | 2.0 ms | **out of CPU budget** (over 100 M fuel) | – |

The sandbox is an interpreter, so 9–23× is expected. The absolute times are small, but the preview near INI's own size
limit exhausts the call budget (which would switch the extension off), and the gate is ≤ 5×. INI therefore **stays
native**. TOML, YAML and HTML do more work per byte than INI, so they would fail by more; they are not piloted. A
format that stays native can still be made disableable. The original plan follows.

### Plan

Wrapper crates compile the existing `formats` modules to WebAssembly, so each format keeps one implementation. INI is
the pilot, then TOML, YAML and HTML. A format moves only if, on 64 KB, 1 MB and 4 MB fixtures:

* format and preview take at most 5× the native time, and at most 1 s at 4 MB;
* peak memory stays within the PERF.md format budget plus the extension's memory cap;
* nothing runs on the UI thread.

A format that fails stays native and becomes disableable ("built-in" tier). The numbers are recorded in PERF.md
either way.

## Phase 5: enterprise and hardening (done)

Done: seeded mutation tests for packages and answer decoders (100,000 mutants in the long run), the
administrator-provisioned read-only extensions folder, a soak test (10,000 calls and 200 unload/reload cycles keep
108 KiB), crash attribution (the ids of extensions whose code is running are recorded in `inflight.json`; if Drin
dies meanwhile, the next start turns those extensions off and says so; provider calls are not recorded, to keep
the per-call cost at about 0.6 ms), `cargo-fuzz` targets in `fuzz/` (package, manifest, answers, grammar; they compile,
and running them needs nightly and `cargo-fuzz`), and an SBOM (`docs/SBOM.txt`, checked against `Cargo.lock` by a
policy test). The original plan follows.

### Plan

Done: seeded mutation tests for packages and answer decoders (100,000 mutants in the long run), the
administrator-provisioned read-only extensions folder, and a soak test (10,000 calls and 200 unload/reload cycles keep
108 KiB). Left: crash attribution (marking an in-flight call so the next start can offer to disable the extension),
coverage-guided fuzzing with `cargo-fuzz`, and an SBOM. The original
plan follows.

### Plan

* An admin-provisioned read-only extensions folder, and policy allow/block lists by publisher.
* Crash attribution: the journal marks an in-flight extension call, and the next start offers to disable that
  extension.
* Fuzz targets for the section walker, manifest, envelope and grammar engine.
* Soak tests (10 000 calls, unload/reload cycles), trap messages symbolised from the module's `name` section, and an
  SBOM.

## Budgets

| Measure | Budget |
|---|---|
| Installed, inactive extension | ≤ 50 KB resident memory |
| Startup with 32 installed extensions | ≤ 5 ms extra |
| Activating a 1 MB module | ≤ 50 ms |
| Empty command call overhead | ≤ 1 ms |
| After idle unload | resident memory back to the baseline |
