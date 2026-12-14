//! Edge-case, hostile-input, HiDPI, channel-parity, and panic-contract tests for `softrender`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use egui::{
    epaint::{ImageDelta, PaintCallback, Primitive, Vertex},
    pos2, vec2, ClippedPrimitive, Color32, ColorImage, Mesh, Rect, TextureId, TextureOptions, TexturesDelta,
};
use softrender::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use std::sync::Arc;

fn solid_texture(tex_id: TextureId, color: Color32) -> TexturesDelta {
    let mut delta = TexturesDelta::default();
    delta.set.insert(tex_id, vec![ImageDelta::full(ColorImage::filled([4, 4], color), TextureOptions::NEAREST)].into());
    delta
}

fn rect_job(tex_id: TextureId, rect: Rect, clip_rect: Rect, color: Color32) -> ClippedPrimitive {
    let mut mesh = Mesh::with_texture(tex_id);
    mesh.add_rect_with_uv(rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(0.0, 0.0)), color);
    ClippedPrimitive { clip_rect, primitive: Primitive::Mesh(mesh) }
}

fn textured_rect_job(tex_id: TextureId, rect: Rect, clip_rect: Rect, color: Color32) -> ClippedPrimitive {
    let mut mesh = Mesh::with_texture(tex_id);
    mesh.add_rect_with_uv(rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), color);
    ClippedPrimitive { clip_rect, primitive: Primitive::Mesh(mesh) }
}

#[test]
fn tiny_extreme_and_odd_height_dimensions_render_without_panic_and_match_reference() {
    let tex_id = TextureId::Managed(100);
    let delta = solid_texture(tex_id, Color32::WHITE);

    // 1x1, 1x500, 500x1, 300x101 (single-band odd height), 1280x721 & 2500x259 (multi-band odd-height remainder rows).
    for (w, h) in [(1usize, 1usize), (1, 500), (500, 1), (300, 101), (1280, 721), (2500, 259)] {
        let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32));
        let jobs = vec![
            rect_job(tex_id, full, full, Color32::from_rgb(18, 22, 28)),
            rect_job(
                tex_id,
                Rect::from_min_size(pos2(0.0, 0.0), vec2((w as f32 * 0.6).max(1.0), (h as f32 * 0.8).max(1.0))),
                full,
                Color32::from_rgba_unmultiplied(45, 212, 191, 140),
            ),
            rect_job(
                tex_id,
                Rect::from_min_max(pos2(0.0, (h.saturating_sub(3)) as f32), pos2(w as f32, h as f32)),
                full,
                Color32::from_rgb(240, 120, 40),
            ),
        ];

        let mut fast_buf = vec![[99, 88, 77, 255]; w * h];
        let mut ref_buf = vec![[99, 88, 77, 255]; w * h];
        let mut fast = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
        let mut slow = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_convert_tris_to_rects(false);

        fast.render_cleared(&mut BufferMutRef::new(&mut fast_buf, w, h), &jobs, &delta, 1.0);
        slow.render_cleared(&mut BufferMutRef::new(&mut ref_buf, w, h), &jobs, &delta, 1.0);
        assert_eq!(fast_buf, ref_buf, "fast vs triangle parity failed for {w}x{h}");

        // Verify the very bottom row (last remainder row in multi-band splits) received the orange strip.
        let last_row_px = fast_buf[(h - 1) * w];
        assert_eq!(last_row_px, [40, 120, 240, 255], "bottom row mismatch for {w}x{h}");
    }
    let mut delta = delta;
    delta.clear();
}

#[test]
fn hidpi_scales_coordinates_and_hostile_pixels_per_point_never_panics() {
    let tex_id = TextureId::Managed(101);
    let mut delta = solid_texture(tex_id, Color32::WHITE);
    let (w, h) = (120usize, 120usize);
    let logical_rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(20.0, 20.0));
    let jobs = vec![rect_job(tex_id, logical_rect, Rect::EVERYTHING, Color32::from_rgb(10, 200, 50))];

    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Rgba);
    for ppp in [1.25f32, 2.0, 3.0] {
        let mut buf = vec![[0u8; 4]; w * h];
        renderer.render_cleared(&mut BufferMutRef::new(&mut buf, w, h), &jobs, &delta, ppp);
        let inside_x = (15.0 * ppp) as usize;
        let inside_y = (15.0 * ppp) as usize;
        let outside_x = (5.0 * ppp) as usize;
        let outside_y = (5.0 * ppp) as usize;
        assert_eq!(buf[inside_y * w + inside_x], [10, 200, 50, 255], "scaled inside pixel for ppp={ppp}");
        assert_eq!(buf[outside_y * w + outside_x], [0, 0, 0, 0], "scaled outside pixel for ppp={ppp}");
    }

    // Hostile pixels_per_point values must never panic on either render() or render_cleared().
    let empty = TexturesDelta::default();
    for bad_ppp in [0.0f32, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut untouched = vec![[12, 34, 56, 255]; w * h];
        renderer.render(&mut BufferMutRef::new(&mut untouched, w, h), &jobs, &empty, bad_ppp);
        assert!(untouched.iter().all(|&px| px == [12, 34, 56, 255]), "render() should no-op on ppp={bad_ppp}");

        let mut cleared = vec![[12, 34, 56, 255]; w * h];
        renderer.render_cleared(&mut BufferMutRef::new(&mut cleared, w, h), &jobs, &empty, bad_ppp);
        assert!(cleared.iter().all(|&px| px == [0, 0, 0, 0]), "render_cleared() should clear on ppp={bad_ppp}");
    }
    delta.clear();
}

