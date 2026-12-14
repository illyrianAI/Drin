# AGENTS.md — working on Drin

Drin is an ultra-lightweight, CPU-only Rust text editor for Linux/Windows/macOS/Android (~0% idle CPU, ~20 MiB idle RSS, 0 GPU/VRAM, ~5 ms CPU frame time, ~12.7 MB binary) built around zero-trust security, Drin Pro UI/UX craft, live previews/formatters (JSON, Markdown, TOML, YAML, HTML, CSV), and a WebAssembly extension sandbox.

## Priorities (higher wins on conflict)
1. **Security, zero trust.** Every input is hostile (files, clipboard, dropped paths, settings/session JSON, folder contents, plugin output, Android SAF streams). No network, no general process spawning, no telemetry.
2. **Stability.** Never lose user text. Never panic on bad input. Write user files only on explicit save, always atomically.
3. **Performance & minimal compute footprint.** Zero GPU/VRAM, ~0% idle CPU, ~20 MiB idle RSS / ~3.8 MiB anon PSS, ~12.7 MB binary, ~5 ms CPU frame time, 1 idle thread, O(1)/O(log n)/streaming hot paths, and zero persistent idle worker pools. Measure before & after in `docs/PERF.md`.
4. **Crisp, frictionless UI/UX ("Drin Pro").** Calm, dense IDE chrome, zero animations, instant keyboard-first responsiveness, never block the UI thread, bundled Inter + JetBrains Mono with zero missing glyphs, and predictable non-destructive UX across desktop & Android.
5. **Extensibility.** New formats, languages, prediction, and spelling belong in sandboxed plugins unless core-justified.

## Execution discipline (anti-loop & token efficiency)
* **Strict scope lock:** Edit only files required by the request. Never refactor unrelated code, chase pre-existing dirty git changes, or add unrequested features, docs, or benchmarks. Never run `cargo build --release` (slow LTO + `codegen-units = 1`), `opsbench`/`rssbench`, smoke scripts, or `~/.local/bin/drin` install unless performance, rendering, packaging, or release is in scope or requested.
* **2-strike circuit breaker:** If the same command, test, or fix fails twice without narrowing the root cause, stop retrying variations — diagnose from the exact error or report the blocker and options to the user. Never re-run an already-passing check or revisit a completed step unless its input files changed.
* **Targeted search & read budget:** Scope searches to the owning crate (`crates/<crate>/src`), not repo root. Skip `vendor/`, `Cargo.lock`, `docs/SBOM.txt`, `docs/review/`, `docs/perf-data/`, and `target/` unless directly relevant. Read targeted line ranges on large files (`docs/PERF.md`, `crates/policy/tests/policy.rs`, large UI files) instead of dumping them whole.
* **Lean delegation:** Handle localized 1–3 file tasks directly without subagents. When using Planner → Workers → Verifier, assign disjoint files and one owner per build/test check so checks are never duplicated.

## Crate map (dependency direction: top → bottom, never reverse)
| Crate | Role | GUI? |
|---|---|---|
| `app` (`-p drin`) | Desktop `main.rs` only | – |
| `app-android` (`-p drin-android`) | Android `NativeActivity` launcher (`android_main` only; SAF picker/import lives in `crates/app-ui/src/dialog/android.rs` → `app-io::import`) | – |
| `app-ui` | egui front-end: tabs, panels, windows, commands, crash journal, i18n | yes |
| `native-dnd` | Bounded native DND transport; audited Wayland/Win32 FFI only | no |
| `terminal` | Opt-in built-in terminal (`drin.terminal`): VT100/xterm emulator + audited ConPTY/Unix PTY FFI | no |
| `app-shell` | Native windows: winit + softbuffer + CPU rasteriser, one egui context/window | yes |
| `softrender` | Vendored CPU rasteriser for egui (`unsafe` forbidden) | – |
| `extensions` | Extension manifest, trust (SHA-256 pinning, Ed25519), policy, lifecycle, source-control pinning | no |
| `git-companion` | Isolated Git companion (`drin-git`) + Linux `bwrap` sandbox & desktop portable adapter | no |
| `plugin-host` | WASM sandbox: `.dpx` walker, ABI 1/2, permission-gated `drin.*` imports, `ExtensionSlot` | no |
| `policy` | Tests only: enforces no-network, `unsafe` allowlist, no-spawn, `app_io::files`, SBOM | – |
| `workspace` | Folder tree, find/replace across files | no |
| `doc-codecs` | Pure-Rust bomb-bounded binary document codecs (DOCX/ODT/RTF/XLSX, PDF; `office`/`pdf` features) shared with WASM extensions | no |
| `formats` | Built-in text formats (`json`, `markdown`, `toml`, `yaml`, `html`, `csv`, `ini`, `jsonc`, `ndjson`, `plain`) & built-in syntax highlighters | no |
| `formats-core` | `Format` trait, `Preview` model, `Diagnostic`, declarative grammars, languages, and format registry (zero heavy parser deps) | no |
| `app-io` | Atomic file I/O, change stamps, settings, session, single-instance lease/mailbox | no |
| `editor-core` | Rope `Buffer`, `Document`, history, `Searcher`, encodings, editing ops | no |
| `memtrim` | Single `malloc_trim` FFI call | no |
| `perfkit`, `opsbench`, `rssbench` | Allocator counters and heap/RSS benchmarks | no |
| `extkit` | Offline extension CLI (`new`/`pack`/`check`/`inspect`/`keygen`/`sign`/`run`/`test`) | no |
| `drin-mcp` | Offline stdio MCP server (no network, never linked into Drin) | no |
| `sdk/drin-ext` | Guest-side WASM SDK (compiled to `wasm32`, zero external dependencies, never linked into Drin) | no |

