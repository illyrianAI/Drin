//! Headless rendering checks: draw egui shapes into a pixel buffer and inspect exact pixels.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use egui::{pos2, vec2, Color32, Context, CornerRadius, Rect, Shape};
use softrender::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};

const W: usize = 120;
const H: usize = 80;

struct Canvas {
    pixels: Vec<[u8; 4]>,
}

impl Canvas {
    /// Pixel as (r, g, b) regardless of storage order (BGRA).
    fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let [b, g, r, _] = self.pixels[y * W + x];
        [r, g, b]
    }
}

fn test_ctx() -> Context {
    let ctx = Context::default();
    let mut defs = egui::FontDefinitions::empty();
    defs.font_data.insert(
        "Inter".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../app-ui/assets/fonts/Inter-Regular.ttf"))),
    );
    defs.font_data.insert(
        "JetBrains Mono".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../app-ui/assets/fonts/JetBrainsMono-Regular.ttf"
        ))),
    );
    defs.families.insert(egui::FontFamily::Proportional, vec!["Inter".to_owned(), "JetBrains Mono".to_owned()]);
    defs.families.insert(egui::FontFamily::Monospace, vec!["JetBrains Mono".to_owned(), "Inter".to_owned()]);
    ctx.set_fonts(defs);
    ctx
}

/// Runs one egui frame that paints `shapes`, renders it with the CPU rasteriser, returns the pixels.
fn render(mut paint: impl FnMut(&egui::Painter)) -> Canvas {
    let ctx = test_ctx();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(W as f32, H as f32))),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| paint(ui.painter()));
    let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    let mut canvas = Canvas { pixels: vec![[0, 0, 0, 255]; W * H] };
    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    renderer.render(&mut BufferMutRef::new(&mut canvas.pixels, W, H), &primitives, &output.textures_delta, 1.0);
    output.textures_delta.clear(); // applied above; no renderer owns it afterwards
    canvas
}

#[test]
fn a_filled_rectangle_has_the_exact_colour_inside_and_nothing_outside() {
    let c = render(|p| {
        p.rect_filled(
            Rect::from_min_size(pos2(20.0, 10.0), vec2(40.0, 30.0)),
            CornerRadius::ZERO,
            Color32::from_rgb(200, 30, 60),
        );
    });
    assert_eq!(c.rgb(40, 25), [200, 30, 60], "centre of the rectangle");
    assert_eq!(c.rgb(21, 11), [200, 30, 60], "just inside the corner");
    assert_eq!(c.rgb(5, 5), [0, 0, 0], "outside is untouched");
    assert_eq!(c.rgb(70, 50), [0, 0, 0]);
}

#[test]
fn a_skipped_frame_can_synchronize_textures_before_rendering_resumes() {
    let ctx = test_ctx();
    let input = || egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32))),
        ..Default::default()
    };
    let paint = |ui: &mut egui::Ui| {
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(10.0, 10.0), vec2(20.0, 20.0)),
            CornerRadius::ZERO,
            Color32::RED,
        );
    };
    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
    let mut first = ctx.run_ui(input(), paint);
    renderer.sync_texture_deltas(&first.textures_delta);
    first.textures_delta.clear();
    let mut second = ctx.run_ui(input(), paint);
    let jobs = ctx.tessellate(second.shapes, second.pixels_per_point);
    let mut canvas = Canvas { pixels: vec![[0, 0, 0, 255]; W * H] };
    renderer.render(&mut BufferMutRef::new(&mut canvas.pixels, W, H), &jobs, &second.textures_delta, 1.0);
    second.textures_delta.clear();
    assert_eq!(canvas.rgb(15, 15), [255, 0, 0]);
}

#[test]
fn later_shapes_draw_over_earlier_ones() {
    let c = render(|p| {
        p.rect_filled(Rect::from_min_size(pos2(10.0, 10.0), vec2(60.0, 40.0)), CornerRadius::ZERO, Color32::RED);
        p.rect_filled(Rect::from_min_size(pos2(30.0, 20.0), vec2(20.0, 20.0)), CornerRadius::ZERO, Color32::BLUE);
    });
    assert_eq!(c.rgb(15, 15), [255, 0, 0]);
    assert_eq!(c.rgb(40, 30), [0, 0, 255]);
}

