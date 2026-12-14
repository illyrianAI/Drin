//! Pure-Rust ISO 15444-1 Tier-1 EBCOT bitplane decoder & MQ arithmetic coder.

#[derive(Clone, Copy)]
pub(super) enum SubbandKind {
    Ll,
    Lh,
    Hl,
    Hh,
}

/// ISO 15444-1 Table C.2 standard MQ coder probability table `(qe, nmps, nlps, switch)`.
const MQ_TABLE: [(u32, u8, u8, bool); 47] = [
    (0x5601, 1, 1, true),
    (0x3401, 2, 6, false),
    (0x1801, 3, 9, false),
    (0x0AC1, 4, 12, false),
    (0x0521, 5, 29, false),
    (0x0221, 38, 33, false),
    (0x5601, 7, 6, true),
    (0x5401, 8, 14, false),
    (0x4801, 9, 14, false),
    (0x3801, 10, 14, false),
    (0x3001, 11, 17, false),
    (0x2401, 12, 18, false),
    (0x1C01, 13, 20, false),
    (0x1601, 29, 21, false),
    (0x5601, 15, 14, true),
    (0x5401, 16, 14, false),
    (0x5101, 17, 15, false),
    (0x4801, 18, 16, false),
    (0x3801, 19, 17, false),
    (0x3401, 20, 18, false),
    (0x3001, 21, 19, false),
    (0x2801, 22, 19, false),
    (0x2401, 23, 20, false),
    (0x2201, 24, 21, false),
    (0x1C01, 25, 22, false),
    (0x1801, 26, 23, false),
    (0x1601, 27, 24, false),
    (0x1401, 28, 25, false),
    (0x1201, 29, 26, false),
    (0x1101, 30, 27, false),
    (0x0AC1, 31, 28, false),
    (0x09C1, 32, 29, false),
    (0x08A1, 33, 30, false),
    (0x0521, 34, 31, false),
    (0x0441, 35, 32, false),
    (0x02A1, 36, 33, false),
    (0x0221, 37, 34, false),
    (0x0141, 38, 35, false),
    (0x0111, 39, 36, false),
    (0x0085, 40, 37, false),
    (0x0049, 41, 38, false),
    (0x0025, 42, 39, false),
    (0x0015, 43, 40, false),
    (0x0009, 44, 41, false),
    (0x0005, 45, 42, false),
    (0x0001, 45, 43, false),
    (0x5601, 46, 46, false),
];

const NUM_CTXS: usize = 19;
const CTX_UNIFORM: usize = 18;
const CTX_RUN: usize = 17;
const CTX_ZERO_START: usize = 0; // 0..=8
const CTX_SIGN_START: usize = 9; // 9..=13
const CTX_MAG_START: usize = 14; // 14..=16

struct MqDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    c: u32,
    a: u32,
    ct: u32,
    states: [u8; NUM_CTXS],
    mps: [u8; NUM_CTXS],
}

