//! Random-access, on-demand PDF reader (file-backed or shared-bytes-backed).
//!
//! Opens multi-hundred-MiB PDFs (up to 2 GiB) in milliseconds with minimal RAM and SSD I/O by
//! parsing only the cross-reference table, Catalog/Info/Outlines/Dests, and `/Pages` tree up
//! front. Individual page streams and embedded images are read and decoded on demand.

use std::{
    borrow::Cow,
    collections::{hash_map::Entry, HashMap, HashSet, VecDeque},
    fs::File,
    sync::{Arc, Mutex},
};

use crate::{
    pdf_crypto::{extract_trailer_file_id, PdfCrypto},
    pdf_doc::{
        decode_lazy_page_ops, decode_lazy_page_text_ops, extract_outlines, extract_pdf_image_standalone,
        find_inherited_box, find_inherited_rotate, PdfDocument, PdfFormField, PdfImageAsset, PdfImagePayload, PdfLink,
        PdfPage,
    },
    pdf_extract::{parse_ref_prefix, PdfFontCache},
    pdf_parser::{
        self as parser, EncryptSpec, PdfObj, MAX_OBJECTS, MAX_PAGE_TREE_DEPTH, MAX_STREAM_BYTES, MAX_XREF_CHAIN,
    },
};

const READ_WINDOW_BYTES: usize = 64 * 1024;
const MAX_XREF_READ_BYTES: usize = 16 * 1024 * 1024;
const MAX_META_CACHE_OBJS: usize = 2048;
const MAX_META_CACHE_BYTES: usize = 8 * 1024 * 1024;
const MAX_OBJSTM_CACHE: usize = 8;
const MAX_PAGE_CLOSURE_OBJS: usize = 1024;
const MAX_FONT_CACHE_ENTRIES: usize = 256;
const MAX_SEARCH_TEXT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
struct OwnedPdfObj {
    dict: Vec<u8>,
    stream: Option<Vec<u8>>,
}

impl OwnedPdfObj {
    fn as_pdf_obj(&self) -> PdfObj<'_> {
        PdfObj { dict: Cow::Borrowed(&self.dict), stream: self.stream.as_deref().map(Cow::Borrowed) }
    }
}

/// Thread-safe random-access backing shared by metadata reads and unlocked background image reads.
#[derive(Clone)]
enum SharedBacking {
    File { file: Arc<File>, len: u64 },
    Bytes(Arc<Vec<u8>>),
}

impl SharedBacking {
    fn len(&self) -> u64 {
        match self {
            Self::File { len, .. } => *len,
            Self::Bytes(b) => b.len() as u64,
        }
    }

    fn read_exact_at(&self, offset: u64, max_len: usize) -> Result<Vec<u8>, String> {
        let len = self.len();
        if offset >= len || max_len == 0 {
            return Ok(Vec::new());
        }
        let avail = (len - offset).min(max_len as u64) as usize;
        match self {
            Self::Bytes(b) => {
                let start = usize::try_from(offset).unwrap_or(b.len()).min(b.len());
                let end = start.saturating_add(avail).min(b.len());
                Ok(b[start..end].to_vec())
            }
            Self::File { file, .. } => read_file_positional(file, offset, avail),
        }
    }
}

#[cfg(windows)]
fn read_file_positional(file: &File, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    use std::os::windows::fs::FileExt;
    let mut out = vec![0u8; len];
    let mut done = 0usize;
    while done < len {
        let n = file
            .seek_read(&mut out[done..], offset.saturating_add(done as u64))
            .map_err(|e| format!("failed to read PDF: {e}"))?;
        if n == 0 {
            return Err(String::from("unexpected EOF while reading PDF"));
        }
        done += n;
    }
    Ok(out)
}

#[cfg(unix)]
fn read_file_positional(file: &File, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    use std::os::unix::fs::FileExt;
    let mut out = vec![0u8; len];
    let mut done = 0usize;
    while done < len {
        let n = file
            .read_at(&mut out[done..], offset.saturating_add(done as u64))
            .map_err(|e| format!("failed to read PDF: {e}"))?;
        if n == 0 {
            return Err(String::from("unexpected EOF while reading PDF"));
        }
        done += n;
    }
    Ok(out)
}

#[cfg(not(any(windows, unix)))]
fn read_file_positional(file: &File, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = file.try_clone().map_err(|e| format!("failed to access PDF: {e}"))?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| format!("failed to seek PDF: {e}"))?;
    let mut out = vec![0u8; len];
    f.read_exact(&mut out).map_err(|e| format!("failed to read PDF: {e}"))?;
    Ok(out)
}

struct WindowedBacking {
    shared: SharedBacking,
    win_off: u64,
    win_buf: Vec<u8>,
}

impl WindowedBacking {
    fn new(shared: SharedBacking) -> Self {
        Self { shared, win_off: 0, win_buf: Vec::new() }
    }

    fn len(&self) -> u64 {
        self.shared.len()
    }

    fn read_at(&mut self, offset: u64, max_len: usize) -> Result<Vec<u8>, String> {
        if matches!(self.shared, SharedBacking::Bytes(_)) {
            return self.shared.read_exact_at(offset, max_len);
        }
        let len = self.shared.len();
        if offset >= len || max_len == 0 {
            return Ok(Vec::new());
        }
        let avail = (len - offset).min(max_len as u64) as usize;
        let win_end = self.win_off.saturating_add(self.win_buf.len() as u64);
        if offset >= self.win_off && offset.saturating_add(avail as u64) <= win_end {
            let rel = (offset - self.win_off) as usize;
            return Ok(self.win_buf[rel..rel + avail].to_vec());
        }
        if avail <= READ_WINDOW_BYTES / 2 {
            let fetch = (len - offset).min(READ_WINDOW_BYTES as u64) as usize;
            self.win_buf = self.shared.read_exact_at(offset, fetch)?;
            self.win_off = offset;
            return Ok(self.win_buf[..avail].to_vec());
        }
        self.shared.read_exact_at(offset, avail)
    }
}

struct LazyState {
    backing: WindowedBacking,
    uncompressed: HashMap<u32, u64>,
    compressed: HashMap<u32, (u32, usize)>,
    generations: HashMap<u32, u16>,
    crypto: Option<Arc<PdfCrypto>>,
    encrypt_obj_id: Option<u32>,
    meta_cache: HashMap<u32, Arc<OwnedPdfObj>>,
    meta_lru: VecDeque<u32>,
    meta_bytes: usize,
    objstm_cache: HashMap<u32, HashMap<u32, Vec<u8>>>,
    objstm_lru: VecDeque<u32>,
    page_has_text: HashMap<u32, bool>,
    page_text_cache: HashMap<u32, String>,
    page_text_bytes: usize,
}

struct StreamLocator {
    obj_id: u32,
    gen_num: u16,
    dict: Vec<u8>,
    stream_off: Option<u64>,
    declared_len: Option<usize>,
}

impl LazyState {
    fn cache_meta(&mut self, id: u32, obj: Arc<OwnedPdfObj>) {
        let size = obj.dict.len() + obj.stream.as_ref().map_or(0, Vec::len);
        if size > 512 * 1024 {
            return;
        }
        if let Some(old) = self.meta_cache.insert(id, obj) {
            let old_sz = old.dict.len() + old.stream.as_ref().map_or(0, Vec::len);
            self.meta_bytes = self.meta_bytes.saturating_sub(old_sz);
        } else {
            self.meta_lru.push_back(id);
        }
        self.meta_bytes = self.meta_bytes.saturating_add(size);
        while self.meta_cache.len() > MAX_META_CACHE_OBJS || self.meta_bytes > MAX_META_CACHE_BYTES {
            let Some(evict_id) = self.meta_lru.pop_front() else { break };
            if let Some(removed) = self.meta_cache.remove(&evict_id) {
                let rem_sz = removed.dict.len() + removed.stream.as_ref().map_or(0, Vec::len);
                self.meta_bytes = self.meta_bytes.saturating_sub(rem_sz);
            }
        }
    }

    /// Reads an indirect object from the backing store. When `with_stream` is false, stops right
    /// after the dictionary without reading potentially multi-MiB image streams from disk.
    fn fetch_object(&mut self, obj_id: u32, with_stream: bool, cacheable: bool) -> Option<Arc<OwnedPdfObj>> {
        if let Some(hit) = self.meta_cache.get(&obj_id) {
            if !with_stream || hit.stream.is_some() || !has_stream_hint(&hit.dict) {
                return Some(Arc::clone(hit));
            }
        }

        if let Some(&(stm_id, _slot)) = self.compressed.get(&obj_id) {
            let dict_bytes = self.read_from_objstm(stm_id, obj_id)?;
            let obj = Arc::new(OwnedPdfObj { dict: dict_bytes, stream: None });
            if cacheable {
                self.cache_meta(obj_id, Arc::clone(&obj));
            }
            return Some(obj);
        }

        let off = *self.uncompressed.get(&obj_id)?;
        let obj = self.read_uncompressed_at(off, obj_id, with_stream)?;
        let arc = Arc::new(obj);
        if cacheable && (arc.stream.is_none() || arc.stream.as_ref().is_some_and(|s| s.len() <= 256 * 1024)) {
            self.cache_meta(obj_id, Arc::clone(&arc));
        }
        Some(arc)
    }

    fn read_from_objstm(&mut self, stm_id: u32, target_id: u32) -> Option<Vec<u8>> {
        if let Some(entries) = self.objstm_cache.get(&stm_id) {
            return entries.get(&target_id).cloned();
        }
        let stm_off = *self.uncompressed.get(&stm_id)?;
        let stm_obj = self.read_uncompressed_at(stm_off, stm_id, true)?;
        let n = parser::dict_usize(&stm_obj.dict, b"/N")?;
        let first = parser::dict_usize(&stm_obj.dict, b"/First")?;
        if n == 0 || n > MAX_OBJECTS {
            return None;
        }
        let mut budget = 0usize;
        let pdf_obj = stm_obj.as_pdf_obj();
        let raw = parser::decompress_stream(&pdf_obj, &mut budget).ok()?.into_owned();
        if first > raw.len() {
            return None;
        }
        let header_nums = parser::parse_usize_list(&raw[..first], n * 2);
        let pair_count = (header_nums.len() / 2).min(n);
        let mut map = HashMap::with_capacity(pair_count);
        for k in 0..pair_count {
            let Ok(id) = u32::try_from(header_nums[k * 2]) else { continue };
            let start = first.saturating_add(header_nums[k * 2 + 1]);
            let end = if k + 1 < pair_count {
                first.saturating_add(header_nums[(k + 1) * 2 + 1]).min(raw.len())
            } else {
                raw.len()
            };
            if start <= end && end <= raw.len() {
                map.insert(id, raw[start..end].to_vec());
            }
        }
        let found = map.get(&target_id).cloned();
        while self.objstm_cache.len() >= MAX_OBJSTM_CACHE {
            let Some(old_id) = self.objstm_lru.pop_front() else { break };
            self.objstm_cache.remove(&old_id);
        }
        self.objstm_cache.insert(stm_id, map);
        self.objstm_lru.push_back(stm_id);
        found
    }