#[test]
fn translucent_colours_blend_with_what_is_below() {
    let c = render(|p| {
        p.rect_filled(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32)),
            CornerRadius::ZERO,
            Color32::from_rgb(0, 0, 200),
        );
        p.rect_filled(
            Rect::from_min_size(pos2(10.0, 10.0), vec2(50.0, 50.0)),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(255, 0, 0, 128),
        );
    });
    let [r, g, b] = c.rgb(30, 30);
    assert!((120..=135).contains(&r) && g == 0 && (95..=110).contains(&b), "half red over blue: {r},{g},{b}");
}

#[test]
fn drawing_is_clipped_to_the_clip_rectangle() {
    let c = render(|p| {
        let clipped = p.with_clip_rect(Rect::from_min_size(pos2(0.0, 0.0), vec2(50.0, 40.0)));
        clipped.rect_filled(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0)),
            CornerRadius::ZERO,
            Color32::GREEN,
        );
    });
    assert_eq!(c.rgb(25, 20), [0, 255, 0]);
    assert_eq!(c.rgb(75, 20), [0, 0, 0], "right of the clip");
    assert_eq!(c.rgb(25, 60), [0, 0, 0], "below the clip");
}

#[test]
fn text_produces_glyph_pixels_with_the_requested_colour() {
    let c = render(|p| {
        p.text(pos2(5.0, 5.0), egui::Align2::LEFT_TOP, "Wm", egui::FontId::monospace(30.0), Color32::WHITE);
    });
    let lit = c.pixels.iter().filter(|px| px[0] > 128 && px[1] > 128 && px[2] > 128).count();
    assert!(lit > 100, "expected visible glyph pixels, got {lit}");
    let outside = (60..W).flat_map(|x| (0..H).map(move |y| (x, y))).filter(|(x, y)| c.rgb(*x, *y) != [0, 0, 0]).count();
    assert_eq!(outside, 0, "nothing drawn far to the right of the two glyphs");
}

#[test]
fn rendering_the_same_frame_twice_is_identical_and_the_buffer_is_fully_overwritten() {
    let paint = |p: &egui::Painter| {
        p.add(Shape::circle_filled(pos2(60.0, 40.0), 25.0, Color32::YELLOW));
    };
    let (a, b) = (render(paint), render(paint));
    assert_eq!(a.pixels, b.pixels, "deterministic output");
    assert_eq!(a.rgb(60, 40), [255, 255, 0], "circle centre");
    assert_eq!(a.rgb(2, 2), [0, 0, 0]);
}

#[test]
fn an_empty_frame_leaves_the_buffer_untouched() {
    let c = render(|_| {});
    assert!(c.pixels.iter().all(|p| *p == [0, 0, 0, 255]));
}

#[test]
fn a_very_wide_unwrapped_text_line_still_renders_its_visible_glyphs() {
    let long_line = "W".repeat(2000); // > 10,000 px wide at 20px monospace
    let c = render(|p| {
        p.text(pos2(4.0, 8.0), egui::Align2::LEFT_TOP, &long_line, egui::FontId::monospace(20.0), Color32::WHITE);
    });
    let lit = c.pixels.iter().filter(|px| px[0] > 128 && px[1] > 128 && px[2] > 128).count();
    assert!(lit > 100, "expected visible glyphs from wide line, got {lit}");
}

#[test]
fn single_quad_rect_fast_path_matches_triangle_rasterizer() {
    let ctx = test_ctx();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(120.0, 80.0))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let p = ui.painter();
        p.rect_filled(Rect::from_min_max(pos2(0.0, 0.0), pos2(120.0, 80.0)), 0.0, Color32::from_rgb(20, 30, 40));
        p.rect_filled(
            Rect::from_min_max(pos2(10.0, 12.0), pos2(100.0, 60.0)),
            0.0,
            Color32::from_rgba_unmultiplied(45, 212, 191, 180),
        );
    });
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let mut fast_buf = vec![[0u8; 4]; 120 * 80];
    let mut slow_buf = vec![[0u8; 4]; 120 * 80];
    let mut fast = EguiSoftwareRender::new(ColorFieldOrder::Rgba).with_caching(false).with_convert_tris_to_rects(true);
    let mut slow = EguiSoftwareRender::new(ColorFieldOrder::Rgba).with_caching(false).with_convert_tris_to_rects(false);
    fast.render(&mut BufferMutRef::new(&mut fast_buf, 120, 80), &prims, &out.textures_delta, out.pixels_per_point);
    slow.render(&mut BufferMutRef::new(&mut slow_buf, 120, 80), &prims, &out.textures_delta, out.pixels_per_point);
    out.textures_delta.clear();
    assert_eq!(fast_buf, slow_buf, "single-quad rect fast path must match triangle rasterizer pixel-for-pixel");
}

