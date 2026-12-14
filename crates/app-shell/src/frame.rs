//! Running one frame of a window: input → UI → platform output → paint.

use crate::{pixels, window::OsWindow, Host, Request, ShellError};
use egui::ViewportId;
use softrender::BufferMutRef;
use std::{num::NonZeroU32, time::Instant};

/// egui requires every texture delta to be acknowledged before it is dropped. Clear even on a
/// surface error or unwind so a second panic cannot mask the original failure.
struct TextureDeltaGuard(egui::TexturesDelta);

impl Drop for TextureDeltaGuard {
    fn drop(&mut self) {
        self.0.clear();
    }
}

/// Runs the UI once and paints it. Returns what the host asked for after the frame.
pub fn run_frame(win: &mut OsWindow, host: &mut dyn Host, now: Instant) -> Result<Vec<Request>, ShellError> {
    let requests = match crate::guard::guard(|| run_frame_inner(win, &mut *host, now)) {
        Ok(result) => result?,
        Err(message) => {
            host.on_panic();
            return Err(ShellError::Panic(message));
        }
    };
    #[cfg(feature = "dev-tools")]
    if std::env::var_os("DRIN_REPAINT_CAUSES").is_some() {
        let causes: Vec<String> =
            win.ctx.repaint_causes().iter().map(|c| format!("{}:{} {}", c.file, c.line, c.reason)).collect();
        eprintln!("repaint causes: {causes:?}");
    }
    if let Some(r) = win.stats.record(Instant::now(), now.elapsed()) {
        eprintln!(
            "frames: {} in 2s, avg {:.2} ms, worst {:.2} ms, events: [{}]{}",
            r.frames,
            r.avg_ms,
            r.worst_ms,
            r.events,
            if win.governor.is_throttled() { " [throttled: repaint loop without input]" } else { "" }
        );
    }
    Ok(requests)
}

fn run_frame_inner(win: &mut OsWindow, host: &mut dyn Host, now: Instant) -> Result<Vec<Request>, ShellError> {
    win.last_frame = Some(now);
    if win.first_frame || win.viewport_dirty {
        egui_winit::update_viewport_info(&mut win.info, &win.ctx, &win.window, win.first_frame);
        win.viewport_dirty = false;
    }
    #[cfg(feature = "dev-tools")]
    let announce_ready = win.first_frame && std::env::var_os("DRIN_DEV_READY").is_some();
    win.first_frame = false;
    let mut raw = win.state.take_egui_input(&win.window);
    #[cfg(target_os = "android")]
    crate::android_insets::apply(win, &mut raw);
    crate::ime::drop_idle_preedits(&mut raw.events, &mut win.composing);
    crate::clipboard::rewrite_input_events(&mut raw.events, &mut win.clipboard);
    let had_input = !raw.events.is_empty();
    win.stats.note_events(&raw.events);
    raw.viewports.insert(ViewportId::ROOT, win.info.clone());
    win.info.events.clear();

    let key = win.key;
    let mut output = win.ctx.run_ui(raw, |ui| {
        #[cfg(target_os = "android")]
        return crate::android_insets::content_ui(ui, |ui| host.ui(key, ui));
        #[cfg(not(target_os = "android"))]
        host.ui(key, ui);
    });
    let textures = TextureDeltaGuard(std::mem::take(&mut output.textures_delta));
    let mut platform_output = std::mem::take(&mut output.platform_output);
    if crate::clipboard::handle_output_commands(&mut platform_output.commands, &mut win.clipboard) {
        host.on_clipboard_error(key);
        win.ctx.request_repaint();
    }
    win.state.handle_platform_output(&win.window, platform_output);
    if let Some(cursor) = &win.drag_cursor {
        win.window.set_cursor(cursor.clone());
    }

    let mut actions = Vec::new();
    if let Some(viewport) = output.viewport_output.remove(&ViewportId::ROOT) {
        win.governor.frame_done(had_input);
        let delay = win.governor.adjust(viewport.repaint_delay);
        win.wake.request(now, crate::schedule::paced_delay(delay, now, win.last_frame));
        egui_winit::process_viewport_commands(&win.ctx, &mut win.info, viewport.commands, &win.window, &mut actions);
    }
    let capture_drag = host.drag_preview_rect(key);
    if paint(win, output, &textures.0, actions, capture_drag, now)? {
        host.on_trim_memory();
    }
    #[cfg(feature = "dev-tools")]
    if announce_ready {
        eprintln!("drin first frame presented");
    }
    Ok(host.after_frame(key, &win.ctx))
}