    fn read_uncompressed_at(&mut self, offset: u64, expected_id: u32, with_stream: bool) -> Option<OwnedPdfObj> {
        // Read initial header chunk (grow up to 512 KiB if an unusually large inline dict).
        let mut head_len = 4096usize;
        let mut buf = self.backing.read_at(offset, head_len).ok()?;
        let (parsed_id, after_hdr) = parser::match_obj_header_at(&buf, 0)?;
        let obj_id = if expected_id == 0 { parsed_id } else { expected_id };
        let hdr_start = parser::skip_ws_idx(&buf, 0);
        let gen_num = buf[hdr_start..after_hdr]
            .split(u8::is_ascii_whitespace)
            .filter(|s| !s.is_empty())
            .nth(1)
            .and_then(|g| std::str::from_utf8(g).ok()?.parse::<u16>().ok())
            .unwrap_or_else(|| self.generations.get(&obj_id).copied().unwrap_or(0));

        let val_start = parser::skip_ws_idx(&buf, after_hdr);
        if buf.get(val_start..val_start + 2) == Some(b"<<") {
            let dict_end = loop {
                if let Some(end) = parser::find_dict_end(&buf, val_start) {
                    break end;
                }
                if head_len >= 512 * 1024 || offset.saturating_add(buf.len() as u64) >= self.backing.len() {
                    return None;
                }
                head_len = (head_len * 4).min(512 * 1024);
                buf = self.backing.read_at(offset, head_len).ok()?;
            };
            let dict = buf[val_start..dict_end].to_vec();
            let after_dict = parser::skip_ws_idx(&buf, dict_end);
            // Ensure at least 16 bytes after dict to inspect the `stream` keyword.
            if after_dict + 16 > buf.len() && offset.saturating_add(buf.len() as u64) < self.backing.len() {
                buf = self.backing.read_at(offset, (after_dict + 64).min(512 * 1024 + 64)).ok()?;
            }
            let after_dict = parser::skip_ws_idx(&buf, dict_end);
            let is_stream = buf[after_dict..].starts_with(b"stream")
                && buf.get(after_dict + 6).is_some_and(|&b| b == b'\r' || b == b'\n');
            if !is_stream || !with_stream {
                let mut pdf = PdfObj { dict: Cow::Owned(dict), stream: None };
                if let Some(crypto) = &self.crypto {
                    crypto.decrypt_single_object(obj_id, gen_num, self.encrypt_obj_id, &mut pdf);
                }
                return Some(OwnedPdfObj { dict: pdf.dict.into_owned(), stream: None });
            }
            let mut rel_stream = after_dict + 6;
            if buf.get(rel_stream) == Some(&b'\r') {
                rel_stream += 1;
            }
            if buf.get(rel_stream) == Some(&b'\n') {
                rel_stream += 1;
            }
            let stream_file_off = offset.saturating_add(rel_stream as u64);
            let stream_bytes = self.read_stream_bytes(&dict, stream_file_off)?;
            let mut pdf = PdfObj { dict: Cow::Owned(dict), stream: Some(Cow::Owned(stream_bytes)) };
            if let Some(crypto) = &self.crypto {
                crypto.decrypt_single_object(obj_id, gen_num, self.encrypt_obj_id, &mut pdf);
            }
            return Some(OwnedPdfObj { dict: pdf.dict.into_owned(), stream: pdf.stream.map(Cow::into_owned) });
        }

        // Non-dict indirect object (array, number, string, etc.).
        let end_pos = loop {
            if let Some(p) = parser::find_subslice(&buf, after_hdr, b"endobj") {
                break p;
            }
            if head_len >= 512 * 1024 || offset.saturating_add(buf.len() as u64) >= self.backing.len() {
                break buf.len();
            }
            head_len = (head_len * 4).min(512 * 1024);
            buf = self.backing.read_at(offset, head_len).ok()?;
        };
        let mut pdf = PdfObj { dict: Cow::Owned(buf[after_hdr..end_pos].to_vec()), stream: None };
        if let Some(crypto) = &self.crypto {
            crypto.decrypt_single_object(obj_id, gen_num, self.encrypt_obj_id, &mut pdf);
        }
        Some(OwnedPdfObj { dict: pdf.dict.into_owned(), stream: None })
    }

    fn resolve_stream_length(&mut self, dict: &[u8]) -> Option<usize> {
        let val = parser::dict_value_slice(dict, b"/Length")?;
        let (n, next) = parser::parse_usize_at(val, 0)?;
        let rest = parser::skip_ws(&val[next..]);
        if let Some((_, next2)) = parser::parse_u32_at(rest, 0) {
            let rest2 = parser::skip_ws(&rest[next2..]);
            if rest2.first() == Some(&b'R') && rest2.get(1).is_none_or(|&b| parser::is_delim_or_ws(b)) {
                let len_obj = self.fetch_object(u32::try_from(n).ok()?, false, true)?;
                let trimmed = parser::skip_ws(&len_obj.dict);
                let (resolved, _) = parser::parse_usize_at(trimmed, 0)?;
                return Some(resolved);
            }
        }
        Some(n)
    }

    /// Reads ONLY an indirect object's dictionary header and computes its stream file offset +
    /// resolved `/Length` without reading multi-MiB stream bytes under the metadata lock.
    fn locate_stream(&mut self, expected_id: u32) -> Option<StreamLocator> {
        let offset = *self.uncompressed.get(&expected_id)?;
        let mut head_len = 4096usize;
        let mut buf = self.backing.read_at(offset, head_len).ok()?;
        let (parsed_id, after_hdr) = parser::match_obj_header_at(&buf, 0)?;
        let obj_id = if expected_id == 0 { parsed_id } else { expected_id };
        let hdr_start = parser::skip_ws_idx(&buf, 0);
        let gen_num = buf[hdr_start..after_hdr]
            .split(u8::is_ascii_whitespace)
            .filter(|s| !s.is_empty())
            .nth(1)
            .and_then(|g| std::str::from_utf8(g).ok()?.parse::<u16>().ok())
            .unwrap_or_else(|| self.generations.get(&obj_id).copied().unwrap_or(0));

        let val_start = parser::skip_ws_idx(&buf, after_hdr);
        if buf.get(val_start..val_start + 2) != Some(b"<<") {
            return None;
        }
        let dict_end = loop {
            if let Some(end) = parser::find_dict_end(&buf, val_start) {
                break end;
            }
            if head_len >= 512 * 1024 || offset.saturating_add(buf.len() as u64) >= self.backing.len() {
                return None;
            }
            head_len = (head_len * 4).min(512 * 1024);
            buf = self.backing.read_at(offset, head_len).ok()?;
        };
        let dict = buf[val_start..dict_end].to_vec();
        let after_dict = parser::skip_ws_idx(&buf, dict_end);
        if after_dict + 16 > buf.len() && offset.saturating_add(buf.len() as u64) < self.backing.len() {
            buf = self.backing.read_at(offset, (after_dict + 64).min(512 * 1024 + 64)).ok()?;
        }
        let after_dict = parser::skip_ws_idx(&buf, dict_end);
        let is_stream = buf[after_dict..].starts_with(b"stream")
            && buf.get(after_dict + 6).is_some_and(|&b| b == b'\r' || b == b'\n');
        let (stream_off, declared_len) = if is_stream {
            let mut rel_stream = after_dict + 6;
            if buf.get(rel_stream) == Some(&b'\r') {
                rel_stream += 1;
            }
            if buf.get(rel_stream) == Some(&b'\n') {
                rel_stream += 1;
            }
            let off = offset.saturating_add(rel_stream as u64);
            let len = self.resolve_stream_length(&dict);
            (Some(off), len)
        } else {
            (None, None)
        };
        Some(StreamLocator { obj_id, gen_num, dict, stream_off, declared_len })
    }

    fn read_stream_bytes(&mut self, dict: &[u8], stream_off: u64) -> Option<Vec<u8>> {
        let len = self.resolve_stream_length(dict);
        read_stream_bytes_from(&self.backing.shared, stream_off, len)
    }
}

fn read_stream_bytes_from(backing: &SharedBacking, stream_off: u64, declared_len: Option<usize>) -> Option<Vec<u8>> {
    if let Some(len) = declared_len {
        if len > MAX_STREAM_BYTES {
            return None;
        }
        let read_len = len.saturating_add(32);
        let mut raw = backing.read_exact_at(stream_off, read_len).ok()?;
        if raw.len() >= len {
            let tail = &raw[len..];
            if parser::skip_ws(tail).starts_with(b"endstream") {
                raw.truncate(len);
                return Some(raw);
            }
            let search_from = len.saturating_sub(4);
            if let Some(rel) = parser::find_subslice(&raw[search_from..], 0, b"endstream") {
                let mut end = search_from + rel;
                if end > 0 && raw[end - 1] == b'\n' {
                    end -= 1;
                }
                if end > 0 && raw[end - 1] == b'\r' {
                    end -= 1;
                }
                raw.truncate(end);
                return Some(raw);
            }
            raw.truncate(len);
            return Some(raw);
        }
    }
    let mut out = Vec::new();
    let mut cursor = stream_off;
    let total_len = backing.len();
    while out.len() < MAX_STREAM_BYTES && cursor < total_len {
        let step = (64 * 1024).min(MAX_STREAM_BYTES - out.len() + 16);
        let chunk = backing.read_exact_at(cursor, step).ok()?;
        if chunk.is_empty() {
            break;
        }
        let prev_len = out.len();
        out.extend_from_slice(&chunk);
        cursor = cursor.saturating_add(chunk.len() as u64);
        let scan_from = prev_len.saturating_sub(10);
        if let Some(pos) = parser::find_subslice(&out, scan_from, b"endstream") {
            let mut end = pos;
            if end > 0 && out[end - 1] == b'\n' {
                end -= 1;
            }
            if end > 0 && out[end - 1] == b'\r' {
                end -= 1;
            }
            out.truncate(end);
            return Some(out);
        }
    }
    None
}

fn materialize_located_stream(
    backing: &SharedBacking,
    crypto: Option<&PdfCrypto>,
    encrypt_obj_id: Option<u32>,
    loc: StreamLocator,
) -> Option<OwnedPdfObj> {
    let stream_bytes = match loc.stream_off {
        Some(off) => Some(read_stream_bytes_from(backing, off, loc.declared_len)?),
        None => None,
    };
    let mut pdf = PdfObj { dict: Cow::Owned(loc.dict), stream: stream_bytes.map(Cow::Owned) };
    if let Some(c) = crypto {
        c.decrypt_single_object(loc.obj_id, loc.gen_num, encrypt_obj_id, &mut pdf);
    }
    Some(OwnedPdfObj { dict: pdf.dict.into_owned(), stream: pdf.stream.map(Cow::into_owned) })
}

