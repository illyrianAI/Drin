---
name: drin-verify-release
description: >-
  Runs Drin's full CI-parity verification, policy/SBOM checks, desktop and Git
  smoke tests, timing guards, and local release installation. Use before
  declaring non-trivial changes done, when acting as the Verifier agent, after
  dependency updates, or after building a release binary.
---

# Drin Verification & Release Gate

> **Tier discipline:** Match verification to change scope — avoid Tier 3 LTO `--release` builds, smoke scripts, and local install unless performance, rendering, packaging, or release is in scope or requested. Tier 0 (docs/skills only) needs only affected doc-contract tests (`drin-docs-wiki`), not Rust workspace builds. Never re-run a tier that already passed on unchanged files; stop and diagnose after 2 failed attempts.

Run the appropriate tier of checks matching the scope of changes. Always report the exact commands executed and any skipped checks.

## 1. Standard CI-parity gate
```bash
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo check --locked -p drin --no-default-features
# Heap counters are process-wide; always serialize workspace tests.
cargo test --locked --workspace -- --test-threads=1
```

## 2. Policy, SBOM & Supply Chain
Run whenever `Cargo.toml`, `Cargo.lock`, `unsafe`, file I/O, or process spawning changes:
```bash
# Regenerate docs/SBOM.txt if Cargo.lock changed:
DRIN_UPDATE_SBOM=1 cargo test -p policy sbom
cargo test --locked -p policy -- --test-threads=1
# If cargo-deny is installed:
cargo deny check advisories bans licenses sources
# Keep fuzz targets compiling:
(cd fuzz && cargo check --locked)
```
> Note: If `policy` tests fail with `NotFound` after moving or reusing a `target/` directory from another path, run `cargo clean -p policy` first to refresh `CARGO_MANIFEST_DIR`.

## 3. Release build, wall-clock guards & desktop smoke tests
```bash
cargo build --locked --release -p drin
cargo test --locked --release --workspace -- --ignored --test-threads=1
```
Linux desktop smoke checks (isolated profiles; never touch real user config/session):
```bash
# 1. Preserve the ordinary release binary before building --features dev-tools
mkdir -p target/desktop-metrics
cp target/release/drin target/desktop-metrics/drin

# 2. X11 window & clipboard smoke
cargo build --locked -p native-dnd --example x11-cursor
python3 scripts/window-smoke.py --binary target/desktop-metrics/drin --check-clipboard

# 3. Input frame measurement & dev-tools desktop smoke
cargo test --locked --release -p app-ui --lib input_frame_measurement -- --ignored --nocapture --test-threads=1 > target/desktop-metrics/input.log
cargo build --locked --release -p drin --features dev-tools
xvfb-run -a python3 scripts/desktop-smoke.py \
  --binary target/release/drin \
  --release target/desktop-metrics/drin \
  --input-log target/desktop-metrics/input.log \
  --output target/desktop-metrics/desktop.json

# 4. Native OS clipboard round-trip
DRIN_TEST_OS_CLIPBOARD=1 xvfb-run -a cargo test --locked --release -p app-shell --lib native_clipboard_first_use_round_trip -- --ignored --test-threads=1
```
For Wayland/DND changes, also run `scripts/wayland-dnd-smoke.py` and `scripts/gnome-dnd-smoke.py`.

## 4. Local installation (after release builds)
Drin is the user's default app for `text/plain`, Markdown, JSON, and CSV. **NEVER** install a `--features dev-tools` binary to `~/.local/bin/drin`; always build an ordinary release binary immediately before installing (or install from `target/desktop-metrics/drin`):
```bash
cargo build --locked --release -p drin
install -m755 target/release/drin ~/.local/bin/drin
```
(Desktop MIME setup is already installed via `packaging/drin.desktop`; leave `text/html` on the browser.)

## Verification checklist
- [ ] `fmt`, `clippy` (default + `--all-features`), and `--no-default-features` pass with zero warnings.
- [ ] `cargo test --locked --workspace -- --test-threads=1` passes.
- [ ] `docs/SBOM.txt` matches `Cargo.lock` if dependencies changed.
- [ ] For UI/editor changes: `idle_tests`, `frame_tests`, and `tab_memory_tests` pass (`drin-perf-bench` / `drin-ui-i18n`).
- [ ] For performance-sensitive changes: `docs/PERF.md` is updated with before/after measurements.
- [ ] Affected docs and test-enforced doc contracts (`drin-docs-wiki`) are updated and synced.
- [ ] Relevant extension checks (`drin-extensions`) or UI glyph/headless checks (`drin-ui-i18n`) ran for affected areas.
