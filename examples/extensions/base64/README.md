# Base64 (example extension)

Commands **Base64: Encode** (Ctrl+Alt+B), **Base64: Decode** (Ctrl+Alt+Shift+B), **Base64: Encode (URL-safe)**, and
**Base64: Decode (URL-safe)**, working on the selection or the whole document, plus one setting (wrap column).
Permissions: `document:read`, `document:replace`.

```bash
cargo test                                                     # native unit tests
cargo build --release --target wasm32-unknown-unknown
extkit pack extension.json target/wasm32-unknown-unknown/release/drin_base64.wasm -o base64.dpx
extkit test base64.dpx tests/cases
```