fn has_stream_hint(dict: &[u8]) -> bool {
    parser::dict_value_slice(dict, b"/Length").is_some()
}

/// Shared random-access PDF source backing lazy pages and background image decodes.
pub struct LazyPdfSource {
    state: Mutex<LazyState>,
    shared_backing: SharedBacking,
    crypto: Option<Arc<PdfCrypto>>,
    encrypt_obj_id: Option<u32>,
    font_cache: Mutex<PdfFontCache>,
    page_id_to_idx: HashMap<u32, usize>,
    named_dests: HashMap<String, usize>,
}

/// Lightweight handle stored inside `PdfImagePayload::Lazy` (materialized off the UI thread).
pub struct LazyPdfImage {
    source: Arc<LazyPdfSource>,
    pub obj_id: u32,
    pub width: u32,
    pub height: u32,
    mask_rgba: Option<[u8; 4]>,
}

impl std::fmt::Debug for LazyPdfImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LazyPdfImage")
            .field("obj_id", &self.obj_id)
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl PartialEq for LazyPdfImage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.obj_id == other.obj_id && self.mask_rgba == other.mask_rgba
    }
}

impl LazyPdfImage {
    pub(crate) fn new(
        source: Arc<LazyPdfSource>,
        obj_id: u32,
        width: u32,
        height: u32,
        mask_rgba: Option<[u8; 4]>,
    ) -> Self {
        Self { source, obj_id, width, height, mask_rgba }
    }

    /// Reads ONLY this image's stream (+ optional `/SMask` / `/ColorSpace` refs) and converts it
    /// into a concrete `PdfImagePayload`. Multi-MiB stream I/O and decryption run completely outside
    /// the metadata mutex so UI page flips never stall on background image loads.
    pub fn materialize(&self) -> Option<PdfImagePayload> {
        let (img_loc, smask_loc, mut owned) = {
            let mut st = self.source.state.lock().ok()?;
            let img_loc = st.locate_stream(self.obj_id)?;
            let mut owned: HashMap<u32, Arc<OwnedPdfObj>> = HashMap::new();
            let smask_loc = parser::dict_ref(&img_loc.dict, b"/SMask").and_then(|sid| st.locate_stream(sid));
            if let Some(cs_val) = parser::dict_value_slice(&img_loc.dict, b"/ColorSpace") {
                collect_colorspace_refs(&mut st, cs_val, 0, &mut owned);
            }
            (img_loc, smask_loc, owned)
        };

        let img_obj = Arc::new(materialize_located_stream(
            &self.source.shared_backing,
            self.source.crypto.as_deref(),
            self.source.encrypt_obj_id,
            img_loc,
        )?);
        owned.insert(self.obj_id, img_obj);
        if let Some(sloc) = smask_loc {
            let sid = sloc.obj_id;
            if let Some(sobj) = materialize_located_stream(
                &self.source.shared_backing,
                self.source.crypto.as_deref(),
                self.source.encrypt_obj_id,
                sloc,
            ) {
                owned.insert(sid, Arc::new(sobj));
            }
        }

        let refs: HashMap<u32, PdfObj<'_>> = owned.iter().map(|(&id, o)| (id, o.as_pdf_obj())).collect();
        let obj = refs.get(&self.obj_id)?;
        let mut total_budget = 0usize;
        extract_pdf_image_standalone(
            self.obj_id,
            obj,
            self.mask_rgba.unwrap_or([0, 0, 0, 255]),
            &refs,
            &mut total_budget,
        )
        .map(|asset| asset.payload)
    }
}

fn fetch_into(
    st: &mut LazyState,
    id: u32,
    with_stream: bool,
    cacheable: bool,
    out: &mut HashMap<u32, Arc<OwnedPdfObj>>,
) -> Option<Arc<OwnedPdfObj>> {
    if let Entry::Vacant(e) = out.entry(id) {
        let obj = st.fetch_object(id, with_stream, cacheable)?;
        e.insert(Arc::clone(&obj));
        Some(obj)
    } else {
        None
    }
}

fn collect_colorspace_refs(st: &mut LazyState, val: &[u8], depth: usize, out: &mut HashMap<u32, Arc<OwnedPdfObj>>) {
    if depth >= 3 || out.len() >= 32 {
        return;
    }
    let trimmed = parser::skip_ws(val);
    if trimmed.starts_with(b"[") {
        let end = parser::find_array_end(trimmed, 0).unwrap_or(trimmed.len());
        let arr = &trimmed[..end];
        let is_indexed = parser::contains_token(arr, b"/Indexed");
        let refs = parser::extract_refs(arr);
        let last_ref = refs.last().copied();
        for rid in refs {
            // Only Indexed lookup tables need their stream bytes; ICCBased/Separation only need dict headers.
            let need_stream = is_indexed && Some(rid) == last_ref;
            if let Some(obj) = fetch_into(st, rid, need_stream, true, out) {
                collect_colorspace_refs(st, &obj.dict, depth + 1, out);
            }
        }
    } else if let Some((rid, _)) = parse_ref_prefix(trimmed) {
        if let Some(obj) = fetch_into(st, rid, false, true, out) {
            collect_colorspace_refs(st, &obj.dict, depth + 1, out);
        }
    }
}

impl LazyPdfSource {
    /// Decodes a single page's draw ops, links, form fields, and lazy image handles.
    pub(crate) fn load_page(
        self: &Arc<Self>,
        page_obj_id: u32,
    ) -> (Vec<crate::pdf_doc::PdfDrawOp>, Vec<PdfLink>, Vec<PdfFormField>, Vec<PdfImageAsset>) {
        let owned = {
            let Ok(mut st) = self.state.lock() else {
                return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            };
            collect_page_objects(&mut st, page_obj_id, false)
        };
        if !owned.contains_key(&page_obj_id) {
            return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        }
        let objects: HashMap<u32, PdfObj<'_>> = owned.iter().map(|(&id, o)| (id, o.as_pdf_obj())).collect();
        let Ok(mut font_cache) = self.font_cache.lock() else {
            return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        };
        if font_cache.fonts.len() > MAX_FONT_CACHE_ENTRIES || font_cache.cmaps.len() > MAX_FONT_CACHE_ENTRIES {
            font_cache.fonts.clear();
            font_cache.cmaps.clear();
        }
        decode_lazy_page_ops(page_obj_id, &objects, &self.page_id_to_idx, &self.named_dests, &mut font_cache, self)
    }

    /// Quickly checks whether a page has any `/Font` or `/Form` resource (memoized so pure
    /// scanned-image pages like `Radiologia.pdf` skip search with zero repeated disk I/O).
    pub(crate) fn page_may_have_text(&self, page_obj_id: u32) -> bool {
        let Ok(mut st) = self.state.lock() else { return false };
        if let Some(&cached) = st.page_has_text.get(&page_obj_id) {
            return cached;
        }
        let result = compute_page_may_have_text(&mut st, page_obj_id);
        st.page_has_text.insert(page_obj_id, result);
        result
    }

    /// Fast case-insensitive text search on a single unloaded page, backed by a bounded
    /// lowercase text cache so repeated search keystrokes incur zero re-decoding or SSD I/O.
    pub(crate) fn page_text_contains(&self, page_obj_id: u32, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return false;
        }
        if let Ok(st) = self.state.lock() {
            if let Some(cached) = st.page_text_cache.get(&page_obj_id) {
                return cached.contains(query_lower);
            }
            if st.page_has_text.get(&page_obj_id) == Some(&false) {
                return false;
            }
        }
        if !self.page_may_have_text(page_obj_id) {
            return false;
        }
        let lines = self.extract_page_text_lines_fast(page_obj_id);
        let mut joined = String::new();
        for (i, (_, line)) in lines.iter().enumerate() {
            if i > 0 {
                joined.push('\n');
            }
            joined.push_str(&line.to_ascii_lowercase());
        }
        let found = joined.contains(query_lower);
        if let Ok(mut st) = self.state.lock() {
            if st.page_text_bytes.saturating_add(joined.len()) <= MAX_SEARCH_TEXT_BYTES
                && !st.page_text_cache.contains_key(&page_obj_id)
            {
                st.page_text_bytes = st.page_text_bytes.saturating_add(joined.len());
                st.page_text_cache.insert(page_obj_id, joined);
            }
        }
        found
    }

    /// Extracts sorted text lines for a page without loading any images, vector paths, or annots.
    pub(crate) fn extract_page_text_lines(self: &Arc<Self>, page_obj_id: u32) -> Vec<(f32, String)> {
        self.extract_page_text_lines_fast(page_obj_id)
    }

    fn extract_page_text_lines_fast(&self, page_obj_id: u32) -> Vec<(f32, String)> {
        if !self.page_may_have_text(page_obj_id) {
            return Vec::new();
        }
        let owned = {
            let Ok(mut st) = self.state.lock() else { return Vec::new() };
            collect_page_objects(&mut st, page_obj_id, true)
        };
        if !owned.contains_key(&page_obj_id) {
            return Vec::new();
        }
        let objects: HashMap<u32, PdfObj<'_>> = owned.iter().map(|(&id, o)| (id, o.as_pdf_obj())).collect();
        let Ok(mut font_cache) = self.font_cache.lock() else { return Vec::new() };
        if font_cache.fonts.len() > MAX_FONT_CACHE_ENTRIES || font_cache.cmaps.len() > MAX_FONT_CACHE_ENTRIES {
            font_cache.fonts.clear();
            font_cache.cmaps.clear();
        }
        let ops = decode_lazy_page_text_ops(page_obj_id, &objects, &mut font_cache);
        let stub = PdfPage {
            orig_obj_id: Some(page_obj_id),
            media_box: [0.0, 0.0, 595.0, 842.0],
            rotation: 0,
            ops: Arc::new(ops),
            links: Vec::new(),
            form_fields: Vec::new(),
            overlays: Vec::new(),
            loaded: true,
        };
        stub.sorted_text_lines()
    }
}

fn compute_page_may_have_text(st: &mut LazyState, page_obj_id: u32) -> bool {
    let Some(page_obj) = st.fetch_object(page_obj_id, false, true) else { return false };
    let mut cur = page_obj;
    for _ in 0..16 {
        if let Some(res_val) = parser::dict_value_slice(&cur.dict, b"/Resources") {
            if res_val.starts_with(b"<<") {
                let end = parser::find_dict_end(res_val, 0).unwrap_or(res_val.len());
                if parser::dict_value_slice(&res_val[..end], b"/Font").is_some() {
                    return true;
                }
                if parser::dict_value_slice(&res_val[..end], b"/XObject").is_some() {
                    return has_form_xobject(st, &res_val[..end]);
                }
                return false;
            }
            if let Some(rid) = parser::extract_refs(res_val).into_iter().next() {
                if let Some(res_obj) = st.fetch_object(rid, false, true) {
                    if parser::dict_value_slice(&res_obj.dict, b"/Font").is_some() {
                        return true;
                    }
                    return has_form_xobject(st, &res_obj.dict);
                }
            }
            return false;
        }
        let Some(parent_id) = parser::dict_ref(&cur.dict, b"/Parent") else { break };
        let Some(parent) = st.fetch_object(parent_id, false, true) else { break };
        cur = parent;
    }
    false
}

