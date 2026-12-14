use crate::math::vec4::{vec4, Vec4};

/// An available to run on this processor implementation
///
/// This enum doesn't implement `SelectedImpl` by choice, thus forcing compiler monomorphisation
/// a the call tree up to the closest [`dispatch_simd_impl!`]
///
/// This enum values can only be created from [`available_instrs()`], so there is no way to select
/// a non supported by the current processor implementation
#[derive(Clone, Copy)]
pub(crate) enum AvailableImpl {
    Generic(GenericImpl),
}

/// Non empty, order from most performant to least one list of supported by the current processor
/// implementations
pub(crate) fn available_instrs() -> &'static [AvailableImpl] {
    &[AvailableImpl::Generic(GenericImpl)]
}

impl Default for AvailableImpl {
    /// Returns the most performant available implementation
    fn default() -> Self {
        *available_instrs().first().expect("at least one impl")
    }
}

impl core::fmt::Display for AvailableImpl {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Generic(_) => f.write_str("Generic"),
        }
    }
}

impl core::fmt::Debug for AvailableImpl {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&self, f)
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! dispatch_simd_impl {
    (|$simd_impl:ident| $body:expr) => {
        $crate::dispatch_simd_impl!($crate::color::AvailableImpl::default(), |$simd_impl| $body)
    };
    ($available_impl:expr, |$simd_impl:ident| $body:expr) => {
        match $available_impl {
            $crate::color::AvailableImpl::Generic(i) => i.dispatch(|$simd_impl: $crate::color::GenericImpl| $body),
        }
    };
}

