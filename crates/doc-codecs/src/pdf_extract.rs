//! PDF content stream text & structure extractor -> Markdown (with ToUnicode CMap & Encoding support).

use super::pdf_parser as parser;
use super::CodecDecoded;
use std::collections::HashMap;
use std::sync::Arc;

const MAX_CMAP_RANGE: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PdfFontStyle {
    #[default]
    Regular,
    Bold,
    Italic,
    BoldItalic,
    Mono,
}

#[derive(Default)]
pub(crate) struct PdfFontCache {
    pub(crate) fonts: HashMap<u32, Arc<FontDecoder>>,
    pub(crate) cmaps: HashMap<u32, Arc<ToUnicodeCMap>>,
}

pub fn decode(bytes: &[u8]) -> Result<CodecDecoded, String> {
    let parsed = parser::parse(bytes)?;
    let mut total_budget = 0usize;
    let mut pages_md: Vec<String> = Vec::new();
    let mut font_cache = PdfFontCache::default();
    let mut stream_data = Vec::new();

    if !parsed.page_order.is_empty() {
        for &page_num in &parsed.page_order {
            let Some(page_obj) = parsed.objects.get(&page_num) else { continue };
            let fonts = build_page_fonts(page_obj, &parsed.objects, &mut total_budget, &mut font_cache);
            let refs = parser::content_refs_for_page(&page_obj.dict, &parsed.objects);
            stream_data.clear();
            for r in refs {
                if let Some(obj) = parsed.objects.get(&r) {
                    let chunk = parser::decompress_stream(obj, &mut total_budget)?;
                    stream_data.extend_from_slice(&chunk);
                    stream_data.push(b'\n');
                }
            }
            let text = extract_content_stream(&stream_data, &fonts);
            if !text.trim().is_empty() {
                pages_md.push(text);
            }
        }
    } else {
        // Fallback: scan all streams that contain text blocks (`BT`).
        let empty_fonts = HashMap::new();
        let mut keys: Vec<u32> = parsed.objects.keys().copied().collect();
        keys.sort_unstable();
        for key in keys {
            if let Some(obj) = parsed.objects.get(&key) {
                if obj.stream.is_some() {
                    if let Ok(chunk) = parser::decompress_stream(obj, &mut total_budget) {
                        if parser::contains_token(&chunk, b"BT") {
                            let text = extract_content_stream(&chunk, &empty_fonts);
                            if !text.trim().is_empty() {
                                pages_md.push(text);
                            }
                        }
                    }
                }
            }
        }
    }

    let md = if pages_md.is_empty() {
        String::new()
    } else {
        let mut joined = pages_md.join("\n\n---\n\n");
        if !joined.ends_with('\n') {
            joined.push('\n');
        }
        joined
    };

    let mut warnings = Vec::new();
    if let Some(w) = parsed.encode_warning {
        warnings.push(w);
    }
    if md.trim().is_empty() {
        warnings.push("no extractable text found (PDF may be scanned or image-only)".into());
    }
    if parsed.has_images {
        warnings.push("embedded images and vector layout are not preserved on save".into());
    }
    let lossy = !parsed.created_by_drin || !warnings.is_empty();
    Ok(CodecDecoded { text: md, lossy, warnings, title: parsed.title })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BaseEncoding {
    WinAnsi,
    MacRoman,
    Symbol,
    ZapfDingbats,
    Wingdings,
}

struct CMapRange {
    byte_len: u8,
    lo: u32,
    hi: u32,
    base_dst: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct ToUnicodeCMap {
    /// Maps `(byte_len, code)` -> Unicode string for discrete `bfchar` / array `bfrange` entries.
    map: HashMap<(u8, u32), String>,
    /// Compact contiguous `bfrange` `<lo> <hi> <dst>` entries (avoids expanding up to 4096 Strings).
    ranges: Vec<CMapRange>,
    has_two_byte: bool,
    has_one_byte: bool,
}

impl ToUnicodeCMap {
    fn lookup_range(&self, byte_len: u8, code: u32, out: &mut String) -> bool {
        for r in self.ranges.iter().rev() {
            if r.byte_len == byte_len && code >= r.lo && code <= r.hi {
                let mut dst = r.base_dst.clone();
                increment_be_bytes(&mut dst, code - r.lo);
                out.push_str(&decode_cmap_target(&dst));
                return true;
            }
        }
        false
    }

    fn decode_with_fallback(&self, bytes: &[u8], mut fallback_byte: impl FnMut(u8, &mut String)) -> String {
        let mut out = String::new();
        let mut i = 0;
        while i < bytes.len() {
            if self.has_two_byte && i + 1 < bytes.len() {
                let code = u32::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
                if let Some(s) = self.map.get(&(2, code)) {
                    out.push_str(s);
                    i += 2;
                    continue;
                }
                if self.lookup_range(2, code, &mut out) {
                    i += 2;
                    continue;
                }
            }
            if self.has_one_byte {
                let b = bytes[i];
                let code = u32::from(b);
                if let Some(s) = self.map.get(&(1, code)) {
                    // Some PDF producers (e.g. InDesign) emit `<5F> <FFFD>` in /ToUnicode for standard
                    // printable glyphs like underscore; recover via the font's Differences/base encoding.
                    if s == "\u{FFFD}" && b >= 0x20 {
                        fallback_byte(b, &mut out);
                    } else {
                        out.push_str(s);
                    }
                    i += 1;
                    continue;
                }
                if self.lookup_range(1, code, &mut out) {
                    i += 1;
                    continue;
                }
            }
            if self.has_two_byte && !self.has_one_byte && i + 1 < bytes.len() {
                let code = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
                if let Some(ch) = char::from_u32(u32::from(code)) {
                    out.push(ch);
                }
                i += 2;
            } else {
                fallback_byte(bytes[i], &mut out);
                i += 1;
            }
        }
        out
    }
}

pub(crate) struct FontDecoder {
    cmap: Option<Arc<ToUnicodeCMap>>,
    base: BaseEncoding,
    differences: HashMap<u8, String>,
    pub(crate) style: PdfFontStyle,
    first_char: u32,
    widths: Vec<f32>,
    cid_widths: HashMap<u32, f32>,
    default_width: f32,
    is_cid: bool,
}

impl FontDecoder {
    fn decode_single_byte(&self, b: u8, out: &mut String) {
        if let Some(diff) = self.differences.get(&b) {
            out.push_str(diff);
        } else {
            let ch = match self.base {
                BaseEncoding::WinAnsi => parser::winansi_to_char(b),
                BaseEncoding::MacRoman => macroman_to_char(b),
                BaseEncoding::Symbol => symbol_to_char(b),
                BaseEncoding::ZapfDingbats => dingbats_to_char(b),
                BaseEncoding::Wingdings => wingdings_to_char(b),
            };
            out.push(ch);
        }
    }

    pub(crate) fn decode(&self, bytes: &[u8]) -> String {
        let raw = if let Some(cmap) = &self.cmap {
            cmap.decode_with_fallback(bytes, |b, out| self.decode_single_byte(b, out))
        } else if bytes.starts_with(&[0xFE, 0xFF]) {
            parser::decode_utf16be(&bytes[2..])
        } else {
            let mut out = String::with_capacity(bytes.len());
            for &b in bytes {
                self.decode_single_byte(b, &mut out);
            }
            out
        };
        normalize_pua_symbols(raw, self.base)
    }

    /// Computes horizontal advance in local text-space units using PDF `/Widths` or CID `/W`.
    pub(crate) fn glyph_advance(&self, raw: &[u8], font_size: f32, tc: f32, tw: f32, tz: f32) -> f32 {
        let mut total = 0.0f32;
        let two_byte = self.is_cid || self.cmap.as_ref().is_some_and(|c| c.has_two_byte && !c.has_one_byte);
        if two_byte && raw.len() >= 2 {
            for pair in raw.as_chunks::<2>().0 {
                let code = u32::from(u16::from_be_bytes(*pair));
                let w = self.cid_widths.get(&code).copied().unwrap_or(self.default_width);
                let space_adj = if code == 0x0020 { tw } else { 0.0 };
                total += (w * 0.001 * font_size + tc + space_adj) * tz;
            }
            return total;
        }
        for &b in raw {
            let code = u32::from(b);
            let w = if code >= self.first_char {
                self.widths
                    .get((code - self.first_char) as usize)
                    .copied()
                    .unwrap_or_else(|| fallback_char_width(b, self.style, self.default_width))
            } else {
                fallback_char_width(b, self.style, self.default_width)
            };
            let space_adj = if b == b' ' { tw } else { 0.0 };
            total += (w * 0.001 * font_size + tc + space_adj) * tz;
        }
        total
    }
}

pub(crate) fn fallback_bytes_advance(raw: &[u8], font_size: f32, tc: f32, tw: f32, tz: f32) -> f32 {
    let mut total = 0.0f32;
    for &b in raw {
        let w = fallback_char_width(b, PdfFontStyle::Regular, 556.0);
        let space_adj = if b == b' ' { tw } else { 0.0 };
        total += (w * 0.001 * font_size + tc + space_adj) * tz;
    }
    total
}

fn fallback_char_width(b: u8, style: PdfFontStyle, default_w: f32) -> f32 {
    if style == PdfFontStyle::Mono {
        return 600.0;
    }
    match b {
        b' ' => 278.0,
        b'i' | b'l' | b'I' | b'!' | b'|' | b'.' | b',' | b':' | b';' | b'\'' | b'`' => 278.0,
        b'j' | b'f' | b'r' | b't' | b'(' | b')' | b'[' | b']' | b'-' | b'/' => 333.0,
        b'm' | b'w' | b'M' | b'W' => 833.0,
        b'A'..=b'Z' => 667.0,
        b'a'..=b'z' | b'0'..=b'9' => 556.0,
        _ => default_w,
    }
}

pub(crate) fn build_page_fonts(
    page_obj: &parser::PdfObj<'_>,
    objects: &HashMap<u32, parser::PdfObj<'_>>,
    total_budget: &mut usize,
    cache: &mut PdfFontCache,
) -> HashMap<Vec<u8>, Arc<FontDecoder>> {
    let Some(res_dict) = find_page_resources(&page_obj.dict, objects) else {
        return HashMap::new();
    };
    build_fonts_from_resources(res_dict, objects, total_budget, cache)
}

pub(crate) fn build_fonts_from_resources(
    res_dict: &[u8],
    objects: &HashMap<u32, parser::PdfObj<'_>>,
    total_budget: &mut usize,
    cache: &mut PdfFontCache,
) -> HashMap<Vec<u8>, Arc<FontDecoder>> {
    let mut fonts = HashMap::new();
    let Some(font_val) = parser::dict_value_slice(res_dict, b"/Font") else {
        return fonts;
    };
    let font_dict = if font_val.starts_with(b"<<") {
        parser::find_dict_end(font_val, 0).map_or(font_val, |e| &font_val[..e])
    } else if let Some(r) = parser::extract_refs(font_val).into_iter().next() {
        let Some(obj) = objects.get(&r) else { return fonts };
        &obj.dict
    } else {
        return fonts;
    };

    // Parse `/F1 3 0 R` or `/F1 << ... >>` entries inside `font_dict`.
    let mut i = if font_dict.starts_with(b"<<") { 2 } else { 0 };
    while i < font_dict.len() {
        while i < font_dict.len() && font_dict[i].is_ascii_whitespace() {
            i += 1;
        }
        if font_dict.get(i..i + 2) == Some(b">>") {
            break;
        }
        if font_dict.get(i) != Some(&b'/') {
            i += 1;
            continue;
        }
        i += 1;
        let name_start = i;
        while i < font_dict.len() && !parser::is_delim_or_ws(font_dict[i]) {
            i += 1;
        }
        let font_name = font_dict[name_start..i].to_vec();
        let rest = parser::skip_ws(&font_dict[i..]);
        i = font_dict.len() - rest.len();
        if rest.starts_with(b"<<") {
            if let Some(end) = parser::find_dict_end(rest, 0) {
                i += end;
                let fd = &rest[..end];
                fonts.insert(font_name, Arc::new(parse_font_decoder(fd, objects, total_budget, cache)));
            }
        } else if let Some((ref_id, consumed)) = parse_ref_prefix(rest) {
            i += consumed;
            if let Some(cached) = cache.fonts.get(&ref_id) {
                fonts.insert(font_name, Arc::clone(cached));
            } else if let Some(obj) = objects.get(&ref_id) {
                let dec = Arc::new(parse_font_decoder(obj.dict.as_ref(), objects, total_budget, cache));
                cache.fonts.insert(ref_id, Arc::clone(&dec));
                fonts.insert(font_name, dec);
            }
        }
    }
    fonts
}

pub(crate) fn find_page_resources<'a>(
    mut dict: &'a [u8],
    objects: &'a HashMap<u32, parser::PdfObj<'a>>,
) -> Option<&'a [u8]> {
    for _ in 0..16 {
        if let Some(res_val) = parser::dict_value_slice(dict, b"/Resources") {
            if res_val.starts_with(b"<<") {
                return Some(parser::find_dict_end(res_val, 0).map_or(res_val, |e| &res_val[..e]));
            }
            if let Some(r) = parser::extract_refs(res_val).into_iter().next() {
                if let Some(obj) = objects.get(&r) {
                    return Some(&obj.dict);
                }
            }
        }
        let parent_id = parser::dict_ref(dict, b"/Parent")?;
        dict = &objects.get(&parent_id)?.dict;
    }
    None
}

