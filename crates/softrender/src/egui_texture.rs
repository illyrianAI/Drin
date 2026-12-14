use alloc::vec::Vec;
use egui::{vec2, Color32, TextureFilter, TextureOptions, Vec2};

use crate::{color::swizzle_rgba_bgra, ColorFieldOrder};

#[derive(Debug, PartialEq, Eq)]
pub enum TexturePixels {
    /// Monochrome premultiplied `[a, a, a, a]` texels (1 byte/texel).
    /// Byte order (RGBA vs BGRA) is identical because all four channels equal `a`.
    Alpha(Vec<u8>),
    /// Full 4-channel premultiplied texels pre-swizzled into the renderer's `ColorFieldOrder`.
    Rgba(Vec<[u8; 4]>),
}

impl TexturePixels {
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Alpha(a) => a.is_empty(),
            Self::Rgba(r) => r.is_empty(),
        }
    }

    #[inline(always)]
    pub fn first_pixel(&self) -> [u8; 4] {
        match self {
            Self::Alpha(a) => a.first().copied().map_or([0; 4], |v| [v; 4]),
            Self::Rgba(r) => r.first().copied().unwrap_or([0; 4]),
        }
    }

    pub fn promote_to_rgba(&mut self) {
        if let Self::Alpha(alpha) = self {
            let rgba: Vec<[u8; 4]> = alpha.iter().map(|&a| [a; 4]).collect();
            *self = Self::Rgba(rgba);
        }
    }
}

#[inline(always)]
pub(crate) fn is_monochrome(p: Color32) -> bool {
    let [r, g, b, a] = p.to_array();
    r == g && g == b && b == a
}

pub struct EguiTexture {
    pub data: TexturePixels,
    // Common case: The default egui texture has the top-left corner pixel fully white.
    // https://github.com/emilk/egui/blob/c97c065a575ec6e657bb42872890a00d0fb391c1/crates/epaint/src/lib.rs#L92
    pub uv_zero_val: [u8; 4],
    /// width - 1
    pub width_extent: i32,
    /// height - 1
    pub height_extent: i32,
    pub width: usize,
    pub height: usize,
    pub fsize: Vec2,
    pub options: TextureOptions,
}

impl EguiTexture {
    pub fn new(
        field_order: ColorFieldOrder,
        options: TextureOptions,
        size: [usize; 2],
        pixels: &[Color32],
    ) -> EguiTexture {
        if size[0].checked_mul(size[1]) != Some(pixels.len()) {
            return EguiTexture {
                data: TexturePixels::Alpha(Vec::new()),
                width_extent: 0,
                height_extent: 0,
                width: 0,
                height: 0,
                fsize: Vec2::ZERO,
                options,
                uv_zero_val: [0; 4],
            };
        }
        let data = if pixels.iter().all(|&p| is_monochrome(p)) {
            TexturePixels::Alpha(pixels.iter().map(|p| p.a()).collect())
        } else {
            TexturePixels::Rgba(
                pixels
                    .iter()
                    .map(|p| match field_order {
                        ColorFieldOrder::Rgba => p.to_array(),
                        ColorFieldOrder::Bgra => swizzle_rgba_bgra(p.to_array()),
                    })
                    .collect(),
            )
        };
        let uv_zero_val = data.first_pixel();
        EguiTexture {
            data,
            width_extent: size[0].saturating_sub(1) as i32,
            height_extent: size[1].saturating_sub(1) as i32,
            width: size[0],
            height: size[1],
            fsize: vec2(size[0] as f32, size[1] as f32),
            options,
            uv_zero_val,
        }
    }

    /// Applies a partial sub-rectangle update, seamlessly promoting `Alpha` storage to `Rgba` if
    /// any incoming pixel is not monochrome `[a, a, a, a]`.
    pub fn update_partial(
        &mut self,
        field_order: ColorFieldOrder,
        pos: [usize; 2],
        size: [usize; 2],
        pixels: &[Color32],
    ) {
        if pos[0].checked_add(size[0]).is_none_or(|end| end > self.width)
            || pos[1].checked_add(size[1]).is_none_or(|end| end > self.height)
            || size[0].checked_mul(size[1]) != Some(pixels.len())
        {
            return;
        }
        if matches!(self.data, TexturePixels::Alpha(_)) && !pixels.iter().all(|&p| is_monochrome(p)) {
            self.data.promote_to_rgba();
        }
        match &mut self.data {
            TexturePixels::Alpha(dst) => {
                for y in 0..size[1] {
                    let src_row = &pixels[y * size[0]..(y + 1) * size[0]];
                    let dst_start = pos[0] + (y + pos[1]) * self.width;
                    let dst_row = &mut dst[dst_start..dst_start + size[0]];
                    for (d, s) in dst_row.iter_mut().zip(src_row) {
                        *d = s.a();
                    }
                }
            }
            TexturePixels::Rgba(dst) => {
                for y in 0..size[1] {
                    let src_row = &pixels[y * size[0]..(y + 1) * size[0]];
                    let dst_start = pos[0] + (y + pos[1]) * self.width;
                    let dst_row = &mut dst[dst_start..dst_start + size[0]];
                    match field_order {
                        ColorFieldOrder::Rgba => {
                            for (d, s) in dst_row.iter_mut().zip(src_row) {
                                *d = s.to_array();
                            }
                        }
                        ColorFieldOrder::Bgra => {
                            for (d, s) in dst_row.iter_mut().zip(src_row) {
                                *d = swizzle_rgba_bgra(s.to_array());
                            }
                        }
                    }
                }
            }
        }
        self.uv_zero_val = self.data.first_pixel();
    }

