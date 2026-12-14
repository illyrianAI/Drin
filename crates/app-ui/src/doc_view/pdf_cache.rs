//! Per-tab cached PDF page display list (pre-laid-out text galleys, triangulated polygons,
//! and cached multi-page search hits).
//!
//! Stored in `egui::Context` temp data keyed by tab `uid` and automatically reclaimed via
//! `release_cached(ctx, uid)` when switching tabs, closing a tab, or hiding a window.

use doc_codecs::{
    pdf_doc::{PdfDocument, PdfDrawOp, PdfPage},
    pdf_extract::PdfFontStyle,
};
use egui::{pos2, vec2, Color32, Context, FontFamily, FontId, Galley, Id, Mesh, Painter, Pos2, Rect, Stroke, Ui, Vec2};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct PageCacheKey {
    page_idx: usize,
    scale_bits: u32,
    ppp_bits: u32,
    atlas_key: u64,
    rotation: i32,
    ops_ptr: usize,
    ops_len: usize,
}

pub(super) enum CachedOp {
    Rect {
        rel_rect: Rect,
        fill: Option<Color32>,
        stroke: Option<(f32, Color32)>,
    },
    PolylineFill {
        rel_verts: Vec<Pos2>,
        indices: Vec<u32>,
        color: Color32,
        rel_bounds: Rect,
    },
    PolylineStroke {
        rel_pts: Vec<Pos2>,
        closed: bool,
        stroke: Stroke,
        rel_bounds: Rect,
    },
    Image {
        image_id: String,
        rel_quad: [Pos2; 4],
        rel_bounds: Rect,
        alpha: u8,
    },
    ImageMesh {
        image_id: String,
        rel_verts: Vec<Pos2>,
        uvs: Vec<Pos2>,
        indices: Vec<u32>,
        rel_bounds: Rect,
        alpha: u8,
    },
    SetClip(Option<Rect>),
    Text {
        rel_origin: Vec2,
        rel_bounds: Rect,
        screen_angle: f32,
        bold_dx: f32,
        color: Color32,
        galley: Arc<Galley>,
        text_lower: String,
    },
}

pub(super) struct BuiltPage {
    pub(super) ops: Vec<CachedOp>,
}

#[derive(Clone)]
struct PendingSearch {
    query: String,
    sig: (usize, usize),
    token: Arc<()>,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
struct TabPdfCache {
    page_key: Option<PageCacheKey>,
    page: Option<Arc<BuiltPage>>,
    search_query: String,
    search_sig: (usize, usize),
    search_pages: Arc<Vec<usize>>,
    pending_search: Option<PendingSearch>,
}

fn cache_id(uid: u64) -> Id {
    Id::unique(("drin-pdf-render-cache", uid))
}

/// Drops all cached PDF galleys, triangulated meshes, and search tables for a tab,
/// cancelling any in-flight background search job.
pub(super) fn release_cached(ctx: &Context, uid: u64) {
    ctx.data_mut(|d| {
        if let Some(old) = d.remove_temp::<TabPdfCache>(cache_id(uid)) {
            if let Some(pending) = old.pending_search {
                pending.cancel.store(true, Ordering::Relaxed);
            }
        }
    });
}

/// Returns `(matching_pages, searching)` for `query` (case-insensitive).
/// Eager PDFs scan immediately; lazy multi-page PDFs search off the UI thread with instant
/// cancellation on newer keystrokes or tab close so typing in `Search PDF...` never stalls UI.
pub(super) fn matching_pages(ctx: &Context, uid: u64, doc: &PdfDocument, query: &str) -> (Arc<Vec<usize>>, bool) {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        ctx.data_mut(|d| {
            if let Some(entry) = d.get_temp_mut_or_default::<TabPdfCache>(cache_id(uid)).pending_search.take() {
                entry.cancel.store(true, Ordering::Relaxed);
            }
        });
        return (Arc::default(), false);
    }
    let sig = (
        doc.pages.len(),
        doc.pages
            .iter()
            .map(|p| p.overlays.len())
            .sum::<usize>()
            .wrapping_mul(31)
            .wrapping_add(doc.max_obj_num as usize),
    );
    enum Lookup {
        Hit(Arc<Vec<usize>>),
        InFlight(Arc<Vec<usize>>),
        Miss,
    }
    let lookup = ctx.data(|d| {
        let Some(c) = d.get_temp::<TabPdfCache>(cache_id(uid)) else { return Lookup::Miss };
        if c.search_sig == sig && c.search_query == q {
            return Lookup::Hit(Arc::clone(&c.search_pages));
        }
        if c.pending_search.as_ref().is_some_and(|p| p.sig == sig && p.query == q) {
            return Lookup::InFlight(Arc::clone(&c.search_pages));
        }
        Lookup::Miss
    });
    match lookup {
        Lookup::Hit(pages) => return (pages, false),
        Lookup::InFlight(prev) => return (prev, true),
        Lookup::Miss => {}
    }

    if !doc.is_lazy() {
        let matches = Arc::new(doc.search_pages(&q));
        ctx.data_mut(|d| {
            let entry = d.get_temp_mut_or_default::<TabPdfCache>(cache_id(uid));
            if let Some(p) = entry.pending_search.take() {
                p.cancel.store(true, Ordering::Relaxed);
            }
            entry.search_query = q;
            entry.search_sig = sig;
            entry.search_pages = Arc::clone(&matches);
        });
        return (matches, false);
    }

