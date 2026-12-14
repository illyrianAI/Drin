//! PDF page resource parsers (`/ExtGState` alpha, `/ColorSpace` spot/ICC),
//! named destinations (`/Dests` & `/Names -> /Dests`), and plain-text URL auto-linkification.

use std::collections::{HashMap, HashSet};

use super::{cmyk_to_rgb, decode_hex_bytes, to_u8_color, PdfDrawOp, PdfLink};
use crate::{
    pdf_extract::parse_ref_prefix,
    pdf_parser::{self as parser, PdfObj},
};

/// Active non-stroking/stroking colorspace tracked by `cs`/`CS` operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ActiveColorSpace {
    #[default]
    Device,
    Gray,
    Rgb,
    Cmyk,
    /// `/Separation` spot color ink RGB at tint = 1.0 (tint = 0.0 is white paper).
    Separation([u8; 3]),
}

/// Evaluates `sc`/`SC`/`scn`/`SCN` numeric operands against the active colorspace.
pub(super) fn eval_color_operands(cs: ActiveColorSpace, nums: &[f32], fallback: [u8; 3]) -> [u8; 3] {
    let n = nums.len();
    if n == 0 {
        return fallback;
    }
    if let ActiveColorSpace::Separation(ink) = cs {
        let t = nums[n - 1].clamp(0.0, 1.0);
        let mix = |ch: u8| ((255.0 * (1.0 - t) + f32::from(ch) * t).clamp(0.0, 255.0)).round() as u8;
        return [mix(ink[0]), mix(ink[1]), mix(ink[2])];
    }
    match n {
        1 => {
            let v = to_u8_color(nums[0]);
            [v, v, v]
        }
        3 => [to_u8_color(nums[0]), to_u8_color(nums[1]), to_u8_color(nums[2])],
        _ if n >= 4 => cmyk_to_rgb(nums[n - 4], nums[n - 3], nums[n - 2], nums[n - 1]),
        _ => fallback,
    }
}

/// Parses `/ExtGState` from a resources dict into `name -> (fill_alpha_u8, stroke_alpha_u8)`.
pub(super) fn parse_ext_gstate_map(
    res_dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
) -> HashMap<Vec<u8>, (Option<u8>, Option<u8>)> {
    let mut map = HashMap::new();
    let Some(gs_val) = parser::dict_value_slice(res_dict, b"/ExtGState") else { return map };
    let gs_dict = if gs_val.starts_with(b"<<") {
        parser::find_dict_end(gs_val, 0).map_or(gs_val, |e| &gs_val[..e])
    } else if let Some(r) = parser::extract_refs(gs_val).into_iter().next() {
        let Some(o) = objects.get(&r) else { return map };
        o.dict.as_ref()
    } else {
        return map;
    };

    for (name, val_dict) in iter_dict_subdicts(gs_dict, objects) {
        let fill_a = parse_dict_f32(val_dict, b"/ca").map(to_u8_color);
        let stroke_a = parse_dict_f32(val_dict, b"/CA").map(to_u8_color);
        if fill_a.is_some() || stroke_a.is_some() {
            map.insert(name, (fill_a, stroke_a));
        }
    }
    map
}

