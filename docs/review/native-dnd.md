# Native file drops and tab previews

During a held gesture only the dragged tab follows the pointer at 50% opacity. The capture
contains no native title bar, File/Edit menu, sidebar, editor or footer. Releasing over a tab
strip reorders or merges; releasing elsewhere opens a separate window. Escape preserves the
source and its document. The source remains intact until release, including its last tab.

The bounded CPU capture is at most 256×64 pixels with straight alpha 128. X11/Windows/macOS
use winit custom cursors. Older Wayland compositors use the same cursor with the ordinary
pointer grab and a bounded 60 ms local-focus handoff after release. On GNOME with toplevel-drag,
a data-device icon carries premultiplied ARGB pixels; its surface commits after receiving its
native drag role. No editor window is attached during the gesture. Native drop/cancel settles
the transaction. The compositor may draw its own pointer beside the icon.

Documents move as existing `Tab` objects: no serialization, file reread, save or rope copy.
Undo/Redo, selection, scroll and journal identity travel with the document. Creation failure
keeps it in the source. Busy operations block transfer and incoming opens cannot consume the
reserved source slot.

File offers use `text/uri-list` on Wayland and native path batches elsewhere. Receives are
nonblocking, limited to 1 MiB, 128 paths, four concurrent receives and a five-second deadline.
Remote URIs, malformed escapes and NULs fail before opening. Directories show a notice without
recursion. Loaded/pending files deduplicate across windows while retaining dirty text; an
explicit empty tab survives and Welcome may reuse its hidden placeholder.

The existing unsafe exception remains restricted to three proxy-import blocks in
`native-dnd/src/wayland/ffi.rs` and three read-only HWND queries in `windows_ffi.rs`.
The change adds no unsafe blocks, dependencies, GPU context, network or idle thread.

## Reproducing verification

All fixtures use private displays, profiles and temporary documents. They never control the
user's desktop. Development tools are never launched by product code.

```sh
cargo build --release -p drin
install -m755 target/release/drin ~/.local/bin/drin
cargo build -p native-dnd --examples
python3 scripts/window-smoke.py
python3 scripts/wayland-dnd-smoke.py
/usr/bin/python3 scripts/gnome-dnd-smoke.py
```

X11 requires Xvfb/xdotool; Sway requires wtype, grim and Gtk4/PyGObject. GNOME requires
GNOME Shell and PyGObject, and starts its own D-Bus session and disposable compositor.
`DRIN_TEST_BINARY` selects the binary for Wayland checks; `DRIN_DND_RESULTS` selects artifacts.
Windows/macOS cross-compilation covers their code paths; GUI behavior there remains untested.

The X11 fixture reads the actual native cursor bitmap and requires alpha 128 for every pixel,
tab-only dimensions and changed cursor coordinates while held. Wayland screenshot oracles
require tab-only bounds and half-opacity compositing at two held-pointer positions. They also
require exactly one real editor window until release, so a full editor or an invisible preview
cannot pass. Source/merge checks wait for the transferred document to finish mapping.

The final run passed **986 workspace tests** and **nine release-only guards**, plus formatting,
Clippy, SDK native/wasm builds, benchmarks and platform compile checks.

[Check manifest](native-dnd/checks.json), [X11](native-dnd/x11.log),
[Sway/files](native-dnd/wayland.log), [GNOME](native-dnd/gnome.log),
[pixel measurements](native-dnd/tab-preview-pixels.json) and
[workspace result](native-dnd/workspace-result.json) record the final validation.
The suites cover Unicode/multiple/duplicate drops, remote rejection, explicit empty tabs,
Welcome, history/selection/scroll, Escape, creation failure, unsaved text across windows,
reordering, single-instance forwarding and the last-window lifecycle.

![Tab preview during a held gesture](native-dnd/gnome-held-one.png)
![Tab preview after moving the pointer](native-dnd/gnome-held-two.png)

[Performance measurements](../PERF.md) include binary size and resident memory. The installed
binary must match the release artifact byte-for-byte.
