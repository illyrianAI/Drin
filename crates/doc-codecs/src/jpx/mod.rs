//! Pure-Rust ISO 15444-1 (JPEG 2000 Part 1) decoder for PDF `/JPXDecode` image streams.
//!
//! Supports JP2 container files (`jp2c` box) and raw J2K codestreams (`FF 4F`), 1/3/4 components,
//! 9-7 irreversible & 5-3 reversible DWT, scalar derived/expounded quantization, all 5 progression
//! orders (LRCP/RLCP/RPCL/PCRL/CPRL), multi-layer/multi-tile codestreams, and ICT/RCT transforms.

mod dwt;
mod ebcot;

use dwt::idwt_2d_level;
use ebcot::{decode_codeblock, SubbandKind};

/// Decodes a JP2 or raw J2K byte stream into `(width, height, rgba_pixels)`, bounded by `max_pixels`.
pub(crate) fn decode_jpx(data: &[u8], max_pixels: usize) -> Option<(u32, u32, Vec<u8>)> {
    let cs = unwrap_jp2_codestream(data)?;
    decode_codestream(cs, max_pixels)
}

/// Extracts the J2K codestream (`FF 4F ...`) from a JP2 box container or returns a raw J2K slice.
fn unwrap_jp2_codestream(data: &[u8]) -> Option<&[u8]> {
    if data.starts_with(&[0xFF, 0x4F]) {
        return Some(data);
    }
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let raw_len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as u64;
        let btype = &data[pos + 4..pos + 8];
        let (hdr_len, box_end) = if raw_len == 0 {
            (8usize, data.len())
        } else if raw_len == 1 {
            if pos + 16 > data.len() {
                break;
            }
            let ext = u64::from_be_bytes([
                data[pos + 8],
                data[pos + 9],
                data[pos + 10],
                data[pos + 11],
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
                data[pos + 15],
            ]);
            let end = (pos as u64).checked_add(ext)?.min(data.len() as u64) as usize;
            (16usize, end)
        } else {
            let end = (pos as u64).checked_add(raw_len)?.min(data.len() as u64) as usize;
            (8usize, end)
        };
        if box_end < pos + hdr_len {
            break;
        }
        if btype == b"jp2c" {
            let payload = &data[pos + hdr_len..box_end];
            if payload.starts_with(&[0xFF, 0x4F]) {
                return Some(payload);
            }
        }
        if box_end <= pos {
            break;
        }
        pos = box_end;
    }
    // Fallback: locate `FF 4F FF 51` (`SOC` + `SIZ`) directly inside the buffer.
    let soc = data.windows(4).position(|w| w == [0xFF, 0x4F, 0xFF, 0x51])?;
    Some(&data[soc..])
}

#[derive(Clone, Copy)]
struct CompInfo {
    precision: u8,
    signed: bool,
    xrsiz: i32,
    yrsiz: i32,
}

#[derive(Clone)]
struct CodingStyle {
    prog_order: u8,
    layers: usize,
    mct: bool,
    decomp_levels: usize,
    xcb: usize,
    ycb: usize,
    cb_style: u8,
    reversible_53: bool,
    has_sop: bool,
    has_eph: bool,
    precincts: Vec<(u8, u8)>, // per resolution level `(ppx, ppy)`
}

#[derive(Clone)]
struct QuantStyle {
    style: u8, // 0 = reversible/none, 1 = scalar derived, 2 = scalar expounded
    guard_bits: usize,
    entries: Vec<(usize, u16)>, // `(exp, mant)`
}

impl QuantStyle {
    fn subband_params(&self, subband_idx: usize, decomp_levels: usize, res_level: usize) -> (usize, u16) {
        match self.style {
            1 => {
                // Scalar derived from LL_NL (entry 0): exp_n = exp_0 - (N_L - n), n = decomp level.
                let (e0, m0) = self.entries.first().copied().unwrap_or((8, 0));
                let nb = if res_level == 0 { decomp_levels } else { decomp_levels + 1 - res_level };
                let exp = e0.saturating_sub(decomp_levels.saturating_sub(nb));
                (exp, m0)
            }
            _ => self.entries.get(subband_idx).copied().unwrap_or((8, 0)),
        }
    }
}

struct SizInfo {
    xsiz: i32,
    ysiz: i32,
    xosiz: i32,
    yosiz: i32,
    xtsiz: i32,
    ytsiz: i32,
    xtosiz: i32,
    ytosiz: i32,
    comps: Vec<CompInfo>,
}

#[inline]
fn div_ceil(a: i32, b: i32) -> i32 {
    if a >= 0 {
        (a + b - 1) / b
    } else {
        a / b
    }
}

#[inline]
fn floor_shr(a: i32, shift: u32) -> i32 {
    a >> shift
}

fn read_u16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

fn read_u32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]))
}

