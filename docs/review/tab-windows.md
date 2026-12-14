# Single-instance and movable tabs — 2026-11-27

All interactive checks used temporary configuration directories and synthetic documents. No user settings,
real documents, default-app associations, or running user editor windows were changed during these checks.

## Native Linux checks

On an isolated Xvfb/X11 display, opened `alpha.txt` and `beta.txt`, replaced beta's text without saving, dragged
its tab outside the client window, and observed two native windows in the same process. Positioned the windows
side by side, dragged beta onto alpha's tab strip, and observed the source disappear while the destination
retained both tabs. Saving beta then produced exactly `beta unsaved xyz`. The captured frame is before saving:

![X11: unsaved beta moved back into the original window](tab-windows/x11-merged.png)

Repeated the operation with the installed release binary on a headless Sway/wlroots Wayland compositor using
its CPU renderer. A persistent virtual pointer supplied actual compositor pointer-grab events; a virtual
keyboard entered text. Detaching beta created a second surface. Moving alpha out of the original/root window
then closed that original window while the destination and process survived. Saving beta in the destination
produced exactly `wayland release marker`. An external open after root-window closure joined the surviving window:

![Wayland: transferred document saved successfully](tab-windows/wayland-merged.png)

An external invocation with a relative Unicode filename returned successfully in 0.206 seconds and joined the
existing X11 window. Its session contained three files in one window. Reopening that same file retained three
entries. A secondary `--safe-mode` invocation returned an error explaining that the running editor had
extensions enabled, rather than silently using the wrong startup mode.

`python3 scripts/window-smoke.py --binary target/release/drin` provides a repeatable isolated X11 check for
detach/merge, source closure, exact unsaved text, local reorder, Escape cancellation, Unicode forwarding and
startup-mode refusal. It requires Xvfb and xdotool. Those are development tools, not runtime dependencies.

## Portability and data integrity

The application passed cross-target `cargo check` for `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`.
Windows/macOS interactive behavior has not been exercised on physical or virtual machines in this session.
The shell also uses desktop coordinates on macOS to accommodate AppKit's enter-without-move
events; Wayland continues to use local pointer-focus handoff.

Unit/headless coverage verifies transfer identity, Undo/Redo, selection/widget-state migration, pinned ordering,
scroll retention, busy/full destinations, failed native-window creation and recovery-record continuity. Moving
a 9 MiB rope allocated only 1,056 bytes of peak extra heap in the dedicated measurement; no document serialization
or reread occurs. Raw core-operation and resident-memory reruns are in `docs/perf-data/2026-11-27-tab-windows-*`.


The full workspace suite passed (957 tests, with nine release-only tests run separately). Targeted checks
also passed for the added scroll-state regression, all editor-frame memory tests, large-editor interaction
tests, lease/mailbox behavior, document transfers and both menu choices. Formatter, workspace/all-target Clippy,
SDK tests, real `wasm32-unknown-unknown` SDK example build, and builds with plugins disabled passed. The final
installed binary matches `target/release/drin` byte-for-byte. The X11 harness disables X server resets with
`-noreset`, so a short-lived input probe cannot reset its isolated display while the editor starts.