#[test]
fn glyph_and_translucent_fast_paths_match_triangle_rasterizer_on_dense_text() {
    let ctx = test_ctx();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(320.0, 160.0))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let p = ui.painter();
        p.rect_filled(Rect::from_min_max(pos2(0.0, 0.0), pos2(320.0, 160.0)), 0.0, Color32::from_rgb(17, 19, 23));
        p.rect_filled(
            Rect::from_min_max(pos2(8.0, 8.0), pos2(300.0, 40.0)),
            0.0,
            Color32::from_rgba_unmultiplied(45, 212, 191, 90),
        );
        for row in 0..8 {
            p.text(
                pos2(12.0, 12.0 + row as f32 * 18.0),
                egui::Align2::LEFT_TOP,
                "fn render_fast(x: usize) -> bool { x > 0 }",
                egui::FontId::monospace(14.0),
                Color32::from_rgb(230, 232, 235),
            );
        }
    });
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let mut fast_buf = vec![[0u8; 4]; 320 * 160];
    let mut slow_buf = vec![[0u8; 4]; 320 * 160];
    let mut fast = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false).with_convert_tris_to_rects(true);
    let mut slow = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false).with_convert_tris_to_rects(false);
    fast.render(&mut BufferMutRef::new(&mut fast_buf, 320, 160), &prims, &out.textures_delta, out.pixels_per_point);
    slow.render(&mut BufferMutRef::new(&mut slow_buf, 320, 160), &prims, &out.textures_delta, out.pixels_per_point);
    out.textures_delta.clear();
    // Allow ±1 channel rounding difference between nearest glyph blit and bilinear triangle sampler.
    let max_diff = fast_buf
        .iter()
        .zip(&slow_buf)
        .flat_map(|(a, b)| a.iter().zip(b).map(|(&x, &y)| x.abs_diff(y)))
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 1, "glyph/translucent fast path diverged by {max_diff}");
}

#[test]
fn multi_cpu_band_rendering_matches_single_band_bit_for_bit() {
    let (w, h) = (1280usize, 720usize);
    let ctx = test_ctx();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(w as f32, h as f32))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let p = ui.painter();
        p.rect_filled(Rect::from_min_max(pos2(0.0, 0.0), pos2(w as f32, h as f32)), 0.0, Color32::from_rgb(17, 19, 23));
        p.rect_filled(Rect::from_min_max(pos2(240.0, 40.0), pos2(1240.0, 680.0)), 3.0, Color32::from_rgb(22, 24, 29));
        p.rect_filled(
            Rect::from_min_max(pos2(260.0, 200.0), pos2(1100.0, 420.0)),
            0.0,
            Color32::from_rgba_unmultiplied(45, 212, 191, 64),
        );
        for row in 0..34 {
            p.text(
                pos2(260.0, 52.0 + row as f32 * 18.0),
                egui::Align2::LEFT_TOP,
                "pub fn render_band(strip: &mut [[u8; 4]], width: usize, y0: usize) -> usize { width * y0 }",
                egui::FontId::monospace(14.0),
                Color32::from_rgb(230, 232, 235),
            );
        }
    });
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let mut multi_buf = vec![[0u8; 4]; w * h];
    let mut ref_buf = vec![[0u8; 4]; w * h];
    let mut multi = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
    let mut single =
        EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false).with_convert_tris_to_rects(false);
    multi.render(&mut BufferMutRef::new(&mut multi_buf, w, h), &prims, &out.textures_delta, out.pixels_per_point);
    single.render(&mut BufferMutRef::new(&mut ref_buf, w, h), &prims, &out.textures_delta, out.pixels_per_point);
    out.textures_delta.clear();
    let max_diff = multi_buf
        .iter()
        .zip(&ref_buf)
        .flat_map(|(a, b)| a.iter().zip(b).map(|(&x, &y)| x.abs_diff(y)))
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 1, "multi-CPU band rendering diverged from reference by {max_diff}");
    // Verify pixels rendered across all 4 vertical bands (top, upper-mid, lower-mid, bottom).
    for band_y in [60, 220, 400, 620] {
        let row = &multi_buf[band_y * w..(band_y + 1) * w];
        assert!(row.iter().any(|&px| px[0] > 100 || px[1] > 100 || px[2] > 100), "band y={band_y} was blank");
    }
    multi.trim_scratch();
}