    let token = Arc::new(());
    let cancel = Arc::new(AtomicBool::new(false));
    ctx.data_mut(|d| {
        let entry = d.get_temp_mut_or_default::<TabPdfCache>(cache_id(uid));
        if let Some(old) = entry.pending_search.take() {
            old.cancel.store(true, Ordering::Relaxed);
        }
        entry.pending_search =
            Some(PendingSearch { query: q.clone(), sig, token: Arc::clone(&token), cancel: Arc::clone(&cancel) });
    });

    let snapshot = doc.search_snapshot();
    let worker_ctx = ctx.clone();
    let worker_q = q.clone();
    let worker_token = Arc::clone(&token);
    let worker_cancel = Arc::clone(&cancel);
    let spawned = std::thread::Builder::new().name("drin-pdf-search".into()).spawn(move || {
        let Some(found) = snapshot.search(&worker_q, &worker_cancel) else { return };
        let matches = Arc::new(found);
        let mut installed = false;
        worker_ctx.data_mut(|d| {
            let raw = egui::util::id_type_map::RawKey::new::<TabPdfCache>(cache_id(uid));
            if let Some(entry) = d.get_temp_raw_mut(raw).and_then(|v| v.downcast_mut::<TabPdfCache>()) {
                if entry.pending_search.as_ref().is_some_and(|p| Arc::ptr_eq(&p.token, &worker_token)) {
                    entry.pending_search = None;
                    entry.search_query = worker_q;
                    entry.search_sig = sig;
                    entry.search_pages = matches;
                    installed = true;
                }
            }
        });
        if installed {
            worker_ctx.request_repaint();
        }
    });
    if spawned.is_err() {
        // Thread-spawn fallback: run synchronously so search still works under OS thread caps.
        let matches = Arc::new(doc.search_pages(&q));
        ctx.data_mut(|d| {
            let entry = d.get_temp_mut_or_default::<TabPdfCache>(cache_id(uid));
            entry.pending_search = None;
            entry.search_query = q;
            entry.search_sig = sig;
            entry.search_pages = Arc::clone(&matches);
        });
        return (matches, false);
    }
    (Arc::default(), true)
}

/// Returns a cached pre-laid-out & pre-triangulated display list for `page` in page-local
/// scaled pixel coordinates (origin `(0, 0)`), rebuilding only on page/zoom/rotation/atlas/DPI changes.
pub(super) fn get_or_build_page(
    ui: &Ui,
    uid: u64,
    page_idx: usize,
    page: &PdfPage,
    scale: f32,
    painter: &Painter,
) -> Arc<BuiltPage> {
    let ctx = ui.ctx();
    let key = PageCacheKey {
        page_idx,
        scale_bits: scale.to_bits(),
        ppp_bits: ctx.pixels_per_point().to_bits(),
        atlas_key: crate::theme::font_atlas_key(ui),
        rotation: page.rotation,
        ops_ptr: Arc::as_ptr(&page.ops) as usize,
        ops_len: page.ops.len(),
    };
    if let Some(hit) = ctx.data(|d| {
        d.get_temp::<TabPdfCache>(cache_id(uid))
            .filter(|c| c.page_key == Some(key))
            .and_then(|c| c.page.as_ref().map(Arc::clone))
    }) {
        return hit;
    }

    let built = Arc::new(build_page(page, scale, painter));
    ctx.data_mut(|d| {
        let entry = d.get_temp_mut_or_default::<TabPdfCache>(cache_id(uid));
        entry.page_key = Some(key);
        entry.page = Some(Arc::clone(&built));
    });
    built
}

