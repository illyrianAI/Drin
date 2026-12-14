# Extension result lifecycle and revision binding

Confirmed source trace: `window/ext_jobs.rs::poll_ext_jobs` previously accepted a queued command replacement using only
its tab UID and document revision. Disabling the extension after its worker completed but before polling did not change
those values. Completion acceptance had the same gap. `ext_insight.rs::poll_insight` also checked UID without revision.

Workers now capture the runtime and an exact `(instance epoch, result generation)` key from one `RwLock` snapshot.
The epoch and runtime are stored together; the key is not a lossy hash. Result application and completion acceptance
check that binding in addition to UID/revision. Lifecycle changes clear displayed completion/spelling/status/outline
models on each window's next frame. Pending receivers remain owned until completion or disconnection, preserving the
one-job admission limit instead of accumulating detached replacement workers. Failure/message responses remain visible.
Install inspection/consent work is preserved. No document text is copied by the binding.

`Runtime::result_generation` is an additive Rust accessor. It excludes view-only idle-unload changes while retaining
registration, settings, revocation and failure changes. The existing `generation()` behavior is preserved. This avoids
invalidating cached provider results merely because an unchanged instance unloaded, which would trigger needless reloads.
The idle-unload regression verifies that views change, result validity does not, and the idle runtime stays unloaded.
Guest ABIs and settings/session formats are unchanged.

## Evidence

A controlled regression restored the old result-acceptance predicates while keeping the test scaffolding buildable:
queued command and completion-after-disable tests both failed; the old-revision insight test failed separately.
These are executable old-condition controls, not a claim that an immutable baseline checkout was rebuilt.
Logs: `/tmp/drin-engineering-review/lifecycle-before-{disable,revision}.log`.

With final guards restored, focused extension/panel tests passed (29, including the bounded-worker tests). Tests cover
runtime replacement with the same generation, stale queued edits, disabled completion acceptance, old insight revisions,
pending-receiver retention, actual sandbox providers, and headless panels. The final workspace/release matrix is recorded
separately; focused success alone is not a complete integration claim.

Residual limits: workers already executing bounded guest work are not forcibly terminated. Global multi-window CPU/RSS
admission and native IME/platform behavior remain outside these focused tests. The epoch uses defined wrapping arithmetic;
product startup replaces the global runtime once, while tests exercise replacement explicitly.
