# Manifest reference (`schema` 1, `api` 1)

The manifest is JSON, stored in the package as the custom section `drin.manifest` (at most 64 KiB). Drin is
strict: an unknown field, a wrong type or a value out of range rejects the package with a message naming the field.
Strictness keeps old Drin versions from silently misreading newer manifests.

```json
{
  "schema": 1,
  "id": "acme.base64",
  "version": "1.2.0",
  "name": "Base64 Tools",
  "description": "Encode and decode Base64.",
  "api": 1,
  "permissions": ["document:read", "document:replace", "storage"],
  "contributes": {
    "commands": [
      { "id": "encode", "title": "Base64: Encode", "menu": "edit", "key": "Ctrl+Alt+B", "input": "selection-or-document" }
    ],
    "formats": [
      { "id": "acme-ini", "name": "INI (Acme)", "extensions": ["ini"], "format": true, "validate": true, "preview": "tree" }
    ],
    "settings": [
      { "id": "wrap", "title": "Wrap at column", "type": "int", "default": 76, "min": 0, "max": 1000 }
    ]
  },
  "limits": { "memory_mib": 16 }
}
```

## Top level

| Field | Required | Rule |
|---|---|---|
| `schema` | yes | `1` |
| `id` | yes | `publisher.name`; each part 1–32 of `a-z`, `0-9`, `-`. The publisher part is shown as the publisher. |
| `version` | yes | `MAJOR.MINOR.PATCH`, each a number up to 4294967295. Updates must increase it. |
| `name` | yes | 1–64 characters, no control characters |
| `description` | no | up to 280 characters |
| `api` | yes | `1` |
| `permissions` | no | list from: `document:read` (required for commands, formats, codecs, providers, views), `document:replace` (required for `"action":"replace"` commands/view actions and `format`/`minify`/`encode`), `storage`, `internet` (forbidden on data-only document/storage packs) |
| `contributes` | no | see below; an extension with no contributions does nothing |
| `limits` | no | `memory_mib`: 1–64, default 16. The host may lower it further. |

## `contributes.commands` (at most 64)

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-`; unique in this extension |
| `title` | yes | 1–64 characters, shown in the palette and menus |
| `menu` | no | `none` (palette only, default), `edit`, `format` or `view` |
| `key` | no | a shortcut such as `Ctrl+Alt+B` or `Ctrl+Shift+F7`. Modifiers: `Ctrl`, `Alt`, `Shift`. Keys: `A`–`Z`, `0`–`9`, `F1`–`F20`. At least one of `Ctrl`/`Alt` unless the key is a function key. A shortcut already used by Drin is ignored and reported in the Extensions panel. |
| `input` | no | `selection-or-document` (default), `selection` or `document` |
| `toolbar` | no | `{ "icon": "...", "formats": [...] }` places a button on the document toolbar (max 3 per extension, 6 total across extensions). Icons: `minify`, `format`, `sort`, `check`, `sparkle`, `code`, `transform`, `play`, `filter`, `copy`. `formats` defaults to all files. |
| `context_menu` | no | list of context menu slots where this command appears (unique, up to 3): `editor`, `explorer`, `tab` |

## `contributes.formats` (at most 8)

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-`; must not equal a built-in or another extension's format id |
| `name` | yes | 1–64 characters, shown in Format → Language |
| `extensions` | no | up to 16 file extensions, 1–16 of `a-z`, `0-9`. Built-in formats keep their extensions. |
| `format` | no | `true` if the extension implements Format Document |
| `minify` | no | `true` if it implements Minify |
| `validate` | no | `true` if it reports diagnostics |
| `preview` | no | `none` (default), `tree`, `table` or `markdown` |

## `contributes.codecs` (at most 8)

