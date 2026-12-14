use egui::ViewportBuilder;

/// How a window should be created.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowSpec {
    pub title: String,
    pub app_id: String,
    pub size: [f32; 2],
    pub position: Option<[f32; 2]>,
}

/// Smallest size a window may be created with (a saved size of zero must not make an invisible window).
pub const MIN_SIZE: [f32; 2] = [320.0, 200.0];
/// At most 16 Mi physical pixels (64 MiB for one RGBA framebuffer).
pub(crate) const MAX_SURFACE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_SURFACE_AXIS: u32 = 8192;

pub(crate) fn bounded_surface(width: u32, height: u32) -> [u32; 2] {
    if width == 0 || height == 0 {
        return [width, height];
    }
    let area = u64::from(width) * u64::from(height);
    let scale = (MAX_SURFACE_PIXELS as f64 / area as f64)
        .sqrt()
        .min(MAX_SURFACE_AXIS as f64 / f64::from(width))
        .min(MAX_SURFACE_AXIS as f64 / f64::from(height))
        .min(1.0);
    [(f64::from(width) * scale).floor().max(1.0) as u32, (f64::from(height) * scale).floor().max(1.0) as u32]
}

impl WindowSpec {
    pub fn new(title: &str, app_id: &str, size: [f32; 2]) -> Self {
        Self { title: title.to_owned(), app_id: app_id.to_owned(), size, position: None }
    }

    pub fn with_position(mut self, position: Option<[f32; 2]>) -> Self {
        self.position = position;
        self
    }

    /// Size clamped to something sane: finite, at least `MIN_SIZE`, with a conservative logical-area budget.
    pub fn clamped_size(&self) -> [f32; 2] {
        let fix = |v: f32, min: f32| if v.is_finite() { v.clamp(min, 8192.0) } else { min };
        let w = fix(self.size[0], MIN_SIZE[0]);
        let h = fix(self.size[1], MIN_SIZE[1]);
        let scale = ((MAX_SURFACE_PIXELS as f32 / (w * h)).sqrt()).min(1.0);
        [w * scale, h * scale]
    }

    pub(crate) fn builder(&self) -> ViewportBuilder {
        let mut b = ViewportBuilder::default()
            .with_title(&self.title)
            .with_app_id(&self.app_id)
            .with_inner_size(self.clamped_size())
            .with_min_inner_size(MIN_SIZE);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            b = b.with_decorations(false).with_icon(crate::icon::app_icon());
        }
        if let Some(p) = self.position.filter(|p| p.iter().all(|v| v.is_finite())) {
            b = b.with_position(p);
        }
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_clamped_and_sanitised() {
        let spec = |s| WindowSpec::new("t", "a", s);
        assert_eq!(spec([800.0, 600.0]).clamped_size(), [800.0, 600.0]);
        assert_eq!(spec([0.0, 0.0]).clamped_size(), MIN_SIZE);
        assert_eq!(spec([f32::NAN, f32::INFINITY]).clamped_size(), MIN_SIZE);
        assert_eq!(spec([1e9, 1e9]).clamped_size(), [4096.0, 4096.0]);
        assert_eq!(spec([-5.0, 100.0]).clamped_size(), [320.0, 200.0]);
    }

    #[test]
    fn physical_surface_budget_preserves_normal_sizes_and_bounds_large_displays() {
        assert_eq!(bounded_surface(3840, 2160), [3840, 2160]);
        assert_eq!(bounded_surface(0, 500), [0, 500]);
        for (w, h) in [(7680, 4320), (u32::MAX, u32::MAX), (40000, 400)] {
            let [w, h] = bounded_surface(w, h);
            assert!(u64::from(w) * u64::from(h) <= MAX_SURFACE_PIXELS);
            assert!(w <= MAX_SURFACE_AXIS && h <= MAX_SURFACE_AXIS);
        }
    }

    #[test]
    fn builder_carries_title_id_and_valid_position_only() {
        let b = WindowSpec::new("Title", "app", [900.0, 700.0]).with_position(Some([10.0, 20.0])).builder();
        assert_eq!(b.title.as_deref(), Some("Title"));
        assert_eq!(b.app_id.as_deref(), Some("app"));
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            assert_eq!(b.decorations, Some(false));
            assert!(b.icon.is_some());
        }
        assert!(b.position.is_some());
        let bad = WindowSpec::new("T", "a", [900.0, 700.0]).with_position(Some([f32::NAN, 0.0])).builder();
        assert!(bad.position.is_none(), "a NaN position is dropped, not passed to the window system");
    }

    #[test]
    fn bounded_surface_handles_zero_axis_caps_and_pixel_budget_edges() {
        // Zero in either dimension passes through unchanged so the caller treats it as minimised.
        assert_eq!(bounded_surface(0, 0), [0, 0]);
        assert_eq!(bounded_surface(0, 1080), [0, 1080]);
        assert_eq!(bounded_surface(1920, 0), [1920, 0]);

        // Exact axis and pixel-budget boundaries are preserved verbatim.
        assert_eq!(bounded_surface(MAX_SURFACE_AXIS, 2048), [MAX_SURFACE_AXIS, 2048]);
        assert_eq!(bounded_surface(2048, MAX_SURFACE_AXIS), [2048, MAX_SURFACE_AXIS]);
        assert_eq!(bounded_surface(4096, 4096), [4096, 4096]);

        // Just over MAX_SURFACE_AXIS on one axis is clamped while preserving >= 1 on the short axis.
        let [w, h] = bounded_surface(MAX_SURFACE_AXIS + 1, 100);
        assert!(w <= MAX_SURFACE_AXIS && h >= 1 && u64::from(w) * u64::from(h) <= MAX_SURFACE_PIXELS);
        let [w, h] = bounded_surface(100, MAX_SURFACE_AXIS + 1);
        assert!(h <= MAX_SURFACE_AXIS && w >= 1 && u64::from(w) * u64::from(h) <= MAX_SURFACE_PIXELS);

        // Extreme aspect ratio never collapses the narrow axis to zero.
        assert_eq!(bounded_surface(100_000, 1), [MAX_SURFACE_AXIS, 1]);
        assert_eq!(bounded_surface(1, 100_000), [1, MAX_SURFACE_AXIS]);

        // Just over MAX_SURFACE_PIXELS is scaled down within the 16 Mi px cap.
        let [w, h] = bounded_surface(4097, 4096);
        assert!(u64::from(w) * u64::from(h) <= MAX_SURFACE_PIXELS);
        assert!(w <= MAX_SURFACE_AXIS && h <= MAX_SURFACE_AXIS);
    }

    #[test]
    fn window_spec_rejects_non_finite_positions_and_negative_sizes() {
        let spec = WindowSpec::new("T", "a", [f32::NEG_INFINITY, -100.0]);
        assert_eq!(spec.clamped_size(), MIN_SIZE);
        for pos in [[f32::INFINITY, 10.0], [10.0, f32::NEG_INFINITY], [f32::NAN, f32::NAN]] {
            let b = WindowSpec::new("T", "a", [640.0, 480.0]).with_position(Some(pos)).builder();
            assert!(b.position.is_none(), "non-finite position {pos:?} must be dropped");
        }
        let none_pos = WindowSpec::new("T", "a", [640.0, 480.0]).with_position(None).builder();
        assert!(none_pos.position.is_none());
    }
}
