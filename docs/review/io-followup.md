# I/O follow-up evidence ledger

Date: 2026-11-27. Scope: `app-io` private persistence and the asynchronous document-save path.

## Confirmed finding and fix

`app-io/src/store.rs::JsonStore::save` previously used `create_dir_all` directly. A private JSON file was mode
`0600`, but its containing directory commonly remained `0755`, exposing names and metadata. A regression test failed
against that implementation (`493`/`0755` observed, expected `448`/`0700`). The implementation now calls
`files::ensure_private_dir` for non-empty parent paths, while bare relative names skip directory tightening so the
current working directory is never chmodded. The test passes with the fix and verifies directory `0700` plus file
`0600`.

## Verification

* `cargo test -p app-io -- --test-threads=1`: 52 passed.
* The test covers atomic writer cleanup, external-edit conflict detection, sparse huge-file pages, FIFO/device
  refusal, private file modes, symlinked document saves, recovery, settings, session and stamp behavior.
* `app-ui/src/tab/disk.rs` and `window/save_jobs.rs` test successful asynchronous save-all, stale-revision
  save/close refusal, external conflicts, lossy confirmation, Save As, and save continuation failure handling.
* Test-only atomic-writer seams now inject flush, sync, permission-copy and rename failures. Each injected failure leaves the original
  bytes intact and removes its temporary file. An app-ui regression sends a save continuation toward a directory
  (deterministic `NotRegular` failure) and verifies close is not run, the tab is retained, and unsaved text remains.

## Failure-injection review (not claimed as fully verified)

The atomic writer has deterministic writer-error coverage (`a_failing_writer_leaves_the_original_and_no_temp_file`)
plus test-only flush/sync/permission-copy/rename failure injection. Permission-copy errors are propagated before
rename; previously that error was silently ignored despite the permission-preservation contract. Save completion maps
`IoError::Changed` to a conflict while other
errors become `SaveOutcome::Failed`. Worker-thread creation failure remains unverified. The code keeps the original
destination until rename and cleans temporary files on writer/sync/rename errors through `TempFile::Drop`.

The stamp check and rename are still separate filesystem operations. An external writer can race after the final stamp
check; closing that window requires platform-specific handle-relative replacement APIs and was not changed here.
Directory fsync after rename is also not implemented, so crash durability after a successful rename remains a residual
risk distinct from atomicity.

`JsonStore::at` accepts caller-supplied paths. Non-empty parents are treated as application-owned private stores and
tightened to `0700`; a bare relative filename remains supported without touching the process working directory.
