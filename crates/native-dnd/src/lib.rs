//! Native drag transport. Document state, file opening and UI policy belong to the host.
#[cfg(target_os = "macos")]
mod macos;
mod uri;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "windows")]
mod windows_ffi;
#[cfg(target_os = "linux")]
mod x11;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
pub use uri::{MAX_BYTES, MAX_FILES};
use winit::{event_loop::OwnedDisplayHandle, window::Window};

pub type Target = Option<(u64, [f64; 2])>;
#[derive(Debug)]
pub enum Event {
    Motion(Target),
    Released(Target),
    Cancelled,
    Files(u64, Vec<PathBuf>),
    Error(u64, String),
}
/// CPU pixels used only for a compositor drag icon. Bounded to 320 x 220 by the shell.
#[derive(Default)]
pub struct Preview {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Preview {
    /// Straight-alpha RGBA for native cursor APIs (Wayland shm uses premultiplied ARGB).
    pub fn rgba(&self) -> Vec<u8> {
        self.pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect()
    }
}

pub struct Adapter {
    #[cfg(target_os = "linux")]
    wayland: Option<wayland::Wayland>,
    windows: HashMap<u64, Arc<Window>>,
    #[cfg(target_os = "linux")]
    x11: Option<x11::Desktop>,
    source: Option<u64>,
    source_position: Option<winit::dpi::PhysicalPosition<i32>>,
    attached: Option<u64>,
    cursor: Option<[f64; 2]>,
    target: Target,
}
impl Adapter {
    pub fn new(display: OwnedDisplayHandle) -> Self {
        #[cfg(target_os = "linux")]
        let wayland = wayland::Wayland::new(display);
        #[cfg(target_os = "linux")]
        let x11 = if wayland.is_none() { x11::Desktop::new() } else { None };
        #[cfg(not(target_os = "linux"))]
        let _ = display;
        Self {
            #[cfg(target_os = "linux")]
            wayland,
            windows: HashMap::new(),
            #[cfg(target_os = "linux")]
            x11,
            source: None,
            source_position: None,
            attached: None,
            cursor: None,
            target: None,
        }
    }
    pub fn register(&mut self, key: u64, window: Arc<Window>) {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            w.register(key, window.clone());
        }
        self.windows.insert(key, window);
    }
    pub fn unregister(&mut self, key: u64) {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            w.unregister(key);
        }
        self.windows.remove(&key);
    }
    pub fn begin(&mut self, key: u64, preview: Preview) -> bool {
        self.source = Some(key);
        self.source_position = self.windows.get(&key).and_then(|w| w.outer_position().ok());
        self.attached = None;
        #[cfg(target_os = "linux")]
        if let Some(desktop) = &mut self.x11 {
            desktop.reset();
        }
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            return w.begin(key, preview);
        }
        let _ = preview;
        self.windows.contains_key(&key)
    }
    pub fn live_window(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(w) = &self.wayland {
            return w.live_window();
        }
        true
    }
    pub fn native_capture(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.wayland.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
    /// Attach before the first present on Wayland. Other backends use the source's pointer grab.
    pub fn attach(&mut self, key: u64) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            return w.attach(key);
        }
        let Some(window) = self.windows.get(&key) else { return false };
        if window.set_cursor_hittest(false).is_err() {
            return false;
        }
        self.attached = Some(key);
        self.move_attached();
        true
    }
    pub fn motion(&mut self, key: u64, local: [f64; 2]) -> Option<Event> {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            return w.motion(key, local);
        }
        if self.native_capture() || self.source.is_none() {
            return None;
        }
        let origin = self.windows.get(&key)?.inner_position().ok()?;
        self.cursor = Some([f64::from(origin.x) + local[0], f64::from(origin.y) + local[1]]);
        self.target = self.desktop_target();
        self.move_attached();
        Some(Event::Motion(self.target))
    }
    fn desktop_target(&mut self) -> Target {
        let p = self.cursor?;
        #[cfg(target_os = "linux")]
        let top = self.x11.as_mut().and_then(|d| d.top());
        // Prefer a receiving window over the source. Attached windows are excluded from targeting.
        #[cfg(target_os = "linux")]
        let x11 = &mut self.x11;
        let attached = self.attached;
        let source = self.source;
        self.windows
            .iter()
            .filter(|(key, _)| Some(**key) != attached)
            .filter_map(|(key, win)| {
                #[cfg(target_os = "linux")]
                if let Some(desktop) = x11.as_mut() {
                    if !top.is_some_and(|top| desktop.matches(win, top)) {
                        return None;
                    }
                }
                #[cfg(target_os = "windows")]
                if !windows_ffi::hit(win, p) {
                    return None;
                }
                #[cfg(target_os = "macos")]
                if !macos::hit(win) {
                    return None;
                }
                let o = win.inner_position().ok()?;
                let s = win.inner_size();
                let x = p[0] - f64::from(o.x);
                let y = p[1] - f64::from(o.y);
                (x >= 0.0 && y >= 0.0 && x < f64::from(s.width) && y < f64::from(s.height))
                    .then_some((*key, [x / win.scale_factor(), y / win.scale_factor()]))
            })
            .max_by_key(|(key, _)| Some(*key) != source)
    }
    fn move_attached(&self) {
        if let Some((win, p)) = self.attached.and_then(|key| self.windows.get(&key)).zip(self.cursor) {
            win.set_outer_position(winit::dpi::PhysicalPosition::new((p[0] - 80.0) as i32, (p[1] - 20.0) as i32));
        }
    }
    pub fn release(&mut self) -> Option<Event> {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            w.release();
            return None;
        }
        if self.native_capture() || self.source.is_none() {
            return None;
        }
        let target = self.target;
        self.end(false);
        Some(Event::Released(target))
    }
    pub fn end(&mut self, cancelled: bool) {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            w.end();
        }
        #[cfg(target_os = "linux")]
        if let Some(desktop) = &mut self.x11 {
            desktop.reset();
        }
        if cancelled && self.attached == self.source {
            if let Some((win, pos)) = self.source.and_then(|key| self.windows.get(&key)).zip(self.source_position) {
                win.set_outer_position(pos);
            }
        }
        if let Some(window) = self.attached.and_then(|key| self.windows.get(&key)) {
            let _ = window.set_cursor_hittest(true);
        }
        self.source = None;
        self.attached = None;
        self.target = None;
    }
    pub fn pump(&mut self) -> Vec<Event> {
        #[cfg(target_os = "linux")]
        if let Some(w) = &mut self.wayland {
            return w.pump();
        }
        #[cfg(target_os = "windows")]
        if self.source.and_then(|key| self.windows.get(&key)).is_some_and(|w| !windows_ffi::captured(w)) {
            return vec![Event::Cancelled];
        }
        #[cfg(target_os = "macos")]
        if self.source.is_some() && !macos::captured() {
            return vec![Event::Cancelled];
        }
        Vec::new()
    }
    pub fn pending(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(w) = &self.wayland {
            return w.pending();
        }
        self.source.is_some()
    }
}