Binary document codecs decode binary file formats (such as `.docx`, `.odt`, `.rtf`, `.pdf`) into editable UTF-8 text
on open and encode editable text back into binary bytes on save/Save As. Drin performs all disk I/O atomically on
background workers; extensions never touch the filesystem.

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-`; unique in this extension |
| `name` | yes | 1–64 characters, shown in banners and save confirmation dialogs |
| `extensions` | yes | 1–16 lowercase file extensions; cannot shadow built-in text formats |
| `text_format` | no | format id used for editing/preview (default `"markdown"`) |
| `decode` | no | `true` if the codec implements `decode` (requires `"document:read"`) |
| `encode` | no | `true` if the codec implements `encode` (requires `"document:read"` and `"document:replace"`) |

At least one of `decode` or `encode` must be `true`. If `decode` returns `lossy: true`, Drin displays a warning banner
on open and prompts once before overwriting the original file on Save.

## `contributes.settings` (at most 32)

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `A-Z`, `0-9`, `-`, `_` |
| `title` | yes | 1–64 characters |
| `type` | yes | `bool`, `int`, `string` or `enum` |
| `default` | yes | a value of that type, within its limits |
| `min`, `max` | `int` only | inclusive bounds (defaults: −2³¹, 2³¹−1) |
| `max_len` | `string` only | 1–1024, default 256 |
| `values` | `enum` only | 1–32 strings of 1–64 characters |

The extension receives the current values in its `activate` call. A changed value re-activates it.

## `contributes.providers` (at most 16)

Interactive helpers, each served by code in the extension:

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-`; unique in this extension |
| `kind` | yes | `completion`, `spelling`, `status` or `outline` |
| `title` | yes | 1–64 characters (shown as the hover text of status items) |
| `extensions` | no | file extensions it serves (up to 16); empty means every file |

* **completion**: Complete Word (Ctrl+Space) asks it for the word before the caret. Never per keystroke.
* **spelling**: after typing pauses, the plain-language words around the visible text are sent (identifiers, camelCase
  and ALL-CAPS acronyms are skipped, words are de-duplicated, at most 256 per call). The misspelled ones are underlined;
  Spelling: Suggestions (Ctrl+.) shows its suggestions for the word at the caret. Settings → Toggle Spell Check.
* **status**: short text (at most 64 characters) in the status bar, optionally with `tooltip`, `tone` (`normal`, `warn`, `error`, `accent`) and a click `command`.
* **outline**: headings for the Outline tab; a click jumps to the line.

## `contributes.views` (at most 4)

Sandboxed, host-rendered views docked in the workbench (requires `"document:read"`). The extension returns a
declarative `ViewModel` (`tree`, `list`, `key-value`, `markdown`, or `empty`) and never draws its own pixels.

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-`; unique in this extension |
| `title` | yes | 1–64 characters, shown in the panel tab / header |
| `default_slot` | no | `primary` (default), `secondary`, or `bottom` |
| `icon` | no | `list` (default), `tree`, `table`, `info`, `check`, or `search` |

## Declarative contributions (no code runs)

A package that contributes only themes, languages, snippets, locales and keybindings must carry **no code**: pack it with
`extkit pack extension.json --data-only -o name.dpx`. Drin refuses a declarative-only package that contains code,
and never loads anything for one. Any extension may also include these sections next to commands and formats.

### `contributes.themes` (at most 8)

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-` |
| `name` | yes | 1–64 characters, shown in View → Theme |
| `dark` | yes | `true` for a dark theme. Selecting it switches Drin to that mode; the other mode keeps the built-in theme. |
| `colors` | yes | exactly `bg`, `surface`, `row`, `line`, `fg`, `dim`, `faint`, `accent`, `accent_text`, each `#rrggbb` |
| `syntax` | no | colours for token kinds: `comment`, `string`, `number`, `keyword`, `key`, `punct`, `heading`, `emphasis`, `code`, `tag`, `attr` |

Readability is checked: `fg` needs a contrast of at least 4.5 against `bg`, and `dim`, `accent_text` and every
syntax colour at least 3.0. When the extension is disabled or removed, Drin falls back to its own theme.

