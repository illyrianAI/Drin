//! Bounded PDF 1.0–1.7 object, xref, ObjStm, and stream parser (zero unsafe, bomb-guarded).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::pdf_crypto::{extract_trailer_file_id, PdfCrypto};

pub const MAX_OBJECTS: usize = 50_000;
pub const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TOTAL_STREAM_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_XREF_CHAIN: usize = 32;
pub(crate) const MAX_PAGE_TREE_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub struct PdfObj<'a> {
    pub dict: Cow<'a, [u8]>,
    pub stream: Option<Cow<'a, [u8]>>,
}

pub struct ParsedPdf<'a> {
    pub objects: HashMap<u32, PdfObj<'a>>,
    pub created_by_drin: bool,
    pub has_images: bool,
    pub page_order: Vec<u32>,
    pub title: Option<String>,
    pub encode_warning: Option<String>,
    pub root_ref: Option<u32>,
    pub info_ref: Option<u32>,
    pub max_obj_num: u32,
    pub startxref_offset: Option<usize>,
    pub encrypted: bool,
}

// Save only from a verified cross-reference section. The lenient fallback
// scanner remains available to readers, but cannot authorize a rewrite.
#[derive(Default)]
pub(crate) struct UpdateXref {
    pub size: Option<u32>,
    pub stream: bool,
    pub entries: usize,
    generations: HashMap<u32, u16>,
}

impl UpdateXref {
    pub fn generation(&self, id: u32) -> u16 {
        self.generations.get(&id).copied().unwrap_or(0)
    }

    pub fn reference(&self, id: u32) -> String {
        format!("{id} {} R", self.generation(id))
    }
}

pub fn parse(data: &[u8]) -> Result<ParsedPdf<'_>, String> {
    parse_with_xref(data, &mut UpdateXref::default())
}

pub(crate) fn parse_with_xref<'a>(data: &'a [u8], update: &mut UpdateXref) -> Result<ParsedPdf<'a>, String> {
    if !data.windows(5).take(1024).any(|w| w == b"%PDF-") {
        return Err(String::from("not a valid PDF file (missing %PDF- header)"));
    }

    let startxref_offset = find_startxref(data);
    let mut total_budget = 0usize;
    let xref_res = parse_via_xref(data, &mut total_budget, update)?;
    let (objects, root_ref, info_ref, encrypted) = if let Some((objs, root, info, enc)) = xref_res {
        if !objs.is_empty() {
            (objs, root, info, enc)
        } else {
            update.size = None;
            fallback_scan(data)?
        }
    } else {
        fallback_scan(data)?
    };

    let created_by_drin = check_drin_producer(&objects, info_ref);
    let has_images = objects.values().any(|o| is_image_dict(&o.dict));
    let title = extract_info_string(&objects, info_ref, b"/Title");
    let encode_warning = extract_info_string(&objects, info_ref, b"/DrinEncodeWarning");
    let page_order = collect_pages(&objects, root_ref);
    let max_obj_num = objects.keys().copied().max().unwrap_or(0);
    Ok(ParsedPdf {
        objects,
        created_by_drin,
        has_images,
        page_order,
        title,
        encode_warning,
        root_ref,
        info_ref,
        max_obj_num,
        startxref_offset,
        encrypted,
    })
}

fn check_drin_producer(objects: &HashMap<u32, PdfObj<'_>>, info_ref: Option<u32>) -> bool {
    if let Some(id) = info_ref {
        if let Some(obj) = objects.get(&id) {
            if contains_token(&obj.dict, b"Drin PDF Extension") {
                return true;
            }
        }
    }
    objects.values().any(|o| contains_token(&o.dict, b"/Producer") && contains_token(&o.dict, b"Drin PDF Extension"))
}

fn is_image_dict(dict: &[u8]) -> bool {
    let Some(val) = dict_value_slice(dict, b"/Subtype") else { return false };
    val.starts_with(b"/Image") && val.get(6).is_none_or(|&b| is_delim_or_ws(b))
}