Keep `editor-core`, `formats`, `app-io`, and `workspace` GUI-free and unit-testable.

## Performance & low-compute invariants
* **Zero idle CPU / zero unnecessary wakeups:** No caret-blink timers, no animations, no repaint-triggering background polls, no persistent idle thread pools. Windows must settle to idle (`crates/app-ui/src/idle_tests.rs`, `crates/app-shell/src/schedule.rs::Governor`, `crates/app-shell/src/ime.rs::drop_idle_preedits`). Background windows do not wake for status readouts; file polling is 2 s focused / 10 s unfocused; `/proc` polling is 5 s (toggleable).
* **Never block the UI thread:** File open/reload, save, formatting, large previews, workspace search/replace, crash journal batches, Android SAF imports, and WASM extensions run on bounded, cancellable background workers and apply only to matching document revisions.
* **No whole-text copies & virtualize everything:** Use rope `Buffer`/streaming (`write_to`, `format_to`, `replace_with`) and `Searcher`. Above `LARGE_FILE_BYTES` (`48 KiB`), edit/highlight/wrap only visible lines (`crates/app-ui/src/large_view.rs`); virtualize structured preview trees (visible + 1 row), lazy viewport Markdown blocks, `ext_log` (`show_rows`), and 8 KiB paged read-only huge-file inspection. Typing, caret moves, scrolling, and pointer motion must reuse cached layouts (`crates/app-ui/src/frame_tests.rs`).
* **Reclaim memory & bound state:** Drop hidden/background tab layouts and preview caches (`crates/app-ui/src/window/tab_memory_tests.rs`), clear closed-tab egui widget state (`editor_view::forget_widget_state`), reset the font atlas on zoom (`theme::reset_font_atlas`), trim glibc heap after heavy ops via `memtrim`, and enforce surface (16 Mi px/window) and document admission (512 MiB) caps.
* **Workload-adaptive multi-CPU:** Scale parallel heavy ops via `std::thread::scope` (`(work / unit).clamp(1, available_parallelism())` — zero idle threads, zero `unsafe`, zero new crates) while serializing buffers > 256 KiB.

## UI/UX invariants (Drin Pro)
* **Theme-first styling (zero hardcoded colors):** All chrome, panels, badges, banners, and miniature theme cards must read from the 9-slot `Palette` (`crates/app-ui/src/theme.rs`) so built-in Dark/Light and extension `.dpx` themes stay consistent and legible with no ad-hoc RGB literals. Flat fills, 1 px borders, 3 px radius, one popup shadow, **zero animations**. Paint icons with egui's painter (never an icon font). Never emit glyphs absent from bundled Inter / JetBrains Mono (`font_tests` enforces this).
* **Keyboard-first & cohesive controls:** Single command table (`crates/app-ui/src/commands.rs::ALL`) + rebindable chords (`crates/app-ui/src/keybindings.rs`), Command Palette keycap chips, two-pane searchable Settings with live miniature theme cards, floating zoom-aware Find/Replace with match position (`"3 of 12"`), one banner style (`notice`), one toast style (`toast`), clear modal roles (`primary`/`plain`/`destructive`), and `PageTab` non-document pages kept out of session/journal.
* **Multi-OS native feel (Linux, Windows, macOS, Android):** Native shortcut labels (`Ctrl` vs `⌘` via `crates/app-ui/src/keybindings.rs`), native OS config/data locations and path encodings (non-UTF-8 Unix, Windows UTF-16), platform-appropriate dialogs (in-house Linux places dialog, native `rfd` on Windows/macOS, Android SAF picker off UI threads), Wayland/X11/Win32/AppKit DND & clipboard behavior, DPI/zoom scaling, system display language & RTL (`vendor/egui-0.37`), and Android phone ergonomics (`Back to editor`, `Exit focus mode`).
* **Predictable, non-destructive & honest error UX:** Never silently downgrade normal Open to Read-Only on budget errors; never clobber unsaved edits on external change (`Reload` / `Keep mine` banner); never duplicate tabs for already-open files; preserve unsaved text, undo history, selection, bookmarks, and scroll across tab-window transfers (tab-only 50% opacity preview, `Esc` cancels). User-facing errors must be short, actionable, and honest (never raw Rust `Debug` dumps or silent failures), preserving user text and offering safe recovery.

