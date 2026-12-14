# X11 startup failure — confirmed native defect

The ordinary release exited before mapping a window when launched with Wayland unset and an X11 display available:
`Surface("The provided display returned an unsupported platform: Xlib ...")`. The native probe retained that error.

`app-shell/Cargo.toml` enabled Winit's `x11` window backend but configured Softbuffer 0.4.8 with only `wayland` and
`x11-dlopen`. In that dependency, `x11-dlopen` selects dynamic loading dependencies; it does not enable the `x11`
software-surface implementation. Enabling `x11` fixes the capability mismatch without enabling a GPU backend.

The policy regression `linux_window_backends_have_matching_software_surface_backends` failed on the old manifest and
passed after the fix. A rebuilt ordinary release then mapped its X11 client window, rendered/remained live during the
smoke, and closed through WM_DELETE_WINDOW with exit 0. Initial shutdown-probe failures were resolved by correcting
client-window discovery/message delivery; no application shutdown defect was established by those failures.

The lockfile adds one edge from Softbuffer to the already-locked `as-raw-xcb-connection`. No package versions or
package set changed. Normal dependency nodes are 157 before and after (including local workspace packages), with no
added/removed nodes. SBOM verification passed. See `x11-dependency-change.json` and final check logs.

The complete final-state verification is rerun in an isolated cache with debug symbols disabled, then that cache is
removed. This keeps verification from recreating the discarded multi-gigabyte debug-symbol cache. Native Windows/macOS
runtime remains unverified; this Linux fix is not evidence of those platforms' behavior.
