# INI pilot (Phase 4 measurement, not a recommended install)

Drin's built-in INI support (`formats::ini`) compiled into a sandboxed extension through a thin wrapper, to measure
what moving a built-in parser into the sandbox would cost. **Result: it fails the gate, so INI stays native.** See
`docs/extensions/roadmap.md` and `docs/PERF.md`.

```bash
cargo build --release --target wasm32-unknown-unknown
extkit pack extension.json target/wasm32-unknown-unknown/release/drin_ini_pilot.wasm -o ini-pilot.dpx
extkit run ini-pilot.dpx format sample.inix
```