## Code craft, modularity & dependency minimalism
* **Built-in over external crates:** Prefer small, tested in-house Rust (`std`) over importing a crate whenever practical. Never add a dependency for trivial logic or one that pulls a heavy transitive tree; every new crate must justify its security surface, binary size, and compile time (respecting the `< 300` external / `< 325` total `Cargo.lock` budget and retired-crates list in `crates/policy`).
* **Less code, YAGNI, DRY, no code smells:** Write the smallest clear solution for the actual requirement — no speculative abstractions, dead flags, unused helpers, copy-pasted logic, or deep nesting. Prefer deleting or simplifying code over layering workarounds. One source of truth per concept (`crates/app-ui/src/commands.rs::ALL`, `crates/formats/src/registry.rs`, `crates/app-ui/src/app/preferences.rs`, `Searcher`, `app_io::files::write_atomic_with`).
* **No god files — clean modularity (easy to add, edit, delete):** Keep files focused on one responsibility (`< ~300 lines`) with narrow module boundaries and minimal cross-file coupling so any format, panel, command, or platform adapter is easy to add, edit, or delete. Gate optional subsystems cleanly (`plugins`, `dev-tools`, `cfg(target_os = ...)`).
* **Clean deletion:** When removing or replacing a feature, remove its dead code, unused `Cargo.toml` deps (updating `docs/SBOM.txt`), obsolete `docs/extensions/locale-keys.json` entries, and stale docs in the same change.
* **Active development (no backwards-compatibility tax):** Drin is in active development — do not add compatibility shims, preserve legacy ABIs/schemas, or maintain dual-version paths unless explicitly requested. Prefer clean breaking upgrades, updating all in-repo callers, SDKs, examples, tests, and docs in lockstep and deleting superseded code cleanly (while always preserving user document text and safe recovery).

## Non-negotiable guardrails (enforced by `crates/policy` & clippy)
* **No network / no general process spawning / no telemetry.** Reviewed exceptions:
  * Linux Git companion (`crates/git-companion/src/process.rs`) launching `drin-git` inside `bwrap`.
  * Opt-in built-in terminal (`drin.terminal`, disabled by default, blocked by `--safe-mode` and admin policy): `crates/terminal/src/pty/windows_ffi.rs` (ConPTY) and `crates/terminal/src/pty/unix_ffi.rs` (Unix PTY). Keep `crates/policy` in sync.
* **`unsafe` is forbidden** (`unsafe_code = "forbid"` workspace-wide; `native-dnd`, `terminal`, and `app-android` use `"deny"`) except:
  * `memtrim` (one `malloc_trim` FFI call)
  * `crates/native-dnd/src/wayland/ffi.rs` (3 blocks, 3 `// SAFETY:` comments) and `crates/native-dnd/src/windows_ffi.rs` (3 blocks, 2 `// SAFETY:` comments)
  * `crates/terminal/src/pty/windows_ffi.rs` (11 blocks, 12 `// SAFETY:` comments) and `crates/terminal/src/pty/unix_ffi.rs` (3 blocks, 3 `// SAFETY:` comments)
  * `crates/app-android/src/lib.rs` (one `#[unsafe(no_mangle)]` on `android_main`, safe body)
  * `sdk/drin-ext/src/ffi.rs` (`wasm32` only, guest imports)