fn paint(
    win: &mut OsWindow,
    output: egui::FullOutput,
    textures: &egui::TexturesDelta,
    actions: Vec<egui_winit::ActionRequested>,
    capture_drag: Option<egui::Rect>,
    now: Instant,
) -> Result<bool, ShellError> {
    if win.surface.is_none() {
        win.renderer.sync_texture_deltas(textures);
        return Ok(false);
    }
    let size = win.window.inner_size();
    let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
        win.renderer.sync_texture_deltas(textures);
        win.renderer.trim_scratch();
        win.last_frame_hash = None;
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let dropped = if win.surface.take().is_some() {
            win.surface_size = None;
            win.surface_shrink.reset();
            win.compact_surface = false;
            true
        } else {
            false
        };
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let dropped = false;
        return Ok(dropped); // minimised: nothing to draw
    };
    let capped = crate::spec::bounded_surface(size.width, size.height);
    if capped != [size.width, size.height] {
        // Do not allocate a framebuffer beyond the physical pixel budget. Preserve texture updates
        // so the next accepted frame has a complete renderer state.
        win.renderer.sync_texture_deltas(textures);
        win.last_frame_hash = None;
        let _ = win.window.request_inner_size(winit::dpi::PhysicalSize::new(capped[0], capped[1]));
        return Ok(false);
    }
    let Some(surface) = &mut win.surface else {
        win.renderer.sync_texture_deltas(textures);
        return Ok(false);
    };
    let resized = win.surface_size != Some((w, h));
    if resized {
        surface.resize(w, h).map_err(|e| ShellError::Surface(e.to_string()))?;
        win.surface_size = Some((w, h));
        // Only recreate shrunken surfaces on Linux/BSD X11/Wayland; on macOS/iOS softbuffer 0.4.8's
        // CGImpl::drop does not remove its CALayer, so surface recreation would leak 15-33 MiB per shrink.
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
        win.surface_shrink.observe(now, w.get(), h.get());
        #[cfg(not(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android")))))]
        let _ = now;
        win.last_frame_hash = None;
    }
    let primitives = win.ctx.tessellate(output.shapes, output.pixels_per_point);
    #[cfg(feature = "dev-tools")]
    let wants_screenshot = actions.iter().any(|a| matches!(a, egui_winit::ActionRequested::Screenshot(_)));
    #[cfg(not(feature = "dev-tools"))]
    let wants_screenshot = false;

    let frame_hash = primitives_hash(&primitives, w.get(), h.get(), output.pixels_per_point);
    if !resized
        && textures.is_empty()
        && !wants_screenshot
        && capture_drag.is_none()
        && win.last_frame_hash == Some(frame_hash)
    {
        return Ok(false);
    }

    let mut buffer = surface.buffer_mut().map_err(|e| ShellError::Surface(e.to_string()))?;
    let (width, height) = (w.get() as usize, h.get() as usize);
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
    let already_cleared = buffer.age() == 0;
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    let already_cleared = false;
    if already_cleared {
        win.renderer.render(
            &mut BufferMutRef::new(pixels::as_byte_pixels(&mut buffer), width, height),
            &primitives,
            textures,
            output.pixels_per_point,
        );
    } else {
        win.renderer.render_cleared(
            &mut BufferMutRef::new(pixels::as_byte_pixels(&mut buffer), width, height),
            &primitives,
            textures,
            output.pixels_per_point,
        );
    }
    #[cfg(not(feature = "dev-tools"))]
    let _ = actions;
    #[cfg(feature = "dev-tools")]
    for action in actions {
        if let egui_winit::ActionRequested::Screenshot(callback) = action {
            callback.complete(std::sync::Arc::new(pixels::argb_to_image(&buffer, width, height)));
        }
    }
    if let Some(rect) = capture_drag {
        win.drag_preview = pixels::tab_preview(&buffer, width, height, rect, output.pixels_per_point);
    }
    buffer.present().map_err(|e| ShellError::Surface(e.to_string()))?;
    win.last_frame_hash = Some(frame_hash);
    Ok(false)
}

