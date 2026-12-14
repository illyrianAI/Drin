# Engineering review tooling follow-up

This note records tooling checks run against the existing working tree on 2026-11-27.
The repository source was not changed for these checks. Tool installations and fuzz artifacts
were kept under `target/review-tools` or `/tmp/drin-engineering-review`.

## Tool availability

- `cargo-deny 0.22.1` was installed in an isolated prefix and
  `cargo-deny check advisories bans licenses sources` passed all four checks.
- Rust nightly `1.102.0-nightly (6c709eb42)` was installed under
  `target/review-tools/rustup`; the system default toolchain was unchanged.
- `cargo-llvm-cov 0.9.2` was installed under `target/review-tools/bin/bin`.
- `cargo-fuzz 0.13.2` was installed under `/tmp/drin-engineering-review/bin/bin`.
- A first nightly install under `/tmp` failed with `os error 122` (tmpfs quota); the
  repository-local isolated install succeeded.

## Fuzz builds and runs

`cargo fuzz build` completed for `package`, `manifest`, `answers`, and `grammar` with the
isolated nightly toolchain. A direct five-second package smoke run also completed successfully:
171,792 executions, coverage 135, peak reported RSS approximately 378 MiB, no finding.

The initial detached attempts did terminate externally without a libFuzzer terminal summary;
those are retained only as diagnostic logs and are not evidence. A subsequent direct run kept
each process in a retained terminal session and used real seed corpora. The `package`,
`manifest`, and `answers` campaigns each completed normally after 901 seconds. The retained terminal summaries are the
authoritative completion evidence (auxiliary `.exit` marker files are stale from an earlier detached-run wrapper):

| target | runs | terminal result | observed peak RSS |
| --- | ---: | --- | ---: |
| package | 137,019 | `Done ... runs in 901 second(s)`; exit 0 | ~264 MiB |
| manifest | 6,343,312 | `Done ... runs in 901 second(s)`; exit 0 | ~267 MiB |
| answers | 10,107,556 | `Done ... runs in 901 second(s)`; exit 0 | ~260 MiB |
| grammar | 159,929 | `Done ... runs in 901 second(s)`; exit 0 | ~512 MiB |

No sanitizer report, crash artifact, or reproducible finding was produced. Seeds and logs were archived before cleanup in
`/home/et/.local/state/drin-reviews/2026-11-27-01a21baf/fuzz-seeds-and-logs.tar.gz`
(SHA-256 `81f736cc714f7d44053e4ff1a1b5dea72e7753c15318c4e1bd89109f4d2e4fb9`).
The review-only nightly installation, coverage build outputs and expanded fuzz corpora were removed to reclaim disk;
the system default toolchain was not changed. Reproduction requires reinstalling the recorded tools.

The fuzz lockfile was refreshed by the online dependency resolution required to compile the
targets. These are seeded, time-bounded Linux campaigns; they do not establish platform-native
behavior, exhaustive state-space coverage, or absence of defects outside exercised inputs.

## Foundational coverage checkpoint

The isolated nightly `cargo llvm-cov` final run completed with exit 0 using debug info disabled, one job,
and the four foundational crates (`app-io`, `editor-core`, `formats`, `workspace`). The report includes
in-source test code and is a crate-level checkpoint, not full-app reachability or a security proof:

| crate | covered / instrumented lines | line coverage |
| --- | ---: | ---: | ---: |
| app-io | 1,308 / 1,395 | 93.76% |
| editor-core | 3,679 / 3,900 | 94.33% |
| formats | 2,842 / 2,999 | 94.76% |
| workspace | 740 / 768 | 96.35% |

Raw artifacts are retained at `docs/review/coverage-final.log` and `docs/review/foundational-coverage.json` (with the
full LCOV under `/tmp/drin-engineering-review`); the attempt log records exit 0. The app-io percentage reflects the
updated report with integration-test-only lines excluded. Coverage remains insufficient to claim complete application reachability, UI/native behavior,
platform filesystem semantics, or security completeness.

The first full-matrix linker attempt exhausted disk while producing review-only debug-symbol artifacts;
the artifacts were removed after recovery. No user or pre-existing source was removed. The corrected matrix passed
after the MCP fixture and SDK policy scanner were corrected; later rendering verification is tracked in the final report.