/// Parses classic `xref` tables and PDF 1.5+ XRef streams following `/Prev` and `/XRefStm`.
#[allow(clippy::type_complexity)]
fn parse_via_xref<'a>(
    data: &'a [u8],
    total_budget: &mut usize,
    update: &mut UpdateXref,
) -> Result<Option<(HashMap<u32, PdfObj<'a>>, Option<u32>, Option<u32>, bool)>, String> {
    let Some(first_off) = find_startxref(data) else {
        return Ok(None);
    };

    let mut uncompressed: HashMap<u32, usize> = HashMap::new();
    let mut compressed: HashMap<u32, (u32, usize)> = HashMap::new();
    let mut freed: HashSet<u32> = HashSet::new();
    let mut visited_offsets: HashSet<usize> = HashSet::new();
    let mut pending_offsets: Vec<usize> = vec![first_off];
    let mut root_ref: Option<u32> = None;
    let mut info_ref: Option<u32> = None;
    let mut encrypt_spec: Option<EncryptSpec> = None;
    let mut file_id: Option<Vec<u8>> = None;

    while let Some(off) = pending_offsets.pop() {
        if visited_offsets.len() >= MAX_XREF_CHAIN || off >= data.len() {
            update.size = None;
            continue;
        }
        if !visited_offsets.insert(off) {
            continue;
        }
        let slice = skip_ws(&data[off..]);
        let start = data.len() - slice.len();
        if slice.starts_with(b"xref") && slice.get(4).is_none_or(|&b| b.is_ascii_whitespace()) {
            if let Some(trailer) = parse_classic_xref(data, start, &mut uncompressed, &compressed, &mut freed)? {
                if off == first_off {
                    update.size = dict_usize(trailer, b"/Size").and_then(|n| u32::try_from(n).ok());
                }
                if encrypt_spec.is_none() {
                    encrypt_spec = extract_encrypt_spec(trailer);
                }
                if file_id.is_none() {
                    file_id = extract_trailer_file_id(trailer);
                }
                if root_ref.is_none() {
                    root_ref = dict_ref(trailer, b"/Root");
                }
                if info_ref.is_none() {
                    info_ref = dict_ref(trailer, b"/Info");
                }
                // Push /Prev BEFORE /XRefStm so LIFO pop visits newer /XRefStm before older /Prev.
                if let Some(prev) = dict_usize(trailer, b"/Prev") {
                    pending_offsets.push(prev);
                }
                if let Some(xref_stm) = dict_usize(trailer, b"/XRefStm") {
                    // A hybrid stream may replace free rows in its companion
                    // table. Keep reading, but do not save from a partial tree.
                    update.size = None;
                    pending_offsets.push(xref_stm);
                }
            } else {
                update.size = None;
            }
        } else if let Some((_, after_hdr)) = match_obj_header(data, start) {
            let (obj, _) = parse_indirect_obj(data, after_hdr, &uncompressed);
            if encrypt_spec.is_none() {
                encrypt_spec = extract_encrypt_spec(&obj.dict);
            }
            if file_id.is_none() {
                file_id = extract_trailer_file_id(&obj.dict);
            }
            if is_type_dict(&obj.dict, b"/XRef") {
                if off == first_off {
                    update.stream = true;
                    update.size = dict_usize(&obj.dict, b"/Size").and_then(|n| u32::try_from(n).ok());
                }
                if root_ref.is_none() {
                    root_ref = dict_ref(&obj.dict, b"/Root");
                }
                if info_ref.is_none() {
                    info_ref = dict_ref(&obj.dict, b"/Info");
                }
                if let Some(prev) = dict_usize(&obj.dict, b"/Prev") {
                    pending_offsets.push(prev);
                }
                if let Err(err) = parse_xref_stream(&obj, &mut uncompressed, &mut compressed, &mut freed, total_budget)
                {
                    if encrypt_spec.is_some() {
                        return Err(String::from("encrypted or password-protected PDFs are not supported"));
                    }
                    return Err(err);
                }
            } else {
                update.size = None;
            }
        } else {
            update.size = None;
        }
    }

    update.entries = uncompressed.len() + compressed.len() + freed.len();
    // An incremental save appends one more cross-reference section.
    if visited_offsets.len() >= MAX_XREF_CHAIN {
        update.size = None;
    }
    if uncompressed.is_empty() && compressed.is_empty() {
        update.size = None;
        return Ok(None);
    }

    let mut objects: HashMap<u32, PdfObj<'a>> = HashMap::with_capacity(uncompressed.len().min(MAX_OBJECTS));
    for (&obj_num, &off) in &uncompressed {
        if objects.len() >= MAX_OBJECTS {
            return Err(format!("PDF exceeds maximum object limit ({MAX_OBJECTS})"));
        }
        if let Some((parsed_num, after_hdr)) = match_obj_header_at(data, off) {
            let start = skip_ws_idx(data, off);
            let generation = data[start..after_hdr]
                .split(u8::is_ascii_whitespace)
                .filter(|s| !s.is_empty())
                .nth(1)
                .and_then(|g| std::str::from_utf8(g).ok()?.parse::<u16>().ok());
            if parsed_num != obj_num || generation.is_none() {
                update.size = None;
            }
            if let Some(generation) = generation.filter(|g| *g != 0) {
                update.generations.insert(parsed_num, generation);
            }
            let (obj, _) = parse_indirect_obj(data, after_hdr, &uncompressed);
            objects.insert(parsed_num, obj);
        } else {
            update.size = None;
        }
    }

    let encrypted = apply_decryption(encrypt_spec.as_ref(), file_id.as_deref(), &mut objects, &update.generations)?;

    // Expand `/Type /ObjStm` compressed object streams.
    let mut stm_ids: HashSet<u32> = compressed.values().map(|&(stm_id, _)| stm_id).collect();
    for (&id, obj) in &objects {
        if is_type_dict(&obj.dict, b"/ObjStm") {
            stm_ids.insert(id);
        }
    }
    let mut expanded_bytes = 0usize;
    for stm_id in stm_ids {
        let Some(stm_obj) = objects.get(&stm_id) else { continue };
        let Some(n) = dict_usize(&stm_obj.dict, b"/N") else { continue };
        let Some(first) = dict_usize(&stm_obj.dict, b"/First") else { continue };
        if n == 0 || n > MAX_OBJECTS {
            continue;
        }
        let Ok(raw) = decompress_stream(stm_obj, total_budget) else { continue };
        let raw = raw.into_owned();
        if first > raw.len() {
            continue;
        }
        let header_nums = parse_usize_list(&raw[..first], n * 2);
        let pair_count = (header_nums.len() / 2).min(n);
        for k in 0..pair_count {
            let Ok(obj_num) = u32::try_from(header_nums[k * 2]) else { continue };
            let rel_off = header_nums[k * 2 + 1];
            let start = first.saturating_add(rel_off);
            let end = if k + 1 < pair_count {
                first.saturating_add(header_nums[(k + 1) * 2 + 1]).min(raw.len())
            } else {
                raw.len()
            };
            if start > end || end > raw.len() || freed.contains(&obj_num) || objects.contains_key(&obj_num) {
                continue;
            }
            if compressed.get(&obj_num).is_some_and(|slot| *slot != (stm_id, k)) {
                continue;
            }
            if objects.len() >= MAX_OBJECTS || expanded_bytes.saturating_add(end - start) > MAX_TOTAL_STREAM_BYTES {
                return Err("PDF object stream exceeds the expansion budget.".into());
            }
            expanded_bytes += end - start;
            objects.insert(obj_num, PdfObj { dict: Cow::Owned(raw[start..end].to_vec()), stream: None });
        }
    }

    if compressed.keys().any(|id| !objects.contains_key(id)) {
        update.size = None;
    }
    Ok(Some((objects, root_ref, info_ref, encrypted)))
}

pub(crate) fn find_startxref_u64(tail: &[u8]) -> Option<u64> {
    let pos = tail.windows(9).rposition(|w| w == b"startxref")?;
    let rest = skip_ws(&tail[pos + 9..]);
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    std::str::from_utf8(&rest[..digits]).ok()?.parse::<u64>().ok()
}

fn find_startxref(data: &[u8]) -> Option<usize> {
    let search_start = data.len().saturating_sub(2048);
    usize::try_from(find_startxref_u64(&data[search_start..])?).ok()
}

fn parse_classic_xref<'a>(
    data: &'a [u8],
    xref_pos: usize,
    uncompressed: &mut HashMap<u32, usize>,
    compressed: &HashMap<u32, (u32, usize)>,
    freed: &mut HashSet<u32>,
) -> Result<Option<&'a [u8]>, String> {
    let mut i = xref_pos + 4;
    while i < data.len() {
        i = skip_ws_idx(data, i);
        if data[i..].starts_with(b"trailer") && data.get(i + 7).is_none_or(|&b| b.is_ascii_whitespace() || b == b'<') {
            i = skip_ws_idx(data, i + 7);
            if let Some(dict_end) = find_dict_end(data, i) {
                return Ok(Some(&data[i..dict_end]));
            }
            return Ok(None);
        }
        let Some((first_obj, next_i)) = parse_u32_at(data, i) else { break };
        i = skip_ws_idx(data, next_i);
        let Some((count, next_i)) = parse_u32_at(data, i) else { break };
        i = skip_ws_idx(data, next_i);
        if count as usize > MAX_OBJECTS {
            return Err(format!("PDF xref subsection exceeds limit ({count} > {MAX_OBJECTS})"));
        }
        let mut effective_first = first_obj;
        for k in 0..count {
            let Some((off, next_i)) = parse_usize_at(data, i) else { return Ok(None) };
            i = skip_ws_idx(data, next_i);
            let Some((gen_num, next_i)) = parse_u32_at(data, i) else { return Ok(None) };
            i = skip_ws_idx(data, next_i);
            let Some(&flag) = data.get(i) else { return Ok(None) };
            i = skip_ws_idx(data, i + 1);
            // Some PDF writers emit `xref\n1 N` starting with `0000000000 65535 f` (off-by-one object IDs).
            if k == 0 && effective_first == 1 && flag == b'f' && off == 0 && gen_num == 65535 {
                effective_first = 0;
            }
            let Some(id) = effective_first.checked_add(k) else { return Ok(None) };
            // Newest section wins, even if the older entry uses another storage class.
            if compressed.contains_key(&id) || freed.contains(&id) || uncompressed.contains_key(&id) {
                continue;
            }
            if uncompressed.len() + compressed.len() + freed.len() >= MAX_OBJECTS {
                return Err("PDF cross-reference exceeds the object limit.".into());
            }
            match flag {
                b'n' if off > 0 && off < data.len() => {
                    uncompressed.insert(id, off);
                }
                b'n' if off == 0 => {
                    // macOS Quartz / Apple Preview occasionally emits `0000000000 00000 n` for unused slots.
                    freed.insert(id);
                }
                b'f' => {
                    freed.insert(id);
                }
                _ => return Ok(None),
            }
        }
    }
    Ok(None)
}

