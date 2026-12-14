# Task Lists (example extension)

A `.todo` format (`[ ] open`, `[x] done`, `# heading`) with **Format Document**, validation with line:column
errors, a table preview, a **Tasks: Show Progress** command, a setting (the done mark) and the `storage` permission
(it remembers the best progress seen). Shows every ABI 1 (`api: 1`) contribution kind.

```bash
cargo test
cargo build --release --target wasm32-unknown-unknown
extkit pack extension.json target/wasm32-unknown-unknown/release/drin_tasks.wasm -o tasks.dpx
extkit test tasks.dpx tests/cases
```
