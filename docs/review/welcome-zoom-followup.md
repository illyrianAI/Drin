# Welcome tab, centering and search zoom — 2026-11-27

Status: implemented, final local verification passed, ordinary release installed.

- Closing the final document now selects Welcome and resets its dismissal state. The thin internal empty document
  required by existing window invariants is hidden from the tab strip; New Tab consumes it rather than creating a
  second visible blank document. Dirty-tab prompts and save continuations remain unchanged.
- Welcome uses a floating-point content rectangle with an explicit vertical layout. The old horizontal padding was
  cast to `i8`, overflowing in wide windows. Regression checks cover 960/1920/2560 widths and footer placement.
  The page is horizontally centered in its available editor area; it retains its existing top spacing.
- Find/Replace inputs now use the editor's monospace text style, and floating width follows editor font zoom while
  remaining bounded by the editor area. Fields occupy their own rows and controls wrap on narrow windows. Empty
  count labels are omitted; rendering one while the count is idle caused overlapping wrapped controls in testing.

The initial four regressions failed on the baseline and passed after fixes. A fifth checks maximum zoom in narrow
320/600/1000-point editor areas, including replacement controls. Zoom tests cover enlargement and return to the
original text/box size, and assert non-overlapping text. Rendered light/dark Welcome pages and 12/24-point Find
panels are inspected; the test images use synthetic recent paths, not user data. Image review caught an intermediate
layout inheritance error, which was corrected before final verification. Interrupted intermediate matrix runs are
not used as final-state evidence.

No settings/session formats, public APIs, extension contracts, document bytes or save encodings changed. No speed
or memory improvement is claimed; existing operation benchmarks are verification checks rather than comparative
measurements. Native Windows/macOS and native Wayland behavior remain unverified.


Final results: **934 workspace tests passed, 0 failed, 9 ignored**; all nine release ignored guards passed.
Formatting, default/all-feature Clippy, built-in-only check, SBOM, opsbench sizes 1/10/50, rssbench 40 --trim,
extkit release build, Base64 native tests/release-WASM build and cargo-deny passed. The final matrix supersedes the
intermediate run whose old three-tab test still assumed an extra placeholder. That test now checks initial reuse
and retains its original three-tab cycling coverage. The close regression also covers the recovered-tab placeholder.

A real ordinary-release Xvfb/X11 run at 1900×900 exercised startup, Ctrl+N/Ctrl+W, Ctrl+F, eight Ctrl+Plus and eight
Ctrl+Minus operations, then closed with exit 0. Native screenshots were inspected: Welcome is the only tab after
closing the final blank document, content is centered, query text stays intact, and the search panel enlarges and
returns to its original scale without overlapping controls. This is not native Wayland or Windows/macOS evidence.
Settings/session/journal roots were scratch directories; running user windows were not restarted or terminated.

Commands/exits, baseline failures, native driver/results, screenshots and installed/target hashes are in
[the evidence directory](welcome-zoom/). No runtime performance improvement is claimed.
