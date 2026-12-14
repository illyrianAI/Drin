//! The only native pointer bridge. No callbacks, dereferences, allocations or ownership transfers.
#![allow(unsafe_code)]
use wayland_client::{
    backend::{Backend, ObjectId},
    protocol::wl_surface::WlSurface,
    Connection, Proxy,
};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use winit::platform::wayland::WindowExtWayland;
use winit::{
    event_loop::OwnedDisplayHandle,
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};

// Callers retain OwnedDisplayHandle until AFTER Connection/queue/proxies are dropped. Winit owns
// and reads the display; our dedicated event queue only dispatches its own objects on its thread.
pub(super) fn connect(display: &OwnedDisplayHandle) -> Option<Connection> {
    let RawDisplayHandle::Wayland(raw) = display.display_handle().ok()?.as_raw() else { return None };
    // SAFETY: winit's live owned display handle guarantees a libwayland wl_display for this lifetime.
    Some(Connection::from_backend(unsafe { Backend::from_foreign_display(raw.display.as_ptr().cast()) }))
}
pub(super) fn surface(conn: &Connection, window: &Window) -> Option<WlSurface> {
    let RawWindowHandle::Wayland(raw) = window.window_handle().ok()?.as_raw() else { return None };
    // SAFETY: winit's live window owns a wl_surface on the retained display. from_ptr marks the
    // object foreign: dropping this Proxy never destroys winit's surface or changes its queue.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), raw.surface.as_ptr().cast()) }.ok()?;
    WlSurface::from_id(conn, id).ok()
}
pub(super) fn toplevel(conn: &Connection, window: &Window) -> Option<XdgToplevel> {
    let raw = window.xdg_toplevel()?;
    // SAFETY: WindowExtWayland returns the live xdg_toplevel belonging to this retained window.
    let id = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), raw.as_ptr().cast()) }.ok()?;
    XdgToplevel::from_id(conn, id).ok()
}
