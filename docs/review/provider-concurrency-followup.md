# Adaptive concurrent provider admission

`window/ext_insight.rs` previously spawned one scoped thread for each applicable status/outline provider. Provider count
could exceed available CPUs. The new `provider_workers.rs` scales workers with aggregate input work in 256 KiB units,
caps execution at available parallelism and provider count, and uses the existing background worker for one chunk.
Small requests execute serially. There are no persistent threads or whole-text copies; every provider borrows the same
input. Results retain provider order. Child creation failure falls back to the existing background worker; child panic is
joined and reported as a failed batch rather than escaping the caller.

The deterministic reference test executes the previous one-thread-per-item shape and the bounded implementation in the
same binary, recording Rust execution thread IDs. For 32 synthetic providers, the reference uses 32 execution threads;
the bounded cases use 8, 2, and 1 according to the supplied CPU/work budgets. Every case returns the same 32 ordered
results. Empty input and child-panic handling are checked. These tests passed as part of 29 focused extension tests.

This proves an admission/resource bound and output equivalence for the controlled callback. It does not measure native
Wasm throughput, total process RSS, idle CPU, or a general application speedup. OS thread-creation failure was inspected
but not induced; aggregate simultaneous windows still need dedicated native stress measurements.