impl BuiltPage {
    /// Paints this cached display list at `page_origin`, skipping any op outside `clip_rect`.
    /// Returns `true` if any visible image is still decoding on a background worker thread.
    pub(super) fn paint(
        &self,
        painter: &Painter,
        uid: u64,
        doc: &PdfDocument,
        page_origin: Pos2,
        clip_rect: Rect,
        search_q: &str,
    ) -> bool {
        let ctx = painter.ctx();
        let off = page_origin.to_vec2();
        let mut active_clip = clip_rect;
        let mut active_painter = painter.clone();
        let mut any_pending = false;
        for op in &self.ops {
            match op {
                CachedOp::SetClip(rel_c) => {
                    active_clip = match rel_c {
                        Some(rc) => clip_rect.intersect(rc.translate(off)),
                        None => clip_rect,
                    };
                    active_painter =
                        if active_clip == clip_rect { painter.clone() } else { painter.with_clip_rect(active_clip) };
                }
                CachedOp::Rect { rel_rect, fill, stroke } => {
                    let r = rel_rect.translate(off);
                    if !active_clip.is_positive() || !active_clip.intersects(r) {
                        continue;
                    }
                    if let Some(col) = *fill {
                        active_painter.rect_filled(r, 0.0, col);
                    }
                    if let Some((lw, col)) = *stroke {
                        active_painter.rect_stroke(r, 0.0, Stroke::new(lw, col), egui::StrokeKind::Inside);
                    }
                }
                CachedOp::PolylineFill { rel_verts, indices, color, rel_bounds } => {
                    if !active_clip.is_positive() || !active_clip.intersects(rel_bounds.translate(off)) {
                        continue;
                    }
                    let mut mesh = Mesh::default();
                    mesh.vertices.reserve(rel_verts.len());
                    for &p in rel_verts {
                        mesh.vertices.push(egui::epaint::Vertex {
                            pos: p + off,
                            uv: egui::epaint::WHITE_UV,
                            color: *color,
                        });
                    }
                    mesh.indices.extend_from_slice(indices);
                    active_painter.add(egui::Shape::mesh(mesh));
                }
                CachedOp::PolylineStroke { rel_pts, closed, stroke, rel_bounds } => {
                    if !active_clip.is_positive() || !active_clip.intersects(rel_bounds.translate(off)) {
                        continue;
                    }
                    let pts: Vec<Pos2> = rel_pts.iter().map(|&p| p + off).collect();
                    if *closed {
                        active_painter.add(egui::Shape::closed_line(pts, *stroke));
                    } else {
                        active_painter.add(egui::Shape::line(pts, *stroke));
                    }
                }
                CachedOp::Image { image_id, rel_quad, rel_bounds, alpha } => {
                    let bounds = rel_bounds.translate(off);
                    if !active_clip.is_positive() || !active_clip.intersects(bounds) {
                        continue;
                    }
                    if let Some(asset) = doc.find_image(image_id) {
                        match super::image_cache::get_or_load_pdf(ctx, uid, image_id, &asset.payload) {
                            super::image_cache::PdfImageStatus::Ready(tex) => {
                                let tint = Color32::from_rgba_unmultiplied(255, 255, 255, *alpha);
                                let [tl, tr, br, bl] =
                                    [rel_quad[0] + off, rel_quad[1] + off, rel_quad[2] + off, rel_quad[3] + off];
                                let is_upright = tl.x < tr.x
                                    && tl.y < bl.y
                                    && (tl.y - tr.y).abs() < 0.05
                                    && (bl.y - br.y).abs() < 0.05
                                    && (tl.x - bl.x).abs() < 0.05
                                    && (tr.x - br.x).abs() < 0.05;
                                if is_upright {
                                    active_painter.image(
                                        tex.id(),
                                        Rect::from_min_max(tl, br),
                                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                        tint,
                                    );
                                } else {
                                    let mut mesh = Mesh::with_texture(tex.id());
                                    mesh.vertices.extend_from_slice(&[
                                        egui::epaint::Vertex { pos: tl, uv: pos2(0.0, 0.0), color: tint },
                                        egui::epaint::Vertex { pos: tr, uv: pos2(1.0, 0.0), color: tint },
                                        egui::epaint::Vertex { pos: br, uv: pos2(1.0, 1.0), color: tint },
                                        egui::epaint::Vertex { pos: bl, uv: pos2(0.0, 1.0), color: tint },
                                    ]);
                                    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                                    active_painter.add(egui::Shape::mesh(mesh));
                                }
                            }
                            super::image_cache::PdfImageStatus::Loading => {
                                any_pending = true;
                            }
                            super::image_cache::PdfImageStatus::Failed => {}
                        }
                    }
                }
                CachedOp::ImageMesh { image_id, rel_verts, uvs, indices, rel_bounds, alpha } => {
                    let bounds = rel_bounds.translate(off);
                    if !active_clip.is_positive() || !active_clip.intersects(bounds) {
                        continue;
                    }
                    if let Some(asset) = doc.find_image(image_id) {
                        match super::image_cache::get_or_load_pdf(ctx, uid, image_id, &asset.payload) {
                            super::image_cache::PdfImageStatus::Ready(tex) => {
                                let tint = Color32::from_rgba_unmultiplied(255, 255, 255, *alpha);
                                let mut mesh = Mesh::with_texture(tex.id());
                                mesh.vertices.reserve(rel_verts.len());
                                for (&p, &uv) in rel_verts.iter().zip(uvs.iter()) {
                                    mesh.vertices.push(egui::epaint::Vertex { pos: p + off, uv, color: tint });
                                }
                                mesh.indices.extend_from_slice(indices);
                                active_painter.add(egui::Shape::mesh(mesh));
                            }
                            super::image_cache::PdfImageStatus::Loading => {
                                any_pending = true;
                            }
                            super::image_cache::PdfImageStatus::Failed => {}
                        }
                    }
                }
                CachedOp::Text { rel_origin, rel_bounds, screen_angle, bold_dx, color, galley, text_lower } => {
                    let bounds = rel_bounds.translate(off);
                    if !active_clip.is_positive() || !active_clip.intersects(bounds) {
                        continue;
                    }
                    if !search_q.is_empty() && text_lower.contains(search_q) {
                        active_painter.rect_filled(bounds, 2.0, Color32::from_rgba_unmultiplied(255, 230, 80, 130));
                    }
                    let origin = page_origin + *rel_origin;
                    if screen_angle.abs() > 0.01 {
                        let shape =
                            egui::epaint::TextShape::new(origin, Arc::clone(galley), *color).with_angle(*screen_angle);
                        active_painter.add(egui::Shape::Text(shape));
                    } else {
                        if *bold_dx > 0.0 {
                            active_painter.galley(origin + vec2(*bold_dx, 0.0), Arc::clone(galley), *color);
                        }
                        active_painter.galley(origin, Arc::clone(galley), *color);
                    }
                }
            }
        }
        any_pending
    }
}

