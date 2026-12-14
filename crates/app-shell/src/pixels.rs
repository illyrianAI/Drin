//! Pixel buffer helpers.

#[cfg(any(test, feature = "dev-tools"))]
use egui::{Color32, ColorImage};

/// Converts a softbuffer frame (`0x00RRGGBB` per pixel) to an egui image; alpha is forced opaque.
#[cfg(any(test, feature = "dev-tools"))]
pub fn argb_to_image(pixels: &[u32], width: usize, height: usize) -> ColorImage {
    let rgba = pixels
        .iter()
        .take(width * height)
        .map(|p| Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, *p as u8))
        .collect();
    ColorImage { size: [width, height], source_size: egui::vec2(width as f32, height as f32), pixels: rgba }
}

/// Views a `u32` frame as the `[u8; 4]` pixels the rasteriser writes (B, G, R, A on little-endian).
pub fn as_byte_pixels(frame: &mut [u32]) -> &mut [[u8; 4]] {
    bytemuck::cast_slice_mut(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_channels_and_size() {
        let img = argb_to_image(&[0x00FF_8040, 0x0000_0000], 2, 1);
        assert_eq!(img.size, [2, 1]);
        assert_eq!(img.pixels[0], Color32::from_rgb(0xFF, 0x80, 0x40));
        assert_eq!(img.pixels[1], Color32::BLACK);
    }

    #[test]
    fn tolerates_a_short_buffer() {
        assert_eq!(argb_to_image(&[0x0011_2233], 4, 4).pixels.len(), 1);
    }

    #[test]
    fn byte_view_has_the_same_pixel_count_and_little_endian_bgra_order() {
        let mut frame = [0x0011_2233u32, 0];
        let bytes = as_byte_pixels(&mut frame);
        assert_eq!(bytes.len(), 2);
        assert_eq!(bytes[0], [0x33, 0x22, 0x11, 0x00], "B, G, R, unused");
    }
}

/// Capture only the dragged tab at 50% opacity, never the surrounding application chrome.
pub fn tab_preview(frame: &[u32], width: usize, height: usize, rect: egui::Rect, scale: f32) -> native_dnd::Preview {
    if width == 0
        || height == 0
        || frame.len() / width < height
        || !rect.is_positive()
        || !scale.is_finite()
        || scale <= 0.0
    {
        return native_dnd::Preview::default();
    }
    let left = (rect.left() * scale).clamp(0.0, (width - 1) as f32) as usize;
    let top = (rect.top() * scale).clamp(0.0, (height - 1) as f32) as usize;
    let right = (rect.right() * scale).ceil().clamp((left + 1) as f32, width as f32) as usize;
    let bottom = (rect.bottom() * scale).ceil().clamp((top + 1) as f32, height as f32) as usize;
    let source_width = right - left;
    let source_height = bottom - top;
    let w = source_width.min(256);
    let h = source_height.min(64);
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            pixels.push(
                0x8000_0000
                    | (frame[(top + y * source_height / h) * width + left + x * source_width / w] & 0x00ff_ffff),
            );
        }
    }
    native_dnd::Preview { width: w as u32, height: h as u32, pixels }
}

#[cfg(test)]
mod tab_preview_tests {
    #[test]
    fn crop_excludes_sidebar_editor_and_footer_and_has_half_alpha() {
        let mut frame = vec![0x00ff0000; 100 * 100];
        for y in 10..30 {
            for x in 20..70 {
                frame[y * 100 + x] = 0x00102030;
            }
        }
        let preview = super::tab_preview(
            &frame,
            100,
            100,
            egui::Rect::from_min_max(egui::pos2(20.0, 10.0), egui::pos2(70.0, 30.0)),
            1.0,
        );
        assert_eq!((preview.width, preview.height), (50, 20));
        assert!(preview.pixels.iter().all(|p| *p == 0x80102030));
        assert_eq!(preview.rgba().get(..4), Some([16, 32, 48, 128].as_slice()));
    }
    #[test]
    fn invalid_frames_are_rejected_and_large_tabs_remain_bounded() {
        let r = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 200.0));
        assert!(super::tab_preview(&[], 1000, 200, r, 1.0).pixels.is_empty());
        assert!(super::tab_preview(&[0; 4], 2, 2, r, f32::NAN).pixels.is_empty());
        let p = super::tab_preview(&vec![0; 200000], 1000, 200, r, 1.0);
        assert_eq!((p.width, p.height), (256, 64));
    }
}