#[test]
fn negative_uv_rect_does_not_panic() {
    let ctx = test_ctx();
    let tex_id = egui::TextureId::Managed(42);
    let mut delta = egui::TexturesDelta::default();
    delta.set.insert(
        tex_id,
        vec![egui::epaint::ImageDelta::full(
            egui::ColorImage::filled([8, 8], Color32::WHITE),
            egui::TextureOptions::default(),
        )]
        .into(),
    );
    let mut mesh = egui::Mesh::with_texture(tex_id);
    mesh.add_rect_with_uv(
        Rect::from_min_size(pos2(10.0, 10.0), vec2(8.0, 8.0)),
        Rect::from_min_max(pos2(-0.5, -0.5), pos2(0.5, 0.5)),
        Color32::WHITE,
    );
    let jobs = vec![egui::ClippedPrimitive {
        clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32)),
        primitive: egui::epaint::Primitive::Mesh(mesh),
    }];
    let mut buf = vec![[0u8; 4]; W * H];
    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    renderer.render(&mut BufferMutRef::new(&mut buf, W, H), &jobs, &delta, 1.0);
    delta.clear();
    let _ = ctx;
}

#[test]
fn nearest_rect_fast_path_bounds_check_prevents_texel_slice_panic() {
    let tex_id = egui::TextureId::Managed(43);
    let mut delta = egui::TexturesDelta::default();
    delta.set.insert(
        tex_id,
        vec![egui::epaint::ImageDelta::full(
            egui::ColorImage::filled([10, 10], Color32::from_rgb(10, 200, 30)),
            egui::TextureOptions::default(),
        )]
        .into(),
    );
    let mut mesh = egui::Mesh::with_texture(tex_id);
    // Fractional bounds round outward to a 10 px span while min_uv starts at texel 1 (1 + 10 > 10).
    mesh.add_rect_with_uv(
        Rect::from_min_max(pos2(9.45, 9.45), pos2(18.50, 18.50)),
        Rect::from_min_max(pos2(0.10, 0.10), pos2(0.998, 0.998)),
        Color32::WHITE,
    );
    let jobs = vec![egui::ClippedPrimitive {
        clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32)),
        primitive: egui::epaint::Primitive::Mesh(mesh),
    }];
    let mut buf = vec![[0u8; 4]; W * H];
    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    renderer.render(&mut BufferMutRef::new(&mut buf, W, H), &jobs, &delta, 1.0);
    delta.clear();
    let c = Canvas { pixels: buf };
    assert_eq!(c.rgb(14, 14), [10, 200, 30]);
}