* **No panics in product code:** No `unwrap`, `expect`, `panic!`, or unchecked indexing on user data; return typed `thiserror` errors.
* **File writes:** Product code writes files only via `app_io::files` (`files::write_atomic_with`), except approved Git companion metadata updates.
* **Rendering & dialogs:** CPU-only (never reintroduce `eframe`/`wgpu`/`glow` or `syntect`). `crates/app-shell/Cargo.toml` must keep matching `x11` and `wayland` features on both `winit` and `softbuffer`. Never add `rfd` on Linux (it spawns `zenity`); Linux uses `crates/app-ui/src/dialog`.
* **Extensions:** Never run guest code on the UI thread (`ExtensionSlot` refuses), never write files, apply results only to the matching document revision as one undo step.
* **Windows & recovery:** Acquire `crates/app-io/src/instance` OS lease before loading session/recovery; private bounded mailbox only; recovery keys are document UIDs (never window IDs); closing the first window must not quit surviving windows (`docs/WINDOWS.md`).
* **Dependencies & SBOM:** `crates/policy` enforces `< 300` external crates.io packages (`< 325` total) in `Cargo.lock`, crates.io-only sources (no `git+`), and a banned/retired crates list (`crates/policy/tests/policy.rs`). After changing `Cargo.lock`, update `docs/SBOM.txt` via `DRIN_UPDATE_SBOM=1 cargo test -p policy sbom`.
* **Testing:** Every public function/option has a unit test; standalone `tests.rs` and `*_tests.rs` files MUST be declared directly after `#[cfg(test)]` (`test_files_are_only_compiled_for_tests` in `crates/policy`); memory-sensitive tests hold `perfkit::serial()`; run workspace tests with `--test-threads=1`.

## Tiered verification (iterate fast, verify once)
* **Tier 0 (docs / markdown / skills only):** Path/link check + affected doc-contract test only (skip `cargo clippy` and full workspace tests).
* **Tier 1 (during coding iteration):** Narrowest crate/test filter only (`cargo check --locked -p <crate>`, `cargo test --locked -p <crate> <filter> -- --test-threads=1`).
* **Tier 2 (run ONCE before declaring Rust edits done):**
  * Isolated single-crate internal edit: `cargo fmt --all --check`, `cargo clippy --locked -p <crate> --all-targets -- -D warnings`, `cargo test --locked -p <crate> -- --test-threads=1`.
  * Cross-crate, shared-API, or policy-affecting edit: `cargo fmt --all --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace -- --test-threads=1`.
* **Tier 3 (only when perf, rendering, extensions, packaging, or release is in scope):** Load `.agents/skills/drin-verify-release` (LTO `--release`, `--ignored`, `opsbench`/`rssbench`, smoke scripts, local install).

## Quick "How to add" map
* **Format:** New module in `crates/formats/src/` implementing `Format`, register in `crates/formats/src/registry.rs`, add valid/invalid/error-pos/limit tests.
* **Built-in command:** Entry in `crates/app-ui/src/commands.rs::ALL` + arm in `crates/app-ui/src/window/apply.rs` + document kebab-case id in `docs/extensions/manifest.md` (checked by `ids_are_kebab_case_unique_documented_and_round_trip`).
* **Syntax language:** Tokenizer in `crates/formats/src/syntax.rs` and mapping in `crates/app-ui/src/highlight.rs::language_for` / `CODE_EXTENSIONS`.
* **Android build:** `packaging/android/build-apk.sh`; smoke-test native startup, background/resume, and unsaved recovery on emulator/device.

## Multi-agent workflow (Planner → Workers → Verifier)
* **Planner:** Defines scope, invariants, exact file ownership, and acceptance criteria before edits begin.
* **Workers:** Execute disjoint-file edits in parallel with concrete outcomes and constraints; never duplicate checks owned by another worker or the Verifier.
* **Verifier:** Independently runs the matching Tier 2/3 verification gate (using `.agents/skills/drin-verify-release` for Tier 3) and reports exact commands run, affected paths, failures, or gaps before sign-off.

## Specialized skills & reference docs (load on demand)
* `.agents/skills/drin-verify-release` — Full CI-parity checks, timing guards, desktop/Git smoke scripts, SBOM, and local release install.
* `.agents/skills/drin-extensions` — `extkit`, WASM ABI v1 contributions, data-only packs, and Git `bwrap` sandbox testing.
* `.agents/skills/drin-ui-i18n` — Drin Pro tokens, panels/PageTabs, bundled font glyph tests, `i18n`/RTL packs, preview/Find invariants, headless UI & `DRIN_TEST_PNG` review.
* `.agents/skills/drin-perf-bench` — `opsbench`/`rssbench`, idle-CPU/frame/memory tests, multi-CPU/streaming rules, and `dev-tools` profiling hooks.
* `.agents/skills/drin-docs-wiki` — Docs/code-wiki authoring, change-to-doc sync matrix, rustdoc, and test-enforced doc contracts.
* Key docs: `docs/SECURITY.md`, `docs/PERF.md`, `docs/WINDOWS.md`, `docs/HARDENING-ROADMAP.md`, `docs/extensions/`.
