//! One data device per seat on winit's connection; never touches the clipboard selection.
mod dispatch;
mod ffi;
mod icon;
mod receive;
use super::{Event, Preview, Target};
use std::{collections::HashMap, fs::File, sync::Arc, time::Instant};
use wayland_client::{
    protocol::{
        wl_compositor::WlCompositor, wl_data_device::WlDataDevice, wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::WlDataOffer, wl_data_source::WlDataSource, wl_pointer::WlPointer, wl_seat::WlSeat,
        wl_shm::WlShm, wl_surface::WlSurface,
    },
    Connection, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::xdg::toplevel_drag::v1::client::{
    xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1, xdg_toplevel_drag_v1::XdgToplevelDragV1,
};
use winit::{event_loop::OwnedDisplayHandle, window::Window};

const URI: &str = "text/uri-list";
struct Seat {
    seat: WlSeat,
    device: Option<WlDataDevice>,
    pointer: Option<WlPointer>,
    press: Option<(u32, WlSurface)>,
    enter_serial: u32,
}
struct Offer {
    files: bool,
    tab: bool,
}
struct Incoming {
    file: File,
    bytes: Vec<u8>,
    offer: WlDataOffer,
    key: u64,
    start: Instant,
}
struct Drag {
    source: WlDataSource,
    seat: u32,
    toplevel: Option<XdgToplevelDragV1>,
    mime: String,
    icon: Option<icon::Icon>,
    ended: bool,
}
struct Fallback {
    key: u64,
    seat: u32,
    released: Option<Instant>,
    target: Target,
}
#[derive(Default)]
struct State {
    manager: Option<WlDataDeviceManager>,
    toplevel: Option<XdgToplevelDragManagerV1>,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    seats: HashMap<u32, Seat>,
    windows: HashMap<u64, (Arc<Window>, WlSurface)>,
    offers: HashMap<wayland_client::backend::ObjectId, Offer>,
    entered: HashMap<u32, (WlDataOffer, u64, [f64; 2])>,
    incoming: Vec<Incoming>,
    drag: Option<Drag>,
    fallback: Option<Fallback>,
    events: Vec<Event>,
    nonce: u64,
}
pub(super) struct Wayland {
    queue: EventQueue<State>,
    state: State,
    conn: Connection,
    // Must outlive all foreign proxies and the borrowed connection.
    _display: OwnedDisplayHandle,
}
impl Wayland {
    pub fn new(display: OwnedDisplayHandle) -> Option<Self> {
        let conn = ffi::connect(&display)?;
        let mut queue = conn.new_event_queue();
        let mut state = State::default();
        conn.display().get_registry(&queue.handle(), ());
        queue.roundtrip(&mut state).ok()?;
        // Seat capability events follow registry binding. Register our pointer before any drag.
        queue.roundtrip(&mut state).ok()?;
        Some(Self { queue, state, conn, _display: display })
    }
    pub fn register(&mut self, key: u64, window: Arc<Window>) {
        if let Some(surface) = ffi::surface(&self.conn, &window) {
            self.state.windows.insert(key, (window, surface));
        }
    }
    pub fn unregister(&mut self, key: u64) {
        self.state.unregister_window(key);
    }
    pub fn begin(&mut self, key: u64, preview: Preview) -> bool {
        let _ = self.queue.dispatch_pending(&mut self.state);
        if self.state.drag.is_some() || self.state.fallback.is_some() {
            return false;
        }
        let Some((_, surface)) = self.state.windows.get(&key) else { return false };
        let Some((device, serial, seat_name)) = self.state.seats.iter().find_map(|(name, s)| {
            let (serial, pressed) = s.press.as_ref()?;
            (pressed == surface && *serial != 0).then(|| s.device.clone().map(|d| (d, *serial, *name))).flatten()
        }) else {
            return false;
        };
        if self.state.toplevel.is_none() {
            self.state.fallback = Some(Fallback { key, seat: seat_name, released: None, target: None });
            let _ = self.conn.flush();
            return true;
        }
        let Some(manager) = &self.state.manager else { return false };
        let qh = self.queue.handle();
        let source = manager.create_data_source(&qh, ());
        self.state.nonce = self.state.nonce.wrapping_add(1);
        let mime = format!("application/x-drin-tab-{}-{}", std::process::id(), self.state.nonce);
        source.offer(mime.clone());
        if source.version() >= 3 {
            source.set_actions(wayland_client::protocol::wl_data_device_manager::DndAction::Move);
        }
        let toplevel = self.state.toplevel.as_ref().map(|m| m.get_xdg_toplevel_drag(&source, &qh, ()));
        let Some(icon) = self
            .state
            .compositor
            .as_ref()
            .zip(self.state.shm.as_ref())
            .and_then(|(c, s)| icon::Icon::new(c, s, &qh, preview))
        else {
            if let Some(toplevel) = toplevel {
                toplevel.destroy();
            }
            source.destroy();
            return false;
        };
        device.start_drag(Some(&source), surface, Some(&icon.surface), serial);
        // Commit after assigning the drag-icon role: Mutter otherwise leaves it unmapped.
        icon.surface.commit();
        self.state.drag = Some(Drag { source, seat: seat_name, toplevel, mime, icon: Some(icon), ended: false });
        let _ = self.conn.flush();
        true
    }
    pub fn live_window(&self) -> bool {
        self.state.toplevel.is_some()
    }
    pub fn attach(&mut self, key: u64) -> bool {
        let Some(drag) = self.state.drag.as_mut().filter(|d| !d.ended) else { return false };
        let Some(toplevel_drag) = &drag.toplevel else { return false };
        let Some((window, _)) = self.state.windows.get(&key) else { return false };
        let Some(toplevel) = ffi::toplevel(&self.conn, window) else { return false };
        toplevel_drag.attach(&toplevel, 80, 20);
        // Once a real window is attached the thumbnail would obscure the document.
        if let Some(icon) = drag.icon.take() {
            drop(icon);
        }
        let _ = self.conn.flush();
        true
    }
    pub fn motion(&mut self, key: u64, local: [f64; 2]) -> Option<Event> {
        let fallback = self.state.fallback.as_mut()?;
        if fallback.released.is_some() {
            return None;
        }
        let (window, _) = self.state.windows.get(&key)?;
        let size = window.inner_size();
        fallback.target = (local[0] >= 0.0
            && local[1] >= 0.0
            && local[0] < f64::from(size.width)
            && local[1] < f64::from(size.height))
        .then_some((key, [local[0] / window.scale_factor(), local[1] / window.scale_factor()]));
        Some(Event::Motion(fallback.target))
    }
    pub fn release(&mut self) {
        if let Some(f) = &mut self.state.fallback {
            f.released = Some(Instant::now());
        }
    }
    pub fn end(&mut self) {
        if let Some(mut drag) = self.state.drag.take() {
            self.state.cleanup_seat_offer(drag.seat);
            if let Some(t) = drag.toplevel.take() {
                t.destroy();
            }
            drop(drag.icon.take());
            drag.source.destroy();
        }
        if let Some(f) = self.state.fallback.take() {
            if let Some((win, _)) = self.state.windows.get(&f.key) {
                win.set_cursor(winit::window::CursorIcon::Default);
            }
        }
        let _ = self.conn.flush();
    }
    pub fn pending(&self) -> bool {
        !self.state.incoming.is_empty() || self.state.drag.is_some() || self.state.fallback.is_some()
    }
    pub fn pump(&mut self) -> Vec<Event> {
        if self.queue.dispatch_pending(&mut self.state).is_err() && self.state.drag.is_some() {
            self.state.events.push(Event::Cancelled);
        }
        self.state.read_offers();
        if let Some(f) = &self.state.fallback {
            if let Some(released) = f.released {
                if f.target.is_some() || released.elapsed() >= std::time::Duration::from_millis(60) {
                    self.state.events.push(Event::Released(f.target));
                    self.end();
                }
            }
        }
        let _ = self.conn.flush();
        std::mem::take(&mut self.state.events)
    }
}
impl State {
    fn cancel_seat(&mut self, name: u32) {
        if self.drag.as_ref().is_some_and(|d| d.seat == name) {
            self.end_drag(true);
        }
        if self.fallback.as_ref().is_some_and(|f| f.seat == name) {
            self.events.push(Event::Cancelled);
        }
    }

    fn target(&self) -> Target {
        self.entered.get(&self.drag.as_ref()?.seat).map(|(_, key, p)| (*key, *p))
    }
    fn key(&self, surface: &WlSurface) -> Option<u64> {
        self.windows.iter().find_map(|(key, (_, s))| (s == surface).then_some(*key))
    }
    fn end_drag(&mut self, cancelled: bool) {
        if let Some(drag) = self.drag.as_mut().filter(|d| !d.ended) {
            drag.ended = true;
            if let Some(t) = drag.toplevel.take() {
                t.destroy();
            }
            self.events.push(if cancelled { Event::Cancelled } else { Event::Released(self.target()) });
        }
    }
    fn setup_seats(&mut self, qh: &QueueHandle<Self>) {
        for (name, seat) in &mut self.seats {
            if seat.device.is_none() {
                if let Some(m) = &self.manager {
                    seat.device = Some(m.get_data_device(&seat.seat, qh, *name));
                }
            }
        }
    }
    fn unregister_window(&mut self, key: u64) {
        self.windows.remove(&key);
        self.incoming.retain(|r| r.key != key);
        self.entered.retain(|_, (offer, window, _)| {
            if *window != key {
                return true;
            }
            self.offers.remove(&offer.id());
            offer.destroy();
            false
        });
        if let Some(f) = &mut self.fallback {
            if f.target.is_some_and(|(k, _)| k == key) {
                f.target = None;
            }
        }
    }
    fn cleanup_seat_offer(&mut self, seat: u32) {
        if let Some((offer, _, _)) = self.entered.get(&seat) {
            if !self.offers.contains_key(&offer.id()) {
                if let Some((offer, _, _)) = self.entered.remove(&seat) {
                    offer.destroy();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unregister_clears_matching_fallback_target_and_keeps_others() {
        let mut state = State {
            fallback: Some(Fallback { key: 1, seat: 1, released: None, target: Some((2, [10.0, 20.0])) }),
            ..Default::default()
        };
        state.unregister_window(3);
        assert_eq!(state.fallback.as_ref().and_then(|f| f.target), Some((2, [10.0, 20.0])));
        state.unregister_window(2);
        assert_eq!(state.fallback.as_ref().and_then(|f| f.target), None);
    }
}
