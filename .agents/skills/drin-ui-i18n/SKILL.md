---
name: drin-ui-i18n
description: >-
  Guides UI/UX design craft and changes in app-ui and app-shell: Drin Pro
  tokens, interaction ergonomics, layout/zoom responsiveness, panels and
  PageTabs, bundled font glyph checks, localization and RTL packs, preview/Find
  invariants, and headless idle/frame/PNG UI verification. Use when modifying
  crates/app-ui, crates/app-shell, vendor/egui-0.37, or locale packs.
---

# Drin UI/UX, Theming & Localization

## Drin Pro UX & interaction principles
* **Theme-first styling & visual restraint:** Read all colors from `Palette` (`crates/app-ui/src/theme.rs`, 9 slots) across built-in Dark/Light and extension `.dpx` themes — no hardcoded ad-hoc RGB values. Calm, dense IDE chrome: flat fills, 1 px lines, 3 px radius, one popup shadow, **zero animations**. Paint icons with egui's painter (never an icon font); use bundled Inter + JetBrains Mono with zero missing-glyph boxes.
* **Responsiveness & instant feedback:** Never block the UI thread; use a determinate progress bar for multi-file loads, inline match counts (`"3 of 12"`), painted diagnostic icon + count, multi-window cue (`"Window 2 of 3"`), and floating Find/Replace inputs/width that scale and wrap with editor zoom.
* **Keyboard-first & predictable flows:** Command Palette keycap chips, Settings Up/Down + live search + modified filter, `Esc` cancels drag/focus/modals, Ctrl/Cmd-click jump-to-source in indexed JSON/JSONC/JSONL previews, tab-only 50% opacity drag preview, and non-destructive conflict handling via `Reload` / `Keep mine`.
* **Honest, actionable error UX:** Show concise user-facing messages (never raw Rust `Debug` dumps or silent failures), preserve unsaved edits, and offer safe recovery.
* **Multi-OS native feel & cross-device ergonomics:**
  * *Linux:* In-house places dialog (no `rfd`/`zenity`), X11/Wayland DND & clipboard, `Ctrl` shortcut labels.
  * *Windows / macOS:* Native `rfd` dialogs, Win32/AppKit DND & clipboard, `Ctrl` vs `⌘` shortcut labels via `crates/app-ui/src/keybindings.rs`.
  * *Android:* Phone `Back to editor` & `Exit focus mode` buttons, SAF picker off both UI threads (`crates/app-ui/src/dialog/android.rs`), touch/insets.
  * *Everywhere:* DPI/zoom scaling, system display language, and RTL support (`vendor/egui-0.37`).

## Layout & component invariants
* **Panels & views (`crates/app-ui/src/panels/` & `window/`):** `menubar`, `activity`, `tabs_bar` (`PageTab`) + `doc_toolbar`, `statusbar`, `banner` (`notice` inline banner, `toast`), `modal` (primary/plain/destructive roles), `welcome` (centered float coordinates, `welcome::keycap`, shared menubar D badge; sole Welcome is non-closable), `file_tree`, `palette`, `extensions`, `ext_details`, `ext_log` (`show_rows`), `find_bar::show_floating`, `source_control`, `outline` (with filter box), `search_panel`, `window/settings/` (two-pane Settings tab, `rows::toggle`, miniature theme cards), `window/compare_view.rs` (only changed lines and context copied), `dialog/places.rs`, and `dialog/android.rs` (Android SAF picker).
* **Non-document pages (`window::Page`):** `Viewer` (`RO`), `Settings` (`SET`), `Welcome`, `ExtDetails` (`EXT`), and `GitDiff(u64)` (Linux + `plugins`) render via `PageTab` and are never `Tab`/`Document` (excluded from session restore and crash journal).
* **Closing last document:** Closes its window if another ready Drin window survives (and no pages/pending files/active ops remain); otherwise selects Welcome and hides/reuses the internal empty document.
* **Settings & shortcuts:** Keep preference writes in `crates/app-ui/src/app/preferences.rs`, editor scope resolution in `app-io::editor_settings`, shortcuts/labels in `crates/app-ui/src/keybindings.rs`.
* **Previews & Find:**
  * JSON/JSONC/JSONL prefer source-backed `crates/formats/src/indexed_json.rs` (immutable snapshot with UTF-8 byte offsets; share tree renderer/limits/HTML with tree fallback).
  * Structured trees walk expansion metadata, fixed row height, escape line breaks, instantiate only visible + 1 row.
  * Markdown measures top-level blocks/list items lazily as they enter the viewport.
  * Live Find keeps one cancellable large-document count in flight per window, publishing only for matching document, revision, and query.

## Bundled fonts & localization (`i18n`)
* **Fonts:** Bundled Inter (UI) and JetBrains Mono (editor/numbers) in `crates/app-ui/assets/fonts/` (`epaint_default_fonts` is disabled). Never use glyphs missing from both fonts (no `☑`/`☐`/arrows — use words or painted shapes).
* **Built-in locales:** `crates/app-ui/src/i18n` (`en`/`sq`/`de`/`fr`/`es` static sorted tables; atomic zero-alloc English fast path).
* **Locale packs:** Whenever adding or changing UI keys:
  1. Update `docs/extensions/locale-keys.json` (`extkit locale-export` prints the English catalog).
  2. Update optional packs: `examples/extensions/locale-ja`, `locale-zh-hans`, and `locale-ar` (declares RTL layout; Drin carries a bidi patch in `vendor/egui-0.37/`).
  3. Validate font glyphs, i18n tables, and packs:
```bash
cargo test --locked -p app-ui font_tests -- --test-threads=1
cargo test --locked -p app-ui i18n::tests -- --test-threads=1
cargo build --locked --release -p extkit
mkdir -p target/ext-check
for ext in locale-ja locale-zh-hans locale-ar; do
  dir="examples/extensions/$ext"
  font="$dir/ui.otf"; [ "$ext" = locale-ar ] && font="$dir/ui.ttf"
  target/release/extkit locale-check "$dir/extension.json"
  target/release/extkit pack "$dir/extension.json" --data-only --locale-font "$font" -o "target/ext-check/$ext.dpx"
  target/release/extkit check "target/ext-check/$ext.dpx"
done
```

## Headless UI testing & visual review
* Drive egui with `Context::run_ui` and `RawInput`; clear `textures_delta` each frame; run **two frames** for any `Area` (measured on frame 1, painted on frame 2).
* Verify every UI change stays idle-silent and leak-free:
```bash
cargo test --locked -p app-ui idle_tests -- --test-threads=1
cargo test --locked -p app-ui frame_tests -- --test-threads=1
```
* Rasterize UI views headlessly with the CPU renderer (no display required; requires `--features dev-tools`) for visual review across `ext_panel`, `settings`, `welcome`, `find_bar`, and `ext_log`:
```bash
DRIN_TEST_PNG=/tmp/drin-ui-png cargo test --locked -p app-ui --features dev-tools ext_panel -- --test-threads=1
```
