# Word Tools (example, providers)

All four provider kinds in one extension: **completion** (Ctrl+Space), **spell checking** (underlines, Ctrl+. for
suggestions), a **word count** in the status bar and a Markdown **outline** (Outline tab).

```bash
cargo test
cargo build --release --target wasm32-unknown-unknown
extkit pack extension.json target/wasm32-unknown-unknown/release/drin_wordtools.wasm -o wordtools.dpx
extkit test wordtools.dpx tests/cases
extkit run wordtools.dpx outline headings README.md
```
