use super::*;
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer, wl_registry, wl_seat,
    },
    Dispatch, WEnum,
};
impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        r: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        match e {
            wl_registry::Event::Global { name, interface, version } => {
                match interface.as_str() {
                    "wl_data_device_manager" => s.manager = Some(r.bind(name, version.min(3), q, ())),
                    "xdg_toplevel_drag_manager_v1" => s.toplevel = Some(r.bind(name, 1, q, ())),
                    "wl_compositor" => s.compositor = Some(r.bind(name, version.min(4), q, ())),
                    "wl_shm" => s.shm = Some(r.bind(name, 1, q, ())),
                    "wl_seat" => {
                        let seat = r.bind(name, version.min(5), q, name);
                        s.seats.insert(name, Seat { seat, device: None, pointer: None, press: None, enter_serial: 0 });
                    }
                    _ => {}
                }
                s.setup_seats(q);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(seat) = s.seats.remove(&name) {
                    s.cancel_seat(name);
                    if let Some(p) = seat.pointer {
                        p.release();
                    }
                    if let Some(d) = seat.device {
                        if d.version() >= 2 {
                            d.release();
                        }
                    }
                    if seat.seat.version() >= 5 {
                        seat.seat.release();
                    }
                }
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_seat::WlSeat, u32> for State {
    fn event(s: &mut Self, _: &WlSeat, e: wl_seat::Event, name: &u32, _: &Connection, q: &QueueHandle<Self>) {
        let Some(seat) = s.seats.get_mut(name) else { return };
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e {
            if c.contains(wl_seat::Capability::Pointer) && seat.pointer.is_none() {
                seat.pointer = Some(seat.seat.get_pointer(q, *name));
            } else if !c.contains(wl_seat::Capability::Pointer) {
                if let Some(p) = seat.pointer.take() {
                    p.release();
                }
                seat.press = None;
                s.cancel_seat(*name);
            }
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, u32> for State {
    fn event(s: &mut Self, _: &WlPointer, e: wl_pointer::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let Some(seat) = s.seats.get_mut(name) else { return };
        match e {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                seat.enter_serial = serial;
                seat.press = Some((0, surface.clone()));
                let key = s.key(&surface);
                if let Some(f) = &mut s.fallback {
                    if f.seat == *name && f.released.is_some() {
                        f.target = key.map(|k| (k, [surface_x, surface_y]));
                    }
                }
            }
            wl_pointer::Event::Button {
                serial,
                button: 0x110,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                if let Some((saved, _)) = &mut seat.press {
                    *saved = serial;
                }
            }
            wl_pointer::Event::Button {
                button: 0x110, state: WEnum::Value(wl_pointer::ButtonState::Released), ..
            } => {
                if let Some((saved, _)) = &mut seat.press {
                    *saved = 0;
                }
            }
            wl_pointer::Event::Leave { surface, .. }
                if seat.press.as_ref().is_some_and(|(_, pressed)| *pressed == surface) =>
            {
                seat.press = None;
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_data_device::WlDataDevice, u32> for State {
    fn event(
        s: &mut Self,
        _: &WlDataDevice,
        e: wl_data_device::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_data_device::Event::DataOffer { id } => {
                s.offers.insert(id.id(), Offer { files: false, tab: false });
            }
            wl_data_device::Event::Enter { serial, surface, x, y, id: Some(offer) } => {
                let Some(key) = s.key(&surface) else {
                    offer.accept(serial, None);
                    s.offers.remove(&offer.id());
                    offer.destroy();
                    return;
                };
                let Some(info) = s.offers.get(&offer.id()) else {
                    offer.accept(serial, None);
                    offer.destroy();
                    return;
                };
                let tab = info.tab && s.drag.as_ref().is_some_and(|d| d.seat == *name);
                let mime = if tab {
                    s.drag.as_ref().map(|d| d.mime.clone())
                } else if info.files {
                    Some(URI.into())
                } else {
                    None
                };
                offer.accept(serial, mime);
                if offer.version() >= 3 {
                    let action = if tab {
                        wl_data_device_manager::DndAction::Move
                    } else {
                        wl_data_device_manager::DndAction::Copy
                    };
                    offer.set_actions(action, action);
                }
                if let Some((old_offer, _, _)) = s.entered.insert(*name, (offer, key, [x, y])) {
                    s.offers.remove(&old_offer.id());
                    old_offer.destroy();
                }
                if tab {
                    s.events.push(Event::Motion(s.target()));
                }
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                if let Some((_, _, p)) = s.entered.get_mut(name) {
                    *p = [x, y];
                }
                if s.drag.as_ref().is_some_and(|d| d.seat == *name) {
                    s.events.push(Event::Motion(s.target()));
                }
            }
            wl_data_device::Event::Leave => {
                if let Some((offer, _, _)) = s.entered.remove(name) {
                    s.offers.remove(&offer.id());
                    offer.destroy();
                }
                if s.drag.as_ref().is_some_and(|d| d.seat == *name) {
                    s.events.push(Event::Motion(None));
                }
            }
            wl_data_device::Event::Drop => {
                let Some((offer, key, _)) = s.entered.get(name).cloned() else { return };
                let Some(info) = s.offers.remove(&offer.id()) else { return };
                if info.tab && s.drag.as_ref().is_some_and(|d| d.seat == *name) {
                    if offer.version() >= 3 {
                        offer.finish();
                    }
                } else {
                    if info.files {
                        if let Err(e) = s.receive_offer(&offer, key) {
                            s.events.push(Event::Error(key, e.into()));
                            offer.destroy();
                        }
                    } else {
                        offer.destroy();
                    }
                    s.entered.remove(name);
                }
            }
            wl_data_device::Event::Selection { id: Some(offer) } => {
                s.offers.remove(&offer.id());
                offer.destroy();
            }
            _ => {}
        }
    }
    wayland_client::event_created_child!(State, wl_data_device::WlDataDevice, [0 => (wl_data_offer::WlDataOffer, ())]);
}
impl Dispatch<wl_data_offer::WlDataOffer, ()> for State {
    fn event(s: &mut Self, o: &WlDataOffer, e: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = e {
            if let Some(info) = s.offers.get_mut(&o.id()) {
                info.files |= mime_type == URI;
                info.tab |= s.drag.as_ref().is_some_and(|d| d.mime == mime_type && !d.ended);
            }
        }
    }
}
impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(s: &mut Self, o: &WlDataSource, e: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if !s.drag.as_ref().is_some_and(|d| d.source == *o) {
            return;
        }
        match e {
            wl_data_source::Event::DndDropPerformed => s.end_drag(false),
            wl_data_source::Event::Cancelled => {
                s.end_drag(true);
                if let Some(d) = s.drag.take() {
                    s.cleanup_seat_offer(d.seat);
                    d.source.destroy();
                }
            }
            wl_data_source::Event::DndFinished => {
                s.end_drag(false);
                if let Some(d) = s.drag.take() {
                    s.cleanup_seat_offer(d.seat);
                    d.source.destroy();
                }
            }
            // The private MIME carries no document contents. The receiver uses local transaction state.
            wl_data_source::Event::Send { fd, .. } => drop(fd),
            _ => {}
        }
    }
}
delegate_noop!(State: ignore WlDataDeviceManager);
delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore XdgToplevelDragManagerV1);
delegate_noop!(State: ignore XdgToplevelDragV1);
