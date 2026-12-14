# API 2: contributions, calls and limits

Every call follows the same rules:

* It runs on a background thread, never on the UI thread, with one call at a time per extension.
* Its input is a copy. The extension cannot reach the document.
* Its result is checked (size, UTF-8, structure). Results for a document that changed in the meantime are discarded.
* A trap, an exhausted CPU budget, an over-size result or malformed output **disables the extension for the rest of
  the session**. Documents are never affected. The Extensions panel shows the reason and a Re-enable button.

## Calls

| Call | When | Receives | Returns |
|---|---|---|---|
| `activate` | the module is loaded, or a setting changed | the settings object | nothing, or an error that disables the extension |
| `command` | the user runs a contributed command | the command id and the input text (see below) | `Replace(text)`, `Message(text)` or `None` |
| `format` / `minify` | Format Document / Minify on a document of its format | the document text | the new text |
| `validate` | after edits pause, while the preview is hidden | the document text | up to 256 diagnostics (line, column, severity, message) |
| `preview` | while the preview pane is visible | the document text | `tree` (any JSON value), `table` (headers, rows, truncated), `markdown` (text) or `none` |

### Provider calls

| Call | When | Receives | Returns |
|---|---|---|---|
| `complete` | the user presses Ctrl+Space | the word before the caret and the line up to it (at most 1 KiB) | up to 64 `{label, detail?}` |
| `spell` | typing paused; words around the visible text | up to 256 distinct words, one per line | up to 256 `{word, suggestions[≤8]}` |
| `status` | typing paused | the document (up to 250 KiB; larger documents are skipped) | text of at most 64 characters, or nothing |
| `outline` | typing paused | the document (up to 250 KiB) | up to 2000 `{line, level 1-6, title}` |

Provider calls share a **rolling CPU budget** per extension: 300 M fuel per 10 seconds. Over budget, calls are refused
(not run) and the extension stays enabled; a failing provider is left alone for ten seconds before Drin asks again.
Results are shown only for the document revision they were computed for.

### Command input

| `input` | The extension receives |
|---|---|
| `selection-or-document` | the selection, or the whole document when nothing is selected |
| `selection` | the selection; the command reports "Select some text first" when nothing is selected |
| `document` | the whole document |

`Replace(text)` replaces exactly what was sent. It is applied as one undo step, and only if the document has not changed
since the call started and the result fits the document memory budget.

## Host functions

| Import (`drin` module) | Needs | Behaviour |
|---|---|---|
| `log(level, ptr, len)` | nothing | appends a line to the extension's log. Levels: 0 debug, 1 info, 2 warn, 3 error. |
| `storage_get(kptr, klen, vptr, vcap) -> i32` | `storage` | value length, or −1 if absent. Writes the value only if it fits in `vcap`. |
| `storage_set(kptr, klen, vptr, vlen) -> i32` | `storage` | 0 when stored, −1 when refused (quota or invalid key) |
| `storage_remove(kptr, klen) -> i32` | `storage` | 0 |

A module that imports anything else, or a storage function without the `storage` permission, is rejected before the
install dialog opens. With the Rust SDK, the storage imports exist only when its `storage` feature is enabled.

## Limits

All limits are enforced by the host. An extension can ask for less memory but never for more.

| Call | Input | Output | CPU fuel (≈ instructions) |
|---|---|---|---|
| `activate` | 64 KiB (settings) | 4 KiB | 50 M |
| `command` | 4 MiB | 8 MiB | 200 M |
| `format`, `minify` | 4 MiB | 32 MiB | 200 M |
| `validate` | 256 KiB | 64 KiB | 50 M |
| `preview` | 256 KiB | 4 MiB | 100 M |
| `complete` | 4 KiB | 16 KiB | 10 M |
| `spell` | 64 KiB | 64 KiB | 100 M |
| `status` | 256 KiB | 1 KiB | 50 M |
| `outline` | 256 KiB | 256 KiB | 50 M |

| Resource | Limit |
|---|---|
| Linear memory | `limits.memory_mib` (default 16, maximum 64) |
| Package size | 8 MiB |
| Log | 100 lines and 16 KiB per call, lines up to 1 KiB, 64 KiB kept per extension |
| Storage | 256 keys, keys up to 128 bytes, 1 MiB in total |
| Diagnostics | 256 per call, messages up to 512 bytes |
| Preview tree | depth 64, 100 000 nodes |
| Installed extensions | 32 |

Documents bigger than a call's input limit are not sent. The command or preview reports the limit instead.

## Internet consent

A package can declare the `internet` permission. Install and update ask whether the package may request
destination approvals. The package works offline if denied. The host records consent against the installed
package hash. An approved HTTPS or SSH destination is scoped to its transport, host, and port. Each update
and rollback requires fresh destination approvals. The Extensions details page can revoke a destination or
the entire grant. Safe Mode, disabling the extension, and the administrator's `extension_internet` policy
block internet access. The current Git review companion has no remote transport.
