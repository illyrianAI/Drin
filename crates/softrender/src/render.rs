use crate::{
    color::{u8x4_to_vec4, AvailableImpl, SelectedImpl},
    math::{
        i64vec2::{i64vec2, I64Vec2},
        vec4::Vec4,
    },
    raster::{rect::draw_rect, tri::draw_tri},
    BufferMutRef, EguiTexture,
};
use egui::{epaint::Vertex, vec2, Pos2, Vec2};
use std::collections::HashMap;

#[allow(clippy::too_many_arguments)]
pub fn draw_egui_mesh<const SUBPIX_BITS: i32>(
    simd_impl: AvailableImpl,
    textures: &HashMap<egui::TextureId, EguiTexture>,
    buffer: &mut BufferMutRef,
    clip_rect: &egui::Rect,
    mesh: &egui::Mesh,
    vert_offset: Vec2,
    allow_raster_opt: bool,
    convert_tris_to_rects: bool,
    #[cfg(feature = "raster_stats")] stats: &mut crate::stats::RasterStats,
) {
    crate::dispatch_simd_impl!(simd_impl, |simd_impl| draw_egui_mesh_impl::<SUBPIX_BITS>(
        simd_impl,
        textures,
        buffer,
        clip_rect,
        mesh,
        vert_offset,
        allow_raster_opt,
        convert_tris_to_rects,
        #[cfg(feature = "raster_stats")]
        stats,
    ))
}

