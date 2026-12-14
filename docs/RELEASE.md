# Drin release, signing, and recovery procedures

This document defines the release versioning policy, deterministic packaging, artifact integrity
and provenance verification, platform signing setup, and user installation/rollback procedures for
Drin's public beta and subsequent releases.

## Download a CI build

Open **Actions → CI**, choose the run for your commit and scroll to **Artifacts**.
[CI](../.github/workflows/ci.yml) runs on pull requests, pushes to `main` and manual dispatch.
CI runs one job at a time. Formatting and supply-chain checks run first, then fuzz target
compilation, extension tests and native tests on Linux, Windows and macOS in that order.
Only after all tests pass does CI build the desktop packages in the same order, followed
by Android. The first failure or cancellation skips the rest. Use **Re-run failed jobs**
after a runner shortage to resume the chain. Each desktop upload follows that platform's
smoke tests. Wait for the full run to pass before relying on all four platforms.
Only run builds from revisions you trust.

- `drin-ci-macOS-Universal` contains both Intel and Apple Silicon slices in each of
  `drin` and `drin-git`. CI runs the tests on `macos-15-intel`, builds the arm64 slice
  separately, combines each executable with `lipo` and applies an ad hoc signature.
  This does not establish Developer ID trust. No separate download is needed for arm64.
- Desktop artifacts named `drin-ci-<OS>-<architecture>` contain release binaries without production signatures,
  checksums and a manifest. Extract the Actions download and run
  `python scripts/release-package.py verify <extracted-directory>` with a trusted checkout.
- `drin-ci-Android-dual` contains `Drin-dual-ci.apk` for arm64-v8a and x86_64, its SHA-256
  checksum, notices and revision. Run `sha256sum -c Drin-dual-ci.apk.sha256` in the download
  directory. The non-debuggable APK uses a disposable signing key. Use a clean emulator
  because different runs cannot upgrade each other. Uninstalling deletes app data.

Checksums detect corruption. They do not establish who built the package.
CI never publishes a release or uses production keys. The separate
[desktop release workflow](../.github/workflows/release.yml) is manually dispatched. It checks that the latest CI run for the
selected commit succeeded before building Linux, Windows and macOS in sequence.
It then downloads the macOS package on an Apple Silicon runner, verifies its checksums,
signatures and architecture slices, and runs the editor help and Git protocol checks.
Require this native check before distribution. A successful Intel CI run alone does
not verify Apple Silicon execution.

## 1. Versioning strategy

