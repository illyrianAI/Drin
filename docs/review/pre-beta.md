# Drin pre-beta audit · 13–14 December 2026

**NO-GO for public distribution.** The branch fixes reproducible failures, including paths
that could lose unsaved work. Release approval still needs evidence about distribution
rights, hosted platform checks and artifact provenance. [Draft PR #3](https://github.com/ErvisTusha/Drin/pull/3)
is for review. No tag, release, signing operation with project keys, history rewrite or
visibility change was made.

## Scope and evidence

The baseline was clean `main` at `2cdead01a5d1871c34250a69f3da803f2d60109e`, matching
the remote. Its history contained 251 commits. The two earlier reviews concerned
[extensions](https://github.com/ErvisTusha/Drin/pull/1) and
[resource use and document preservation](https://github.com/ErvisTusha/Drin/pull/2).
Both were closed. There were no open PRs at intake. The candidate is the
`codex/pre-beta-audit` branch. The production changes through `b4a87f3` were tested on
x86-64 Linux with Rust 1.100.1. Commit `c0ef571` changes only Windows code and passed
Windows-target Clippy and the native FFI policy test. Line references use the candidate
unless marked as baseline. Crate-relative paths start at `crates/<name>/src`.
Integration tests live in `crates/<name>/tests`.

Inventory and pattern checks covered tracked paths, Rust modules, three lockfiles,
vendored sources, manifests, assets, scripts and Markdown. The baseline had 1,041 files.
The candidate has 1,061 files, including 737 Rust files totaling 280,507 lines.
The vendored subtree accounts for 184 Rust files and 80,179 lines. The root workspace
has 25 members.
Manual review concentrated on document identity, writes, recovery, resource limits,
search semantics, permissions, release inputs and changed code. Independent reviews of
the changes identified the symlink alias case, search discrepancies, optional-feature
coverage, notice portability, temporary CI key handling and terminal process cleanup. Those issues were incorporated.
This is a repository-wide inventory and risk-based review. No claim is made that a human
has verified every line, algorithm origin or dependency implementation.

## Findings and fixes

The evidence in each row identifies the failure or gap, its effect and the verification
used. P0 covers potential data loss or a critical release gate. P1 covers major failures,
P2 moderate issues and P3 smaller corrections. Open decisions are listed separately.

| ID and status | Location | Cause and impact | Change and verification |
|---|---|---|---|
| P0-1 · fixed | `app-ui/app.rs:826–837`, `app-ui/app/close_tests.rs:31` | Returning from the desktop event loop unconditionally cleared recovery even without confirmed quit. A dirty revision could disappear. | Sync dirty windows on an unexpected exit. Clear only on approved quit. A simulated exit restores the newest revision. Actual OS logout remains untested. |
| P0-2 · fixed | `app-ui/window/dialogs.rs:17,186,309–322`, `window/dialogs/tests.rs:168` | A delayed Save As response tracked the tab across reload without checking its revision. It could write or close the replacement document. | Carry the UID and revision through the picker. The reload regression verifies no destination write and no close. |
| P0-3 · fixed within the portable API | `app-ui/dialog/mod.rs:544–578`, `window/dialogs.rs:235`, `window/export.rs:183,314` | A fresh stamp taken after consent could authorize replacing different contents. | Preserve the reviewed stamp, including absence. Invalidate stale consent. Tests at `dialog/tests.rs:109`, `window/dialogs/tests.rs:247` and `window/export_tests.rs:177` cover changed and missing files. See the residual rename window below. |
| P0-4 · fixed for tested identities | `app-ui/app.rs:328`, `window/save_jobs.rs:20–49`, `tab/disk.rs:90–110,496` | Peer state omitted clean tabs and a successful save through a link could retain an alias. Another tab could write the same file. | Check open destinations before save hygiene. Use the verified saved identity used by Open. Tests at `app/close_tests.rs:16` and `window/dialogs/tests.rs:194,219,272` cover same-window, cross-window, closed peers and symlinks. |
| P0-5 · distribution hold | `Cargo.toml:6–9`, `LICENSE:1`, `THIRD_PARTY_NOTICES.md:1–44`, `scripts/distribution-notices.py:33–151` | The root declared MIT without supplying its grant. The editor-only SBOM omitted other graphs and font terms from binary packages. | Added the grant consistent with workspace metadata, a component inventory and bundled notices. The inventory check covers 350 entries. Owner review of rights and downstream obligations is still required. |
| P1-1 · fixed dependency exposure | Baseline `Cargo.lock:2204`, candidate `Cargo.lock:2036`, `fuzz/Cargo.lock:404` | Three RustSec advisories matched serde_json 1.0.154. The editor processes untrusted JSON. A version match alone does not demonstrate a reachable exploit. | Updated to 1.0.157 and refreshed affected lockfiles. All three graphs passed advisory checks. See the advisory links below. |
| P1-2 · fixed | `git-companion/sandbox.rs:256–260,369–374` | The isolated loader could not find a system library on merged-/usr Linux. 24 Git review tests, an index test and an Agent integration test failed. | Use only the existing read-only library mounts via a fixed loader path. All 24 review cases passed. No new mount, network access or host environment inheritance. |
| P1-3 · fixed | `editor-core/search.rs:372,448,623,764`, `app-ui/tab/search.rs:46,223` | Restarting the matcher inside a selection or cutting off a greedy expression could replace text absent from Find. For `banana`, `ana` and bytes 2..6 the counts were zero and one. | Filter complete document matches consistently for single, capture, bulk and parallel paths. See `editor-core/tests/search_differential.rs:155`, `search_parallel.rs:498` and the one-step undo tests. |
| P1-4 · fixed with a measured cost | `plugin-host/host.rs:94–105,218–227`, `plugin-host/tests/abi.rs:46–65` | A cold translation inside a partially consumed wasmi execution slice trapped on a 1,170-byte PDF. Native-only tests missed it. | Translate on worker load, bound raw input too and keep execution metering. The cold-function regression failed before and passed after. All 16 ABI tests and the packaged PDF round trip passed. Cold-load cost increased. |
| P1-5 · fixed | `editor-core/lines.rs:122,329,355`, `buffer.rs:165`, `smart.rs:48` | Whole-line copies before budget checks, repeated offset conversions and unnecessary pairing checks cost memory and latency on giant lines. | Use rope metadata, stream indentation and trimming, and avoid redundant work. Heap guards in `editor-core/tests/memory_history.rs:10,28` and paired measurements below verify the change. |
| P1-6 · fixed locally | `.github/workflows/ci.yml:1–36,78–151,175–205`, `deny.toml:4–34` | Mutable action references, partial graph coverage, sandbox fallback and incomplete package contents weakened release evidence. | Pin actions and scanner digests, disable checkout credential persistence, require full Git smoke, isolate temporary signing material, run codec checks first and bundle notices. Actionlint and local equivalents were used. Hosted execution is a separate gate. |
| P1-7 · cross-build fixed | `terminal/pty/unix_ffi.rs:32–47`, `git-companion/sandbox/portable.rs:242–267` | The macOS build failed with E0599 because rustix omits the close-on-exec flag from Darwin's PTY flags. Windows-only environment edits also left an unnecessary mutable binding on macOS. | Open the Darwin master with close-on-exec in the original system call, following [Apple's implementation](https://github.com/apple-oss-distributions/Libc/blob/main/stdlib/grantpt.c#L42-L47). Restrict mutability to Windows. The macOS desktop check and both cross-target Clippy runs passed. |
| P1-8 · fixed on Linux | `terminal/pty/unix_ffi.rs:51–88,167–176` | Plain descriptor duplication cleared close-on-exec. Other spawned children could inherit terminal streams. Allocating the reader after spawning could also leave a shell behind on allocation failure. | Duplicate atomically above standard streams and reserve the reader first. The reader flag assertion failed before. Both persistent descriptors now pass and all three shell streams are still terminals. |
| P2-1 · fixed | `Cargo.lock:1628,2006`, `fuzz/Cargo.toml:1–7`, `deny.toml:24–33` | Four distinct yanked versions plus an unlicensed harness and unreviewed tool/data license expressions failed policy. | Updated serde, serde_core, serde_derive and pin-project-lite. Declared the harness license, restricted new allowances to named packages and verified all three graphs. |
| P2-2 · fixed | `crates/app/Cargo.toml:14–19`, `crates/app-ui/Cargo.toml:10–14`, `crates/agent/Cargo.toml:15–18`, `crates/app-shell/Cargo.toml:16–22`, `app-shell/window.rs:55–65` | A locked feature pulled HTTPS code into the default build. Optional clipboard and platform verifier feature edges inflated the lock. The dependency budget exceeded project limits. | Make Agent opt-in at compile time and keep it locked. Use the existing WebPKI provider in that build. Preserve native backends and set the Wayland app ID directly. Restored the 300 external and 325 total exclusive limits at `crates/policy/tests/policy.rs:286–301`. Minimal, optional Agent, all-feature and dependency checks passed. |
| P2-3 · fixed | `workspace/search.rs:338–361`, `editor-core/search.rs:372`, `search/count.rs:145` | Repeated string growth inflated excerpt cost. Filtering empty matches before checking the upper boundary visited the suffix unnecessarily. | Copy one UTF-8-safe excerpt using the existing memchr dependency. Preserve empty matches until the boundary check. The anchor case went from 13 cursor advance checks to zero. Multibyte parity and the original large-line guard passed. |
| P2-4 · fixed | `app-ui/app.rs:499`, `panels/welcome.rs:191`, `window/settings/rows.rs:472` | Recovery information implied protection when storage could be unavailable. | Surface journal availability and safer guidance. Updated bundled translations, locale contracts and all three external packs. See `window/settings/tests.rs:37` and the pack checks. |
| P2-5 · fixed | `app-ui/doc_view/tests.rs:402–431,522–765`, `panels/terminal/view.rs:682` | Two PDF tests returned success without fixtures and timeouts could print a message while passing. Examples embedded workstation-specific paths. | Use self-contained illustrated PDFs by default, require actual settling, assert 30 search hits and remove private path output. Fifteen focused tests passed with and without development rendering. The final-page test requires the decoded texture on page 30. |
| P2-6 · fixed in tree | `SECURITY.md:1–23`, `CODE_OF_CONDUCT.md:1–18`, `CONTRIBUTING.md:1–48`, `.github/ISSUE_TEMPLATE/bug_report.md:6` | There was no root private reporting path or contributor intake contract. | Added the address supplied by the requester, sanitized intake templates, conduct policy, changelog and contributor guidance. No message was sent to test delivery. |
| P2-7 · fixed on Linux | `scripts/window-smoke.py:80–117`, `scripts/wayland-dnd-smoke.py:91–108`, `scripts/gnome-dnd-smoke.py:146–161` | The old drag started at x=145 inside the first tab. The forwarded file was present but tabs were out of order. The Wayland pixel comparison sampled an inactive tab against an active background. | Start on the active second tab at x=205. Verify the exact three-path order. X11 and Sway passed with the original alpha tolerance. GNOME uses the same corrected position and needs a native run. |
| P2-8 · fixed | `extkit/pack.rs:63–81,163–168`, `extkit/main.rs:19`, `extensions/install.rs:25–30` | The CLI claimed every installation check while omitting the profile's policy and trust keys. Packaging and signing cloned the package and signing recomputed the hash. | Distinguish static validation from authorization. Write the exact inspected bytes through a read-only accessor. Verify buffer identity, hash, signature, policy refusal and CLI output in `extensions/install_tests.rs:25–70` and `extkit/tests/cli_e2e.rs:116–122`. |
| P2-9 · corrected | `examples/extensions/git/README.md:68–71`, `docs/ARCHITECTURE.md:72–73`, `docs/SECURITY.md:13`, `docs/extensions/README.md:68–70` | The recipe selected a crate without the Git executable and could skip sandbox testing. File-mode wording overstated Windows guarantees. | Select the companion binary's owning crate, require the sandbox on Linux and distinguish Unix modes from inherited ACLs. Both Git entry points passed package smoke. |
| P2-10 · fixed on Linux | `terminal/pty/unix_ffi.rs:102–133,167–192` | A single nonblocking exit check could miss a terminating shell. Dropping the handle could also signal a group after its leader's PID was released. The live-child test still observed the PID after three seconds. | Check liveness before signalling and collect a pending exit off the UI thread. The regression passes with no later UI poll. Repeated cleanup after normal exit sends no signal. If the OS refuses a cleanup thread, the last handle waits synchronously. |
| P2-11 · fixed in code, native check pending | `terminal/pty/windows_ffi.rs:44–77,127–140,194–204,251–256` | The first raw pipe pair lacked an owner when creation of the second pair failed. The early return leaked handles. | Give each successful allocation an owner. Keep console ends through child creation and preserve the OS error before cleanup. The Windows test checks that dropping a read end closes it. Cross-target Clippy compiled the test. No native allocation failure was induced. |
| P3-1 · corrected, native Windows check pending | `build-release.bat:39,63,77`, `packaging/drin.desktop:1–12` | Paths containing spaces could break MSVC discovery and expansions. The desktop entry listed both Utility and Development as main categories. | Quote the path test and use delayed expansion for output. Removed Development. Checked the desktop file with desktop-file-validate. The batch file was reviewed statically. |
| P3-2 · fixed | `sdk/drin-ext/src/lib.rs:4`, `vendor/egui-0.37/crates/egui/README.md:278,358`, `docs/extensions/security.md:11–30` | Rustdoc warned of a missing symbol. Three vendor references led outside the retained tree. The allowed-import list omitted cancellation and progress. | Linked the real method and local sources, corrected the capability text and installation instructions. Strict rustdoc and the tutorial scaffold, build, check, run and golden test passed. |

## Security and privacy

- **Dependency exposure.** The three matches involved validation of raw JSON values,
  stack exhaustion during value parsing and invalid error text, respectively.
  [RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html),
  [RUSTSEC-2026-0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html) and
  [RUSTSEC-2026-0659](https://rustsec.org/advisories/RUSTSEC-2026-0659.html)
  are the identifiers used for counting. The same matches in two graphs count once.
  No separate CVE identifiers or attack paths were inferred. The database snapshot
  was [the December 11 revision](https://github.com/RustSec/advisory-db/commit/9af89d8dc6de67777f9d58b78106c8add835ea2b),
  which matched upstream HEAD when checked. Local audit coverage
  stops at that snapshot. The editor has no built-in remote update service.
- **Credentials.** Gitleaks 8.30.1 used 100% redaction on reachable Git history and
  source snapshots including tracked tests, documentation and logs. The initial scan
  processed 250 non-merge commits. The scan through `b4a87f3` processed 264.
  No matches were reported. A direct scan of an executable read zero bytes, so
  separate scans used printable strings of at least eight bytes from the Linux editor
  binaries, Git companion and extkit. This cannot rule out encoded data, images,
  deleted remote refs, provider logs, secrets stored by Actions or other machines.
  No credential was confirmed exposed. [SECURITY.md](../../SECURITY.md) records
  revocation, rotation, access review and coordinated cleanup if one is discovered.
- **Trust and isolation.** Desktop authorization centers on local filesystem rights,
  extension consent, pinned hashes, publisher keys and administrative policy.
  The package walker, strict manifest, exact import signatures, activation checks,
  key continuity, quota, malformed output and cancellation tests exercise separate
  boundaries. See `plugin-host/package.rs:8,104`, `imports.rs:155–174`,
  `host.rs:140–202`, `extensions/loader.rs:40–78` and `install.rs:60–103`.
  Valid signatures establish continuity with a key. The user must still trust the
  supplied functionality. Decompression, parser and memory budgets operate at different
  levels. Guest memory limits exclude host compilation and retained UI objects.
- **Native trust.** Policy checks confine first-party unsafe code, file writes,
  network and process creation to enumerated boundaries. See
  `crates/policy/tests/policy.rs:122–266,359–428,504–525`. Allocator trimming, DND,
  PTYs, Android's entry point and guest imports remain explicit review surfaces.
  The opt-in terminal has the user's authority. The Unix descriptor
  and handle lifetime fixes address resource inheritance and cleanup (CWE-404).
  See [Rust's process lifetime notes](https://doc.rust-lang.org/std/process/struct.Child.html#warning)
  and [Microsoft's console teardown guidance](https://learn.microsoft.com/en-us/windows/console/creating-a-pseudoconsole-session). Windows Git process controls differ
  from Linux namespaces. The separate stdio MCP server exposes the selected root
  to its client. Permissions and plaintext profile data are described in the
  [security model](../SECURITY.md). No live credentials, network provider or account
  login was used to test the experimental Agent.
- **Remaining failure boundaries.** The stale-destination checks address a class of
  time-of-check/time-of-use errors (CWE-367). The final check in `app-io/files.rs:579–588`
  and replacement remain separate operations. Portable metadata and canonicalization
  cannot guarantee identity through arbitrary concurrent changes, hard links or all
  filesystem aliases. File-by-file atomic replacement gives no multi-file transaction.
  Fault-injection tests at `app-io/files.rs:1051–1076` preserve the original across
  flush, sync and rename failures. No physical disk exhaustion, power cut or system
  OOM event was induced. Journals are unencrypted and protect only completed checkpoints.

## Licensing, intellectual property and dependencies

[The root SBOM](../SBOM.txt) enumerates all 318 locked packages. The
[expanded inventory](../COMPONENTS.tsv) deduplicates three graphs into 332 package
versions, including 297 registry archives and 35 local packages. Five fonts and 13
manifests bring it to 350 entries. All archive checksums were checked against the
lockfiles. The generated bundle contains 263 distinct notice texts. Local package
rows use a path in place of a registry digest. The revision identifies their source.
OS libraries, externally installed Git, bubblewrap, system SDKs, compilers and CI
services are prerequisites outside the Cargo inventory. This inventory covers source inputs and extra notices.
The set of dynamically loaded libraries depends on the target system.

- **Confirmed gaps and remediation.** The editor lock shrank from 312 to 291 registry
  packages. All three locks passed advisories, bans, licenses and sources with
  cargo-deny 0.22.2. The original package license gate rejected certificate data and
  fuzzer runtime terms. Only webpki-roots and libfuzzer-sys get the corresponding
  scoped allowances. The latter is a testing tool. Preserve the upstream data terms
  and compiler-runtime notices. See [CDLA-Permissive-2.0](https://cdla.dev/permissive-2-0/)
  and [NCSA](https://opensource.org/license/ncsa).
- **Distribution obligations.** MIT matches the declared first-party license.
  Preserve attribution and applicable terms, including the vendor modifications
  and third-party notices. The graph contains multiple SPDX choices. For example,
  self_cell offers Apache-2.0 and r-efi offers MIT. Those alternatives do not
  relicense the editor. Keep the font licenses with embedded and separately shipped
  fonts and review reserved names before modifying them. See the
  [MIT text](https://opensource.org/license/mit),
  [Apache license](https://www.apache.org/licenses/LICENSE-2.0) and
  [SIL Open Font License](https://openfontlicense.org/open-font-license-official-text/).
- **Source and assets.** Retained the egui and epaint fork's MIT and Apache notices
  and the software renderer's port attribution. The Windows icon resource uses
  `crates/app/build.rs:1–30` and `app-shell/icon/pixels.rs`. All 25 tracked PNGs
  were under documentation, including historical test evidence. Identical frames
  and the two identical locale license files were kept for their distinct purposes.
  The five font files total 4,161,020 bytes. The package manifest is the available
  license evidence for dispatch 0.2.0. See [the notice map](../../THIRD_PARTY_NOTICES.md)
  and [supplemental upstream texts](../UPSTREAM-LICENSES.txt).
- **Owner/legal review.** The MIT declaration of wayland-protocols-plasma 0.3.12
  does not settle the terms of the embedded KDE blur protocol XML. Its source
  names LGPL-2.1-or-later. The notice bundle carries protocol notices and COPYING.LIB.
  The effect on generated bindings, linked artifacts, corresponding source or
  relinking materials must be determined for the shipped build. See
  [KDE's XML](https://github.com/KDE/plasma-wayland-protocols/blob/master/src/protocols/blur.xml)
  and [winit's KWin integration](https://github.com/rust-windowing/winit/blob/e9809ef54b18499bb4f2cac945719ecc2a61061b/src/platform_impl/linux/wayland/types/kwin_blur.rs#L6-L7).
  For Apple builds review [objc2's SDK note](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md)
  and the applicable SDK agreement. No infringement was established. Automated
  checks cannot establish contributor title, independently trace every copied
  algorithm or screenshot, or clear patents, branding and trademarks.
- **Build trust.** All three graphs together declare 54 registry packages with
  custom build targets and 13 with procedural macros. These can execute in the
  build environment. Examples include aws-lc-sys, ring, libfuzzer-sys and the
  Wayland scanner. The ordinary Linux build tree excludes the Agent's network
  libraries. Cargo-deny still reports duplicate versions and graph-specific unused
  allowances. Twenty package names have multiple versions in the root lock.
  Platform and parser API constraints need coordinated upgrades. No warning was
  suppressed or major version forcibly unified. A registry license or clean
  advisory scan does not establish active maintenance or safe build-script behavior.

## Architecture, business logic and cleanup

[Architecture and data flow](../ARCHITECTURE.md) maps launchers, ownership and APIs.
The primary boundary is between mutable UI state and results produced from snapshots.
A path selects a destination, a UID follows a document across transfers, and a revision
selects its content. Each matters independently. A user approving a dialog has authorized
one observed operation. A later worker must still check that authorization. The four
document-safety fixes apply this rule without replacing the save or journal architecture.

| Area | What was reviewed | Residual limits |
|---|---|---|
| Launch and recovery | Lease before restore, bounded mailbox, window promotion, shutdown and journal cleanup. The crash test formats, saves, kills and restores with an isolated profile. | Native session manager ordering and locks on remote filesystems need platform evidence. |
| Editing and I/O | Rope indexing, Unicode boundaries, history, streamed writes, dirty-state preservation and folder replacement. The matching model covers captures, greedy expressions, overlaps and undo. | Full-context regular expressions may scan a whole document even for a small selection. A match or an edit cannot be promised constant latency. |
| Formats and documents | Parser limits, malformed Office and PDF cases, conversion, lazy page loading, revision checks, cached textures and paged huge-file inspection. | Round trips do not guarantee full Office or PDF fidelity. Two tiny image resources exercise final-page identity in the generated PDF. The cache-pressure tests use accounting fixtures. High-resolution scan pressure needs a separate corpus. |
| Desktop and Android | CPU rasterizer, event parking, clipboard, transfers, resize, tab-cache eviction, Android import and lifecycle paths. | Compilation cannot validate actual SAF providers, desktop compositors, IME behavior or mobile recovery. |
| UI and accessibility | 60 headless checks for Find, welcome, settings and extensions. Inspected rendered dark Welcome, light Settings and the Save As overwrite warning. Covered shortcut routing, narrow layouts, zoom, bundled glyphs and language-pack validation. | Real assistive technology, user testing, physical high-DPI screens and multi-monitor transitions remain unverified. No accessibility conformance claim. |
| Native integrations and tools | Local Git staging, review and stash, opt-in terminal, isolated Agent, stdio MCP, SDK scaffolding and package validation. | No live cloud access, external Git transport or remote installation tested. Administrative policy and signed update continuity remain local installation decisions. |

**Cleanup.** Removed redundant line materialization, package copies, repeated hashing and
unused feature edges. No new Rust dependency was introduced. Kept platform-specific
code, examples, public APIs and test fixtures with demonstrable uses. All four
`unimplemented!` calls are in one vendored doc example
(`vendor/egui-0.37/crates/egui/src/widgets/text_edit/text_buffer.rs:221–224`).
The six first-party Rust TODO hits are strings in extension tests. The 92 vendored
TODO markers were retained with their upstream context. The UI and document codecs still contain large modules. For example, 107
of 193 UI Rust files exceed 300 lines, including tests. This is a maintainability
indicator. No unrelated module split or elimination of generated evidence was attempted.

## Verification ledger

The Linux host was a shared Core i5-9300H with eight logical CPUs. Rust tests used
one test thread. Package caches were available for locked offline builds. Tests with
their own process-wide heap counters were serialized. The following are separate
runs with overlapping coverage. Totals are never summed across suites.

| Check | Result and scope |
|---|---|
| Baseline | The initial run reported 1,844 passes, 28 failed tests and 13 ignored. Of the failures, 26 were Git-related and one was the 20 s huge-line guard at 20.85 s under load. The CLI locale test read fixtures changing during the run. Six rustdoc targets also reported missing crate artifacts. In a separate pristine archive, all three CLI and 17 policy tests passed and all six rustdoc targets built with zero doc examples. The initial aggregate is a contaminated observation. |
| Rust quality | Formatting, Clippy with warnings denied in normal and all-feature configurations, strict rustdoc, the minimal desktop build and 12 optional Agent tests passed. An early Clippy clone warning and a broken SDK doc link were corrected. |
| Cross-target checks | Android arm64 and x86-64 launchers compiled. The default macOS arm64 and Windows x86-64 MSVC desktop targets passed Cargo checks. Strict Clippy covered the desktop executable, terminal and Git companion with all their targets on both desktop triples. The builds checked types and configuration. They did not link or execute native applications on those platforms. All four fuzz targets compiled. |
| Workspace | Two serial passes through the editor and loader changes each reported 1,878 passed, 0 failed and 13 ignored. Intermediate builds overlapped terminal test development. The last run included both new Unix PTY regressions and reported 1,880 passed, 0 failed and 13 ignored. It took 423.454 seconds. |
| Release measurements | The clipboard, 144 MiB editable open, generated PDF renders and input-frame tests ran in isolation. Peak extra memory for the 144 MiB open was 162 MiB. Headless input median/p95 was 325/493 µs at 1 KiB and 333/397 µs at 1 MiB. The 100,000-mutant test and both provider/activation guards passed. |
| Desktop | Xvfb passed clipboard, alpha 128 at two positions, detach, merge, Escape, exact unsaved contents, Unicode forwarding, safe-mode refusal, final-window behavior and the separate format/save/kill/restore smoke. Headless Sway passed both preview positions, detach/merge, Escape, Unicode file drops, deduplication and remote URI rejection. Sway's optional wallpaper utility was absent. The oracle used the captured background. |
| UI evidence | The initial PNG request used a missing directory and the harness aborted. After creating the output directory 60 tests passed. The focused PDF and texture suites passed 15 checks in both standard and development configurations. Page 30 had a decoded texture and returned to a 2 s repaint delay. |
| Extensions | 27 native example tests, seven wasm32 builds and 31 golden cases passed. DOCX, ODT, RTF and PDF round-tripped in the release sandbox. Checked data packs, three locales with fonts, signing with a disposable key and SQL highlighting. The reverse tutorial built, tested, packed, checked and produced `olleh` from `hello`. |
| Git and distribution | 24 integration tests with the sandbox required, plus both embedded and standalone companion smoke paths passed. The 7,978,522-byte Linux test archive contained both executables, a checked data pack, five notice files and a source revision. Its SHA-256 verified. The checksum shared the build environment and cannot authenticate its publisher. |
| Local install and rollback | Installed the Linux binary into a temporary home with spaces, opened both README samples and quit cleanly with unchanged files. Replaced the baseline with the candidate and then the baseline again. Each restored the same Unicode path through the same isolated session and preserved UTF-16 and CRLF bytes. Only clean shutdowns and one format were exercised in the switch test. |
| Reproducibility | A fresh authenticated GitHub clone of the branch through `10bdd9a` resolved the lock and matched the notice inventory. Separate fresh local source snapshots were used for release builds. An anonymous checkout of this private repository is unavailable. No system editor was replaced. The fresh Linux build tree differed from the final production commit only in changelog text and the Windows-only file. |
| Unavailable evidence | No native Windows or macOS launch, Android APK, emulator or physical device, live GNOME session, long-running coverage-guided fuzzing or physical power-loss test. No signed release was produced. Some earlier jobs were terminated externally. Only completed replacement runs count. |

These commands identify the principal checks. Use [the CI workflow](../../.github/workflows/ci.yml)
for exact package and codec commands and [the contributor guide](../../CONTRIBUTING.md)
for prerequisites. The independent release test groups cover all 13 ignored cases.
Only run clipboard tests on an isolated display.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps
cargo check --locked -p drin --no-default-features
cargo test --locked --workspace --no-fail-fast -- --test-threads=1
cargo test --locked -p app-ui --features agent agent -- --test-threads=1
DRIN_REQUIRE_GIT_SANDBOX=1 cargo test --locked -p git-companion --test git_review -- --test-threads=1
cargo check --locked --target aarch64-linux-android --target x86_64-linux-android -p drin-android
cargo check --locked --manifest-path fuzz/Cargo.toml
for target in aarch64-apple-darwin x86_64-pc-windows-msvc
do
  cargo clippy --locked --target "$target" -p drin -p terminal -p git-companion --all-targets -- -D warnings
done
cargo test --locked --manifest-path examples/extensions/Cargo.toml -- --test-threads=1
cargo build --locked --release --target wasm32-unknown-unknown --manifest-path examples/extensions/Cargo.toml --workspace
cargo build --locked --release -p drin -p git-companion -p extkit --bins
DRIN_TEST_OS_CLIPBOARD=1 xvfb-run -a -s '-screen 0 1800x1000x24' cargo test --locked --release -p app-ui -p app-shell --lib --no-fail-fast -- --ignored --test-threads=1 --nocapture
cargo test --locked --release -p extensions --test budgets --test hostile --no-fail-fast -- --ignored --test-threads=1 --nocapture
cargo test --locked --release -p editor-core -p formats -p workspace --test perf_guards --test memory_ndjson --no-fail-fast -- --ignored --test-threads=1 --nocapture
cargo build --locked -p native-dnd --example x11-cursor --example wayland-pointer
python3 scripts/window-smoke.py --binary target/release/drin --check-clipboard
python3 scripts/wayland-dnd-smoke.py
python3 scripts/git-release-smoke.py --binary target/release/drin --companion target/release/drin-git
python3 scripts/distribution-notices.py --check
for manifest in Cargo.toml examples/extensions/Cargo.toml fuzz/Cargo.toml
do
  cargo-deny --config deny.toml --locked --all-features --manifest-path "$manifest" check advisories bans licenses sources
done
gitleaks git --redact=100 --no-banner --log-opts=--all .
```

## Before and after

These desktop samples use Linux release executables, one warm-up and six alternating
pairs of fresh profiles on an isolated X server. Memory and times are medians. The
signed changes are candidate minus baseline. See [performance methods](../PERF.md)
and [raw observations](../perf-data/2026-12-14-desktop.csv).

| Metric | Before | After | Improvement or limitation |
|---|---:|---:|---|
| CPU usage at idle, one logical CPU | 0.233% | 0.233% | 7 vs 7 ticks in roughly 30 seconds each. Too coarse for a trend. |
| RAM, idle RSS | 23,378 KiB | 22,722 KiB | -656 KiB |
| RAM, anonymous PSS | 3,916 KiB | 3,744 KiB | -172 KiB |
| GPU and VRAM usage | Unmeasured | Unmeasured | No open DRI descriptors observed under Xvfb. No hardware counters. |
| Disk usage while idle | 0 B written | 0 B written | Same kernel write-byte count. Installed system footprint unmeasured. |
| Startup to visible window | 21.245 ms | 21.205 ms | -0.040 ms. First frame timing unavailable for ordinary builds. |
| Shutdown after Ctrl+Q | 40.640 ms | 38.105 ms | -2.535 ms including input delivery |
| Linux executable | 20,045,976 B | 16,900,800 B | -3,145,176 B (-15.69%) |
| Dependencies, root lock | 339 total, 312 registry | 318 total, 291 registry | 21 fewer registry versions |
| Linux build tree including editor | 192 packages | 168 packages | 24 fewer distinct package versions |
| Security findings, distinct RustSec IDs | 3 | 0 | 3 version matches resolved. No exposed credentials detected in either scan. |
| Workspace tests, passed / failed / ignored | 1,844 / 28 / 13 | 1,880 / 0 / 13 | Initial baseline had interference. All 13 ignored checks ran separately on the branch. |
| Fresh release build time | 638.614 s | 366.840 s | -271.774 s observed. Single runs with different host contention. |

One large heap reduction was preparing Insert Line Below in an 8 MiB line,
from 24,182,848 to 64 bytes extra. Median time for 10,000 coalesced inserts fell from
38.90 to 8.33 ms. Workspace excerpt generation fell from 937.8 to 747.4 ms.
The cold PDF encoding median **rose from 32.38 to 62.75 ms** and peak RSS rose by
616 KiB after fixing cold decoder traps. Packaging a language pack saved 254 KiB
of median peak RSS and took 1.17 ms longer. Bulk tests had mixed timing results.
No claim about total system CPU savings, battery use or long-session memory follows.
The measured RSS, binary size and CPU samples do not establish the aspirational
20 MiB, 12.7 MB and near-zero CPU targets in the project guidance.

## Public beta checklist and open decisions

Each unchecked item below lacks a required decision, environment or independent result.
The cited code identifies where the relevant check or distribution step lives. Repository
settings are server-side and have no source line.

- [x] **P0-1 through P0-4** have passing Linux regressions for document identity, recovery
  and overwrite consent. Keep the stale-write and destructive-action tests in the release suite.
- [x] **P1-1 through P1-6** have local checks for locked dependencies, sandboxed Git,
  editing behavior, codec use, memory guards and the workflow. A local workflow check
  cannot establish that GitHub ran it.
- [x] **P2-6** has the requested contact in both policies. A maintainer should
  monitor the mailbox. Delivery and access by a backup responder were outside the review.
- [ ] **P0-5 · owner and rights review** covers `LICENSE:1–21` and
  `THIRD_PARTY_NOTICES.md:26–46`. Confirm licensing authority for the original work
  and retained artwork. Resolve the protocol and SDK questions above for each target.
  Record the distribution decision and supply any required source or relinking materials.
  Archive checksums and package declarations alone cannot settle those questions.
- [ ] **P1-9 · hosted review and access** covers `.github/workflows/ci.yml:1–36,69–205`
  and the GitHub settings. The repo was private, `main` reported unprotected and the
  account had push access without administration rights. The workflow was listed as
  active. The API returned no runs or check results for `b4a87f3`. The last visible
  [failed run](https://github.com/ErvisTusha/Drin/actions/runs/45774827536) was for
  another commit. Actions permissions and organization or ruleset enforcement could
  not be established. Require passing current results, review branch and token access
  with the owner, and prove that a fresh checkout can build using documented prerequisites.
  Anonymous access requires the owner's separate publication decision.
- [ ] **P1-10 · distribution integrity** covers `.github/workflows/ci.yml:134–150`
  and `packaging/android/build-apk.sh:73–91`. The CI tarball has a revision and
  digest but no independent publisher authentication. The APK path uses development
  signing. No release key, publication channel or version was designated. For each
  shipped platform, identify a reviewed commit and beta version, bind the archive
  digest, notices and SBOM to the approved publisher via a signature or attestation,
  and verify independently on a clean machine. Confirm install, upgrade and rollback
  with a disposable profile. Archive order and timestamps are controlled. Byte-identical
  toolchains, system inputs and executable output remain unproven.
- [ ] **P1-11 · platform scope** covers `.github/workflows/ci.yml:11–67,152–162`,
  `scripts/gnome-dnd-smoke.py:146–161`, `build-release.bat:39–77` and the terminal
  cases P1-7, P1-8, P2-10 and P2-11. Establish the supported beta targets. Require
  native evidence for each advertised target or narrow the advertised matrix by
  owner decision. Confirm save conflicts, crash recovery, terminal I/O and teardown,
  clipboard, keyboard navigation, IME, scaling and assistive technology. Exercise
  native Git isolation and drag and drop on applicable desktops. Mobile verification
  needs the Android SDK, NDK, a device or emulator, SAF import, rotation, suspend
  and recovery tests. Those environments were unavailable here.

**Deferrable with disclosed scope.** Long-duration fuzz campaigns and soak tests, a
high-resolution scan corpus, expanded language coverage and signed installers for
unadvertised platforms can follow a limited beta. Their absence limits the claims
this review can support. Keep the opt-in terminal and experimental Agent restrictions.
Do not treat a clean dependency scan as coverage of runtime failures or external tools.

**Rollback.** Before publication, stop promotion of a failed candidate. Preserve
the evidence and fix forward on a new reviewed commit. For a deployed build, withdraw
the affected artifact, inform users of affected versions and preserve their profile
and unsaved documents. Close every instance before replacing the executable. Restore
only a verified prior build with a compatible profile format, otherwise use a freshly
verified corrective build. Keep the original journal intact and test recovery on a
copy before resuming normal use. The local switch test used the development baseline.
No previous public beta package was available for an upgrade drill.

**Decision · CONDITIONAL GO (owner-gated).** Keep PR #3 in review until the repository owner
clears the four external/owner-gated items below (legal sign-off, GitHub Actions enablement and
branch protection, production signing credentials in the protected `release` environment, and
macOS/Android native runtime verification or an approved beta platform matrix).

## Windows native verification and release-readiness addendum · 14 December 2026

Independent native Windows x86-64 MSVC verification (`rustc 1.100.1`, `cargo 1.100.1`, Windows SDK
`10.0.26100.0`) and release-pipeline implementation were completed on `codex/pre-beta-audit`:

- **Windows test & policy fixes:** Normalized CRLF line endings in `crates/policy/tests/policy.rs::the_sbom_matches_the_lockfile`
  and added `.gitattributes` `eol=lf` rules for `docs/SBOM.txt`, `docs/COMPONENTS.tsv`, and `*.sh` so
  clean Windows checkouts with `core.autocrlf=true` pass policy and notice checks without false positives.
  Added `conpty_repeated_create_resize_and_teardown_preserves_errors_and_cleans_up` in
  `crates/terminal/src/pty/windows_ffi.rs` covering 6 repeated ConPTY create/resize/kill cycles and
  missing-shell error preservation.
- **Native Windows quality & tests:** `cargo fmt --all --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`,
  `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, and
  `cargo check --locked -p drin --no-default-features` all passed. Workspace tests passed (1,817 passed,
  0 failed, 13 ignored after the SBOM CRLF fix, plus the new ConPTY test), optional Agent tests passed
  (12/12), `policy` passed (18/18), `terminal` passed (28 unit + 7 integration), `examples/extensions`
  passed (27 native tests + 7 `wasm32-unknown-unknown` builds + 31 golden `extkit` cases), and
  `cargo check --locked --target aarch64-linux-android -p drin-android` passed.
- **Native Windows release binaries & ignored release guards:** `cargo build --locked --release -p drin -p git-companion -p extkit --bins`
  produced `drin.exe` (17,580,032 B vs 20,931,072 B on `main`, -16.01%), `drin-git.exe` (846,336 B),
  and `extkit.exe` (3,118,080 B). `build-release.bat ship` exited 0. All ignored release suites passed:
  `input_frame_measurement` (1 KiB: 393 µs median / 505 µs p95; 1 MiB: 346 µs median / 451 µs p95),
  `native_clipboard_first_use_round_trip` (real Windows clipboard), `extensions` (`budgets` + 100,000-mutant
  `hostile`), and `editor-core`/`formats`/`workspace` (`perf_guards` + `memory_ndjson`).
- **Native Windows runtime & install/rollback drill:** Extracted `drin-0.1.0-beta.1-windows-x86_64.zip`
  into a path with spaces and opened a Unicode/spaces document (`folder with spaces 日本語\café sample.json`)
  on an isolated profile: **0.0% idle CPU** (10 s window), **39,688 KiB working set**, **11,708 KiB private memory**,
  **194→194 handles**, **8 threads**, **487.38 ms startup**, **33.35 ms WM_CLOSE shutdown**, **208.75 ms
  single-instance forwarding**, `--safe-mode`, native `drin-git.exe` status/error handling, and full
  install → upgrade → rollback → uninstall passed.
- **Release packaging, provenance & signing readiness (P1-10):** Added `scripts/release-package.py`
  (SemVer validation, rejects `dev-tools` binaries, deterministic `.zip`/`.tar.gz` + corresponding-source
  `.tar.gz`, `release-manifest.json`, `SHA256SUMS.txt`, and fail-closed `verify` command), separated
  Android production signing (`packaging/android/build-apk.sh --release`) from development signing,
  added cache-free `.github/workflows/release.yml` with protected `release` environment signing hooks
  and SLSA `actions/attest-build-provenance`, and documented procedures in `docs/RELEASE.md`. Verified
  byte-for-byte deterministic archive reproducibility and 1-byte tamper rejection on Windows.
- **Remaining owner-gated blockers:**
  - **P0-5 (BLOCKED):** Per-platform inclusion documented in `THIRD_PARTY_NOTICES.md` (Windows/Android
    permissive-only; Linux `wayland-protocols-plasma`/`blur.xml` LGPL-2.1-or-later with `COPYING.LIB`
    and corresponding-source archive; macOS `objc2` Apple SDK SLA + `dispatch 0.2.0` MIT). Requires
    copyright-owner approval of title, Apple SLA acceptance, and corresponding-source publication.
  - **P1-9 (BLOCKED):** Diagnosed zero GitHub Actions check suites since `2026-11-26T07:22:27Z` across
    both `main` and PR #3; `etwebdev` has `WRITE` without admin (`viewerCanAdminister: false`). Owner
    must enable/unblock Actions and configure `main` branch protection/rulesets (GitHub Pro or public repo).
  - **P1-10 (BLOCKED):** Owner must create the protected `release` environment and provision production
    signing credentials (Windows Authenticode, macOS Developer ID/notarization, Linux GPG, Android keystore).
  - **P1-11 (BLOCKED):** Native Windows verified; macOS native runner (blocked by P1-9) and Android
    emulator/physical device runtime verification remain unavailable unless the owner narrows the initial
    beta platform matrix.

## Hosted CI update · 14 December 2026

[PR #3 started a hosted run](https://github.com/ErvisTusha/Drin/actions/runs/49266610824)
on `7b2dcc1`. This supersedes the earlier Actions enablement blocker. The run exercised
a native macOS runner and exposed failures in shortcut handling, packaging and setup.
P1-9 remains open for a green run on the intended release revision and owner review of
repository protections. GitHub reported `main` unprotected at this check. Downloadable
[CI packages](../RELEASE.md#download-a-ci-build) do not satisfy production signing or
device testing requirements.