#[allow(clippy::too_many_arguments)]
fn draw_egui_mesh_impl<const SUBPIX_BITS: i32>(
    simd_impl: impl SelectedImpl,
    textures: &HashMap<egui::TextureId, EguiTexture>,
    buffer: &mut BufferMutRef,
    clip_rect: &egui::Rect,
    mesh: &egui::Mesh,
    vert_offset: Vec2,
    allow_raster_opt: bool,
    convert_tris_to_rects: bool,
    #[cfg(feature = "raster_stats")] stats: &mut crate::stats::RasterStats,
) {
    if mesh.vertices.is_empty() || mesh.indices.is_empty() {
        return;
    }

    let Some(texture) = textures.get(&mesh.texture_id) else {
        return;
    };

    let indices = &mesh.indices;
    let vertices = &mesh.vertices;

    let clip_bounds = [
        i64vec2(
            (clip_rect.min.x as i64).clamp(0, buffer.width as i64),
            (clip_rect.min.y as i64).clamp(0, buffer.height as i64),
        ),
        i64vec2(
            (clip_rect.max.x.ceil() as i64).clamp(0, buffer.width as i64),
            (clip_rect.max.y.ceil() as i64).clamp(0, buffer.height as i64),
        ),
    ];

    if clip_bounds[1].x - clip_bounds[0].x <= 0 || clip_bounds[1].y - clip_bounds[0].y <= 0 {
        return;
    }

    let mut i = 0;
    // Get texture
    while i + 3 <= indices.len() {
        let (Some(&v0), Some(&v1), Some(&v2)) = (
            vertices.get(indices[i] as usize),
            vertices.get(indices[i + 1] as usize),
            vertices.get(indices[i + 2] as usize),
        ) else {
            i += 3;
            continue;
        };
        let mut tri = [v0, v1, v2];
        tri[0].pos += vert_offset;
        tri[1].pos += vert_offset;
        tri[2].pos += vert_offset;

        if !tri.iter().all(|v| v.pos.x.is_finite() && v.pos.y.is_finite()) {
            i += 3;
            continue;
        }

        let tri_min =
            vec2(tri[0].pos.x.min(tri[1].pos.x).min(tri[2].pos.x), tri[0].pos.y.min(tri[1].pos.y).min(tri[2].pos.y));
        let tri_max =
            vec2(tri[0].pos.x.max(tri[1].pos.x).max(tri[2].pos.x), tri[0].pos.y.max(tri[1].pos.y).max(tri[2].pos.y));

        let fsize = tri_max - tri_min;
        if fsize.x <= 0.0
            || fsize.y <= 0.0
            || tri_max.x <= clip_bounds[0].x as f32
            || tri_min.x >= clip_bounds[1].x as f32
            || tri_max.y <= clip_bounds[0].y as f32
            || tri_min.y >= clip_bounds[1].y as f32
        {
            i += 3;
            continue;
        }

        let color0_u8x4 = tri[0].color.to_array();
        let color1_u8x4 = tri[1].color.to_array();
        let color2_u8x4 = tri[2].color.to_array();
        let vert_col_vary = !(color0_u8x4 == color1_u8x4 && color0_u8x4 == color2_u8x4);
        let colors = if vert_col_vary {
            [u8x4_to_vec4(&color0_u8x4), u8x4_to_vec4(&color1_u8x4), u8x4_to_vec4(&color2_u8x4)]
        } else {
            [Vec4::ONE; 3]
        };

        let mut draw = DrawInfo::new(
            clip_bounds,
            colors,
            [tri[0].pos.to_vec2(), tri[1].pos.to_vec2(), tri[2].pos.to_vec2()],
            [vec2(tri[0].uv.x, tri[0].uv.y), vec2(tri[1].uv.x, tri[1].uv.y), vec2(tri[2].uv.x, tri[2].uv.y)],
            tri_min,
            tri_max,
        );

        if !allow_raster_opt {
            draw_tri::<SUBPIX_BITS>(simd_impl, buffer, texture, &draw, true, true, true);
            i += 3;
            continue;
        }

        let uv_eq = |a: Vec2, b: Vec2| a.x == b.x && a.y == b.y;
        let vert_uvs_vary = !(uv_eq(draw.uv[0], draw.uv[1]) && uv_eq(draw.uv[0], draw.uv[2]));
        let mut alpha_blend = true;

        if !vert_uvs_vary {
            draw.const_tex_color_u8x4 = texture.sample_bilinear(draw.uv[0]);
        }

        if !vert_col_vary {
            draw.const_vert_color_u8x4 = color0_u8x4;
        }

        if !vert_uvs_vary && !vert_col_vary {
            draw.const_tri_color_u8x4 = simd_impl.unorm_mult4x4(color0_u8x4, draw.const_tex_color_u8x4);
            if draw.const_tri_color_u8x4[3] == 255 {
                alpha_blend = false;
            }
        }

        if !vert_uvs_vary
            && vert_col_vary
            && draw.const_tex_color_u8x4[3] == 255
            && color0_u8x4[3] == 255
            && color1_u8x4[3] == 255
            && color2_u8x4[3] == 255
        {
            alpha_blend = false;
        }

        let find_rects = convert_tris_to_rects && !vert_col_vary && i + 6 <= indices.len();
        let mut rect = false;

        if find_rects {
            if let (Some(&t0), Some(&t1), Some(&t2)) = (
                vertices.get(indices[i + 3] as usize),
                vertices.get(indices[i + 4] as usize),
                vertices.get(indices[i + 5] as usize),
            ) {
                let mut tri2 = [t0, t1, t2];
                tri2[0].pos += vert_offset;
                tri2[1].pos += vert_offset;
                tri2[2].pos += vert_offset;

                let found_rect = tri_verts_match_corners(tri_min, tri_max, tri, tri2);

                if found_rect {
                    let tri_area = egui_orient2df(&tri[0].pos, &tri[1].pos, &tri[2].pos).abs();
                    let rect_area = (tri_max.x - tri_min.x) * (tri_max.y - tri_min.y);
                    let areas_match = (tri_area - rect_area).abs() < 0.5;

                    if areas_match {
                        if rect_area.abs() < 0.25 {
                            i += 6; // Skip both tris
                            continue; // early out of rects smaller than quarter px
                        }

                        let tri2_colors_match = tri[0].color == tri2[0].color
                            && tri[0].color == tri2[1].color
                            && tri[0].color == tri2[2].color;
                        if tri2_colors_match {
                            let pos_uv_eq = |a: Pos2, b: Pos2| a.x == b.x && a.y == b.y;
                            rect = if !vert_uvs_vary {
                                pos_uv_eq(tri[0].uv, tri2[0].uv)
                                    && pos_uv_eq(tri[0].uv, tri2[1].uv)
                                    && pos_uv_eq(tri[0].uv, tri2[2].uv)
                            } else {
                                tri_uvs_match_rect(tri_min, tri, tri2)
                            };
                        }
                    }
                }
            }
        }

        #[cfg(feature = "raster_stats")]
        stats.start_raster();
        if rect {
            draw_rect(simd_impl, buffer, texture, &draw, vert_uvs_vary, alpha_blend);

            #[cfg(feature = "raster_stats")]
            stats.finish_rect(fsize, vert_uvs_vary, false, alpha_blend);
            i += 6;
        } else {
            draw_tri::<SUBPIX_BITS>(simd_impl, buffer, texture, &draw, vert_col_vary, vert_uvs_vary, alpha_blend);

            #[cfg(feature = "raster_stats")]
            stats.finish_tri(fsize, vert_uvs_vary, vert_col_vary, alpha_blend);
            i += 3;
        }
    }
}