impl<'a> MqDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut dec = Self { data, pos: 0, c: 0, a: 0x8000, ct: 0, states: [0; NUM_CTXS], mps: [0; NUM_CTXS] };
        dec.reset_contexts();
        dec.initdec();
        dec
    }

    fn reset_contexts(&mut self) {
        self.states.fill(0);
        self.mps.fill(0);
        self.states[CTX_ZERO_START] = 4;
        self.states[CTX_RUN] = 3;
        self.states[CTX_UNIFORM] = 46;
    }

    #[inline]
    fn byte_at(&self, idx: usize) -> u8 {
        self.data.get(idx).copied().unwrap_or(0xFF)
    }

    /// ISO 15444-1 Figure C.18 `INITDEC`.
    fn initdec(&mut self) {
        let b0 = self.byte_at(0);
        self.c = u32::from(b0) << 16;
        self.bytein();
        self.c <<= 7;
        self.ct = self.ct.saturating_sub(7);
        self.a = 0x8000;
    }

    /// ISO 15444-1 Figure C.19 `BYTEIN` (handles `0xFF` bit-stuffing and `>= 0xFF90` markers).
    fn bytein(&mut self) {
        let cur = self.byte_at(self.pos);
        if cur == 0xFF {
            let next = self.byte_at(self.pos + 1);
            if next > 0x8F {
                self.c = self.c.wrapping_add(0xFF00);
                self.ct = 8;
            } else {
                self.pos += 1;
                self.c = self.c.wrapping_add(u32::from(next) << 9);
                self.ct = 7;
            }
        } else {
            self.pos += 1;
            let next = self.byte_at(self.pos);
            self.c = self.c.wrapping_add(u32::from(next) << 8);
            self.ct = 8;
        }
    }

    #[inline]
    fn renormd(&mut self) {
        while (self.a & 0x8000) == 0 {
            if self.ct == 0 {
                self.bytein();
            }
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
        }
    }

    /// ISO 15444-1 Figure C.15 `DECODE`.
    #[inline]
    fn decode(&mut self, ctx: usize) -> u8 {
        let st = self.states[ctx] as usize;
        let (qe, nmps, nlps, switch) = MQ_TABLE[st];
        self.a -= qe;
        let c_high = self.c >> 16;
        let d;
        if c_high < qe {
            // LPS exchange
            if self.a < qe {
                d = self.mps[ctx];
                self.states[ctx] = nmps;
            } else {
                d = 1 - self.mps[ctx];
                if switch {
                    self.mps[ctx] = 1 - self.mps[ctx];
                }
                self.states[ctx] = nlps;
            }
            self.a = qe;
            self.renormd();
        } else {
            self.c -= qe << 16;
            if (self.a & 0x8000) == 0 {
                // MPS exchange
                if self.a < qe {
                    d = 1 - self.mps[ctx];
                    if switch {
                        self.mps[ctx] = 1 - self.mps[ctx];
                    }
                    self.states[ctx] = nlps;
                } else {
                    d = self.mps[ctx];
                    self.states[ctx] = nmps;
                }
                self.renormd();
            } else {
                d = self.mps[ctx];
            }
        }
        d
    }
}

// Per-sample state flags in a codeblock.
const F_SIG: u8 = 1 << 0;
const F_SIGN: u8 = 1 << 1; // 1 = negative
const F_VISIT: u8 = 1 << 2;
const F_REF: u8 = 1 << 3;

#[inline]
fn zc_context(kind: SubbandKind, h: u8, v: u8, d: u8) -> usize {
    match kind {
        SubbandKind::Ll | SubbandKind::Lh => match h {
            2 => 8,
            1 => {
                if v >= 1 {
                    7
                } else if d >= 1 {
                    6
                } else {
                    5
                }
            }
            _ => match v {
                2 => 4,
                1 => 3,
                _ => {
                    if d >= 2 {
                        2
                    } else if d == 1 {
                        1
                    } else {
                        0
                    }
                }
            },
        },
        SubbandKind::Hl => match v {
            2 => 8,
            1 => {
                if h >= 1 {
                    7
                } else if d >= 1 {
                    6
                } else {
                    5
                }
            }
            _ => match h {
                2 => 4,
                1 => 3,
                _ => {
                    if d >= 2 {
                        2
                    } else if d == 1 {
                        1
                    } else {
                        0
                    }
                }
            },
        },
        SubbandKind::Hh => {
            let hv = h + v;
            match d {
                3..=4 => 8,
                2 => {
                    if hv >= 1 {
                        7
                    } else {
                        6
                    }
                }
                1 => {
                    if hv >= 2 {
                        5
                    } else if hv == 1 {
                        4
                    } else {
                        3
                    }
                }
                _ => {
                    if hv >= 2 {
                        2
                    } else if hv == 1 {
                        1
                    } else {
                        0
                    }
                }
            }
        }
    }
}

/// ISO 15444-1 Table D.3 sign context & XOR prediction bit.
#[inline]
fn sign_ctx_and_xor(h_contrib: i8, v_contrib: i8) -> (usize, u8) {
    let (h, v, flip) = if h_contrib < 0 || (h_contrib == 0 && v_contrib < 0) {
        (-h_contrib, -v_contrib, 1u8)
    } else {
        (h_contrib, v_contrib, 0u8)
    };
    let ctx_off = match (h, v) {
        (1, 1) => 4,
        (1, 0) => 3,
        (1, -1) => 2,
        (0, 1) => 1,
        _ => 0,
    };
    (CTX_SIGN_START + ctx_off, flip)
}