fn has_form_xobject(st: &mut LazyState, res_dict: &[u8]) -> bool {
    let Some(xval) = parser::dict_value_slice(res_dict, b"/XObject") else { return false };
    let owned_x;
    let xdict = if xval.starts_with(b"<<") {
        let end = parser::find_dict_end(xval, 0).unwrap_or(xval.len());
        &xval[..end]
    } else if let Some(rid) = parser::extract_refs(xval).into_iter().next() {
        let Some(obj) = st.fetch_object(rid, false, true) else { return false };
        owned_x = obj;
        &owned_x.dict
    } else {
        return false;
    };
    for rid in parser::extract_refs(xdict).into_iter().take(64) {
        if let Some(obj) = st.fetch_object(rid, false, true) {
            if parser::dict_value_slice(&obj.dict, b"/Subtype").is_some_and(|v| v.starts_with(b"/Form")) {
                return true;
            }
        }
    }
    false
}

/// Opens a file-backed PDF lazily (only xref, Catalog/Info/Outlines/Dests, and `/Pages` tree are read).
pub fn open_lazy_file(file: File, file_len: u64, limit: usize) -> Result<PdfDocument, String> {
    let shared = SharedBacking::File { file: Arc::new(file), len: file_len };
    open_lazy_backing(WindowedBacking::new(shared), limit, false, true)
}

/// Opens a shared-bytes PDF lazily (avoids eagerly decoding all pages and copying all images).
/// Populates any widget fields up front so crash recovery keeps full field parity.
pub fn open_lazy_bytes(bytes: Arc<Vec<u8>>, limit: usize) -> Result<PdfDocument, String> {
    let shared = SharedBacking::Bytes(bytes);
    open_lazy_backing(WindowedBacking::new(shared), limit, true, false)
}

