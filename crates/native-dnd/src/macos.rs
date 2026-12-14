//! Safe AppKit queries on the event-loop thread. No ObjC pointer casts or retained foreign objects.
use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSEvent, NSWindow};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
pub(super) fn captured() -> bool {
    let Some(mtm) = MainThreadMarker::new() else { return false };
    NSApplication::sharedApplication(mtm).isActive() && NSEvent::pressedMouseButtons() & 1 != 0
}
pub(super) fn hit(window: &Window) -> bool {
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let Some(raw) = window.window_handle().ok().map(|h| h.as_raw()) else { return false };
    let RawWindowHandle::AppKit(raw) = raw else { return false };
    let app = NSApplication::sharedApplication(mtm);
    let top = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(NSEvent::mouseLocation(), 0, mtm);
    app.windows().iter().any(|w| {
        w.windowNumber() == top
            && w.contentView().is_some_and(|v| Retained::as_ptr(&v).cast::<std::ffi::c_void>() == raw.ns_view.as_ptr())
    })
}