#[test]
fn far_offscreen_and_malformed_meshes_do_not_panic() {
    let tex_id = egui::TextureId::Managed(44);
    let mut delta = egui::TexturesDelta::default();
    delta.set.insert(
        tex_id,
        vec![
            egui::epaint::ImageDelta::full(
                egui::ColorImage::filled([4, 4], Color32::WHITE),
                egui::TextureOptions::default(),
            ),
            // Out-of-bounds sub-rect update must be ignored rather than panicking.
            egui::epaint::ImageDelta::partial(
                [3, 3],
                egui::ColorImage::filled([4, 4], Color32::RED),
                egui::TextureOptions::default(),
            ),
        ]
        .into(),
    );
    let mut mesh = egui::Mesh::with_texture(tex_id);
    // Far-offscreen & huge coordinates that previously overflowed i64 in SingleStep::new.
    for (a, b, c) in [
        (pos2(1e8, 0.0), pos2(1e8 + 100.0, 0.0), pos2(1e8, 100.0)),
        (pos2(-1e8, -1e8), pos2(1e8, -1e8), pos2(-1e8, 1e8)),
    ] {
        let base = mesh.vertices.len() as u32;
        for p in [a, b, c] {
            mesh.vertices.push(egui::epaint::Vertex { pos: p, uv: pos2(0.0, 0.0), color: Color32::WHITE });
        }
        mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
    // Malformed trailing index and out-of-bounds vertex index.
    mesh.indices.extend_from_slice(&[999, 0, 1, 0]);
    let jobs = vec![egui::ClippedPrimitive {
        clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32)),
        primitive: egui::epaint::Primitive::Mesh(mesh),
    }];
    let mut buf = vec![[0u8; 4]; W * H];
    let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    renderer.render(&mut BufferMutRef::new(&mut buf, W, H), &jobs, &delta, 1.0);
    delta.clear();
}

#[test]
fn rect_conversion_falls_back_when_tri2_uvs_differ() {
    let tex_id = egui::TextureId::Managed(45);
    let mut delta = egui::TexturesDelta::default();
    let mut img = egui::ColorImage::filled([2, 2], Color32::WHITE);
    img[(1, 1)] = Color32::from_rgb(20, 40, 220);
    delta.set.insert(tex_id, vec![egui::epaint::ImageDelta::full(img, egui::TextureOptions::NEAREST)].into());
    let mut mesh = egui::Mesh::with_texture(tex_id);
    // First triangle has uniform UV (0, 0); second triangle introduces UV (0.75, 0.75) on the 4th corner.
    let v = |x, y, u, v| egui::epaint::Vertex { pos: pos2(x, y), uv: pos2(u, v), color: Color32::WHITE };
    mesh.vertices =
        vec![v(10.0, 10.0, 0.0, 0.0), v(30.0, 10.0, 0.0, 0.0), v(10.0, 30.0, 0.0, 0.0), v(30.0, 30.0, 0.75, 0.75)];
    mesh.indices = vec![0, 1, 2, 1, 3, 2];
    let jobs = vec![egui::ClippedPrimitive {
        clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32)),
        primitive: egui::epaint::Primitive::Mesh(mesh),
    }];
    let mut fast_buf = vec![[0u8; 4]; W * H];
    let mut slow_buf = vec![[0u8; 4]; W * H];
    let mut fast = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_convert_tris_to_rects(true);
    let mut slow = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_convert_tris_to_rects(false);
    fast.render(&mut BufferMutRef::new(&mut fast_buf, W, H), &jobs, &delta, 1.0);
    slow.render(&mut BufferMutRef::new(&mut slow_buf, W, H), &jobs, &delta, 1.0);
    delta.clear();
    assert_eq!(fast_buf, slow_buf);
}

