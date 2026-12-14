use alloc::vec::Vec;
use egui::{vec2, Color32, Mesh, Pos2, Vec2};
use std::collections::HashMap;

use crate::{
    color::{swizzle_rgba_bgra, AvailableImpl},
    egui_texture::EguiTexture,
    render::{draw_egui_mesh, egui_orient2df, tri_verts_match_corners},
    BufferMutRef, ColorFieldOrder, EguiSoftwareRender,
};

pub(crate) const RETAIN_MAX_VERTICES: usize = 32_768;
pub(crate) const RETAIN_MAX_INDICES: usize = 49_152;

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) const MAX_BANDS: usize = 4;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) const MAX_BANDS: usize = 6;

#[cfg(any(not(feature = "raster_stats"), test))]
pub(crate) fn select_band_count(
    buf_w: usize,
    buf_h: usize,
    job_count: usize,
    clear: bool,
    available_cpus: usize,
) -> usize {
    let pixels = buf_w.saturating_mul(buf_h);
    let mut desired = (pixels / 250_000).min(buf_h / 64);
    if !clear {
        desired = desired.min(job_count);
    }
    let max_cpus = available_cpus.clamp(1, MAX_BANDS);
    desired.clamp(1, max_cpus)
}

pub(crate) struct PreparedJob {
    pub clip_rect: egui::Rect,
    pub y_min: f32,
    pub y_max: f32,
    pub low_precision: bool,
    pub mesh_idx: usize,
    /// Screen-space `[min, max]` of the first primitive in this mesh if it is guaranteed to
    /// rasterize as an opaque solid axis-aligned rectangle (allowing band clear elision).
    pub opaque_cover: Option<[Vec2; 2]>,
}

impl EguiSoftwareRender {
    pub(crate) fn render_direct(
        &mut self,
        direct_draw_buffer: &mut BufferMutRef,
        paint_jobs: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
        pixels_per_point: f32,
        clear: bool,
    ) {
        #[cfg(feature = "raster_stats")]
        self.stats.clear();

        self.set_textures(textures_delta);

        #[cfg(feature = "raster_stats")]
        let start = std::time::Instant::now();

        let buf_w = direct_draw_buffer.width;
        let buf_h = direct_draw_buffer.height;
        let buf_wf = buf_w as f32;
        let buf_hf = buf_h as f32;
        let active_len = buf_w.saturating_mul(buf_h).min(direct_draw_buffer.data.len());

        if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
            if clear {
                direct_draw_buffer.data[..active_len].fill([0, 0, 0, 0]);
            }
            self.free_textures(textures_delta);
            return;
        }

        let mut meshes = std::mem::take(&mut self.prepared_meshes);
        let mut jobs = std::mem::take(&mut self.prepared_jobs);
        jobs.clear();
        let mut used_meshes = 0usize;

        for egui::ClippedPrimitive { clip_rect, primitive } in paint_jobs.iter() {
            let egui::epaint::Primitive::Mesh(input_mesh) = primitive else {
                continue;
            };

            if input_mesh.vertices.is_empty() || input_mesh.indices.is_empty() {
                continue;
            }

            let clip_rect = egui::Rect {
                min: Pos2::new(
                    (clip_rect.min.x * pixels_per_point).max(0.0),
                    (clip_rect.min.y * pixels_per_point).max(0.0),
                ),
                max: Pos2::new(
                    (clip_rect.max.x * pixels_per_point).min(buf_wf),
                    (clip_rect.max.y * pixels_per_point).min(buf_hf),
                ),
            };
            if clip_rect.min.x >= clip_rect.max.x || clip_rect.min.y >= clip_rect.max.y {
                continue;
            }

            if used_meshes == meshes.len() {
                meshes.push(Mesh::default());
            }
            let mut mesh_min = Vec2::splat(f32::MAX);
            let mut mesh_max = Vec2::splat(-f32::MAX);
            prepare_px_mesh_into(
                self.output_field_order,
                pixels_per_point,
                input_mesh,
                &mut mesh_min,
                &mut mesh_max,
                &mut meshes[used_meshes],
            );

            if mesh_max.x > clip_rect.min.x
                && mesh_min.x < clip_rect.max.x
                && mesh_max.y > clip_rect.min.y
                && mesh_min.y < clip_rect.max.y
            {
                let mesh_size = mesh_max - mesh_min;
                let opaque_cover = if clear && self.allow_raster_opt && self.convert_tris_to_rects {
                    first_opaque_rect_cover(&self.textures, &meshes[used_meshes])
                } else {
                    None
                };
                jobs.push(PreparedJob {
                    clip_rect,
                    y_min: mesh_min.y.max(clip_rect.min.y),
                    y_max: mesh_max.y.min(clip_rect.max.y),
                    low_precision: mesh_size.x > 4096.0 || mesh_size.y > 4096.0,
                    mesh_idx: used_meshes,
                    opaque_cover,
                });
                used_meshes += 1;
            }
        }

