# Drin extensions

An extension is a single `.dpx` package. It can carry a WebAssembly module or declarative data
such as a theme, grammar or language pack. Guest code runs inside the extension host. It can
call only approved imports, and the host validates its results. Native integrations such as the
[Git companion](../../examples/extensions/git/README.md) have separate trust boundaries.

| You want to… | Read |
|---|---|
| Build your first extension in ten minutes | [getting-started.md](getting-started.md) |
| Look up a manifest field | [manifest.md](manifest.md) |
| Know what each contribution receives and returns, and its limits | [api.md](api.md) |
| Write an extension in C, Zig, AssemblyScript or raw WAT | [abi.md](abi.md) |
| Find out why your extension misbehaves | [debugging.md](debugging.md) |
| Sign and distribute an extension | [publishing.md](publishing.md) |
| Understand the security model | [security.md](security.md) |
| Control extensions across an organisation | [admin-policy.md](admin-policy.md) |
| See what comes next | [roadmap.md](roadmap.md) |

## What an extension can do (API 1)

* **Commands**: listed in the command palette, optionally in a menu and on a keyboard shortcut. A command receives
  the selection (or the whole document) and returns replacement text, a message, or nothing. The replacement is applied
  as **one undo step**.
* **Formats**: a file type with its extensions, plus any of format, minify, validate (line:column diagnostics) and a
  preview (tree, table or Markdown).
* **Providers**: completion (Ctrl+Space), spell checking (underlines and suggestions), status-bar text and an outline.
* **Settings**: typed options (bool, int, string, enum) that the user edits in the Extensions panel.
* **Storage**: a small private key/value store (1 MiB) that survives restarts, if the user grants `storage`.
* **Log**: lines written to the extension's log, visible in the Extensions panel.
* **Themes**: UI and syntax colours, chosen in View → Theme (checked for readable contrast).
* **Languages**: file extensions with a grammar (syntax colours) and a line-comment token.
* **Snippets**: templates with placeholders, offered in the palette for the files they apply to.
* **Keybindings**: extra shortcuts for built-in commands, on keys nothing else uses.

Themes, languages, snippets and keybindings are **data**: an extension that contributes only these carries no code at
all (`extkit pack --data-only`), and nothing is ever loaded or run for it.

## WebAssembly guest restrictions

* Open a socket, run a program, read or write a file, see environment variables, read the clock or the clipboard.
* Draw its own UI. Drin renders everything the extension returns (text, trees, tables, Markdown without images or
  links that launch anything).
* See keystrokes as they happen, or run on the UI thread. Extension calls run in the background, and a result for a
  document that has since changed is thrown away.
* Save a file. Edits land in the editor as one undoable change; the user decides whether to save.
* Override a built-in format, command or shortcut.

## Which Drin features are (or will be) extensions

| Tier | Features |
|---|---|
| Core, never an extension | Rope editor, undo history, search/replace, open/save, recovery journal, huge-file viewer, log follow, encodings, workspace tree and find in files, compare, rendering, settings and session, the extension host |
| Built-in, native, can be disabled | JSON (and key sorting), Markdown preview, CSV/TSV table, JSON Lines, JSONC, line operations, smart typing, built-in highlighters |
| Moves into a sandboxed extension if it stays within the performance budgets (planned) | INI first, then TOML, YAML and HTML |
| Extension-only | Themes, syntax grammars, snippets, keymaps, language configuration, spell checking, completion, text transforms (Base64, URL, case, hashes, JWT decode…), linters, status-bar information, outlines |

See [roadmap.md](roadmap.md) for the phases and the measurement gate that decides whether a built-in moves.

## Where things live

| Path (inside the config directory) | Content |
|---|---|
| `extensions/state.json` | Installed extensions, their hashes, granted permissions, settings and trusted publisher keys |
| `extensions/packages/<id>/<sha256>.dpx` | The installed packages (the current version and one previous version) |
| `extensions/storage/<id>.json` | Each extension's key/value storage |

The config directory defaults to `~/.config/drin` on Linux, `%APPDATA%\drin` on Windows and
`~/Library/Application Support/drin` on macOS. Private writes use owner-only modes on Unix.
On Windows, protect the profile directory and its inherited access controls.

## Building Drin without extensions

`cargo build --release -p drin --no-default-features` leaves out the whole extension system, including the
WebAssembly interpreter.
