# Core contract follow-up

Implemented the confirmed contract defects in the editor-core snippet expander, extension JSON SDK, and offline extension runners.

## Regression coverage

- `cargo test -p editor-core snippet --lib -- --nocapture` — UTF-8 placeholder suffixes, Japanese placeholder text, selection ranges.
- `cargo test -p drin-ext json --lib -- --nocapture` — strict number grammar, control-character rejection, paired and unpaired surrogate handling, round trips.
- `cargo test -p extkit --all-targets -- --nocapture` — existing runner, golden-case parsing, and command execution tests.
- `cargo test -p drin-mcp --lib -- --nocapture` — MCP protocol and sandbox tests.

Additional focused logs in `/tmp/drin-engineering-review` cover HTML export, selection-scoped actions,
strict format-contract handling, and the final SDK JSON parser suite. The SDK parser is now split into
`sdk/drin-ext/src/json/parser.rs` and rejects vertical-tab/form-feed as JSON whitespace.

## Public CLI/API changes

- `extkit run` accepts `format <format-id> ...` and additive `--format <format-id>` syntax. The legacy single-format `format` call remains valid.
- Format/minify/validate/preview calls now resolve the requested id against declared format capabilities. A package with multiple formats requires an explicit id; unknown or missing capabilities produce a usage error.
- MCP `drin_run_dpx` honors an explicit format `id`, infers only for a single declared format, and rejects ambiguous or undeclared ids.
- SDK JSON parsing now follows strict JSON number and string grammar, including UTF-16 surrogate-pair decoding.

These focused runs cover the listed contracts, not every extension runner, host ABI, or malformed-input schedule.
The macOS and Windows checks were cross-target compilation/type checks only; they do not establish native runtime or
filesystem behavior. The current Markdown source uses iterative structural-depth validation and the corrected test now
asserts bounded maximum depth for both deep lists and malformed boundaries; final full-suite verification is pending.
The older `markdown-depth-final.log` records the pre-correction assertion and is historical evidence only.
