# Drin architecture

The desktop and Android launchers drive the same editor state through a CPU-rendered shell.
Documents, codecs and file operations remain independent of the GUI. Source-level contracts
and their tests are listed below.

| Responsibility | Source of truth |
| --- | --- |
| Desktop arguments and embedded Git entry point | `crates/app/src/main.rs`, `crates/app-ui/src/options.rs` |
| Android lifecycle and file import | `crates/app-android/src/lib.rs`, `crates/app-ui/src/dialog/android.rs`, `crates/app-io/src/import.rs` |
| Window ownership, settings and commands | `crates/app-ui/src/app.rs`, `crates/app-ui/src/window/`, `crates/app-ui/src/commands.rs` |
| Surface, clipboard, event scheduling and rendering | `crates/app-shell/src/`, `crates/native-dnd/src/`, `crates/softrender/src/` |
| Rope, edits, undo, search and encodings | `crates/editor-core/src/` |
| Atomic writes, recovery, profile lease and mailbox | `crates/app-io/src/`, `crates/app-ui/src/journal.rs` |
| Workspace search and replacement | `crates/workspace/src/search.rs` |
| Preview model, text parsers and binary codecs | `crates/formats-core/src/`, `crates/formats/src/`, `crates/doc-codecs/src/` |
| Package validation, permission policy and execution | `crates/extensions/src/`, `crates/plugin-host/src/` |
| Offline development tools | `crates/extkit/`, `sdk/drin-ext/`, `crates/drin-mcp/` |

```mermaid
flowchart TD
    Desktop[Desktop] --> UI[app-ui]
    Android[Android] --> UI
    UI --> Shell[app-shell]
    Shell --> Raster[softrender]
    Shell --> DND[native-dnd]
    UI --> Core[editor-core]
    UI --> IO[app-io]
    UI --> Search[workspace]
    Search --> IO
    Search --> Core
    UI --> Formats[formats]
    Formats --> Model[formats-core]
    UI --> Docs[doc-codecs]
    UI --> Extensions[extensions]
    Extensions --> Host[plugin-host]
    Host --> Model
    UI --> Native[Desktop Git and terminal]
```

## State and failure boundaries

A profile lease precedes session recovery. Windows own tabs and separate view state.
Document identity travels with the tab. A revision identifies the snapshot a worker
used. A completion must still match the intended document and operation before the
UI applies it. A save writes a snapshot, so edits made while it runs must remain dirty.
Save As also checks the version shown in the picker. Atomic replacement protects one
file at a time. The final stamp comparison and rename remain separate system calls.

The journal batches dirty snapshots by document identity. It waits for a typing pause
of 2 seconds, or 8 seconds above 1 MiB. During continuous typing the scheduling limits
are 15 and 30 seconds respectively. These intervals do not guarantee persistence if
storage is unavailable or the process is killed. Restore, discard and session reopen
are separate operations. See [window behavior](WINDOWS.md) and [recovery](SECURITY.md).

The scheduler parks idle windows. Large documents use visible rope lines, and background
tabs release rebuildable caches. The surface and document budgets protect different
allocations. Neither limits total process memory. See [measurements](PERF.md).

WebAssembly runs on bounded workers and returns validated data. Native terminal, Git
and experimental Agent code use separate process and trust rules. The standalone MCP
server reads the chosen root over stdio. It is not a GUI plugin. See [extensions](extensions/README.md).

## Verification

Use the [contributor commands](../CONTRIBUTING.md) and these focused checks.

```sh
cargo test --locked -p app-ui unrequested_host_exit_preserves_the_latest_unsaved_revision -- --test-threads=1
cargo test --locked -p app-ui stale_save_picker_cannot_overwrite_or_close_a_reloaded_tab -- --test-threads=1
cargo test --locked -p editor-core parallel_scoped_replace_keeps_the_document_match_sequence -- --test-threads=1
# Linux only, with a functioning bubblewrap sandbox
DRIN_REQUIRE_GIT_SANDBOX=1 cargo test --locked -p git-companion --test git_review -- --test-threads=1
```