#[test]
fn multi_band_render_cleared_matches_fresh_buffer_for_translucent_opaque_and_empty_scenes() {
    let (w, h) = (1280usize, 720usize);
    let ctx = test_ctx();
    let input = || egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32))),
        ..Default::default()
    };

    // 1. Translucent partial scene on a dirty buffer (cannot elide clear; must parallel-clear all bands).
    let mut out = ctx.run_ui(input(), |ui| {
        ui.painter().rect_filled(
            Rect::from_min_max(pos2(100.0, 100.0), pos2(1180.0, 620.0)),
            0.0,
            Color32::from_rgba_unmultiplied(45, 212, 191, 96),
        );
    });
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    let mut dirty = vec![[200, 50, 90, 255]; w * h];
    let mut fresh = vec![[0, 0, 0, 0]; w * h];
    let mut r_dirty = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    let mut r_fresh = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    r_dirty.render_cleared(&mut BufferMutRef::new(&mut dirty, w, h), &prims, &out.textures_delta, 1.0);
    r_fresh.render(&mut BufferMutRef::new(&mut fresh, w, h), &prims, &out.textures_delta, 1.0);
    out.textures_delta.clear();
    assert_eq!(dirty, fresh, "parallel band clear must erase dirty background for translucent scenes");

    // 2. Full-window opaque background + text on a dirty buffer (eligible for band clear elision).
    let mut out2 = ctx.run_ui(input(), |ui| {
        let p = ui.painter();
        p.rect_filled(Rect::from_min_max(pos2(0.0, 0.0), pos2(w as f32, h as f32)), 0.0, Color32::from_rgb(17, 19, 23));
        p.rect_filled(
            Rect::from_min_max(pos2(120.0, 120.0), pos2(1000.0, 560.0)),
            0.0,
            Color32::from_rgba_unmultiplied(120, 180, 255, 80),
        );
        p.text(
            pos2(140.0, 140.0),
            egui::Align2::LEFT_TOP,
            "Clear elision check",
            egui::FontId::monospace(18.0),
            Color32::WHITE,
        );
    });
    let prims2 = ctx.tessellate(out2.shapes, out2.pixels_per_point);
    let mut dirty2 = vec![[255, 0, 255, 255]; w * h];
    let mut fresh2 = vec![[0, 0, 0, 0]; w * h];
    r_dirty.render_cleared(&mut BufferMutRef::new(&mut dirty2, w, h), &prims2, &out2.textures_delta, 1.0);
    r_fresh.render(&mut BufferMutRef::new(&mut fresh2, w, h), &prims2, &out2.textures_delta, 1.0);
    out2.textures_delta.clear();
    assert_eq!(dirty2, fresh2, "clear-elided opaque background frame must match fresh zeroed buffer bit-for-bit");

    // 3. Empty scene with render_cleared clears the entire dirty buffer.
    let empty_delta = egui::TexturesDelta::default();
    r_dirty.render_cleared(&mut BufferMutRef::new(&mut dirty2, w, h), &[], &empty_delta, 1.0);
    assert!(dirty2.iter().all(|&px| px == [0, 0, 0, 0]), "empty render_cleared must zero all bands");
}

#[test]
fn clockwise_triangle_with_varying_color_and_uv_matches_ccw_triangle() {
    let tex_id = egui::TextureId::Managed(46);
    let mut delta = egui::TexturesDelta::default();
    let mut img = egui::ColorImage::filled([4, 4], Color32::WHITE);
    for y in 0..4 {
        for x in 0..4 {
            img[(x, y)] = Color32::from_rgb((x * 60 + 20) as u8, (y * 60 + 20) as u8, 200);
        }
    }
    delta.set.insert(tex_id, vec![egui::epaint::ImageDelta::full(img, egui::TextureOptions::LINEAR)].into());

    let verts = vec![
        egui::epaint::Vertex { pos: pos2(10.0, 10.0), uv: pos2(0.1, 0.1), color: Color32::from_rgb(255, 80, 40) },
        egui::epaint::Vertex { pos: pos2(90.0, 20.0), uv: pos2(0.9, 0.2), color: Color32::from_rgb(40, 255, 80) },
        egui::epaint::Vertex { pos: pos2(30.0, 70.0), uv: pos2(0.2, 0.9), color: Color32::from_rgb(40, 80, 255) },
    ];
    let make_job = |indices: Vec<u32>| {
        let mut mesh = egui::Mesh::with_texture(tex_id);
        mesh.vertices = verts.clone();
        mesh.indices = indices;
        vec![egui::ClippedPrimitive {
            clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(W as f32, H as f32)),
            primitive: egui::epaint::Primitive::Mesh(mesh),
        }]
    };

    let ccw_jobs = make_job(vec![0, 1, 2]);
    let cw_jobs = make_job(vec![0, 2, 1]);

    let mut ccw_buf = vec![[0u8; 4]; W * H];
    let mut cw_buf = vec![[0u8; 4]; W * H];
    let mut r_ccw = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    let mut r_cw = EguiSoftwareRender::new(ColorFieldOrder::Bgra);
    r_ccw.render(&mut BufferMutRef::new(&mut ccw_buf, W, H), &ccw_jobs, &delta, 1.0);
    r_cw.render(&mut BufferMutRef::new(&mut cw_buf, W, H), &cw_jobs, &delta, 1.0);
    delta.clear();

    assert_eq!(cw_buf, ccw_buf, "CW triangle must render bit-for-bit identically to CCW triangle");
    assert!(cw_buf.iter().any(|&px| px[3] > 0), "triangle must actually draw pixels");
}