pub(crate) fn parse_ref_prefix(slice: &[u8]) -> Option<(u32, usize)> {
    let mut i = 0;
    let num_start = i;
    while i < slice.len() && slice[i].is_ascii_digit() {
        i += 1;
    }
    if i == num_start {
        return None;
    }
    let num = std::str::from_utf8(&slice[num_start..i]).ok()?.parse::<u32>().ok()?;
    while i < slice.len() && slice[i].is_ascii_whitespace() {
        i += 1;
    }
    let g_start = i;
    while i < slice.len() && slice[i].is_ascii_digit() {
        i += 1;
    }
    if i == g_start {
        return None;
    }
    while i < slice.len() && slice[i].is_ascii_whitespace() {
        i += 1;
    }
    if slice.get(i) == Some(&b'R') {
        Some((num, i + 1))
    } else {
        None
    }
}

fn parse_font_decoder(
    font_dict: &[u8],
    objects: &HashMap<u32, parser::PdfObj<'_>>,
    total_budget: &mut usize,
    cache: &mut PdfFontCache,
) -> FontDecoder {
    let cmap = parser::dict_ref(font_dict, b"/ToUnicode").and_then(|id| {
        if let Some(cached) = cache.cmaps.get(&id) {
            return Some(Arc::clone(cached));
        }
        let obj = objects.get(&id)?;
        let bytes = parser::decompress_stream(obj, total_budget).ok()?;
        let parsed = Arc::new(parse_tounicode_cmap(&bytes));
        cache.cmaps.insert(id, Arc::clone(&parsed));
        Some(parsed)
    });

    let mut base = default_base_encoding(font_dict);
    let mut differences = HashMap::new();
    if let Some(enc_val) = parser::dict_value_slice(font_dict, b"/Encoding") {
        if enc_val.starts_with(b"/MacRomanEncoding") {
            base = BaseEncoding::MacRoman;
        } else if enc_val.starts_with(b"/WinAnsiEncoding") {
            base = BaseEncoding::WinAnsi;
        } else {
            let enc_dict = if enc_val.starts_with(b"<<") {
                parser::find_dict_end(enc_val, 0).map(|e| &enc_val[..e])
            } else {
                parser::extract_refs(enc_val).into_iter().next().and_then(|r| objects.get(&r)).map(|o| o.dict.as_ref())
            };
            if let Some(ed) = enc_dict {
                if let Some(be) = parser::dict_value_slice(ed, b"/BaseEncoding") {
                    if be.starts_with(b"/MacRomanEncoding") {
                        base = BaseEncoding::MacRoman;
                    } else if be.starts_with(b"/WinAnsiEncoding") {
                        base = BaseEncoding::WinAnsi;
                    }
                }
                if let Some(diff_val) = parser::dict_value_slice(ed, b"/Differences") {
                    if diff_val.starts_with(b"[") {
                        let end = diff_val.iter().position(|&b| b == b']').unwrap_or(diff_val.len());
                        parse_differences(&diff_val[1..end], &mut differences);
                    }
                }
            }
        }
    }

    let style = detect_font_style(font_dict);
    let is_cid = parser::dict_value_slice(font_dict, b"/Subtype").is_some_and(|s| s.starts_with(b"/Type0"));
    let first_char = parser::dict_usize(font_dict, b"/FirstChar").unwrap_or(0) as u32;
    let widths = parse_simple_widths(font_dict, objects);
    let mut default_width =
        parse_missing_width(font_dict, objects).unwrap_or(if style == PdfFontStyle::Mono { 600.0 } else { 556.0 });
    let mut cid_widths = HashMap::new();
    if is_cid {
        default_width = 1000.0;
        parse_cid_widths(font_dict, objects, &mut cid_widths, &mut default_width);
    }
    FontDecoder { cmap, base, differences, style, first_char, widths, cid_widths, default_width, is_cid }
}