        // Workload-adaptive multi-CPU band rasterization: 1 CPU for small windows, scaling up by
        // ~250k pixels per band (min 64 rows/band) up to all available CPUs for 1080p/4K displays.
        #[cfg(not(feature = "raster_stats"))]
        let bands = {
            // Rechecking affinity and cgroup quotas for every repaint can involve several syscalls.
            // Refresh opportunistically on active frames without a timer or an idle worker.
            std::thread_local! {
                static CAPACITY: std::cell::Cell<Option<(std::time::Instant,usize)>> = const { std::cell::Cell::new(None) };
            }
            let available_cpus = CAPACITY.with(|slot| {
                if let Some((then, n)) = slot.get() {
                    if then.elapsed() < std::time::Duration::from_secs(30) {
                        return n;
                    }
                }
                let n = std::thread::available_parallelism().map_or(1, usize::from);
                slot.set(Some((std::time::Instant::now(), n)));
                n
            });
            select_band_count(buf_w, buf_h, jobs.len(), clear, available_cpus)
        };
        #[cfg(feature = "raster_stats")]
        let bands = 1usize;

        let simd_impl = self.simd_impl;
        let textures = &self.textures;
        let allow_raster_opt = self.allow_raster_opt;
        let convert_tris_to_rects = self.convert_tris_to_rects;

        if bands <= 1 {
            if clear && !band_is_covered_opaquely(&jobs, buf_w, buf_h, 0, allow_raster_opt, convert_tris_to_rects) {
                direct_draw_buffer.data[..active_len].fill([0, 0, 0, 0]);
            }
            for job in &jobs {
                let px_mesh = &meshes[job.mesh_idx];
                if job.low_precision {
                    draw_egui_mesh::<2>(
                        simd_impl,
                        textures,
                        direct_draw_buffer,
                        &job.clip_rect,
                        px_mesh,
                        Vec2::ZERO,
                        allow_raster_opt,
                        convert_tris_to_rects,
                        #[cfg(feature = "raster_stats")]
                        &mut self.stats,
                    );
                } else {
                    draw_egui_mesh::<8>(
                        simd_impl,
                        textures,
                        direct_draw_buffer,
                        &job.clip_rect,
                        px_mesh,
                        Vec2::ZERO,
                        allow_raster_opt,
                        convert_tris_to_rects,
                        #[cfg(feature = "raster_stats")]
                        &mut self.stats,
                    );
                }
            }
        } else {
            let strip_rows = buf_h.div_ceil(bands);
            let strip_pixels = strip_rows * buf_w;
            let jobs_ref = &jobs[..];
            let meshes_ref = &meshes[..used_meshes];
            std::thread::scope(|scope| {
                let mut chunks: Vec<&mut [[u8; 4]]> =
                    direct_draw_buffer.data[..active_len].chunks_mut(strip_pixels).collect();
                let last = chunks.pop();
                let last_idx = chunks.len();
                for (band_idx, chunk) in chunks.into_iter().enumerate() {
                    let y0 = band_idx * strip_rows;
                    let h = chunk.len() / buf_w;
                    scope.spawn(move || {
                        render_band(
                            simd_impl,
                            textures,
                            chunk,
                            buf_w,
                            h,
                            y0,
                            jobs_ref,
                            meshes_ref,
                            allow_raster_opt,
                            convert_tris_to_rects,
                            clear,
                        );
                    });
                }
                if let Some(chunk) = last {
                    let y0 = last_idx * strip_rows;
                    let h = chunk.len() / buf_w;
                    render_band(
                        simd_impl,
                        textures,
                        chunk,
                        buf_w,
                        h,
                        y0,
                        jobs_ref,
                        meshes_ref,
                        allow_raster_opt,
                        convert_tris_to_rects,
                        clear,
                    );
                }
            });
        }