#[inline]
fn neighbor_counts(flags: &[u8], w: usize, h: usize, x: usize, y: usize) -> (u8, u8, u8) {
    let is_sig = |nx: isize, ny: isize| -> u8 {
        if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
            u8::from((flags[ny as usize * w + nx as usize] & F_SIG) != 0)
        } else {
            0
        }
    };
    let xi = x as isize;
    let yi = y as isize;
    let hc = is_sig(xi - 1, yi) + is_sig(xi + 1, yi);
    let vc = is_sig(xi, yi - 1) + is_sig(xi, yi + 1);
    let dc = is_sig(xi - 1, yi - 1) + is_sig(xi + 1, yi - 1) + is_sig(xi - 1, yi + 1) + is_sig(xi + 1, yi + 1);
    (hc, vc, dc)
}

#[inline]
fn sign_contrib(flags: &[u8], w: usize, h: usize, x: usize, y: usize) -> (i8, i8) {
    let s = |nx: isize, ny: isize| -> i8 {
        if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
            let f = flags[ny as usize * w + nx as usize];
            if (f & F_SIG) == 0 {
                0
            } else if (f & F_SIGN) != 0 {
                -1
            } else {
                1
            }
        } else {
            0
        }
    };
    let xi = x as isize;
    let yi = y as isize;
    let hc = (s(xi - 1, yi) + s(xi + 1, yi)).clamp(-1, 1);
    let vc = (s(xi, yi - 1) + s(xi, yi + 1)).clamp(-1, 1);
    (hc, vc)
}