fn build_page(page: &PdfPage, scale: f32, painter: &Painter) -> BuiltPage {
    let origin_rect = Rect::from_min_size(Pos2::ZERO, vec2(page.width_pt() * scale, page.height_pt() * scale));
    let map_pt = |px: f32, py: f32| -> Pos2 { super::pdf_view::pdf_to_screen(page, origin_rect, scale, px, py) };
    let rot_rad = (page.rotation.rem_euclid(360) as f32).to_radians();

    let mut ops = Vec::with_capacity(page.ops.len());
    // Calibrate a uniform font-size scale per `(font_size_half_pt, style)` bucket so narrow
    // PDF book fonts (e.g. Garamond vs Inter) render at one consistent visual height across
    // short and long words alike without over-shrinking uppercase acronyms or end-of-line words.
    let bucket_scales = calibrate_font_scales(page, scale, painter);
    let next_same_line = compute_next_same_line_x(page, origin_rect, scale, rot_rad);
    let mut last_text: Option<(f32, f32, f32, &str)> = None;

    for (op_idx, op) in page.ops.iter().enumerate() {
        match op {
            PdfDrawOp::Rect { rect, fill, stroke, line_width } => {
                let r = super::pdf_view::pdf_rect_to_screen(page, origin_rect, scale, *rect);
                let fill_col = fill.map(|[r, g, b, a]| Color32::from_rgba_unmultiplied(r, g, b, a));
                let stroke_col = stroke.map(|[r, g, b, a]| {
                    ((*line_width * scale).clamp(0.5, 8.0), Color32::from_rgba_unmultiplied(r, g, b, a))
                });
                ops.push(CachedOp::Rect { rel_rect: r, fill: fill_col, stroke: stroke_col });
            }
            PdfDrawOp::Polyline { points, closed, fill, stroke, line_width } => {
                let mut rel_pts: Vec<Pos2> = points.iter().map(|pt| map_pt(pt[0], pt[1])).collect();
                if rel_pts.len() < 2 {
                    continue;
                }
                let lw = (*line_width * scale).clamp(0.5, 8.0);
                let mut rel_bounds = points_bounds(&rel_pts);
                if let Some([cr, cg, cb, ca]) = *fill {
                    if rel_pts.len() >= 3 {
                        // Prevent sub-pixel hairline filled arrow shafts / divider bars from dropping between pixel centers.
                        if rel_bounds.width() < 1.0 && rel_bounds.height() >= 2.0 {
                            let cx = rel_bounds.center().x;
                            for p in &mut rel_pts {
                                p.x = if p.x <= cx { cx - 0.5 } else { cx + 0.5 };
                            }
                            rel_bounds = points_bounds(&rel_pts);
                        } else if rel_bounds.height() < 1.0 && rel_bounds.width() >= 2.0 {
                            let cy = rel_bounds.center().y;
                            for p in &mut rel_pts {
                                p.y = if p.y <= cy { cy - 0.5 } else { cy + 0.5 };
                            }
                            rel_bounds = points_bounds(&rel_pts);
                        }
                        if let Some((verts, indices)) = triangulate_polygon(&rel_pts) {
                            ops.push(CachedOp::PolylineFill {
                                rel_verts: verts,
                                indices,
                                color: Color32::from_rgba_unmultiplied(cr, cg, cb, ca),
                                rel_bounds: rel_bounds.expand(lw),
                            });
                        }
                    }
                }
                if let Some([cr, cg, cb, ca]) = *stroke {
                    ops.push(CachedOp::PolylineStroke {
                        rel_pts,
                        closed: *closed,
                        stroke: Stroke::new(lw, Color32::from_rgba_unmultiplied(cr, cg, cb, ca)),
                        rel_bounds: rel_bounds.expand(lw),
                    });
                }
            }
            PdfDrawOp::CompoundPath { subpaths, even_odd, fill, stroke, line_width } => {
                let mapped: Vec<Vec<Pos2>> = subpaths
                    .iter()
                    .filter(|sp| sp.len() >= 2)
                    .map(|sp| sp.iter().map(|pt| map_pt(pt[0], pt[1])).collect())
                    .collect();
                if mapped.is_empty() {
                    continue;
                }
                let lw = (*line_width * scale).clamp(0.5, 8.0);
                let mut rel_bounds = Rect::NOTHING;
                for sp in &mapped {
                    rel_bounds = rel_bounds.union(points_bounds(sp));
                }
                let rel_bounds = rel_bounds.expand(lw);
                if let Some([cr, cg, cb, ca]) = *fill {
                    if let Some((verts, indices)) = triangulate_compound_path(&mapped, *even_odd, true) {
                        ops.push(CachedOp::PolylineFill {
                            rel_verts: verts,
                            indices,
                            color: Color32::from_rgba_unmultiplied(cr, cg, cb, ca),
                            rel_bounds,
                        });
                    }
                }
                if let Some([cr, cg, cb, ca]) = *stroke {
                    let st = Stroke::new(lw, Color32::from_rgba_unmultiplied(cr, cg, cb, ca));
                    for sp in mapped {
                        if sp.len() >= 2 {
                            ops.push(CachedOp::PolylineStroke { rel_pts: sp, closed: true, stroke: st, rel_bounds });
                        }
                    }
                }
            }
            PdfDrawOp::Image { image_id, quad, alpha, clip_mask, .. } => {
                let rel_quad = [
                    map_pt(quad[0][0], quad[0][1]),
                    map_pt(quad[1][0], quad[1][1]),
                    map_pt(quad[2][0], quad[2][1]),
                    map_pt(quad[3][0], quad[3][1]),
                ];
                let rel_bounds = points_bounds(&rel_quad);
                if let Some((mask_sps, even_odd)) = clip_mask {
                    let mapped: Vec<Vec<Pos2>> = mask_sps
                        .iter()
                        .filter(|sp| sp.len() >= 3)
                        .map(|sp| sp.iter().map(|pt| map_pt(pt[0], pt[1])).collect())
                        .collect();
                    let du = rel_quad[1] - rel_quad[0];
                    let dv = rel_quad[3] - rel_quad[0];
                    let det = du.x * dv.y - du.y * dv.x;
                    if det.abs() > 1e-4 {
                        if let Some((verts, indices)) = triangulate_compound_path(&mapped, *even_odd, false) {
                            let inv = 1.0 / det;
                            let uvs: Vec<Pos2> = verts
                                .iter()
                                .map(|&p| {
                                    let d = p - rel_quad[0];
                                    let u = ((d.x * dv.y - d.y * dv.x) * inv).clamp(0.0, 1.0);
                                    let v = ((du.x * d.y - du.y * d.x) * inv).clamp(0.0, 1.0);
                                    pos2(u, v)
                                })
                                .collect();
                            let mb = points_bounds(&verts);
                            ops.push(CachedOp::ImageMesh {
                                image_id: image_id.clone(),
                                rel_verts: verts,
                                uvs,
                                indices,
                                rel_bounds: mb,
                                alpha: *alpha,
                            });
                            continue;
                        }
                    }
                }
                ops.push(CachedOp::Image { image_id: image_id.clone(), rel_quad, rel_bounds, alpha: *alpha });
            }
            PdfDrawOp::SetClip(clip) => {
                let rel_c = clip.map(|r| super::pdf_view::pdf_rect_to_screen(page, origin_rect, scale, r));
                ops.push(CachedOp::SetClip(rel_c));
            }
            PdfDrawOp::Text { x, y, font_size, advance, angle, style, color, invisible, text } => {
                if *invisible || color[3] == 0 || text.trim().is_empty() {
                    continue;
                }
                let sp = map_pt(*x, *y);
                let sz = (*font_size * scale).clamp(4.5, 96.0);
                let pdf_adv_px = (*advance * scale).max(0.0);
                let fam = match style {
                    PdfFontStyle::Mono => FontFamily::Monospace,
                    _ => FontFamily::Proportional,
                };
                let col = Color32::from_rgba_unmultiplied(color[0], color[1], color[2], color[3]);
                let screen_angle = -*angle + rot_rad;
                let rotated = screen_angle.abs() > 0.01 && (screen_angle.abs() - std::f32::consts::TAU).abs() > 0.01;

                let bucket_scale = bucket_scales.get(&(sz_bucket(*font_size), *style)).copied().unwrap_or(1.0);
                let mut eff_sz = (sz * bucket_scale).max(4.5);
                let mut galley = painter.layout_no_wrap(text.clone(), FontId::new(eff_sz, fam.clone()), col);
                let bold_pad = if matches!(style, PdfFontStyle::Bold | PdfFontStyle::BoldItalic) {
                    (eff_sz * 0.032).clamp(0.4, 1.0)
                } else {
                    0.0
                };
                if !rotated && pdf_adv_px > 1.5 {
                    let min_gap = (eff_sz * 0.18).max(2.0) + bold_pad;
                    let max_w = if let Some(nx) = next_same_line.get(op_idx).copied().flatten() {
                        let span = nx - sp.x;
                        if span < pdf_adv_px + sz * 1.4 {
                            (span - min_gap).max(pdf_adv_px * 0.85)
                        } else {
                            pdf_adv_px * 1.15
                        }
                    } else {
                        pdf_adv_px * 1.15
                    };
                    if galley.size().x > max_w.max(2.0) {
                        eff_sz = (eff_sz * (max_w / galley.size().x)).max(sz * 0.65).max(4.5);
                        galley = painter.layout_no_wrap(text.clone(), FontId::new(eff_sz, fam), col);
                    }
                }
                let gsize = galley.size();
                let baseline_y = galley_baseline_y(&galley, eff_sz);

                if rotated {
                    let (sin_a, cos_a) = screen_angle.sin_cos();
                    let origin = vec2(sp.x + baseline_y * sin_a, sp.y - baseline_y * cos_a);
                    let diag = gsize.x.hypot(gsize.y);
                    let rel_bounds = Rect::from_center_size(pos2(origin.x, origin.y), vec2(diag * 2.0, diag * 2.0));
                    ops.push(CachedOp::Text {
                        rel_origin: origin,
                        rel_bounds,
                        screen_angle,
                        bold_dx: 0.0,
                        color: col,
                        galley,
                        text_lower: text.to_ascii_lowercase(),
                    });
                    last_text = None;
                } else {
                    let mut draw_x = sp.x;
                    if let Some((prev_y, prev_pdf_x, prev_drawn_end, prev_text)) = last_text {
                        let same_line = (sp.y - prev_y).abs() < eff_sz * 0.25;
                        let same_overprint = (sp.x - prev_pdf_x).abs() < 1.5 && text.as_str() == prev_text;
                        if same_line && !same_overprint && sp.x > prev_pdf_x + 0.5 && draw_x < prev_drawn_end {
                            // Tiny local anti-overlap guard without cascading rightward drift across the line.
                            draw_x = draw_x.max(prev_drawn_end.min(sp.x + eff_sz * 0.18));
                        }
                    }
                    let origin = vec2(draw_x, sp.y - baseline_y);
                    let rel_bounds = Rect::from_min_size(pos2(origin.x, origin.y), gsize);
                    let bold_dx = if matches!(style, PdfFontStyle::Bold | PdfFontStyle::BoldItalic) {
                        (eff_sz * 0.032).clamp(0.4, 1.0)
                    } else {
                        0.0
                    };
                    ops.push(CachedOp::Text {
                        rel_origin: origin,
                        rel_bounds,
                        screen_angle: 0.0,
                        bold_dx,
                        color: col,
                        galley,
                        text_lower: text.to_ascii_lowercase(),
                    });
                    last_text = Some((sp.y, sp.x, draw_x + gsize.x, text.as_str()));
                }
            }
        }
    }

    BuiltPage { ops }
}

