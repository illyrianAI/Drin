# Selection-scoped find/replace follow-up

## Confirmed defect

The find bar represented selection mode with a bare byte range. `Action::ReplaceAll` treated
`in_selection = true` plus a missing range as an unscoped operation. A collapsed caret therefore
allowed Replace All to edit the whole document. After an edit, the old range was also reused at the
new revision: with `a a a`, selecting `0..3` and replacing `a` with the empty string could leave
`0..3` covering text outside the original selection, so a second operation deleted the final `a`.
Find next/previous and Replace also used the global searcher, despite the selection-mode tooltip.

## Fix and evidence

`FindState` now binds a selection range to `(tab.uid, tab.revision)`. A collapsed caret never binds
a scope; changing tabs or editing the document invalidates the old scope. While selection mode is
enabled, all actions fail closed when no current binding exists, rather than falling back to the
whole document. Navigation uses bounded matches with bounded wrap-around, and current replacement
requires the selected match to lie wholly inside the scope.

Focused regressions cover:

- collapsed selection mode remaining an empty operation;
- revision and tab changes invalidating byte ranges;
- forward/backward navigation wrapping only within a scope;
- current replacement refusing a match outside a scope.

Validation: `cargo test -p app-ui tab::search --lib` (7 existing tests) passed; the new tests are
included in the app-ui library suite and should be rerun with `cargo test -p app-ui --lib`.
