//! The winit event loop that owns every window.

use crate::{frame, schedule, window::OsWindow, Host, Request, ShellError, WindowKey, WindowSpec};
use egui::ViewportEvent;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::WindowId,
};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::run_android;

/// A repaint requested from another thread (e.g. a finished search).
#[derive(Debug, Clone, Copy)]
enum UserEvent {
    Repaint(WindowKey, Duration),
}

#[path = "native_drag.rs"]
mod native_drag;

struct Shell<H: Host> {
    native: Option<native_dnd::Adapter>,
    file_drops: HashMap<WindowKey, crate::file_drop::Batch>,
    drag_source: Option<(WindowKey, u64)>,
    /// Original native decorations of the one window attached to the held gesture.
    drag_decorations: Option<(WindowKey, bool, winit::dpi::LogicalSize<f64>)>,
    host: H,
    proxy: EventLoopProxy<UserEvent>,
    display: Option<softbuffer::Context<winit::event_loop::OwnedDisplayHandle>>,
    windows: HashMap<WindowId, OsWindow>,
    error: Option<ShellError>,
    exiting: bool,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    suspended: bool,
}

/// Runs the application until the host asks to exit or the last window closes.
#[cfg(not(target_os = "android"))]
pub fn run(host: impl Host) -> Result<(), ShellError> {
    run_loop(host, EventLoop::<UserEvent>::with_user_event().build())
}

fn run_loop(
    mut host: impl Host,
    event_loop: Result<EventLoop<UserEvent>, winit::error::EventLoopError>,
) -> Result<(), ShellError> {
    let event_loop = match event_loop {
        Ok(event_loop) => event_loop,
        Err(e) => {
            host.on_panic();
            return Err(ShellError::EventLoop(e.to_string()));
        }
    };
    let mut shell = Shell {
        native: None,
        file_drops: HashMap::new(),
        drag_source: None,
        drag_decorations: None,
        host,
        proxy: event_loop.create_proxy(),
        display: None,
        windows: HashMap::new(),
        error: None,
        exiting: false,
        #[cfg(any(target_os = "android", target_os = "ios"))]
        suspended: true,
    };
    if let Err(e) = event_loop.run_app(&mut shell) {
        shell.error.get_or_insert_with(|| ShellError::EventLoop(e.to_string()));
    }
    finish_host(&mut shell.host, shell.error.as_ref());
    shell.error.map_or(Ok(()), Err)
}

fn finish_host(host: &mut impl Host, error: Option<&ShellError>) {
    match error {
        None => host.on_exit(),
        // The frame guard already called on_panic.
        Some(ShellError::Panic(_)) => {}
        Some(_) => host.on_panic(),
    }
}

impl<H: Host> Shell<H> {
    fn open(&mut self, el: &ActiveEventLoop, key: WindowKey, spec: &WindowSpec) {
        let Some(display) = &self.display else { return };
        match OsWindow::create(el, display, key, spec) {
            Ok(win) => {
                let proxy = self.proxy.clone();
                win.ctx.set_request_repaint_callback(move |info| {
                    let _ = proxy.send_event(UserEvent::Repaint(key, info.delay));
                });
                win.window.request_redraw();
                let ctx = win.ctx.clone();
                if let Some(native) = &mut self.native {
                    native.register(key, win.window.clone());
                }
                self.windows.insert(win.window.id(), win);
                let requests = self.host.window_opened(key, &ctx);
                self.apply(el, requests);
            }
            Err(e) => {
                if !self.host.window_open_failed(key, &e.to_string()) {
                    self.fail(el, e);
                }
            }
        }
    }

    fn fail(&mut self, el: &ActiveEventLoop, error: ShellError) {
        self.error.get_or_insert(error);
        self.exiting = true;
        el.exit();
    }