fn parse_simple_widths(font_dict: &[u8], objects: &HashMap<u32, parser::PdfObj<'_>>) -> Vec<f32> {
    let Some(val) = parser::dict_value_slice(font_dict, b"/Widths") else {
        return Vec::new();
    };
    let arr = if val.starts_with(b"[") {
        val
    } else if let Some(r) = parser::extract_refs(val).into_iter().next() {
        let Some(obj) = objects.get(&r) else { return Vec::new() };
        obj.dict.as_ref()
    } else {
        return Vec::new();
    };
    let Some(start) = arr.iter().position(|&b| b == b'[') else { return Vec::new() };
    let end = arr[start + 1..].iter().position(|&b| b == b']').map_or(arr.len(), |p| start + 1 + p);
    parse_f32_list(&arr[start + 1..end], 512)
}

fn parse_missing_width(font_dict: &[u8], objects: &HashMap<u32, parser::PdfObj<'_>>) -> Option<f32> {
    let desc_id = parser::dict_ref(font_dict, b"/FontDescriptor")?;
    let desc = objects.get(&desc_id)?;
    let val = parser::dict_value_slice(&desc.dict, b"/MissingWidth")?;
    parse_f32_list(val, 1).into_iter().next().filter(|w| *w > 0.0 && *w <= 4000.0)
}