Drin uses [Semantic Versioning 2.0.0](https://semver.org/):

- **Public beta prereleases:** `0.1.0-beta.1`, `0.1.0-beta.2`, …
- **Release candidates:** `0.1.0-rc.1`, …
- **Stable releases:** `0.1.0`, `0.1.1`, …
- `scripts/release-package.py` validates strict SemVer syntax before staging any archive.
- Android `versionCode` must strictly increase on every published APK (`DRIN_ANDROID_VERSION_CODE`),
  while `versionName` matches the SemVer string (`DRIN_RELEASE_VERSION`).

## 2. Production build invariants

1. **No development hooks:** Release binaries are built with `cargo build --locked --release -p drin`
   (never `--features dev-tools`). `scripts/release-package.py` inspects the binary and refuses to
   package any executable containing `DRIN_DEV_CONFIG_HOME` or `drin first frame presented`.
2. **No cache contamination:** `.github/workflows/release.yml` deliberately omits `Swatinem/rust-cache`
   so every release binary is compiled from a clean checkout against locked `Cargo.lock` hashes.
3. **Complete legal notices & SBOM:** Every release archive embeds `notices/LICENSE`,
   `notices/THIRD_PARTY_NOTICES.md`, `notices/SBOM.txt`, `notices/COMPONENTS.tsv`,
   `notices/THIRD_PARTY_LICENSES.txt`, and `SOURCE_REVISION` (exact Git commit SHA).
4. **Repository source snapshot:** Linux release runs pass `--source-archive`
   to emit `drin-<version>-src.tar.gz` via `git archive` at the exact `SOURCE_REVISION` commit.
   This excludes dependencies downloaded by Cargo. Verify third-party source and relinking
   requirements separately before distribution.

## 3. Reproducible local packaging and verification

```sh
# Run in Bash on Linux or macOS. In Git Bash on Windows, append .exe to binary paths.
# 1. Build ordinary production release binaries (no dev-tools)
cargo build --locked --release -p drin -p git-companion -p extkit --bins

# 2. Pack and check the data-only Drin Git extension
target/release/extkit pack examples/extensions/git/extension.json --data-only -o target/drin-git.dpx
target/release/extkit check target/drin-git.dpx

# 3. Package deterministic archive, manifest, notices, and SHA256SUMS.txt
python scripts/release-package.py package \
  --version 0.1.0-beta.1 \
  --binary target/release/drin \
  --companion target/release/drin-git \
  --git-dpx target/drin-git.dpx \
  --out-dir target/release-dist

# 4. Independently verify digests, manifest, and required notices
python scripts/release-package.py verify target/release-dist
```

Modifying even a single byte of an archive, `release-manifest.json`, or `SHA256SUMS.txt` causes
`scripts/release-package.py verify` to exit non-zero.

## 4. Platform signing and provenance

Production signing runs only inside the protected GitHub Actions **`release`** environment
(requiring repository-owner approval) via `.github/workflows/release.yml`. Private keys,
certificates, keystores, and passwords are never committed to Git and never substituted with
development credentials.

| Platform | Signing mechanism | Protected environment secrets | Verification command |
| --- | --- | --- | --- |
| **All platforms** | GitHub Artifact Attestations (SLSA provenance via `actions/attest-build-provenance`) | OIDC (`id-token: write`, `attestations: write`) | `gh attestation verify <artifact> --repo illyrianAI/Drin` |
| **Windows** | Authenticode SHA-256 + RFC 3161 timestamp (`signtool.exe`) | `DRIN_WINDOWS_CERT_PFX_B64`, `DRIN_WINDOWS_CERT_PASSWORD` | `signtool verify /pa /v drin.exe` |
| **macOS** | Developer ID Application (`codesign --options runtime --timestamp`) + Apple notarization (`xcrun notarytool`) | `DRIN_MACOS_CERT_P12_B64`, `DRIN_MACOS_CERT_PASSWORD`, `DRIN_MACOS_SIGN_IDENTITY`, `DRIN_APPLE_ID`, `DRIN_APPLE_APP_PASSWORD`, `DRIN_APPLE_TEAM_ID` | `codesign --verify --strict --verbose=2 drin` |
| **Linux** | Detached ASCII-armored GPG signatures (`.asc`) on `SHA256SUMS.txt` and archives | `DRIN_LINUX_GPG_KEY_B64`, `DRIN_LINUX_GPG_PASSPHRASE` | `gpg --verify SHA256SUMS.txt.asc SHA256SUMS.txt` |
| **Android** | Production release keystore via `packaging/android/build-apk.sh --release` (omits `--debug-mode`, refuses `debug.keystore`) | `DRIN_ANDROID_KEYSTORE`, `DRIN_ANDROID_KEY_ALIAS`, `DRIN_ANDROID_STORE_PASS_FILE`, `DRIN_ANDROID_KEY_PASS_FILE` | `apksigner verify --verbose Drin-<version>-dual.apk` |

## 5. Installation, upgrade, uninstall, and rollback

### Windows
- **Install:** Verify `SHA256SUMS.txt` (and Authenticode signature when signed), extract
  `drin-<version>-windows-x86_64.zip` to a user-owned folder (e.g. `%LOCALAPPDATA%\Programs\Drin`,
  paths with spaces are supported), and optionally add that directory to user `PATH`.
- **Upgrade:** Close all running Drin windows cleanly (`Ctrl+Q` / Exit), back up `%APPDATA%\drin`
  if preserving recovery/settings history, and replace the extracted directory contents with the
  verified new release.
- **Uninstall:** Close Drin, delete the installation directory, and (optionally) remove
  `%APPDATA%\drin` if you do not want to retain settings, session, or recovery journals.
- **Rollback:** Close all running Drin instances, keep `%APPDATA%\drin` (including `recovery/`)
  intact, restore the previously verified release archive, and verify recovery on a copy before
  resuming normal work.

### Linux and macOS

On macOS verify both executables after extraction with `lipo -verify_arch x86_64 arm64 drin`
and `lipo -verify_arch x86_64 arm64 drin-git`. Both commands must exit successfully.
The manifest records both Rust targets as a comma-separated pair for Universal archives.

- **Install:** Verify `SHA256SUMS.txt` (and `.asc` / `codesign` / `gh attestation verify`), extract
  the `.tar.gz`, and install `drin` (and `drin-git` if using Drin Git) into `~/.local/bin`.
- **Upgrade / Rollback:** Close all instances cleanly, preserve `$XDG_CONFIG_HOME/drin` (Linux) or
  `~/Library/Application Support/drin` (macOS), replace the executables with the verified target
  version, and launch on a backup copy if rolling back across a crash journal.

### Android
- **Install / Upgrade:** Install a signed APK with `adb install -r Drin-<version>-dual.apk`.
  Upgrading in place requires the same signing certificate and a strictly higher `versionCode`.
- **Rollback:** Export/save any private imported documents before uninstalling; Android forbids
  downgrading `versionCode` in place without uninstalling first.
