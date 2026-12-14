//! Win32 queries only. HWNDs are borrowed from retained winit windows; no hooks or callbacks.
#![allow(unsafe_code)]
use windows_sys::Win32::{
    Foundation::POINT,
    UI::{
        Input::KeyboardAndMouse::GetCapture,
        WindowsAndMessaging::{IsChild, WindowFromPoint},
    },
};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
fn handle(window: &Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    let RawWindowHandle::Win32(h) = window.window_handle().ok()?.as_raw() else { return None };
    Some(h.hwnd.get() as *mut _)
}
pub(super) fn captured(window: &Window) -> bool {
    // SAFETY: GetCapture has no pointer inputs and does not retain or mutate the borrowed HWND.
    handle(window).is_some_and(|h| unsafe { GetCapture() } == h)
}
pub(super) fn hit(window: &Window, point: [f64; 2]) -> bool {
    let Some(h) = handle(window) else { return false };
    // SAFETY: coordinates are passed by value, and IsChild accepts borrowed live HWNDs. Neither
    // function retains a pointer; the window Arc stays alive throughout the call.
    let top = unsafe { WindowFromPoint(POINT { x: point[0] as i32, y: point[1] as i32 }) };
    top == h || unsafe { IsChild(h, top) } != 0
}