/// Parses `/ColorSpace` from a resources dict into `name -> ActiveColorSpace`.
pub(super) fn parse_colorspace_map(
    res_dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
) -> HashMap<Vec<u8>, ActiveColorSpace> {
    let mut map = HashMap::new();
    let Some(cs_val) = parser::dict_value_slice(res_dict, b"/ColorSpace") else { return map };
    let cs_dict = if cs_val.starts_with(b"<<") {
        parser::find_dict_end(cs_val, 0).map_or(cs_val, |e| &cs_val[..e])
    } else if let Some(r) = parser::extract_refs(cs_val).into_iter().next() {
        let Some(o) = objects.get(&r) else { return map };
        o.dict.as_ref()
    } else {
        return map;
    };

    let mut i = if cs_dict.starts_with(b"<<") { 2 } else { 0 };
    while i < cs_dict.len() && map.len() < 128 {
        while i < cs_dict.len() && cs_dict[i].is_ascii_whitespace() {
            i += 1;
        }
        if cs_dict.get(i..i + 2) == Some(b">>") {
            break;
        }
        if cs_dict.get(i) != Some(&b'/') {
            i += 1;
            continue;
        }
        i += 1;
        let ns = i;
        while i < cs_dict.len() && !parser::is_delim_or_ws(cs_dict[i]) {
            i += 1;
        }
        let name = cs_dict[ns..i].to_vec();
        let rest = parser::skip_ws(&cs_dict[i..]);
        i = cs_dict.len() - rest.len();
        if rest.starts_with(b"[") {
            if let Some(end) = parser::find_array_end(rest, 0) {
                map.insert(name, classify_colorspace_value(&rest[..end], objects));
                i += end;
            }
        } else if rest.starts_with(b"/") {
            let end = rest[1..].iter().position(|&b| parser::is_delim_or_ws(b)).map_or(rest.len(), |p| p + 1);
            map.insert(name, classify_colorspace_value(&rest[..end], objects));
            i += end;
        } else if let Some((ref_id, consumed)) = parse_ref_prefix(rest) {
            i += consumed;
            if let Some(obj) = objects.get(&ref_id) {
                map.insert(name, classify_colorspace_value(parser::skip_ws(&obj.dict), objects));
            }
        }
    }
    map
}

pub(super) fn classify_named_colorspace(name: &[u8]) -> Option<ActiveColorSpace> {
    match name {
        b"DeviceGray" | b"G" | b"CalGray" => Some(ActiveColorSpace::Gray),
        b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(ActiveColorSpace::Rgb),
        b"DeviceCMYK" | b"CMYK" => Some(ActiveColorSpace::Cmyk),
        _ => None,
    }
}

pub(super) fn classify_colorspace_value(val: &[u8], objects: &HashMap<u32, PdfObj<'_>>) -> ActiveColorSpace {
    let v = parser::skip_ws(val);
    if v.starts_with(b"/DeviceGray") || v.starts_with(b"/CalGray") || v.starts_with(b"/G") {
        return ActiveColorSpace::Gray;
    }
    if v.starts_with(b"/DeviceRGB") || v.starts_with(b"/CalRGB") || v.starts_with(b"/RGB") {
        return ActiveColorSpace::Rgb;
    }
    if v.starts_with(b"/DeviceCMYK") || v.starts_with(b"/CMYK") {
        return ActiveColorSpace::Cmyk;
    }
    if v.starts_with(b"[") {
        let inner = parser::skip_ws(&v[1..]);
        if inner.starts_with(b"/ICCBased") {
            if let Some(r) = parser::extract_refs(inner).into_iter().next() {
                if let Some(o) = objects.get(&r) {
                    return match parser::dict_usize(&o.dict, b"/N") {
                        Some(1) => ActiveColorSpace::Gray,
                        Some(4) => ActiveColorSpace::Cmyk,
                        _ => ActiveColorSpace::Rgb,
                    };
                }
            }
            return ActiveColorSpace::Rgb;
        }
        if inner.starts_with(b"/Separation") {
            return parse_separation_ink(inner, objects);
        }
        if inner.starts_with(b"/CalGray") {
            return ActiveColorSpace::Gray;
        }
        if inner.starts_with(b"/CalRGB") {
            return ActiveColorSpace::Rgb;
        }
    }
    ActiveColorSpace::Device
}

