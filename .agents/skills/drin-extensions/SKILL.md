---
name: drin-extensions
description: >-
  Guides developing, testing, packaging, and sandboxing Drin extensions (.dpx)
  with extkit, WASM ABI v1, data-only packs (themes, grammars, locales), and
  the Linux bwrap Git companion. Use when working in crates/extensions,
  crates/plugin-host, crates/extkit, sdk/drin-ext, or examples/extensions.
---

# Drin Extensions & Sandbox Workflow

## Adding a new extension contribution kind
Update all layers in lockstep:
1. Manifest schema: `crates/extensions/src/manifest.rs`
2. Envelope kind, caps, and decoder: `crates/plugin-host/src/abi.rs`
3. Host imports (if any): permission + exact signature check + caps in `crates/plugin-host/src/imports.rs`
4. Guest SDK trait & dispatch: `sdk/drin-ext` (zero external dependencies; keep `unsafe` confined to `sdk/drin-ext/src/ffi.rs`, `wasm32` only — enforced by `crates/policy`)
5. Runtime/adapter wiring in `crates/extensions` / `crates/app-ui`
6. Developer CLI support: `extkit run` / `extkit test` (and `extkit locale-export` / `extkit install` if applicable)
7. Documentation: `docs/extensions/manifest.md`, `docs/extensions/api.md`, `docs/extensions/abi.md`

Keep data-only contributions (themes, grammars, locales) strictly declarative — zero guest code execution.

## Building, packing & testing example extensions (CI `extensions` job)
Write temporary `.dpx` outputs under `target/ext-check/` so the working tree stays clean:
```bash
cargo build --locked --release -p extkit
mkdir -p target/ext-check

# WASM extensions (base64, tasks, wordtools):
for ext in base64 tasks wordtools; do
  (
    cd "examples/extensions/$ext"
    cargo test --locked
    cargo build --locked --release --target wasm32-unknown-unknown
    wasm="target/wasm32-unknown-unknown/release/drin_${ext}.wasm"
    ../../../target/release/extkit pack extension.json "$wasm" -o "../../../target/ext-check/$ext.dpx"
    ../../../target/release/extkit check "../../../target/ext-check/$ext.dpx"
    ../../../target/release/extkit test "../../../target/ext-check/$ext.dpx" tests/cases
  )
done

# Data-only theme & grammar packs:
for ext in paper-theme sql-language; do
  target/release/extkit pack "examples/extensions/$ext/extension.json" --data-only -o "target/ext-check/$ext.dpx"
  target/release/extkit check "target/ext-check/$ext.dpx"
done
target/release/extkit highlight target/ext-check/sql-language.dpx examples/extensions/sql-language/samples/report.sql
```

## Git companion & Linux `bwrap` sandbox verification
```bash
cargo build --locked --release -p drin -p extensions --bins
mkdir -p target/ext-check
target/release/extkit pack examples/extensions/git/extension.json --data-only -o target/ext-check/drin-git.dpx
target/release/extkit check target/ext-check/drin-git.dpx

# When bubblewrap with --ro-bind-fd is available:
DRIN_REQUIRE_GIT_SANDBOX=1 cargo test --locked -p extensions --test git_review -- --test-threads=1
python3 scripts/git-release-smoke.py --binary target/release/drin --companion target/release/drin-git

# On hosts where bubblewrap (--ro-bind-fd) is unavailable, pass --protocol-only:
python3 scripts/git-release-smoke.py --binary target/release/drin --companion target/release/drin-git --protocol-only
```

## Live debugging flags
* `drin --safe-mode` — start without extensions.
* `drin --extension-dev pkg.dpx` — load a development package (requires Developer mode enabled).
