# ABI v1: the raw WebAssembly binary interface

Use this page if you write an extension without the Rust SDK (C, Zig, AssemblyScript, TinyGo with
`-target=wasm-unknown`, or hand-written WAT). The Rust SDK (`sdk/drin-ext`) implements all of it for you.

## Package

A `.dpx` file is a WebAssembly 1.0 binary module (`wasm32-unknown-unknown`, no WASI) with custom sections:

| Section | Required | Content |
|---|---|---|
| `drin.manifest` | yes, exactly once | the UTF-8 JSON manifest, at most 64 KiB |
| `drin.locale-font` | no; at most once | approved UI font bytes (`--locale-font`), non-empty, at most 4 MiB |
| `drin.signature` | no; if present it must be the **last** section | 32-byte Ed25519 public key followed by the 64-byte signature of every byte of the file before this section |

Any other section whose name starts with `drin.` is rejected (reserved). Other custom sections such as `name`
or `producers` are allowed. `extkit pack` and `extkit sign` write these sections for you.

## Exports

| Export | Type | Purpose |
|---|---|---|
| `memory` | memory | linear memory |
| `rp_abi` | `() -> i32` | must return `1` |
| `rp_alloc` | `(len: i32) -> i32` | returns a pointer to `len` writable bytes, where the host writes the request |
| `rp_call` | `(ptr: i32, len: i32) -> i64` | handles the request at `ptr..ptr+len`; returns `(out_ptr << 32) \| out_len` |

The host never frees memory. A typical implementation reuses one growable input buffer and one output buffer.

## Request

All integers are little-endian.

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | `kind`: 1 activate, 2 command, 3 format, 4 minify, 5 validate, 6 preview, 7 complete, 8 spell, 9 status, 10 outline, 11 decode, 12 encode, 13 view_render, 14 view_action |
| 1 | 1 | ABI version, always `1` |
| 2 | 2 | reserved, `0` |
| 4 | 4 | `meta_len` |
| 8 | `meta_len` | meta: a UTF-8 JSON object |
| 8 + `meta_len` | rest | payload: UTF-8 text |

| Kind | Meta | Payload |
|---|---|---|
| activate | `{"settings": {"wrap": 76, …}}` | empty |
| command | `{"id": "encode"}` | the input text |
| format, minify, validate, preview | `{"format": "acme-ini"}` | the document |
| complete | `{"provider": "words", "prefix": "pri"}` | the line up to the caret |
| spell | `{"provider": "dictionary"}` | words, one per line |
| status, outline | `{"provider": "count"}` | the document |
| decode | `{"codec": "docx", "filename": "report.docx"}` | raw binary file bytes (up to 32 MiB) |
| encode | `{"codec": "docx", "filename": "report.docx"}` | editable UTF-8 text (up to 16 MiB) |
| view_render | `{"view": "todo-list", …}` | the document (or empty) |
| view_action | `{"view": "todo-list", "action": "jump", "item": "i1", …}` | the document (or empty) |

Any document-scoped request (`command`, `format`, `minify`, `validate`, `preview`, `complete`, `spell`, `status`,
`outline`, `view_render`, `view_action`) may include optional `DocumentMeta` fields in `meta` (`filename`,
`extension`, `language_id`, `caret_line`, `caret_col`, `selection_len`); `None` fields are omitted so existing
ABI 1 guests ignore them transparently.

## Response

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | `status`: 0 ok, 1 error |
| 1 | 3 | reserved, `0` |
| 4 | 4 | `meta_len` (bounded per call kind, at most 1 MiB for preview, 4 KiB–256 KiB otherwise) |
| 8 | `meta_len` | meta: a UTF-8 JSON object (may be empty, meaning `{}`; checked for depth and node bounds before parsing) |
| 8 + `meta_len` | rest | payload: UTF-8 text |