fn parse_cid_widths(
    font_dict: &[u8],
    objects: &HashMap<u32, parser::PdfObj<'_>>,
    out: &mut HashMap<u32, f32>,
    default_width: &mut f32,
) {
    let Some(desc_val) = parser::dict_value_slice(font_dict, b"/DescendantFonts") else { return };
    let desc_slice = if desc_val.starts_with(b"[") {
        desc_val
    } else if let Some(r) = parser::extract_refs(desc_val).into_iter().next() {
        let Some(obj) = objects.get(&r) else { return };
        obj.dict.as_ref()
    } else {
        return;
    };
    let Some(cid_id) = parser::extract_refs(desc_slice).into_iter().next() else { return };
    let Some(cid_obj) = objects.get(&cid_id) else { return };
    if let Some(dw_val) = parser::dict_value_slice(&cid_obj.dict, b"/DW") {
        if let Some(dw) = parse_f32_list(dw_val, 1).into_iter().next().filter(|w| *w > 0.0 && *w <= 4000.0) {
            *default_width = dw;
        }
    }
    let Some(w_val) = parser::dict_value_slice(&cid_obj.dict, b"/W") else { return };
    let w_slice = if w_val.starts_with(b"[") {
        w_val
    } else if let Some(r) = parser::extract_refs(w_val).into_iter().next() {
        let Some(obj) = objects.get(&r) else { return };
        obj.dict.as_ref()
    } else {
        return;
    };
    let Some(start) = w_slice.iter().position(|&b| b == b'[') else { return };
    let mut i = start + 1;
    while i < w_slice.len() && out.len() < 16_384 {
        while i < w_slice.len() && w_slice[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= w_slice.len() || w_slice[i] == b']' {
            break;
        }
        let Some((c_first, next1)) = parse_u32_prefix(&w_slice[i..]) else {
            i += 1;
            continue;
        };
        i += next1;
        while i < w_slice.len() && w_slice[i].is_ascii_whitespace() {
            i += 1;
        }
        if w_slice.get(i) == Some(&b'[') {
            i += 1;
            let mut cid = c_first;
            while i < w_slice.len() && w_slice[i] != b']' && out.len() < 16_384 {
                while i < w_slice.len() && w_slice[i].is_ascii_whitespace() {
                    i += 1;
                }
                if w_slice.get(i) == Some(&b']') {
                    break;
                }
                if let Some((w, consumed)) = parse_f32_prefix(&w_slice[i..]) {
                    out.insert(cid, w);
                    cid = cid.saturating_add(1);
                    i += consumed;
                } else {
                    i += 1;
                }
            }
            if w_slice.get(i) == Some(&b']') {
                i += 1;
            }
        } else if let Some((c_last, next2)) = parse_u32_prefix(&w_slice[i..]) {
            i += next2;
            while i < w_slice.len() && w_slice[i].is_ascii_whitespace() {
                i += 1;
            }
            if let Some((w, next3)) = parse_f32_prefix(&w_slice[i..]) {
                i += next3;
                let count = c_last.saturating_sub(c_first).min(4096);
                for off in 0..=count {
                    if out.len() >= 16_384 {
                        break;
                    }
                    out.insert(c_first.saturating_add(off), w);
                }
            }
        }
    }
}

fn parse_f32_list(slice: &[u8], limit: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < slice.len() && out.len() < limit {
        while i < slice.len() && slice[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= slice.len() {
            break;
        }
        if let Some((v, consumed)) = parse_f32_prefix(&slice[i..]) {
            out.push(v);
            i += consumed;
        } else {
            break;
        }
    }
    out
}

fn parse_u32_prefix(slice: &[u8]) -> Option<(u32, usize)> {
    let mut i = 0;
    while i < slice.len() && slice[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    Some((std::str::from_utf8(&slice[..i]).ok()?.parse().ok()?, i))
}

fn parse_f32_prefix(slice: &[u8]) -> Option<(f32, usize)> {
    let mut i = 0;
    if slice.first() == Some(&b'-') || slice.first() == Some(&b'+') {
        i += 1;
    }
    let start = i;
    while i < slice.len() && (slice[i].is_ascii_digit() || slice[i] == b'.') {
        i += 1;
    }
    if i == start {
        return None;
    }
    Some((std::str::from_utf8(&slice[..i]).ok()?.parse().ok()?, i))
}

fn detect_font_style(font_dict: &[u8]) -> PdfFontStyle {
    let Some(val) = parser::dict_value_slice(font_dict, b"/BaseFont") else {
        return PdfFontStyle::Regular;
    };
    let end = val.iter().position(|&b| parser::is_delim_or_ws(b) && b != b'/').unwrap_or(val.len());
    let name = std::str::from_utf8(&val[..end]).unwrap_or("").to_ascii_lowercase();
    if name.contains("courier") || name.contains("mono") || name.contains("consolas") || name.contains("menlo") {
        return PdfFontStyle::Mono;
    }
    let bold = name.contains("bold") || name.contains("black") || name.contains("heavy") || name.contains("semibold");
    let italic = name.contains("italic") || name.contains("oblique") || name.contains("slant");
    match (bold, italic) {
        (true, true) => PdfFontStyle::BoldItalic,
        (true, false) => PdfFontStyle::Bold,
        (false, true) => PdfFontStyle::Italic,
        (false, false) => PdfFontStyle::Regular,
    }
}

fn parse_tounicode_cmap(data: &[u8]) -> ToUnicodeCMap {
    let mut cmap = ToUnicodeCMap::default();
    let mut pos = 0;
    while let Some(start) = parser::find_subslice(data, pos, b"beginbfchar") {
        let body_start = start + 11;
        let end = parser::find_subslice(data, body_start, b"endbfchar").unwrap_or(data.len());
        let body = &data[body_start..end];
        let mut i = 0;
        while let Some((src, next)) = next_hex_token(body, i) {
            let Some((dst, next2)) = next_hex_token(body, next) else { break };
            i = next2;
            if let Some((len, code)) = bytes_to_code(&src) {
                let s = decode_cmap_target(&dst);
                if len == 2 {
                    cmap.has_two_byte = true;
                } else {
                    cmap.has_one_byte = true;
                }
                cmap.map.insert((len, code), s);
            }
        }
        pos = (end + 9).min(data.len());
    }

    pos = 0;
    while let Some(start) = parser::find_subslice(data, pos, b"beginbfrange") {
        let body_start = start + 12;
        let end = parser::find_subslice(data, body_start, b"endbfrange").unwrap_or(data.len());
        let body = &data[body_start..end];
        let mut i = 0;
        while let Some((lo_bytes, next)) = next_hex_token(body, i) {
            let Some((hi_bytes, next2)) = next_hex_token(body, next) else { break };
            let rest = parser::skip_ws(&body[next2..]);
            let after_ws = body.len() - rest.len();
            let Some((len, lo)) = bytes_to_code(&lo_bytes) else {
                i = after_ws;
                continue;
            };
            let Some((_, hi)) = bytes_to_code(&hi_bytes) else {
                i = after_ws;
                continue;
            };
            let count = hi.saturating_sub(lo).min(MAX_CMAP_RANGE);
            if rest.starts_with(b"[") {
                let arr_end = rest.iter().position(|&b| b == b']').unwrap_or(rest.len());
                let arr = &rest[1..arr_end];
                let mut ai = 0;
                for offset in 0..=count {
                    let Some((dst, next_a)) = next_hex_token(arr, ai) else { break };
                    ai = next_a;
                    if len == 2 {
                        cmap.has_two_byte = true;
                    } else {
                        cmap.has_one_byte = true;
                    }
                    cmap.map.insert((len, lo + offset), decode_cmap_target(&dst));
                }
                i = (after_ws + arr_end + 1).min(body.len());
            } else if let Some((dst_start, next3)) = next_hex_token(body, after_ws) {
                i = next3;
                if !dst_start.is_empty() {
                    if len == 2 {
                        cmap.has_two_byte = true;
                    } else {
                        cmap.has_one_byte = true;
                    }
                    cmap.ranges.push(CMapRange {
                        byte_len: len,
                        lo,
                        hi: lo.saturating_add(count),
                        base_dst: dst_start,
                    });
                }
            } else {
                break;
            }
        }
        pos = (end + 10).min(data.len());
    }
    cmap
}

fn next_hex_token(data: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    let mut i = start;
    while i < data.len() && data[i] != b'<' {
        i += 1;
    }
    if i >= data.len() {
        return None;
    }
    let end = data[i + 1..].iter().position(|&b| b == b'>')?;
    let bytes = decode_hex_bytes(&data[i + 1..i + 1 + end]);
    Some((bytes, i + 1 + end + 1))
}

fn bytes_to_code(bytes: &[u8]) -> Option<(u8, u32)> {
    match bytes.len() {
        1 => Some((1, u32::from(bytes[0]))),
        2 => Some((2, u32::from(u16::from_be_bytes([bytes[0], bytes[1]])))),
        _ => None,
    }
}

fn decode_cmap_target(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes.len().is_multiple_of(2) {
        parser::decode_utf16be(bytes)
    } else if bytes.len() == 1 {
        char::from(bytes[0]).to_string()
    } else {
        parser::decode_pdf_bytes(bytes)
    }
}

fn increment_be_bytes(bytes: &mut [u8], add: u32) {
    let mut carry = add;
    for b in bytes.iter_mut().rev() {
        if carry == 0 {
            break;
        }
        let sum = u32::from(*b) + (carry & 0xFF);
        *b = (sum & 0xFF) as u8;
        carry = (carry >> 8) + (sum >> 8);
    }
}

fn parse_differences(slice: &[u8], out: &mut HashMap<u8, String>) {
    let mut i = 0;
    let mut cur_code: u16 = 0;
    while i < slice.len() {
        if slice[i].is_ascii_whitespace() {
            i += 1;
        } else if slice[i].is_ascii_digit() {
            let start = i;
            while i < slice.len() && slice[i].is_ascii_digit() {
                i += 1;
            }
            if let Ok(n) = std::str::from_utf8(&slice[start..i]).unwrap_or("").parse::<u16>() {
                cur_code = n;
            }
        } else if slice[i] == b'/' {
            i += 1;
            let start = i;
            while i < slice.len() && !parser::is_delim_or_ws(slice[i]) {
                i += 1;
            }
            if cur_code <= 255 {
                if let Some(s) = glyph_name_to_str(&slice[start..i]) {
                    out.insert(cur_code as u8, s);
                }
            }
            cur_code = cur_code.saturating_add(1);
        } else {
            i += 1;
        }
    }
}

fn glyph_name_to_str(name: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(name).ok()?;
    if s.len() == 1 {
        return Some(s.to_owned());
    }
    if let Some(hex) = s.strip_prefix("uni") {
        if hex.len() == 4 {
            if let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                return Some(ch.to_string());
            }
        }
    }
    let mapped = match s {
        "space" => " ",
        "exclam" => "!",
        "quotedbl" => "\"",
        "numbersign" => "#",
        "dollar" => "$",
        "percent" => "%",
        "ampersand" => "&",
        "quotesingle" => "'",
        "parenleft" => "(",
        "parenright" => ")",
        "asterisk" => "*",
        "plus" => "+",
        "comma" => ",",
        "hyphen" | "minus" => "-",
        "period" => ".",
        "slash" => "/",
        "zero" => "0",
        "one" => "1",
        "two" => "2",
        "three" => "3",
        "four" => "4",
        "five" => "5",
        "six" => "6",
        "seven" => "7",
        "eight" => "8",
        "nine" => "9",
        "colon" => ":",
        "semicolon" => ";",
        "less" => "<",
        "equal" => "=",
        "greater" => ">",
        "question" => "?",
        "at" => "@",
        "bracketleft" => "[",
        "backslash" => "\\",
        "bracketright" => "]",
        "underscore" => "_",
        "quoteleft" => "‘",
        "quoteright" => "’",
        "quotedblleft" => "“",
        "quotedblright" => "”",
        "endash" => "–",
        "emdash" => "—",
        "bullet" => "•",
        "ellipsis" => "…",
        "Euro" => "€",
        "trademark" => "™",
        "copyright" => "©",
        "registered" => "®",
        "fi" => "fi",
        "fl" => "fl",
        "ff" => "ff",
        "ffi" => "ffi",
        "ffl" => "ffl",
        "aacute" => "á",
        "agrave" => "à",
        "acircumflex" => "â",
        "adieresis" | "auml" => "ä",
        "atilde" => "ã",
        "aring" => "å",
        "ae" => "æ",
        "ccedilla" => "ç",
        "eacute" => "é",
        "egrave" => "è",
        "ecircumflex" => "ê",
        "edieresis" => "ë",
        "iacute" => "í",
        "igrave" => "ì",
        "icircumflex" => "î",
        "idieresis" => "ï",
        "oacute" => "ó",
        "ograve" => "ò",
        "ocircumflex" => "ô",
        "odieresis" | "ouml" => "ö",
        "otilde" => "õ",
        "oslash" => "ø",
        "uacute" => "ú",
        "ugrave" => "ù",
        "ucircumflex" => "û",
        "udieresis" | "uuml" => "ü",
        "ntilde" => "ñ",
        "germandbls" => "ß",
        "Aacute" => "Á",
        "Agrave" => "À",
        "Acircumflex" => "Â",
        "Adieresis" => "Ä",
        "Atilde" => "Ã",
        "Aring" => "Å",
        "AE" => "Æ",
        "Ccedilla" => "Ç",
        "Eacute" => "É",
        "Egrave" => "È",
        "Ecircumflex" => "Ê",
        "Edieresis" => "Ë",
        "Iacute" => "Í",
        "Igrave" => "Ì",
        "Icircumflex" => "Î",
        "Idieresis" => "Ï",
        "Oacute" => "Ó",
        "Ograve" => "Ò",
        "Ocircumflex" => "Ô",
        "Odieresis" => "Ö",
        "Otilde" => "Õ",
        "Oslash" => "Ø",
        "Uacute" => "Ú",
        "Ugrave" => "Ù",
        "Ucircumflex" => "Û",
        "Udieresis" => "Ü",
        "Ntilde" => "Ñ",
        "degree" => "°",
        "plusminus" => "±",
        "multiply" => "×",
        "divide" => "÷",
        "mu" | "micro" => "µ",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "kappa" => "κ",
        "lambda" => "λ",
        "pi" => "π",
        "sigma" => "σ",
        "tau" => "τ",
        "omega" => "ω",
        "Delta" => "Δ",
        "Sigma" => "Σ",
        "Omega" => "Ω",
        "lessequal" => "≤",
        "greaterequal" => "≥",
        "notequal" => "≠",
        "approxequal" => "≈",
        "infinity" => "∞",
        "arrowleft" => "←",
        "arrowup" => "↑",
        "arrowright" => "→",
        "arrowdown" => "↓",
        "arrowboth" => "↔",
        "section" => "§",
        "paragraph" => "¶",
        "ordmasculine" => "º",
        "ordfeminine" => "ª",
        "guillemotleft" => "«",
        "guillemotright" => "»",
        "exclamdown" => "¡",
        "questiondown" => "¿",
        "sterling" => "£",
        "yen" => "¥",
        "cent" => "¢",
        "dagger" => "†",
        "daggerdbl" => "‡",
        "perthousand" => "‰",
        "asciicircum" => "^",
        "asciitilde" => "~",
        "bar" => "|",
        "braceleft" => "{",
        "braceright" => "}",
        "grave" => "`",
        "periodcentered" => "·",
        "onesuperior" => "¹",
        "twosuperior" => "²",
        "threesuperior" => "³",
        "onehalf" => "½",
        "onequarter" => "¼",
        "threequarters" => "¾",
        "nonbreakingspace" | "nbspace" | "thinspace" | "enspace" | "emspace" | "hairspace" | "figurespace"
        | "punctuationspace" => " ",
        "softhyphen" | "sfthyphen" => "-",
        _ => return None,
    };
    Some(mapped.to_owned())
}

fn macroman_to_char(b: u8) -> char {
    if b < 0x80 {
        return b as char;
    }
    const TABLE: [char; 128] = [
        'Ä', 'Å', 'Ç', 'É', 'Ñ', 'Ö', 'Ü', 'á', 'à', 'â', 'ä', 'ã', 'å', 'ç', 'é', 'è', 'ê', 'ë', 'í', 'ì', 'î', 'ï',
        'ñ', 'ó', 'ò', 'ô', 'ö', 'õ', 'ú', 'ù', 'û', 'ü', '†', '°', '¢', '£', '§', '•', '¶', 'ß', '®', '©', '™', '´',
        '¨', '≠', 'Æ', 'Ø', '∞', '±', '≤', '≥', '¥', 'µ', '∂', '∑', '∏', 'π', '∫', 'ª', 'º', 'Ω', 'æ', 'ø', '¿', '¡',
        '¬', '√', 'ƒ', '≈', '∆', '«', '»', '…', '\u{00A0}', 'À', 'Ã', 'Õ', 'Œ', 'œ', '–', '—', '“', '”', '‘', '’', '÷',
        '◊', 'ÿ', 'Ÿ', '⁄', '€', '‹', '›', 'ﬁ', 'ﬂ', '‡', '·', '‚', '„', '‰', 'Â', 'Ê', 'Á', 'Ë', 'È', 'Í', 'Î', 'Ï',
        'Ì', 'Ó', 'Ô', '\u{F8FF}', 'Ò', 'Ú', 'Û', 'Ù', 'ı', 'ˆ', '˜', '¯', '˘', '˙', '˚', '¸', '˝', '˛', 'ˇ',
    ];
    TABLE[(b - 0x80) as usize]
}

fn default_base_encoding(font_dict: &[u8]) -> BaseEncoding {
    let Some(val) = parser::dict_value_slice(font_dict, b"/BaseFont") else {
        return BaseEncoding::WinAnsi;
    };
    let end = val.iter().position(|&b| parser::is_delim_or_ws(b) && b != b'/').unwrap_or(val.len());
    let name = std::str::from_utf8(&val[..end]).unwrap_or("").to_ascii_lowercase();
    if name.contains("wingdings") || name.contains("webdings") {
        BaseEncoding::Wingdings
    } else if name.contains("zapfdingbats") || name.contains("dingbats") {
        BaseEncoding::ZapfDingbats
    } else if name == "/symbol" || name.ends_with("+symbol") || name.ends_with("+symbolmt") {
        BaseEncoding::Symbol
    } else {
        BaseEncoding::WinAnsi
    }
}

fn symbol_to_char(b: u8) -> char {
    match b {
        0x20..=0x40 => b as char,
        0x41 => 'Α',
        0x42 => 'Β',
        0x43 => 'Χ',
        0x44 => 'Δ',
        0x45 => 'Ε',
        0x46 => 'Φ',
        0x47 => 'Γ',
        0x48 => 'Η',
        0x49 => 'Ι',
        0x4B => 'Κ',
        0x4C => 'Λ',
        0x4D => 'Μ',
        0x4E => 'Ν',
        0x4F => 'Ο',
        0x50 => 'Π',
        0x51 => 'Θ',
        0x52 => 'Ρ',
        0x53 => 'Σ',
        0x54 => 'Τ',
        0x55 => 'Υ',
        0x57 => 'Ω',
        0x58 => 'Ξ',
        0x59 => 'Ψ',
        0x5A => 'Ζ',
        0x61 => 'α',
        0x62 => 'β',
        0x63 => 'χ',
        0x64 => 'δ',
        0x65 => 'ε',
        0x66 => 'φ',
        0x67 => 'γ',
        0x68 => 'η',
        0x69 => 'ι',
        0x6B => 'κ',
        0x6C => 'λ',
        0x6D => 'μ',
        0x6E => 'ν',
        0x6F => 'ο',
        0x70 => 'π',
        0x71 => 'θ',
        0x72 => 'ρ',
        0x73 => 'σ',
        0x74 => 'τ',
        0x75 => 'υ',
        0x77 => 'ω',
        0x78 => 'ξ',
        0x79 => 'ψ',
        0x7A => 'ζ',
        0xA3 => '≤',
        0xA5 => '∞',
        0xAB => '↔',
        0xAC => '←',
        0xAD => '↑',
        0xAE => '→',
        0xAF => '↓',
        0xB0 => '°',
        0xB1 => '±',
        0xB3 => '≥',
        0xB4 => '×',
        0xB7 => '•',
        0xB8 => '÷',
        0xB9 => '≠',
        0xBB => '≈',
        0xBC => '…',
        _ => parser::winansi_to_char(b),
    }
}

fn wingdings_to_char(b: u8) -> char {
    match b {
        0x20 => ' ',
        0x2D => '–',
        0x6C | 0x9F => '●',
        0x6D | 0xA1 | 0xA2 | 0xA4 | 0x6F => '○',
        0x6E | 0xA7 => '■',
        0x70..=0x72 | 0xA8 => '□',
        0x75..=0x77 => '◆',
        0xB7 => '•',
        0xD8 | 0xDE | 0xE0 | 0xE2 | 0xE8 | 0xEA | 0xF0 | 0xF2 | 0xAE => '→',
        0xDD | 0xDF | 0xE7 | 0xEF | 0xAC => '←',
        0xE1 | 0xE9 | 0xF1 | 0xAD => '↑',
        0xE3 | 0xEB | 0xF3 | 0xAF => '↓',
        0xF4 | 0xF5 | 0xAB => '↔',
        0xFB | 0xFD => '×',
        0xFC | 0xFE => '✓',
        _ => '•',
    }
}

fn normalize_pua_symbols(s: String, base: BaseEncoding) -> String {
    if !s.chars().any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)) {
        return s;
    }
    s.chars()
        .map(|c| {
            let cp = c as u32;
            if (0xF000..=0xF0FF).contains(&cp) {
                let b = (cp & 0xFF) as u8;
                match base {
                    BaseEncoding::Symbol => symbol_to_char(b),
                    BaseEncoding::ZapfDingbats => dingbats_to_char(b),
                    _ => wingdings_to_char(b),
                }
            } else if (0xE000..=0xF8FF).contains(&cp) {
                // OpenOffice/LibreOffice PUA bullet/arrow ranges (`WingdingsOOEnc`, etc.).
                match cp {
                    0xE00A | 0xE00C | 0xE00E | 0xE014 | 0xE016 | 0xF0E0 => '→',
                    _ => '•',
                }
            } else {
                c
            }
        })
        .collect()
}