fn galley_baseline_y(galley: &Galley, eff_sz: f32) -> f32 {
    galley.rows.first().and_then(|r| r.glyphs.first()).map_or(galley.size().y - eff_sz * 0.22, |g| g.pos.y)
}

/// For each horizontal text op on the page, finds the screen X coordinate of the closest
/// subsequent text run on the same baseline (`|dy| < sz * 0.28`, `dx > 1.5`), so narrow-font
/// words shrink ONLY when they would actually encroach on their neighbor.
fn compute_next_same_line_x(page: &PdfPage, origin_rect: Rect, scale: f32, rot_rad: f32) -> Vec<Option<f32>> {
    let mut entries: Vec<(usize, f32, f32, f32)> = Vec::new();
    for (idx, op) in page.ops.iter().enumerate() {
        let PdfDrawOp::Text { x, y, font_size, angle, color, invisible, text, .. } = op else { continue };
        if *invisible || color[3] == 0 || text.trim().is_empty() {
            continue;
        }
        let screen_angle = -*angle + rot_rad;
        if screen_angle.abs() > 0.01 && (screen_angle.abs() - std::f32::consts::TAU).abs() > 0.01 {
            continue;
        }
        let sp = super::pdf_view::pdf_to_screen(page, origin_rect, scale, *x, *y);
        let sz = (*font_size * scale).clamp(4.5, 96.0);
        entries.push((idx, sp.y, sp.x, sz));
    }
    let mut next_x = vec![None; page.ops.len()];
    if entries.len() < 2 {
        return next_x;
    }
    entries.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
    let mut i = 0usize;
    while i < entries.len() {
        let (_, base_y, _, base_sz) = entries[i];
        let mut j = i + 1;
        let mut max_sz = base_sz;
        while j < entries.len() && (entries[j].1 - base_y).abs() < entries[j].3.max(max_sz) * 0.28 {
            max_sz = max_sz.max(entries[j].3);
            j += 1;
        }
        let line = &mut entries[i..j];
        line.sort_by(|a, b| a.2.total_cmp(&b.2));
        for k in 0..line.len() {
            let (op_i, _, x_i, _) = line[k];
            for &(_, _, x_n, _) in &line[k + 1..] {
                if x_n > x_i + 1.5 {
                    next_x[op_i] = Some(x_n);
                    break;
                }
            }
        }
        i = j;
    }
    next_x
}

