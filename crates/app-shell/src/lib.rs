//! Native window shell: one OS window per egui context, drawn on the CPU (no GPU context, no VRAM).
//!
//! The application implements [`Host`]; the shell owns winit, softbuffer and the software rasteriser.

#[cfg(any(target_os = "android", test))]
mod android_insets;
mod clipboard;
mod error;
mod file_drop;
mod frame;
mod guard;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod icon;
mod ime;
mod pixels;
mod run;
mod schedule;
mod spec;
mod stats;
mod window;

pub use clipboard::is_clipboard_shortcut;
pub use error::ShellError;
#[cfg(not(target_os = "android"))]
pub use run::run;
#[cfg(target_os = "android")]
pub use run::run_android;
pub use spec::WindowSpec;
#[cfg(target_os = "android")]
pub use winit::platform::android::activity::AndroidApp;

/// Maximum side of a CPU texture. Document decoders also enforce a byte budget.
pub const MAX_TEXTURE_SIDE: usize = 4096;

/// Stable identifier of an application window (chosen by the host).
pub type WindowKey = u64;

/// Things the host asks the shell to do after a frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Open(WindowKey, WindowSpec),
    Close(WindowKey),
    /// Restore and activate a window after an external open or tab transfer.
    Focus(WindowKey),
    Repaint(WindowKey),
    /// Track a tab with the native pointer grab, across this process's windows.
    BeginTabDrag(WindowKey, u64),
    /// Attach a real document window to the ongoing native drag.
    AttachDrag(WindowKey),
    /// Release excess per-window renderer scratch buffers and ask the host to trim allocator pages.
    TrimMemory,
    /// Stop the event loop (after `Host::on_exit`).
    Exit,
}

/// The application side of the shell.
pub trait Host {
    /// Capture one bounded CPU thumbnail only when the UI starts a document drag.
    fn drag_preview_rect(&self, _key: WindowKey) -> Option<egui::Rect> {
        None
    }
    fn files_dropped(&mut self, _key: WindowKey, _paths: Vec<std::path::PathBuf>) -> Vec<Request> {
        Vec::new()
    }
    fn drop_error(&mut self, _key: WindowKey, _error: &str) {}
    fn tab_drag_begin(&mut self, _source: WindowKey, _uid: u64) {}
    fn tab_drag_motion(&mut self, _target: Option<(WindowKey, egui::Pos2)>, _live: bool) -> Vec<Request> {
        Vec::new()
    }
    fn tab_drag_end(&mut self, _cancelled: bool, _target: Option<(WindowKey, egui::Pos2)>) -> Vec<Request> {
        Vec::new()
    }
    fn focused(&mut self, _key: WindowKey) {}
    fn window_opened(&mut self, _key: WindowKey, _ctx: &egui::Context) -> Vec<Request> {
        Vec::new()
    }
    /// Return true if the host recovered without losing document state.
    fn window_open_failed(&mut self, _key: WindowKey, _error: &str) -> bool {
        false
    }
    /// Background application work, without drawing a frame. Return when to poll again.
    fn poll(&mut self) -> (Vec<Request>, Option<std::time::Duration>) {
        (Vec::new(), None)
    }
    /// Windows to open at startup.
    fn initial_windows(&mut self) -> Vec<(WindowKey, WindowSpec)>;
    /// Draw window `key`.
    fn ui(&mut self, key: WindowKey, ui: &mut egui::Ui);
    /// Called after each frame of window `key`; may open/close windows or exit.
    fn after_frame(&mut self, key: WindowKey, ctx: &egui::Context) -> Vec<Request>;
    /// Called before an abnormal exit: preserve recovery data and do not perform clean-exit cleanup.
    fn on_panic(&mut self) {}
    /// Called when the OS suspends the app (e.g. Android/iOS backgrounding). Flush session state and release caches.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn on_suspend(&mut self) {}
    /// Called when the OS reports low memory (Android/iOS/desktop). Evict rebuildable caches immediately.
    fn on_memory_warning(&mut self) {}
    /// Called when an OS clipboard write fails. The shell keeps the payload available for an
    /// internal paste, while the host can explain that external clipboard paste is unavailable.
    fn on_clipboard_error(&mut self, _key: WindowKey) {}
    /// Called after the shell trims window renderer scratch buffers in response to `Request::TrimMemory`.
    fn on_trim_memory(&mut self) {}
    /// Called once when the event loop ends.
    fn on_exit(&mut self) {}
}