fn dingbats_to_char(b: u8) -> char {
    match b {
        0x33 | 0x34 => '✓',
        0x35..=0x38 => '✕',
        0x48..=0x4B => '★',
        0x6C => '●',
        0x6D => '○',
        0x6E..=0x72 => '■',
        0x73 => '▲',
        0x74 => '▼',
        0x75 => '◆',
        0xD4..=0xFE => '→',
        _ => '•',
    }
}

#[derive(Debug)]
struct Line {
    font_size: f32,
    text: String,
}

enum TextChunk {
    Bytes(Vec<u8>),
    Space,
}

fn extract_content_stream(stream: &[u8], fonts: &HashMap<Vec<u8>, Arc<FontDecoder>>) -> String {
    let mut lines: Vec<Line> = Vec::new();
    let mut cur = String::new();
    let mut font_size = 11.0f32;
    let mut current_font: Option<Vec<u8>> = None;
    let mut last_name: Option<Vec<u8>> = None;
    let mut nums: Vec<f32> = Vec::new();
    let mut chunks: Vec<TextChunk> = Vec::new();

    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut cur_x = 0.0f32;
    let mut has_pos = false;

    let flush_line = |cur: &mut String, lines: &mut Vec<Line>, fs: f32| {
        let trimmed = cur.trim();
        if !trimmed.is_empty() {
            lines.push(Line { font_size: fs, text: trimmed.to_owned() });
        }
        cur.clear();
    };

    let decode_bytes = |bytes: &[u8], current_font: &Option<Vec<u8>>| -> String {
        if let Some(fname) = current_font {
            if let Some(decoder) = fonts.get(fname) {
                return decoder.decode(bytes);
            }
        }
        parser::decode_pdf_bytes(bytes)
    };

    let mut i = 0;
    while i < stream.len() {
        let b = stream[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < stream.len() && stream[i] != b'\n' && stream[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let (raw, consumed) = parser::parse_literal_bytes(&stream[i..]);
            chunks.push(TextChunk::Bytes(raw));
            i += consumed.max(1);
            continue;
        }
        if b == b'<' && stream.get(i + 1) != Some(&b'<') {
            if let Some(end) = stream[i + 1..].iter().position(|&c| c == b'>') {
                chunks.push(TextChunk::Bytes(decode_hex_bytes(&stream[i + 1..i + 1 + end])));
                i += end + 2;
                continue;
            }
        }
        if b == b'[' {
            let (tj_chunks, consumed) = parse_tj_array(&stream[i..]);
            chunks.extend(tj_chunks);
            i += consumed.max(1);
            continue;
        }
        if b == b'/' {
            i += 1;
            let start = i;
            while i < stream.len() && !parser::is_delim_or_ws(stream[i]) {
                i += 1;
            }
            last_name = Some(stream[start..i].to_vec());
            continue;
        }
        if b.is_ascii_digit() || b == b'-' || b == b'+' || b == b'.' {
            let start = i;
            i += 1;
            while i < stream.len() && (stream[i].is_ascii_digit() || stream[i] == b'.') {
                i += 1;
            }
            if let Ok(n) = std::str::from_utf8(&stream[start..i]).unwrap_or("").parse::<f32>() {
                nums.push(n);
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'\'' || b == b'"' {
            let start = i;
            i += 1;
            while i < stream.len() && (stream[i].is_ascii_alphanumeric() || stream[i] == b'*') {
                i += 1;
            }
            let op = &stream[start..i];
            match op {
                b"BT" => {
                    tx = 0.0;
                    ty = 0.0;
                    cur_x = 0.0;
                    has_pos = false;
                }
                b"Tf" => {
                    if let Some(name) = last_name.take() {
                        current_font = Some(name);
                    }
                    if let Some(&sz) = nums.last() {
                        if sz > 1.0 && sz < 144.0 {
                            font_size = sz;
                        }
                    }
                }
                b"Tj" | b"TJ" => {
                    for chunk in chunks.drain(..) {
                        match chunk {
                            TextChunk::Bytes(raw) => {
                                let s = decode_bytes(&raw, &current_font);
                                cur_x += s.chars().count() as f32 * font_size * 0.45;
                                cur.push_str(&s);
                            }
                            TextChunk::Space => {
                                if !cur.ends_with(' ') && !cur.is_empty() {
                                    cur.push(' ');
                                    cur_x += font_size * 0.25;
                                }
                            }
                        }
                    }
                }
                b"'" | b"\"" => {
                    flush_line(&mut cur, &mut lines, font_size);
                    for chunk in chunks.drain(..) {
                        match chunk {
                            TextChunk::Bytes(raw) => {
                                let s = decode_bytes(&raw, &current_font);
                                cur_x += s.chars().count() as f32 * font_size * 0.45;
                                cur.push_str(&s);
                            }
                            TextChunk::Space => {
                                if !cur.ends_with(' ') && !cur.is_empty() {
                                    cur.push(' ');
                                }
                            }
                        }
                    }
                }
                b"T*" => {
                    flush_line(&mut cur, &mut lines, font_size);
                    cur_x = tx;
                }
                b"Td" | b"TD" => {
                    if nums.len() >= 2 {
                        let dx = nums[nums.len() - 2];
                        let dy = nums[nums.len() - 1];
                        if dy.abs() > 1.0 {
                            flush_line(&mut cur, &mut lines, font_size);
                            tx += dx;
                            ty += dy;
                            cur_x = tx;
                        } else {
                            let new_x = tx + dx;
                            if has_pos
                                && !cur.is_empty()
                                && !cur.ends_with(' ')
                                && (new_x - cur_x > font_size * 0.22 || dx > font_size * 0.35)
                            {
                                cur.push(' ');
                            }
                            tx = new_x;
                            cur_x = new_x;
                        }
                        has_pos = true;
                    }
                }
                b"Tm" => {
                    if nums.len() >= 6 {
                        let d = nums[nums.len() - 3];
                        let e = nums[nums.len() - 2];
                        let f = nums[nums.len() - 1];
                        let eff_size = if d.abs() > 0.01 && (font_size * d.abs()) < 144.0 {
                            (font_size * d.abs()).max(1.0)
                        } else {
                            font_size
                        };
                        if has_pos && (f - ty).abs() <= (eff_size * 0.4).max(1.5) {
                            if !cur.is_empty() && !cur.ends_with(' ') && (e - cur_x) > eff_size * 0.22 {
                                cur.push(' ');
                            }
                        } else if !cur.is_empty() {
                            flush_line(&mut cur, &mut lines, font_size);
                        }
                        tx = e;
                        ty = f;
                        cur_x = e;
                        has_pos = true;
                    } else if !cur.is_empty() {
                        flush_line(&mut cur, &mut lines, font_size);
                    }
                }
                b"ET" => {
                    flush_line(&mut cur, &mut lines, font_size);
                    has_pos = false;
                }
                _ => {}
            }
            nums.clear();
            chunks.clear();
            continue;
        }
        i += 1;
    }
    flush_line(&mut cur, &mut lines, font_size);

    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.font_size >= 19.0 && !line.text.starts_with('#') {
            out.push_str("# ");
            out.push_str(&line.text);
        } else if line.font_size >= 15.0 && !line.text.starts_with('#') {
            out.push_str("## ");
            out.push_str(&line.text);
        } else if line.font_size >= 13.0 && !line.text.starts_with('#') {
            out.push_str("### ");
            out.push_str(&line.text);
        } else {
            out.push_str(&line.text);
        }
    }
    out
}

fn parse_tj_array(slice: &[u8]) -> (Vec<TextChunk>, usize) {
    let mut out = Vec::new();
    let mut i = 1;
    while i < slice.len() && slice[i] != b']' {
        match slice[i] {
            b'(' => {
                let (raw, consumed) = parser::parse_literal_bytes(&slice[i..]);
                out.push(TextChunk::Bytes(raw));
                i += consumed.max(1);
            }
            b'<' => {
                if let Some(end) = slice[i + 1..].iter().position(|&c| c == b'>') {
                    out.push(TextChunk::Bytes(decode_hex_bytes(&slice[i + 1..i + 1 + end])));
                    i += end + 2;
                } else {
                    break;
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < slice.len() && (slice[i].is_ascii_digit() || slice[i] == b'.') {
                    i += 1;
                }
                if let Ok(adj) = std::str::from_utf8(&slice[start..i]).unwrap_or("").parse::<f32>() {
                    if adj <= -180.0 {
                        out.push(TextChunk::Space);
                    }
                }
            }
            _ => i += 1,
        }
    }
    (out, (i + 1).min(slice.len()))
}

pub(crate) fn decode_hex_bytes(hex: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = hex.iter().copied().filter(u8::is_ascii_hexdigit).collect();
    let mut bytes = Vec::with_capacity(digits.len() / 2 + 1);
    let mut i = 0;
    while i < digits.len() {
        let hi = hex_val(digits[i]);
        let lo = if i + 1 < digits.len() { hex_val(digits[i + 1]) } else { 0 };
        bytes.push((hi << 4) | lo);
        i += 2;
    }
    bytes
}

fn hex_val(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_cmap_across_100_pages_is_cached_and_decodes_cleanly() {
        // Build a synthetic 100-page PDF sharing one large (>400 KiB uncompressed) ToUnicode CMap.
        // Without caching, 100 pages * 400 KiB > 32 MiB MAX_TOTAL_STREAM_BYTES would blow the budget.
        let mut cmap = String::from("1 beginbfrange\n<0041> <005A> <0041>\nendbfrange\n");
        cmap.push_str(&"%".repeat(400 * 1024));
        let cmap_deflated = miniz_oxide::deflate::compress_to_vec_zlib(cmap.as_bytes(), 1);

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let page_count = 100usize;
        // Obj 1: Catalog, Obj 2: Pages, Obj 3: Shared Font, Obj 4: Shared ToUnicode CMap,
        // Obj 5: Shared Content stream, Obj 6..=105: Pages
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let kids: String = (0..page_count).map(|i| format!("{} 0 R ", 6 + i)).collect();
        pdf.extend_from_slice(
            format!("2 0 obj\n<< /Type /Pages /Kids [ {kids}] /Count {page_count} >>\nendobj\n").as_bytes(),
        );
        pdf.extend_from_slice(b"3 0 obj\n<< /Type /Font /Subtype /Type0 /ToUnicode 4 0 R >>\nendobj\n");
        pdf.extend_from_slice(
            format!("4 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", cmap_deflated.len()).as_bytes(),
        );
        pdf.extend_from_slice(&cmap_deflated);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        let content = b"BT /F1 12 Tf <00480049> Tj ET";
        pdf.extend_from_slice(format!("5 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
        pdf.extend_from_slice(content);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        for i in 0..page_count {
            let id = 6 + i;
            pdf.extend_from_slice(
                format!(
                    "{id} 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>\nendobj\n"
                )
                .as_bytes(),
            );
        }
        pdf.extend_from_slice(b"%%EOF\n");

        let decoded = decode(&pdf).expect("100-page PDF with shared CMap must decode without hitting budget");
        assert!(decoded.text.contains("HI"), "expected decoded CMap text, got: {}", decoded.text);
        assert_eq!(decoded.text.matches("HI").count(), page_count);
    }

    #[test]
    fn cmap_fffd_falls_back_to_base_encoding_and_pua_symbols_normalize() {
        let cmap = parse_tounicode_cmap(b"2 beginbfchar\n<5F> <FFFD>\n<41> <0041>\nendbfchar\n");
        let dec = FontDecoder {
            cmap: Some(Arc::new(cmap)),
            base: BaseEncoding::WinAnsi,
            differences: HashMap::new(),
            style: PdfFontStyle::Regular,
            first_char: 0,
            widths: Vec::new(),
            cid_widths: HashMap::new(),
            default_width: 500.0,
            is_cid: false,
        };
        assert_eq!(dec.decode(b"A___A"), "A___A");

        let norm = normalize_pua_symbols("\u{F0B7} item \u{F0E0} next \u{E00A}".to_owned(), BaseEncoding::Wingdings);
        assert_eq!(norm, "• item → next →");
    }
}
