# Drin

A fast, cross-platform (Linux / Windows / macOS) text editor in Rust with live previews and formatters
for JSON, JSONC (preview and validation), JSON Lines, Markdown, TOML, YAML, HTML, CSV, TSV and basic INI (preview and validation).

**Pre-beta.** Use copies of important documents, especially for binary formats and conversions.
Read the [release checklist and known gaps](docs/review/pre-beta.md), [release and signing guide](docs/RELEASE.md), [security reporting policy](SECURITY.md)
and [license notices](THIRD_PARTY_NOTICES.md) before distributing a build.

[Download CI test builds](docs/RELEASE.md#download-a-ci-build) for Linux, Windows, macOS and Android.
The macOS Universal archive supports Intel and Apple Silicon.

## Build and run

Use stable Rust with Cargo and a native linker. CI uses Rust 1.100.1. On Linux use a C/C++ build
toolchain, pkg-config, X11 or Wayland and the corresponding client libraries. Windows uses the
MSVC toolchain and Windows SDK. On macOS install the Xcode command line tools. The first Cargo
build downloads registry packages. The editor itself works offline.

```sh
git clone https://github.com/illyrianAI/Drin.git
cd Drin
cargo build --locked --release -p drin
cargo run --locked --release -p drin -- fixtures/sample.json fixtures/sample.md
```

Before publication, cloning requires repository access. The executable is
`target/release/drin` (`drin.exe` on Windows). To install for one user on Linux or macOS,
use `install -Dm755 target/release/drin "$HOME/.local/bin/drin"` on Linux or create
`~/.local/bin` and copy the binary there on macOS. On Windows copy the executable to a
user-owned directory. Put that directory on PATH for command-line use. Linux desktop
integration is optional. See [development and verification](CONTRIBUTING.md) and
[architecture](docs/ARCHITECTURE.md).

Built-in formatters, previews and optional text tools are installed but disabled in fresh settings. Enable them
in the Extensions panel or from the on-demand file banner; plain-text editing is always available.

## Features
- Tabs, **multiple windows**, drag-and-drop, recent files, **session restore** (windows + files + sizes)
- **One process per profile**: external file opens join the last active window; drag a document tab to reorder it,
  carry a tab-only preview at 50% opacity, or drop it onto another window's tab strip. Releasing outside creates
  a separate window; Escape cancels without moving the document. Dropped local files open new tabs
  in the receiving window, preserve explicit empty tabs, and activate existing documents without discarding edits. Unsaved text and undo
  history travel with the tab. The tab menu also offers window transfers. See [window behavior](docs/WINDOWS.md).
- **External-change detection**: unmodified files reload silently; edited files show a Reload / Keep mine banner;
  saving rechecks the file before committing and reports detected conflicts
- Find / replace (regex, case, whole word, `$1` groups), replace-all as one undo step, match highlighting
- Format / minify / validate with line:col diagnostics and live tree, Markdown, and table previews. Structured
  trees lay out visible rows, and Markdown lays out visible blocks and top-level list items. In an indexed JSON,
  JSONC or JSON Lines preview, Ctrl-click or Cmd-click a key or value to select it in the editor. The context menu
  offers **Go to source** too.
- **Layout**: a real menu bar (File, Edit, View, Format, Extensions), an icon rail for the sidebar views (Explorer
  with painted header actions, Find in Files, Outline with filter, Extensions), a per-document toolbar (preview, word
  wrap, format, theme), a clickable status bar (position, painted diagnostics count, multi-window cue, zoom, language,
  encoding, line endings, file details, determinate progress bar for multi-file loads), one banner style and one toast
  style; **Settings** (View, Settings…, Ctrl+, — two-pane section list, live search, miniature editor theme cards),
  **Welcome**, **Extension details**, and the huge-file **read-only viewer** all open as real non-document tabs (never
  saved, journaled or restored); a resizable bottom **Extension log** panel with extension filter, level toggles and
  Follow end; find & replace is a floating box with match position ("3 of 12"), command palette renders keycap chips,
  compare opens a side-by-side window, the Linux file dialog has a places column with size and modified columns; Inter
  (interface) and JetBrains Mono (editor) are bundled
- **Sidebar**: lazy file tree (Open Folder, Ctrl+Shift+O; toggle Ctrl+B) and **find / replace in files**
  (Ctrl+Shift+H; background search, regex/case/word, extension filter, click a hit to jump to it)
- **[Settings](docs/SETTINGS.md)** with per-file-type and private workspace overrides, a modified filter, rebindable
  keyboard shortcuts and two-step chords, and system display-language selection. Simplified Chinese, Japanese, and Arabic
  install as offline language packs.
- UTF-8 / UTF-8 BOM / UTF-16 and LF / CRLF preserved on save; atomic writes
- **Git Source Control (Linux, Windows and macOS)**: built-in change groups, side-by-side diff tabs, whole-file and partial staging, local commits,
  a commit graph, branch switching, and Explorer status badges. On first open, choose **Allow** or **Deny** for internet
  access. Either choice supports local Git and offline remote review. Network operations are pending.
  [Drin Git setup](examples/extensions/git/README.md).
- **Optional features** include Office document and PDF views, a desktop terminal and offline
  extensions. The terminal runs real shell commands with your account privileges. The experimental
  Gemini Agent is excluded from default builds and stays locked off in development builds.
- **Extensions**: install sandboxed `.dpx` packages that add commands, formats, validators and previews
  (sidebar → Extensions). No network, files or processes for extension code; signatures, hash pinning, consent,
  admin policy, developer mode with live reload, themes, grammars, snippets, completion, spell checking, outline, a Rust SDK and the `extkit` tool. See
  [docs/extensions](docs/extensions/README.md).

See the [hardening implementation tracker](docs/HARDENING-ROADMAP.md), [security model](docs/SECURITY.md) and
[performance measurements](docs/PERF.md) for implemented limits, verified results and remaining work.

## Layout
| crate | role (no GUI unless noted) |
|---|---|
| `editor-core` | edits, undo/redo, search engine, encodings, documents |
| `formats-core`, `formats` | shared traits, preview model and registry, built-in parsers and formatters |
| `doc-codecs` | Office and PDF codecs shared with example WebAssembly extensions |
| `workspace` | folder tree listing, find / replace across files (binary/size/ignore aware, cancellable, preserves encoding + CRLF) |
| `app-io` | atomic file I/O, change stamps, settings + session storage |
| `plugin-host` | WebAssembly sandbox for extensions (package walker, ABI, imports, slots) |
| `extensions` | install, trust, policy and runtime of extensions |
| `extkit`, `sdk/drin-ext` | developer tool and SDK for writing extensions |
| `native-dnd` | bounded native file offers and tab gestures; audited Wayland/Win32 pointer bridge |
| `app-ui` | egui front-end: tabs, panels, windows, commands (single table drives menu/shortcuts/palette) |
| `app-shell`, `softrender` | native windows, clipboard and software rasterization |
| `terminal`, `git-companion` | optional native integrations with separate process boundaries |
| `agent`, `drin-mcp` | experimental desktop Agent and standalone offline stdio server |
| `app` | desktop entry point and Windows icon generation |
| `app-android` | Android NativeActivity launcher |

Config lives in `$XDG_CONFIG_HOME/drin` (Linux, normally `~/.config/drin`), `%APPDATA%\drin` (Windows), `~/Library/Application Support/drin` (macOS).

## Android port

The first Android milestone shares the desktop editor, formatters, and CPU renderer. The shell uses a single
activity window, rebinds its drawing surface when Android recreates it, and checkpoints the session and unsaved
buffers in app-private storage when the surface is suspended.

On Linux or macOS, install Android SDK Platform 35, Build Tools 36.0.0, NDK 28.2.13676358, and JDK 17 or newer.
Build and install a locally debug-signed APK with the optimized Rust editor:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
ANDROID_SDK_ROOT=/path/to/Android/Sdk packaging/android/build-apk.sh
adb install -r target/android/Drin-dual-dev.apk
```

The build accepts `arm64-v8a` or `x86_64` for a single ABI. It keeps its development signing key in
`target/android/debug.keystore` so later installs can update the package in place. Keep this key private. A debug-signed APK
is for local testing only. To stage the companion notices run
`python3 scripts/distribution-notices.py target/android/notices`.

Use **File → Open… → Open from device…** to select a file through Android's system picker. Drin imports an editable
copy into its private documents folder and saves edits to that copy. The picker grants access to the selected file
without a storage permission prompt. On phones, Preview has a **Back to editor** button and Focus Mode has an
**Exit focus mode** button. The system clipboard still needs platform integration.

## Known limitations
- Text documents use a rope. Search, formatting, conversion and previews can still scan the
  entire input or allocate output buffers. External change checks use file metadata and polling
  (2 seconds focused, 10 seconds in the background, and on focus regain).
- Office and PDF views support a subset of each format. Check converted output before relying on it.
  Layout fidelity, embedded media, complex formulas and encrypted documents require particular care.
- **Format is conservative**: TOML preserves multiline-string documents verbatim and YAML trims whitespace only when parser events remain identical (comments are preserved);
  JSON re-indents (numbers, escapes and key order are preserved exactly); Markdown is re-printed through CommonMark;
  HTML pretty-printing puts inline elements on their own lines (lossy for inline whitespace). JSONC preserves source formatting and supports bounded preview/validation; JSON5 is not supported.
- Syntax colouring is our own (`formats::syntax`); no third-party highlighter.
- Session restore reopens files. Unsaved buffers can be recovered separately after interruption, subject to the last successful journal write. On Wayland window *position* cannot be restored.
- Native interaction tests run on Linux. The CI matrix includes Linux, Windows and macOS.
- `packaging/drin.desktop` expects a separately installed `drin` icon.

## Troubleshooting and recovery

- If startup or editing changes after installing an extension, quit all Drin windows and run
  `drin --safe-mode`. An existing process can reject a second launch with different extension settings.
- If a file changes on disk, compare the versions or save your edits to a new path before reloading.
  If saving fails, keep the tab open, check free space and permissions, and try **Save As**.
- After an interruption, restart with the same profile, review recovered tabs and save them explicitly.
  Preserve the config directory while troubleshooting. Journals contain private, unencrypted text.
  A deliberate discard also discards recovery copies. See the [recovery limits](docs/SECURITY.md).
- If Source Control cannot start, check [Git prerequisites](examples/extensions/git/README.md).
  Use a small sanitized example for [bug reports](CONTRIBUTING.md).

Closing the last document closes its window when another Drin window is open; the sole window returns to Welcome. Pending files, other open pages and active operations keep the window open. New Tab starts one editable document; Welcome does not expose an extra blank tab. When Welcome is the only tab, its close button is hidden and Ctrl+W/middle-click leave it open. Welcome uses a D badge and larger text. The floating Find/Replace inputs and panel width follow editor zoom.

## Performance and diagnostics

Files above 48 KiB use a virtualized rope editor. If normal Open exceeds the document
budget, use **Open Read-Only** for paged inspection. Timings and memory use vary by host,
build and document. See the [measurements](docs/PERF.md) and [pre-beta review](docs/review/pre-beta.md).

Screenshot and script hooks require a build with `--features dev-tools`. Use an isolated
profile and synthetic documents. Ship only ordinary builds.

## License and community

Drin's original code is [MIT-licensed](LICENSE). Retain the [third-party notices](THIRD_PARTY_NOTICES.md).
See the [changelog](CHANGELOG.md), [contributing guide](CONTRIBUTING.md) and
[code of conduct](CODE_OF_CONDUCT.md).
