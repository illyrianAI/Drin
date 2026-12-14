//! Shared geometric Drin mark for chrome and Welcome.
use egui::{vec2, Painter, Pos2, Stroke};

pub(super) fn paint_d(painter: &Painter, center: Pos2, scale: f32, stroke: Stroke) {
    let outline = [[-3.0, -5.0], [-3.0, 5.0], [1.0, 5.0], [3.5, 2.5], [3.5, -2.5], [1.0, -5.0], [-3.0, -5.0]];
    for pair in outline.windows(2) {
        painter.line_segment(
            [center + vec2(pair[0][0], pair[0][1]) * scale, center + vec2(pair[1][0], pair[1][1]) * scale],
            stroke,
        );
    }
}
