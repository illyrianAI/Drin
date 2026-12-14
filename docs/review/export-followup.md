# HTML preview export follow-up

HTML export is destination-driven and revision-bound. The command validates a current, successful preview before opening a Save File picker, then retains only the tab UID, revision, and format handle while the picker is open. The selected destination is checked against the source by canonical path and file identity (including hard links), and its observed `FileStamp` is passed to `write_atomic_checked_with` so a change between selection and replacement fails closed.

Export never changes the document, its path, history, dirty state, or saved stamp. Cancelled dialogs, closed tabs, edits, format changes/revocation, stale previews, diagnostics, and oversized/empty previews all result in no write. The Linux picker continues to provide its existing explicit overwrite confirmation; native Windows/macOS save pickers are used when available.

The final filesystem check and atomic rename are necessarily separate operations on portable filesystems; the checked writer narrows that race and reports a changed destination rather than overwriting an observed update.