fn parse_siz(seg: &[u8]) -> Option<SizInfo> {
    if seg.len() < 36 {
        return None;
    }
    let xsiz = read_u32(seg, 2)? as i32;
    let ysiz = read_u32(seg, 6)? as i32;
    let xosiz = read_u32(seg, 10)? as i32;
    let yosiz = read_u32(seg, 14)? as i32;
    let xtsiz = read_u32(seg, 18)? as i32;
    let ytsiz = read_u32(seg, 22)? as i32;
    let xtosiz = read_u32(seg, 26)? as i32;
    let ytosiz = read_u32(seg, 30)? as i32;
    let csiz = read_u16(seg, 34)? as usize;
    if csiz == 0 || csiz > 4 || xtsiz <= 0 || ytsiz <= 0 || xsiz <= xosiz || ysiz <= yosiz {
        return None;
    }
    if seg.len() < 36 + csiz * 3 {
        return None;
    }
    let mut comps = Vec::with_capacity(csiz);
    for c in 0..csiz {
        let off = 36 + c * 3;
        let ssiz = seg[off];
        let xrsiz = i32::from(seg[off + 1]).max(1);
        let yrsiz = i32::from(seg[off + 2]).max(1);
        comps.push(CompInfo {
            precision: (ssiz & 0x7F).saturating_add(1).min(16),
            signed: (ssiz & 0x80) != 0,
            xrsiz,
            yrsiz,
        });
    }
    Some(SizInfo { xsiz, ysiz, xosiz, yosiz, xtsiz, ytsiz, xtosiz, ytosiz, comps })
}

fn parse_cod(seg: &[u8]) -> Option<CodingStyle> {
    if seg.len() < 10 {
        return None;
    }
    let scod = seg[0];
    let prog_order = seg[1];
    let layers = (read_u16(seg, 2)? as usize).clamp(1, 256);
    let mct = seg[4] != 0;
    let decomp_levels = usize::from(seg[5]).min(10);
    let xcb = usize::from(seg[6] & 0x0F).saturating_add(2).min(10);
    let ycb = usize::from(seg[7] & 0x0F).saturating_add(2).min(10);
    let cb_style = seg[8];
    let reversible_53 = seg[9] == 1;
    let mut precincts = Vec::with_capacity(decomp_levels + 1);
    if (scod & 0x01) != 0 {
        for r in 0..=decomp_levels {
            let pb = seg.get(10 + r).copied().unwrap_or(0xFF);
            precincts.push((pb & 0x0F, pb >> 4));
        }
    } else {
        precincts.resize(decomp_levels + 1, (15, 15));
    }
    Some(CodingStyle {
        prog_order,
        layers,
        mct,
        decomp_levels,
        xcb,
        ycb,
        cb_style,
        reversible_53,
        has_sop: (scod & 0x02) != 0,
        has_eph: (scod & 0x04) != 0,
        precincts,
    })
}

fn parse_coc(seg: &[u8], num_comps: usize, base: &CodingStyle) -> Option<(usize, CodingStyle)> {
    let (comp_idx, off) =
        if num_comps < 257 { (usize::from(*seg.first()?), 1usize) } else { (usize::from(read_u16(seg, 0)?), 2usize) };
    if seg.len() < off + 6 {
        return None;
    }
    let scoc = seg[off];
    let decomp_levels = usize::from(seg[off + 1]).min(10);
    let xcb = usize::from(seg[off + 2] & 0x0F).saturating_add(2).min(10);
    let ycb = usize::from(seg[off + 3] & 0x0F).saturating_add(2).min(10);
    let cb_style = seg[off + 4];
    let reversible_53 = seg[off + 5] == 1;
    let mut precincts = Vec::with_capacity(decomp_levels + 1);
    if (scoc & 0x01) != 0 {
        for r in 0..=decomp_levels {
            let pb = seg.get(off + 6 + r).copied().unwrap_or(0xFF);
            precincts.push((pb & 0x0F, pb >> 4));
        }
    } else {
        precincts.resize(decomp_levels + 1, (15, 15));
    }
    let mut cs = base.clone();
    cs.decomp_levels = decomp_levels;
    cs.xcb = xcb;
    cs.ycb = ycb;
    cs.cb_style = cb_style;
    cs.reversible_53 = reversible_53;
    cs.precincts = precincts;
    Some((comp_idx, cs))
}

fn parse_qcd(seg: &[u8]) -> Option<QuantStyle> {
    let sqcd = *seg.first()?;
    let style = sqcd & 0x1F;
    let guard_bits = usize::from(sqcd >> 5);
    let body = &seg[1..];
    let mut entries = Vec::new();
    match style {
        0 => {
            for &b in body {
                entries.push((usize::from(b >> 3), 0));
            }
        }
        1 | 2 => {
            for &chunk in body.as_chunks::<2>().0 {
                let v = u16::from_be_bytes(chunk);
                entries.push((usize::from(v >> 11), v & 0x07FF));
            }
        }
        _ => return None,
    }
    Some(QuantStyle { style, guard_bits, entries })
}

fn parse_qcc(seg: &[u8], num_comps: usize) -> Option<(usize, QuantStyle)> {
    let (comp_idx, off) =
        if num_comps < 257 { (usize::from(*seg.first()?), 1usize) } else { (usize::from(read_u16(seg, 0)?), 2usize) };
    Some((comp_idx, parse_qcd(seg.get(off..)?)?))
}

