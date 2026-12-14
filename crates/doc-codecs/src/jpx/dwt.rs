//! Pure-Rust ISO 15444-1 (JPEG 2000 Part 1) inverse 1D/2D Discrete Wavelet Transform:
//! - 9-7 irreversible floating-point lifting (`xform == 0`)
//! - 5-3 reversible integer lifting (`xform == 1`)

const ALPHA: f32 = -1.586_134_3;
const BETA: f32 = -0.052_980_118;
const GAMMA: f32 = 0.882_911_1;
const DELTA: f32 = 0.443_506_85;
const K: f32 = 1.230_174_1;
const INV_K: f32 = 1.0 / K;

/// Whole-sample symmetric boundary reflection (ISO 15444-1 F.3.7).
#[inline]
fn mirror_idx(mut idx: isize, len: isize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * (len - 1);
    if idx < 0 {
        idx = -idx;
    }
    if idx >= period {
        idx %= period;
    }
    if idx >= len {
        idx = period - idx;
    }
    idx as usize
}

/// 1D inverse 9-7 irreversible lifting synthesis (`cas = i0 & 1`: 0 if `i0` even, 1 if `i0` odd).
pub(super) fn idwt_1d_97(low: &[f32], high: &[f32], cas: usize, out: &mut [f32]) {
    let n = low.len() + high.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        out[0] =
            if cas == 0 { low.first().copied().unwrap_or(0.0) } else { high.first().copied().unwrap_or(0.0) * 0.5 };
        return;
    }

    // Interleave L into even global positions and H into odd global positions, with K scaling.
    if cas == 0 {
        for (i, &v) in low.iter().enumerate() {
            out[2 * i] = v * K;
        }
        for (i, &v) in high.iter().enumerate() {
            out[2 * i + 1] = v * INV_K;
        }
    } else {
        for (i, &v) in high.iter().enumerate() {
            out[2 * i] = v * INV_K;
        }
        for (i, &v) in low.iter().enumerate() {
            out[2 * i + 1] = v * K;
        }
    }

    let len = n as isize;
    let even_start = cas; // local index of first globally-even sample
    let odd_start = 1 - cas; // local index of first globally-odd sample

    // Step 1: even -= DELTA * (odd_left + odd_right)
    let mut i = even_start as isize;
    while i < len {
        let l = out[mirror_idx(i - 1, len)];
        let r = out[mirror_idx(i + 1, len)];
        out[i as usize] -= DELTA * (l + r);
        i += 2;
    }
    // Step 2: odd -= GAMMA * (even_left + even_right)
    let mut i = odd_start as isize;
    while i < len {
        let l = out[mirror_idx(i - 1, len)];
        let r = out[mirror_idx(i + 1, len)];
        out[i as usize] -= GAMMA * (l + r);
        i += 2;
    }
    // Step 3: even -= BETA * (odd_left + odd_right)
    let mut i = even_start as isize;
    while i < len {
        let l = out[mirror_idx(i - 1, len)];
        let r = out[mirror_idx(i + 1, len)];
        out[i as usize] -= BETA * (l + r);
        i += 2;
    }
    // Step 4: odd -= ALPHA * (even_left + even_right)
    let mut i = odd_start as isize;
    while i < len {
        let l = out[mirror_idx(i - 1, len)];
        let r = out[mirror_idx(i + 1, len)];
        out[i as usize] -= ALPHA * (l + r);
        i += 2;
    }
}