#[test]
fn hostile_clip_rects_nan_inf_vertices_uvs_and_callbacks_never_panic() {
    let tex_id = TextureId::Managed(102);
    let mut delta = solid_texture(tex_id, Color32::WHITE);
    let (w, h) = (64usize, 64usize);
    let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32));

    // Inverted & zero-area clip rects.
    let inverted_clip = Rect::from_min_max(pos2(50.0, 50.0), pos2(10.0, 10.0));
    let zero_w_clip = Rect::from_min_max(pos2(10.0, 0.0), pos2(10.0, 64.0));
    let zero_h_clip = Rect::from_min_max(pos2(0.0, 10.0), pos2(64.0, 10.0));

    // Mesh with NaN, +Inf, -Inf vertex positions and UVs (including quad-like index count of 6).
    let mut hostile_mesh = Mesh::with_texture(tex_id);
    hostile_mesh.vertices = vec![
        Vertex { pos: pos2(f32::NAN, 10.0), uv: pos2(f32::NAN, 0.0), color: Color32::RED },
        Vertex { pos: pos2(40.0, f32::INFINITY), uv: pos2(f32::INFINITY, 0.0), color: Color32::GREEN },
        Vertex { pos: pos2(f32::NEG_INFINITY, 40.0), uv: pos2(0.0, f32::NEG_INFINITY), color: Color32::BLUE },
        Vertex { pos: pos2(10.0, 10.0), uv: pos2(f32::INFINITY, f32::INFINITY), color: Color32::WHITE },
        Vertex { pos: pos2(40.0, 10.0), uv: pos2(0.0, f32::NAN), color: Color32::WHITE },
        Vertex { pos: pos2(10.0, 40.0), uv: pos2(f32::NEG_INFINITY, 0.0), color: Color32::WHITE },
        Vertex { pos: pos2(40.0, 40.0), uv: pos2(f32::INFINITY, f32::INFINITY), color: Color32::WHITE },
    ];
    hostile_mesh.indices = vec![0, 1, 2, 3, 4, 5, 4, 6, 5];

    let mut nan_uv_rect = Mesh::with_texture(tex_id);
    nan_uv_rect.add_rect_with_uv(
        Rect::from_min_max(pos2(0.0, 0.0), pos2(32.0, 32.0)),
        Rect::from_min_max(pos2(f32::NAN, f32::NAN), pos2(f32::NAN, f32::NAN)),
        Color32::WHITE,
    );

    let callback = ClippedPrimitive {
        clip_rect: full,
        primitive: Primitive::Callback(PaintCallback { rect: full, callback: Arc::new(()) }),
    };

    let jobs = vec![
        rect_job(tex_id, full, inverted_clip, Color32::RED),
        rect_job(tex_id, full, zero_w_clip, Color32::GREEN),
        rect_job(tex_id, full, zero_h_clip, Color32::BLUE),
        rect_job(tex_id, full, Rect::NOTHING, Color32::YELLOW),
        ClippedPrimitive { clip_rect: full, primitive: Primitive::Mesh(nan_uv_rect) },
        ClippedPrimitive { clip_rect: full, primitive: Primitive::Mesh(hostile_mesh) },
        callback,
    ];

    for convert_rects in [true, false] {
        let mut buf = vec![[0u8; 4]; w * h];
        let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_convert_tris_to_rects(convert_rects);
        renderer.render_cleared(&mut BufferMutRef::new(&mut buf, w, h), &jobs, &delta, 1.0);
    }
    delta.clear();
}

