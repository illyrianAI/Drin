# Windows and document tabs

Drin runs one editor process per configuration profile. Opening files from a file manager or another `drin`
invocation sends their paths to that process. New files join the last focused window; an already loaded or queued
file selects its existing window. An invocation without files activates the last focused window. Different
configuration directories remain independent, including scratch profiles used by tests.

Drag a document's tab title to reorder tabs. Only the tab follows the pointer at 50% opacity;
the preview excludes the native title bar, File/Edit menu, sidebar, editor and status bar.
Release over another window's tab strip to merge there, or elsewhere to open a separate window.
Escape cancels the gesture. The source stays intact until release, including for its last tab.
Pinned tabs remain in their pinned group. The tab menu also offers window transfers.
Settings, Welcome, extension details and read-only viewer pages belong to their window.

Drop local files anywhere in a receiving Drin window to open new tabs through the background queue.
An explicit empty tab is retained; the hidden Welcome placeholder can be reused. A file already
loaded or queued in any Drin window selects that existing document, preserving unsaved text.
Directories show a notice and are never scanned recursively. Remote URIs, malformed escapes,
NULs and offers beyond 128 files or 1 MiB are rejected. Native desktop path batches use the same
limits. File opens wait for an active tab gesture to finish so its original slot remains reserved.

Moving the last document closes its source window, unless that window still has queued/deferred files or
non-document pages. Explicitly closing the last document also closes its window when another ready Drin window
survives; the sole window retains Welcome. Other pages, pending files and active operations keep the window open.
This reacts to a document-close event, so newly created empty windows stay open. Unsaved documents finish their
save/discard decision before they can trigger automatic window closure. Closing any native window affects that window only; Quit still checks all windows. Closing
the final window retains its saved-file session for the next launch. Transfers do not save or reread documents,
and preserve unsaved changes, document identity, undo/redo, selection, bookmarks, pin status and editor scroll.

## Local instance coordination

The configuration directory's `instance/owner.lock` uses the operating system's file lock, released after exit
or a crash. A second startup lock serializes endpoint publication, preventing concurrent starts from finding a
previous run's mailbox. Each primary publishes a unique mailbox generation before restoring its session or
opening the recovery journal. A replacement removes recognized requests from the preceding generation without
following symlinks or recursively deleting unknown files.

Requests contain versioned native path bytes and startup-mode flags, never document text or executable commands.
Relative CLI paths become absolute in the caller. Non-Unicode Unix filenames and Windows UTF-16 names survive
the transfer. Limits: 128 paths, 128 KiB combined native path bytes, 1 MiB encoded message, 128 pending requests,
and 16 messages processed per poll. Atomic owner-only writes publish requests and replies. The primary polls
every 200 ms through the event loop, without rendering idle frames or retaining a background thread. A secondary
waits up to ten seconds for acceptance; timeout reports an error and never starts a second editor.

An existing normal process refuses `--safe-mode`: close Drin first to restart without extensions. Secondary
`--extension-dev` requests are also refused, so external opens cannot change extension startup configuration.
Requests received during closing or a conflicting modal operation are refused with a reason. An acknowledgement
means the paths were accepted into the bounded open queue; read failures remain visible in the editor.

## Transfer ownership and native input

`native-dnd` supplies typed file/motion/drop/cancel events to the shell. File drops on Wayland
use `wl_data_device`. Tab gestures use a CPU data-device icon on Wayland compositors supporting toplevel-drag,
and a winit custom cursor on X11/Windows/macOS and older Wayland compositors.
The bounded 256×64 capture contains only the tab, using straight alpha 128; native Wayland icons use premultiplied ARGB. No document serialization, GPU or idle worker is involved.

Native Wayland drag events preserve Escape and release semantics. The cursor fallback retains
the ordinary pointer grab and waits up to 60 ms for local pointer-focus handoff without guessing global coordinates. On other
desktops, native stacking identifies the receiving window. Creation failure leaves the document
in its original source. No real editor window is moved or exposed during the held gesture.

The application moves the existing `Tab`, including its `Document` and history. A new native window must exist
before the provisional move. Application actions and incoming opens cannot consume its reserved slot
until the gesture commits or rolls back. Window-scoped font layouts are discarded; small-editor widget state is moved between
egui contexts and both editors retain per-document scroll. Busy save, format, extension-command, export and modal
flows block transfer. Recovery entries use stable document UIDs, so moving a document cannot delete its journal
record while a replacement is still pending. Focus requests remain subject to the operating system's policy.

## Verification

Unit/headless tests cover lease ownership, restart, stale generations, bounded malformed input, native filename
round trips, acknowledgement/refusal, pointer handoff, cancellation, document ownership/history, widget state,
recovery identity, pinned ordering, full/busy destinations, and both transfer menu choices. A 9 MiB document's
transfer has a constant-memory guard. `scripts/window-smoke.py` exercises real X11 windows using an isolated
Xvfb display and profile. Wayland smoke tests live in `scripts/wayland-dnd-smoke.py` and `scripts/gnome-dnd-smoke.py`; both assert tab-only bounds and composited half-opacity pixels at two positions while the mouse remains held. X11 reads the native cursor bitmap and verifies its alpha. Windows/macOS compile checks do not replace GUI testing on those systems. See [native DND evidence](review/native-dnd.md), [earlier review evidence](review/tab-windows.md) and [performance measurements](PERF.md).
