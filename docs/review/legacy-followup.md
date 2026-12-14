# Legacy plugin discovery follow-up

Legacy ABI 1 discovery now receives a trusted bounded-reader callback instead of opening files inside
`plugin-host`. This keeps the host discovery API free of blocking file opens; the runtime supplies Drin's
`app_io::files::read_limited` reader, which performs bounded nonblocking opening and initial/final file-stamp checks.

Legacy discovery and guest manifest loading run in a scoped worker during runtime startup, so guest execution never
occurs on the UI thread. Candidate counts, bytes, and Wasm work retain their existing bounds. The startup join still waits for that worker;
these limits do not establish a wall-clock deadline for filesystem I/O.

The Rust API migration is intentional: callers of `plugin_host::{discover, install, read_approved}` must provide a
`Fn(&Path, u64) -> Option<Vec<u8>>` reader. ABI 1 guest behavior is unchanged.

Validation:

- `cargo test -p plugin-host --test sandbox --quiet` (21 tests)
- `cargo test -p extensions runtime_ops --lib --quiet` (13 tests)
- `cargo fmt --all`
