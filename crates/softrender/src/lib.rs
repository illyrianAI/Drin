//! CPU rasteriser for egui meshes. Vendored from `egui_software_backend` 0.0.3 (MIT OR Apache-2.0) and ported to
//! egui 0.37; the winit glue was dropped (the window shell lives in the `app-shell` crate).
//!
//! `EguiSoftwareRender::render` draws egui's tessellated primitives into a pixel buffer; it never touches the GPU.
#![allow(clippy::needless_doctest_main)]
#![allow(unexpected_cfgs)]
extern crate alloc;
extern crate std;

use alloc::{borrow::Cow, vec::Vec};
use egui::Mesh;
use std::collections::HashMap;

#[cfg(feature = "raster_stats")]
use crate::stats::RasterStats;
use crate::{color::AvailableImpl, direct::PreparedJob, egui_texture::EguiTexture};
pub use buffer::{BufferMutRef, BufferRef};

pub(crate) mod buffer;
pub(crate) mod color;
pub(crate) mod direct;
pub(crate) mod egui_texture;
pub(crate) mod math;
pub(crate) mod raster;
pub(crate) mod render;
#[cfg(feature = "raster_stats")]
pub mod stats;
#[cfg(feature = "test_render")]
pub mod test_render;

/// Used to define the color swizzle order. Some backends require Rgba and others require Bgra. The renderer swizzles
/// textures as they are loaded so they can later be rasterized directly onto the frame buffer.
#[derive(Copy, Clone, Default)]
pub enum ColorFieldOrder {
    #[default]
    Rgba,
    Bgra,
}

/// Software render backend for egui.
pub struct EguiSoftwareRender {
    pub(crate) textures: HashMap<egui::TextureId, EguiTexture>,
    pub(crate) output_field_order: ColorFieldOrder,
    pub(crate) convert_tris_to_rects: bool,
    pub(crate) allow_raster_opt: bool,
    pub(crate) simd_impl: AvailableImpl,
    /// Reused across primitives/frames in `render_direct` to avoid per-primitive `Mesh::clone()` heap churn
    /// and enable zero-copy multi-CPU horizontal band rendering.
    pub(crate) prepared_meshes: Vec<Mesh>,
    pub(crate) prepared_jobs: Vec<PreparedJob>,
    #[cfg(feature = "raster_stats")]
    pub stats: RasterStats,
}

impl EguiSoftwareRender {
    /// Keep renderer texture state synchronized when the OS surface is temporarily unavailable.
    pub fn sync_texture_deltas(&mut self, textures_delta: &egui::TexturesDelta) {
        self.set_textures(textures_delta);
        self.free_textures(textures_delta);
    }

    /// Releases reusable scratch buffers (e.g. when a window is minimized) without dropping loaded textures.
    pub fn trim_scratch(&mut self) {
        self.prepared_meshes.clear();
        self.prepared_meshes.shrink_to_fit();
        self.prepared_jobs.clear();
        self.prepared_jobs.shrink_to_fit();
    }

    /// # Arguments
    /// * `output_field_order` - egui textures and vertex colors will be swizzled before rendering to match the desired
    ///   output buffer order.
    pub fn new(output_field_order: ColorFieldOrder) -> Self {
        EguiSoftwareRender {
            textures: Default::default(),
            output_field_order,
            convert_tris_to_rects: true,
            allow_raster_opt: true,
            simd_impl: Default::default(),
            prepared_meshes: Vec::new(),
            prepared_jobs: Vec::new(),
            #[cfg(feature = "raster_stats")]
            stats: Default::default(),
        }
    }

    /// If true: attempts to optimize by converting suitable triangle pairs into rectangles for faster rendering.
    /// Things *should* look the same with this set to `true` while rendering faster.
    pub fn with_convert_tris_to_rects(mut self, set: bool) -> Self {
        self.convert_tris_to_rects = set;
        self
    }

    /// If false: Rasterize everything with triangles, always calculate vertex colors, uvs, use bilinear
    /// everywhere, etc... Things *should* look the same with this set to `true` while rendering faster.
    pub fn with_allow_raster_opt(mut self, set: bool) -> Self {
        self.allow_raster_opt = set;
        self
    }

    /// Retained as a no-op for caller compatibility; rendering always draws directly to the target buffer.
    pub fn with_caching(self, _set: bool) -> Self {
        self
    }

    /// Renders the given paint jobs directly to `buffer_ref` without clearing the target first.
    pub fn render(
        &mut self,
        buffer_ref: &mut BufferMutRef,
        paint_jobs: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
        pixels_per_point: f32,
    ) {
        self.render_direct(buffer_ref, paint_jobs, textures_delta, pixels_per_point, false);
    }

    /// Clears `buffer_ref` to transparent black and renders the given paint jobs directly into it.
    /// Multi-band frames clear each band in parallel and elide clearing bands whose first primitive
    /// is an opaque rectangle covering the full band.
    pub fn render_cleared(
        &mut self,
        buffer_ref: &mut BufferMutRef,
        paint_jobs: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
        pixels_per_point: f32,
    ) {
        self.render_direct(buffer_ref, paint_jobs, textures_delta, pixels_per_point, true);
    }

    pub(crate) fn set_textures(&mut self, textures_delta: &egui::TexturesDelta) {
        #[cfg(feature = "raster_stats")]
        let start = std::time::Instant::now();
        for (id, deltas) in &textures_delta.set {
            for delta in deltas {
                let pixels = match &delta.image {
                    egui::ImageData::Color(image) => {
                        if image.width().checked_mul(image.height()) != Some(image.pixels.len()) {
                            continue;
                        }
                        Cow::Borrowed(&image.pixels)
                    }
                };
                let size = delta.image.size();
                if let Some(pos) = delta.pos {
                    if let Some(texture) = self.textures.get_mut(id) {
                        texture.update_partial(self.output_field_order, pos, size, &pixels);
                    }
                } else {
                    let new_texture = EguiTexture::new(self.output_field_order, delta.options, size, &pixels);
                    self.textures.insert(*id, new_texture);
                }
            }
        }
        #[cfg(feature = "raster_stats")]
        {
            self.stats.set_textures = start.elapsed().as_secs_f32();
        }
    }

    pub(crate) fn free_textures(&mut self, textures_delta: &egui::TexturesDelta) {
        for free in &textures_delta.free {
            self.textures.remove(free);
        }
    }
}