        // Release excess scratch capacity after unusually large frames so idle RSS stays minimal.
        if meshes.len() > 64 {
            meshes.truncate(used_meshes.max(32));
            meshes.shrink_to_fit();
        }
        for m in &mut meshes {
            if m.vertices.capacity() > RETAIN_MAX_VERTICES || m.indices.capacity() > RETAIN_MAX_INDICES {
                *m = Mesh::default();
            }
        }
        if jobs.capacity() > 128 && jobs.len() <= 64 {
            jobs.shrink_to(64);
        }
        self.prepared_meshes = meshes;
        self.prepared_jobs = jobs;

        #[cfg(feature = "raster_stats")]
        {
            self.stats.render_direct = start.elapsed().as_secs_f32();
        }
        self.free_textures(textures_delta);
    }
}

fn prepare_px_mesh_into(
    output_field_order: ColorFieldOrder,
    pixels_per_point: f32,
    mesh: &Mesh,
    mesh_min: &mut Vec2,
    mesh_max: &mut Vec2,
    px_mesh: &mut Mesh,
) {
    px_mesh.texture_id = mesh.texture_id;
    px_mesh.vertices.clear();
    px_mesh.vertices.extend_from_slice(&mesh.vertices);
    px_mesh.indices.clear();
    px_mesh.indices.extend_from_slice(&mesh.indices);

    let scale = pixels_per_point != 1.0;
    match output_field_order {
        ColorFieldOrder::Rgba => {
            for v in px_mesh.vertices.iter_mut() {
                if scale {
                    v.pos *= pixels_per_point;
                }
                *mesh_min = mesh_min.min(v.pos.to_vec2());
                *mesh_max = mesh_max.max(v.pos.to_vec2());
            }
        }
        ColorFieldOrder::Bgra => {
            for v in px_mesh.vertices.iter_mut() {
                if scale {
                    v.pos *= pixels_per_point;
                }
                let d = swizzle_rgba_bgra(v.color.to_array());
                v.color = Color32::from_rgba_premultiplied(d[0], d[1], d[2], d[3]);
                *mesh_min = mesh_min.min(v.pos.to_vec2());
                *mesh_max = mesh_max.max(v.pos.to_vec2());
            }
        }
    }
}

fn first_opaque_rect_cover(textures: &HashMap<egui::TextureId, EguiTexture>, px_mesh: &Mesh) -> Option<[Vec2; 2]> {
    if px_mesh.indices.len() < 6 {
        return None;
    }
    let texture = textures.get(&px_mesh.texture_id)?;
    let (Some(&v0), Some(&v1), Some(&v2), Some(&v3), Some(&v4), Some(&v5)) = (
        px_mesh.vertices.get(px_mesh.indices[0] as usize),
        px_mesh.vertices.get(px_mesh.indices[1] as usize),
        px_mesh.vertices.get(px_mesh.indices[2] as usize),
        px_mesh.vertices.get(px_mesh.indices[3] as usize),
        px_mesh.vertices.get(px_mesh.indices[4] as usize),
        px_mesh.vertices.get(px_mesh.indices[5] as usize),
    ) else {
        return None;
    };
    let tri = [v0, v1, v2];
    let tri2 = [v3, v4, v5];
    let uv_ne = |a: Pos2, b: Pos2| a.x != b.x || a.y != b.y;
    if tri[0].color != tri[1].color
        || tri[0].color != tri[2].color
        || tri[0].color != tri2[0].color
        || tri[0].color != tri2[1].color
        || tri[0].color != tri2[2].color
        || uv_ne(tri[0].uv, tri[1].uv)
        || uv_ne(tri[0].uv, tri[2].uv)
        || uv_ne(tri[0].uv, tri2[0].uv)
        || uv_ne(tri[0].uv, tri2[1].uv)
        || uv_ne(tri[0].uv, tri2[2].uv)
    {
        return None;
    }
    if tri[0].color.a() != 255 {
        return None;
    }
    let tex_color = texture.sample_bilinear(vec2(tri[0].uv.x, tri[0].uv.y));
    if tex_color[3] != 255 {
        return None;
    }
    let tri_min =
        vec2(tri[0].pos.x.min(tri[1].pos.x).min(tri[2].pos.x), tri[0].pos.y.min(tri[1].pos.y).min(tri[2].pos.y));
    let tri_max =
        vec2(tri[0].pos.x.max(tri[1].pos.x).max(tri[2].pos.x), tri[0].pos.y.max(tri[1].pos.y).max(tri[2].pos.y));
    if !tri_min.x.is_finite() || !tri_min.y.is_finite() || !tri_max.x.is_finite() || !tri_max.y.is_finite() {
        return None;
    }
    if !tri_verts_match_corners(tri_min, tri_max, tri, tri2) {
        return None;
    }
    let tri_area = egui_orient2df(&tri[0].pos, &tri[1].pos, &tri[2].pos).abs();
    let rect_area = (tri_max.x - tri_min.x) * (tri_max.y - tri_min.y);
    if rect_area < 0.25 || (tri_area - rect_area).abs() >= 0.25 {
        return None;
    }
    Some([tri_min, tri_max])
}

