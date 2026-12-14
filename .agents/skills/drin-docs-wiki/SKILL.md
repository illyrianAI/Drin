---
name: drin-docs-wiki
description: >-
  Guides authoring, updating, and auditing Drin's project documentation,
  living code-wiki architecture pages, engineering review ledgers, rustdoc
  comments, and test-enforced doc contracts (manifest.md, abi.md,
  locale-keys.json, SBOM.txt). Use when documenting subsystems or
  architecture, writing or updating docs/ or README.md, adding user-facing or
  extension-visible features, or verifying doc-to-code parity.
---

# Drin Documentation & Code Wiki

## Documentation & code-wiki map
| Location | Role |
|---|---|
| `README.md` | User & contributor entry point: feature summary, Android APK build, known limitations |
| `docs/SECURITY.md` | Zero-trust threat model, boundary controls, native DND / Android SAF invariants, residual risks |
| `docs/PERF.md` & `docs/perf-data/` | Resource budgets, paired before/after measurements, benchmark methodology |
| `docs/WINDOWS.md` | Multi-window rules, single-instance lease/mailbox, native DND & tab-transfer contract |
| `docs/SETTINGS.md` | 4-level override scopes, shortcuts/chords, built-in & `.dpx` display languages/RTL |
| `docs/HARDENING-ROADMAP.md` | Phase checklist tracker (completed items vs. remaining acceptance criteria) |
| `docs/SBOM.txt` | Generated lockfile SBOM (never edit manually) |
| `docs/extensions/` | Extension docs (`README.md`, `getting-started.md`, `manifest.md`, `abi.md`, `api.md`, `security.md`, `admin-policy.md`, `debugging.md`, `publishing.md`, `roadmap.md`, `locale-keys.json`) |
| `docs/review/` | Evidence-backed engineering review ledgers (`engineering-review.md`, `final-verification.md`, `*-followup.md`) & raw JSON outputs |
| `examples/extensions/*/README.md` & `vendor/egui-0.37/README.md` | Example extension guides and vendored bidi patch notes |
| Rustdoc (`//!` & `///`) | Source-colocated crate/module headers and public API contracts |

## Change-to-doc sync matrix
| Code change | Required doc update |
|---|---|
| Built-in command added/renamed | `docs/extensions/manifest.md` (**test-enforced** by `ids_are_kebab_case_unique_documented_and_round_trip`) + `README.md` if user-facing |
| Extension ABI v1 envelope/example or host import changed | `docs/extensions/abi.md` (**test-enforced** by `the_documented_minimal_example_works`), `docs/extensions/api.md`, `docs/extensions/manifest.md` |
| UI localization key added/changed | `docs/extensions/locale-keys.json` (**test-enforced** by `i18n::tests`) + `examples/extensions/locale-ja/extension.json`, `examples/extensions/locale-zh-hans/extension.json`, `examples/extensions/locale-ar/extension.json` |
| `Cargo.lock` changed | `docs/SBOM.txt` (**test-enforced** via `DRIN_UPDATE_SBOM=1 cargo test -p policy sbom`) |
| Security boundary, `unsafe`, sandbox, admission, or file-I/O change | `docs/SECURITY.md` (+ `docs/HARDENING-ROADMAP.md` if closing a tracker item) |
| Performance, memory, idle-CPU, or rendering change | `docs/PERF.md` (paired before/after numbers) + `docs/perf-data/` |
| Multi-window, single-instance, DND, or tab-transfer change | `docs/WINDOWS.md` |
| Settings scope, shortcut, or display-language change | `docs/SETTINGS.md` |
| User-facing feature, format, or Android build change | `README.md` |

## Code-wiki & architecture writing standards
* **Code-grounded truth:** Read live source before writing; cite exact workspace-relative paths and symbol names (e.g. `crates/app-shell/src/schedule.rs::Governor`). Never claim unverified behavior or conflate unit/headless checks with native desktop verification (follow the evidence-ledger discipline in `docs/review/engineering-review.md`).
* **Evidence-first precision:** Document exact caps, budgets, thread counts, polling intervals, and failure modes (hostile input, budget exhaustion, cancellation, stale revision) rather than vague prose.
* **Code-wiki page anatomy:** When authoring or updating architecture/wiki pages under `docs/` (for example, a subsystem or code-wiki page):
  1. 2–3 sentence scope summary + **Source of truth** file/symbol table.
  2. Mermaid diagram (`flowchart TD`/`LR`, `sequenceDiagram`, `stateDiagram-v2`, or `classDiagram`) showing crate boundaries, thread/worker ownership, or data flows (quote labels containing parentheses/brackets; no HTML tags in labels).
  3. Invariants, resource/security boundaries, and edge-case failure behavior.
  4. Exact test names and verification commands proving the documented contract.
* **Rustdoc discipline:** Keep `//!` crate/module headers concise and accurate (responsibility + invariants), document public APIs with `///` (contracts, limits, error conditions), and avoid broken intra-doc links.
* **Link hygiene:** Use relative markdown links between files in `docs/` and workspace-relative paths for code references; never leave links to deleted paths.

## Verification commands
```bash
# Test-enforced doc contracts:
cargo test --locked -p app-ui ids_are_kebab_case_unique_documented_and_round_trip -- --test-threads=1
cargo test --locked -p app-ui i18n::tests -- --test-threads=1
cargo test --locked -p plugin-host --test abi the_documented_minimal_example_works -- --test-threads=1
cargo test --locked -p policy the_sbom_matches_the_lockfile -- --test-threads=1

# Rustdoc & intra-doc link check:
cargo doc --locked --workspace --no-deps
```
Also verify that relative markdown links and cited file paths exist on disk.