/// 1D inverse 5-3 reversible integer lifting synthesis (`cas = i0 & 1`).
pub(super) fn idwt_1d_53(low: &[f32], high: &[f32], cas: usize, out: &mut [f32]) {
    let n = low.len() + high.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        out[0] = if cas == 0 {
            low.first().copied().unwrap_or(0.0)
        } else {
            (high.first().copied().unwrap_or(0.0) * 0.5).floor()
        };
        return;
    }

    if cas == 0 {
        for (i, &v) in low.iter().enumerate() {
            out[2 * i] = v;
        }
        for (i, &v) in high.iter().enumerate() {
            out[2 * i + 1] = v;
        }
    } else {
        for (i, &v) in high.iter().enumerate() {
            out[2 * i] = v;
        }
        for (i, &v) in low.iter().enumerate() {
            out[2 * i + 1] = v;
        }
    }

    let len = n as isize;
    let even_start = cas;
    let odd_start = 1 - cas;

    // Step 1: even -= floor((odd_left + odd_right + 2) / 4)
    let mut i = even_start as isize;
    while i < len {
        let l = out[mirror_idx(i - 1, len)] as i64;
        let r = out[mirror_idx(i + 1, len)] as i64;
        out[i as usize] = (out[i as usize] as i64 - ((l + r + 2) >> 2)) as f32;
        i += 2;
    }
    // Step 2: odd += floor((even_left + even_right) / 2)
    let mut i = odd_start as isize;
    while i < len {
        let l = out[mirror_idx(i - 1, len)] as i64;
        let r = out[mirror_idx(i + 1, len)] as i64;
        out[i as usize] = (out[i as usize] as i64 + ((l + r) >> 1)) as f32;
        i += 2;
    }
}

/// 2D inverse DWT combining `(ll, hl, lh, hh)` subbands into one resolution level `(w, h)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn idwt_2d_level(
    ll: &[f32],
    ll_w: usize,
    ll_h: usize,
    hl: &[f32],
    hl_w: usize,
    lh: &[f32],
    lh_h: usize,
    hh: &[f32],
    cas_x: usize,
    cas_y: usize,
    reversible_53: bool,
) -> Vec<f32> {
    let out_w = ll_w + hl_w;
    let out_h = ll_h + lh_h;
    if out_w == 0 || out_h == 0 {
        return Vec::new();
    }

    let idwt = if reversible_53 { idwt_1d_53 } else { idwt_1d_97 };

    // 1. Horizontal synthesis on top rows (LL + HL -> ll_h rows of width out_w)
    //    and bottom rows (LH + HH -> lh_h rows of width out_w).
    let mut horiz_l = vec![0.0f32; ll_h * out_w];
    let mut horiz_h = vec![0.0f32; lh_h * out_w];

    for y in 0..ll_h {
        let l_row = &ll[y * ll_w..(y + 1) * ll_w];
        let h_row = if hl_w > 0 && (y + 1) * hl_w <= hl.len() { &hl[y * hl_w..(y + 1) * hl_w] } else { &[] };
        idwt(l_row, h_row, cas_x, &mut horiz_l[y * out_w..(y + 1) * out_w]);
    }
    for y in 0..lh_h {
        let l_row = if ll_w > 0 && (y + 1) * ll_w <= lh.len() { &lh[y * ll_w..(y + 1) * ll_w] } else { &[] };
        let h_row = if hl_w > 0 && (y + 1) * hl_w <= hh.len() { &hh[y * hl_w..(y + 1) * hl_w] } else { &[] };
        idwt(l_row, h_row, cas_x, &mut horiz_h[y * out_w..(y + 1) * out_w]);
    }

    // 2. Vertical synthesis across each column.
    let mut out = vec![0.0f32; out_w * out_h];
    let mut col_l = vec![0.0f32; ll_h];
    let mut col_h = vec![0.0f32; lh_h];
    let mut col_out = vec![0.0f32; out_h];

    for x in 0..out_w {
        for y in 0..ll_h {
            col_l[y] = horiz_l[y * out_w + x];
        }
        for y in 0..lh_h {
            col_h[y] = horiz_h[y * out_w + x];
        }
        idwt(&col_l, &col_h, cas_y, &mut col_out);
        for y in 0..out_h {
            out[y * out_w + x] = col_out[y];
        }
    }
    out
}
