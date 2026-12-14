# Large-file editing and normal Open — 2026-11-27

Baseline: `208b43c`. Status: implemented, verified, ordinary release installed. The reported generic typing failure remains unreproduced.

## Confirmed behavior and changes

Normal asynchronous Open previously called `open_viewer` automatically when document/tab admission failed or the
worker returned an oversized-file error. That changed an editing request into a read-only page without an explicit
choice. It is a confirmed state transition in `window/open_jobs.rs`; the before-fix test fails because a viewer exists.

Normal Open now either opens an editable document or reports the admission/open error. It does not change to a
read-only page. Existing document/tab budgets remain enforced; files above those budgets are not made editable by
this change. Explicit File → Open Read-Only still uses bounded paging and has text/hex regression coverage.

The automatic “Large file mode” banner, its Read-Only suggestion, and the status-bar size-mode warning were removed
at the user's request. Recovery notices, actual errors, memory warnings, file size/encoding details and the explicit
viewer command remain. Unused dismissal state and translation entries were removed. A rendered-text regression
fails before the change and passes after it, retaining the recovery notice while excluding the size warnings.

There are no public API, extension ABI, document storage, settings/session schema or save-format changes. This is
not partial loading: the editable rope still holds the complete decoded document. No RAM/CPU improvement is claimed.

## Typing symptom: not reproduced as a general input failure

The user's report is that clicking a large document and typing does nothing. The complete-window regression and
isolated native X11 controls pass on the baseline. Baseline native typing and explicit-save byte checks passed for
8,204-byte and 1,048,588-byte multiline files, a 41,943,052-byte multiline file, and a 20,971,520-byte single line.
This does not establish the cause of the user's particular failure. Automatic read-only admission is a possible
explanation only when its budget/size conditions apply; that connection is not confirmed for the user's document.

Full-window tests cover exact 49,151/49,153-byte editor thresholds, 1 MiB and 40 MiB multiline documents, a 1 MiB
single line, Unicode Text/IME commits, normalized paste, insertion position, dirty state, undo/redo, asynchronous
opening, tab switching and Find focus. They exercise real pointer press/release and the complete UI command path.
A Unicode fixture uses Rust escapes to avoid the UI font scanner mistaking test-only CJK data for product chrome;
the runtime input remains the same Unicode text.

## Verification method and limitations

All documents and XDG settings/session/journal roots are scratch paths. Native input uses a dedicated Xvfb X11
display (`:190`) with XTEST events and the ordinary release binary. The first attempts to focus windows on the
GNOME Wayland desktop did not deliver typing even to the small-file control and are excluded as invalid harness
results. The isolated display avoids sending keyboard/mouse input to the user's desktop or documents.

Native reruns validate complete saved bytes after typing, undo, redo, deletion and undoing deletion, including BOM,
UTF-16LE and CRLF preservation. Native Wayland, real IME candidate/composition behavior and Windows/macOS input
remain unverified. File size/caret behavior for the user's failing case has been requested; no speculative keyboard
handler change is made without reproduction.

Final verification: **929 workspace tests passed, 0 failed, 9 ignored**, and all nine ignored release guards passed.
Formatting, default/all-feature workspace Clippy, built-in-only checking, SBOM, opsbench sizes 1/10/50, rssbench
40 --trim, cargo-deny, extkit release build and Base64 native tests/release-WASM build passed. Eight native cases
completed all five byte validations (type/save, undo/save, redo/save, delete/save, undo-delete/save) and closed with
exit 0. Inputs include both sides of 48 KiB, 1/40 MiB, a 20 MiB single line, UTF-8 BOM and UTF-16LE/CRLF.
The inspected screenshot shows inserted text with a caret and no size-mode banner/status warning.

The native harness initially used Ctrl+Y for Redo; Drin's registered shortcut is Ctrl+Shift+Z. That first result was a
harness error, not a product regression; the corrected eight-case run is authoritative. Regressions for automatic
fallback and the banner fail before and pass after. Ordinary typing tests also pass before this change.

Exact commands/exits, before-fix failures, native driver/results, screenshot and matching target/installed binary
hashes are retained in [the evidence directory](large-file-editing/). Ordinary release SHA-256:
`48162eeccd9632c7601a58a99c85c1f6c408ca5a1795b88c5ffe74e4d5eddec6`.
Native Wayland/user-document reproduction remains outstanding; no general keyboard-handler fix is claimed.
