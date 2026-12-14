//! Shared by the runtime window icon and the Windows resource build script.
const BADGE_RGB: [f32; 3] = [0x2D as f32, 0xD4 as f32, 0xBF as f32];
const MARK_RGB: [f32; 3] = [0x04 as f32, 0x20 as f32, 0x1C as f32];
const OUTLINE: [[f32; 2]; 7] =
    [[-3.0, -5.0], [-3.0, 5.0], [1.0, 5.0], [3.5, 2.5], [3.5, -2.5], [1.0, -5.0], [-3.0, -5.0]];

pub(super) fn rasterize_drin_rgba(size: u32) -> Vec<u8> {
    let s = size as usize;
    let mut out = vec![0u8; s * s * 4];
    let center = size as f32 * 0.5;
    let half = size as f32 * 0.46;
    let radius = half * 0.34;
    let unit_scale = half / 10.0;
    let half_stroke = 0.95f32;
    const SUB: usize = 4;

    for y in 0..s {
        for x in 0..s {
            let (mut r_pre, mut g_pre, mut b_pre, mut a_sum) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..SUB {
                let py = y as f32 + (sy as f32 + 0.5) / SUB as f32;
                for sx in 0..SUB {
                    let px = x as f32 + (sx as f32 + 0.5) / SUB as f32;
                    let dx = (px - center).abs() - (half - radius);
                    let dy = (py - center).abs() - (half - radius);
                    let sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
                    if sdf <= 0.0 {
                        let ux = (px - center) / unit_scale;
                        let uy = (py - center) / unit_scale;
                        let rgb = if dist_to_outline(ux, uy) <= half_stroke { MARK_RGB } else { BADGE_RGB };
                        r_pre += rgb[0];
                        g_pre += rgb[1];
                        b_pre += rgb[2];
                        a_sum += 1.0;
                    }
                }
            }
            let i = (y * s + x) * 4;
            if a_sum > 0.0 {
                out[i] = (r_pre / a_sum).round().clamp(0.0, 255.0) as u8;
                out[i + 1] = (g_pre / a_sum).round().clamp(0.0, 255.0) as u8;
                out[i + 2] = (b_pre / a_sum).round().clamp(0.0, 255.0) as u8;
                out[i + 3] = ((a_sum / (SUB * SUB) as f32) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn dist_to_outline(px: f32, py: f32) -> f32 {
    let mut best = f32::INFINITY;
    for seg in OUTLINE.windows(2) {
        let (ax, ay) = (seg[0][0], seg[0][1]);
        let (bx, by) = (seg[1][0], seg[1][1]);
        let (abx, aby) = (bx - ax, by - ay);
        let len_sq = abx * abx + aby * aby;
        let t = if len_sq > 0.0 { (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
        let d = (px - (ax + abx * t)).hypot(py - (ay + aby * t));
        if d < best {
            best = d;
        }
    }
    best
}
