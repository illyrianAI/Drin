//! One OS window with its own egui context, input state and CPU rendering surface.

use crate::{
    clipboard::TextClipboard,
    schedule::{Governor, Wake},
    spec::WindowSpec,
    stats::FrameStats,
    ShellError, WindowKey,
};
use egui::{Context, ViewportId, ViewportInfo};
use softrender::{ColorFieldOrder, EguiSoftwareRender};
use std::sync::Arc;
use winit::{event_loop::ActiveEventLoop, window::Window};

pub type Surface = softbuffer::Surface<winit::event_loop::OwnedDisplayHandle, Arc<Window>>;

pub struct OsWindow {
    pub drag_cursor: Option<winit::window::CustomCursor>,
    pub drag_preview: native_dnd::Preview,
    pub key: WindowKey,
    pub window: Arc<Window>,
    pub ctx: Context,
    pub state: egui_winit::State,
    pub surface: Option<Surface>,
    pub renderer: EguiSoftwareRender,
    pub info: ViewportInfo,
    pub wake: Wake,
    pub governor: Governor,
    pub first_frame: bool,
    pub viewport_dirty: bool,
    pub stats: FrameStats,
    /// When the last frame started (input-driven repaints are paced against it).
    pub last_frame: Option<std::time::Instant>,
    /// Whether an IME composition is in progress (see `ime::drop_idle_preedits`).
    pub composing: bool,
    /// Last physical surface size passed to `softbuffer::Surface::resize`.
    pub surface_size: Option<(std::num::NonZeroU32, std::num::NonZeroU32)>,
    pub surface_shrink: crate::schedule::SurfaceShrink,
    pub compact_surface: bool,
    /// Hash of the last presented frame's tessellated primitives (skips redundant CPU rasterization on mouse moves).
    pub last_frame_hash: Option<u64>,
    pub clipboard: TextClipboard,
    #[cfg(target_os = "android")]
    pub activity: crate::AndroidApp,
}

impl OsWindow {
    pub fn create(
        event_loop: &ActiveEventLoop,
        display: &softbuffer::Context<winit::event_loop::OwnedDisplayHandle>,
        key: WindowKey,
        spec: &WindowSpec,
    ) -> Result<Self, ShellError> {
        let ctx = Context::default();
        let builder = spec.builder();
        let attrs = egui_winit::create_winit_window_attributes(&ctx, builder.clone());
        // Supply the app ID directly, without enabling egui-winit's Wayland clipboard integration.
        #[cfg(target_os = "linux")]
        let attrs = winit::platform::wayland::WindowAttributesExtWayland::with_name(attrs, &spec.app_id, "");
        let attrs = egui_winit::apply_monitor_to_window_attributes(attrs, &builder, event_loop);
        let window = event_loop.create_window(attrs).map_err(|e| ShellError::Window(e.to_string()))?;
        egui_winit::apply_viewport_builder_to_window(&ctx, &window, &builder);
        let window = Arc::new(window);
        let surface =
            softbuffer::Surface::new(display, window.clone()).map_err(|e| ShellError::Surface(e.to_string()))?;
        let mut state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(crate::MAX_TEXTURE_SIDE),
        );
        // Clipboard shortcuts and OS reads/writes go through `crate::clipboard` so `image`/`png` stays out of Drin.
        state.set_clipboard_shortcuts(false);
        // The per-primitive pixel cache costs ~15 MB and made frames ~2.5x slower here (measured), so it stays off.
        let renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
        Ok(Self {
            drag_cursor: None,
            drag_preview: native_dnd::Preview::default(),
            key,
            window,
            ctx,
            state,
            surface: Some(surface),
            renderer,
            info: ViewportInfo::default(),
            wake: Wake::default(),
            governor: Governor::default(),
            first_frame: true,
            viewport_dirty: true,
            stats: FrameStats::from_env(std::time::Instant::now()),
            last_frame: None,
            composing: false,
            surface_size: None,
            surface_shrink: crate::schedule::SurfaceShrink::default(),
            compact_surface: false,
            last_frame_hash: None,
            clipboard: TextClipboard::new(),
            #[cfg(target_os = "android")]
            activity: winit::platform::android::ActiveEventLoopExtAndroid::android_app(event_loop).clone(),
        })
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub fn suspend_surface(&mut self) {
        self.surface = None;
        self.surface_size = None;
        self.surface_shrink.reset();
        self.compact_surface = false;
        self.last_frame_hash = None;
        self.composing = false;
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub fn resume_surface(
        &mut self,
        display: &softbuffer::Context<winit::event_loop::OwnedDisplayHandle>,
    ) -> Result<(), ShellError> {
        if self.surface.is_none() {
            self.surface = Some(
                softbuffer::Surface::new(display, self.window.clone())
                    .map_err(|e| ShellError::Surface(e.to_string()))?,
            );
            self.window.request_redraw();
        }
        Ok(())
    }
}