pub(crate) fn parse_xref_stream_u64(
    obj: &PdfObj<'_>,
    uncompressed: &mut HashMap<u32, u64>,
    compressed: &mut HashMap<u32, (u32, usize)>,
    freed: &mut HashSet<u32>,
    total_budget: &mut usize,
) -> Result<(), String> {
    let w = parse_dict_usize_array(&obj.dict, b"/W").ok_or_else(|| String::from("PDF XRef stream missing /W"))?;
    if w.len() != 3 || w[0] > 8 || w[1] > 8 || w[2] > 8 || w[0] + w[1] + w[2] == 0 {
        return Err(String::from("invalid PDF XRef stream /W widths"));
    }
    let size = dict_usize(&obj.dict, b"/Size").unwrap_or(0);
    let index = if dict_has_key(&obj.dict, b"/Index") {
        parse_dict_usize_array(&obj.dict, b"/Index").ok_or("Malformed PDF cross-reference index.")?
    } else {
        vec![0, size]
    };
    let raw = decompress_stream(obj, total_budget)?;
    let stride = w[0] + w[1] + w[2];
    let mut pos = 0usize;

    if !index.len().is_multiple_of(2) {
        return Err("Malformed PDF cross-reference index.".into());
    }
    for chunk in index.as_chunks::<2>().0 {
        let first = u32::try_from(chunk[0]).map_err(|_| "Invalid PDF object number.")?;
        let count = chunk[1];
        if count > MAX_OBJECTS || count > (raw.len() - pos) / stride {
            return Err("Invalid PDF cross-reference row count.".into());
        }
        for k in 0..count {
            let entry_type = if w[0] == 0 { 1 } else { read_be_u64(&raw[pos..pos + w[0]]) };
            let f1 = read_be_u64(&raw[pos + w[0]..pos + w[0] + w[1]]);
            let f2 = read_be_u64(&raw[pos + w[0] + w[1]..pos + stride]);
            pos += stride;
            let id = first.checked_add(k as u32).ok_or("PDF object number overflow.")?;
            if compressed.contains_key(&id) || freed.contains(&id) || uncompressed.contains_key(&id) {
                continue;
            }
            if uncompressed.len() + compressed.len() + freed.len() >= MAX_OBJECTS {
                return Err("PDF cross-reference exceeds the object limit.".into());
            }
            match entry_type {
                0 => {
                    freed.insert(id);
                }
                1 => {
                    if f1 > 0 {
                        uncompressed.insert(id, f1);
                    } else {
                        freed.insert(id);
                    }
                }
                2 => {
                    compressed.insert(
                        id,
                        (
                            u32::try_from(f1).map_err(|_| "Invalid PDF object stream.")?,
                            usize::try_from(f2).map_err(|_| "Invalid PDF stream index.")?,
                        ),
                    );
                }
                _ => return Err("Invalid PDF cross-reference row type.".into()),
            }
        }
    }
    Ok(())
}

fn parse_xref_stream(
    obj: &PdfObj<'_>,
    uncompressed: &mut HashMap<u32, usize>,
    compressed: &mut HashMap<u32, (u32, usize)>,
    freed: &mut HashSet<u32>,
    total_budget: &mut usize,
) -> Result<(), String> {
    let w = parse_dict_usize_array(&obj.dict, b"/W").ok_or_else(|| String::from("PDF XRef stream missing /W"))?;
    if w.len() != 3 || w[0] > 8 || w[1] > 8 || w[2] > 8 || w[0] + w[1] + w[2] == 0 {
        return Err(String::from("invalid PDF XRef stream /W widths"));
    }
    let size = dict_usize(&obj.dict, b"/Size").unwrap_or(0);
    let index = if dict_has_key(&obj.dict, b"/Index") {
        parse_dict_usize_array(&obj.dict, b"/Index").ok_or("Malformed PDF cross-reference index.")?
    } else {
        vec![0, size]
    };
    let raw = decompress_stream(obj, total_budget)?;
    let stride = w[0] + w[1] + w[2];
    let mut pos = 0usize;

    if !index.len().is_multiple_of(2) {
        return Err("Malformed PDF cross-reference index.".into());
    }
    for chunk in index.as_chunks::<2>().0 {
        let first = u32::try_from(chunk[0]).map_err(|_| "Invalid PDF object number.")?;
        let count = chunk[1];
        if count > MAX_OBJECTS || count > (raw.len() - pos) / stride {
            return Err("Invalid PDF cross-reference row count.".into());
        }
        for k in 0..count {
            let entry_type = if w[0] == 0 { 1 } else { read_be_u64(&raw[pos..pos + w[0]]) };
            let f1 = read_be_u64(&raw[pos + w[0]..pos + w[0] + w[1]]);
            let f2 = read_be_u64(&raw[pos + w[0] + w[1]..pos + stride]);
            pos += stride;
            let id = first.checked_add(k as u32).ok_or("PDF object number overflow.")?;
            if compressed.contains_key(&id) || freed.contains(&id) || uncompressed.contains_key(&id) {
                continue;
            }
            if uncompressed.len() + compressed.len() + freed.len() >= MAX_OBJECTS {
                return Err("PDF cross-reference exceeds the object limit.".into());
            }
            match entry_type {
                0 => {
                    freed.insert(id);
                }
                1 => {
                    uncompressed.insert(id, usize::try_from(f1).map_err(|_| "Invalid PDF object offset.")?);
                }
                2 => {
                    compressed.insert(
                        id,
                        (
                            u32::try_from(f1).map_err(|_| "Invalid PDF object stream.")?,
                            usize::try_from(f2).map_err(|_| "Invalid PDF stream index.")?,
                        ),
                    );
                }
                _ => return Err("Invalid PDF cross-reference row type.".into()),
            }
        }
    }
    Ok(())
}

fn read_be_u64(bytes: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in bytes {
        v = (v << 8) | u64::from(b);
    }
    v
}

/// Bounded linear fallback when `startxref` is missing or damaged.
#[allow(clippy::type_complexity)]
fn fallback_scan<'a>(data: &'a [u8]) -> Result<(HashMap<u32, PdfObj<'a>>, Option<u32>, Option<u32>, bool), String> {
    let empty_offsets = HashMap::new();
    let mut map = HashMap::new();
    let mut generations: HashMap<u32, u16> = HashMap::new();
    let mut root_ref = None;
    let mut info_ref = None;
    let mut encrypt_spec: Option<EncryptSpec> = None;
    let mut file_id: Option<Vec<u8>> = None;
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(b"trailer")
            && (i == 0 || data[i - 1].is_ascii_whitespace())
            && data.get(i + 7).is_none_or(|&b| b.is_ascii_whitespace() || b == b'<')
        {
            let d_start = skip_ws_idx(data, i + 7);
            if let Some(d_end) = find_dict_end(data, d_start) {
                let trailer = &data[d_start..d_end];
                if encrypt_spec.is_none() {
                    encrypt_spec = extract_encrypt_spec(trailer);
                }
                if file_id.is_none() {
                    file_id = extract_trailer_file_id(trailer);
                }
                if root_ref.is_none() {
                    root_ref = dict_ref(trailer, b"/Root");
                }
                if info_ref.is_none() {
                    info_ref = dict_ref(trailer, b"/Info");
                }
                i = d_end;
                continue;
            }
        }
        if let Some((obj_num, after_header)) = match_obj_header(data, i) {
            if map.len() >= MAX_OBJECTS {
                return Err(format!("PDF exceeds maximum object limit ({MAX_OBJECTS})"));
            }
            if let Some(gen_num) = data[i..after_header]
                .split(|b| *b == b' ')
                .nth(1)
                .and_then(|g| std::str::from_utf8(g).ok()?.parse::<u16>().ok())
                .filter(|g| *g != 0)
            {
                generations.insert(obj_num, gen_num);
            }
            let (obj, next_i) = parse_indirect_obj(data, after_header, &empty_offsets);
            if is_type_dict(&obj.dict, b"/XRef") {
                if encrypt_spec.is_none() {
                    encrypt_spec = extract_encrypt_spec(&obj.dict);
                }
                if file_id.is_none() {
                    file_id = extract_trailer_file_id(&obj.dict);
                }
            }
            map.insert(obj_num, obj);
            i = next_i.max(i + 1);
        } else {
            i += 1;
        }
    }
    let encrypted = apply_decryption(encrypt_spec.as_ref(), file_id.as_deref(), &mut map, &generations)?;
    Ok((map, root_ref, info_ref, encrypted))
}