/// This trait holds performance sensitive methods that often can be writing in more architecture
/// dependent specialized versions
///
/// All methods of this trait contains a generic implementation
pub(crate) trait SelectedImpl: Copy + Sync + Send + 'static {
    /// Trick the compiler into compiling `f` with the same target_feature as this impl.
    #[inline]
    fn dispatch<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }

    /// dst[i] = blend(src * tint_fn(), dst[i]) // As unorm
    /// blend fn is (ONE, ONE_MINUS_SRC_ALPHA)
    fn egui_blend_u8_slice_one_src_tinted_fn(
        self,
        src: [u8; 4],
        mut tint_fn: impl FnMut() -> [u8; 4],
        dst: &mut [[u8; 4]],
    ) {
        for pixel in dst.iter_mut() {
            *pixel = self.egui_blend_u8(self.unorm_mult4x4(tint_fn(), src), *pixel);
        }
    }

    /// dst[i] = blend([src[i]; 4] * tint, dst[i]) // As unorm
    /// blend fn is (ONE, ONE_MINUS_SRC_ALPHA)
    fn egui_blend_u8_slice_alpha_tinted(self, src: &[u8], tint: [u8; 4], dst: &mut [[u8; 4]]) {
        if tint == [0, 0, 0, 0] {
            return;
        }
        if tint[3] == 255 {
            // Fused 64-bit SWAR lerp for opaque tint over monochrome alpha texels:
            // out = round((tint * a + dst * (255 - a)) / 255).
            // Max per-lane value: 255*255 + 128 + 254 = 65407 <= 65535 (overflow-free).
            let tint64 = as_color16(u32::from_le_bytes(tint));
            for (pixel, &a) in dst.iter_mut().zip(src) {
                if a == 0 {
                    continue;
                }
                if a == 255 {
                    *pixel = tint;
                    continue;
                }
                let a64 = a as u64;
                let inv_a64 = 0xFF ^ a64;
                let dst64 = as_color16(u32::from_le_bytes(*pixel));
                *pixel = div255_pack_color16(tint64 * a64 + dst64 * inv_a64);
            }
            return;
        }
        for (pixel, &a) in dst.iter_mut().zip(src) {
            if a == 0 {
                continue;
            }
            if a == 255 {
                *pixel = self.egui_blend_u8(tint, *pixel);
                continue;
            }
            *pixel = self.egui_blend_u8(self.unorm_mult4x4(tint, [a; 4]), *pixel);
        }
    }

    /// dst[i] = blend(src[i] * tint, dst[i]) // As unorm
    /// blend fn is (ONE, ONE_MINUS_SRC_ALPHA)
    fn egui_blend_u8_slice_tinted(self, src: &[[u8; 4]], tint: [u8; 4], dst: &mut [[u8; 4]]) {
        if tint == [0, 0, 0, 0] {
            return;
        }
        let opaque_tint = tint[3] == 255;
        for (pixel, tex_color) in dst.iter_mut().zip(src) {
            let tc = *tex_color;
            // ~65-75% of glyph atlas pixels are fully transparent; skip blending & dirtying cache lines.
            if tc == [0, 0, 0, 0] {
                continue;
            }
            if tc == [255, 255, 255, 255] {
                *pixel = if opaque_tint { tint } else { self.egui_blend_u8(tint, *pixel) };
                continue;
            }
            *pixel = self.egui_blend_u8(self.unorm_mult4x4(tint, tc), *pixel);
        }
    }

    /// dst[i] = blend(src, dst[i])
    /// blend fn is (ONE, ONE_MINUS_SRC_ALPHA)
    fn egui_blend_u8_slice_one_src(self, src: [u8; 4], dst: &mut [[u8; 4]]) {
        let a = src[3];
        if src == [0, 0, 0, 0] {
            return;
        }
        if a == 255 {
            dst.fill(src);
            return;
        }
        if a == 0 {
            for pixel in dst {
                *pixel = [
                    pixel[0].saturating_add(src[0]),
                    pixel[1].saturating_add(src[1]),
                    pixel[2].saturating_add(src[2]),
                    pixel[3].saturating_add(src[3]),
                ];
            }
            return;
        }
        let alpha_compl = 0xFF ^ (a as u64);
        for pixel in dst {
            let dst64 = as_color16(u32::from_le_bytes(*pixel));
            let d = div255_pack_color16(dst64 * alpha_compl);
            *pixel = [
                d[0].saturating_add(src[0]),
                d[1].saturating_add(src[1]),
                d[2].saturating_add(src[2]),
                d[3].saturating_add(src[3]),
            ];
        }
    }

    // https://www.lgfae.com/posts/2025-09-01-AlphaBlendWithSIMD.html
    /// blend fn is (ONE, ONE_MINUS_SRC_ALPHA)
    #[inline(always)]
    fn egui_blend_u8(self, src: [u8; 4], mut dst: [u8; 4]) -> [u8; 4] {
        let a = src[3];
        if a == 255 {
            return src;
        }
        if a != 0 {
            let alpha_compl = 0xFF ^ (a as u64);
            let dst64 = as_color16(u32::from_le_bytes(dst));
            dst = div255_pack_color16(dst64 * alpha_compl);
        }

        [
            dst[0].saturating_add(src[0]),
            dst[1].saturating_add(src[1]),
            dst[2].saturating_add(src[2]),
            dst[3].saturating_add(src[3]),
        ]
    }

    #[inline(always)]
    fn unorm_mult4x4(self, a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
        [
            unorm_mult(a[0] as u32, b[0] as u32) as u8,
            unorm_mult(a[1] as u32, b[1] as u32) as u8,
            unorm_mult(a[2] as u32, b[2] as u32) as u8,
            unorm_mult(a[3] as u32, b[3] as u32) as u8,
        ]
    }
}
#[derive(Clone, Copy)]
pub(crate) struct GenericImpl;

impl SelectedImpl for GenericImpl {}

#[inline(always)]
pub fn vec4_to_u8x4(v: &Vec4) -> [u8; 4] {
    let v = v.clamp(Vec4::ZERO, Vec4::ONE) * 255.0 + 0.5;
    [v.x as u8, v.y as u8, v.z as u8, v.w as u8]
}

#[inline(always)]
pub fn u8x4_to_vec4(v: &[u8; 4]) -> Vec4 {
    vec4(v[0] as f32 / 255.0, v[1] as f32 / 255.0, v[2] as f32 / 255.0, v[3] as f32 / 255.0)
}

/// transforms 4 bytes RGBA into 8 bytes 0R0G0B0A
#[inline(always)]
pub fn as_color16(color: u32) -> u64 {
    let x = color as u64;
    let x = ((x & 0xFFFF0000) << 16) | (x & 0xFFFF);
    ((x & 0x0000FF000000FF00) << 8) | (x & 0x000000FF000000FF)
}

