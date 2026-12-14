# NDJSON formatting follow-up — 2026-11-27

The inherited `Format::format_buffer_to` and `minify_buffer_to` implementations called `Buffer::to_string()`,
materializing an entire JSON Lines document despite NDJSON declaring unlimited formatting size. NDJSON now validates
and prints each rope line through borrowed `Buffer::chunks_by_line`; neither the document nor an individual record is
joined into a `String`. The JSON stream validator and printer are run from two fresh borrowed iterators, so malformed
records still fail before `Document::replace_with` can commit them.

Regression coverage includes an 8 MiB rope memory check, malformed later records preserving the original document
through `Document::replace_with`, and exact line-chunk boundary behavior in editor-core. Five paired release runs now compare the exact inherited legacy path (`format_to(&buffer.to_string(), sink)`)
with the new rope override in the same binary, alternating order. Source generation and document loading are outside
the measurement. Raw runs are retained with this review. The results are a memory/CPU tradeoff, not a speedup.

## Paired results

Release, same binary, five pairs per input, alternating order, on the recorded i5-9300H host. The legacy route
explicitly executes the former trait default (`format_to(&buffer.to_string(), sink)`). The new route streams borrowed
chunks by line. Inputs, rope construction and corpus allocation are outside the measured closure; output is counted
without retaining a formatted document. No competing review/fuzz/coverage workload was executing during this run.

| Input bytes | Legacy median ms (range) | Streaming median ms (range) | Legacy peak extra bytes | Streaming peak extra bytes | Time change |
|---|---:|---:|---:|---:|---:|
| 1,048,580 | 9.66 (7.80–9.94) | 11.74 (10.24–12.03) | 3,022,912 | 37,088 | +21.6% |
| 10,485,763 | 96.67 (95.22–102.09) | 119.23 (118.29–126.85) | 24,182,848 | 37,120 | +23.3% |
| 52,428,815 | 485.26 (465.55–513.63) | 602.16 (584.84–624.11) | 96,731,264 | 37,280 | +24.1% |

This counting-sink benchmark isolates formatter/input-copy overhead; applying output in the editor also allocates a replacement rope. It does not measure total in-editor edit peak or process RSS.

This is a footprint improvement, **not a speedup**: at 50 MiB, peak extra heap falls 99.96%, while wall time rises
about 24%. Retained extra heap is zero for both routes. The streaming route is retained under the project's
no-whole-text-copy constraint. A borrowed contiguous-record fast path and sequential rope traversal avoid the
much larger slowdown found in an initial implementation. The 8 MiB single-record memory guard passes as well.

Reproduce with `cargo test --locked --release -p formats --test memory_ndjson paired_resource_measurements -- --ignored --test-threads=1 --nocapture` on a quiet host. Raw paired data and summary live in `docs/review/ndjson-paired.{log,json}`. Exact generated input sizes and SHA-256 hashes are recorded in `docs/review/ndjson-inputs.json`.
