use egui::{vec2, Vec2};

use crate::{
    color::SelectedImpl,
    egui_texture::{EguiTexture, TexturePixels},
    render::DrawInfo,
    BufferMutRef,
};

pub fn draw_rect(
    simd_impl: impl SelectedImpl,
    buffer: &mut BufferMutRef,
    texture: &EguiTexture,
    draw: &DrawInfo,
    vert_uvs_vary: bool,
    alpha_blend: bool,
) {
    simd_impl.dispatch(|simd_impl| match (vert_uvs_vary, alpha_blend) {
        (false, false) => draw_rect_solid::<false>(simd_impl, buffer, draw),
        (false, true) => draw_rect_solid::<true>(simd_impl, buffer, draw),
        (true, _) => draw_rect_textured(simd_impl, buffer, texture, draw),
    })
}

#[inline(always)]
fn rect_pixel_bounds(draw: &DrawInfo) -> Option<(usize, usize, usize, usize)> {
    let clip_bounds = &draw.clip_bounds;
    let min_x = ((draw.tri_min.x + 0.5) as i64).max(clip_bounds[0].x);
    let min_y = ((draw.tri_min.y + 0.5) as i64).max(clip_bounds[0].y);
    let max_x = ((draw.tri_max.x + 0.5) as i64).min(clip_bounds[1].x);
    let max_y = ((draw.tri_max.y + 0.5) as i64).min(clip_bounds[1].y);

    if max_x <= min_x || max_y <= min_y {
        return None;
    }
    Some((min_x as usize, min_y as usize, max_x as usize, max_y as usize))
}

#[inline]
fn draw_rect_solid<const ALPHA_BLEND: bool>(simd_impl: impl SelectedImpl, buffer: &mut BufferMutRef, draw: &DrawInfo) {
    let Some((min_x, min_y, max_x, max_y)) = rect_pixel_bounds(draw) else {
        return;
    };
    let const_tri_color_u8x4 = draw.const_tri_color_u8x4;
    for y in min_y..max_y {
        if ALPHA_BLEND {
            simd_impl.egui_blend_u8_slice_one_src(const_tri_color_u8x4, buffer.get_mut_span(min_x, max_x, y));
        } else {
            buffer.get_mut_span(min_x, max_x, y).fill(const_tri_color_u8x4);
        }
    }
}

#[inline]
fn draw_rect_textured(simd_impl: impl SelectedImpl, buffer: &mut BufferMutRef, texture: &EguiTexture, draw: &DrawInfo) {
    let Some((min_x, min_y, max_x, max_y)) = rect_pixel_bounds(draw) else {
        return;
    };

    let tri_min = draw.tri_min;
    let tri_max = draw.tri_max;

    let mut min_uv =
        vec2(draw.uv[0].x.min(draw.uv[1].x).min(draw.uv[2].x), draw.uv[0].y.min(draw.uv[1].y).min(draw.uv[2].y));
    let max_uv =
        vec2(draw.uv[0].x.max(draw.uv[1].x).max(draw.uv[2].x), draw.uv[0].y.max(draw.uv[1].y).max(draw.uv[2].y));

    let uv_step = (max_uv - min_uv) / (tri_max - tri_min);
    min_uv += uv_step * (vec2(min_x as f32, min_y as f32) - tri_min).max(Vec2::ZERO); // Offset to account for clip
    min_uv += uv_step * 0.5; // Raster at pixel centers

    let ts_min = min_uv * texture.fsize;
    let ts_max = max_uv * texture.fsize;

    let use_nearest_sampling = {
        let ss_step = uv_step * texture.fsize;
        let dist_from_px_center = (ts_min - ts_min.floor() - vec2(0.5, 0.5)).abs();
        let steps_off_from_1px = (ss_step - Vec2::ONE).abs();
        let eps = 0.01;
        let steps_are_1px = steps_off_from_1px.x < eps && steps_off_from_1px.y < eps;
        let start_on_texture_px_center = dist_from_px_center.x < eps && dist_from_px_center.y < eps;

        steps_are_1px && start_on_texture_px_center
    };

    let span_w = max_x - min_x;
    let span_h = max_y - min_y;
    let no_texture_wrap_or_overflow = ts_min.x.is_finite()
        && ts_min.y.is_finite()
        && ts_max.x.is_finite()
        && ts_max.y.is_finite()
        && ts_min.x >= 0.0
        && ts_min.y >= 0.0
        && (ts_max.x as usize) <= texture.width
        && (ts_max.y as usize) <= texture.height
        && (ts_min.x as usize).saturating_add(span_w) <= texture.width
        && (ts_min.y as usize).saturating_add(span_h) <= texture.height;

    if use_nearest_sampling && no_texture_wrap_or_overflow {
        // Can just directly blend the texture over the dst buffer, no need to sample with uv
        let min_uv = [ts_min.x as usize, ts_min.y as usize];
        let mut tex_row = min_uv[1];
        match &texture.data {
            TexturePixels::Alpha(alpha) => {
                for y in min_y..max_y {
                    let tex_row_start = tex_row * texture.width;
                    let tex_start = tex_row_start + min_uv[0];
                    let tex_end = tex_start + span_w;

                    let dst = buffer.get_mut_span(min_x, max_x, y);
                    let src = &alpha[tex_start..tex_end];

                    simd_impl.egui_blend_u8_slice_alpha_tinted(src, draw.const_vert_color_u8x4, dst);
                    tex_row += 1;
                }
            }
            TexturePixels::Rgba(rgba) => {
                for y in min_y..max_y {
                    let tex_row_start = tex_row * texture.width;
                    let tex_start = tex_row_start + min_uv[0];
                    let tex_end = tex_start + span_w;

                    let dst = buffer.get_mut_span(min_x, max_x, y);
                    let src = &rgba[tex_start..tex_end];

                    simd_impl.egui_blend_u8_slice_tinted(src, draw.const_vert_color_u8x4, dst);
                    tex_row += 1;
                }
            }
        }
    } else {
        // There's overflow or can't use nearest. So we need to do full sample.
        let mut uv = min_uv;
        for y in min_y..max_y {
            uv.x = min_uv.x;
            let buf_y = y * buffer.width;
            for x in min_x..max_x {
                let tex_color = texture.sample_bilinear(uv);
                if tex_color != [0, 0, 0, 0] {
                    let pixel = &mut buffer.data[x + buf_y];
                    let src = simd_impl.unorm_mult4x4(draw.const_vert_color_u8x4, tex_color);
                    *pixel = simd_impl.egui_blend_u8(src, *pixel);
                }
                uv.x += uv_step.x;
            }
            uv.y += uv_step.y;
        }
    }
}