| Kind | Ok meta | Ok payload |
|---|---|---|
| activate | `{}` | empty |
| command | `{"action": "replace"}`, `{"action": "message", "message": "…"}` or `{"action": "none"}` | replacement text for `replace` (`"replace"` requires `"document:replace"`) |
| format, minify | `{}` | the new text (requires `"document:read"` and `"document:replace"`) |
| validate | `{"diagnostics": [{"line": 3, "col": 5, "severity": "error", "message": "…"}]}` | empty |
| preview | `{"preview": "tree", "tree": <any JSON>}`, `{"preview": "table", "headers": […], "rows": [[…]], "truncated": false}`, `{"preview": "markdown"}` or `{"preview": "none"}` | the Markdown text for `markdown` |
| complete | `{"items": [{"label": "println", "detail": "macro"}]}` | empty |
| spell | `{"misspelled": [{"word": "teh", "suggestions": ["the"]}]}` | empty |
| status | `{"text": "312 words"}` or rich object `{"text": "2 errors", "tooltip": "…", "tone": "normal\|warn\|error\|accent", "command": "…"}` (or nested under `"text"`; omit or empty `"text"` for nothing) | empty |
| outline | `{"items": [{"line": 3, "level": 2, "title": "Intro"}]}` | empty |
| decode | `{"lossy": true, "warnings": ["2 images omitted"], "title": "Report"}` | decoded UTF-8 text (up to 16 MiB) |
| encode | `{}` | raw binary file bytes (up to 32 MiB) |
| view_render | `{"view": "tree", "nodes": […]}` (depth ≤ 16, total nodes ≤ 2000), `{"view": "list", "items": […]}` (≤ 2000), `{"view": "key-value", "entries": […]}` (≤ 2000), `{"view": "markdown"}` (payload ≤ 512 KiB), or `{"view": "empty", "message": "…"}` | Markdown text for `markdown` |
| view_action | same as `command` (`"replace"`, `"message"`, or `"none"`; `"replace"` requires `"document:replace"`) | replacement text for `replace` |

An error response carries `{"message": "…", "line": 3, "col": 5}` (`line` and `col` optional, 1-based). For
`format`/`minify`/`validate`/`preview` it is shown to the user as a diagnostic. For `command` it is shown as a message.
An error does **not** disable the extension. Traps, wall-clock timeouts, malformed responses, and exceeded limits do.
Mid-call host cancellation unloads the instance without disabling it.

`severity` is `error`, `warning` or `info`. Lines and columns are 1-based. Columns count characters, not bytes.

## Capabilities & Imports

Code extensions contributing commands, formats, codecs, providers, or views must declare `"document:read"` in `"permissions"`;
commands/view actions returning `"action": "replace"` and `format`/`minify`/`encode` contributions must also declare `"document:replace"`.

Only the module name `drin` is allowed, with exactly these signatures (per-invocation limits: 100 log lines / 16 KiB logged, 256 `storage_*` calls; `report_progress` clamps `pct` to `0..=100`, bounds messages to 128 UTF-8 bytes, and rate-limits intermediate updates to 50 ms):

```wat
(import "drin" "log"             (func (param i32 i32 i32)))
(import "drin" "is_cancelled"    (func (result i32)))                          ;; returns 1 if cancelled, 0 otherwise
(import "drin" "report_progress" (func (param i32 i32 i32) (result i32)))      ;; (pct, msg_ptr, msg_len) -> 0 ok, -1 invalid
(import "drin" "storage_get"     (func (param i32 i32 i32 i32) (result i32)))  ;; needs "storage"
(import "drin" "storage_set"     (func (param i32 i32 i32 i32) (result i32)))  ;; needs "storage"
(import "drin" "storage_remove"  (func (param i32 i32) (result i32)))          ;; needs "storage"
```

## Minimal WAT example

A command that answers every request with `{"action":"message","message":"hi"}`:

```wat
(module
  (memory (export "memory") 1)
  (data (i32.const 0) "\00\00\00\00\23\00\00\00{\"action\":\"message\",\"message\":\"hi\"}")
  (func (export "rp_abi") (result i32) (i32.const 1))
  (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rp_call") (param i32 i32) (result i64)
    ;; activate (kind 1) gets the same bytes back: status 0 with a meta the host ignores.
    (i64.const 43)))   ;; pointer 0, length 8 + 35
```

`0x23` is 35, the length of the JSON meta. Pack it with `extkit pack manifest.json hello.wasm -o hello.dpx`
(`wat2wasm` or any WAT assembler produces `hello.wasm`).