#[cfg(test)]
mod tests {
    fn empty_adapter() -> super::Adapter {
        super::Adapter {
            #[cfg(target_os = "linux")]
            wayland: None,
            #[cfg(target_os = "linux")]
            x11: None,
            windows: Default::default(),
            source: None,
            source_position: None,
            attached: None,
            cursor: None,
            target: None,
        }
    }

    #[test]
    fn failed_native_window_creation_cannot_attach_a_missing_window() {
        let mut adapter = empty_adapter();
        adapter.source = Some(1);
        assert!(!adapter.attach(2));
        assert!(adapter.attached.is_none());
    }

    #[test]
    fn adapter_idle_and_end_state_transitions_without_windows() {
        let mut adapter = empty_adapter();
        assert!(!adapter.pending());
        assert!(!adapter.native_capture());
        assert!(adapter.live_window());
        assert!(adapter.motion(1, [10.0, 20.0]).is_none());
        assert!(adapter.release().is_none());
        assert!(adapter.pump().is_empty());

        // Starting a drag on an unregistered window returns false; end() resets all state.
        assert!(!adapter.begin(99, super::Preview::default()));
        assert!(adapter.pending());
        adapter.end(true);
        assert!(!adapter.pending());
        assert!(adapter.source.is_none());
        assert!(adapter.attached.is_none());
        assert!(adapter.target.is_none());

        // Release when source is set without windows returns Released(None) and clears pending state.
        adapter.source = Some(1);
        adapter.target = Some((2, [4.0, 5.0]));
        assert!(matches!(adapter.release(), Some(super::Event::Released(Some((2, [4.0, 5.0]))))));
        assert!(!adapter.pending());
    }

    #[test]
    fn public_limits_bound_native_offers() {
        assert_eq!(super::MAX_FILES, 128);
        assert_eq!(super::MAX_BYTES, 1024 * 1024);
    }
}

#[cfg(test)]
mod preview_tests {
    #[test]
    fn rgba_preserves_straight_channels_and_alpha() {
        let preview = super::Preview { width: 2, height: 1, pixels: vec![0x80102030, 0xffaabbcc] };
        assert_eq!(preview.rgba(), [16, 32, 48, 128, 170, 187, 204, 255]);
        assert!(super::Preview::default().rgba().is_empty());
    }

    #[test]
    fn rgba_handles_zero_mismatched_and_huge_dimensions_without_panicking() {
        // Zero dimensions with empty or stray pixels never panic.
        assert!(super::Preview { width: 0, height: 0, pixels: Vec::new() }.rgba().is_empty());
        assert_eq!(super::Preview { width: 0, height: 10, pixels: vec![0x01020304] }.rgba(), [2, 3, 4, 1]);

        // Mismatched pixel length and huge dimensions convert only the available pixels.
        let mismatched = super::Preview { width: 4, height: 4, pixels: vec![0x7f112233] };
        assert_eq!(mismatched.rgba(), [0x11, 0x22, 0x33, 0x7f]);

        let huge = super::Preview { width: u32::MAX, height: u32::MAX, pixels: Vec::new() };
        assert!(huge.rgba().is_empty());
    }
}
