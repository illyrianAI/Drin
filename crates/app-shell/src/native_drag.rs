//! Translate native drag phases without exposing platform handles to the editor.
use super::*;
impl<H: Host> Shell<H> {
    pub(super) fn attach_native_drag(&mut self, el: &ActiveEventLoop, key: WindowKey) {
        if self.drag_decorations.is_none() {
            if let Some(win) = self.windows.values_mut().find(|w| w.key == key) {
                let inner_size = win.window.inner_size().to_logical(win.window.scale_factor());
                self.drag_decorations = Some((key, win.window.is_decorated(), inner_size));
                win.window.set_decorations(false);
                win.last_frame_hash = None;
                win.window.request_redraw();
            }
        }
        if !self.native.as_mut().is_some_and(|n| n.attach(key)) {
            self.native_event(el, native_dnd::Event::Cancelled);
        }
    }

    pub(super) fn begin_native_drag(&mut self, el: &ActiveEventLoop, key: WindowKey, uid: u64) {
        if self.drag_source.is_some() {
            return;
        }
        let preview = self
            .windows
            .values_mut()
            .find(|w| w.key == key)
            .map(|w| std::mem::take(&mut w.drag_preview))
            .unwrap_or_default();
        self.host.tab_drag_begin(key, uid);
        self.drag_source = Some((key, uid));
        if !self.native.as_ref().is_some_and(|n| n.native_capture() && n.live_window()) {
            let source = u16::try_from(preview.width)
                .ok()
                .zip(u16::try_from(preview.height).ok())
                .and_then(|(w, h)| winit::window::CustomCursor::from_rgba(preview.rgba(), w, h, 0, 0).ok());
            let Some(source) = source else {
                self.native_event(el, native_dnd::Event::Cancelled);
                return;
            };
            let cursor = el.create_custom_cursor(source);
            if let Some(win) = self.windows.values_mut().find(|w| w.key == key) {
                win.window.set_cursor(cursor.clone());
                win.drag_cursor = Some(cursor);
            }
        }
        if !self.native.as_mut().is_some_and(|n| n.begin(key, preview)) {
            self.native_event(el, native_dnd::Event::Cancelled);
        }
    }
    pub(super) fn native_event(&mut self, el: &ActiveEventLoop, event: native_dnd::Event) {
        let target = |t: native_dnd::Target| t.map(|(k, p)| (k, egui::pos2(p[0] as f32, p[1] as f32)));
        let requests = match event {
            native_dnd::Event::Files(key, paths) => self.host.files_dropped(key, paths),
            native_dnd::Event::Error(key, error) => {
                self.host.drop_error(key, &error);
                Vec::new()
            }
            native_dnd::Event::Motion(t) => {
                for win in self.windows.values_mut() {
                    if let Some((_, uid)) = self.drag_source {
                        egui::DragAndDrop::set_payload(&win.ctx, uid);
                    }
                    if let Some((key, p)) = target(t).filter(|(key, _)| *key == win.key) {
                        let _ = key;
                        win.state.egui_input_mut().events.push(egui::Event::PointerMoved(p));
                        win.window.request_redraw();
                    }
                }
                self.host.tab_drag_motion(target(t), false)
            }
            native_dnd::Event::Released(t) => self.finish_native_drag(false, target(t)),
            native_dnd::Event::Cancelled => self.finish_native_drag(true, None),
        };
        self.apply(el, requests);
    }
    fn finish_native_drag(&mut self, cancelled: bool, target: Option<(WindowKey, egui::Pos2)>) -> Vec<Request> {
        if self.drag_source.take().is_none() {
            return Vec::new();
        }
        if let Some(native) = &mut self.native {
            native.end(cancelled);
        }
        if let Some((key, decorated, inner_size)) = self.drag_decorations.take() {
            if let Some(win) = self.windows.values_mut().find(|w| w.key == key) {
                win.window.set_decorations(decorated);
                // Compositors can adjust the client size while changing the frame. Keep the
                // original logical editor area, including when crossing displays with different DPI.
                let _ = win.window.request_inner_size(inner_size);
                // Wayland decorations are synchronized subsurfaces: an unchanged editor still
                // needs one parent buffer commit to make the restored frame visible.
                win.last_frame_hash = None;
                win.window.request_redraw();
            }
        }
        for win in self.windows.values_mut() {
            egui::DragAndDrop::clear_payload(&win.ctx);
            let pos = win.ctx.pointer_latest_pos().unwrap_or_default();
            win.state.egui_input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            if win.drag_cursor.take().is_some() {
                win.window.set_cursor(winit::window::CursorIcon::Default);
            }
            win.drag_preview = native_dnd::Preview::default();
            win.window.request_redraw();
        }
        self.host.tab_drag_end(cancelled, target)
    }
}
