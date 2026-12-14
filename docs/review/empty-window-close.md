# Close the empty document window — 2026-11-27

Closing the final document now retires its window if another ready Drin window survives. The sole window
retains Welcome. Newly created empty windows are unaffected: closure requires an explicit last-document
close event. Other pages, queued/deferred files, modal/save/format/export/extension activity and workspace
search/replace activity keep a window open. The application decides using its current live-window state,
not the cached status-bar count. Manual closes and tab transfers use the same retirement path.

The extended native X11 smoke test reproduced the bug with the previously installed binary: after three
saved documents closed, the original window remained beside a new Welcome window. It failed at exactly the
last-document retirement assertion. See [the before log](empty-window-close/before.log).

The same test passed with the new release binary. It covers the original/root window closing, the process
surviving, a later external open joining the survivor, and repeated Ctrl+W retaining the final Welcome.
A separate headless Sway/Wayland check exercised the same lifecycle with real native windows and keyboard
events. Both used temporary profiles and synthetic documents; no user documents or settings were touched.
See [X11](empty-window-close/x11.log) and [Wayland](empty-window-close/wayland.log).

Regression tests cover either window closing, stale UI counts, simultaneous final-document closes,
closing/pending windows not qualifying as survivors, fresh Welcome windows staying open, bulk close,
other pages and pending files, a new tab cancelling retirement, Save/Discard/Cancel, save failure and
edits made during an asynchronous save. The latter keep their text and never request window retirement.

Formatter, workspace/all-target Clippy, the complete workspace suite, release-only guards, operation/RSS
benchmarks, native SDK tests, the real wasm32 SDK example build, Windows/macOS cross-checks and a build with
plugins disabled all passed. Windows/macOS GUI interaction was not tested. The installed executable matches
`target/release/drin`; [checks](empty-window-close/checks.json) and [test totals / installed hash](empty-window-close/result.json)
record the results. The repeatable native X11 check is `python3 scripts/window-smoke.py`.