fn parse_separation_ink(inner: &[u8], objects: &HashMap<u32, PdfObj<'_>>) -> ActiveColorSpace {
    let after = parser::skip_ws(&inner[b"/Separation".len()..]);
    if after.starts_with(b"/None") {
        return ActiveColorSpace::Separation([255, 255, 255]);
    }
    if after.starts_with(b"/Black") || after.starts_with(b"/All") {
        return ActiveColorSpace::Separation([0, 0, 0]);
    }
    // Check if the tint-transform function dictionary (Type 2 exponential) provides `/C1` ink color.
    let fn_dict = parser::extract_refs(after)
        .into_iter()
        .last()
        .and_then(|id| objects.get(&id))
        .map(|o| o.dict.as_ref())
        .or_else(|| {
            let start = after.windows(2).position(|w| w == b"<<")?;
            let end = parser::find_dict_end(after, start)?;
            Some(&after[start..end])
        });
    if let Some(fd) = fn_dict {
        if let Some(c1) = parser::dict_f32_array(fd, b"/C1") {
            let rgb = match c1.len() {
                1 => {
                    let g = to_u8_color(c1[0]);
                    [g, g, g]
                }
                3 => [to_u8_color(c1[0]), to_u8_color(c1[1]), to_u8_color(c1[2])],
                4 => cmyk_to_rgb(c1[0], c1[1], c1[2], c1[3]),
                _ => [0, 0, 0],
            };
            return ActiveColorSpace::Separation(rgb);
        }
    }
    ActiveColorSpace::Separation([0, 0, 0])
}

/// Builds a map of PDF named destinations (`Catalog /Dests` + `Catalog /Names -> /Dests`) -> page index.
pub(super) fn build_named_dests(
    root_ref: Option<u32>,
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    let Some(root_id) = root_ref else { return out };
    let Some(root) = objects.get(&root_id) else { return out };

    // 1. PDF 1.1 `/Dests` dictionary on Catalog.
    if let Some(dests_val) = parser::dict_value_slice(&root.dict, b"/Dests") {
        let dict = resolve_dict_value(dests_val, objects);
        if let Some(d) = dict {
            parse_dests_dict(d, objects, page_id_to_idx, &mut out);
        }
    }

    // 2. PDF 1.2+ `/Names -> /Dests` name tree on Catalog.
    if let Some(names_val) = parser::dict_value_slice(&root.dict, b"/Names") {
        if let Some(names_dict) = resolve_dict_value(names_val, objects) {
            if let Some(dests_val) = parser::dict_value_slice(names_dict, b"/Dests") {
                if let Some(tree_dict) = resolve_dict_value(dests_val, objects) {
                    let mut visited = HashSet::new();
                    walk_dest_name_tree(tree_dict, objects, page_id_to_idx, 0, &mut visited, &mut out);
                }
            }
        }
    }
    out
}

fn parse_dests_dict(
    dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    out: &mut HashMap<String, usize>,
) {
    let mut i = if dict.starts_with(b"<<") { 2 } else { 0 };
    while i < dict.len() && out.len() < 4096 {
        while i < dict.len() && dict[i].is_ascii_whitespace() {
            i += 1;
        }
        if dict.get(i..i + 2) == Some(b">>") {
            break;
        }
        if dict.get(i) != Some(&b'/') {
            i += 1;
            continue;
        }
        i += 1;
        let ns = i;
        while i < dict.len() && !parser::is_delim_or_ws(dict[i]) {
            i += 1;
        }
        let name = String::from_utf8_lossy(&dict[ns..i]).into_owned();
        let rest = parser::skip_ws(&dict[i..]);
        i = dict.len() - rest.len();
        if let Some((pg, consumed)) = parse_dest_entry_value(rest, objects, page_id_to_idx) {
            out.insert(name, pg);
            i += consumed.max(1);
        }
    }
}

