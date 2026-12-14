# Clipboard failed-cut recovery

Drin processes egui's `CopyText` output after the UI frame. If the native clipboard backend rejects
that write (for example, because a display clipboard service is unavailable), the shell retains the
exact payload transiently and gives it priority for the next paste. This preserves a cut's text after
the document edit has already happened. A later successful copy replaces and clears that fallback;
empty copies also clear it. The fallback belongs to the individual window and is lost when that
window closes.

The application receives an additive `Host::on_clipboard_error` callback and shows a toast explaining
that Drin's internal fallback is available while external applications cannot paste the text. The
recovery does not claim that a cut waits for acknowledgement from the operating system: the existing
frame ordering remains unchanged.

The native write temporarily clones the payload because the backend consumes its argument without
returning it on failure. Success retains no extra recovery buffer; failure retains one exact payload
per window until a successful copy or window close. Paste clones that retained payload for the input
event. Thus this safety fix can increase peak/retained memory by the selection size; it is not a memory
optimization. No native-backend RSS comparison was measured. The injected failure tests verify exact
Unicode recovery, clearing after success, empty-payload stale suppression, and missing-backend behavior.
