use egui::{epaint::MarginF32, SafeAreaInsets};

#[cfg(target_os = "android")]
pub(super) fn apply(win: &crate::window::OsWindow, input: &mut egui::RawInput) {
    let size = win.window.inner_size();
    let area = win.activity.content_rect();
    let pixels_per_point = win.window.scale_factor() as f32 * win.ctx.zoom_factor();
    input.safe_area_insets = Some(insets(
        [size.width as f32, size.height as f32],
        [area.left as f32, area.top as f32, area.right as f32, area.bottom as f32],
        pixels_per_point,
    ));
}

/// egui's root UI is sized to the entire surface. Keep Drin's panels inside the usable part.
pub(super) fn content_ui(ui: &mut egui::Ui, draw: impl FnOnce(&mut egui::Ui)) {
    let rect = ui.ctx().content_rect();
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(rect);
        draw(ui);
    });
}

fn insets([width, height]: [f32; 2], [left, top, right, bottom]: [f32; 4], scale: f32) -> SafeAreaInsets {
    // The activity has no content bounds before its first layout. A racing rotation can
    // also leave bounds from the preceding surface until the activity's next layout.
    if scale <= 0.0 || !scale.is_finite() || right <= left || bottom <= top || left >= width || top >= height {
        return SafeAreaInsets::default();
    }
    SafeAreaInsets(MarginF32 {
        left: left.max(0.0) / scale,
        top: top.max(0.0) / scale,
        right: (width - right).max(0.0) / scale,
        bottom: (height - bottom).max(0.0) / scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_system_bars_and_keyboard_in_egui_points() {
        let margin = insets([720.0, 1280.0], [20.0, 48.0, 720.0, 960.0], 2.0).0;
        assert_eq!((margin.left, margin.top, margin.right, margin.bottom), (10.0, 24.0, 0.0, 160.0));
    }

    #[test]
    fn ignores_empty_content_and_handles_a_surface_smaller_than_the_content() {
        let size = [720.0, 1280.0];
        assert_eq!(insets(size, [0.0; 4], 2.0), SafeAreaInsets::default());
        assert_eq!(insets(size, [0.0, 0.0, 1280.0, 1440.0], 2.0), SafeAreaInsets::default());
    }

    #[test]
    fn root_panels_use_the_safe_content_rectangle() {
        let ctx = egui::Context::default();
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 640.0));
        let input = egui::RawInput {
            screen_rect: Some(screen_rect),
            safe_area_insets: Some(insets([360.0, 640.0], [0.0, 24.0, 360.0, 616.0], 1.0)),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            content_ui(ui, |ui| {
                assert_eq!(ui.max_rect(), egui::Rect::from_min_max(egui::pos2(0.0, 24.0), egui::pos2(360.0, 616.0)));
                assert_eq!(ui.clip_rect(), ui.max_rect());
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn rejects_invalid_scales_zero_viewports_and_inverted_or_out_of_range_bounds() {
        for bad_scale in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(insets([720.0, 1280.0], [10.0, 20.0, 700.0, 1200.0], bad_scale), SafeAreaInsets::default());
        }
        // Zero and narrow viewports.
        assert_eq!(insets([0.0, 0.0], [0.0, 0.0, 0.0, 0.0], 2.0), SafeAreaInsets::default());
        assert_eq!(insets([0.0, 500.0], [0.0, 10.0, 0.0, 490.0], 2.0), SafeAreaInsets::default());
        assert_eq!(insets([500.0, 0.0], [10.0, 0.0, 490.0, 0.0], 2.0), SafeAreaInsets::default());

        // Inverted bounds or origins outside the surface.
        assert_eq!(insets([720.0, 1280.0], [500.0, 48.0, 200.0, 960.0], 2.0), SafeAreaInsets::default());
        assert_eq!(insets([720.0, 1280.0], [20.0, 960.0, 700.0, 48.0], 2.0), SafeAreaInsets::default());
        assert_eq!(insets([720.0, 1280.0], [720.0, 0.0, 800.0, 100.0], 2.0), SafeAreaInsets::default());
        assert_eq!(insets([720.0, 1280.0], [0.0, 1280.0, 100.0, 1300.0], 2.0), SafeAreaInsets::default());
    }

    #[test]
    fn clamps_negative_origins_and_computes_all_four_edges_at_fractional_dpi() {
        // Negative left/top and oversized right/bottom clamp cleanly to 0.0.
        let clamped = insets([360.0, 640.0], [-10.0, -20.0, 400.0, 700.0], 2.0).0;
        assert_eq!((clamped.left, clamped.top, clamped.right, clamped.bottom), (0.0, 0.0, 0.0, 0.0));

        // Landscape display cutout with insets on all four sides at fractional DPI (2.5x).
        let landscape = insets([2400.0, 1080.0], [100.0, 50.0, 2325.0, 1005.0], 2.5).0;
        assert_eq!((landscape.left, landscape.top, landscape.right, landscape.bottom), (40.0, 20.0, 30.0, 30.0));
    }
}