fn walk_dest_name_tree(
    node: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    depth: usize,
    visited: &mut HashSet<u32>,
    out: &mut HashMap<String, usize>,
) {
    if depth >= 16 || out.len() >= 4096 {
        return;
    }
    if let Some(names_val) = parser::dict_value_slice(node, b"/Names") {
        let arr = if names_val.starts_with(b"[") {
            let end = parser::find_array_end(names_val, 0).unwrap_or(names_val.len());
            Some(&names_val[1..end.saturating_sub(1)])
        } else if let Some(r) = parser::extract_refs(names_val).into_iter().next() {
            objects.get(&r).and_then(|o| {
                let d = parser::skip_ws(&o.dict);
                let end = parser::find_array_end(d, 0)?;
                Some(&d[1..end.saturating_sub(1)])
            })
        } else {
            None
        };
        if let Some(arr) = arr {
            let mut i = 0;
            while i < arr.len() && out.len() < 4096 {
                let rest = parser::skip_ws(&arr[i..]);
                i = arr.len() - rest.len();
                if i >= arr.len() {
                    break;
                }
                let (key, k_len) = if rest.starts_with(b"(") {
                    let (s, c) = parser::parse_literal_string(rest);
                    (s, c)
                } else if rest.starts_with(b"<") && !rest.starts_with(b"<<") {
                    let Some(end) = rest[1..].iter().position(|&b| b == b'>') else { break };
                    (parser::decode_pdf_bytes(&decode_hex_bytes(&rest[1..1 + end])), end + 2)
                } else {
                    break;
                };
                i += k_len.max(1);
                let val_rest = parser::skip_ws(&arr[i..]);
                i = arr.len() - val_rest.len();
                if let Some((pg, v_len)) = parse_dest_entry_value(val_rest, objects, page_id_to_idx) {
                    out.insert(key, pg);
                    i += v_len.max(1);
                } else {
                    break;
                }
            }
        }
    }
    if let Some(kids_val) = parser::dict_value_slice(node, b"/Kids") {
        let end = parser::find_array_end(kids_val, 0).unwrap_or(kids_val.len());
        for kid_id in parser::extract_refs(&kids_val[..end]) {
            if visited.insert(kid_id) {
                if let Some(kid_obj) = objects.get(&kid_id) {
                    walk_dest_name_tree(&kid_obj.dict, objects, page_id_to_idx, depth + 1, visited, out);
                }
            }
        }
    }
}

/// Resolves a destination value (array `[page_ref ...]`, dict `<< /D [...] >>`, or indirect ref).
pub(super) fn resolve_dest_array_page(
    val: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
) -> Option<usize> {
    parse_dest_entry_value(parser::skip_ws(val), objects, page_id_to_idx).map(|(pg, _)| pg)
}

fn parse_dest_entry_value(
    val: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
) -> Option<(usize, usize)> {
    if val.starts_with(b"[") {
        let end = parser::find_array_end(val, 0)?;
        let first_ref = parser::extract_refs(&val[1..end.saturating_sub(1)]).into_iter().next()?;
        let pg = page_id_to_idx.get(&first_ref).copied()?;
        return Some((pg, end));
    }
    if val.starts_with(b"<<") {
        let end = parser::find_dict_end(val, 0)?;
        let d = parser::dict_value_slice(&val[..end], b"/D")?;
        let pg = resolve_dest_array_page(d, objects, page_id_to_idx)?;
        return Some((pg, end));
    }
    if let Some((ref_id, consumed)) = parse_ref_prefix(val) {
        let obj = objects.get(&ref_id)?;
        let pg = resolve_dest_array_page(&obj.dict, objects, page_id_to_idx)?;
        return Some((pg, consumed));
    }
    None
}

/// Extracts named destination key from a `/Dest` or `/D` value (PDF name `/foo` or string `(foo)` / `<...>`).
pub(super) fn extract_dest_name(val: &[u8]) -> Option<String> {
    let v = parser::skip_ws(val);
    if v.starts_with(b"/") {
        let end = v[1..].iter().position(|&b| parser::is_delim_or_ws(b)).map_or(v.len(), |p| p + 1);
        return (end > 1).then(|| String::from_utf8_lossy(&v[1..end]).into_owned());
    }
    if v.starts_with(b"(") {
        let (s, c) = parser::parse_literal_string(v);
        return (c > 0 && !s.is_empty()).then_some(s);
    }
    if v.starts_with(b"<") && !v.starts_with(b"<<") {
        let end = v[1..].iter().position(|&b| b == b'>')?;
        let s = parser::decode_pdf_bytes(&decode_hex_bytes(&v[1..1 + end]));
        return (!s.is_empty()).then_some(s);
    }
    None
}