fn open_lazy_backing(
    mut backing: WindowedBacking,
    limit: usize,
    eager_acroform_fields: bool,
    streamed_file: bool,
) -> Result<PdfDocument, String> {
    const BUDGET_ERROR: &str = "Decoded PDF exceeds the available document memory budget.";
    let file_len = backing.len();
    let head = backing.read_at(0, 1024)?;
    let Some(base_off) = head.windows(5).position(|w| w == b"%PDF-").map(|p| p as u64) else {
        return Err(String::from("not a valid PDF file (missing %PDF- header)"));
    };

    let tail_off = file_len.saturating_sub(4096);
    let tail = backing.read_at(tail_off, 4096)?;
    let first_off_rel = parser::find_startxref_u64(&tail)
        .ok_or_else(|| String::from("PDF is missing a valid cross-reference table"))?;
    let first_off = first_off_rel.saturating_add(base_off);

    let mut uncompressed: HashMap<u32, u64> = HashMap::new();
    let mut compressed: HashMap<u32, (u32, usize)> = HashMap::new();
    let mut generations: HashMap<u32, u16> = HashMap::new();
    let mut freed: HashSet<u32> = HashSet::new();
    let mut visited: HashSet<u64> = HashSet::new();
    let mut pending: Vec<u64> = vec![first_off];
    let mut root_ref: Option<u32> = None;
    let mut info_ref: Option<u32> = None;
    let mut encrypt_spec: Option<EncryptSpec> = None;
    let mut file_id: Option<Vec<u8>> = None;
    let mut xref_budget = 0usize;

    while let Some(off) = pending.pop() {
        if visited.len() >= MAX_XREF_CHAIN || off >= file_len {
            continue;
        }
        if !visited.insert(off) {
            continue;
        }
        let probe = backing.read_at(off, 4096)?;
        let ws = parser::skip_ws_idx(&probe, 0);
        if probe[ws..].starts_with(b"xref") && probe.get(ws + 4).is_none_or(|&b| b.is_ascii_whitespace()) {
            let xref_off = off.saturating_add(ws as u64);
            let trailer = read_classic_xref_section(
                &mut backing,
                xref_off,
                base_off,
                &mut uncompressed,
                &mut compressed,
                &mut generations,
                &mut freed,
            )?;
            if let Some(tr) = trailer {
                if encrypt_spec.is_none() {
                    encrypt_spec = parser::extract_encrypt_spec(&tr);
                }
                if file_id.is_none() {
                    file_id = extract_trailer_file_id(&tr);
                }
                if root_ref.is_none() {
                    root_ref = parser::dict_ref(&tr, b"/Root");
                }
                if info_ref.is_none() {
                    info_ref = parser::dict_ref(&tr, b"/Info");
                }
                if let Some(prev) = dict_u64(&tr, b"/Prev") {
                    pending.push(prev.saturating_add(base_off));
                }
                if let Some(xstm) = dict_u64(&tr, b"/XRefStm") {
                    pending.push(xstm.saturating_add(base_off));
                }
            }
        } else if parser::match_obj_header_at(&probe, 0).is_some() {
            // PDF 1.5+ XRef stream object at `off`.
            let mut tmp = LazyState {
                backing,
                uncompressed: HashMap::new(),
                compressed: HashMap::new(),
                generations: HashMap::new(),
                crypto: None,
                encrypt_obj_id: None,
                meta_cache: HashMap::new(),
                meta_lru: VecDeque::new(),
                meta_bytes: 0,
                objstm_cache: HashMap::new(),
                objstm_lru: VecDeque::new(),
                page_has_text: HashMap::new(),
                page_text_cache: HashMap::new(),
                page_text_bytes: 0,
            };
            let xref_obj = tmp.read_uncompressed_at(off, 0, true);
            backing = tmp.backing;
            if let Some(obj) = xref_obj {
                if encrypt_spec.is_none() {
                    encrypt_spec = parser::extract_encrypt_spec(&obj.dict);
                }
                if file_id.is_none() {
                    file_id = extract_trailer_file_id(&obj.dict);
                }
                if parser::is_type_dict(&obj.dict, b"/XRef") {
                    if root_ref.is_none() {
                        root_ref = parser::dict_ref(&obj.dict, b"/Root");
                    }
                    if info_ref.is_none() {
                        info_ref = parser::dict_ref(&obj.dict, b"/Info");
                    }
                    if let Some(prev) = dict_u64(&obj.dict, b"/Prev") {
                        pending.push(prev.saturating_add(base_off));
                    }
                    let pdf_obj = obj.as_pdf_obj();
                    let mut section_uncomp = HashMap::new();
                    if let Err(err) = parser::parse_xref_stream_u64(
                        &pdf_obj,
                        &mut section_uncomp,
                        &mut compressed,
                        &mut freed,
                        &mut xref_budget,
                    ) {
                        if encrypt_spec.is_some() {
                            return Err(String::from("encrypted or password-protected PDFs are not supported"));
                        }
                        return Err(err);
                    }
                    for (id, rel_off) in section_uncomp {
                        let abs_off = rel_off.saturating_add(base_off);
                        if abs_off < file_len
                            && !compressed.contains_key(&id)
                            && !freed.contains(&id)
                            && !uncompressed.contains_key(&id)
                        {
                            uncompressed.insert(id, abs_off);
                        }
                    }
                }
            }
        }
    }

    if uncompressed.is_empty() && compressed.is_empty() {
        return Err(String::from("PDF cross-reference table is empty"));
    }

    let max_obj_num = uncompressed.keys().chain(compressed.keys()).copied().max().unwrap_or(0);
    let shared_backing = backing.shared.clone();

    let mut st = LazyState {
        backing,
        uncompressed,
        compressed,
        generations,
        crypto: None,
        encrypt_obj_id: None,
        meta_cache: HashMap::new(),
        meta_lru: VecDeque::new(),
        meta_bytes: 0,
        objstm_cache: HashMap::new(),
        objstm_lru: VecDeque::new(),
        page_has_text: HashMap::new(),
        page_text_cache: HashMap::new(),
        page_text_bytes: 0,
    };

    if let Some(spec) = encrypt_spec {
        let (enc_dict, enc_id) = match spec {
            EncryptSpec::Ref(id) => {
                let obj = st
                    .fetch_object(id, false, false)
                    .ok_or_else(|| String::from("encrypted or password-protected PDFs are not supported"))?;
                (obj.dict.clone(), Some(id))
            }
            EncryptSpec::Inline(bytes) => (bytes, None),
        };
        let crypto = Arc::new(PdfCrypto::from_encrypt_dict(&enc_dict, file_id.as_deref().unwrap_or(&[]))?);
        st.crypto = Some(crypto);
        st.encrypt_obj_id = enc_id;
    }

    // Collect page order + inherited MediaBox/CropBox + Rotate by walking ONLY the /Pages tree.
    let mut page_order = Vec::new();
    let mut page_boxes: HashMap<u32, ([f32; 4], i32)> = HashMap::new();
    if let Some(rid) = root_ref {
        if let Some(root) = st.fetch_object(rid, false, true) {
            if let Some(pages_id) = parser::dict_ref(&root.dict, b"/Pages") {
                let mut visited_pages = HashSet::new();
                walk_lazy_pages(&mut st, pages_id, 0, None, 0, &mut visited_pages, &mut page_order, &mut page_boxes);
            }
        }
    }

    let retained_est = page_order.len().saturating_mul(size_of::<PdfPage>()).saturating_add(size_of::<PdfDocument>());
    if retained_est > limit {
        return Err(BUDGET_ERROR.to_owned());
    }

    let mut page_id_to_idx: HashMap<u32, usize> = HashMap::with_capacity(page_order.len());
    for (idx, &pid) in page_order.iter().enumerate() {
        page_id_to_idx.insert(pid, idx);
    }
    let mut pages = Vec::with_capacity(page_order.len().max(1));
    let empty_dests = HashMap::new();
    for &pid in &page_order {
        let (media_box, rotation) = page_boxes.get(&pid).copied().unwrap_or(([0.0, 0.0, 595.0, 842.0], 0));
        let form_fields = if eager_acroform_fields {
            extract_page_widgets_only(&mut st, pid, &page_id_to_idx, &empty_dests)
        } else {
            Vec::new()
        };
        pages.push(PdfPage {
            orig_obj_id: Some(pid),
            media_box,
            rotation: rotation.rem_euclid(360),
            ops: Arc::default(),
            links: Vec::new(),
            form_fields,
            overlays: Vec::new(),
            loaded: false,
        });
    }
    if pages.is_empty() {
        pages.push(PdfPage::blank(595.0, 842.0));
    }

    // Extract title & optional warning from /Info.
    let (title, encode_warning) = if let Some(iid) = info_ref {
        if let Some(info_obj) = st.fetch_object(iid, false, true) {
            (
                crate::pdf_doc::extract_dict_string(&info_obj.dict, b"/Title"),
                crate::pdf_doc::extract_dict_string(&info_obj.dict, b"/DrinEncodeWarning"),
            )
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    // Extract named destinations & outlines using a small closure of Catalog/Outlines/Dests objects.
    let mut meta_owned: HashMap<u32, Arc<OwnedPdfObj>> = HashMap::new();
    if let Some(rid) = root_ref {
        collect_catalog_nav_objects(&mut st, rid, &mut meta_owned);
    }
    let meta_refs: HashMap<u32, PdfObj<'_>> = meta_owned.iter().map(|(&id, o)| (id, o.as_pdf_obj())).collect();
    let named_dests = crate::pdf_doc::build_named_dests_pub(root_ref, &meta_refs, &page_id_to_idx);
    let outlines = extract_outlines(root_ref, &meta_refs, &page_id_to_idx, &named_dests);

    let mut warnings = Vec::new();
    if let Some(w) = encode_warning {
        warnings.push(w);
    }

    let crypto = st.crypto.clone();
    let encrypt_obj_id = st.encrypt_obj_id;
    let read_only_reason = if streamed_file {
        Some(String::from(
            "Large streamed PDF (> 32 MiB) — opened read-only to protect RAM and SSD. Copy or export text as Markdown.",
        ))
    } else if crypto.is_some() {
        Some(String::from("Encrypted PDF — opened read-only. Copy or export text as Markdown."))
    } else {
        None
    };

    let source = Arc::new(LazyPdfSource {
        state: Mutex::new(st),
        shared_backing,
        crypto,
        encrypt_obj_id,
        font_cache: Mutex::new(PdfFontCache::default()),
        page_id_to_idx,
        named_dests,
    });
    let doc = PdfDocument::from_lazy(
        title,
        pages,
        outlines,
        warnings,
        root_ref,
        info_ref,
        max_obj_num,
        usize::try_from(first_off_rel).ok(),
        read_only_reason,
        source,
    );
    if limit != usize::MAX && doc.memory_bytes() > limit {
        return Err(BUDGET_ERROR.to_owned());
    }
    Ok(doc)
}

fn read_classic_xref_section(
    backing: &mut WindowedBacking,
    xref_off: u64,
    base_off: u64,
    uncompressed: &mut HashMap<u32, u64>,
    compressed: &mut HashMap<u32, (u32, usize)>,
    generations: &mut HashMap<u32, u16>,
    freed: &mut HashSet<u32>,
) -> Result<Option<Vec<u8>>, String> {
    let file_len = backing.len();
    let mut chunk_size = 64 * 1024usize;
    let buf = loop {
        let data = backing.read_at(xref_off, chunk_size)?;
        if let Some(tpos) = find_trailer_keyword(&data) {
            let d_start = parser::skip_ws_idx(&data, tpos + 7);
            if parser::find_dict_end(&data, d_start).is_some() {
                break data;
            }
        }
        if chunk_size >= MAX_XREF_READ_BYTES || xref_off.saturating_add(data.len() as u64) >= file_len {
            break data;
        }
        chunk_size = (chunk_size * 4).min(MAX_XREF_READ_BYTES);
    };

    let mut i = 4usize; // skip "xref"
    while i < buf.len() {
        i = parser::skip_ws_idx(&buf, i);
        if buf[i..].starts_with(b"trailer") && buf.get(i + 7).is_none_or(|&b| b.is_ascii_whitespace() || b == b'<') {
            i = parser::skip_ws_idx(&buf, i + 7);
            if let Some(dict_end) = parser::find_dict_end(&buf, i) {
                return Ok(Some(buf[i..dict_end].to_vec()));
            }
            return Ok(None);
        }
        let Some((first_obj, next_i)) = parser::parse_u32_at(&buf, i) else { break };
        i = parser::skip_ws_idx(&buf, next_i);
        let Some((count, next_i)) = parser::parse_u32_at(&buf, i) else { break };
        i = parser::skip_ws_idx(&buf, next_i);
        if count as usize > MAX_OBJECTS {
            return Err(format!("PDF xref subsection exceeds limit ({count} > {MAX_OBJECTS})"));
        }
        let mut effective_first = first_obj;
        for k in 0..count {
            let Some((off, next_i)) = parser::parse_u64_at(&buf, i) else { return Ok(None) };
            i = parser::skip_ws_idx(&buf, next_i);
            let Some((gen_num, next_i)) = parser::parse_u32_at(&buf, i) else { return Ok(None) };
            i = parser::skip_ws_idx(&buf, next_i);
            let Some(&flag) = buf.get(i) else { return Ok(None) };
            i = parser::skip_ws_idx(&buf, i + 1);
            // Some PDF writers emit `xref\n1 N` starting with `0000000000 65535 f` (off-by-one object IDs).
            if k == 0 && effective_first == 1 && flag == b'f' && off == 0 && gen_num == 65535 {
                effective_first = 0;
            }
            let Some(id) = effective_first.checked_add(k) else { return Ok(None) };
            if compressed.contains_key(&id) || freed.contains(&id) || uncompressed.contains_key(&id) {
                continue;
            }
            if uncompressed.len() + compressed.len() + freed.len() >= MAX_OBJECTS {
                return Err("PDF cross-reference exceeds the object limit.".into());
            }
            let abs_off = off.saturating_add(base_off);
            match flag {
                b'n' if off > 0 && abs_off < file_len => {
                    uncompressed.insert(id, abs_off);
                    if let Ok(g) = u16::try_from(gen_num) {
                        if g != 0 {
                            generations.insert(id, g);
                        }
                    }
                }
                b'n' if off == 0 => {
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

fn find_trailer_keyword(data: &[u8]) -> Option<usize> {
    let mut i = 0;
    while let Some(pos) = parser::find_subslice(data, i, b"trailer") {
        let before_ok = pos == 0 || data[pos - 1].is_ascii_whitespace();
        let after_ok = data.get(pos + 7).is_none_or(|&b| b.is_ascii_whitespace() || b == b'<');
        if before_ok && after_ok {
            return Some(pos);
        }
        i = pos + 7;
    }
    None
}

fn dict_u64(dict: &[u8], key: &[u8]) -> Option<u64> {
    let val = parser::dict_value_slice(dict, key)?;
    let (n, _) = parser::parse_u64_at(val, 0)?;
    Some(n)
}

#[allow(clippy::too_many_arguments)]
fn walk_lazy_pages(
    st: &mut LazyState,
    node_id: u32,
    depth: usize,
    inherited_box: Option<[f32; 4]>,
    inherited_rot: i32,
    visited: &mut HashSet<u32>,
    out_order: &mut Vec<u32>,
    out_boxes: &mut HashMap<u32, ([f32; 4], i32)>,
) {
    if depth >= MAX_PAGE_TREE_DEPTH || out_order.len() >= MAX_OBJECTS || !visited.insert(node_id) {
        return;
    }
    let Some(obj) = st.fetch_object(node_id, false, true) else { return };
    let cur_box = parser::dict_f32_array(&obj.dict, b"/CropBox")
        .filter(|a| a.len() >= 4)
        .map(|a| [a[0], a[1], a[2], a[3]])
        .or_else(|| {
            parser::dict_f32_array(&obj.dict, b"/MediaBox").filter(|a| a.len() >= 4).map(|a| [a[0], a[1], a[2], a[3]])
        })
        .or(inherited_box);
    let cur_rot = parser::dict_i32(&obj.dict, b"/Rotate").unwrap_or(inherited_rot);

    if parser::is_type_dict(&obj.dict, b"/Pages") {
        let kids = if let Some(kval) = parser::dict_value_slice(&obj.dict, b"/Kids") {
            let arr_slice = if kval.starts_with(b"[") {
                let end = parser::find_array_end(kval, 0).unwrap_or(kval.len());
                Some(kval[..end].to_vec())
            } else if let Some(rid) = parser::extract_refs(kval).into_iter().next() {
                st.fetch_object(rid, false, true).map(|o| o.dict.clone())
            } else {
                None
            };
            arr_slice.map(|s| parser::extract_refs(&s)).unwrap_or_default()
        } else {
            Vec::new()
        };
        for kid in kids {
            walk_lazy_pages(st, kid, depth + 1, cur_box, cur_rot, visited, out_order, out_boxes);
        }
    } else if parser::is_type_dict(&obj.dict, b"/Page") {
        out_order.push(node_id);
        out_boxes.insert(node_id, (cur_box.unwrap_or([0.0, 0.0, 595.0, 842.0]), cur_rot));
    }
}

fn extract_page_widgets_only(
    st: &mut LazyState,
    page_id: u32,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
) -> Vec<PdfFormField> {
    let Some(page_obj) = st.fetch_object(page_id, false, true) else { return Vec::new() };
    let Some(aval) = parser::dict_value_slice(&page_obj.dict, b"/Annots") else { return Vec::new() };
    let mut owned: HashMap<u32, Arc<OwnedPdfObj>> = HashMap::new();
    let annot_refs = if aval.starts_with(b"[") {
        let end = parser::find_array_end(aval, 0).unwrap_or(aval.len());
        parser::extract_refs(&aval[..end])
    } else if let Some(rid) = parser::extract_refs(aval).into_iter().next() {
        if let Some(aobj) = st.fetch_object(rid, false, true) {
            let refs = parser::extract_refs(&aobj.dict);
            owned.insert(rid, aobj);
            refs
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    for rid in annot_refs.into_iter().take(256) {
        if let Some(aobj) = st.fetch_object(rid, false, true) {
            let mut cur_parent = parser::dict_ref(&aobj.dict, b"/Parent");
            for _ in 0..4 {
                let Some(pid) = cur_parent else { break };
                cur_parent = fetch_into(st, pid, false, true, &mut owned)
                    .and_then(|pobj| parser::dict_ref(&pobj.dict, b"/Parent"));
            }
            owned.insert(rid, aobj);
        }
    }
    let refs: HashMap<u32, PdfObj<'_>> = owned.iter().map(|(&id, o)| (id, o.as_pdf_obj())).collect();
    let (_, forms) = crate::pdf_doc::extract_page_annots_pub(&page_obj.dict, &refs, page_id_to_idx, named_dests);
    forms
}

fn collect_catalog_nav_objects(st: &mut LazyState, root_id: u32, out: &mut HashMap<u32, Arc<OwnedPdfObj>>) {
    let Some(root) = st.fetch_object(root_id, false, true) else { return };
    out.insert(root_id, Arc::clone(&root));

    // Outlines chain (bounded to 300 nodes, including /A -> /D indirect destinations).
    if let Some(outlines_id) = parser::dict_ref(&root.dict, b"/Outlines") {
        let mut stack = vec![outlines_id];
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            if seen.len() >= 400 || !seen.insert(id) {
                continue;
            }
            let Some(obj) = st.fetch_object(id, false, true) else { continue };
            for key in
                [b"/First".as_slice(), b"/Next".as_slice(), b"/A".as_slice(), b"/Dest".as_slice(), b"/D".as_slice()]
            {
                if let Some(r) = parser::dict_ref(&obj.dict, key) {
                    stack.push(r);
                }
            }
            if let Some(a_val) = parser::dict_value_slice(&obj.dict, b"/A") {
                if a_val.starts_with(b"<<") {
                    let end = parser::find_dict_end(a_val, 0).unwrap_or(a_val.len());
                    if let Some(d_ref) = parser::dict_ref(&a_val[..end], b"/D") {
                        stack.push(d_ref);
                    }
                }
            }
            out.insert(id, obj);
        }
    }

    // Named destinations (/Dests dict — inline or indirect — and /Names -> /Dests tree).
    if let Some(dests_val) = parser::dict_value_slice(&root.dict, b"/Dests") {
        let d_slice = resolve_subdict(st, dests_val, out);
        for r in parser::extract_refs(&d_slice).into_iter().take(512) {
            let _ = fetch_into(st, r, false, true, out);
        }
    }
    if let Some(names_val) = parser::dict_value_slice(&root.dict, b"/Names") {
        let names_dict = resolve_subdict(st, names_val, out);
        if let Some(dests_tree_val) = parser::dict_value_slice(&names_dict, b"/Dests") {
            let mut stack = Vec::new();
            let mut inline_roots = Vec::new();
            if dests_tree_val.starts_with(b"<<") {
                let end = parser::find_dict_end(dests_tree_val, 0).unwrap_or(dests_tree_val.len());
                inline_roots.push(dests_tree_val[..end].to_vec());
            } else if let Some(tree_id) = parser::extract_refs(dests_tree_val).into_iter().next() {
                stack.push(tree_id);
            }
            let mut seen = HashSet::new();
            let visit_node = |st: &mut LazyState,
                              node_dict: &[u8],
                              stack: &mut Vec<u32>,
                              out: &mut HashMap<u32, Arc<OwnedPdfObj>>| {
                if let Some(kval) = parser::dict_value_slice(node_dict, b"/Kids") {
                    if kval.starts_with(b"[") {
                        let end = parser::find_array_end(kval, 0).unwrap_or(kval.len());
                        stack.extend(parser::extract_refs(&kval[..end]));
                    } else if let Some(kid_arr_id) = parser::extract_refs(kval).into_iter().next() {
                        if let Some(arr_obj) = fetch_into(st, kid_arr_id, false, true, out) {
                            stack.extend(parser::extract_refs(&arr_obj.dict));
                        }
                    }
                }
                if let Some(nval) = parser::dict_value_slice(node_dict, b"/Names") {
                    if let Some(arr_id) =
                        parser::extract_refs(nval).into_iter().next().filter(|_| !nval.starts_with(b"["))
                    {
                        if let Some(arr_obj) = st.fetch_object(arr_id, false, true) {
                            for r in parser::extract_refs(&arr_obj.dict).into_iter().take(512) {
                                let _ = fetch_into(st, r, false, true, out);
                            }
                            out.insert(arr_id, arr_obj);
                        }
                    } else {
                        let end = parser::find_array_end(nval, 0).unwrap_or(nval.len());
                        for r in parser::extract_refs(&nval[..end]).into_iter().take(512) {
                            let _ = fetch_into(st, r, false, true, out);
                        }
                    }
                }
            };
            for inline in &inline_roots {
                visit_node(st, inline, &mut stack, out);
            }
            while let Some(id) = stack.pop() {
                if seen.len() >= 512 || !seen.insert(id) {
                    continue;
                }
                let Some(node) = st.fetch_object(id, false, true) else { continue };
                let nd = node.dict.clone();
                visit_node(st, &nd, &mut stack, out);
                out.insert(id, node);
            }
        }
    }
}

/// Collects ONLY the objects needed to render (or text-extract) a single page: content streams,
/// fonts, Form XObjects, and (when `!text_only`) ExtGStates, ColorSpaces, Annots, and header-only
/// Image XObjects — never reading image streams!
fn collect_page_objects(st: &mut LazyState, page_obj_id: u32, text_only: bool) -> HashMap<u32, Arc<OwnedPdfObj>> {
    let mut out: HashMap<u32, Arc<OwnedPdfObj>> = HashMap::new();
    let Some(page_obj) = st.fetch_object(page_obj_id, false, true) else { return out };
    out.insert(page_obj_id, Arc::clone(&page_obj));

    // Walk /Parent chain for inherited /Resources, /MediaBox, /Rotate.
    let mut cur_parent = parser::dict_ref(&page_obj.dict, b"/Parent");
    let mut inherited_res: Option<Vec<u8>> = None;
    for _ in 0..16 {
        let Some(pid) = cur_parent else { break };
        if out.contains_key(&pid) {
            break;
        }
        let Some(pobj) = st.fetch_object(pid, false, true) else { break };
        if inherited_res.is_none() && parser::dict_value_slice(&pobj.dict, b"/Resources").is_some() {
            inherited_res = Some(pobj.dict.clone());
        }
        cur_parent = parser::dict_ref(&pobj.dict, b"/Parent");
        out.insert(pid, pobj);
    }

    // Load page /Contents streams.
    if let Some(cval) = parser::dict_value_slice(&page_obj.dict, b"/Contents") {
        let c_refs = if cval.starts_with(b"[") {
            let end = parser::find_array_end(cval, 0).unwrap_or(cval.len());
            parser::extract_refs(&cval[..end])
        } else if let Some(rid) = parser::extract_refs(cval).into_iter().next() {
            if let Some(cobj) = st.fetch_object(rid, true, false) {
                if cobj.stream.is_none() && parser::skip_ws(&cobj.dict).starts_with(b"[") {
                    let sub = parser::extract_refs(&cobj.dict);
                    out.insert(rid, cobj);
                    sub
                } else {
                    out.insert(rid, cobj);
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        for rid in c_refs.into_iter().take(64) {
            let _ = fetch_into(st, rid, true, false, &mut out);
        }
    }

    // Collect /Resources from page (or inherited parent).
    if let Some(rval) = parser::dict_value_slice(&page_obj.dict, b"/Resources") {
        collect_resources(st, rval, 0, text_only, &mut out);
    } else if let Some(parent_dict) = inherited_res {
        if let Some(rval) = parser::dict_value_slice(&parent_dict, b"/Resources") {
            collect_resources(st, rval, 0, text_only, &mut out);
        }
    }

    // Collect /Annots (links & AcroForm widgets, including multi-hop /A -> /D and /Parent chains).
    if !text_only {
        if let Some(aval) = parser::dict_value_slice(&page_obj.dict, b"/Annots") {
            let annot_refs = if aval.starts_with(b"[") {
                let end = parser::find_array_end(aval, 0).unwrap_or(aval.len());
                parser::extract_refs(&aval[..end])
            } else if let Some(rid) = parser::extract_refs(aval).into_iter().next() {
                if let Some(aobj) = st.fetch_object(rid, false, true) {
                    let refs = parser::extract_refs(&aobj.dict);
                    out.insert(rid, aobj);
                    refs
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            for rid in annot_refs.into_iter().take(256) {
                if out.len() >= MAX_PAGE_CLOSURE_OBJS {
                    break;
                }
                if let Some(aobj) = st.fetch_object(rid, false, true) {
                    if let Some(act_id) = parser::dict_ref(&aobj.dict, b"/A") {
                        if let Some(act_obj) = fetch_into(st, act_id, false, true, &mut out) {
                            if let Some(d_ref) = parser::dict_ref(&act_obj.dict, b"/D") {
                                let _ = fetch_into(st, d_ref, false, true, &mut out);
                            }
                        }
                    } else if let Some(a_val) = parser::dict_value_slice(&aobj.dict, b"/A") {
                        if a_val.starts_with(b"<<") {
                            let end = parser::find_dict_end(a_val, 0).unwrap_or(a_val.len());
                            if let Some(d_ref) = parser::dict_ref(&a_val[..end], b"/D") {
                                let _ = fetch_into(st, d_ref, false, true, &mut out);
                            }
                        }
                    }
                    if let Some(dest_id) = parser::dict_ref(&aobj.dict, b"/Dest") {
                        let _ = fetch_into(st, dest_id, false, true, &mut out);
                    }
                    let mut cur_parent = parser::dict_ref(&aobj.dict, b"/Parent");
                    for _ in 0..4 {
                        let Some(pid) = cur_parent else { break };
                        cur_parent = fetch_into(st, pid, false, true, &mut out)
                            .and_then(|pobj| parser::dict_ref(&pobj.dict, b"/Parent"));
                    }
                    out.insert(rid, aobj);
                }
            }
        }
    }

    // Guarantee inherited box/rotate helpers also see parent dicts cleanly (already inserted above).
    let _ = (find_inherited_box, find_inherited_rotate);
    out
}

fn collect_resources(
    st: &mut LazyState,
    res_val: &[u8],
    depth: usize,
    text_only: bool,
    out: &mut HashMap<u32, Arc<OwnedPdfObj>>,
) {
    if depth >= 8 || out.len() >= MAX_PAGE_CLOSURE_OBJS {
        return;
    }
    let res_dict = if res_val.starts_with(b"<<") {
        let end = parser::find_dict_end(res_val, 0).unwrap_or(res_val.len());
        res_val[..end].to_vec()
    } else if let Some(rid) = parser::extract_refs(res_val).into_iter().next() {
        let Some(robj) = st.fetch_object(rid, false, true) else { return };
        let d = robj.dict.clone();
        out.insert(rid, robj);
        d
    } else {
        return;
    };

    // 1. /Font
    if let Some(fval) = parser::dict_value_slice(&res_dict, b"/Font") {
        let fdict = resolve_subdict(st, fval, out);
        for fid in parser::extract_refs(&fdict).into_iter().take(128) {
            collect_font_closure(st, fid, out);
        }
    }
    if !text_only {
        // 2. /ExtGState
        if let Some(gval) = parser::dict_value_slice(&res_dict, b"/ExtGState") {
            let gdict = resolve_subdict(st, gval, out);
            for gid in parser::extract_refs(&gdict).into_iter().take(128) {
                let _ = fetch_into(st, gid, false, true, out);
            }
        }
        // 3. /ColorSpace
        if let Some(cval) = parser::dict_value_slice(&res_dict, b"/ColorSpace") {
            let cdict = resolve_subdict(st, cval, out);
            for cid in parser::extract_refs(&cdict).into_iter().take(128) {
                if let Some(cobj) = fetch_into(st, cid, false, true, out) {
                    collect_colorspace_refs(st, &cobj.dict, 0, out);
                }
            }
        }
        // 3b. /Shading (axial/radial gradients + their /ColorSpace and /Function streams)
        if let Some(sval) = parser::dict_value_slice(&res_dict, b"/Shading") {
            let sdict = resolve_subdict(st, sval, out);
            for sid in parser::extract_refs(&sdict).into_iter().take(64) {
                if let Some(sobj) = fetch_into(st, sid, false, true, out) {
                    let sd = sobj.dict.clone();
                    if let Some(cs_v) = parser::dict_value_slice(&sd, b"/ColorSpace") {
                        collect_colorspace_refs(st, cs_v, 0, out);
                    }
                    if let Some(fn_v) = parser::dict_value_slice(&sd, b"/Function") {
                        for fid in parser::extract_refs(fn_v).into_iter().take(8) {
                            if let Some(fobj) = fetch_into(st, fid, true, true, out) {
                                if let Some(subs) = parser::dict_value_slice(&fobj.dict.clone(), b"/Functions") {
                                    for sub_id in parser::extract_refs(subs).into_iter().take(16) {
                                        let _ = fetch_into(st, sub_id, true, true, out);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // 4. /XObject: Forms are loaded with stream + recursed; Images are loaded HEADER-ONLY (or skipped when text_only).
    if let Some(xval) = parser::dict_value_slice(&res_dict, b"/XObject") {
        let xdict = resolve_subdict(st, xval, out);
        for xid in parser::extract_refs(&xdict).into_iter().take(256) {
            if out.len() >= MAX_PAGE_CLOSURE_OBJS || out.contains_key(&xid) {
                continue;
            }
            let Some(hdr) = st.fetch_object(xid, false, true) else { continue };
            if parser::dict_value_slice(&hdr.dict, b"/Subtype").is_some_and(|v| v.starts_with(b"/Form")) {
                let Some(full) = st.fetch_object(xid, true, false) else { continue };
                let fdict = full.dict.clone();
                out.insert(xid, full);
                if let Some(sub_res) = parser::dict_value_slice(&fdict, b"/Resources") {
                    collect_resources(st, sub_res, depth + 1, text_only, out);
                }
            } else if !text_only {
                // Image XObject: keep header-only so 5 MiB JPEG bytes stay off the UI thread!
                out.insert(xid, hdr);
            }
        }
    }
}

fn resolve_subdict(st: &mut LazyState, val: &[u8], out: &mut HashMap<u32, Arc<OwnedPdfObj>>) -> Vec<u8> {
    if val.starts_with(b"<<") {
        let end = parser::find_dict_end(val, 0).unwrap_or(val.len());
        val[..end].to_vec()
    } else if let Some(rid) = parser::extract_refs(val).into_iter().next() {
        if let Some(obj) = st.fetch_object(rid, false, true) {
            let d = obj.dict.clone();
            out.insert(rid, obj);
            d
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    }
}

fn collect_font_closure(st: &mut LazyState, font_id: u32, out: &mut HashMap<u32, Arc<OwnedPdfObj>>) {
    if out.contains_key(&font_id) || out.len() >= MAX_PAGE_CLOSURE_OBJS {
        return;
    }
    let Some(mut fobj) = st.fetch_object(font_id, false, true) else { return };
    if parser::dict_value_slice(&fobj.dict, b"/Length").is_some() && !parser::is_type_dict(&fobj.dict, b"/Font") {
        if let Some(with_stm) = st.fetch_object(font_id, true, true) {
            fobj = with_stm;
        }
    }
    let fdict = fobj.dict.clone();
    out.insert(font_id, fobj);

    if let Some(tu_id) = parser::dict_ref(&fdict, b"/ToUnicode") {
        let _ = fetch_into(st, tu_id, true, true, out);
    }
    for key in [b"/Encoding".as_slice(), b"/FontDescriptor".as_slice(), b"/Widths".as_slice(), b"/W".as_slice()] {
        if let Some(rid) = parser::dict_ref(&fdict, key) {
            let _ = fetch_into(st, rid, false, true, out);
        }
    }
    if let Some(dval) = parser::dict_value_slice(&fdict, b"/DescendantFonts") {
        let cid_refs = if dval.starts_with(b"[") {
            let end = parser::find_array_end(dval, 0).unwrap_or(dval.len());
            parser::extract_refs(&dval[..end])
        } else if let Some(arr_id) = parser::extract_refs(dval).into_iter().next() {
            if let Some(arr_obj) = fetch_into(st, arr_id, false, true, out) {
                parser::extract_refs(&arr_obj.dict)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        for cid_id in cid_refs.into_iter().take(4) {
            collect_font_closure(st, cid_id, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_doc::{decode_pdf_document, PdfDrawOp, PdfImagePayload, PdfJpegColor};
    use std::io::Write;

    fn build_pdf(objects: &[(u32, Vec<u8>)], root_id: u32) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = HashMap::new();
        let mut max_id = 0u32;
        for (id, body) in objects {
            offsets.insert(*id, out.len());
            max_id = max_id.max(*id);
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref_off = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", max_id + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for id in 1..=max_id {
            if let Some(&off) = offsets.get(&id) {
                out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
            } else {
                out.extend_from_slice(b"0000000000 65535 f \n");
            }
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root {root_id} 0 R >>\nstartxref\n{xref_off}\n%%EOF\n", max_id + 1)
                .as_bytes(),
        );
        out
    }

    fn minimal_jpeg_1x1() -> Vec<u8> {
        vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x48, 0x00, 0x48,
            0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09,
            0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F,
            0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29,
            0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF,
            0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0xFF, 0xC4,
            0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x7F, 0x00, 0xFF, 0xD9,
        ]
    }

    #[test]
    fn lazy_file_opens_multi_page_evicts_lru_and_materializes_separation_jpeg() {
        let jpg = minimal_jpeg_1x1();
        let mut objs = Vec::new();
        let mut kids = String::new();
        let page_count = 12u32;
        objs.push((1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()));
        objs.push((3, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()));
        objs.push((4, b"[/Separation /Black /DeviceGray 5 0 R]".to_vec()));
        objs.push((5, b"<< /FunctionType 4 /Domain [0 1] /Range [0 1] >>".to_vec()));
        let mut img_body = format!(
            "<< /Type /XObject /Subtype /Image /Width 5000 /Height 7000 /BitsPerComponent 8 /ColorSpace 4 0 R /Filter /DCTDecode /Length {} >>\nstream\n",
            jpg.len()
        )
        .into_bytes();
        img_body.extend_from_slice(&jpg);
        img_body.extend_from_slice(b"\nendstream");
        objs.push((6, img_body));

        let mut next_id = 10u32;
        for p in 0..page_count {
            let pid = next_id;
            let cid = next_id + 1;
            next_id += 2;
            kids.push_str(&format!("{pid} 0 R "));
            let stream = if p == 0 {
                b"q 500 0 0 700 20 20 cm /Im0 Do Q\nBT /F1 12 Tf 72 720 Td (Cover) Tj ET".to_vec()
            } else {
                format!("BT /F1 12 Tf 72 720 Td (Slide {p} keyword_{p}) Tj ET").into_bytes()
            };
            let mut cbody = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
            cbody.extend_from_slice(&stream);
            cbody.extend_from_slice(b"\nendstream");
            let pbody = format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> /XObject << /Im0 6 0 R >> >> /Contents {cid} 0 R >>"
            )
            .into_bytes();
            objs.push((pid, pbody));
            objs.push((cid, cbody));
        }
        objs.push((2, format!("<< /Type /Pages /Count {page_count} /Kids [{kids}] >>").into_bytes()));

        let pdf_bytes = build_pdf(&objs, 1);
        let path = std::env::temp_dir().join(format!("drin_lazy_test_{}.pdf", std::process::id()));
        std::fs::File::create(&path).unwrap().write_all(&pdf_bytes).unwrap();

        let file = std::fs::File::open(&path).unwrap();
        let mut doc = open_lazy_file(file, pdf_bytes.len() as u64, usize::MAX).unwrap();
        assert!(doc.is_lazy());
        assert_eq!(doc.pages.len(), page_count as usize);
        assert!(doc.pages.iter().all(|p| !p.loaded), "pages must stay unloaded on open");
        assert!(doc.images.is_empty(), "images must not be eagerly extracted on open");

        // Load page 0: gets lazy image handle for 5000x7000 JPEG with /Separation /Black -> Invert.
        doc.ensure_page_loaded(0);
        assert!(doc.pages[0].loaded);
        let img = doc.find_image("pdf-img-6").expect("lazy image asset registered");
        let PdfImagePayload::Lazy(handle) = &img.payload else {
            panic!("expected Lazy image payload, got {:?}", img.payload);
        };
        assert_eq!((handle.width, handle.height), (5000, 7000));
        let materialized = handle.materialize().expect("materialize lazy JPEG");
        match materialized {
            PdfImagePayload::Jpeg { bytes, color } => {
                assert_eq!(bytes.as_slice(), jpg.as_slice());
                assert_eq!(color, PdfJpegColor::Invert);
            }
            other => panic!("expected Jpeg Invert, got {other:?}"),
        }

        // Load all 12 pages and verify LRU eviction bounds loaded pages to <= 8.
        for idx in 0..page_count as usize {
            doc.ensure_page_loaded(idx);
        }
        let loaded_count = doc.pages.iter().filter(|p| p.loaded).count();
        assert!(loaded_count <= 8, "expected bounded LRU loaded pages, got {loaded_count}");
        assert!(!doc.pages[0].loaded, "oldest page 0 should have been evicted");

        // Page insertion/deletion must not corrupt LRU eviction tracking.
        doc.pages.insert(0, PdfPage::blank(595.0, 842.0));
        doc.ensure_page_loaded(1);
        assert!(doc.pages[1].loaded);
        doc.pages.remove(0);

        // Search finds text even on evicted / unloaded pages.
        assert_eq!(doc.search_pages("keyword_11"), vec![11]);
        assert_eq!(doc.search_pages("cover"), vec![0]);
        assert!(doc.to_markdown().contains("keyword_7"));
        drop(doc);
        let _ = std::fs::remove_file(&path);

        // Also verify open_lazy_bytes works identically on shared in-memory bytes.
        let mut bytes_doc = open_lazy_bytes(Arc::new(pdf_bytes), usize::MAX).unwrap();
        assert!(bytes_doc.is_lazy());
        assert_eq!(bytes_doc.pages.len(), page_count as usize);
        bytes_doc.ensure_page_loaded(0);
        assert!(bytes_doc.pages[0].loaded);
        assert_eq!(bytes_doc.search_pages("keyword_5"), vec![5]);
    }

    #[test]
    fn coalesces_glyph_by_glyph_words_preserves_subscripts_and_links_urls() {
        let stream = concat!(
            "BT /F1 1 Tf 10 0 0 10 50 700 Tm ",
            "[(H)800]TJ 0.75 -0.33 TD (2)Tj 0.50 0.33 TD [(C)]TJ 0.70 0 Td [(O)795]TJ 0.75 -0.33 TD (3)Tj ",
            "ET\n",
            "BT /F1 1 Tf 10 0 0 10 50 650 Tm ",
            "[(h)]TJ 0.55 0 Td [(t)]TJ 0.33 0 Td [(t)]TJ 0.33 0 Td [(p)]TJ 0.55 0 Td [(s)]TJ 0.50 0 Td ",
            "[(:)]TJ 0.28 0 Td [(/)]TJ 0.33 0 Td [(/)]TJ 0.33 0 Td [(e)]TJ 0.55 0 Td [(x)]TJ 0.50 0 Td ",
            "[(.)]TJ 0.28 0 Td [(o)]TJ 0.55 0 Td [(r)]TJ 0.33 0 Td [(g)]TJ ",
            "ET"
        )
        .as_bytes();
        let mut cbody = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        cbody.extend_from_slice(stream);
        cbody.extend_from_slice(b"\nendstream");
        let objs = vec![
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec()),
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
                    .to_vec(),
            ),
            (4, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()),
            (5, cbody),
        ];
        let pdf = build_pdf(&objs, 1);
        let doc = decode_pdf_document(&pdf).unwrap();
        let page = &doc.pages[0];

        // Subscripts '2' and '3' stay on their dropped y baseline (700 - 3.3 = 696.7),
        // 'H' keeps non-zero advance despite trailing 800 TJ adjustment, and URL coalesces into 1 link!
        let texts: Vec<(&str, f32, f32)> = page
            .ops
            .iter()
            .filter_map(|op| match op {
                PdfDrawOp::Text { text, y, advance, .. } => Some((text.as_str(), *y, *advance)),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|&(t, y, adv)| t == "H" && (y - 700.0).abs() < 0.2 && adv > 5.0), "{texts:?}");
        assert!(texts.iter().any(|&(t, y, _)| t == "2" && (y - 696.7).abs() < 0.2), "{texts:?}");
        assert!(texts.iter().any(|&(t, y, adv)| t == "CO" && (y - 700.0).abs() < 0.2 && adv > 10.0), "{texts:?}");
        assert!(texts.iter().any(|&(t, y, _)| t == "3" && (y - 696.7).abs() < 0.2), "{texts:?}");
        assert!(texts.iter().any(|&(t, _, _)| t == "https://ex.org"), "char-by-char URL must coalesce: {texts:?}");
        assert!(
            page.links.iter().any(|l| l.uri.as_deref() == Some("https://ex.org")),
            "coalesced URL must auto-linkify: {:?}",
            page.links
        );
    }

    #[test]
    fn lazy_xref_stream_objstm_inline_names_indirect_descendants_multihop_links_and_truncation() {
        use std::sync::atomic::AtomicBool;

        // Build a PDF 1.5 with leading garbage prefix before %PDF-1.5, /Type /ObjStm compressed
        // objects, inline Catalog /Names << /Dests ... >>, indirect /DescendantFonts array,
        // multi-hop /A -> /D link destination, and a /Type /XRef stream.
        let mut out = b"GARBAGE!".to_vec();
        let pdf_start = out.len();
        out.extend_from_slice(b"%PDF-1.5\n");

        // Compressed objects inside ObjStm (object 10):
        // 1: Catalog with inline /Names << /Dests 6 0 R >> and /Outlines 12 0 R
        // 2: Pages
        // 3: Page 0 (has link annot 7 0 R + Type0 font 20 0 R with indirect /DescendantFonts 21 0 R)
        // 4: Page 1 (target of named dest + multi-hop link)
        // 6: Names/Dests leaf mapping (target_sec) -> [4 0 R /Fit]
        // 7: Link annot with indirect /A 8 0 R
        // 8: GoTo Action with indirect /D 9 0 R
        // 9: Dest array [4 0 R /Fit]
        // 12: Outlines root -> /First 13 0 R
        // 13: Outline item with inline /A << /S /GoTo /D 9 0 R >>
        // 20: Type0 font with indirect /DescendantFonts 21 0 R
        // 21: Indirect array [22 0 R]
        // 22: CIDFont with /W [ 0 [ 500 ] ]
        let compressed_objs: Vec<(u32, &[u8])> = vec![
            (1, b"<< /Type /Catalog /Pages 2 0 R /Names << /Dests 6 0 R >> /Outlines 12 0 R >>"),
            (2, b"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>"),
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F0 20 0 R >> >> /Contents 5 0 R /Annots [7 0 R] >>",
            ),
            (
                4,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F0 20 0 R >> >> /Contents 11 0 R >>",
            ),
            (6, b"<< /Names [ (target_sec) [ 4 0 R /Fit ] ] >>"),
            (7, b"<< /Type /Annot /Subtype /Link /Rect [10 10 100 30] /A 8 0 R >>"),
            (8, b"<< /S /GoTo /D 9 0 R >>"),
            (9, b"[ 4 0 R /Fit ]"),
            (12, b"<< /Type /Outlines /First 13 0 R /Last 13 0 R >>"),
            (13, b"<< /Title (Chapter Two) /Parent 12 0 R /A << /S /GoTo /D 9 0 R >> >>"),
            (20, b"<< /Type /Font /Subtype /Type0 /BaseFont /TestCID /Encoding /Identity-H /DescendantFonts 21 0 R >>"),
            (21, b"[ 22 0 R ]"),
            (22, b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /TestCID /DW 500 /W [ 65 [ 720 ] ] >>"),
        ];

        let mut header = Vec::new();
        let mut body = Vec::new();
        for &(id, data) in &compressed_objs {
            header.extend_from_slice(format!("{id} {} ", body.len()).as_bytes());
            body.extend_from_slice(data);
            body.push(b'\n');
        }
        let first = header.len();
        let mut objstm_raw = header;
        objstm_raw.extend_from_slice(&body);

        let mut offsets: HashMap<u32, usize> = HashMap::new();
        // Object 5: Page 0 content stream (tab-separated obj header!)
        offsets.insert(5, out.len() - pdf_start);
        let s0 = b"BT /F0 12 Tf 50 700 Td <0041> Tj ET";
        out.extend_from_slice(format!("5\t0\tobj\n<< /Length {} >>\nstream\n", s0.len()).as_bytes());
        out.extend_from_slice(s0);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        // Object 11: Page 1 content stream
        offsets.insert(11, out.len() - pdf_start);
        let s1 = b"BT /F0 12 Tf 50 700 Td (SecondPageNeedle) Tj ET";
        out.extend_from_slice(format!("11 0 obj\n<< /Length {} >>\nstream\n", s1.len()).as_bytes());
        out.extend_from_slice(s1);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        // Object 10: ObjStm
        offsets.insert(10, out.len() - pdf_start);
        out.extend_from_slice(
            format!(
                "10 0 obj\n<< /Type /ObjStm /N {} /First {first} /Length {} >>\nstream\n",
                compressed_objs.len(),
                objstm_raw.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&objstm_raw);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        // Object 23: XRef stream (W = [1 4 2])
        let xref_rel_off = out.len() - pdf_start;
        offsets.insert(23, xref_rel_off);
        let mut xref_data = Vec::new();
        let push_row = |buf: &mut Vec<u8>, ty: u8, f1: u32, f2: u16| {
            buf.push(ty);
            buf.extend_from_slice(&f1.to_be_bytes());
            buf.extend_from_slice(&f2.to_be_bytes());
        };
        let mut comp_slot: HashMap<u32, u16> = HashMap::new();
        for (slot, &(id, _)) in compressed_objs.iter().enumerate() {
            comp_slot.insert(id, slot as u16);
        }
        for id in 0u32..=23 {
            if let Some(&off) = offsets.get(&id) {
                push_row(&mut xref_data, 1, off as u32, 0);
            } else if let Some(&slot) = comp_slot.get(&id) {
                push_row(&mut xref_data, 2, 10, slot);
            } else {
                push_row(&mut xref_data, 0, 0, 0);
            }
        }
        out.extend_from_slice(
            format!(
                "23 0 obj\n<< /Type /XRef /Size 24 /Root 1 0 R /W [1 4 2] /Length {} >>\nstream\n",
                xref_data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&xref_data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out.extend_from_slice(format!("startxref\n{xref_rel_off}\n%%EOF\n").as_bytes());

        let path = std::env::temp_dir().join(format!("drin_lazy_xref_objstm_{}.pdf", std::process::id()));
        std::fs::write(&path, &out).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let mut doc = open_lazy_file(file, out.len() as u64, usize::MAX).expect("open lazy PDF 1.5 XRef+ObjStm");

        assert!(doc.read_only_reason.is_some(), "streamed file PDF must be marked read-only");
        assert_eq!(doc.pages.len(), 2);
        assert_eq!(doc.outlines.len(), 1);
        assert_eq!(doc.outlines[0].title, "Chapter Two");
        assert_eq!(doc.outlines[0].page_index, Some(1), "Outline /A -> /D must resolve through ObjStm");

        // Page 0: multi-hop /A -> /D link resolves to page 1, and indirect /DescendantFonts CID width 720 applies!
        doc.ensure_page_loaded(0);
        assert_eq!(doc.pages[0].links.len(), 1);
        assert_eq!(doc.pages[0].links[0].dest_page, Some(1), "multi-hop /A -> /D link must resolve");
        let cid_adv = doc.pages[0].ops.iter().find_map(|op| match op {
            PdfDrawOp::Text { advance, .. } => Some(*advance),
            _ => None,
        });
        assert!(
            cid_adv.is_some_and(|a| (a - 8.64).abs() < 0.2),
            "indirect /DescendantFonts /W width missing: {cid_adv:?}"
        );

        // Cancellable background search snapshot finds text on unloaded page 1 and respects cancellation.
        let snap = doc.search_snapshot();
        let cancel_yes = AtomicBool::new(true);
        assert_eq!(snap.search("secondpageneedle", &cancel_yes), None);
        let cancel_no = AtomicBool::new(false);
        assert_eq!(snap.search("secondpageneedle", &cancel_no), Some(vec![1]));
        // Second search hits memoized lowercase cache cleanly.
        assert_eq!(snap.search("needle", &cancel_no), Some(vec![1]));

        // Truncating the file mid-session must never panic on subsequent page loads.
        std::fs::write(&path, b"%PDF-1.5\n").unwrap();
        doc.ensure_page_loaded(1);
        drop(doc);
        let _ = std::fs::remove_file(&path);
    }
}
