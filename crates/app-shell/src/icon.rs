//! Runtime desktop window/taskbar icon, rasterised once from Drin's geometric brand mark.

use egui::IconData;
use std::sync::{Arc, OnceLock};

const ICON_SIZE: u32 = 64;
mod pixels;
use pixels::rasterize_drin_rgba;
static APP_ICON: OnceLock<Arc<IconData>> = OnceLock::new();

pub(crate) fn app_icon() -> Arc<IconData> {
    APP_ICON
        .get_or_init(|| {
            Arc::new(IconData { rgba: rasterize_drin_rgba(ICON_SIZE), width: ICON_SIZE, height: ICON_SIZE })
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_icon_has_expected_size_transparent_corners_and_brand_pixels() {
        let icon = app_icon();
        assert_eq!(icon.width, ICON_SIZE);
        assert_eq!(icon.height, ICON_SIZE);
        assert_eq!(icon.rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        // Outer corner is transparent.
        assert_eq!(icon.rgba[3], 0);
        // Center pixel is inside the teal badge.
        let c = ((ICON_SIZE / 2) * ICON_SIZE + (ICON_SIZE / 2)) as usize * 4;
        assert_eq!(&icon.rgba[c..c + 4], &[0x2D, 0xD4, 0xBF, 0xFF]);
        // Left vertical stroke of 'D' at x = -3.0 units is dark on_accent.
        let has_mark = icon.rgba.as_chunks::<4>().0.contains(&[0x04, 0x20, 0x1C, 0xFF]);
        assert!(has_mark, "expected dark geometric D mark pixels in app icon");
        // Cached Arc is reused across calls.
        assert!(Arc::ptr_eq(&icon, &app_icon()));
    }
}
