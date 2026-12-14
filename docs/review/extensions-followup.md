# Extension lifecycle follow-up

This ledger records the extension and sandbox review performed on 2026-11-27. It supplements `docs/SECURITY.md`,
`docs/PLUGINS.md`, and `docs/extensions/roadmap.md`. Claims below distinguish source evidence from tests and from
areas that still need environmental validation.

## Coverage

| Area | Evidence inspected | Current result |
| --- | --- | --- |
| Startup, state restore, safe mode, policy | `extensions/src/runtime_ops.rs`, `state.rs`, `policy.rs`; runtime operation tests | Covered by unit/integration tests; invalid state is dropped, policy failures close the gate, crash-attributed IDs are disabled. |
| Package inspection and trust | `install.rs`, `trust.rs`, `plugin-host/package.rs`; install, hostile, package tests | Covered by malformed-package, forged-signature, bounded-file, duplicate, and policy tests. |
| Install/update/rollback/uninstall | `install.rs`, `runtime_ops.rs`, `runtime.rs`; lifecycle tests | Covered serially and with concurrent independent installs, including atomic state transitions, old-version retention, format revocation, and log retention. |
| Lazy load, activation, traps, panic containment | `plugin-host/slot.rs`, `host_v2.rs`, `loader.rs`; sandbox/slot/runtime tests | Covered by trap, malformed response, activation error, input-limit, UI-thread, idle-unload, and reload tests. |
| Permissions and imports | `plugin-host/imports.rs`, `extensions/install.rs`, ABI tests | Exact import signatures and storage grant are checked before instantiation and by the linker. |
| Providers | `extensions/providers.rs`; provider tests and budget tests | Fixed and regression-tested: shared CPU budget admission and charging are now one critical section. |
| Developer reload | `extensions/dev.rs`; runtime operation tests | Worker reload, invalid changes, and developer-mode policy are covered; repeated failed reloads and disk-failure behavior remain unmeasured. |
| Crash attribution | `extensions/inflight.rs`; runtime operation tests | Marker lifetime and next-start disable behavior are covered. |
| Legacy ABI 1 | `plugin-host/discover.rs`; sandbox/runtime tests | Approval hashes, symlink rejection, limits, and registration are covered. Legacy slots are intentionally never idle-unloaded. |
| UI stale results | `app-ui` sandboxed-check, preview, transform, spell tests; `window/ext_complete.rs` | Revision/format checks are present for validation, previews, transforms, completion, and spelling. Runtime tests now also verify revoked command/provider handles fail closed. |
| Fuzzing and soak | `fuzz/fuzz_targets/*`; hostile and budget integration tests | Seeded mutation, 10,000-call/200-cycle soak, and fuzz-target source are present. Running coverage-guided fuzzing still requires nightly and `cargo-fuzz`. |

## Confirmed defect and resolution

`Runtime::call_provider` previously released the extension budget mutex after checking `Budget::allows`, then ran the
serialized Wasm call and reacquired the mutex only to add the measured fuel. Concurrent provider workers could all
observe the same remaining allowance before any worker charged it.

The regression test `concurrent_provider_calls_cannot_admit_past_the_shared_budget` initializes the budget just below
the cap, starts eight workers, and executes a controlled 100,000-iteration Wasm loop. On the pre-fix implementation it
failed with eight successful calls and zero budget refusals. The fix holds the budget lock through slot execution and
fuel charging. The test now requires exactly one success and seven budget refusals; it passed five consecutive runs.

The full focused command `cargo test -p extensions -- --test-threads=1` passed 66 unit tests, three non-ignored budget/
soak tests, one non-ignored hostile mutation test, and all doc tests. The two timing guards and 100,000-mutant hostile
test remained intentionally ignored by their repository annotations.

The lifecycle tests additionally verify that command and provider handles captured before disable/revocation cannot be
used afterward: both return the documented “no longer available” failure and no extension code is entered.

## Remaining verification gaps

- Install, setting, enable/disable, and rollback operations are serialized only for installs. State-file writes from
  concurrent operations now have barrier tests for independent installs and enable/setting mutations. Broader disk
  fault injection across every operation remains unverified.
- The admin policy is checked at startup/install and before registered loads. The current contract does not state whether
  a policy file may change during a running process; live policy reload/revocation is therefore unverified and should be
  decided explicitly before implementation.
- `remove_unreferenced` treats package-file deletion as best effort. Disk-full/permission failure behavior is not covered.
- Developer reload tests cover successful changes but not repeated invalid edits, disappearing files, or worker-spawn
  failure under resource exhaustion.
- Coverage-guided fuzzing, release timing guards, and the complete repository command set are outside this focused run.

No claim is made here that the extension system is bug-free or formally secure; the remaining items require either an
explicit runtime contract or failure-injection/environmental testing.