    fn apply(&mut self, el: &ActiveEventLoop, requests: Vec<Request>) {
        for request in requests {
            match request {
                Request::Open(key, spec) => self.open(el, key, &spec),
                Request::Close(key) => {
                    if self.drag_source.is_some_and(|(source, _)| source == key)
                        || self.drag_decorations.is_some_and(|(deco, _, _)| deco == key)
                    {
                        self.native_event(el, native_dnd::Event::Cancelled);
                    }
                    if let Some(native) = &mut self.native {
                        native.unregister(key);
                    }
                    self.file_drops.remove(&key);
                    self.windows.retain(|_, w| w.key != key);
                }
                Request::BeginTabDrag(key, uid) => self.begin_native_drag(el, key, uid),
                Request::AttachDrag(key) => self.attach_native_drag(el, key),
                Request::Focus(key) => {
                    for win in self.windows.values().filter(|w| w.key == key) {
                        win.window.set_minimized(false);
                        win.window.focus_window();
                        if !win.window.has_focus() {
                            win.window.request_user_attention(Some(winit::window::UserAttentionType::Informational));
                        }
                        win.window.request_redraw();
                    }
                }
                Request::Repaint(key) => {
                    for win in self.windows.values().filter(|w| w.key == key) {
                        win.window.request_redraw();
                    }
                }
                Request::TrimMemory => {
                    for win in self.windows.values_mut() {
                        win.renderer.trim_scratch();
                        if win.surface_shrink.deadline().is_some() {
                            win.compact_surface = true;
                            win.surface_shrink.reset();
                            win.window.request_redraw();
                        }
                    }
                    self.host.on_trim_memory();
                }
                Request::Exit => {
                    self.exiting = true;
                    el.exit();
                }
            }
        }
        if self.windows.is_empty() && !self.exiting {
            self.exiting = true;
            el.exit();
        }
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn resume_surfaces(&mut self) -> Result<(), ShellError> {
        if let Some(display) = &self.display {
            for win in self.windows.values_mut() {
                win.resume_surface(display)?;
            }
        }
        self.suspended = false;
        Ok(())
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn suspend_surfaces(&mut self) {
        if !std::mem::replace(&mut self.suspended, true) {
            for win in self.windows.values_mut() {
                win.suspend_surface();
            }
            self.host.on_suspend();
        }
    }

    fn redraw(&mut self, el: &ActiveEventLoop, id: WindowId) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if self.suspended {
            return;
        }
        let Some(win) = self.windows.get_mut(&id) else { return };
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let compacted = {
            let compacted = win.compact_surface;
            let size = win.window.inner_size();
            let needs_surface = compacted || (win.surface.is_none() && size.width > 0 && size.height > 0);
            if needs_surface {
                if let Some(display) = &self.display {
                    win.surface = None;
                    win.surface_size = None;
                    win.last_frame_hash = None;
                    win.surface_shrink.reset();
                    win.compact_surface = false;
                    win.renderer.trim_scratch();
                    match softbuffer::Surface::new(display, win.window.clone()) {
                        Ok(surface) => win.surface = Some(surface),
                        Err(e) => return self.fail(el, ShellError::Surface(e.to_string())),
                    }
                }
            }
            compacted
        };
        match frame::run_frame(win, &mut self.host, Instant::now()) {
            Ok(requests) => {
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                if compacted {
                    self.host.on_trim_memory();
                }
                self.apply(el, requests);
            }
            Err(e) => self.fail(el, e),
        }
    }
}

impl<H: Host> ApplicationHandler<UserEvent> for Shell<H> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if let Err(error) = self.resume_surfaces() {
            return self.fail(el, error);
        }
        if self.display.is_some() {
            return;
        }
        self.native = Some(native_dnd::Adapter::new(el.owned_display_handle()));
        match softbuffer::Context::new(el.owned_display_handle()) {
            Ok(display) => self.display = Some(display),
            Err(e) => return self.fail(el, ShellError::Surface(e.to_string())),
        }
        for (key, spec) in self.host.initial_windows() {
            self.open(el, key, &spec);
        }
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn suspended(&mut self, _: &ActiveEventLoop) {
        self.suspend_surfaces();
    }