fn sz_bucket(font_size: f32) -> i32 {
    (font_size * 2.0).round() as i32
}

fn calibrate_font_scales(
    page: &PdfPage,
    scale: f32,
    painter: &Painter,
) -> std::collections::HashMap<(i32, PdfFontStyle), f32> {
    let mut samples: std::collections::HashMap<(i32, PdfFontStyle), Vec<f32>> = std::collections::HashMap::new();
    for op in page.ops.iter() {
        let PdfDrawOp::Text { font_size, advance, angle, style, invisible, text, .. } = op else { continue };
        if *invisible || angle.abs() > 0.01 {
            continue;
        }
        let trimmed = text.trim();
        if trimmed.chars().count() < 4 {
            continue;
        }
        let key = (sz_bucket(*font_size), *style);
        let list = samples.entry(key).or_default();
        if list.len() >= 48 {
            continue;
        }
        let sz = (*font_size * scale).clamp(4.5, 96.0);
        let pdf_adv_px = *advance * scale;
        if pdf_adv_px < 8.0 {
            continue;
        }
        let fam = match style {
            PdfFontStyle::Mono => FontFamily::Monospace,
            _ => FontFamily::Proportional,
        };
        let w = painter.layout_no_wrap(trimmed.to_owned(), FontId::new(sz, fam), Color32::BLACK).size().x;
        if w > 1.0 {
            list.push((pdf_adv_px / w).clamp(0.72, 1.05));
        }
    }
    let mut out = std::collections::HashMap::with_capacity(samples.len());
    for (key, mut ratios) in samples {
        if ratios.len() < 3 {
            continue;
        }
        ratios.sort_by(f32::total_cmp);
        // 25th percentile gives a single crisp, natural book-font height across body paragraphs
        // while keeping uppercase acronyms (`HCO3-`, `H2CO3`) snug next to their subscripts.
        let r = ratios[(ratios.len() * 25) / 100];
        if r < 0.98 {
            out.insert(key, r.clamp(0.78, 1.0));
        }
    }
    out
}

