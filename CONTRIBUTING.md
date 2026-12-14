# Contributing to Drin

Read the [code of conduct](CODE_OF_CONDUCT.md) and [architecture guide](docs/ARCHITECTURE.md).
For a suspected vulnerability follow [private reporting](SECURITY.md). Use the bug
template for ordinary defects. Describe the platform, build and shortest reproducible case
with synthetic files. Never attach real profiles, journals, secrets or private documents.

## Local setup

Follow the [desktop build instructions](README.md#build-and-run). For the full workspace
install Git, rustfmt, Clippy and a C/C++ compiler with CMake for native build dependencies.
Linux integration tests also use Git and bubblewrap in `/usr/bin`, user namespaces and a
bubblewrap build with `--ro-bind-fd`. See [Drin Git](examples/extensions/git/README.md).
Python 3.11+ is used for release scripts. Linux desktop tests need Xvfb, xauth,
xdotool, xclip and the Xfixes development library. Use a test account or isolated
profile for manual testing. Never point scripted editor tests at your own files.

```sh
rustup component add rustfmt clippy
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo check --locked -p drin --no-default-features
cargo test --locked --workspace -- --test-threads=1
cargo test --locked -p app-ui --features agent agent -- --test-threads=1
python3 scripts/distribution-notices.py --check
```

Serialize tests because heap counters are process-wide. For a quick iteration use
`cargo test --locked -p editor-core -- --test-threads=1` or the crate you changed.
The [workflow](.github/workflows/ci.yml) contains the desktop, extension, Android, fuzz
compilation and dependency checks. Build guests with the [SDK guide](docs/extensions/getting-started.md).
Keep API and manifest docs in sync with executable examples.

## Changes and review

- Use a branch and focused commits. Explain the failure, corresponding regression test,
  platforms checked and remaining uncertainty. Document any data migration or recovery impact.
- Keep core editing and I/O independent of the GUI. Use bounded workers for heavy work,
  check the originating revision before applying a result and preserve one-step undo.
- New display text needs localization keys and glyph tests. Check keyboard-only operation,
  both themes, zoom and narrow windows. Measure performance before and after under the
  same conditions and include the workload and raw units.
- Keep existing copyright and license notices. Contribute only work you can license
  under the project's terms. Identify external code, artwork, fonts and any changes.
- Review new dependencies, features, build scripts and licenses. If a lockfile changes,
  run `DRIN_UPDATE_SBOM=1 cargo test --locked -p policy sbom -- --test-threads=1` on Unix,
  then `python3 scripts/distribution-notices.py --update`. Check the staged notices.
  A PowerShell session can set `$env:DRIN_UPDATE_SBOM = "1"` for that test and remove
  it afterward with `Remove-Item Env:DRIN_UPDATE_SBOM`.

Before requesting review, inspect the diff, run the applicable tests and complete
the [pull request template](.github/pull_request_template.md). Release, signing,
privileged CI and repository settings remain maintainer decisions.
