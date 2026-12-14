#!/usr/bin/env bash
# Merge the ordinary Intel build with the Apple Silicon build before production signing.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Darwin && $(uname -m) == x86_64 ]] || {
    echo "Expected an Intel macOS build host" >&2
    exit 1
}
rustup target add aarch64-apple-darwin
cargo build --locked --release --target aarch64-apple-darwin -p drin -p git-companion --bins
mkdir -p target/universal
for name in drin drin-git; do
    out="target/universal/$name"
    lipo -create "target/release/$name" "target/aarch64-apple-darwin/release/$name" -output "$out"
    codesign --force --sign - "$out"
    codesign --verify --strict --all-architectures "$out"
    lipo -verify_arch x86_64 arm64 "$out"
    lipo -info "$out"
done
target/universal/drin --help
python3 scripts/git-release-smoke.py --protocol-only --binary target/universal/drin --companion target/universal/drin-git