fn band_is_covered_opaquely(
    jobs: &[PreparedJob],
    width: usize,
    height: usize,
    y0: usize,
    allow_raster_opt: bool,
    convert_tris_to_rects: bool,
) -> bool {
    if !allow_raster_opt || !convert_tris_to_rects || width == 0 || height == 0 {
        return false;
    }
    let y0f = y0 as f32;
    let y1f = (y0 + height) as f32;
    let w_i64 = width as i64;
    let h_i64 = height as i64;
    // Track up to 8 full-band-height opaque horizontal intervals (e.g. sidebar + editor + preview panels)
    // drawn before any non-opaque job in this band.
    let mut intervals: [(i64, i64); 8] = [(0, 0); 8];
    let mut count = 0usize;
    for job in jobs {
        if job.y_max <= y0f || job.y_min >= y1f {
            continue;
        }
        let local_min_y = (job.clip_rect.min.y - y0f).max(0.0);
        let local_max_y = (job.clip_rect.max.y - y0f).min(height as f32);
        if local_min_y >= local_max_y {
            continue;
        }
        let Some([rmin, rmax]) = job.opaque_cover else {
            return false;
        };
        let clip_x0 = (job.clip_rect.min.x as i64).clamp(0, w_i64);
        let clip_x1 = (job.clip_rect.max.x.ceil() as i64).clamp(0, w_i64);
        let clip_y0 = (local_min_y as i64).clamp(0, h_i64);
        let clip_y1 = (local_max_y.ceil() as i64).clamp(0, h_i64);
        let min_x = ((rmin.x + 0.5) as i64).clamp(clip_x0, clip_x1);
        let max_x = ((rmax.x + 0.5) as i64).clamp(clip_x0, clip_x1);
        let min_y = (((rmin.y - y0f) + 0.5) as i64).clamp(clip_y0, clip_y1);
        let max_y = (((rmax.y - y0f) + 0.5) as i64).clamp(clip_y0, clip_y1);
        if min_y == 0 && max_y == h_i64 && min_x < max_x {
            if min_x == 0 && max_x == w_i64 {
                return true;
            }
            if count < intervals.len() {
                intervals[count] = (min_x, max_x);
                count += 1;
                // Check if collected intervals cover [0, w_i64) continuously.
                let slice = &mut intervals[..count];
                slice.sort_unstable_by_key(|&(a, _)| a);
                let mut reach = 0i64;
                for &(a, b) in slice.iter() {
                    if a > reach {
                        break;
                    }
                    if b > reach {
                        reach = b;
                    }
                }
                if reach >= w_i64 {
                    return true;
                }
            }
        } else {
            return false;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn render_band(
    simd_impl: AvailableImpl,
    textures: &HashMap<egui::TextureId, EguiTexture>,
    chunk: &mut [[u8; 4]],
    width: usize,
    height: usize,
    y0: usize,
    jobs: &[PreparedJob],
    meshes: &[Mesh],
    allow_raster_opt: bool,
    convert_tris_to_rects: bool,
    clear: bool,
) {
    if height == 0 {
        return;
    }
    if clear && !band_is_covered_opaquely(jobs, width, height, y0, allow_raster_opt, convert_tris_to_rects) {
        chunk.fill([0, 0, 0, 0]);
    }
    let y0f = y0 as f32;
    let y1f = (y0 + height) as f32;
    let offset = Vec2::new(0.0, -y0f);
    let mut band_buf = BufferMutRef::new(chunk, width, height);
    for job in jobs {
        if job.y_max <= y0f || job.y_min >= y1f {
            continue;
        }
        let local_clip = egui::Rect {
            min: Pos2::new(job.clip_rect.min.x, (job.clip_rect.min.y - y0f).max(0.0)),
            max: Pos2::new(job.clip_rect.max.x, (job.clip_rect.max.y - y0f).min(height as f32)),
        };
        if local_clip.min.y >= local_clip.max.y {
            continue;
        }
        let px_mesh = &meshes[job.mesh_idx];
        if job.low_precision {
            draw_egui_mesh::<2>(
                simd_impl,
                textures,
                &mut band_buf,
                &local_clip,
                px_mesh,
                offset,
                allow_raster_opt,
                convert_tris_to_rects,
            );
        } else {
            draw_egui_mesh::<8>(
                simd_impl,
                textures,
                &mut band_buf,
                &local_clip,
                px_mesh,
                offset,
                allow_raster_opt,
                convert_tris_to_rects,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, ColorImage, Rect, TextureId, TextureOptions, TexturesDelta};

    fn quad_mesh(tex_id: TextureId, quads: usize) -> Mesh {
        let mut mesh = Mesh::with_texture(tex_id);
        for q in 0..quads {
            let x = (q % 64) as f32;
            let y = (q / 64) as f32;
            mesh.add_rect_with_uv(
                Rect::from_min_size(pos2(x, y), vec2(1.0, 1.0)),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(0.0, 0.0)),
                Color32::WHITE,
            );
        }
        mesh
    }

    #[test]
    fn prepared_meshes_retains_normal_editor_scratch_caps_huge_frames_and_trims() {
        let tex_id = TextureId::Managed(1);
        let mut delta = TexturesDelta::default();
        delta.set.insert(
            tex_id,
            vec![egui::epaint::ImageDelta::full(ColorImage::filled([2, 2], Color32::WHITE), TextureOptions::NEAREST)]
                .into(),
        );
        let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
        let mut buf = vec![[0u8; 4]; 64 * 64];
        let empty = TexturesDelta::default();

        // 2,000 quads = 8,000 vertices / 12,000 indices: above old 4,096 cap, within new 32,768 / 49,152 cap.
        let normal_jobs = vec![egui::ClippedPrimitive {
            clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(64.0, 64.0)),
            primitive: egui::epaint::Primitive::Mesh(quad_mesh(tex_id, 2_000)),
        }];
        renderer.render_cleared(&mut BufferMutRef::new(&mut buf, 64, 64), &normal_jobs, &delta, 1.0);
        delta.clear();
        assert_eq!(renderer.prepared_meshes.len(), 1);
        assert!(renderer.prepared_meshes[0].vertices.capacity() >= 8_000);
        assert!(renderer.prepared_meshes[0].indices.capacity() >= 12_000);

        // trim_scratch() releases all retained scratch capacity immediately.
        renderer.trim_scratch();
        assert_eq!(renderer.prepared_meshes.capacity(), 0);
        assert_eq!(renderer.prepared_jobs.capacity(), 0);

        // Re-populate normal scratch, then render a huge frame (> 32,768 verts / 49,152 indices).
        renderer.render_cleared(&mut BufferMutRef::new(&mut buf, 64, 64), &normal_jobs, &empty, 1.0);
        assert!(renderer.prepared_meshes[0].indices.capacity() >= 12_000);

        let huge_jobs = vec![egui::ClippedPrimitive {
            clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(64.0, 64.0)),
            primitive: egui::epaint::Primitive::Mesh(quad_mesh(tex_id, 9_000)),
        }];
        renderer.render_cleared(&mut BufferMutRef::new(&mut buf, 64, 64), &huge_jobs, &empty, 1.0);
        assert_eq!(renderer.prepared_meshes[0].vertices.capacity(), 0);
        assert_eq!(renderer.prepared_meshes[0].indices.capacity(), 0);
    }

    #[test]
    fn band_cap_is_platform_specific_and_scales_by_workload() {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        assert_eq!(MAX_BANDS, 4);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        assert_eq!(MAX_BANDS, 6);

        // Small or ultra-narrow buffers always use 1 band.
        assert_eq!(select_band_count(1, 1, 10, true, 16), 1);
        assert_eq!(select_band_count(1, 500, 10, true, 16), 1);
        assert_eq!(select_band_count(500, 1, 10, true, 16), 1);
        assert_eq!(select_band_count(300, 101, 10, true, 16), 1);

        // Large 4K frame caps at MAX_BANDS even when more CPUs are available.
        assert_eq!(select_band_count(3840, 2160, 64, true, 64), MAX_BANDS);
        // Without clearing and with only 1 job, band count stays 1.
        assert_eq!(select_band_count(3840, 2160, 1, false, 16), 1);
        // Clearing with 0 jobs still parallelizes across bands on large buffers.
        assert_eq!(select_band_count(1280, 721, 0, true, 16), 3);
        // Zero available CPUs clamps safely to 1.
        assert_eq!(select_band_count(1280, 721, 10, true, 0), 1);
    }
}