pub(crate) enum EncryptSpec {
    Ref(u32),
    Inline(Vec<u8>),
}

pub(crate) fn extract_encrypt_spec(trailer: &[u8]) -> Option<EncryptSpec> {
    if !dict_has_key(trailer, b"/Encrypt") {
        return None;
    }
    if let Some(id) = dict_ref(trailer, b"/Encrypt") {
        return Some(EncryptSpec::Ref(id));
    }
    if let Some(val) = dict_value_slice(trailer, b"/Encrypt") {
        if val.starts_with(b"null") && val.get(4).is_none_or(|&b| is_delim_or_ws(b)) {
            return None;
        }
        if val.starts_with(b"<<") {
            if let Some(end) = find_dict_end(val, 0) {
                return Some(EncryptSpec::Inline(val[..end].to_vec()));
            }
        }
    }
    Some(EncryptSpec::Inline(Vec::new()))
}

fn apply_decryption(
    spec: Option<&EncryptSpec>,
    file_id: Option<&[u8]>,
    objects: &mut HashMap<u32, PdfObj<'_>>,
    generations: &HashMap<u32, u16>,
) -> Result<bool, String> {
    let Some(spec) = spec else {
        return Ok(false);
    };
    let (enc_dict, enc_obj_id) = match spec {
        EncryptSpec::Ref(id) => {
            let dict = objects
                .get(id)
                .map(|o| o.dict.to_vec())
                .ok_or_else(|| String::from("encrypted or password-protected PDFs are not supported"))?;
            (dict, Some(*id))
        }
        EncryptSpec::Inline(bytes) => (bytes.clone(), None),
    };
    let crypto = PdfCrypto::from_encrypt_dict(&enc_dict, file_id.unwrap_or(&[]))?;
    crypto.decrypt_objects(objects, generations, enc_obj_id);
    Ok(true)
}

pub(crate) fn match_obj_header_at(data: &[u8], off: usize) -> Option<(u32, usize)> {
    if off >= data.len() {
        return None;
    }
    let start = skip_ws_idx(data, off);
    match_obj_header(data, start)
}

pub(crate) fn match_obj_header(data: &[u8], pos: usize) -> Option<(u32, usize)> {
    if pos > 0 && !matches!(data[pos - 1], b'\n' | b'\r' | b' ' | b'\t') {
        return None;
    }
    let mut i = pos;
    let num_start = i;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    if i == num_start || i - num_start > 9 {
        return None;
    }
    let num: u32 = std::str::from_utf8(&data[num_start..i]).ok()?.parse().ok()?;
    let ws1 = i;
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    if i == ws1 {
        return None;
    }
    let gen_start = i;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    if i == gen_start || i - gen_start > 5 {
        return None;
    }
    let ws2 = i;
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    if i == ws2 || !data.get(i..i + 3).is_some_and(|s| s == b"obj") {
        return None;
    }
    let after = i + 3;
    if data.get(after).is_some_and(|&b| !is_delim_or_ws(b)) {
        return None;
    }
    Some((num, after))
}

fn parse_indirect_obj<'a>(data: &'a [u8], after_header: usize, offsets: &HashMap<u32, usize>) -> (PdfObj<'a>, usize) {
    let val_start = skip_ws_idx(data, after_header);
    if data.get(val_start..val_start + 2) == Some(b"<<") {
        if let Some(dict_end) = find_dict_end(data, val_start) {
            let dict = &data[val_start..dict_end];
            let after_dict = skip_ws_idx(data, dict_end);
            if data[after_dict..].starts_with(b"stream")
                && data.get(after_dict + 6).is_some_and(|&b| b == b'\r' || b == b'\n')
            {
                let mut stream_start = after_dict + 6;
                if data.get(stream_start) == Some(&b'\r') {
                    stream_start += 1;
                }
                if data.get(stream_start) == Some(&b'\n') {
                    stream_start += 1;
                }
                let length = resolve_stream_length(dict, data, offsets);
                let (stream_slice, after_endstream) = locate_stream_end(data, stream_start, length);
                let next_i = find_endobj_near(data, after_endstream);
                return (PdfObj { dict: Cow::Borrowed(dict), stream: Some(Cow::Borrowed(stream_slice)) }, next_i);
            }
            let next_i = find_endobj_near(data, after_dict);
            return (PdfObj { dict: Cow::Borrowed(dict), stream: None }, next_i);
        }
    }
    let end_pos = find_subslice(data, after_header, b"endobj").unwrap_or(data.len());
    let body = &data[after_header..end_pos];
    (PdfObj { dict: Cow::Borrowed(body), stream: None }, (end_pos + 6).min(data.len()))
}

fn resolve_stream_length(dict: &[u8], data: &[u8], offsets: &HashMap<u32, usize>) -> Option<usize> {
    let val = dict_value_slice(dict, b"/Length")?;
    let (n, next) = parse_usize_at(val, 0)?;
    let rest = skip_ws(&val[next..]);
    if let Some((_, next2)) = parse_u32_at(rest, 0) {
        let rest2 = skip_ws(&rest[next2..]);
        if rest2.first() == Some(&b'R') && rest2.get(1).is_none_or(|&b| is_delim_or_ws(b)) {
            // Indirect `/Length N 0 R`
            let &off = offsets.get(&(n as u32))?;
            let (_, after_hdr) = match_obj_header_at(data, off)?;
            let v_start = skip_ws_idx(data, after_hdr);
            let (resolved, _) = parse_usize_at(data, v_start)?;
            return Some(resolved);
        }
    }
    Some(n)
}

fn locate_stream_end(data: &[u8], stream_start: usize, length: Option<usize>) -> (&[u8], usize) {
    if let Some(len) = length {
        if let Some(cand_end) = stream_start.checked_add(len) {
            if cand_end <= data.len() {
                let probe = skip_ws_idx(data, cand_end);
                if data[probe..].starts_with(b"endstream") {
                    return (&data[stream_start..cand_end], probe + 9);
                }
                // Allow tiny slack (some writers off-by-1..2 on EOL)
                let search_from = cand_end.saturating_sub(4).max(stream_start);
                let search_to = (cand_end + 32).min(data.len());
                if let Some(rel) = find_subslice(&data[search_from..search_to], 0, b"endstream") {
                    let es = search_from + rel;
                    let mut end = es;
                    if end > stream_start && data[end - 1] == b'\n' {
                        end -= 1;
                    }
                    if end > stream_start && data[end - 1] == b'\r' {
                        end -= 1;
                    }
                    return (&data[stream_start..end], es + 9);
                }
            }
        }
    }
    let es = find_subslice(data, stream_start, b"endstream").unwrap_or(data.len());
    let mut end = es;
    if end > stream_start && data[end - 1] == b'\n' {
        end -= 1;
    }
    if end > stream_start && data[end - 1] == b'\r' {
        end -= 1;
    }
    (&data[stream_start..end], (es + 9).min(data.len()))
}

fn find_endobj_near(data: &[u8], from: usize) -> usize {
    let i = skip_ws_idx(data, from);
    if data[i..].starts_with(b"endobj") {
        return (i + 6).min(data.len());
    }
    find_subslice(data, i, b"endobj").map_or(data.len(), |p| (p + 6).min(data.len()))
}

