# Welcome branding, typography and close protection — 2026-11-27

Follow-up to [Welcome/zoom verification](welcome-zoom-followup.md). Final local verification passed; the ordinary release is installed.

## Confirmed behavior and corrections

- The Welcome badge painted four strokes forming an R. It now shares the closed six-edge D painter with the
  menubar. A geometry regression failed on the R (4 edges versus 6) and passes on the D.
- Welcome text was too small for the requested presentation. Body/buttons are now 16 points, small text 13,
  title 28 and section headings 12.5. The sizes are scoped to Welcome, and a rendered-text regression checks
  the sizes and that the global UI body font is unchanged. Light/dark 960×640 and 1920×900 images were rendered.
- The sole Welcome previously accepted its close action, exposing the internal blank editor. A regression
  failed at the immediate post-action assertion. The window now rejects both CloseWelcome and the Close Tab
  command when Welcome is the only tab. The tab model uses an optional close action so it renders no close
  button and dispatches no middle-click close in that state. Other pages keep their close actions.
- Closing an untitled tab alongside a file is tested in both tab orders: the same file UID/text remains active,
  without a dirty prompt or Welcome taking over. Closing the final document and New Tab placeholder reuse
  retain their earlier regressions.

No document bytes, settings/session serialization or extension ABI changed. `PageTab::close` is an internal
frontend Rust type changed to Option<Action>; no extension contract uses it. No runtime speed/RAM improvement
is claimed. Native Wayland and Windows/macOS execution remain unverified.

## Final verification

The final matrix passed: formatting, workspace/all-target Clippy, all-feature Clippy, built-in-only build check,
SBOM, **937 workspace tests (0 failed, 9 ignored)**, all **9 release ignored guards**, opsbench sizes 1/10/50,
rssbench 40 --trim, extkit release build, Base64 native tests and release wasm32 build, and cargo-deny. Debug
checks used target/welcome-checks, CARGO_INCREMENTAL=0 and debug/test symbols disabled; all builds used two
Cargo jobs. Dependencies were locked. Exact commands/exits and benchmark logs are in [evidence](welcome-branding/).

An isolated ordinary-release Xvfb/X11 window at 1900×900 exercised Ctrl+W and middle-click on the sole Welcome,
New Tab/final-tab close, Find, eight zoom increases and decreases, and clean window shutdown (exit 0). Screenshots
were inspected for the missing close button, retained Welcome, D badge and readable layout. Scratch XDG roots
kept user settings/sessions/journals separate; user windows were not restarted or terminated. This does not
establish native Wayland, Windows or macOS behavior.

The built and installed ordinary releases have matching SHA-256
`a246be3651001488a5a2d9ad6400f9d4dbd7faee3043aca313e6e74623763c54`.
Developer hooks are disabled. Current changes are uncommitted.