### `contributes.languages` (at most 8)

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-` |
| `name` | yes | 1–64 characters |
| `extensions` | yes | 1–16 file extensions (lowercase letters and digits). Built-in formats keep theirs. |
| `line_comment` | no | 1–8 characters without spaces; used by Toggle Line Comment |
| `grammar` | no | 1–64 rules (below), giving syntax colours |

Each grammar rule has a `kind` (a token kind as for theme `syntax`) and exactly one of:

* `match`: a regular expression matched within one line (`^` and `$` are the line's start and end);
* `begin` + `end`: a region that may span lines (block comments, multi-line strings);
* `words`: up to 512 words matched as whole words (keywords).

Patterns use the same linear-time engine as Find (no backtracking, so no catastrophic patterns), are at most 512 bytes
and compile to at most 1 MiB. Only the first 4 KiB of a line and 512 tokens per line are coloured. The earliest match
wins; on a tie, the earlier rule. Example:

```json
"languages": [{
  "id": "python", "name": "Python", "extensions": ["py", "pyi"], "line_comment": "#",
  "grammar": [
    { "kind": "comment", "match": "#.*$" },
    { "kind": "string", "begin": "\"\"\"", "end": "\"\"\"" },
    { "kind": "string", "match": "\"(?:[^\"\\\\]|\\\\.)*\"" },
    { "kind": "keyword", "words": ["def", "class", "return", "if", "else", "for", "while", "import"] },
    { "kind": "number", "match": "\\b\\d+(?:\\.\\d+)?\\b" }
  ]
}]
```

### `contributes.snippets` (at most 256)

| Field | Required | Rule |
|---|---|---|
| `prefix` | yes | 1–32 characters without spaces, shown with the title |
| `title` | yes | 1–64 characters |
| `body` | yes | 1–4096 bytes of text. `${1:placeholder}` and `$1` are tab stops, `$0` the final caret, `\$` a literal `$`. |
| `extensions` | no | file extensions the snippet is offered for; empty means every file |

Snippets appear in the command palette as "Snippet: …" (Edit → Insert Snippet… filters to them) for files they apply
to. Inserting replaces the selection as one undo step, indents continuation lines like the current line and selects
the first placeholder.

### `contributes.keybindings` (at most 64)

Extra shortcuts for **built-in** commands, for example a keymap that mirrors another editor:

```json
"keybindings": [{ "command": "format-doc", "key": "Ctrl+Alt+L" }, { "command": "duplicate-line", "key": "Ctrl+Alt+D" }]
```

`key` follows the same rules as a command's `key`. A binding whose keys are already used (by Drin, an extension
command or an earlier binding) or whose command id is unknown is ignored and listed in the Extensions panel; the
command's own shortcut keeps working. Command ids: `new-tab` (New Tab), `new-window` (New Window), `open` (Open…), `open-read-only` (Open Read-Only (Huge File)…), `open-folder` (Open Folder…), `save` (Save), `save-as` (Save As…), `save-all` (Save All), `reload-file` (Reload from Disk), `close-tab` (Close Tab), `close-folder` (Close Folder), `close-window` (Close Window), `quit` (Quit), `reopen-closed-tab` (Reopen Closed Tab), `toggle-pin-tab` (Pin / Unpin Tab), `next-tab` (Next Tab), `prev-tab` (Previous Tab), `move-tab-left` (Move Tab Left), `move-tab-right` (Move Tab Right), `quick-open` (Quick Open File…), `undo` (Undo), `redo` (Redo), `cut` (Cut), `copy` (Copy), `paste` (Paste), `select-all` (Select All), `find` (Find…), `replace` (Replace…), `find-next` (Find Next), `find-prev` (Find Previous), `clear-undo` (Clear Undo History), `toggle-smart-typing` (Toggle Smart Typing), `compare-disk` (Compare with File on Disk), `compare-tab` (Compare with Next Tab), `duplicate-line` (Duplicate Line), `move-line-up` (Move Line Up), `move-line-down` (Move Line Down), `delete-line` (Delete Line), `join-lines` (Join Lines), `toggle-comment` (Toggle Line Comment), `indent` (Indent Lines), `unindent` (Unindent Lines), `find-in-files` (Find in Files…), `toggle-focus` (Focus Mode), `toggle-sidebar` (Toggle Sidebar), `toggle-secondary-sidebar` (Toggle Secondary Side Bar), `toggle-bottom-panel` (Toggle Panel), `toggle-sidebar-side` (Move Primary Side Bar), `toggle-breadcrumbs` (Toggle Breadcrumbs), `toggle-activity-bar` (Toggle Activity Bar), `toggle-status-bar` (Toggle Status Bar), `show-problems` (Problems), `reset-workbench-layout` (Reset Workbench Layout), `go-back` (Go Back), `go-forward` (Go Forward), `go-to-symbol` (Go to Symbol in Editor…), `goto-line` (Go to Position…), `goto-bracket` (Go to Matching Bracket), `format-doc` (Format Document), `minify-doc` (Minify Document), `sort-json-keys` (Sort JSON Keys), `toggle-preview` (Toggle Preview), `export-html` (Export Preview as HTML…), `export-pdf` (Export as PDF…), `export-docx` (Export as Word (.docx)…), `export-markdown` (Export as Markdown…), `convert-to-markdown-tab` (Convert to Editable Markdown Tab), `toggle-split-editor` (Toggle Split Editor), `select-next-occurrence` (Select Next Occurrence), `toggle-wrap` (Toggle Word Wrap), `toggle-line-numbers` (Toggle Line Numbers), `toggle-whitespace` (Toggle Render Whitespace), `toggle-bookmark` (Toggle Bookmark), `next-bookmark` (Next Bookmark), `prev-bookmark` (Previous Bookmark), `toggle-theme` (Toggle Dark/Light Theme), `zoom-in` (Zoom In), `zoom-out` (Zoom Out), `zoom-reset` (Reset Zoom), `palette` (Command Palette…), `show-explorer` (Explorer), `show-outline` (Outline), `settings` (Settings…), `insert-snippet` (Insert Snippet…), `complete` (Complete Word), `spell-suggest` (Spelling: Suggestions…), `toggle-spell-check` (Toggle Spell Check), `install-extension` (Extensions: Install from File…), `show-extensions` (Extensions: Show Installed), `show-extension-log` (Extensions: Show Log), `load-dev-extension` (Developer: Load Extension…), `reload-dev-extensions` (Developer: Reload Extensions), `git-show-changes` (Git: Show Source Control), `git-refresh` (Git: Refresh), `git-stage-file` (Git: Stage Current File), `git-unstage-file` (Git: Unstage Current File), `git-blame-line` (Git: Blame Current Line), `git-next-hunk` (Git: Next Change Hunk), `git-prev-hunk` (Git: Previous Change Hunk), `toggle-terminal` (Terminal: Toggle Terminal), `new-terminal` (Terminal: New Terminal), `split-terminal` (Terminal: Split Terminal), `kill-terminal` (Terminal: Kill Active Terminal), `clear-terminal` (Terminal: Clear), `next-terminal` (Terminal: Focus Next Terminal), `prev-terminal` (Terminal: Focus Previous Terminal), `focus-terminal` (Terminal: Focus Terminal), `toggle-bottom-panel-maximize` (Maximize / Restore Bottom Panel), `expand-selection` (Expand Selection), `shrink-selection` (Shrink Selection), `toggle-centered-layout` (Toggle Centered Layout), `toggle-fold` (Toggle Fold), `fold-all` (Fold All), `unfold-all` (Unfold All), `insert-line-below` (Insert Line Below), `insert-line-above` (Insert Line Above), `toggle-agent` (Agent: Toggle Panel), `agent-inline-edit` (Agent: Inline Edit…), `agent-new-thread` (Agent: New Thread), `agent-summarize` (Agent: Summarize Document), `agent-rewrite-selection` (Agent: Rewrite Selection), `agent-explain-selection` (Agent: Explain Selection), `agent-draft` (Agent: Draft Document…).

### `contributes.locales` (at most 8)

Declarative UI translations for Drin's menus, command palette, status bar, find bar, Welcome page and Settings:

| Field | Required | Rule |
|---|---|---|
| `id` | yes | 1–32 of `a-z`, `0-9`, `-` (matching a built-in language code such as `sq`, `de`, `fr` or `es` inherits its defaults) |
| `name` | yes | 1–64 characters, shown in Settings → Appearance → Language |
| `language_tag` | no | Language tag for System default matching, such as `ja` or `zh-Hans`. Defaults to `id`. |
| `direction` | no | `ltr` (default) or `rtl` for the layout of direction-aware controls. |
| `font` | no | Approved data-only UI asset, currently `noto-sans-jp`, `noto-sans-sc`, or `noto-sans-arabic`. Pack with `--locale-font`. |
| `strings` | yes | 1–1024 entries mapping a translation key (1–64 of `a-z`, `0-9`, `.`, `_`, `-`) to 1–512 bytes without control characters |

Omitted keys fall back cleanly to the matching built-in translation (if any) and then to English. Data-only locale
packs contain no code and can be packed with `extkit pack extension.json --data-only -o lang.dpx`. Export the
English catalog with `extkit locale-export` and validate keys and placeholders with `extkit locale-check extension.json`.
A pack can translate a subset of the catalog and inherit the remaining strings.

The optional `--locale-font ui.otf` adds one bounded `drin.locale-font` section covered by the package signature
when present. The manifest names the approved asset and the installer verifies its SHA-256 against Drin's allowlist.
A package can declare one font across its locales. The Simplified Chinese, Japanese, and Arabic examples contain the exact
approved fonts and their licenses. Drin loads the font for the active display language.

## Activation

There is no activation list. A module is loaded the first time one of its contributions is used: a command runs or
a document in one of its formats needs validation, a preview or formatting. It is unloaded after five idle minutes and
loaded again on the next use.

## `contributes.source_control`

The built-in Drin Git extension declares `"source_control": {"version": 1, "backend": "git"}`.
Linux desktop builds embed the first-party manifest and launch the companion from the Drin executable.
The runtime reserves this extension ID and verifies the exact first-party bytes when inspecting a standalone
development package. See the [Drin Git guide](../../examples/extensions/git/README.md).