/// Divides four 16-bit lanes (each in `0..=65025`) by 255 with round-to-nearest and repacks to `[u8; 4]`.
/// Max per-lane intermediate value: `65025 + 128 + 254 = 65407 <= 65535` (overflow-free).
#[inline(always)]
fn div255_pack_color16(sum16: u64) -> [u8; 4] {
    let rounded = sum16 + 0x0080_0080_0080_0080;
    let res8 = rounded + ((rounded >> 8) & 0x00FF_00FF_00FF_00FF);
    let res = (res8 >> 8) & 0x00FF_00FF_00FF_00FF;
    let res = (res | (res >> 8)) & 0x0000_FFFF_0000_FFFF;
    let res = res | (res >> 16);
    u32::to_le_bytes(res as u32)
}

#[inline(always)]
// Jerry R. Van Aken - Alpha Blending with No Division Operations https://arxiv.org/pdf/2202.02864
// Input should be 0..255, is multiplied as if it were 0..1f
pub fn unorm_mult(mut a: u32, b: u32) -> u32 {
    a *= b;
    a += 0x80;
    a += a >> 8;
    a >> 8
}

#[inline(always)]
pub fn swizzle_rgba_bgra(a: [u8; 4]) -> [u8; 4] {
    [a[2], a[1], a[0], a[3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_alpha_opaque_tint_blend_matches_rgba_reference_within_one_lsb() {
        let simd = GenericImpl;
        let alphas: Vec<u8> = (0..=255).collect();
        let rgba_src: Vec<[u8; 4]> = alphas.iter().map(|&a| [a; 4]).collect();

        let tints =
            [[0, 0, 0, 255], [255, 255, 255, 255], [230, 232, 235, 255], [17, 128, 254, 255], [1, 127, 255, 255]];
        let dsts = [
            [0, 0, 0, 0],
            [0, 0, 0, 255],
            [17, 19, 23, 255],
            [127, 128, 129, 255],
            [255, 255, 255, 255],
            [45, 212, 191, 180],
        ];

        for tint in tints {
            for init_dst in dsts {
                let mut alpha_dst = vec![init_dst; 256];
                let mut rgba_dst = vec![init_dst; 256];
                simd.egui_blend_u8_slice_alpha_tinted(&alphas, tint, &mut alpha_dst);
                simd.egui_blend_u8_slice_tinted(&rgba_src, tint, &mut rgba_dst);

                for a in 0..=255usize {
                    let got = alpha_dst[a];
                    let expected = rgba_dst[a];
                    // Alpha channel is exact; RGB channels are within ±1 LSB (single vs double rounding).
                    assert_eq!(got[3], expected[3], "alpha mismatch at a={a}, tint={tint:?}, dst={init_dst:?}");
                    for c in 0..3 {
                        let diff = got[c].abs_diff(expected[c]);
                        assert!(
                            diff <= 1,
                            "channel {c} diverged by {diff} at a={a}, tint={tint:?}, dst={init_dst:?}: got={got:?}, expected={expected:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn alpha_translucent_tint_blend_matches_rgba_reference_exactly() {
        let simd = GenericImpl;
        let alphas: Vec<u8> = (0..=255).collect();
        let rgba_src: Vec<[u8; 4]> = alphas.iter().map(|&a| [a; 4]).collect();

        for tint in [[0, 0, 0, 0], [30, 90, 120, 128], [10, 20, 30, 1], [200, 100, 50, 254]] {
            let init_dst = [17, 80, 210, 255];
            let mut alpha_dst = vec![init_dst; 256];
            let mut rgba_dst = vec![init_dst; 256];
            simd.egui_blend_u8_slice_alpha_tinted(&alphas, tint, &mut alpha_dst);
            simd.egui_blend_u8_slice_tinted(&rgba_src, tint, &mut rgba_dst);
            assert_eq!(alpha_dst, rgba_dst, "translucent tint {tint:?} must match RGBA reference exactly");
        }
    }
}
