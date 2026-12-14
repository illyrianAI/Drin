# Large-editor IME follow-up — 2026-11-27

## Confirmed defect

`app-ui/src/large_view.rs::handle_keys` previously extracted only ordinary text, paste, clipboard and key events.
`Event::Ime(ImeEvent::Commit(_))` therefore remained in egui's input queue and never reached the rope document.
Large files silently ignored committed Unicode text while the small editor handled the same composition through
egui's `TextEdit` widget. This was a correctness defect at the large-editor threshold.

## Fix

The large editor now consumes IME events. Preedit text is kept in `LargeViewState`, bounded to 8 KiB, painted as an
underlined overlay, and is not inserted into the document. A commit is routed through the existing budgeted insertion
and editing transaction, so selection replacement, history and memory admission have the same behavior as ordinary
typing. Empty commits are ignored by the insertion path. Delete-surrounding events remove the requested UTF-8
character boundaries (or the current selection) through one undo step. Focused large editors publish egui's IME output
with a caret rectangle derived from the current scroll offset and visual tab-expanded column.

## Regression evidence

Before the change, a focused large-editor frame containing `Event::Ime::Commit("漢")` left the document unchanged
(the event was not extracted). After the change, focused headless tests pass for:

- one Unicode commit, exactly one insertion, and one undo step;
- replacing a selection and preserving it for an empty commit;
- rejecting an over-budget commit without changing the document.
- bounded, visible preedit text without document mutation;
- delete-surrounding character-boundary removal with one undo step, including reversed selections,
  zero counts, and saturating `usize::MAX` counts.

Command: `cargo test --locked -p app-ui large_view::interaction_tests -- --test-threads=1` — 12 focused large-editor
tests passed, including the IME regressions above. The structural-rope memory guard also passed as part of
`large_view::clipboard_tests` (17 large-editor tests total).

Native IME candidate-window placement remains unverified on this Linux headless harness. Delete-surrounding applies to
the egui selection contract when one exists: surrounding characters are removed while selected bytes and selection
orientation are retained. Native composition-range-specific semantics may still need platform testing.