#[test]
fn bgra_and_rgba_channel_order_match_on_opaque_and_alpha_blended_meshes() {
    let tex_id = TextureId::Managed(103);
    let mut tex_img = ColorImage::filled([4, 4], Color32::from_rgba_unmultiplied(20, 120, 220, 200));
    tex_img[(1, 1)] = Color32::from_rgba_unmultiplied(240, 60, 15, 180);
    let mut delta = TexturesDelta::default();
    delta.set.insert(tex_id, vec![ImageDelta::full(tex_img, TextureOptions::LINEAR)].into());

    let (w, h) = (64usize, 64usize);
    let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32));

    // Combine opaque filled rect, translucent filled rect, and alpha-blended colored textured triangle mesh.
    let mut tri_mesh = Mesh::with_texture(tex_id);
    tri_mesh.vertices = vec![
        Vertex { pos: pos2(8.0, 8.0), uv: pos2(0.0, 0.0), color: Color32::from_rgba_unmultiplied(255, 80, 30, 170) },
        Vertex { pos: pos2(56.0, 12.0), uv: pos2(1.0, 0.0), color: Color32::from_rgba_unmultiplied(40, 220, 90, 170) },
        Vertex { pos: pos2(20.0, 56.0), uv: pos2(0.5, 1.0), color: Color32::from_rgba_unmultiplied(50, 90, 250, 170) },
    ];
    tri_mesh.indices = vec![0, 1, 2];

    let jobs = vec![
        rect_job(tex_id, full, full, Color32::from_rgb(15, 35, 95)),
        rect_job(
            tex_id,
            Rect::from_min_max(pos2(6.0, 6.0), pos2(58.0, 58.0)),
            full,
            Color32::from_rgba_unmultiplied(210, 40, 130, 120),
        ),
        textured_rect_job(
            tex_id,
            Rect::from_min_max(pos2(12.0, 12.0), pos2(44.0, 44.0)),
            full,
            Color32::from_rgba_unmultiplied(250, 200, 100, 160),
        ),
        ClippedPrimitive { clip_rect: full, primitive: Primitive::Mesh(tri_mesh) },
    ];

    let mut rgba_buf = vec![[0u8; 4]; w * h];
    let mut bgra_buf = vec![[0u8; 4]; w * h];
    let mut r_rgba = EguiSoftwareRender::new(ColorFieldOrder::Rgba);
    let mut r_bgra = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    r_rgba.render_cleared(&mut BufferMutRef::new(&mut rgba_buf, w, h), &jobs, &delta, 1.0);
    r_bgra.render_cleared(&mut BufferMutRef::new(&mut bgra_buf, w, h), &jobs, &delta, 1.0);
    delta.clear();

    let swizzled_bgra: Vec<[u8; 4]> = bgra_buf.iter().map(|&[b, g, r, a]| [r, g, b, a]).collect();
    assert_eq!(rgba_buf, swizzled_bgra, "BGRA output swizzled to RGBA must match RGBA output bit-for-bit");
    assert!(rgba_buf.iter().any(|&px| px[0] != px[2]), "scene must have distinct R and B channels to test parity");
}

#[test]
fn partial_texture_updates_and_malformed_pixel_count_mismatch_behave_cleanly() {
    let tex_id = TextureId::Managed(104);
    let (w, h) = (16usize, 16usize);
    let full = Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32));
    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Rgba);

    // 1. Start with a 4x4 monochrome white texture (Alpha fast storage).
    let mut init = TexturesDelta::default();
    init.set.insert(
        tex_id,
        vec![ImageDelta::full(ColorImage::filled([4, 4], Color32::WHITE), TextureOptions::NEAREST)].into(),
    );
    renderer.sync_texture_deltas(&init);
    init.clear();

    // 2. Apply a valid partial color update at [2, 2] (promotes Alpha -> Rgba) plus a malformed mismatched delta.
    let mut partial = TexturesDelta::default();
    let malformed = ColorImage {
        size: [4, 4],
        source_size: vec2(4.0, 4.0),
        pixels: vec![Color32::RED; 3], // 3 != 4*4: must be skipped cleanly without panicking.
    };
    partial.set.insert(
        tex_id,
        vec![
            ImageDelta::partial(
                [2, 2],
                ColorImage::filled([2, 2], Color32::from_rgb(30, 180, 240)),
                TextureOptions::NEAREST,
            ),
            ImageDelta::full(malformed.clone(), TextureOptions::NEAREST),
            ImageDelta::partial([0, 0], malformed, TextureOptions::NEAREST),
        ]
        .into(),
    );

    let jobs = vec![textured_rect_job(tex_id, full, full, Color32::WHITE)];
    let mut buf = vec![[0u8; 4]; w * h];
    renderer.render_cleared(&mut BufferMutRef::new(&mut buf, w, h), &jobs, &partial, 1.0);
    partial.clear();

    // Top-left quadrant remains white; bottom-right quadrant reflects the partial color update.
    assert_eq!(buf[2 * w + 2], [255, 255, 255, 255]);
    assert_eq!(buf[12 * w + 12], [30, 180, 240, 255]);
}

#[test]
#[should_panic]
fn buffer_mut_ref_rejects_zero_width() {
    let mut data = vec![[0u8; 4]; 4];
    let _ = BufferMutRef::new(&mut data, 0, 2);
}

#[test]
#[should_panic]
fn buffer_mut_ref_rejects_zero_height() {
    let mut data = vec![[0u8; 4]; 4];
    let _ = BufferMutRef::new(&mut data, 2, 0);
}

#[test]
#[should_panic]
fn buffer_mut_ref_rejects_short_slice() {
    let mut data = vec![[0u8; 4]; 3];
    let _ = BufferMutRef::new(&mut data, 2, 2);
}