/// Finds the byte index right after the matching `>>` of a dictionary starting at `start`.
pub fn find_dict_end(data: &[u8], start: usize) -> Option<usize> {
    if data.get(start..start + 2) != Some(b"<<") {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < data.len() {
        match data[i] {
            b'(' => {
                let mut p_depth = 1usize;
                i += 1;
                while i < data.len() && p_depth > 0 {
                    match data[i] {
                        b'\\' => i += 2,
                        b'(' => {
                            p_depth += 1;
                            i += 1;
                        }
                        b')' => {
                            p_depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'%' => {
                while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            b'<' if data.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
            }
            b'<' => {
                i += 1;
                while i < data.len() && data[i] != b'>' {
                    i += 1;
                }
                if i < data.len() {
                    i += 1;
                }
            }
            b'>' if data.get(i + 1) == Some(&b'>') => {
                depth = depth.saturating_sub(1);
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Finds the byte offset immediately after the matching `]` for a PDF array starting at `start`,
/// skipping nested `[...]`, literal strings `(...)`, hex strings `<...>`, and `%` comments.
pub fn find_array_end(data: &[u8], start: usize) -> Option<usize> {
    if data.get(start) != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < data.len() {
        match data[i] {
            b'(' => {
                let mut p_depth = 1usize;
                i += 1;
                while i < data.len() && p_depth > 0 {
                    match data[i] {
                        b'\\' => i += 2,
                        b'(' => {
                            p_depth += 1;
                            i += 1;
                        }
                        b')' => {
                            p_depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'%' => {
                while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
            b'>' if data.get(i + 1) == Some(&b'>') => i += 2,
            b'<' => {
                i += 1;
                while i < data.len() && data[i] != b'>' {
                    i += 1;
                }
                if i < data.len() {
                    i += 1;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Flate,
    AsciiHex,
    Ascii85,
    Lzw,
    RunLength,
    Dct,
    Jpx,
    Unknown,
}

#[derive(Clone, Copy)]
struct DecodeParms {
    predictor: usize,
    columns: usize,
    colors: usize,
    bpc: usize,
    early_change: bool,
}

impl Default for DecodeParms {
    fn default() -> Self {
        Self { predictor: 1, columns: 1, colors: 1, bpc: 8, early_change: true }
    }
}

pub fn parse_filters(dict: &[u8]) -> Vec<Filter> {
    let Some(val) = dict_value_slice(dict, b"/Filter") else { return Vec::new() };
    let mut out = Vec::new();
    if val.starts_with(b"[") {
        let end = val.iter().position(|&b| b == b']').unwrap_or(val.len());
        let inner = &val[1..end];
        let mut i = 0;
        while i < inner.len() {
            if inner[i] == b'/' {
                let start = i;
                i += 1;
                while i < inner.len() && !is_delim_or_ws(inner[i]) {
                    i += 1;
                }
                out.push(classify_filter(&inner[start..i]));
            } else {
                i += 1;
            }
        }
    } else if val.starts_with(b"/") {
        let mut end = 1;
        while end < val.len() && !is_delim_or_ws(val[end]) {
            end += 1;
        }
        out.push(classify_filter(&val[..end]));
    }
    out
}

fn classify_filter(name: &[u8]) -> Filter {
    match name {
        b"/FlateDecode" | b"/Fl" => Filter::Flate,
        b"/ASCIIHexDecode" | b"/AHx" => Filter::AsciiHex,
        b"/ASCII85Decode" | b"/A85" => Filter::Ascii85,
        b"/LZWDecode" | b"/LZW" => Filter::Lzw,
        b"/RunLengthDecode" | b"/RL" => Filter::RunLength,
        b"/DCTDecode" | b"/DCT" => Filter::Dct,
        b"/JPXDecode" => Filter::Jpx,
        _ => Filter::Unknown,
    }
}

fn parse_decode_parms(dict: &[u8]) -> DecodeParms {
    let Some(val) = dict_value_slice(dict, b"/DecodeParms") else { return DecodeParms::default() };
    let parms_slice = if val.starts_with(b"<<") {
        find_dict_end(val, 0).map_or(val, |e| &val[..e])
    } else if val.starts_with(b"[") {
        if let Some(pos) = find_subslice(val, 1, b"<<") {
            find_dict_end(val, pos).map_or(&val[pos..], |e| &val[pos..e])
        } else {
            return DecodeParms::default();
        }
    } else {
        return DecodeParms::default();
    };
    DecodeParms {
        predictor: dict_usize(parms_slice, b"/Predictor").unwrap_or(1),
        columns: dict_usize(parms_slice, b"/Columns").unwrap_or(1).clamp(1, 65536),
        colors: dict_usize(parms_slice, b"/Colors").unwrap_or(1).clamp(1, 16),
        bpc: dict_usize(parms_slice, b"/BitsPerComponent").unwrap_or(8).clamp(1, 16),
        early_change: dict_usize(parms_slice, b"/EarlyChange").is_none_or(|v| v != 0),
    }
}

pub fn decompress_stream<'a>(
    obj: &'a PdfObj<'a>,
    total_budget: &mut usize,
) -> Result<std::borrow::Cow<'a, [u8]>, String> {
    let Some(raw) = obj.stream.as_deref() else {
        return Ok(std::borrow::Cow::Borrowed(&[]));
    };
    if raw.len() > MAX_STREAM_BYTES {
        return Err(String::from("PDF stream exceeds maximum size limit"));
    }
    let filters = parse_filters(&obj.dict);
    if filters.is_empty() {
        *total_budget = total_budget.saturating_add(raw.len());
        if *total_budget > MAX_TOTAL_STREAM_BYTES {
            return Err(String::from("PDF exceeds maximum decompressed stream budget"));
        }
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    let parms = parse_decode_parms(&obj.dict);
    let mut cur = raw.to_vec();

    for filter in filters {
        cur = match filter {
            Filter::AsciiHex => decode_ascii_hex(&cur)?,
            Filter::Ascii85 => decode_ascii85(&cur)?,
            Filter::RunLength => decode_run_length(&cur)?,
            Filter::Lzw => {
                let decoded = decode_lzw(&cur, parms.early_change)?;
                if parms.predictor >= 10 {
                    unpredict_png(&decoded, parms.columns, parms.colors, parms.bpc)?
                } else if parms.predictor == 2 {
                    unpredict_tiff2(&decoded, parms.columns, parms.colors, parms.bpc)
                } else {
                    decoded
                }
            }
            Filter::Flate => {
                let inflated = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&cur, MAX_STREAM_BYTES)
                    .or_else(|_| miniz_oxide::inflate::decompress_to_vec_with_limit(&cur, MAX_STREAM_BYTES))
                    .map_err(|_| String::from("failed to decompress PDF FlateDecode stream"))?;
                if parms.predictor >= 10 {
                    unpredict_png(&inflated, parms.columns, parms.colors, parms.bpc)?
                } else if parms.predictor == 2 {
                    unpredict_tiff2(&inflated, parms.columns, parms.colors, parms.bpc)
                } else {
                    inflated
                }
            }
            Filter::Dct | Filter::Jpx | Filter::Unknown => cur,
        };
        if cur.len() > MAX_STREAM_BYTES {
            return Err(String::from("PDF stream exceeds maximum size limit"));
        }
    }

    *total_budget = total_budget.saturating_add(cur.len());
    if *total_budget > MAX_TOTAL_STREAM_BYTES {
        return Err(String::from("PDF exceeds maximum decompressed stream budget"));
    }
    Ok(std::borrow::Cow::Owned(cur))
}

fn decode_run_length(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let len = data[i];
        i += 1;
        if len == 128 {
            break;
        }
        if len < 128 {
            let count = usize::from(len) + 1;
            let end = i.saturating_add(count).min(data.len());
            if out.len().saturating_add(end - i) > MAX_STREAM_BYTES {
                return Err(String::from("RunLengthDecode stream exceeds size limit"));
            }
            out.extend_from_slice(&data[i..end]);
            i = end;
        } else {
            let count = 257 - usize::from(len);
            let Some(&byte) = data.get(i) else { break };
            i += 1;
            if out.len().saturating_add(count) > MAX_STREAM_BYTES {
                return Err(String::from("RunLengthDecode stream exceeds size limit"));
            }
            out.resize(out.len() + count, byte);
        }
    }
    Ok(out)
}

fn decode_lzw(data: &[u8], early_change: bool) -> Result<Vec<u8>, String> {
    const CLEAR: u16 = 256;
    const EOD: u16 = 257;
    let mut out = Vec::with_capacity(data.len().saturating_mul(2).min(65536));
    let mut bit_pos: usize = 0;
    let mut code_size: usize = 9;
    let mut table: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).collect();
    table.push(Vec::new()); // 256 CLEAR
    table.push(Vec::new()); // 257 EOD
    let mut prev: Option<Vec<u8>> = None;

    let read_code = |bit_pos: &mut usize, bits: usize| -> Option<u16> {
        if bit_pos.checked_add(bits)? > data.len().checked_mul(8)? {
            return None;
        }
        let mut val: u32 = 0;
        for _ in 0..bits {
            let byte = data[*bit_pos / 8];
            let bit = (byte >> (7 - (*bit_pos % 8))) & 1;
            val = (val << 1) | u32::from(bit);
            *bit_pos += 1;
        }
        Some(val as u16)
    };

    while let Some(code) = read_code(&mut bit_pos, code_size) {
        if code == EOD {
            break;
        }
        if code == CLEAR {
            table.truncate(258);
            code_size = 9;
            prev = None;
            continue;
        }
        let entry = if usize::from(code) < table.len() {
            table[usize::from(code)].clone()
        } else if usize::from(code) == table.len() {
            let Some(mut p) = prev.clone() else {
                return Err(String::from("invalid LZWDecode stream"));
            };
            if let Some(&first) = p.first() {
                p.push(first);
            }
            p
        } else {
            return Err(String::from("invalid LZWDecode code"));
        };
        if out.len().saturating_add(entry.len()) > MAX_STREAM_BYTES {
            return Err(String::from("LZWDecode stream exceeds size limit"));
        }
        out.extend_from_slice(&entry);
        if let Some(mut p) = prev {
            if table.len() < 4096 {
                if let Some(&first) = entry.first() {
                    p.push(first);
                    table.push(p);
                }
                let next_len = table.len() + usize::from(early_change);
                if next_len == 512 {
                    code_size = 10;
                } else if next_len == 1024 {
                    code_size = 11;
                } else if next_len == 2048 {
                    code_size = 12;
                }
            }
        }
        prev = Some(entry);
    }
    Ok(out)
}

fn decode_ascii_hex(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut hi: Option<u8> = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err(String::from("invalid hex character in ASCIIHexDecode stream")),
        };
        if let Some(h) = hi.take() {
            out.push((h << 4) | val);
            if out.len() > MAX_STREAM_BYTES {
                return Err(String::from("ASCIIHexDecode stream exceeds size limit"));
            }
        } else {
            hi = Some(val);
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    Ok(out)
}

fn decode_ascii85(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len());
    let mut group = [0u8; 5];
    let mut count = 0usize;
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        i += 1;
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' {
            break;
        }
        if b == b'z' && count == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            if out.len() > MAX_STREAM_BYTES {
                return Err(String::from("ASCII85Decode stream exceeds size limit"));
            }
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return Err(String::from("invalid character in ASCII85Decode stream"));
        }
        group[count] = b - b'!';
        count += 1;
        if count == 5 {
            let mut val = 0u64;
            for &g in &group {
                val = val * 85 + u64::from(g);
            }
            if val > u64::from(u32::MAX) {
                return Err(String::from("overflow in ASCII85Decode group"));
            }
            out.extend_from_slice(&(val as u32).to_be_bytes());
            if out.len() > MAX_STREAM_BYTES {
                return Err(String::from("ASCII85Decode stream exceeds size limit"));
            }
            count = 0;
        }
    }
    if count > 1 {
        for g in &mut group[count..5] {
            *g = 84; // pad with 'u'
        }
        let mut val = 0u64;
        for &g in &group {
            val = val * 85 + u64::from(g);
        }
        if val > u64::from(u32::MAX) {
            return Err(String::from("overflow in ASCII85Decode group"));
        }
        if out.len().saturating_add(count - 1) > MAX_STREAM_BYTES {
            return Err(String::from("ASCII85Decode stream exceeds size limit"));
        }
        let bytes = (val as u32).to_be_bytes();
        out.extend_from_slice(&bytes[..count - 1]);
    }
    Ok(out)
}

fn unpredict_png(data: &[u8], columns: usize, colors: usize, bpc: usize) -> Result<Vec<u8>, String> {
    let bpp = (colors * bpc).div_ceil(8).max(1);
    let row_bytes = (columns * colors * bpc).div_ceil(8).max(1);
    let stride = row_bytes + 1;
    let row_count = data.len() / stride;
    if row_count * row_bytes > MAX_STREAM_BYTES {
        return Err(String::from("PNG-predicted PDF stream exceeds size limit"));
    }
    let mut out = Vec::with_capacity(row_count * row_bytes);
    let mut prev = vec![0u8; row_bytes];
    let mut cur = vec![0u8; row_bytes];

    for r in 0..row_count {
        let base = r * stride;
        let filter = data[base];
        let src = &data[base + 1..base + stride];
        match filter {
            0 => cur.copy_from_slice(src),
            1 => {
                for i in 0..row_bytes {
                    let left = if i >= bpp { cur[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(left);
                }
            }
            2 => {
                for i in 0..row_bytes {
                    cur[i] = src[i].wrapping_add(prev[i]);
                }
            }
            3 => {
                for i in 0..row_bytes {
                    let left = if i >= bpp { u16::from(cur[i - bpp]) } else { 0 };
                    let up = u16::from(prev[i]);
                    cur[i] = src[i].wrapping_add(((left + up) / 2) as u8);
                }
            }
            4 => {
                for i in 0..row_bytes {
                    let a = if i >= bpp { cur[i - bpp] } else { 0 };
                    let b = prev[i];
                    let c = if i >= bpp { prev[i - bpp] } else { 0 };
                    cur[i] = src[i].wrapping_add(paeth(a, b, c));
                }
            }
            _ => cur.copy_from_slice(src),
        }
        out.extend_from_slice(&cur);
        std::mem::swap(&mut prev, &mut cur);
    }
    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn unpredict_tiff2(data: &[u8], columns: usize, colors: usize, bpc: usize) -> Vec<u8> {
    if bpc != 8 {
        return data.to_vec();
    }
    let row_bytes = (columns * colors).max(1);
    let mut out = data.to_vec();
    for row in out.chunks_mut(row_bytes) {
        for i in colors..row.len() {
            row[i] = row[i].wrapping_add(row[i - colors]);
        }
    }
    out
}

fn collect_pages(objects: &HashMap<u32, PdfObj<'_>>, root_ref: Option<u32>) -> Vec<u32> {
    let catalog_id =
        root_ref.or_else(|| objects.iter().find(|(_, o)| is_type_dict(&o.dict, b"/Catalog")).map(|(&id, _)| id));
    if let Some(cat_id) = catalog_id {
        if let Some(cat) = objects.get(&cat_id) {
            if let Some(pages_id) = dict_ref(&cat.dict, b"/Pages") {
                let mut out = Vec::new();
                let mut visited = HashSet::new();
                collect_pages_tree(pages_id, objects, &mut visited, 0, &mut out);
                if !out.is_empty() {
                    return out;
                }
            }
        }
    }
    // Fallback: collect objects with `/Type /Page` sorted by object number.
    let mut pages: Vec<u32> = objects.iter().filter(|(_, obj)| is_page_dict(&obj.dict)).map(|(&num, _)| num).collect();
    pages.sort_unstable();
    pages
}

fn collect_pages_tree(
    node_id: u32,
    objects: &HashMap<u32, PdfObj<'_>>,
    visited: &mut HashSet<u32>,
    depth: usize,
    out: &mut Vec<u32>,
) {
    if depth >= MAX_PAGE_TREE_DEPTH || !visited.insert(node_id) {
        return;
    }
    let Some(obj) = objects.get(&node_id) else { return };
    if is_type_dict(&obj.dict, b"/Pages") {
        if let Some(kids_val) = dict_value_slice(&obj.dict, b"/Kids") {
            let refs = if kids_val.starts_with(b"[") {
                let end = kids_val.iter().position(|&b| b == b']').unwrap_or(kids_val.len());
                extract_refs(&kids_val[1..end])
            } else if let Some(arr_ref) = extract_refs(kids_val).into_iter().next() {
                objects.get(&arr_ref).map(|o| extract_refs(&o.dict)).unwrap_or_default()
            } else {
                Vec::new()
            };
            for kid in refs {
                collect_pages_tree(kid, objects, visited, depth + 1, out);
            }
        }
    } else if is_page_dict(&obj.dict) {
        out.push(node_id);
    }
}

fn is_page_dict(dict: &[u8]) -> bool {
    is_type_dict(dict, b"/Page")
}

pub(crate) fn is_type_dict(dict: &[u8], expected: &[u8]) -> bool {
    let Some(val) = dict_value_slice(dict, b"/Type") else { return false };
    val.starts_with(expected) && val.get(expected.len()).is_none_or(|&b| is_delim_or_ws(b))
}

pub fn content_refs_for_page(dict: &[u8], objects: &HashMap<u32, PdfObj<'_>>) -> Vec<u32> {
    let Some(rest) = dict_value_slice(dict, b"/Contents") else { return Vec::new() };
    if rest.starts_with(b"[") {
        let end = rest.iter().position(|&b| b == b']').unwrap_or(rest.len());
        extract_refs(&rest[1..end])
    } else if let Some(r) = extract_refs(rest).into_iter().next() {
        // An indirect `/Contents N 0 R` may itself be an array of stream refs.
        if let Some(obj) = objects.get(&r) {
            let trimmed = skip_ws(&obj.dict);
            if obj.stream.is_none() && trimmed.starts_with(b"[") {
                let end = trimmed.iter().position(|&b| b == b']').unwrap_or(trimmed.len());
                return extract_refs(&trimmed[1..end]);
            }
        }
        vec![r]
    } else {
        Vec::new()
    }
}

// PDF name escapes can spell an existing key or resource in multiple ways.
fn name_matches(raw: &[u8], expected: &[u8]) -> bool {
    if raw.len() <= expected.len() {
        return raw == expected;
    }
    let mut bytes = raw.iter().copied();
    expected.iter().all(|&c| match bytes.next(){
        Some(b'#')=> {
            let hex = |b|char::from(b).to_digit(16);
            matches!((bytes.next().and_then(hex),bytes.next().and_then(hex)),(Some(h),Some(l)) if (h<<4)|l==u32::from(c))
        }
        byte=>byte==Some(c)
    }) && bytes.next().is_none()
}

/// Returns the slice starting at the value of top-level `key` (e.g. `b"/Filter"`) inside a PDF dict.
pub fn dict_value_slice<'a>(dict: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let trimmed = skip_ws(dict);
    let top_depth = usize::from(trimmed.starts_with(b"<<"));
    let mut i = 0;
    let mut depth = 0usize;
    let mut arr_depth = 0usize;
    let mut expect_key = true;
    while i < dict.len() {
        let at_top = depth == top_depth && arr_depth == 0;
        match dict[i] {
            b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0x00 => i += 1,
            b'(' => {
                let mut p_depth = 1usize;
                i += 1;
                while i < dict.len() && p_depth > 0 {
                    match dict[i] {
                        b'\\' => i += 2,
                        b'(' => {
                            p_depth += 1;
                            i += 1;
                        }
                        b')' => {
                            p_depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
                if at_top {
                    expect_key = true;
                }
            }
            b'%' => {
                while i < dict.len() && dict[i] != b'\n' && dict[i] != b'\r' {
                    i += 1;
                }
            }
            b'[' => {
                arr_depth += 1;
                i += 1;
            }
            b']' => {
                arr_depth = arr_depth.saturating_sub(1);
                i += 1;
                if depth == top_depth && arr_depth == 0 {
                    expect_key = true;
                }
            }
            b'<' if dict.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
                if depth == top_depth && arr_depth == 0 {
                    expect_key = true;
                }
            }
            b'<' => {
                i += 1;
                while i < dict.len() && dict[i] != b'>' {
                    i += 1;
                }
                if i < dict.len() {
                    i += 1;
                }
                if at_top {
                    expect_key = true;
                }
            }
            b'>' if dict.get(i + 1) == Some(&b'>') => {
                depth = depth.saturating_sub(1);
                i += 2;
                if top_depth == 1 && depth == 0 {
                    return None;
                }
                if depth == top_depth && arr_depth == 0 {
                    expect_key = true;
                }
            }
            b'/' if at_top => {
                let start = i;
                i += 1;
                while i < dict.len() && !is_delim_or_ws(dict[i]) {
                    i += 1;
                }
                if expect_key {
                    if name_matches(&dict[start..i], key) {
                        return Some(skip_trivia(&dict[i..]));
                    }
                    expect_key = false;
                } else {
                    // This `/Name` is the value of the previous key (e.g. `/S /URI`); the next token is a key.
                    expect_key = true;
                }
            }
            b'/' => {
                i += 1;
                while i < dict.len() && !is_delim_or_ws(dict[i]) {
                    i += 1;
                }
            }
            _ => {
                // Unmatched delimiters must also advance, even in corrupt input.
                i += 1;
                while i < dict.len() && !is_delim_or_ws(dict[i]) {
                    i += 1;
                }
                if at_top {
                    expect_key = true;
                }
            }
        }
    }
    None
}

pub fn dict_has_key(dict: &[u8], key: &[u8]) -> bool {
    dict_value_slice(dict, key).is_some()
}

pub fn dict_ref(dict: &[u8], key: &[u8]) -> Option<u32> {
    let val = dict_value_slice(dict, key)?;
    let (num, next) = parse_u32_at(val, 0)?;
    let rest = skip_ws(&val[next..]);
    let (_, next2) = parse_u32_at(rest, 0)?;
    let rest2 = skip_ws(&rest[next2..]);
    if rest2.first() == Some(&b'R') && rest2.get(1).is_none_or(|&b| is_delim_or_ws(b)) {
        Some(num)
    } else {
        None
    }
}

pub fn dict_usize(dict: &[u8], key: &[u8]) -> Option<usize> {
    let val = dict_value_slice(dict, key)?;
    let (n, _) = parse_usize_at(val, 0)?;
    Some(n)
}

pub fn dict_i32(dict: &[u8], key: &[u8]) -> Option<i32> {
    let val = dict_value_slice(dict, key)?;
    let mut i = 0;
    if val.first() == Some(&b'-') || val.first() == Some(&b'+') {
        i += 1;
    }
    let start = i;
    while i < val.len() && val[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    std::str::from_utf8(&val[..i]).ok()?.parse::<i32>().ok()
}

pub fn dict_f32_array(dict: &[u8], key: &[u8]) -> Option<Vec<f32>> {
    let val = dict_value_slice(dict, key)?;
    if !val.starts_with(b"[") {
        return None;
    }
    let end = val.iter().position(|&b| b == b']').unwrap_or(val.len());
    let inner = &val[1..end];
    let mut out = Vec::new();
    let mut i = 0;
    while i < inner.len() && out.len() < 64 {
        i = skip_ws_idx(inner, i);
        if i >= inner.len() {
            break;
        }
        let start = i;
        if inner[i] == b'-' || inner[i] == b'+' {
            i += 1;
        }
        while i < inner.len() && (inner[i].is_ascii_digit() || inner[i] == b'.') {
            i += 1;
        }
        if i == start {
            break;
        }
        if let Ok(n) = std::str::from_utf8(&inner[start..i]).unwrap_or("").parse::<f32>() {
            out.push(n);
        }
    }
    Some(out)
}

fn parse_dict_usize_array(dict: &[u8], key: &[u8]) -> Option<Vec<usize>> {
    // Each /Index subsection can describe a single object. Never truncate
    // the array: that would silently let an older revision win.
    let limit = if key == b"/W" { 3 } else { MAX_OBJECTS * 2 };
    let mut data = dict_value_slice(dict, key)?.strip_prefix(b"[")?;
    let mut out = Vec::new();
    loop {
        data = skip_trivia(data);
        if data.starts_with(b"]") {
            return Some(out);
        }
        if out.len() >= limit {
            return None;
        }
        let (value, end) = parse_usize_at(data, 0)?;
        out.push(value);
        data = &data[end..];
    }
}

pub(crate) fn parse_usize_list(slice: &[u8], max_items: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < slice.len() && out.len() < max_items {
        i = skip_ws_idx(slice, i);
        if let Some((n, next)) = parse_usize_at(slice, i) {
            out.push(n);
            i = next;
        } else {
            break;
        }
    }
    out
}

pub fn extract_refs(slice: &[u8]) -> Vec<u32> {
    let mut refs = Vec::new();
    let mut i = 0;
    while i < slice.len() {
        if slice[i].is_ascii_digit() {
            let start = i;
            while i < slice.len() && slice[i].is_ascii_digit() {
                i += 1;
            }
            let num = std::str::from_utf8(&slice[start..i]).ok().and_then(|s| s.parse::<u32>().ok());
            let mut j = i;
            while j < slice.len() && slice[j].is_ascii_whitespace() {
                j += 1;
            }
            let g_start = j;
            while j < slice.len() && slice[j].is_ascii_digit() {
                j += 1;
            }
            if j > g_start {
                while j < slice.len() && slice[j].is_ascii_whitespace() {
                    j += 1;
                }
                if slice.get(j) == Some(&b'R') {
                    if let Some(n) = num {
                        refs.push(n);
                    }
                    i = j + 1;
                    continue;
                }
            }
        } else {
            i += 1;
        }
    }
    refs
}

fn extract_info_string(objects: &HashMap<u32, PdfObj<'_>>, info_ref: Option<u32>, key: &[u8]) -> Option<String> {
    if let Some(id) = info_ref {
        let obj = objects.get(&id)?;
        let rest = dict_value_slice(&obj.dict, key)?;
        if rest.starts_with(b"(") {
            let (s, _) = parse_literal_string(rest);
            if !s.is_empty() {
                return Some(s);
            }
        }
        return None;
    }
    for obj in objects.values() {
        if let Some(rest) = dict_value_slice(&obj.dict, key) {
            if rest.starts_with(b"(") {
                let (s, _) = parse_literal_string(rest);
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

pub fn parse_literal_bytes(slice: &[u8]) -> (Vec<u8>, usize) {
    if slice.first() != Some(&b'(') {
        return (Vec::new(), 0);
    }
    let mut out = Vec::new();
    let mut depth = 1usize;
    let mut i = 1;
    while i < slice.len() && depth > 0 {
        match slice[i] {
            b'\\' => {
                i += 1;
                if i >= slice.len() {
                    break;
                }
                match slice[i] {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'(' | b')' | b'\\' => out.push(slice[i]),
                    b'\r' => {
                        if slice.get(i + 1) == Some(&b'\n') {
                            i += 1;
                        }
                    }
                    b'\n' => {}
                    c if (b'0'..=b'7').contains(&c) => {
                        let mut val = u32::from(c - b'0');
                        for _ in 0..2 {
                            if slice.get(i + 1).is_some_and(|&d| (b'0'..=b'7').contains(&d)) {
                                i += 1;
                                val = (val << 3) | u32::from(slice[i] - b'0');
                            } else {
                                break;
                            }
                        }
                        out.push((val & 0xFF) as u8);
                    }
                    other => out.push(other),
                }
                i += 1;
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    out.push(b')');
                }
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    (out, i)
}

pub fn parse_literal_string(slice: &[u8]) -> (String, usize) {
    let (bytes, consumed) = parse_literal_bytes(slice);
    (decode_pdf_bytes(&bytes), consumed)
}

pub fn decode_pdf_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16be(&bytes[2..]);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    bytes.iter().map(|&b| winansi_to_char(b)).collect()
}

pub fn decode_utf16be(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        units.push(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

pub fn winansi_to_char(b: u8) -> char {
    match b {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        _ => b as char,
    }
}

pub(crate) fn skip_trivia(mut data: &[u8]) -> &[u8] {
    loop {
        data = skip_ws(data);
        if !data.starts_with(b"%") {
            return data;
        }
        let end = data.iter().position(|b| matches!(*b, b'\r' | b'\n')).unwrap_or(data.len());
        data = &data[end..];
    }
}

pub fn skip_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if b.is_ascii_whitespace() || b == 0 {
            s = &s[1..];
        } else {
            break;
        }
    }
    s
}

pub(crate) fn skip_ws_idx(data: &[u8], mut i: usize) -> usize {
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

pub(crate) fn parse_u32_at(data: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut i = start;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    let val = std::str::from_utf8(&data[start..i]).ok()?.parse::<u32>().ok()?;
    Some((val, i))
}

pub(crate) fn parse_u64_at(data: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut i = start;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    let val = std::str::from_utf8(&data[start..i]).ok()?.parse::<u64>().ok()?;
    Some((val, i))
}

pub(crate) fn parse_usize_at(data: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut i = start;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    let val = std::str::from_utf8(&data[start..i]).ok()?.parse::<usize>().ok()?;
    Some((val, i))
}

pub fn is_delim_or_ws(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, 0 | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

pub fn find_subslice(haystack: &[u8], start: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || start >= haystack.len() {
        return None;
    }
    haystack[start..].windows(needle.len()).position(|w| w == needle).map(|p| start + p)
}

pub fn contains_token(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, 0, needle).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_null_trailer_is_not_treated_as_encrypted() {
        assert!(extract_encrypt_spec(b"<< /Size 10 /Root 1 0 R /Encrypt null >>").is_none());
        assert!(matches!(extract_encrypt_spec(b"<< /Size 10 /Encrypt 5 0 R >>"), Some(EncryptSpec::Ref(5))));
    }

    #[test]
    fn off_by_one_classic_xref_normalizes_start_id_to_zero() {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let off1 = pdf.len();
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        let off2 = pdf.len();
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [ 3 0 R ] /Count 1 >>\nendobj\n");
        let off3 = pdf.len();
        pdf.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>\nendobj\n");
        let xref_pos = pdf.len();
        pdf.extend_from_slice(
            format!(
                "xref\n1 4\n0000000000 65535 f \n{off1:010} 00000 n \n{off2:010} 00000 n \n{off3:010} 00000 n \ntrailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
            )
            .as_bytes(),
        );
        let parsed = parse(&pdf).expect("parse off-by-one xref");
        assert_eq!(parsed.page_order, vec![3]);
    }
}
