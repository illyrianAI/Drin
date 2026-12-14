# Workspace follow-up — 2026-11-27

## Confirmed metadata/open race

`search::read_text_bytes` checked `symlink_metadata`, then used blocking `File::open`. A folder writer could replace
the regular file with a FIFO between these operations. The new deterministic regression substitutes a FIFO exactly
at that boundary and waits at most five seconds for completion. Before the fix it failed with
`substituted FIFO blocked workspace read: Timeout` (raw workspace-fifo-before.log).

The read responsibility now lives in `search_read.rs` and reuses `app_io::files::read_with`: bounded reads,
opened-handle stamp validation and Unix nonblocking/no-controlling-terminal opens. It retains the 8 KiB binary
sniff and compares the original preflight stamp and final non-link metadata before returning any bytes.
This does not eliminate parent-directory races or the final path-based check/use interval.

`cargo test --locked -p workspace -- --test-threads=1` passed after the change, including memory-budget tests and
the substituted-FIFO regression. Additional substituted-regular-file and substituted-symlink tests are being verified.

## Large workspace evidence

A new serial integration test creates 100 and 10,000 regular files in 100-file directories. Each has one match
in Unicode CRLF text. It checks exact normalized byte ranges and character positions, unique sorted file paths,
all expected hits, the exact global cap of 73, and an already-set cancellation flag.

The debug run passed: 100 files 8.105 ms / 62,216 peak extra bytes; 10,000 files 401.679 ms / 3,433,783 bytes.
These timings overlapped other verification and are exploratory, not release latency claims. Setup is excluded
from allocation measurement. See raw wide-workspaces.log in the external evidence directory.

## Cancellation limit

Traversal and batch scheduling check the shared flag. Individual regex evaluations and current file reads cannot
be forcibly interrupted through the current APIs; worst-case response includes the current bounded file operation.
No hard cancellation-latency guarantee is claimed. Confirmed folder replacement commits whole files, and cancellation
stops pending files rather than undoing completed writes, as documented.