    fn memory_warning(&mut self, _: &ActiveEventLoop) {
        for win in self.windows.values_mut() {
            win.renderer.trim_scratch();
            win.last_frame_hash = None;
        }
        self.host.on_memory_warning();
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: UserEvent) {
        let UserEvent::Repaint(key, delay) = event;
        let now = Instant::now();
        for win in self.windows.values_mut().filter(|w| w.key == key) {
            win.wake.request(now, schedule::paced_delay(win.governor.adjust(delay), now, win.last_frame));
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::RedrawRequested) {
            self.redraw(el, id);
            return;
        }
        let Some(key) = self.windows.get(&id).map(|w| w.key) else { return };
        let native_event = match &event {
            WindowEvent::CursorMoved { position, .. } => {
                self.native.as_mut().and_then(|n| n.motion(key, [position.x, position.y]))
            }
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. } => {
                self.native.as_mut().and_then(|n| n.release())
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
                    && self.drag_source.is_some() =>
            {
                Some(native_dnd::Event::Cancelled)
            }
            WindowEvent::CloseRequested if self.drag_source.is_some() => Some(native_dnd::Event::Cancelled),
            WindowEvent::DroppedFile(path) => {
                self.file_drops.entry(key).or_default().push(path.clone());
                None
            }
            _ => None,
        };
        if let Some(event) = native_event {
            self.native_event(el, event);
        }
        if matches!(event, WindowEvent::DroppedFile(_)) {
            return;
        }
        let Some(win) = self.windows.get_mut(&id) else { return };
        if matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::Focused(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::Occluded(_)
                | WindowEvent::ThemeChanged(_)
        ) {
            win.viewport_dirty = true;
        }
        if matches!(event, WindowEvent::Focused(true)) {
            self.host.focused(win.key);
        }
        if matches!(
            event,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false)
        ) {
            win.last_frame_hash = None;
        }
        if matches!(event, WindowEvent::Occluded(true)) {
            win.renderer.trim_scratch();
            self.host.on_trim_memory();
            // Do not forward `Occluded(true)` to `egui_winit` — it triggers an immediate useless redraw.
            return;
        }
        if matches!(event, WindowEvent::CloseRequested) {
            win.info.events.push(ViewportEvent::Close);
            win.window.request_redraw();
        } else if win.state.on_window_event(&win.window, &event).repaint {
            win.governor.input();
            let now = Instant::now();
            let wait = schedule::pace(now, win.last_frame);
            if wait.is_zero() {
                win.window.request_redraw();
            } else {
                win.wake.request(now, wait); // painted by `about_to_wait` when the spacing has passed
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if self.suspended {
            el.set_control_flow(ControlFlow::Wait);
            return;
        }
        let now = Instant::now();
        for (key, batch) in std::mem::take(&mut self.file_drops) {
            let event = match batch.finish() {
                Ok(paths) => native_dnd::Event::Files(key, paths),
                Err(e) => native_dnd::Event::Error(key, e.into()),
            };
            self.native_event(el, event);
        }
        let events = self.native.as_mut().map(|n| n.pump()).unwrap_or_default();
        for event in events {
            self.native_event(el, event);
        }
        let drag_after = self.native.as_ref().is_some_and(|n| n.pending()).then_some(Duration::from_millis(16));
        let (requests, poll_after) = self.host.poll();
        self.apply(el, requests);
        for win in self.windows.values_mut() {
            if win.surface_shrink.take_due(now) {
                win.compact_surface = true;
                win.window.request_redraw();
            }
            if win.wake.take_due(now) {
                win.window.request_redraw();
            }
        }
        let scheduled = schedule::earliest(self.windows.values().map(|w| w.wake));
        let shrink_at = self.windows.values().filter_map(|w| w.surface_shrink.deadline()).min();
        let next = scheduled
            .into_iter()
            .chain(shrink_at)
            .chain(poll_after.and_then(|d| now.checked_add(d)))
            .chain(drag_after.and_then(|d| now.checked_add(d)))
            .min();
        el.set_control_flow(match next {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct RecordingHost {
        recovery: usize,
        clean_exit: usize,
    }

    impl Host for RecordingHost {
        fn initial_windows(&mut self) -> Vec<(WindowKey, WindowSpec)> {
            Vec::new()
        }
        fn ui(&mut self, _: WindowKey, _: &mut egui::Ui) {}
        fn after_frame(&mut self, _: WindowKey, _: &egui::Context) -> Vec<Request> {
            Vec::new()
        }
        fn on_panic(&mut self) {
            self.recovery += 1;
        }
        fn on_exit(&mut self) {
            self.clean_exit += 1;
        }
    }

    #[test]
    fn only_clean_exit_runs_normal_cleanup() {
        let mut host = RecordingHost::default();
        finish_host(&mut host, Some(&ShellError::Surface("error".into())));
        assert_eq!((host.recovery, host.clean_exit), (1, 0));
        finish_host(&mut host, Some(&ShellError::Panic("error".into())));
        assert_eq!((host.recovery, host.clean_exit), (1, 0));
        finish_host(&mut host, None);
        assert_eq!((host.recovery, host.clean_exit), (1, 1));
    }
}