/// Decodes one EBCOT codeblock (`w * h`) into dequantized floating-point subband coefficients.
#[allow(clippy::too_many_arguments)]
pub(super) fn decode_codeblock(
    data: &[u8],
    w: usize,
    h: usize,
    kind: SubbandKind,
    total_passes: usize,
    zero_bitplanes: usize,
    max_bitplanes: usize,
    step_size: f32,
    reversible_53: bool,
    cb_style: u8,
) -> Vec<f32> {
    let n = w * h;
    let mut out = vec![0.0f32; n];
    if data.is_empty() || total_passes == 0 || n == 0 || zero_bitplanes >= max_bitplanes {
        return out;
    }

    let mut mq = MqDecoder::new(data);
    let mut mags = vec![0u32; n];
    let mut flags = vec![0u8; n];
    let reset_each_pass = (cb_style & 0x02) != 0;
    let seg_symbols = (cb_style & 0x20) != 0;

    let mut bp = (max_bitplanes - 1 - zero_bitplanes) as i32;
    let mut pass_type = 2u8; // 0 = SigProp, 1 = MagRef, 2 = Cleanup (first pass is always Cleanup)
    let mut passes_done = 0usize;
    let mut last_bp = bp;

    while passes_done < total_passes && bp >= 0 {
        let bit = 1u32 << (bp as u32);
        last_bp = bp;
        match pass_type {
            // 0: Significance Propagation Pass
            0 => {
                for y0 in (0..h).step_by(4) {
                    let stripe_h = (h - y0).min(4);
                    for x in 0..w {
                        for dy in 0..stripe_h {
                            let y = y0 + dy;
                            let idx = y * w + x;
                            if (flags[idx] & F_SIG) != 0 {
                                continue;
                            }
                            let (hc, vc, dc) = neighbor_counts(&flags, w, h, x, y);
                            if hc + vc + dc == 0 {
                                continue;
                            }
                            flags[idx] |= F_VISIT;
                            let ctx = zc_context(kind, hc, vc, dc);
                            if mq.decode(ctx) != 0 {
                                let (hs, vs) = sign_contrib(&flags, w, h, x, y);
                                let (sctx, xor_bit) = sign_ctx_and_xor(hs, vs);
                                let sign = mq.decode(sctx) ^ xor_bit;
                                flags[idx] |= F_SIG | if sign != 0 { F_SIGN } else { 0 };
                                mags[idx] |= bit;
                            }
                        }
                    }
                }
            }
            // 1: Magnitude Refinement Pass
            1 => {
                for y0 in (0..h).step_by(4) {
                    let stripe_h = (h - y0).min(4);
                    for x in 0..w {
                        for dy in 0..stripe_h {
                            let y = y0 + dy;
                            let idx = y * w + x;
                            let f = flags[idx];
                            if (f & F_SIG) == 0 || (f & F_VISIT) != 0 {
                                continue;
                            }
                            let ctx = if (f & F_REF) != 0 {
                                CTX_MAG_START + 2
                            } else {
                                let (hc, vc, dc) = neighbor_counts(&flags, w, h, x, y);
                                if hc + vc + dc == 0 {
                                    CTX_MAG_START
                                } else {
                                    CTX_MAG_START + 1
                                }
                            };
                            if mq.decode(ctx) != 0 {
                                mags[idx] |= bit;
                            }
                            flags[idx] |= F_REF;
                        }
                    }
                }
            }
            // 2: Cleanup Pass
            _ => {
                for y0 in (0..h).step_by(4) {
                    let stripe_h = (h - y0).min(4);
                    for x in 0..w {
                        let mut dy = 0usize;
                        // Run-length mode applies when all 4 samples exist, are unvisited/insignificant,
                        // and have zero significant neighbors.
                        if stripe_h == 4 {
                            let mut can_rle = true;
                            for r in 0..4 {
                                let y = y0 + r;
                                let idx = y * w + x;
                                if (flags[idx] & (F_SIG | F_VISIT)) != 0 {
                                    can_rle = false;
                                    break;
                                }
                                let (hc, vc, dc) = neighbor_counts(&flags, w, h, x, y);
                                if hc + vc + dc != 0 {
                                    can_rle = false;
                                    break;
                                }
                            }
                            if can_rle {
                                if mq.decode(CTX_RUN) == 0 {
                                    continue;
                                }
                                let skip = ((mq.decode(CTX_UNIFORM) << 1) | mq.decode(CTX_UNIFORM)) as usize;
                                let y = y0 + skip;
                                let idx = y * w + x;
                                let (hs, vs) = sign_contrib(&flags, w, h, x, y);
                                let (sctx, xor_bit) = sign_ctx_and_xor(hs, vs);
                                let sign = mq.decode(sctx) ^ xor_bit;
                                flags[idx] |= F_SIG | if sign != 0 { F_SIGN } else { 0 };
                                mags[idx] |= bit;
                                dy = skip + 1;
                            }
                        }
                        while dy < stripe_h {
                            let y = y0 + dy;
                            let idx = y * w + x;
                            if (flags[idx] & (F_SIG | F_VISIT)) == 0 {
                                let (hc, vc, dc) = neighbor_counts(&flags, w, h, x, y);
                                let ctx = zc_context(kind, hc, vc, dc);
                                if mq.decode(ctx) != 0 {
                                    let (hs, vs) = sign_contrib(&flags, w, h, x, y);
                                    let (sctx, xor_bit) = sign_ctx_and_xor(hs, vs);
                                    let sign = mq.decode(sctx) ^ xor_bit;
                                    flags[idx] |= F_SIG | if sign != 0 { F_SIGN } else { 0 };
                                    mags[idx] |= bit;
                                }
                            }
                            dy += 1;
                        }
                    }
                }
                if seg_symbols {
                    for _ in 0..4 {
                        let _ = mq.decode(CTX_UNIFORM);
                    }
                }
                for f in &mut flags {
                    *f &= !F_VISIT;
                }
            }
        }
        if reset_each_pass {
            mq.reset_contexts();
        }
        passes_done += 1;
        if pass_type == 2 {
            bp -= 1;
            pass_type = 0;
        } else {
            pass_type += 1;
        }
    }

    // Dequantize (midpoint reconstruction when truncated above bitplane 0 for lossy 9-7).
    let half_step = if !reversible_53 && last_bp > 0 { 1u32 << ((last_bp - 1) as u32) } else { 0 };
    for i in 0..n {
        let mut mag = mags[i];
        if mag == 0 {
            continue;
        }
        if half_step != 0 {
            mag |= half_step;
        }
        let val = if reversible_53 { mag as f32 } else { (mag as f32) * step_size };
        out[i] = if (flags[i] & F_SIGN) != 0 { -val } else { val };
    }
    out
}
