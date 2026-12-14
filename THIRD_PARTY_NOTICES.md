# Third-party notices

Drin contributors license their original work under the MIT license in `LICENSE`.
Third-party code, data and fonts retain their own terms. No affiliation with the
upstream projects or right to use their trademarks is implied.

## What to distribute

Keep this file, `LICENSE`, `SBOM.txt`, `COMPONENTS.tsv` and `THIRD_PARTY_LICENSES.txt`
together with binary distributions. From a clean checkout run
`python3 scripts/distribution-notices.py target/notices` with Python 3.11+ and Cargo.
The first run needs the registry archives. Subsequent runs can use
`CARGO_NET_OFFLINE=true` with those archives cached. The script checks the SHA-256
of each registry archive against the lockfile and reads its notices without
extracting the archive. It includes build, test, optional and cross-platform
components as a conservative superset. A listing does not imply that every
component is linked into each executable.

In source distributions keep `docs/SBOM.txt`, `docs/COMPONENTS.tsv`,
`docs/UPSTREAM-LICENSES.txt` and the original license files in place.
After changing dependencies, extension manifests or fonts regenerate the inventory
with `python3 scripts/distribution-notices.py --update` and inspect the changes.
Any additional terms, notices, source or relinking requirements need review
before publishing a binary. The inventory cannot determine legal obligations.

## Included works

| Work | Attribution and terms |
| --- | --- |
| egui and epaint 0.37.0 | Emil Ernerfeldt and contributors. Drin includes modified sources and bidirectional text layout changes. See `vendor/egui-0.37/README.md`, `LICENSE-MIT` and `LICENSE-APACHE` there. The same project notices cover ecolor, emath and egui-winit 0.37.0. |
| CPU rasterizer | Port of egui_software_backend 0.0.3 to egui 0.37 without the original window glue. Retain both files in `crates/softrender/LICENSE-*`. |
| Inter and JetBrains Mono | Inter Project Authors and JetBrains Mono Project Authors. SIL Open Font License 1.1. Retain `crates/app-ui/assets/fonts/Inter-LICENSE.txt` and `JetBrainsMono-OFL.txt`. |
| Arabic, Japanese and Simplified Chinese locale fonts | Noto Sans Arabic, Noto Sans CJK JP and Noto Sans CJK SC. Google and upstream contributors. Each locale directory under `examples/extensions` includes its own `OFL.txt`. Include the corresponding text with any separately distributed language pack. |
| dispatch 0.2.0 | Steven Sheldon, MIT per the package manifest. The archive contains no separate grant. The standard MIT permission and warranty terms in `LICENSE` apply to this component under its own attribution. |
| Other Cargo packages | Exact versions, declared licenses, sources and archive hashes are in the inventories. The bundle includes upstream notices for crates that omit standalone license files. This includes the inline notice for peak_alloc and the AUTHORS file for r-efi. |
| Optional Agent and test tools | webpki-roots certificate data carries CDLA-Permissive-2.0. The fuzz harness uses libfuzzer-sys with NCSA and LLVM notices. Neither is needed by the ordinary desktop binary. |

## Per-platform binary inclusion

The component inventory (`docs/COMPONENTS.tsv`) is a conservative superset across all three Cargo
graphs (editor, examples, fuzz) and all supported targets. Individual platform release binaries
link only their target's dependency subset:

| Platform binary | Included third-party license families | Platform-specific items & obligations |
| --- | --- | --- |
| Windows (`x86_64-pc-windows-msvc`) | Permissive only (MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, 0BSD, Unlicense, BSL-1.0, Unicode-3.0) + OFL-1.1 (Inter, JetBrains Mono) | Excludes `wayland-protocols-plasma`, `objc2`, `dispatch`, `webpki-roots`, and `libfuzzer-sys`. Ship `LICENSE`, `THIRD_PARTY_NOTICES.md`, `SBOM.txt`, `COMPONENTS.tsv`, and `THIRD_PARTY_LICENSES.txt`. |
| Android (`arm64-v8a`, `x86_64`) | Permissive only + OFL-1.1 (Inter, JetBrains Mono) | Excludes `wayland-protocols-plasma`, `objc2`, `dispatch`, `webpki-roots`, and `libfuzzer-sys`. Ship the same notice bundle alongside the APK. |
| Linux (`x86_64-unknown-linux-gnu`) | Permissive + OFL-1.1 + `wayland-protocols-plasma 0.3.12` (MIT crate embedding KDE `blur.xml` marked `LGPL-2.1-or-later`) | Pulled unconditionally by `winit 0.30.13`'s `wayland` feature (`kwin_blur.rs`). Notice bundle includes protocol copyright notices and `COPYING.LIB`. To satisfy LGPL-2.1 Section 6(a) conservatively for open-source distributions, accompany Linux binaries with complete corresponding source (public repository at the exact `SOURCE_REVISION` commit + `Cargo.lock`, or a companion source archive). |
| macOS (`aarch64-apple-darwin`, `x86_64-apple-darwin`) | Permissive + OFL-1.1 + `dispatch 0.2.0` (MIT per manifest) + `objc2` ecosystem (MIT / Zlib / Apache-2.0) | Excludes `wayland-protocols-plasma`. `objc2` framework bindings are generated from Apple SDK headers; building and distributing macOS binaries requires accepting Apple's Xcode/SDK Software License Agreement (see upstream `objc2/LICENSE.md`). |

## Distribution review and owner sign-off

- **Linux Wayland (`wayland-protocols-plasma` / `blur.xml`).** Whether generated client stubs from
  the 28-line `blur.xml` protocol definition trigger LGPL-2.1 copyleft obligations is a legal
  question. Drin treats this conservatively by bundling `COPYING.LIB`, protocol copyright notices,
  and corresponding-source instructions/archives with Linux releases. Any closed-source downstream
  redistribution, or distribution of Linux binaries while this repository remains private without a
  companion source archive, requires legal counsel review.
- **macOS (`objc2` and `dispatch 0.2.0`).** `dispatch 0.2.0` declares MIT in `Cargo.toml` (Steven
  Sheldon) without a standalone license file in its crate archive; standard MIT terms apply under
  its attribution above. For `objc2`, the repository owner / release publisher must confirm
  acceptance of Apple's Xcode and SDK agreements before distributing macOS binaries.
- **Owner-only determinations.** Automated checks and inventories cannot establish contributor
  title, copyright ownership of original code/artwork, or trademark/patent clearance. The copyright
  owner must confirm publication rights before making the repository public or publishing binaries.