fn points_bounds(pts: &[Pos2]) -> Rect {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &p in pts {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    Rect::from_min_max(pos2(min_x, min_y), pos2(max_x, max_y))
}

/// Triangulates a simple (possibly concave) polygon via ear-clipping.
fn triangulate_polygon(pts: &[Pos2]) -> Option<(Vec<Pos2>, Vec<u32>)> {
    let mut ring: Vec<Pos2> = Vec::with_capacity(pts.len());
    for &p in pts {
        if ring.last().is_none_or(|&prev| (prev - p).length_sq() > 1e-4) {
            ring.push(p);
        }
    }
    if ring.len() >= 2 && (ring[0] - ring[ring.len() - 1]).length_sq() <= 1e-4 {
        ring.pop();
    }
    if ring.len() < 3 {
        return None;
    }
    if ring.len() == 3 {
        return Some((ring, vec![0, 1, 2]));
    }
    if ring.len() > 256 {
        let mut indices = Vec::with_capacity((ring.len() - 2) * 3);
        for i in 1..ring.len() - 1 {
            indices.extend_from_slice(&[0, i as u32, (i + 1) as u32]);
        }
        return Some((ring, indices));
    }

    let area2: f32 = (0..ring.len())
        .map(|i| {
            let a = ring[i];
            let b = ring[(i + 1) % ring.len()];
            a.x * b.y - b.x * a.y
        })
        .sum();
    if area2.abs() < 1e-3 {
        return None;
    }
    let ccw = area2 > 0.0;

    let mut idx: Vec<usize> = (0..ring.len()).collect();
    let mut indices = Vec::with_capacity((ring.len() - 2) * 3);

    let cross = |a: Pos2, b: Pos2, c: Pos2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    let in_tri = |p: Pos2, a: Pos2, b: Pos2, c: Pos2| {
        let c1 = cross(a, b, p);
        let c2 = cross(b, c, p);
        let c3 = cross(c, a, p);
        if ccw {
            c1 >= -1e-4 && c2 >= -1e-4 && c3 >= -1e-4
        } else {
            c1 <= 1e-4 && c2 <= 1e-4 && c3 <= 1e-4
        }
    };

    let mut guard = idx.len() * idx.len();
    while idx.len() > 3 && guard > 0 {
        guard -= 1;
        let mut clipped = false;
        let n = idx.len();
        for i in 0..n {
            let prev = idx[(i + n - 1) % n];
            let curr = idx[i];
            let next = idx[(i + 1) % n];
            let (a, b, c) = (ring[prev], ring[curr], ring[next]);
            let cr = cross(a, b, c);
            let convex = if ccw { cr > 1e-4 } else { cr < -1e-4 };
            if !convex {
                continue;
            }
            let any_inside =
                idx.iter().copied().any(|k| k != prev && k != curr && k != next && in_tri(ring[k], a, b, c));
            if !any_inside {
                indices.extend_from_slice(&[prev as u32, curr as u32, next as u32]);
                idx.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            break;
        }
    }
    if idx.len() == 3 {
        indices.extend_from_slice(&[idx[0] as u32, idx[1] as u32, idx[2] as u32]);
    }
    if indices.is_empty() {
        for i in 1..ring.len() - 1 {
            indices.extend_from_slice(&[0, i as u32, (i + 1) as u32]);
        }
    }
    Some((ring, indices))
}

/// Exact planar Y-slab trapezoidation for compound PDF paths (multiple subpaths, holes,
/// self-intersecting corners, and both non-zero winding `f` and even-odd `f*` fill rules).
fn triangulate_compound_path(
    subpaths: &[Vec<Pos2>],
    even_odd: bool,
    snap_hairlines: bool,
) -> Option<(Vec<Pos2>, Vec<u32>)> {
    #[derive(Clone, Copy)]
    struct Edge {
        y0: f32,
        y1: f32,
        x0: f32,
        dx_dy: f32,
        dir: i32,
    }
    impl Edge {
        #[inline]
        fn x_at(self, y: f32) -> f32 {
            self.x0 + (y - self.y0) * self.dx_dy
        }
    }

    let mut edges: Vec<Edge> = Vec::new();
    for sp in subpaths {
        if sp.len() < 3 {
            continue;
        }
        for i in 0..sp.len() {
            if edges.len() >= 4096 {
                break;
            }
            let p0 = sp[i];
            let p1 = sp[(i + 1) % sp.len()];
            let dy = p1.y - p0.y;
            if dy.abs() < 1e-5 {
                continue;
            }
            if p0.y < p1.y {
                edges.push(Edge { y0: p0.y, y1: p1.y, x0: p0.x, dx_dy: (p1.x - p0.x) / dy, dir: 1 });
            } else {
                edges.push(Edge { y0: p1.y, y1: p0.y, x0: p1.x, dx_dy: (p0.x - p1.x) / -dy, dir: -1 });
            }
        }
    }
    if edges.len() < 2 {
        return None;
    }

    let mut ys: Vec<f32> = Vec::with_capacity(edges.len() * 2);
    for e in &edges {
        ys.push(e.y0);
        ys.push(e.y1);
    }
    // Split slabs at exact edge-edge crossings so self-intersecting contours (e.g. PowerPoint miter frames) stay exact.
    if edges.len() <= 256 {
        for i in 0..edges.len() {
            let a = edges[i];
            for b in &edges[i + 1..] {
                let lo = a.y0.max(b.y0);
                let hi = a.y1.min(b.y1);
                if hi - lo <= 1e-4 {
                    continue;
                }
                let denom = a.dx_dy - b.dx_dy;
                if denom.abs() <= 1e-6 {
                    continue;
                }
                let y = ((b.x0 - b.y0 * b.dx_dy) - (a.x0 - a.y0 * a.dx_dy)) / denom;
                if y > lo + 1e-4 && y < hi - 1e-4 && ys.len() < 4096 {
                    ys.push(y);
                }
            }
        }
    }
    ys.sort_by(f32::total_cmp);
    let mut uniq_ys: Vec<f32> = Vec::with_capacity(ys.len().min(2048));
    for y in ys {
        if uniq_ys.last().is_none_or(|&prev| y - prev > 1e-4) {
            uniq_ys.push(y);
            if uniq_ys.len() >= 2048 {
                break;
            }
        }
    }
    if uniq_ys.len() < 2 {
        return None;
    }

    let mut verts: Vec<Pos2> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut active: Vec<(f32, f32, f32, i32)> = Vec::new();

    for slab in uniq_ys.windows(2) {
        let (y0, y1) = (slab[0], slab[1]);
        let ym = 0.5 * (y0 + y1);
        active.clear();
        for &e in &edges {
            if e.y0 <= ym && ym < e.y1 {
                active.push((e.x_at(ym), e.x_at(y0), e.x_at(y1), e.dir));
            }
        }
        if active.len() < 2 {
            continue;
        }
        active.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| (a.1 + a.2).total_cmp(&(b.1 + b.2))));

        let mut winding = 0i32;
        let mut inside = false;
        let mut start = (0.0f32, 0.0f32);
        for &(_, xt, xb, dir) in &active {
            winding += dir;
            let now_inside = if even_odd { winding & 1 != 0 } else { winding != 0 };
            if !inside && now_inside {
                start = (xt, xb);
            } else if inside && !now_inside {
                let mut tl = start.0.min(xt);
                let mut tr = start.0.max(xt);
                let mut bl = start.1.min(xb);
                let mut br = start.1.max(xb);
                let mut sy0 = y0;
                let mut sy1 = y1;
                // Snap sub-pixel hairline horizontal/vertical border strips to >= 1.0 px so center-sampled
                // rasterizers never drop thin compound frame edges between pixel centers.
                if (tr - tl).max(br - bl) > 1e-4 && verts.len() + 4 <= 65_536 {
                    if snap_hairlines {
                        if sy1 - sy0 < 1.0 && (tr - tl).min(br - bl) >= 2.0 {
                            let cy = 0.5 * (sy0 + sy1);
                            sy0 = cy - 0.5;
                            sy1 = cy + 0.5;
                        }
                        if (tr - tl) < 1.0 && (br - bl) < 1.0 && (sy1 - sy0) >= 2.0 {
                            let cxt = 0.5 * (tl + tr);
                            let cxb = 0.5 * (bl + br);
                            tl = cxt - 0.5;
                            tr = cxt + 0.5;
                            bl = cxb - 0.5;
                            br = cxb + 0.5;
                        }
                    }
                    let base = verts.len() as u32;
                    verts.extend_from_slice(&[pos2(tl, sy0), pos2(tr, sy0), pos2(br, sy1), pos2(bl, sy1)]);
                    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                }
            }
            inside = now_inside;
        }
    }
    (!indices.is_empty()).then_some((verts, indices))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh_area(verts: &[Pos2], indices: &[u32]) -> f32 {
        indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[i0, i1, i2]| {
                let (a, b, c) = (verts[i0 as usize], verts[i1 as usize], verts[i2 as usize]);
                0.5 * ((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)).abs()
            })
            .sum()
    }

    #[test]
    fn compound_path_hollow_frame_cuts_out_interior_for_nonzero_and_evenodd() {
        // Outer 100x100 CCW box, inner 80x80 CW hole (exact area = 10000 - 6400 = 3600).
        let outer = vec![pos2(0.0, 0.0), pos2(100.0, 0.0), pos2(100.0, 100.0), pos2(0.0, 100.0)];
        let hole_cw = vec![pos2(10.0, 10.0), pos2(10.0, 90.0), pos2(90.0, 90.0), pos2(90.0, 10.0)];
        let (v_nz, i_nz) = triangulate_compound_path(&[outer.clone(), hole_cw.clone()], false, true).unwrap();
        assert!((mesh_area(&v_nz, &i_nz) - 3600.0).abs() < 1.0, "nonzero area={}", mesh_area(&v_nz, &i_nz));

        // Same-winding hole under even-odd rule also cuts out interior.
        let hole_ccw = vec![pos2(10.0, 10.0), pos2(90.0, 10.0), pos2(90.0, 90.0), pos2(10.0, 90.0)];
        let (v_eo, i_eo) = triangulate_compound_path(&[outer, hole_ccw], true, true).unwrap();
        assert!((mesh_area(&v_eo, &i_eo) - 3600.0).abs() < 1.0, "evenodd area={}", mesh_area(&v_eo, &i_eo));
    }

    #[test]
    fn compound_path_handles_powerpoint_self_intersecting_frame_corners() {
        // Reproduces exact PowerPoint/Ghostscript 8-vertex inner miter frame from Stress Cellulare p.8.
        let outer = vec![pos2(0.0, 0.0), pos2(0.0, 100.0), pos2(100.0, 100.0), pos2(100.0, 0.0)];
        let inner = vec![
            pos2(98.0, 3.0),
            pos2(97.0, 2.0),
            pos2(97.0, 98.0),
            pos2(98.0, 97.0),
            pos2(2.0, 97.0),
            pos2(3.0, 98.0),
            pos2(3.0, 2.0),
            pos2(2.0, 3.0),
        ];
        let (verts, indices) = triangulate_compound_path(&[outer, inner], false, true).unwrap();
        let area = mesh_area(&verts, &indices);
        // Hollow 2-3px border around 100x100 square is ~1000-1200 px^2, nowhere near 10000 px^2 solid!
        assert!(area > 500.0 && area < 1500.0, "expected hollow border area, got {area}");
    }
}