/// Auto-detects plain-text `https://`, `http://`, and `www.` URLs in horizontal `PdfDrawOp::Text`
/// runs (matching Chrome/Edge/Firefox PDF viewers) when no explicit `/Link` annotation covers them.
pub(super) fn auto_detect_text_links(ops: &[PdfDrawOp], links: &mut Vec<PdfLink>) {
    for op in ops {
        if links.len() >= 256 {
            break;
        }
        let PdfDrawOp::Text { x, y, font_size, advance, angle, text, .. } = op else { continue };
        if angle.abs() > 0.05 || text.len() < 7 {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        if !lower.contains("http://") && !lower.contains("https://") && !lower.contains("www.") {
            continue;
        }
        let total_chars = text.chars().count().max(1) as f32;
        let run_w = if *advance > 1.0 { *advance } else { total_chars * font_size * 0.52 };

        let mut search_from = 0usize;
        while search_from < text.len() && links.len() < 256 {
            let tail = &lower[search_from..];
            let next_pos = [tail.find("https://"), tail.find("http://"), tail.find("www.")].into_iter().flatten().min();
            let Some(rel) = next_pos else { break };
            let start_byte = search_from + rel;
            // Ensure `www.` isn't part of a word or already matched inside `https://www.`.
            if start_byte > 0
                && !text[..start_byte]
                    .ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '<' | ':' | ','))
            {
                search_from = start_byte + 4;
                continue;
            }
            let mut end_byte = start_byte;
            for (off, ch) in text[start_byte..].char_indices() {
                if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '{' | '}' | '|') {
                    break;
                }
                end_byte = start_byte + off + ch.len_utf8();
            }
            let raw_url = text[start_byte..end_byte].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\'']);
            search_from = end_byte.max(start_byte + 4);
            if raw_url.len() < 7 || !raw_url.contains('.') {
                continue;
            }
            let uri = if raw_url.to_ascii_lowercase().starts_with("www.") {
                format!("https://{raw_url}")
            } else {
                raw_url.to_owned()
            };
            let start_char = text[..start_byte].chars().count() as f32;
            let url_chars = raw_url.chars().count() as f32;
            let x0 = x + run_w * (start_char / total_chars);
            let x1 = x + run_w * ((start_char + url_chars) / total_chars);
            let rect = [x0, y - font_size * 0.25, x1.max(x0 + font_size), y + font_size * 0.95];

            let overlaps_existing = links
                .iter()
                .any(|l| l.rect[0] < rect[2] && l.rect[2] > rect[0] && l.rect[1] < rect[3] && l.rect[3] > rect[1]);
            if !overlaps_existing {
                links.push(PdfLink { rect, uri: Some(uri), dest_page: None });
            }
        }
    }
}

