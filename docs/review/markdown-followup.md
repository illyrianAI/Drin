# Markdown preview nesting follow-up

## Finding

The Markdown preview assembled `Block::Quote` and list-item children recursively. A
256 KiB document can contain enough `>` or nested-list markers to make that tree (and
the matching `draw_blocks`/drop traversal) deeper than a normal UI thread stack.
`pulldown-cmark` streams events, so the document limit did not bound this structural
depth.

## Fix

`ParsedMarkdown::parse` now counts block-quote, list, and list-item nesting while
consuming events. At 64 levels it stops before pushing another child container and returns a
single bounded-notice block. The renderer displays the notice through the existing
localisation path and never receives a deeply recursive tree. The depth counter uses
saturating recovery for malformed event boundaries.

## Validation

Focused Markdown tests cover the exact nesting boundary, deeply nested quotes and
lists, mixed malformed boundaries, iterative structural-depth measurement, and
headless rendering of the bounded notice. They pass with:

```text
cargo test -p app-ui preview::markdown::tests -- --test-threads=1
3 passed; 0 failed
cargo clippy -p app-ui --lib --tests -- -D warnings
finished successfully
```

The old implementation was structurally unbounded: every parsed quote/list container
was pushed into the recursive `Block` tree and later traversed recursively by
`draw_blocks`. This review did not claim a measured stack-abort reproduction; the
regression is demonstrated by the source path and is now prevented before a deeper
container is constructed.