/// Packet header bit reader handling ISO 15444-1 B.10.1 `0xFF` bit-stuffing.
struct PacketReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u8,
    bits_left: u8,
    last_was_ff: bool,
}

impl<'a> PacketReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, bit_buf: 0, bits_left: 0, last_was_ff: false }
    }

    fn read_bit(&mut self) -> Option<u32> {
        if self.bits_left == 0 {
            let b = *self.data.get(self.pos)?;
            self.pos += 1;
            self.bit_buf = b;
            self.bits_left = if self.last_was_ff { 7 } else { 8 };
            self.last_was_ff = b == 0xFF;
        }
        self.bits_left -= 1;
        Some(u32::from((self.bit_buf >> self.bits_left) & 1))
    }

    fn read_bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.read_bit()?;
        }
        Some(v)
    }

    fn align_byte(&mut self) {
        if self.last_was_ff && self.pos < self.data.len() {
            // Stuffed bit sits in the MSB of the next byte; consume the byte cleanly.
            self.pos += 1;
        }
        self.bits_left = 0;
        self.bit_buf = 0;
        self.last_was_ff = false;
    }

    fn skip_sop(&mut self) {
        if self.data.get(self.pos..self.pos + 2) == Some(&[0xFF, 0x91]) && self.pos + 6 <= self.data.len() {
            self.pos += 6;
        }
    }

    fn skip_eph(&mut self) {
        if self.data.get(self.pos..self.pos + 2) == Some(&[0xFF, 0x92]) {
            self.pos += 2;
        }
    }

    fn take_bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.data.len() {
            return None;
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Some(s)
    }
}

struct TagTreeLevel {
    w: usize,
    nodes: Vec<(u32, bool)>,
}

/// ISO 15444-1 B.10.2 Tag Tree for codeblock inclusion & zero-bitplane counts.
struct TagTree {
    levels: Vec<TagTreeLevel>,
}

impl TagTree {
    fn new(w: usize, h: usize) -> Self {
        let mut levels = Vec::new();
        let (mut cw, mut ch) = (w.max(1), h.max(1));
        loop {
            levels.push(TagTreeLevel { w: cw, nodes: vec![(0, false); cw * ch] });
            if cw == 1 && ch == 1 {
                break;
            }
            cw = cw.div_ceil(2);
            ch = ch.div_ceil(2);
        }
        Self { levels }
    }

    /// Decodes leaf `(x, y)` up to `threshold` (`u32::MAX` to decode exact value).
    fn decode(&mut self, reader: &mut PacketReader<'_>, x: usize, y: usize, threshold: u32) -> Option<u32> {
        let n_lvls = self.levels.len();
        let mut coords = [(0usize, 0usize); 16];
        let (mut cx, mut cy) = (x, y);
        for slot in coords.iter_mut().take(n_lvls) {
            *slot = (cx, cy);
            cx >>= 1;
            cy >>= 1;
        }
        let mut low = 0u32;
        for lvl in (0..n_lvls).rev() {
            let level = &mut self.levels[lvl];
            let (nx, ny) = coords[lvl];
            let idx = ny * level.w + nx;
            let nodes = &mut level.nodes;
            if nodes[idx].0 < low {
                nodes[idx].0 = low;
            }
            while !nodes[idx].1 && nodes[idx].0 < threshold {
                if reader.read_bit()? == 1 {
                    nodes[idx].1 = true;
                } else {
                    nodes[idx].0 += 1;
                }
            }
            low = nodes[idx].0;
            if !nodes[idx].1 && low >= threshold {
                return Some(low);
            }
        }
        Some(low)
    }
}

fn read_num_passes(r: &mut PacketReader<'_>) -> Option<usize> {
    if r.read_bit()? == 0 {
        return Some(1);
    }
    if r.read_bit()? == 0 {
        return Some(2);
    }
    let two = r.read_bits(2)?;
    if two < 3 {
        return Some(3 + two as usize);
    }
    let five = r.read_bits(5)?;
    if five < 31 {
        return Some(6 + five as usize);
    }
    let seven = r.read_bits(7)?;
    Some(37 + seven as usize)
}

struct CodeblockState {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    included: bool,
    zero_bitplanes: usize,
    lblock: u32,
    total_passes: usize,
    data: Vec<u8>,
}

struct PrecinctSubband {
    cb_indices: Vec<usize>,
    incl_tree: TagTree,
    zbp_tree: TagTree,
    cb_nx: usize,
}

struct SubbandState {
    kind: SubbandKind,
    subband_idx: usize,
    res_level: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    codeblocks: Vec<CodeblockState>,
    precincts: Vec<PrecinctSubband>,
}

struct TilePartAccum {
    cod: Option<CodingStyle>,
    cocs: Vec<(usize, CodingStyle)>,
    qcd: Option<QuantStyle>,
    qccs: Vec<(usize, QuantStyle)>,
    bitstream: Vec<u8>,
}

