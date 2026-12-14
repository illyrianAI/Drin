# Getting started: your first extension

This walk-through builds a command that reverses the selected text, loads it into Drin without installing it,
then packs it for distribution. It takes about ten minutes.

## 1. Tools

```bash
rustup target add wasm32-unknown-unknown       # once
cargo build --locked --release -p extkit                 # from the Drin repository
export PATH="$PWD/target/release:$PATH"         # so `extkit` is on your PATH
```

`extkit` never uses the network and never starts other programs. Building the extension itself is an ordinary
`cargo build`.

## 2. Create the project

```bash
extkit new reverse --id me.reverse            # --sdk <path> if you are outside the Drin repository
cd reverse
```

The command creates the following project and refuses to overwrite an existing folder.

```
reverse/
  Cargo.toml          # cdylib for wasm32-unknown-unknown, depends on drin-ext (no other dependencies)
  extension.json      # the manifest
  src/lib.rs          # your code, with a unit test
  tests/cases/        # golden tests for `extkit test`
  README.md, .gitignore
```

The following excerpts simplify the generated manifest, handler and test. The scaffold names
its type `Ext`, logs the input length and reports an error for unknown commands.

`extension.json`

```json
{
  "schema": 1,
  "id": "me.reverse",
  "version": "0.1.0",
  "name": "Reverse",
  "api": 1,
  "permissions": ["document:read", "document:replace"],
  "contributes": {
    "commands": [{ "id": "reverse", "title": "Reverse Selection", "menu": "edit" }]
  }
}
```

`src/lib.rs`:

```rust
use drin_ext::{CommandResult, Context, Extension};

#[derive(Default)]
struct Reverse;

impl Extension for Reverse {
    fn command(&mut self, id: &str, input: &str, _cx: &mut Context) -> CommandResult {
        match id {
            "reverse" => CommandResult::Replace(input.chars().rev().collect()),
            _ => CommandResult::Message(format!("unknown command {id}")),
        }
    }
}

drin_ext::export!(Reverse);
```

## 3. Test it natively

Handlers are plain Rust, so ordinary unit tests work and run fast:

```rust
#[test]
fn reverses() {
    let mut host = drin_ext::testing::host();
    assert_eq!(Reverse.command("reverse", "abc", &mut host.context()), CommandResult::Replace("cba".into()));
    // host.fake.logs and host.fake.storage show what the handler logged and stored.
}
```

```bash
cargo test
```

## 4. Build, pack, check

```bash
cargo build --release --target wasm32-unknown-unknown
extkit pack extension.json target/wasm32-unknown-unknown/release/me_reverse.wasm -o reverse.dpx
extkit check reverse.dpx
```

`pack` puts the manifest into the module, checks that the module imports only what the manifest's permissions allow,
and prints the package's SHA-256. `check` validates the package in isolation. Installation also
applies local administrator policy, trusted publisher keys and update continuity rules.

If your manifest asks for the `storage` permission, enable the SDK's `storage` feature
(`drin-ext = { path = "…", features = ["storage"] }`): only then does the module import the storage functions, and
Drin refuses a module that imports more than its manifest declares.

## 5. Run it in the real sandbox

```bash
sample=$(mktemp)
printf 'hello' > "$sample"
extkit run reverse.dpx command reverse "$sample"
rm -- "$sample"
```

The output goes to stdout. A trace goes to stderr: bytes in and out, fuel used, memory, time and the extension's log.
`extkit test reverse.dpx tests/cases` runs every golden test in the folder (see [debugging.md](debugging.md)).

## 6. Load it in Drin while you work on it

Turn on **Developer mode** in the Extensions panel (sidebar → Extensions, or set `"developer_mode": true` in
`settings.json`), then either
run "Developer: Load Extension…" from the command palette or start Drin with:

```bash
drin --extension-dev reverse.dpx some-file.txt
```

The extension gets a **DEV** badge and is not installed. Rebuild and re-pack, and Drin reloads it automatically
within about a second. Open the palette (Ctrl+P), type "Reverse", and run it.

## 7. Ship it

```bash
extkit keygen me                      # once: writes me.secret (keep private) and me.public
extkit sign reverse.dpx --key me.secret
```

Hand `reverse.dpx` to your users. They install it with "Extensions: Install from File…" and see this dialog first:

![The install dialog](images/install-dialog.png)

See [publishing.md](publishing.md) for versioning and key rules, and `examples/extensions/` for complete
examples: `base64` (commands and a setting), `tasks` (a `.todo` format with format, validate and a table preview,
a command, storage and logging), `wordtools` (providers), `paper-theme`, `sql-language`, and `locale-*` packs.