pub struct DrawInfo {
    pub clip_bounds: [I64Vec2; 2],
    pub colors: [Vec4; 3],
    pub ss_tri: [Vec2; 3],
    pub uv: [Vec2; 3],
    pub tri_min: Vec2,
    pub tri_max: Vec2,
    pub const_tex_color_u8x4: [u8; 4],
    pub const_vert_color_u8x4: [u8; 4],
    pub const_tri_color_u8x4: [u8; 4],
}

impl DrawInfo {
    fn new(
        clip_bounds: [I64Vec2; 2],
        colors: [Vec4; 3],
        ss_tri: [Vec2; 3],
        uv: [Vec2; 3],
        tri_min: Vec2,
        tri_max: Vec2,
    ) -> Self {
        Self {
            clip_bounds,
            colors,
            ss_tri,
            uv,
            tri_min,
            tri_max,
            const_tex_color_u8x4: [255; 4],
            const_vert_color_u8x4: [255; 4],
            const_tri_color_u8x4: [255; 4],
        }
    }
}

#[inline(always)]
/// Returns twice the signed area of triangle abc
pub fn egui_orient2df(a: &Pos2, b: &Pos2, c: &Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

pub(crate) fn tri_verts_match_corners(tri_min: Vec2, tri_max: Vec2, tri: [Vertex; 3], tri2: [Vertex; 3]) -> bool {
    #[inline(always)]
    fn close(a: f32, b: f32) -> bool {
        //(a - b).abs() <= 0.1
        a == b
    }

    // https://github.com/emilk/imgui_software_renderer/blob/b5ae63a9e42eccf7db3bf64696761a53424c53dd/src/imgui_sw.cpp#L577
    (close(tri[0].pos.x, tri_min.x) || close(tri[0].pos.x, tri_max.x))
        && (close(tri[0].pos.y, tri_min.y) || close(tri[0].pos.y, tri_max.y))
        && (close(tri[1].pos.x, tri_min.x) || close(tri[1].pos.x, tri_max.x))
        && (close(tri[1].pos.y, tri_min.y) || close(tri[1].pos.y, tri_max.y))
        && (close(tri[2].pos.x, tri_min.x) || close(tri[2].pos.x, tri_max.x))
        && (close(tri[2].pos.y, tri_min.y) || close(tri[2].pos.y, tri_max.y))
        && (close(tri2[0].pos.x, tri_min.x) || close(tri2[0].pos.x, tri_max.x))
        && (close(tri2[0].pos.y, tri_min.y) || close(tri2[0].pos.y, tri_max.y))
        && (close(tri2[1].pos.x, tri_min.x) || close(tri2[1].pos.x, tri_max.x))
        && (close(tri2[1].pos.y, tri_min.y) || close(tri2[1].pos.y, tri_max.y))
        && (close(tri2[2].pos.x, tri_min.x) || close(tri2[2].pos.x, tri_max.x))
        && (close(tri2[2].pos.y, tri_min.y) || close(tri2[2].pos.y, tri_max.y))
}

fn tri_uvs_match_rect(tri_min: Vec2, tri: [Vertex; 3], tri2: [Vertex; 3]) -> bool {
    let min_uv = vec2(tri[0].uv.x.min(tri[1].uv.x).min(tri[2].uv.x), tri[0].uv.y.min(tri[1].uv.y).min(tri[2].uv.y));
    let max_uv = vec2(tri[0].uv.x.max(tri[1].uv.x).max(tri[2].uv.x), tri[0].uv.y.max(tri[1].uv.y).max(tri[2].uv.y));
    tri.iter().chain(tri2.iter()).all(|v| {
        let expected_u = if v.pos.x == tri_min.x { min_uv.x } else { max_uv.x };
        let expected_v = if v.pos.y == tri_min.y { min_uv.y } else { max_uv.y };
        v.uv.x == expected_u && v.uv.y == expected_v
    })
}