fn decode_codestream(cs: &[u8], max_pixels: usize) -> Option<(u32, u32, Vec<u8>)> {
    if !cs.starts_with(&[0xFF, 0x4F]) {
        return None;
    }
    let mut pos = 2usize;
    let mut siz: Option<SizInfo> = None;
    let mut main_cod: Option<CodingStyle> = None;
    let mut main_cocs: Vec<(usize, CodingStyle)> = Vec::new();
    let mut main_qcd: Option<QuantStyle> = None;
    let mut main_qccs: Vec<(usize, QuantStyle)> = Vec::new();
    let mut tiles: Vec<TilePartAccum> = Vec::new();

    // Parse main header + all tile-parts.
    while pos + 2 <= cs.len() {
        if cs[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = cs[pos + 1];
        pos += 2;
        if marker == 0xD9 {
            break; // EOC
        }
        if marker == 0x4F || marker == 0x92 {
            continue;
        }
        let seg_len = read_u16(cs, pos)? as usize;
        if seg_len < 2 || pos + seg_len > cs.len() {
            break;
        }
        let seg = &cs[pos + 2..pos + seg_len];
        match marker {
            0x51 => siz = parse_siz(seg),
            0x52 => main_cod = parse_cod(seg),
            0x53 => {
                if let (Some(sz), Some(base)) = (&siz, &main_cod) {
                    if let Some(c) = parse_coc(seg, sz.comps.len(), base) {
                        main_cocs.push(c);
                    }
                }
            }
            0x5C => main_qcd = parse_qcd(seg),
            0x5D => {
                if let Some(sz) = &siz {
                    if let Some(q) = parse_qcc(seg, sz.comps.len()) {
                        main_qccs.push(q);
                    }
                }
            }
            0x90 => {
                // SOT: tile-part header follows until SOD (0xFF93).
                if seg.len() < 8 {
                    break;
                }
                let sot_start = pos - 2;
                let isot = read_u16(seg, 0)? as usize;
                let psot = read_u32(seg, 2)? as usize;
                let tile_end = if psot == 0 { cs.len() } else { (sot_start + psot).min(cs.len()) };
                let num_tiles = siz.as_ref().map_or(1, |s| {
                    let nx = div_ceil(s.xsiz - s.xtosiz, s.xtsiz).max(1) as usize;
                    let ny = div_ceil(s.ysiz - s.ytosiz, s.ytsiz).max(1) as usize;
                    nx.saturating_mul(ny).min(4096)
                });
                if tiles.len() < num_tiles {
                    tiles.resize_with(num_tiles, || TilePartAccum {
                        cod: None,
                        cocs: Vec::new(),
                        qcd: None,
                        qccs: Vec::new(),
                        bitstream: Vec::new(),
                    });
                }
                pos += seg_len;
                // Read tile-part header markers until SOD (FF 93).
                while pos + 2 <= tile_end {
                    if cs[pos] != 0xFF {
                        break;
                    }
                    let tm = cs[pos + 1];
                    pos += 2;
                    if tm == 0x93 {
                        // SOD: remainder up to tile_end is packet bitstream.
                        if isot < tiles.len() && pos <= tile_end {
                            tiles[isot].bitstream.extend_from_slice(&cs[pos..tile_end]);
                        }
                        break;
                    }
                    let tlen = read_u16(cs, pos)? as usize;
                    if tlen < 2 || pos + tlen > tile_end {
                        break;
                    }
                    let tseg = &cs[pos + 2..pos + tlen];
                    if isot < tiles.len() {
                        match tm {
                            0x52 => tiles[isot].cod = parse_cod(tseg),
                            0x53 => {
                                if let (Some(sz), Some(base)) = (&siz, tiles[isot].cod.as_ref().or(main_cod.as_ref())) {
                                    if let Some(c) = parse_coc(tseg, sz.comps.len(), base) {
                                        tiles[isot].cocs.push(c);
                                    }
                                }
                            }
                            0x5C => tiles[isot].qcd = parse_qcd(tseg),
                            0x5D => {
                                if let Some(sz) = &siz {
                                    if let Some(q) = parse_qcc(tseg, sz.comps.len()) {
                                        tiles[isot].qccs.push(q);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    pos += tlen;
                }
                pos = tile_end;
                continue;
            }
            _ => {}
        }
        pos += seg_len;
    }

    let siz = siz?;
    let main_cod = main_cod?;
    let main_qcd = main_qcd?;
    let img_w = (siz.xsiz - siz.xosiz) as usize;
    let img_h = (siz.ysiz - siz.yosiz) as usize;
    if img_w == 0 || img_h == 0 || img_w.checked_mul(img_h).is_none_or(|p| p > max_pixels) {
        return None;
    }

    let ntx = div_ceil(siz.xsiz - siz.xtosiz, siz.xtsiz).max(1) as usize;
    let nty = div_ceil(siz.ysiz - siz.ytosiz, siz.ytsiz).max(1) as usize;
    let mut rgba = vec![255u8; img_w * img_h * 4];

    for ty in 0..nty {
        for tx in 0..ntx {
            let tid = ty * ntx + tx;
            let Some(tile) = tiles.get(tid) else { continue };
            if tile.bitstream.is_empty() {
                continue;
            }
            let tx0 = siz.xosiz.max(siz.xtosiz + tx as i32 * siz.xtsiz);
            let ty0 = siz.yosiz.max(siz.ytosiz + ty as i32 * siz.ytsiz);
            let tx1 = siz.xsiz.min(siz.xtosiz + (tx as i32 + 1) * siz.xtsiz);
            let ty1 = siz.ysiz.min(siz.ytosiz + (ty as i32 + 1) * siz.ytsiz);
            if tx1 <= tx0 || ty1 <= ty0 {
                continue;
            }

            let tile_cod = tile.cod.as_ref().unwrap_or(&main_cod);
            let tile_qcd = tile.qcd.as_ref().unwrap_or(&main_qcd);
            let num_comps = siz.comps.len();
            let mut comp_cods: Vec<CodingStyle> = vec![tile_cod.clone(); num_comps];
            for (ci, c) in &main_cocs {
                if *ci < num_comps {
                    comp_cods[*ci] = c.clone();
                }
            }
            for (ci, c) in &tile.cocs {
                if *ci < num_comps {
                    comp_cods[*ci] = c.clone();
                }
            }
            let mut comp_qcds: Vec<QuantStyle> = vec![tile_qcd.clone(); num_comps];
            for (ci, q) in &main_qccs {
                if *ci < num_comps {
                    comp_qcds[*ci] = q.clone();
                }
            }
            for (ci, q) in &tile.qccs {
                if *ci < num_comps {
                    comp_qcds[*ci] = q.clone();
                }
            }

            decode_tile(&siz, tile, tile_cod, &comp_cods, &comp_qcds, (tx0, ty0, tx1, ty1), img_w, &mut rgba);
        }
    }
    Some((img_w as u32, img_h as u32, rgba))
}

#[allow(clippy::too_many_arguments)]
fn decode_tile(
    siz: &SizInfo,
    tile: &TilePartAccum,
    tile_cod: &CodingStyle,
    comp_cods: &[CodingStyle],
    comp_qcds: &[QuantStyle],
    bounds: (i32, i32, i32, i32),
    img_w: usize,
    rgba: &mut [u8],
) {
    let (tx0, ty0, tx1, ty1) = bounds;
    let num_comps = siz.comps.len();

    // Build per-component resolution/subband/precinct/codeblock hierarchies.
    // `comp_res[c][r]` = `(num_precincts, subbands_at_res)`
    let mut comp_res: Vec<Vec<(usize, Vec<SubbandState>)>> = Vec::with_capacity(num_comps);
    let mut max_res = 0usize;
    let mut max_precincts = 0usize;

    for c in 0..num_comps {
        let ci = siz.comps[c];
        let cod = &comp_cods[c];
        let tcx0 = div_ceil(tx0, ci.xrsiz);
        let tcy0 = div_ceil(ty0, ci.yrsiz);
        let tcx1 = div_ceil(tx1, ci.xrsiz);
        let tcy1 = div_ceil(ty1, ci.yrsiz);
        let nl = cod.decomp_levels;
        max_res = max_res.max(nl + 1);

        let mut res_list = Vec::with_capacity(nl + 1);
        let mut sub_idx = 0usize;
        for r in 0..=nl {
            let r_shift = (nl - r) as u32;
            let trx0 = div_ceil(tcx0, 1 << r_shift);
            let try0 = div_ceil(tcy0, 1 << r_shift);
            let trx1 = div_ceil(tcx1, 1 << r_shift);
            let try1 = div_ceil(tcy1, 1 << r_shift);
            let (ppx, ppy) = cod.precincts.get(r).copied().unwrap_or((15, 15));
            let (ppx_u, ppy_u) = (u32::from(ppx), u32::from(ppy));
            let npx =
                if trx1 > trx0 { (floor_shr(trx1 - 1, ppx_u) - floor_shr(trx0, ppx_u) + 1).max(0) as usize } else { 0 };
            let npy =
                if try1 > try0 { (floor_shr(try1 - 1, ppy_u) - floor_shr(try0, ppy_u) + 1).max(0) as usize } else { 0 };
            let n_prec = npx * npy;
            max_precincts = max_precincts.max(n_prec);

            let kinds: &[(SubbandKind, i32, i32)] = if r == 0 {
                &[(SubbandKind::Ll, 0, 0)]
            } else {
                &[(SubbandKind::Hl, 1, 0), (SubbandKind::Lh, 0, 1), (SubbandKind::Hh, 1, 1)]
            };
            let nb = if r == 0 { nl } else { nl + 1 - r };
            let denom = 1i32 << nb;
            let half = if nb > 0 { 1i32 << (nb - 1) } else { 0 };
            let eff_ppx = if r == 0 { ppx_u } else { ppx_u.saturating_sub(1) };
            let eff_ppy = if r == 0 { ppy_u } else { ppy_u.saturating_sub(1) };
            let cb_w = 1i32 << (cod.xcb as u32).min(eff_ppx);
            let cb_h = 1i32 << (cod.ycb as u32).min(eff_ppy);
            let prec_sb_w = 1i32 << eff_ppx;
            let prec_sb_h = 1i32 << eff_ppy;
            let px0_grid = floor_shr(trx0, ppx_u);
            let py0_grid = floor_shr(try0, ppy_u);

            let mut sbs = Vec::with_capacity(kinds.len());
            for &(kind, xob, yob) in kinds {
                let tbx0 = div_ceil(tcx0 - half * xob, denom);
                let tby0 = div_ceil(tcy0 - half * yob, denom);
                let tbx1 = div_ceil(tcx1 - half * xob, denom);
                let tby1 = div_ceil(tcy1 - half * yob, denom);

                let mut codeblocks = Vec::new();
                let mut precincts = Vec::with_capacity(n_prec);
                for py in 0..npy {
                    for px in 0..npx {
                        let p_x0 = ((px0_grid + px as i32) * prec_sb_w).max(tbx0);
                        let p_y0 = ((py0_grid + py as i32) * prec_sb_h).max(tby0);
                        let p_x1 = ((px0_grid + px as i32 + 1) * prec_sb_w).min(tbx1);
                        let p_y1 = ((py0_grid + py as i32 + 1) * prec_sb_h).min(tby1);
                        let mut cb_indices = Vec::new();
                        let (mut cb_nx, mut cb_ny) = (0usize, 0usize);
                        if p_x1 > p_x0 && p_y1 > p_y0 {
                            let cbx0 = floor_shr(p_x0, cb_w.trailing_zeros());
                            let cby0 = floor_shr(p_y0, cb_h.trailing_zeros());
                            let cbx1 = floor_shr(p_x1 - 1, cb_w.trailing_zeros());
                            let cby1 = floor_shr(p_y1 - 1, cb_h.trailing_zeros());
                            cb_nx = (cbx1 - cbx0 + 1).max(0) as usize;
                            cb_ny = (cby1 - cby0 + 1).max(0) as usize;
                            for cy in cby0..=cby1 {
                                for cx in cbx0..=cbx1 {
                                    let x0 = (cx * cb_w).max(p_x0);
                                    let y0 = (cy * cb_h).max(p_y0);
                                    let x1 = ((cx + 1) * cb_w).min(p_x1);
                                    let y1 = ((cy + 1) * cb_h).min(p_y1);
                                    let idx = codeblocks.len();
                                    codeblocks.push(CodeblockState {
                                        x0,
                                        y0,
                                        x1,
                                        y1,
                                        included: false,
                                        zero_bitplanes: 0,
                                        lblock: 3,
                                        total_passes: 0,
                                        data: Vec::new(),
                                    });
                                    cb_indices.push(idx);
                                }
                            }
                        }
                        precincts.push(PrecinctSubband {
                            cb_indices,
                            incl_tree: TagTree::new(cb_nx, cb_ny),
                            zbp_tree: TagTree::new(cb_nx, cb_ny),
                            cb_nx,
                        });
                    }
                }
                sbs.push(SubbandState {
                    kind,
                    subband_idx: sub_idx,
                    res_level: r,
                    x0: tbx0,
                    y0: tby0,
                    x1: tbx1,
                    y1: tby1,
                    codeblocks,
                    precincts,
                });
                sub_idx += 1;
            }
            res_list.push((n_prec, sbs));
        }
        comp_res.push(res_list);
    }

    // Parse packets according to progression order (LRCP=0, RLCP=1, RPCL=2, PCRL=3, CPRL=4).
    let mut reader = PacketReader::new(&tile.bitstream);
    let layers = tile_cod.layers;
    let read_packet = |reader: &mut PacketReader<'_>,
                       c: usize,
                       r: usize,
                       p: usize,
                       l: usize,
                       comp_res: &mut [Vec<(usize, Vec<SubbandState>)>]|
     -> Option<()> {
        let (n_prec, ref mut sbs) = comp_res.get_mut(c)?.get_mut(r)?;
        if p >= *n_prec {
            return Some(());
        }
        if tile_cod.has_sop {
            reader.skip_sop();
        }
        let non_empty = reader.read_bit()?;
        if non_empty == 0 {
            reader.align_byte();
            if tile_cod.has_eph {
                reader.skip_eph();
            }
            return Some(());
        }
        let mut pending: Vec<(usize, usize, usize, usize)> = Vec::new(); // (sb_i, cb_i, passes, byte_len)
        for (sb_i, sb) in sbs.iter_mut().enumerate() {
            let prec = &mut sb.precincts[p];
            if prec.cb_nx == 0 {
                continue;
            }
            for (local_i, &cb_i) in prec.cb_indices.iter().enumerate() {
                let lx = local_i % prec.cb_nx;
                let ly = local_i / prec.cb_nx;
                let cb = &mut sb.codeblocks[cb_i];
                let inc = if !cb.included {
                    let v = prec.incl_tree.decode(reader, lx, ly, (l + 1) as u32)?;
                    if v <= l as u32 {
                        cb.included = true;
                        cb.zero_bitplanes = prec.zbp_tree.decode(reader, lx, ly, u32::MAX)? as usize;
                        true
                    } else {
                        false
                    }
                } else {
                    reader.read_bit()? == 1
                };
                if !inc {
                    continue;
                }
                let passes = read_num_passes(reader)?;
                while reader.read_bit()? == 1 {
                    cb.lblock += 1;
                }
                let extra_bits = usize::BITS - 1 - passes.leading_zeros();
                let len = reader.read_bits(cb.lblock + extra_bits)? as usize;
                pending.push((sb_i, cb_i, passes, len));
            }
        }
        reader.align_byte();
        if tile_cod.has_eph {
            reader.skip_eph();
        }
        for (sb_i, cb_i, passes, byte_len) in pending {
            let chunk = reader.take_bytes(byte_len)?;
            let cb = &mut sbs[sb_i].codeblocks[cb_i];
            cb.total_passes += passes;
            cb.data.extend_from_slice(chunk);
        }
        Some(())
    };

    'pkt: {
        match tile_cod.prog_order {
            // 0: LRCP
            0 => {
                for l in 0..layers {
                    for r in 0..max_res {
                        for c in 0..num_comps {
                            let np = comp_res[c].get(r).map_or(0, |x| x.0);
                            for p in 0..np {
                                if read_packet(&mut reader, c, r, p, l, &mut comp_res).is_none() {
                                    break 'pkt;
                                }
                            }
                        }
                    }
                }
            }
            // 1: RLCP
            1 => {
                for r in 0..max_res {
                    for l in 0..layers {
                        for c in 0..num_comps {
                            let np = comp_res[c].get(r).map_or(0, |x| x.0);
                            for p in 0..np {
                                if read_packet(&mut reader, c, r, p, l, &mut comp_res).is_none() {
                                    break 'pkt;
                                }
                            }
                        }
                    }
                }
            }
            // 2: RPCL
            2 => {
                for r in 0..max_res {
                    for p in 0..max_precincts {
                        for c in 0..num_comps {
                            for l in 0..layers {
                                if read_packet(&mut reader, c, r, p, l, &mut comp_res).is_none() {
                                    break 'pkt;
                                }
                            }
                        }
                    }
                }
            }
            // 3: PCRL
            3 => {
                for p in 0..max_precincts {
                    for c in 0..num_comps {
                        for r in 0..comp_res[c].len() {
                            for l in 0..layers {
                                if read_packet(&mut reader, c, r, p, l, &mut comp_res).is_none() {
                                    break 'pkt;
                                }
                            }
                        }
                    }
                }
            }
            // 4: CPRL
            _ => {
                for c in 0..num_comps {
                    for p in 0..max_precincts {
                        for r in 0..comp_res[c].len() {
                            for l in 0..layers {
                                if read_packet(&mut reader, c, r, p, l, &mut comp_res).is_none() {
                                    break 'pkt;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Reconstruct each tile-component via Tier-1 EBCOT + 2D inverse DWT.
    let mut comp_planes: Vec<(usize, usize, Vec<f32>)> = Vec::with_capacity(num_comps);
    for c in 0..num_comps {
        let ci = siz.comps[c];
        let cod = &comp_cods[c];
        let qcd = &comp_qcds[c];
        let tcx0 = div_ceil(tx0, ci.xrsiz);
        let tcy0 = div_ceil(ty0, ci.yrsiz);
        let nl = cod.decomp_levels;

        let decode_sb = |sb: &SubbandState| -> (usize, usize, Vec<f32>) {
            let sw = (sb.x1 - sb.x0).max(0) as usize;
            let sh = (sb.y1 - sb.y0).max(0) as usize;
            let mut buf = vec![0.0f32; sw * sh];
            if sw == 0 || sh == 0 {
                return (sw, sh, buf);
            }
            let (exp, mant) = qcd.subband_params(sb.subband_idx, nl, sb.res_level);
            let max_bp = (qcd.guard_bits + exp).saturating_sub(1);
            let gain_bits: i32 = match sb.kind {
                SubbandKind::Ll => 0,
                SubbandKind::Hl | SubbandKind::Lh => 1,
                SubbandKind::Hh => 2,
            };
            let rb = i32::from(ci.precision) + gain_bits;
            let step = (2.0f32).powi(rb - exp as i32) * (1.0 + f32::from(mant) / 2048.0);
            for cb in &sb.codeblocks {
                let cw = (cb.x1 - cb.x0).max(0) as usize;
                let ch = (cb.y1 - cb.y0).max(0) as usize;
                if cw == 0 || ch == 0 || cb.total_passes == 0 {
                    continue;
                }
                let coeffs = decode_codeblock(
                    &cb.data,
                    cw,
                    ch,
                    sb.kind,
                    cb.total_passes,
                    cb.zero_bitplanes,
                    max_bp,
                    step,
                    cod.reversible_53,
                    cod.cb_style,
                );
                let ox = (cb.x0 - sb.x0) as usize;
                let oy = (cb.y0 - sb.y0) as usize;
                for y in 0..ch {
                    let dst = (oy + y) * sw + ox;
                    let src = y * cw;
                    buf[dst..dst + cw].copy_from_slice(&coeffs[src..src + cw]);
                }
            }
            (sw, sh, buf)
        };

        let (mut cur_w, mut cur_h, mut cur_ll) = decode_sb(&comp_res[c][0].1[0]);
        for (r, (_, sbs)) in comp_res[c].iter().enumerate().take(nl + 1).skip(1) {
            let (hl_w, _, hl) = decode_sb(&sbs[0]);
            let (_, lh_h, lh) = decode_sb(&sbs[1]);
            let (_, _, hh) = decode_sb(&sbs[2]);
            let r_shift = (nl - r) as u32;
            let trx0 = div_ceil(tcx0, 1 << r_shift);
            let try0 = div_ceil(tcy0, 1 << r_shift);
            let cas_x = (trx0 & 1) as usize;
            let cas_y = (try0 & 1) as usize;
            cur_ll = idwt_2d_level(&cur_ll, cur_w, cur_h, &hl, hl_w, &lh, lh_h, &hh, cas_x, cas_y, cod.reversible_53);
            cur_w += hl_w;
            cur_h += lh_h;
        }
        comp_planes.push((cur_w, cur_h, cur_ll));
    }

    // Color transform (ICT / RCT) + DC level shift -> RGBA output.
    let tw = (tx1 - tx0) as usize;
    let th = (ty1 - ty0) as usize;
    let dst_ox = (tx0 - siz.xosiz) as usize;
    let dst_oy = (ty0 - siz.yosiz) as usize;
    let shift0 = if siz.comps[0].signed { 0.0 } else { (1u32 << (siz.comps[0].precision - 1)) as f32 };
    let scale0 = 255.0 / ((1u32 << siz.comps[0].precision) - 1).max(1) as f32;
    let sample = |c: usize, x: usize, y: usize| -> f32 {
        let (pw, ph, ref buf) = comp_planes[c];
        if pw == 0 || ph == 0 {
            return 0.0;
        }
        let sx = (x / siz.comps[c].xrsiz as usize).min(pw - 1);
        let sy = (y / siz.comps[c].yrsiz as usize).min(ph - 1);
        buf[sy * pw + sx]
    };

    for y in 0..th {
        let row_base = (dst_oy + y) * img_w + dst_ox;
        for x in 0..tw {
            let (r, g, b, a) = if num_comps >= 3 {
                let c0 = sample(0, x, y);
                let c1 = sample(1, x, y);
                let c2 = sample(2, x, y);
                let (rf, gf, bf) = if tile_cod.mct {
                    if comp_cods[0].reversible_53 {
                        let (yi, cbi, cri) = (c0.round() as i32, c1.round() as i32, c2.round() as i32);
                        let gi = yi - ((cbi + cri) >> 2);
                        ((cri + gi) as f32, gi as f32, (cbi + gi) as f32)
                    } else {
                        (c0 + 1.402 * c2, c0 - 0.344_136 * c1 - 0.714_136 * c2, c0 + 1.772 * c1)
                    }
                } else {
                    (c0, c1, c2)
                };
                let to_u8 = |v: f32| ((v + shift0) * scale0).round().clamp(0.0, 255.0) as u8;
                let a = if num_comps >= 4 { to_u8(sample(3, x, y)) } else { 255 };
                (to_u8(rf), to_u8(gf), to_u8(bf), a)
            } else {
                let v = ((sample(0, x, y) + shift0) * scale0).round().clamp(0.0, 255.0) as u8;
                let a = if num_comps == 2 {
                    ((sample(1, x, y) + shift0) * scale0).round().clamp(0.0, 255.0) as u8
                } else {
                    255
                };
                (v, v, v, a)
            };
            let out = (row_base + x) * 4;
            rgba[out] = r;
            rgba[out + 1] = g;
            rgba[out + 2] = b;
            rgba[out + 3] = a;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idwt_53_roundtrips_constant_signal_for_even_and_odd_parity() {
        let low = [42.0f32; 5];
        let high = [0.0f32; 4];
        let mut out = [0.0f32; 9];
        dwt::idwt_1d_53(&low, &high, 0, &mut out);
        assert!(out.iter().all(|&v| (v - 42.0).abs() < 1e-4), "even parity: {out:?}");

        let low_o = [42.0f32; 4];
        let high_o = [0.0f32; 5];
        dwt::idwt_1d_53(&low_o, &high_o, 1, &mut out);
        assert!(out.iter().all(|&v| (v - 42.0).abs() < 1e-4), "odd parity: {out:?}");
    }

    #[test]
    fn idwt_97_roundtrips_constant_signal() {
        let low = [100.0f32; 4];
        let high = [0.0f32; 4];
        let mut out = [0.0f32; 8];
        dwt::idwt_1d_97(&low, &high, 0, &mut out);
        assert!(out.iter().all(|&v| (v - 100.0).abs() < 0.05), "9-7 DC: {out:?}");
    }

    #[test]
    fn invalid_jpx_returns_none_without_panicking() {
        assert!(decode_jpx(b"", 1024).is_none());
        assert!(decode_jpx(b"\xFF\x4F\xFF\x51\x00\x04\x00\x00", 1024).is_none());
        assert!(decode_jpx(b"\x00\x00\x00\x0CjP  garbage", 1024).is_none());
    }
}