    pub fn sample_bilinear(&self, uv: Vec2) -> [u8; 4] {
        if self.data.is_empty() || !uv.x.is_finite() || !uv.y.is_finite() || (uv.x == 0.0 && uv.y == 0.0) {
            return self.uv_zero_val;
        }

        let w = self.fsize.x;
        let h = self.fsize.y;

        #[inline(always)]
        fn mirror(v: f32) -> f32 {
            ((v * 0.5 + 0.5).fract() - 0.5) * 2.0
        }

        let uv = match self.options.wrap_mode {
            egui::TextureWrapMode::ClampToEdge => vec2(uv.x.clamp(0.0, 1.0), uv.y.clamp(0.0, 1.0)),
            egui::TextureWrapMode::Repeat => vec2(uv.x.fract(), uv.y.fract()),
            egui::TextureWrapMode::MirroredRepeat => vec2(mirror(uv.x), mirror(uv.y)),
        };

        let sx = uv.x * w - 0.5;
        let sy = uv.y * h - 0.5;

        let x0 = sx.floor() as i32;
        let y0 = sy.floor() as i32;
        let x1 = x0.saturating_add(1);
        let y1 = y0.saturating_add(1);

        let fx = sx - x0 as f32;
        let fy = sy - y0 as f32;

        let x0c = x0.max(0).min(self.width_extent) as usize;
        let y0c = y0.max(0).min(self.height_extent) as usize;
        let x1c = x1.max(0).min(self.width_extent) as usize;
        let y1c = y1.max(0).min(self.height_extent) as usize;

        let row0 = y0c * self.width;
        let idx00 = x0c + row0;

        match &self.data {
            TexturePixels::Alpha(alpha) => {
                let a00 = alpha[idx00];
                if self.options.magnification == TextureFilter::Nearest || (fx == 0.0 && fy == 0.0) {
                    return [a00; 4];
                }
                let row1 = y1c * self.width;
                let a10 = alpha[x1c + row0];
                let a01 = alpha[x0c + row1];
                let a11 = alpha[x1c + row1];
                if (a00 | a10 | a01 | a11) == 0 {
                    return [0; 4];
                }
                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;
                let a = (a00 as f32 * w00 + a10 as f32 * w10 + a01 as f32 * w01 + a11 as f32 * w11 + 0.5) as u8;
                [a; 4]
            }
            TexturePixels::Rgba(rgba) => {
                let c00 = rgba[idx00];
                if self.options.magnification == TextureFilter::Nearest || (fx == 0.0 && fy == 0.0) {
                    // if these are 0 the px at 0,0 will have full influence. Equivalent to nearest sampling.
                    return c00;
                }
                let row1 = y1c * self.width;
                let c10 = rgba[x1c + row0];
                let c01 = rgba[x0c + row1];
                let c11 = rgba[x1c + row1];
                if (u32::from_ne_bytes(c00)
                    | u32::from_ne_bytes(c10)
                    | u32::from_ne_bytes(c01)
                    | u32::from_ne_bytes(c11))
                    == 0
                {
                    return [0; 4];
                }
                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;
                [
                    (c00[0] as f32 * w00 + c10[0] as f32 * w10 + c01[0] as f32 * w01 + c11[0] as f32 * w11 + 0.5) as u8,
                    (c00[1] as f32 * w00 + c10[1] as f32 * w10 + c01[1] as f32 * w01 + c11[1] as f32 * w11 + 0.5) as u8,
                    (c00[2] as f32 * w00 + c10[2] as f32 * w10 + c01[2] as f32 * w01 + c11[2] as f32 * w11 + 0.5) as u8,
                    (c00[3] as f32 * w00 + c10[3] as f32 * w10 + c01[3] as f32 * w01 + c11[3] as f32 * w11 + 0.5) as u8,
                ]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_texture_does_not_panic_on_creation_or_sampling() {
        let tex = EguiTexture::new(ColorFieldOrder::Rgba, TextureOptions::default(), [0, 0], &[]);
        assert_eq!(tex.uv_zero_val, [0; 4]);
        assert_eq!(tex.width_extent, 0);
        assert_eq!(tex.height_extent, 0);
        assert_eq!(tex.sample_bilinear(Vec2::ZERO), [0; 4]);
        assert_eq!(tex.sample_bilinear(vec2(0.5, 0.5)), [0; 4]);
    }

    #[test]
    fn extreme_uv_does_not_overflow_bilinear_sampling() {
        let tex = EguiTexture::new(ColorFieldOrder::Rgba, TextureOptions::default(), [2, 2], &[Color32::WHITE; 4]);
        assert_eq!(tex.sample_bilinear(vec2(1e20, 1e20)), [255, 255, 255, 255]);
        let _ = tex.sample_bilinear(vec2(f32::INFINITY, f32::NEG_INFINITY));
    }

    #[test]
    fn monochrome_texture_uses_alpha_storage_and_promotes_to_rgba_on_color_delta() {
        let mono = [
            Color32::from_rgba_premultiplied(255, 255, 255, 255),
            Color32::from_rgba_premultiplied(0, 0, 0, 0),
            Color32::from_rgba_premultiplied(64, 64, 64, 64),
            Color32::from_rgba_premultiplied(180, 180, 180, 180),
        ];
        let mut tex = EguiTexture::new(ColorFieldOrder::Bgra, TextureOptions::NEAREST, [2, 2], &mono);
        assert_eq!(tex.data, TexturePixels::Alpha(vec![255, 0, 64, 180]));
        assert_eq!(tex.uv_zero_val, [255; 4]);

        // Monochrome partial delta stays in Alpha storage.
        tex.update_partial(ColorFieldOrder::Bgra, [1, 0], [1, 1], &[Color32::from_rgba_premultiplied(99, 99, 99, 99)]);
        assert_eq!(tex.data, TexturePixels::Alpha(vec![255, 99, 64, 180]));

        // Out-of-bounds color delta is ignored without promoting or panicking.
        tex.update_partial(ColorFieldOrder::Bgra, [2, 0], [1, 1], &[Color32::from_rgb(10, 20, 30)]);
        assert!(matches!(tex.data, TexturePixels::Alpha(_)));

        // In-bounds color delta seamlessly promotes Alpha -> Rgba with BGRA swizzle.
        tex.update_partial(ColorFieldOrder::Bgra, [0, 1], [1, 1], &[Color32::from_rgba_premultiplied(10, 20, 30, 255)]);
        assert_eq!(
            tex.data,
            TexturePixels::Rgba(vec![[255, 255, 255, 255], [99, 99, 99, 99], [30, 20, 10, 255], [180, 180, 180, 180]])
        );
    }

    #[test]
    fn sample_bilinear_zero_early_out_and_alpha_rgba_parity() {
        let pixels = [
            Color32::from_rgba_premultiplied(0, 0, 0, 0),
            Color32::from_rgba_premultiplied(0, 0, 0, 0),
            Color32::from_rgba_premultiplied(40, 40, 40, 40),
            Color32::from_rgba_premultiplied(200, 200, 200, 200),
            Color32::from_rgba_premultiplied(0, 0, 0, 0),
            Color32::from_rgba_premultiplied(0, 0, 0, 0),
            Color32::from_rgba_premultiplied(120, 120, 120, 120),
            Color32::from_rgba_premultiplied(255, 255, 255, 255),
        ];
        let alpha_tex = EguiTexture::new(ColorFieldOrder::Rgba, TextureOptions::LINEAR, [4, 2], &pixels);
        assert!(matches!(alpha_tex.data, TexturePixels::Alpha(_)));

        let mut rgba_tex = EguiTexture::new(ColorFieldOrder::Rgba, TextureOptions::LINEAR, [4, 2], &pixels);
        rgba_tex.data.promote_to_rgba();
        assert!(matches!(rgba_tex.data, TexturePixels::Rgba(_)));

        // Top-left 2x2 neighborhood is all zero -> fast zero early-out in both Alpha and Rgba.
        assert_eq!(alpha_tex.sample_bilinear(vec2(0.25, 0.5)), [0, 0, 0, 0]);
        assert_eq!(rgba_tex.sample_bilinear(vec2(0.25, 0.5)), [0, 0, 0, 0]);

        // Sweep fractional UVs across the whole texture and verify exact Alpha/Rgba parity.
        for iy in 0..=16 {
            for ix in 0..=32 {
                let uv = vec2(ix as f32 / 32.0, iy as f32 / 16.0);
                assert_eq!(alpha_tex.sample_bilinear(uv), rgba_tex.sample_bilinear(uv), "mismatch at uv={uv:?}");
            }
        }
    }
}