/// Fast 64-bit FNV-1a hash of the tessellated frame so identical frames (e.g. mouse movement over
/// static areas) skip CPU rasterization and buffer presentation completely.
pub(crate) fn primitives_hash(primitives: &[egui::ClippedPrimitive], w: u32, h: u32, ppp: f32) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    #[inline(always)]
    fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(PRIME);
    }
    let mut hash = OFFSET;
    mix(&mut hash, ((w as u64) << 32) | (h as u64));
    mix(&mut hash, ppp.to_bits() as u64);
    mix(&mut hash, primitives.len() as u64);
    for cp in primitives {
        mix(&mut hash, ((cp.clip_rect.min.x.to_bits() as u64) << 32) | (cp.clip_rect.min.y.to_bits() as u64));
        mix(&mut hash, ((cp.clip_rect.max.x.to_bits() as u64) << 32) | (cp.clip_rect.max.y.to_bits() as u64));
        match &cp.primitive {
            egui::epaint::Primitive::Mesh(m) => {
                let tid = match m.texture_id {
                    egui::TextureId::Managed(id) => id,
                    egui::TextureId::User(id) => id ^ 0x8000_0000_0000_0000,
                };
                mix(&mut hash, tid);
                mix(&mut hash, ((m.vertices.len() as u64) << 32) | (m.indices.len() as u64));
                for v in &m.vertices {
                    mix(&mut hash, ((v.pos.x.to_bits() as u64) << 32) | (v.pos.y.to_bits() as u64));
                    mix(&mut hash, ((v.uv.x.to_bits() as u64) << 32) | (v.uv.y.to_bits() as u64));
                    mix(&mut hash, u32::from_le_bytes(v.color.to_array()) as u64);
                }
                for chunk in m.indices.chunks(2) {
                    let lo = chunk[0] as u64;
                    let hi = chunk.get(1).copied().unwrap_or(0) as u64;
                    mix(&mut hash, (hi << 32) | lo);
                }
            }
            egui::epaint::Primitive::Callback(_) => mix(&mut hash, 0x5555_5555_5555_5555),
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut defs = egui::FontDefinitions::empty();
        defs.font_data.insert(
            "Inter".to_owned(),
            std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
                "../../app-ui/assets/fonts/Inter-Regular.ttf"
            ))),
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

    #[test]
    fn reused_surface_matches_a_fresh_frame_after_translucent_scene_changes() {
        let ctx = test_ctx();
        let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Bgra).with_caching(false);
        let mut draw = |buffer: &mut [u32], color: egui::Color32| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(32.0, 32.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.painter().rect_filled(
                        egui::Rect::from_min_max(egui::pos2(8.0, 8.0), egui::pos2(24.0, 24.0)),
                        0.0,
                        color,
                    );
                },
            );
            let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
            renderer.render_cleared(
                &mut BufferMutRef::new(pixels::as_byte_pixels(buffer), 32, 32),
                &primitives,
                &output.textures_delta,
                1.0,
            );
            output.textures_delta.clear();
        };
        let mut reused = vec![0; 32 * 32];
        draw(&mut reused, egui::Color32::RED);
        let translucent = egui::Color32::from_rgba_unmultiplied(0, 0, 255, 100);
        draw(&mut reused, translucent);
        let mut fresh = vec![0; 32 * 32];
        draw(&mut fresh, translucent);
        assert!(reused == fresh, "the previous scene must not contribute pixels to this frame");
    }

    #[test]
    fn texture_deltas_are_cleared_even_when_a_frame_cannot_be_painted() {
        let ctx = test_ctx();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.label("initial texture");
        });
        assert!(!output.textures_delta.is_empty());
        let textures = TextureDeltaGuard(std::mem::take(&mut output.textures_delta));
        drop(textures);
        assert!(output.textures_delta.is_empty());
    }

    #[test]
    fn primitives_hash_matches_identical_frames_and_detects_visual_changes() {
        let render = |text: &str| {
            let ctx = test_ctx();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label(text);
            });
            let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            out.textures_delta.clear();
            prims
        };
        let a1 = render("hello world");
        let a2 = render("hello world");
        let b = render("hello drin");
        assert_eq!(primitives_hash(&a1, 800, 600, 1.0), primitives_hash(&a2, 800, 600, 1.0));
        assert_ne!(primitives_hash(&a1, 800, 600, 1.0), primitives_hash(&b, 800, 600, 1.0));
        assert_ne!(primitives_hash(&a1, 800, 600, 1.0), primitives_hash(&a1, 801, 600, 1.0));
        assert_ne!(primitives_hash(&a1, 800, 600, 1.0), primitives_hash(&a1, 800, 600, 1.25));
    }
}