/// Extracts inline `<< ... >>` annotation dictionaries from an `/Annots [ ... ]` array.
pub(super) fn extract_inline_annot_dicts(annots_slice: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let Some(start) = annots_slice.iter().position(|&b| b == b'[') else { return out };
    let end = parser::find_array_end(annots_slice, start).unwrap_or(annots_slice.len());
    let inner = &annots_slice[start + 1..end.saturating_sub(1)];
    let mut i = 0;
    while i < inner.len() && out.len() < 256 {
        if inner.get(i..i + 2) == Some(b"<<") {
            if let Some(d_end) = parser::find_dict_end(inner, i) {
                out.push(&inner[i..d_end]);
                i = d_end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn resolve_dict_value<'a>(val: &'a [u8], objects: &'a HashMap<u32, PdfObj<'a>>) -> Option<&'a [u8]> {
    let v = parser::skip_ws(val);
    if v.starts_with(b"<<") {
        let end = parser::find_dict_end(v, 0)?;
        Some(&v[..end])
    } else {
        let r = parser::extract_refs(v).into_iter().next()?;
        objects.get(&r).map(|o| o.dict.as_ref())
    }
}

fn iter_dict_subdicts<'a>(dict: &'a [u8], objects: &'a HashMap<u32, PdfObj<'a>>) -> Vec<(Vec<u8>, &'a [u8])> {
    let mut out = Vec::new();
    let mut i = if dict.starts_with(b"<<") { 2 } else { 0 };
    while i < dict.len() && out.len() < 128 {
        while i < dict.len() && dict[i].is_ascii_whitespace() {
            i += 1;
        }
        if dict.get(i..i + 2) == Some(b">>") {
            break;
        }
        if dict.get(i) != Some(&b'/') {
            i += 1;
            continue;
        }
        i += 1;
        let ns = i;
        while i < dict.len() && !parser::is_delim_or_ws(dict[i]) {
            i += 1;
        }
        let name = dict[ns..i].to_vec();
        let rest = parser::skip_ws(&dict[i..]);
        i = dict.len() - rest.len();
        if rest.starts_with(b"<<") {
            if let Some(end) = parser::find_dict_end(rest, 0) {
                out.push((name, &rest[..end]));
                i += end;
            }
        } else if let Some((ref_id, consumed)) = parse_ref_prefix(rest) {
            i += consumed;
            if let Some(obj) = objects.get(&ref_id) {
                out.push((name, obj.dict.as_ref()));
            }
        }
    }
    out
}

fn parse_dict_f32(dict: &[u8], key: &[u8]) -> Option<f32> {
    let val = parser::dict_value_slice(dict, key)?;
    let mut i = 0;
    if val.first() == Some(&b'-') || val.first() == Some(&b'+') {
        i += 1;
    }
    let start = i;
    while i < val.len() && (val[i].is_ascii_digit() || val[i] == b'.') {
        i += 1;
    }
    if i == start {
        return None;
    }
    std::str::from_utf8(&val[..i]).ok()?.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Parsed PDF `/Shading` resource (axial Type 2 / radial Type 3 gradients sampled to sRGB stops).
#[derive(Clone, Debug)]
pub(super) struct PdfShading {
    /// Axial gradient endpoints `[x0, y0, x1, y1]` in shading space (for `/ShadingType 2`).
    pub(super) axial_coords: Option<[f32; 4]>,
    /// Sampled sRGB color ramp (`t = 0.0` at `stops[0]` through `t = 1.0` at `stops.last()`).
    pub(super) stops: Vec<[u8; 3]>,
}

impl PdfShading {
    pub(super) fn color_at(&self, t: f32) -> [u8; 3] {
        if self.stops.is_empty() {
            return [0, 0, 0];
        }
        if self.stops.len() == 1 {
            return self.stops[0];
        }
        let t = t.clamp(0.0, 1.0);
        let scaled = t * (self.stops.len() - 1) as f32;
        let idx = (scaled.floor() as usize).min(self.stops.len() - 2);
        let frac = scaled - idx as f32;
        let a = self.stops[idx];
        let b = self.stops[idx + 1];
        [
            (f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * frac).round().clamp(0.0, 255.0) as u8,
            (f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * frac).round().clamp(0.0, 255.0) as u8,
            (f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * frac).round().clamp(0.0, 255.0) as u8,
        ]
    }
}

/// Parses `/Shading` from a resources dict into `name -> PdfShading`.
pub(super) fn parse_shading_map(
    res_dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    total_budget: &mut usize,
) -> HashMap<Vec<u8>, PdfShading> {
    let mut map = HashMap::new();
    let Some(sh_val) = parser::dict_value_slice(res_dict, b"/Shading") else { return map };
    let sh_dict = if sh_val.starts_with(b"<<") {
        parser::find_dict_end(sh_val, 0).map_or(sh_val, |e| &sh_val[..e])
    } else if let Some(r) = parser::extract_refs(sh_val).into_iter().next() {
        let Some(o) = objects.get(&r) else { return map };
        o.dict.as_ref()
    } else {
        return map;
    };

    for (name, val_dict) in iter_dict_subdicts(sh_dict, objects) {
        let sh_type = parser::dict_usize(val_dict, b"/ShadingType").unwrap_or(0);
        if !matches!(sh_type, 2 | 3) {
            continue;
        }
        let cs = parser::dict_value_slice(val_dict, b"/ColorSpace")
            .map(|v| {
                if let Some((rid, _)) = parse_ref_prefix(parser::skip_ws(v)) {
                    objects
                        .get(&rid)
                        .map_or(ActiveColorSpace::Rgb, |o| classify_colorspace_value(parser::skip_ws(&o.dict), objects))
                } else {
                    classify_colorspace_value(v, objects)
                }
            })
            .unwrap_or(ActiveColorSpace::Rgb);
        let axial_coords = if sh_type == 2 {
            parser::dict_f32_array(val_dict, b"/Coords").filter(|c| c.len() >= 4).map(|c| [c[0], c[1], c[2], c[3]])
        } else {
            None
        };
        let stops = parser::dict_value_slice(val_dict, b"/Function")
            .and_then(|fv| sample_shading_function(fv, cs, objects, total_budget, 0))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| vec![[40, 40, 40]]);
        map.insert(name, PdfShading { axial_coords, stops });
    }
    map
}

fn sample_shading_function(
    fn_val: &[u8],
    cs: ActiveColorSpace,
    objects: &HashMap<u32, PdfObj<'_>>,
    total_budget: &mut usize,
    depth: usize,
) -> Option<Vec<[u8; 3]>> {
    if depth >= 4 {
        return None;
    }
    let trimmed = parser::skip_ws(fn_val);
    let (dict, obj_opt): (&[u8], Option<&PdfObj<'_>>) = if trimmed.starts_with(b"<<") {
        let end = parser::find_dict_end(trimmed, 0).unwrap_or(trimmed.len());
        (&trimmed[..end], None)
    } else if let Some((rid, _)) = parse_ref_prefix(trimmed) {
        let obj = objects.get(&rid)?;
        (obj.dict.as_ref(), Some(obj))
    } else {
        return None;
    };

    let ftype = parser::dict_usize(dict, b"/FunctionType")?;
    let comp = match cs {
        ActiveColorSpace::Gray | ActiveColorSpace::Separation(_) => 1usize,
        ActiveColorSpace::Cmyk => 4,
        ActiveColorSpace::Rgb | ActiveColorSpace::Device => 3,
    };
    const SAMPLES: usize = 9;
    match ftype {
        // Type 0: Sampled 1D LUT stream (used by Keynote/CoreGraphics gradients).
        0 => {
            let obj = obj_opt?;
            let size = parser::dict_f32_array(dict, b"/Size").and_then(|s| s.first().copied()).unwrap_or(0.0) as usize;
            let bps = parser::dict_usize(dict, b"/BitsPerSample").unwrap_or(8);
            if size == 0 || !matches!(bps, 8 | 16) {
                return None;
            }
            let raw = parser::decompress_stream(obj, total_budget).ok()?;
            let stride = if bps == 16 { comp * 2 } else { comp };
            if raw.len() < stride {
                return None;
            }
            let max_idx = (size.saturating_sub(1)).min(raw.len() / stride - 1);
            let mut stops = Vec::with_capacity(SAMPLES);
            for k in 0..SAMPLES {
                let idx = (k * max_idx) / (SAMPLES - 1);
                let off = idx * stride;
                let mut vals = [0.0f32; 4];
                for (c, slot) in vals.iter_mut().take(comp).enumerate() {
                    *slot = if bps == 16 {
                        f32::from(u16::from_be_bytes([raw[off + c * 2], raw[off + c * 2 + 1]])) / 65535.0
                    } else {
                        f32::from(raw[off + c]) / 255.0
                    };
                }
                stops.push(eval_color_operands(cs, &vals[..comp], [40, 40, 40]));
            }
            Some(stops)
        }
        // Type 2: Exponential interpolation `C0 + t^N * (C1 - C0)`.
        2 => {
            let c0 = parser::dict_f32_array(dict, b"/C0").unwrap_or_else(|| vec![0.0; comp]);
            let c1 = parser::dict_f32_array(dict, b"/C1").unwrap_or_else(|| vec![1.0; comp]);
            let n = parse_dict_f32(dict, b"/N").unwrap_or(1.0).clamp(0.01, 100.0);
            let n_comp = c0.len().min(c1.len()).clamp(1, 4);
            let mut stops = Vec::with_capacity(SAMPLES);
            for k in 0..SAMPLES {
                let t = (k as f32 / (SAMPLES - 1) as f32).powf(n);
                let mut vals = [0.0f32; 4];
                for c in 0..n_comp {
                    vals[c] = c0[c] + t * (c1[c] - c0[c]);
                }
                stops.push(eval_color_operands(cs, &vals[..n_comp], [40, 40, 40]));
            }
            Some(stops)
        }
        // Type 3: Stitching function combining sub-functions across `/Bounds`.
        3 => {
            let fns_val = parser::dict_value_slice(dict, b"/Functions")?;
            let fns_arr = parser::find_array_end(fns_val, 0).map_or(fns_val, |e| &fns_val[..e]);
            let refs = parser::extract_refs(fns_arr);
            if refs.is_empty() {
                return None;
            }
            let mut combined = Vec::new();
            for rid in refs.into_iter().take(16) {
                let ref_bytes = format!("{rid} 0 R");
                if let Some(sub) = sample_shading_function(ref_bytes.as_bytes(), cs, objects, total_budget, depth + 1) {
                    if !combined.is_empty() && sub.len() > 1 {
                        combined.extend_from_slice(&sub[1..]);
                    } else {
                        combined.extend_from_slice(&sub);
                    }
                }
            }
            (!combined.is_empty()).then_some(combined)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_extract::PdfFontStyle;
    use std::borrow::Cow;

    #[test]
    fn auto_detect_text_links_finds_https_and_www_without_duplicating_explicit_links() {
        let ops = vec![
            PdfDrawOp::Text {
                x: 50.0,
                y: 100.0,
                font_size: 12.0,
                advance: 240.0,
                angle: 0.0,
                style: PdfFontStyle::Regular,
                color: [0, 0, 0, 255],
                invisible: false,
                text: "LINK UTILI: https://linktr.ee/giuly_notes.".to_owned(),
            },
            PdfDrawOp::Text {
                x: 50.0,
                y: 60.0,
                font_size: 12.0,
                advance: 140.0,
                angle: 0.0,
                style: PdfFontStyle::Regular,
                color: [0, 0, 0, 255],
                invisible: false,
                text: "Visit www.rinconmedico.org!".to_owned(),
            },
        ];
        let mut links = Vec::new();
        auto_detect_text_links(&ops, &mut links);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].uri.as_deref(), Some("https://linktr.ee/giuly_notes"));
        assert_eq!(links[1].uri.as_deref(), Some("https://www.rinconmedico.org"));

        // Re-running does not duplicate overlapping links.
        auto_detect_text_links(&ops, &mut links);
        assert_eq!(links.len(), 2);
    }

    #[test]
    fn separation_tint_and_ext_gstate_alpha_parse_accurately() {
        assert_eq!(eval_color_operands(ActiveColorSpace::Separation([0, 0, 0]), &[1.0], [9, 9, 9]), [0, 0, 0]);
        assert_eq!(eval_color_operands(ActiveColorSpace::Separation([0, 0, 0]), &[0.0], [9, 9, 9]), [255, 255, 255]);

        let mut objects = HashMap::new();
        objects.insert(10, PdfObj { dict: Cow::Borrowed(b"<< /Type /ExtGState /ca 0.5 /CA 0.25 >>"), stream: None });
        let res = b"<< /ExtGState << /GS1 10 0 R >> >>";
        let map = parse_ext_gstate_map(res, &objects);
        assert_eq!(map.get(b"GS1".as_slice()), Some(&(Some(128), Some(64))));
    }

    #[test]
    fn named_dests_tree_resolves_to_page_index() {
        let mut objects = HashMap::new();
        objects
            .insert(1, PdfObj { dict: Cow::Borrowed(b"<< /Type /Catalog /Names << /Dests 2 0 R >> >>"), stream: None });
        objects.insert(2, PdfObj { dict: Cow::Borrowed(b"<< /Names [ (sec1) [ 5 0 R /Fit ] ] >>"), stream: None });
        let mut page_id_to_idx = HashMap::new();
        page_id_to_idx.insert(5, 3);
        let dests = build_named_dests(Some(1), &objects, &page_id_to_idx);
        assert_eq!(dests.get("sec1"), Some(&3));
    }
}
