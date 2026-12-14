# Debugging extensions

## The fast loop

1. Keep logic in plain Rust functions and unit-test them natively with `cargo test`. `drin_ext::testing::host()`
   provides a fake host (captured log in `host.fake.logs`, in-memory storage in `host.fake.storage`).
2. `extkit run <pkg> <call> [id] <file>` runs one call in the **real** sandbox with the real limits and prints a
   trace.
3. `extkit test <pkg> <cases-dir>` runs golden tests.
4. `drin --extension-dev <pkg>` (Developer mode) reloads the package in the editor every time it changes on disk.

## `extkit run`

```bash
extkit run base64.dpx command encode input.txt
extkit run ini.dpx validate broken.ini
extkit run ini.dpx preview sample.ini --set wrap=0
```

For format, minify, validate, and preview calls, the manifest must declare the requested capability.
A single declared format is inferred. For a package with multiple formats, supply the contribution's format ID
(not the package ID): `extkit run pkg.dpx format my-format input.txt`, or
`extkit run pkg.dpx validate input.txt --format my-format`. An unknown ID or unsupported capability is refused.
The offline MCP `drin_run_dpx` tool uses its `id` argument for the same selection.

Provider calls: `extkit run pkg complete words input.txt` (the prefix is the last word of the input),
`spell dictionary words.txt` (one word per line), `status count doc.md`, `outline headings doc.md`.

stdout gets the result: replacement text, formatted text, diagnostics or the preview as JSON. stderr gets the trace:

```
[call] command: 28 B in -> 36 B out, fuel 105832, memory 1.1 MiB, 0.33 ms
[log]  info  encoding 5 bytes
```

Bytes in and out include the 8-byte envelope header and the JSON meta. `--set key=value` overrides a setting for this
run (the value is read as JSON, or as text if it is not JSON). Exit codes: 0 success, 1 the extension reported an
error (or a case failed), 2 the sandbox refused or disabled it (trap, budget, malformed output, failed check),
64 a usage error.

## `extkit test`

Each `*.case` file in the folder is one test:

```
kind: command encode
--- input
hello
--- expected
aGVsbG8=
```

`kind` is `command <id>`, `format`, `minify`, `validate` or `preview`. A command's `message` result is written as
`message: <text>`. For `validate`, `expected` lists one diagnostic per line as `<severity> <line>:<col> <message>`, or
`ok`. For `preview`, it is the preview JSON exactly as `extkit run` prints it. Text between the marker lines is
compared exactly, without the newline that ends the last line (a single newline ending the result is ignored too).
Each case runs in a fresh instance.

## `extkit highlight`

```bash
extkit highlight sql-language.dpx samples/report.sql
```

prints every token the package's grammar colours in a file, as `line:col-col kind "text"`:

```
1:1-29 comment "-- monthly totals per region"
2:1-7 keyword "select"
4:16-24 string "'closed'"
```

Use it to see which rule won where (the earliest match wins; on a tie, the earlier rule).

## In Drin

* **Extensions panel** (side bar, "Extensions" tab, or "Extensions: Show Installed"): state, permissions,
  contributions, settings, metrics (calls, loads, peak memory, last call's time and fuel) and the reason an extension
  was disabled, with a Re-enable button.

  ![The Extensions panel with an extension's log open](images/extensions-panel.png)
* **Log**: "Show log" under an extension, or "Extensions: Show Log" for the extension of the current format. Each call
  adds a trace line like the one above. Log lines come from `drin_ext::log!` / the `log` import.
* **Developer mode** (Extensions panel, or `"developer_mode": true` in `settings.json`; an admin policy can forbid
  it) enables "Developer: Load Extension…", `--extension-dev <pkg>` (repeatable) and "Developer: Reload Extensions".
  Development extensions are not installed and need no signature. Their storage is in memory only. They reload when
  the file changes.
* **Safe mode**: `drin --safe-mode` (or `--disable-extensions`) starts with no extensions loaded, if an extension
  ever gets in the way.

## Common errors

| Message | Cause | Fix |
|---|---|---|
| `imports drin.storage_get without the storage permission` | the module uses storage (with the SDK: its `storage` feature is on) but the manifest does not ask for it | add `"permissions": ["storage"]`, or turn the SDK feature off |
| `imports env.memset` (or similar) | the toolchain expects a C runtime or WASI | build for `wasm32-unknown-unknown`; for C use `-nostdlib` and provide the function |
| `does not export rp_abi` | not built with the SDK's `export!` | add `drin_ext::export!(YourType);` |
| `ran out of its CPU budget` | an endless loop, or work that is too heavy | check loops; the limits table is in [api.md](api.md) |
| `memory limit` | allocation past `limits.memory_mib` | raise `memory_mib` (up to 64) or stream your work |
| `output is not UTF-8` / `malformed response` | a bug in a hand-written envelope | see [abi.md](abi.md) |
| `manifest: unknown field …` | a typo, or a field from a newer schema | see [manifest.md](manifest.md) |
| `package changed on disk since it was installed` | the installed file was modified | reinstall from the original package |
