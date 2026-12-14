//! Visual PDF document model: per-page geometry, CTM/graphics-state display list (embedded
//! images, vector paths/rects, positioned styled text, Form XObjects), links, outlines,
//! AcroForm fields, and non-destructive user annotations/page edits.

use super::{
    pdf_extract::{
        build_fonts_from_resources, decode_hex_bytes, fallback_bytes_advance, find_page_resources, FontDecoder,
        PdfFontCache, PdfFontStyle,
    },
    pdf_parser::{self as parser, Filter, PdfObj},
    rich::{MediaAsset, MAX_MEDIA_ASSETS, MAX_SINGLE_MEDIA_BYTES, MAX_TOTAL_MEDIA_BYTES},
};
use crate::{
    pdf_extract::parse_ref_prefix,
    pdf_lazy::{LazyPdfImage, LazyPdfSource},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub mod recovery;
mod resources;
use resources::{
    auto_detect_text_links, build_named_dests, classify_colorspace_value, classify_named_colorspace,
    eval_color_operands, extract_dest_name, extract_inline_annot_dicts, parse_colorspace_map, parse_ext_gstate_map,
    parse_shading_map, resolve_dest_array_page, ActiveColorSpace, PdfShading,
};

const MAX_FORM_DEPTH: usize = 8;
const MAX_GSTATE_DEPTH: usize = 64;
const MAX_OPS_PER_PAGE: usize = 40_000;
const MAX_IMAGE_DIM: u32 = 4096;
const MAX_IMAGE_PIXELS: usize = 4096 * 4096;
const MAX_JPEG_IMAGE_DIM: u32 = 16_384;
const MAX_JPEG_IMAGE_PIXELS: usize = 64_000_000;
const MAX_PDF_MEDIA_BYTES: usize = 128 * 1024 * 1024;
const MAX_LAZY_LOADED_PAGES: usize = 8;

/// Color-channel interpretation applied when decoding a PDF `/DCTDecode` JPEG stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfJpegColor {
    #[default]
    Normal,
    /// Invert sample channels (e.g. `/Decode [1 0]`, `/Decode [1 0 1 0 1 0 1 0]`, or `/Separation /Black`).
    Invert,
    /// Map grayscale tint samples into a `/Separation` spot ink RGB (0 = white paper, 255 = ink).
    Separation([u8; 3]),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PdfImagePayload {
    /// Raw JPEG bytes (from `/Filter /DCTDecode`).
    Jpeg { bytes: Arc<Vec<u8>>, color: PdfJpegColor },
    /// JPEG with `/SMask` alpha channel (`[u32_le jpeg_len][u32_le alpha_w][u32_le alpha_h][jpeg...][alpha...]`).
    JpegMasked { data: Arc<Vec<u8>>, color: PdfJpegColor },
    /// Decoded RGBA8 pixels (from Flate/LZW/RunLength/uncompressed `/Subtype /Image`).
    Rgba { width: u32, height: u32, pixels: Arc<Vec<u8>> },
    /// Compact 8-bit grayscale pixels (1 byte/pixel — 4× smaller RAM than RGBA8).
    Gray { width: u32, height: u32, pixels: Arc<Vec<u8>> },
    /// Compact 8-bit indexed RGB image (`[u16_le palette_len][rgb palette...][width*height indices...]`).
    Indexed { width: u32, height: u32, data: Arc<Vec<u8>> },
    /// On-demand image handle resolved on a background worker thread (0 stream bytes retained in RAM).
    Lazy(Arc<LazyPdfImage>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PdfImageAsset {
    pub id: String,
    pub payload: PdfImagePayload,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PdfDrawOp {
    Image {
        image_id: String,
        /// Axis-aligned bounding rectangle in PDF page space `[x0, y0, x1, y1]` (bottom-left origin, points).
        rect: [f32; 4],
        /// Transformed image corners `[top_left, top_right, bottom_right, bottom_left]` in PDF space
        /// (preserving CTM rotation/flip and page `/Rotate`).
        quad: [[f32; 2]; 4],
        /// Effective fill opacity (`0..=255`) from `/ExtGState /ca`.
        alpha: u8,
        /// Optional non-rectangular / compound clipping mask `(subpaths, even_odd)` when `W`/`W*`
        /// clips this image to a multi-subpath or hollow shape (e.g. rounded-corner border frames).
        clip_mask: Option<(Vec<Vec<[f32; 2]>>, bool)>,
    },
    SetClip(Option<[f32; 4]>),
    Rect {
        rect: [f32; 4],
        fill: Option<[u8; 4]>,
        stroke: Option<[u8; 4]>,
        line_width: f32,
    },
    Polyline {
        points: Vec<[f32; 2]>,
        closed: bool,
        fill: Option<[u8; 4]>,
        stroke: Option<[u8; 4]>,
        line_width: f32,
    },
    CompoundPath {
        subpaths: Vec<Vec<[f32; 2]>>,
        even_odd: bool,
        fill: Option<[u8; 4]>,
        stroke: Option<[u8; 4]>,
        line_width: f32,
    },
    Text {
        x: f32,
        y: f32,
        font_size: f32,
        advance: f32,
        angle: f32,
        style: PdfFontStyle,
        color: [u8; 4],
        invisible: bool,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PdfLink {
    pub rect: [f32; 4],
    pub uri: Option<String>,
    pub dest_page: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PdfFormField {
    pub obj_id: Option<u32>,
    pub name: String,
    pub value: String,
    pub is_checkbox: bool,
    pub checked: bool,
    pub rect: [f32; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub enum PdfOverlay {
    TextNote { x: f32, y: f32, font_size: f32, color: [u8; 3], text: String },
    Highlight { rect: [f32; 4], color: [u8; 3] },
    StickyNote { x: f32, y: f32, title: String, text: String },
    ImageStamp { rect: [f32; 4], media_id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PdfOutlineItem {
    pub title: String,
    pub page_index: Option<usize>,
    pub level: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PdfPage {
    /// Original PDF indirect object ID (`None` for newly inserted blank pages).
    pub orig_obj_id: Option<u32>,
    /// Page box `[llx, lly, urx, ury]` in PDF points.
    pub media_box: [f32; 4],
    /// Effective rotation in degrees (`0`, `90`, `180`, `270`).
    pub rotation: i32,
    /// Visual operations extracted from the PDF page stream + Form XObjects.
    pub ops: Arc<Vec<PdfDrawOp>>,
    pub links: Vec<PdfLink>,
    pub form_fields: Vec<PdfFormField>,
    /// User-added non-destructive edits/annotations saved via PDF Incremental Updates.
    pub overlays: Vec<PdfOverlay>,
    /// True when `ops`/`links`/`form_fields` have been materialized (always true for eager/blank pages).
    pub loaded: bool,
}

impl PdfPage {
    pub fn width_pt(&self) -> f32 {
        let w = (self.media_box[2] - self.media_box[0]).abs().max(72.0);
        let h = (self.media_box[3] - self.media_box[1]).abs().max(72.0);
        if self.rotation.rem_euclid(180) == 90 {
            h
        } else {
            w
        }
    }

    pub fn height_pt(&self) -> f32 {
        let w = (self.media_box[2] - self.media_box[0]).abs().max(72.0);
        let h = (self.media_box[3] - self.media_box[1]).abs().max(72.0);
        if self.rotation.rem_euclid(180) == 90 {
            w
        } else {
            h
        }
    }

    pub fn blank(width_pt: f32, height_pt: f32) -> Self {
        Self {
            orig_obj_id: None,
            media_box: [0.0, 0.0, width_pt, height_pt],
            rotation: 0,
            ops: Arc::default(),
            links: Vec::new(),
            form_fields: Vec::new(),
            overlays: Vec::new(),
            loaded: true,
        }
    }

    /// Extracts spatially sorted plain text lines from this page (for search & Markdown export).
    pub fn sorted_text_lines(&self) -> Vec<(f32, String)> {
        let mut runs: Vec<(f32, f32, f32, f32, &str)> = Vec::new();
        for op in self.ops.iter() {
            if let PdfDrawOp::Text { x, y, font_size, advance, text, .. } = op {
                if !text.trim().is_empty() {
                    runs.push((*y, *x, *font_size, *advance, text.as_str()));
                }
            }
        }
        for ov in &self.overlays {
            if let PdfOverlay::TextNote { x, y, font_size, text, .. } = ov {
                if !text.trim().is_empty() {
                    runs.push((*y, *x, *font_size, 0.0, text.as_str()));
                }
            }
        }
        // Tolerance is not a transitive ordering. Group runs by the first
        // baseline of each line only after a strict top-to-bottom sort.
        runs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut lines = Vec::new();
        let mut rest = runs.as_mut_slice();
        while let Some(&(baseline, _, mut size, _, _)) = rest.first() {
            let mut n = 1;
            for &(y, _, fs, _, _) in &rest[1..] {
                if (baseline - y).abs() > fs.max(size).max(6.0) * 0.45 {
                    break;
                }
                size = size.max(fs);
                n += 1;
            }
            let (line, tail) = rest.split_at_mut(n);
            line.sort_by(|a, b| a.1.total_cmp(&b.1));
            let mut text = String::new();
            let mut prev_end: Option<f32> = None;
            for &(_, x, fs, adv, part) in line.iter() {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if !text.is_empty() {
                    let tight_join = prev_end.is_some_and(|pe| {
                        let gap = x - pe;
                        gap >= -fs.max(6.0) * 0.25 && gap <= fs.max(6.0) * 0.14
                    });
                    if !tight_join {
                        text.push(' ');
                    }
                }
                text.push_str(trimmed);
                prev_end = (adv > 0.5).then_some(x + adv);
            }
            lines.push((size, text));
            rest = tail;
        }
        lines
    }
}

#[derive(Clone)]
struct LazyBackend(Arc<LazyPdfSource>);

impl std::fmt::Debug for LazyBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LazyPdfSource")
    }
}

impl PartialEq for LazyBackend {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PdfDocument {
    pub title: Option<String>,
    pub pages: Vec<PdfPage>,
    pub images: Vec<PdfImageAsset>,
    image_index: HashMap<String, usize>,
    /// User-inserted PNG/JPEG stamp assets referenced by `PdfOverlay::ImageStamp`.
    pub stamp_media: Vec<MediaAsset>,
    pub outlines: Vec<PdfOutlineItem>,
    pub warnings: Vec<String>,
    /// True when the page list (order/count/rotation) or any overlay/form changed from original.
    pub pages_modified: bool,
    pub root_ref: Option<u32>,
    pub info_ref: Option<u32>,
    pub max_obj_num: u32,
    pub startxref_offset: Option<usize>,
    /// Non-empty when opened read-only (e.g. large streamed PDF > 32 MiB or encrypted PDF).
    pub read_only_reason: Option<String>,
    lazy: Option<LazyBackend>,
    lazy_loaded_lru: VecDeque<u32>,
}

/// Lightweight, thread-safe snapshot for cancellable background multi-page PDF search.
pub struct PdfSearchSnapshot {
    pages: Vec<SearchPageEntry>,
    lazy: Option<Arc<LazyPdfSource>>,
}

struct SearchPageEntry {
    orig_obj_id: Option<u32>,
    loaded_ops: Option<Arc<Vec<PdfDrawOp>>>,
    overlay_texts: Vec<String>,
}

impl PdfSearchSnapshot {
    /// Searches all pages case-insensitively (`query_lower` must already be ASCII-lowercased),
    /// returning `None` if `cancelled` becomes `true`.
    pub fn search(&self, query_lower: &str, cancelled: &AtomicBool) -> Option<Vec<usize>> {
        if query_lower.is_empty() {
            return Some(Vec::new());
        }
        let mut matches = Vec::new();
        for (idx, pg) in self.pages.iter().enumerate() {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            if pg.overlay_texts.iter().any(|t| t.to_ascii_lowercase().contains(query_lower)) {
                matches.push(idx);
                continue;
            }
            if let Some(ops) = &pg.loaded_ops {
                if ops.iter().any(
                    |op| matches!(op, PdfDrawOp::Text { text, .. } if text.to_ascii_lowercase().contains(query_lower)),
                ) {
                    matches.push(idx);
                    continue;
                }
                let stub = PdfPage {
                    orig_obj_id: pg.orig_obj_id,
                    media_box: [0.0, 0.0, 595.0, 842.0],
                    rotation: 0,
                    ops: Arc::clone(ops),
                    links: Vec::new(),
                    form_fields: Vec::new(),
                    overlays: Vec::new(),
                    loaded: true,
                };
                if stub.sorted_text_lines().iter().any(|(_, line)| line.to_ascii_lowercase().contains(query_lower)) {
                    matches.push(idx);
                }
            } else if let (Some(source), Some(pid)) = (&self.lazy, pg.orig_obj_id) {
                if source.page_text_contains(pid, query_lower) {
                    matches.push(idx);
                }
            }
        }
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        Some(matches)
    }
}

impl PdfDocument {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_lazy(
        title: Option<String>,
        pages: Vec<PdfPage>,
        outlines: Vec<PdfOutlineItem>,
        warnings: Vec<String>,
        root_ref: Option<u32>,
        info_ref: Option<u32>,
        max_obj_num: u32,
        startxref_offset: Option<usize>,
        read_only_reason: Option<String>,
        source: Arc<LazyPdfSource>,
    ) -> Self {
        Self {
            title,
            pages,
            images: Vec::new(),
            image_index: HashMap::new(),
            stamp_media: Vec::new(),
            outlines,
            warnings,
            pages_modified: false,
            root_ref,
            info_ref,
            max_obj_num,
            startxref_offset,
            read_only_reason,
            lazy: Some(LazyBackend(source)),
            lazy_loaded_lru: VecDeque::new(),
        }
    }

    pub fn is_lazy(&self) -> bool {
        self.lazy.is_some()
    }

    /// Creates a lightweight thread-safe search snapshot for background PDF search.
    pub fn search_snapshot(&self) -> PdfSearchSnapshot {
        let pages = self
            .pages
            .iter()
            .map(|pg| {
                let mut overlay_texts = Vec::new();
                for ov in &pg.overlays {
                    match ov {
                        PdfOverlay::TextNote { text, .. } if !text.trim().is_empty() => {
                            overlay_texts.push(text.clone());
                        }
                        PdfOverlay::StickyNote { title, text, .. } => {
                            if !title.trim().is_empty() {
                                overlay_texts.push(title.clone());
                            }
                            if !text.trim().is_empty() {
                                overlay_texts.push(text.clone());
                            }
                        }
                        _ => {}
                    }
                }
                SearchPageEntry {
                    orig_obj_id: pg.orig_obj_id,
                    loaded_ops: pg.loaded.then(|| Arc::clone(&pg.ops)),
                    overlay_texts,
                }
            })
            .collect();
        PdfSearchSnapshot { pages, lazy: self.lazy.as_ref().map(|b| Arc::clone(&b.0)) }
    }

    /// Materializes `page_idx` on demand if this PDF is backed by a lazy random-access source,
    /// evicting distant decoded pages to keep RAM bounded on multi-hundred-page PDFs.
    pub fn ensure_page_loaded(&mut self, page_idx: usize) {
        let Some(backend) = self.lazy.as_ref() else { return };
        let Some(page) = self.pages.get(page_idx) else { return };
        let Some(page_obj_id) = page.orig_obj_id else {
            if let Some(p) = self.pages.get_mut(page_idx) {
                p.loaded = true;
            }
            return;
        };
        if page.loaded {
            if let Some(pos) = self.lazy_loaded_lru.iter().position(|&id| id == page_obj_id) {
                self.lazy_loaded_lru.remove(pos);
                self.lazy_loaded_lru.push_back(page_obj_id);
            }
            return;
        }
        let source = Arc::clone(&backend.0);
        let (ops, links, form_fields, new_images) = source.load_page(page_obj_id);
        for img in new_images {
            if !self.image_index.contains_key(&img.id) {
                let idx = self.images.len();
                self.image_index.insert(img.id.clone(), idx);
                self.images.push(img);
            }
        }
        if let Some(p) = self.pages.get_mut(page_idx) {
            p.ops = Arc::new(ops);
            p.links = links;
            if p.form_fields.is_empty() {
                p.form_fields = form_fields;
            }
            p.loaded = true;
        }
        self.lazy_loaded_lru.retain(|&id| id != page_obj_id);
        self.lazy_loaded_lru.push_back(page_obj_id);
        while self.lazy_loaded_lru.len() > MAX_LAZY_LOADED_PAGES {
            let Some(evict_id) = self.lazy_loaded_lru.pop_front() else { break };
            if evict_id == page_obj_id {
                self.lazy_loaded_lru.push_back(evict_id);
                break;
            }
            for p in &mut self.pages {
                if p.orig_obj_id == Some(evict_id) {
                    p.ops = Arc::default();
                    p.links.clear();
                    p.loaded = false;
                }
            }
        }
    }

    /// Searches all pages case-insensitively (`query_lower` must already be ASCII-lowercased),
    /// handling both eager and lazy PDFs while skipping pure scanned-image pages in O(1).
    pub fn search_pages(&self, query_lower: &str) -> Vec<usize> {
        if query_lower.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for (idx, pg) in self.pages.iter().enumerate() {
            if pg.loaded {
                let hit_op = pg.ops.iter().any(
                    |op| matches!(op, PdfDrawOp::Text { text, .. } if text.to_ascii_lowercase().contains(query_lower)),
                );
                if hit_op {
                    matches.push(idx);
                    continue;
                }
                if pg.sorted_text_lines().iter().any(|(_, line)| line.to_ascii_lowercase().contains(query_lower)) {
                    matches.push(idx);
                }
            } else if let (Some(backend), Some(pid)) = (&self.lazy, pg.orig_obj_id) {
                let overlay_hit = pg.overlays.iter().any(|ov| match ov {
                    PdfOverlay::TextNote { text, .. } => text.to_ascii_lowercase().contains(query_lower),
                    PdfOverlay::StickyNote { title, text, .. } => {
                        title.to_ascii_lowercase().contains(query_lower)
                            || text.to_ascii_lowercase().contains(query_lower)
                    }
                    _ => false,
                });
                if overlay_hit {
                    matches.push(idx);
                    continue;
                }
                if backend.0.page_text_contains(pid, query_lower) {
                    matches.push(idx);
                }
            }
        }
        matches
    }

    pub fn find_image(&self, id: &str) -> Option<&PdfImageAsset> {
        if let Some(&idx) = self.image_index.get(id) {
            if let Some(img) = self.images.get(idx) {
                if img.id == id {
                    return Some(img);
                }
            }
        }
        self.images.iter().find(|i| i.id == id)
    }

    pub fn find_stamp(&self, id: &str) -> Option<&MediaAsset> {
        self.stamp_media.iter().find(|m| m.id == id)
    }

    pub fn add_stamp_media(&mut self, id: String, mime: String, bytes: Vec<u8>) -> Result<(), String> {
        if self.stamp_media.len() >= MAX_MEDIA_ASSETS {
            return Err(format!("exceeded maximum stamp image limit ({MAX_MEDIA_ASSETS})"));
        }
        if bytes.len() > MAX_SINGLE_MEDIA_BYTES {
            return Err(format!("image exceeds maximum size ({} MiB)", MAX_SINGLE_MEDIA_BYTES / (1024 * 1024)));
        }
        let used: usize = self.stamp_media.iter().map(|m| m.bytes.len()).sum();
        if used.saturating_add(bytes.len()) > MAX_TOTAL_MEDIA_BYTES {
            return Err(format!("document media exceeds {} MiB budget", MAX_TOTAL_MEDIA_BYTES / (1024 * 1024)));
        }
        self.stamp_media.push(MediaAsset { id, mime, bytes: Arc::new(bytes) });
        Ok(())
    }

    pub fn memory_bytes(&self) -> usize {
        self.memory_bytes_with(&mut HashSet::new())
    }

    pub fn memory_bytes_with(&self, seen: &mut HashSet<usize>) -> usize {
        let mut bytes =
            super::rich::media_bytes_with(&self.stamp_media, seen) + self.pages.capacity() * size_of::<PdfPage>();
        for image in &self.images {
            bytes += size_of::<PdfImageAsset>() + image.id.capacity();
            match &image.payload {
                PdfImagePayload::Jpeg { bytes: b, .. }
                | PdfImagePayload::JpegMasked { data: b, .. }
                | PdfImagePayload::Rgba { pixels: b, .. }
                | PdfImagePayload::Gray { pixels: b, .. }
                | PdfImagePayload::Indexed { data: b, .. } => {
                    if seen.insert(Arc::as_ptr(b) as usize) {
                        bytes = bytes.saturating_add(b.capacity());
                    }
                }
                PdfImagePayload::Lazy(handle) => {
                    if seen.insert(Arc::as_ptr(handle) as usize) {
                        bytes = bytes.saturating_add(size_of::<LazyPdfImage>());
                    }
                }
            }
        }
        for page in &self.pages {
            bytes += page_heap(page, seen.insert(Arc::as_ptr(&page.ops) as usize));
        }
        bytes += self.title.as_ref().map_or(0, String::capacity);
        bytes += self.warnings.iter().map(|w| size_of::<String>() + w.capacity()).sum::<usize>();
        bytes + self.outlines.iter().map(|o| size_of::<PdfOutlineItem>() + o.title.capacity()).sum::<usize>()
    }

    /// Explicit conversion to Markdown (spatially sorted text per page, separated by `---`).
    pub fn to_markdown(&self) -> String {
        let mut pages_md = Vec::with_capacity(self.pages.len());
        for (idx, page) in self.pages.iter().enumerate() {
            let lines = self.page_text_lines(page);
            let mut s = String::new();
            for (l_idx, (fs, text)) in lines.iter().enumerate() {
                if l_idx > 0 {
                    s.push('\n');
                }
                if *fs >= 19.0 && !text.starts_with('#') {
                    s.push_str("# ");
                } else if *fs >= 15.0 && !text.starts_with('#') {
                    s.push_str("## ");
                } else if *fs >= 13.0 && !text.starts_with('#') {
                    s.push_str("### ");
                }
                s.push_str(text);
            }
            if s.trim().is_empty() {
                s = format!("*(Page {} — visual/image page)*", idx + 1);
            }
            pages_md.push(s);
        }
        let mut out = pages_md.join("\n\n---\n\n");
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        for (idx, page) in self.pages.iter().enumerate() {
            if idx > 0 {
                out.push_str("\n\n");
            }
            for (l_idx, (_, text)) in self.page_text_lines(page).iter().enumerate() {
                if l_idx > 0 {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    fn page_text_lines(&self, page: &PdfPage) -> Vec<(f32, String)> {
        if page.loaded {
            return page.sorted_text_lines();
        }
        if let (Some(backend), Some(pid)) = (&self.lazy, page.orig_obj_id) {
            return backend.0.extract_page_text_lines(pid);
        }
        page.sorted_text_lines()
    }
}

fn page_heap(page: &PdfPage, include_ops: bool) -> usize {
    let mut bytes = 0;
    if include_ops {
        bytes += page.ops.capacity() * size_of::<PdfDrawOp>();
        for op in page.ops.iter() {
            bytes += match op {
                PdfDrawOp::Polyline { points, .. } => points.capacity() * size_of::<[f32; 2]>(),
                PdfDrawOp::CompoundPath { subpaths, .. } => {
                    subpaths.capacity() * size_of::<Vec<[f32; 2]>>()
                        + subpaths.iter().map(|s| s.capacity() * size_of::<[f32; 2]>()).sum::<usize>()
                }
                PdfDrawOp::Text { text, .. } => text.capacity(),
                PdfDrawOp::Image { image_id, clip_mask, .. } => {
                    image_id.capacity()
                        + clip_mask.as_ref().map_or(0, |(sps, _)| {
                            sps.capacity() * size_of::<Vec<[f32; 2]>>()
                                + sps.iter().map(|s| s.capacity() * size_of::<[f32; 2]>()).sum::<usize>()
                        })
                }
                PdfDrawOp::Rect { .. } | PdfDrawOp::SetClip(_) => 0,
            };
        }
    }
    bytes += page
        .form_fields
        .iter()
        .map(|f| size_of::<PdfFormField>() + f.name.capacity() + f.value.capacity())
        .sum::<usize>();
    bytes +=
        page.links.iter().map(|l| size_of::<PdfLink>() + l.uri.as_ref().map_or(0, String::capacity)).sum::<usize>();
    bytes += page.overlays.capacity() * size_of::<PdfOverlay>();
    for ov in &page.overlays {
        bytes += match ov {
            PdfOverlay::TextNote { text, .. } => text.capacity(),
            PdfOverlay::StickyNote { title, text, .. } => title.capacity() + text.capacity(),
            PdfOverlay::ImageStamp { media_id, .. } => media_id.capacity(),
            PdfOverlay::Highlight { .. } => 0,
        };
    }
    bytes
}

pub fn decode_pdf_document(bytes: &[u8]) -> Result<PdfDocument, String> {
    decode_pdf_document_limited(bytes, usize::MAX)
}

/// Stop before decoding further pages if the growing model exhausts its
/// allowance. The caller separately accounts for the immutable PDF source.
pub fn decode_pdf_document_limited(bytes: &[u8], limit: usize) -> Result<PdfDocument, String> {
    const BUDGET_ERROR: &str = "Decoded PDF exceeds the available document memory budget.";
    let parsed = parser::parse(bytes)?;
    let mut retained =
        parsed.page_order.len().saturating_mul(size_of::<PdfPage>()).saturating_add(size_of::<PdfDocument>());
    if retained > limit {
        return Err(BUDGET_ERROR.to_owned());
    }
    let mut font_cache = PdfFontCache::default();
    let mut images: Vec<PdfImageAsset> = Vec::new();
    let mut loaded_img_ids: HashMap<u32, String> = HashMap::new();
    let mut image_budget = ImageBudget::default();
    let mut page_id_to_idx: HashMap<u32, usize> = HashMap::new();
    for (idx, &pid) in parsed.page_order.iter().enumerate() {
        page_id_to_idx.insert(pid, idx);
    }
    let named_dests = build_named_dests(parsed.root_ref, &parsed.objects, &page_id_to_idx);

    let mut pages = Vec::with_capacity(parsed.page_order.len());
    let mut stream_data = Vec::new();

    for &page_num in &parsed.page_order {
        let Some(page_obj) = parsed.objects.get(&page_num) else { continue };
        let mut page_budget = 0usize;
        let media_box = find_inherited_box(&page_obj.dict, &parsed.objects).unwrap_or([0.0, 0.0, 595.0, 842.0]);
        let rotation = find_inherited_rotate(&page_obj.dict, &parsed.objects).rem_euclid(360);
        let res_dict = find_page_resources(&page_obj.dict, &parsed.objects);
        let fonts = res_dict
            .map(|r| build_fonts_from_resources(r, &parsed.objects, &mut page_budget, &mut font_cache))
            .unwrap_or_default();
        let xobjects = res_dict.map(|r| parse_xobject_map(r, &parsed.objects)).unwrap_or_default();
        let ext_gstates = res_dict.map(|r| parse_ext_gstate_map(r, &parsed.objects)).unwrap_or_default();
        let colorspaces = res_dict.map(|r| parse_colorspace_map(r, &parsed.objects)).unwrap_or_default();
        let shadings = res_dict.map(|r| parse_shading_map(r, &parsed.objects, &mut page_budget)).unwrap_or_default();

        let refs = parser::content_refs_for_page(&page_obj.dict, &parsed.objects);
        stream_data.clear();
        for r in refs {
            if let Some(obj) = parsed.objects.get(&r) {
                if let Ok(chunk) = parser::decompress_stream(obj, &mut page_budget) {
                    stream_data.extend_from_slice(&chunk);
                    stream_data.push(b'\n');
                }
            }
        }

        let mut ops = Vec::new();
        image_budget.limit = limit.saturating_sub(retained);
        let mut ctx = InterpCtx {
            objects: &parsed.objects,
            total_budget: &mut page_budget,
            font_cache: &mut font_cache,
            images: &mut images,
            loaded_img_ids: &mut loaded_img_ids,
            image_budget: &mut image_budget,
            ops: &mut ops,
            lazy_source: None,
            text_only: false,
            emitted_clip: None,
        };
        let page_res = StreamResources {
            fonts: &fonts,
            xobjects: &xobjects,
            ext_gstates: &ext_gstates,
            colorspaces: &colorspaces,
            shadings: &shadings,
        };
        interpret_stream(&stream_data, &page_res, GState::default(), 0, &mut ctx);

        if ctx.image_budget.exhausted {
            return Err(BUDGET_ERROR.to_owned());
        }
        coalesce_text_ops(&mut ops);
        ops.shrink_to_fit();
        let (mut links, form_fields) =
            extract_page_annots(&page_obj.dict, &parsed.objects, &page_id_to_idx, &named_dests);
        auto_detect_text_links(&ops, &mut links);
        links.shrink_to_fit();
        let page = PdfPage {
            orig_obj_id: Some(page_num),
            media_box,
            rotation,
            ops: Arc::new(ops),
            links,
            form_fields,
            overlays: Vec::new(),
            loaded: true,
        };
        if limit != usize::MAX {
            retained = retained.saturating_add(page_heap(&page, true));
            if retained.saturating_add(image_budget.used) > limit {
                return Err(BUDGET_ERROR.to_owned());
            }
        }
        pages.push(page);
    }

    if pages.is_empty() {
        pages.push(PdfPage::blank(595.0, 842.0));
    }

    let outlines = extract_outlines(parsed.root_ref, &parsed.objects, &page_id_to_idx, &named_dests);
    let mut warnings = Vec::new();
    if let Some(w) = parsed.encode_warning {
        warnings.push(w);
    }

    images.shrink_to_fit();
    let image_index: HashMap<String, usize> =
        images.iter().enumerate().map(|(idx, img)| (img.id.clone(), idx)).collect();
    let read_only_reason =
        parsed.encrypted.then(|| String::from("Encrypted PDF — opened read-only. Copy or export text as Markdown."));
    let doc = PdfDocument {
        title: parsed.title,
        pages,
        images,
        image_index,
        stamp_media: Vec::new(),
        outlines,
        warnings,
        pages_modified: false,
        root_ref: parsed.root_ref,
        info_ref: parsed.info_ref,
        max_obj_num: parsed.max_obj_num,
        startxref_offset: parsed.startxref_offset,
        read_only_reason,
        lazy: None,
        lazy_loaded_lru: VecDeque::new(),
    };
    if limit != usize::MAX && doc.memory_bytes() > limit {
        return Err(BUDGET_ERROR.to_owned());
    }
    Ok(doc)
}

pub(crate) fn build_named_dests_pub(
    root_ref: Option<u32>,
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
) -> HashMap<String, usize> {
    build_named_dests(root_ref, objects, page_id_to_idx)
}

/// Decodes a single lazy page from its collected object closure, emitting lightweight
/// `PdfImagePayload::Lazy` handles so image streams stay off the UI thread.
pub(crate) fn decode_lazy_page_ops(
    page_num: u32,
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
    font_cache: &mut PdfFontCache,
    source: &Arc<LazyPdfSource>,
) -> (Vec<PdfDrawOp>, Vec<PdfLink>, Vec<PdfFormField>, Vec<PdfImageAsset>) {
    let Some(page_obj) = objects.get(&page_num) else {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    };
    let mut total_budget = 0usize;
    let res_dict = find_page_resources(&page_obj.dict, objects);
    let fonts =
        res_dict.map(|r| build_fonts_from_resources(r, objects, &mut total_budget, font_cache)).unwrap_or_default();
    let xobjects = res_dict.map(|r| parse_xobject_map(r, objects)).unwrap_or_default();
    let ext_gstates = res_dict.map(|r| parse_ext_gstate_map(r, objects)).unwrap_or_default();
    let colorspaces = res_dict.map(|r| parse_colorspace_map(r, objects)).unwrap_or_default();
    let shadings = res_dict.map(|r| parse_shading_map(r, objects, &mut total_budget)).unwrap_or_default();

    let refs = parser::content_refs_for_page(&page_obj.dict, objects);
    let mut stream_data = Vec::new();
    for r in refs {
        if let Some(obj) = objects.get(&r) {
            if let Ok(chunk) = parser::decompress_stream(obj, &mut total_budget) {
                stream_data.extend_from_slice(&chunk);
                stream_data.push(b'\n');
            }
        }
    }

    let mut ops = Vec::new();
    let mut images = Vec::new();
    let mut loaded_img_ids = HashMap::new();
    let mut image_budget = ImageBudget { used: 0, limit: usize::MAX, exhausted: false };
    let mut ctx = InterpCtx {
        objects,
        total_budget: &mut total_budget,
        font_cache,
        images: &mut images,
        loaded_img_ids: &mut loaded_img_ids,
        image_budget: &mut image_budget,
        ops: &mut ops,
        lazy_source: Some(source),
        text_only: false,
        emitted_clip: None,
    };
    let page_res = StreamResources {
        fonts: &fonts,
        xobjects: &xobjects,
        ext_gstates: &ext_gstates,
        colorspaces: &colorspaces,
        shadings: &shadings,
    };
    interpret_stream(&stream_data, &page_res, GState::default(), 0, &mut ctx);
    coalesce_text_ops(&mut ops);
    ops.shrink_to_fit();
    let (mut links, form_fields) = extract_page_annots(&page_obj.dict, objects, page_id_to_idx, named_dests);
    auto_detect_text_links(&ops, &mut links);
    links.shrink_to_fit();
    (ops, links, form_fields, images)
}

/// Fast text-only page extraction for background search and Markdown export (skips images,
/// vector polylines/rects, annotations, and link detection).
pub(crate) fn decode_lazy_page_text_ops(
    page_num: u32,
    objects: &HashMap<u32, PdfObj<'_>>,
    font_cache: &mut PdfFontCache,
) -> Vec<PdfDrawOp> {
    let Some(page_obj) = objects.get(&page_num) else {
        return Vec::new();
    };
    let mut total_budget = 0usize;
    let res_dict = find_page_resources(&page_obj.dict, objects);
    let fonts =
        res_dict.map(|r| build_fonts_from_resources(r, objects, &mut total_budget, font_cache)).unwrap_or_default();
    let xobjects = res_dict.map(|r| parse_xobject_map(r, objects)).unwrap_or_default();
    let empty_egs = HashMap::new();
    let empty_cs = HashMap::new();
    let empty_sh = HashMap::new();

    let refs = parser::content_refs_for_page(&page_obj.dict, objects);
    let mut stream_data = Vec::new();
    for r in refs {
        if let Some(obj) = objects.get(&r) {
            if let Ok(chunk) = parser::decompress_stream(obj, &mut total_budget) {
                stream_data.extend_from_slice(&chunk);
                stream_data.push(b'\n');
            }
        }
    }

    let mut ops = Vec::new();
    let mut images = Vec::new();
    let mut loaded_img_ids = HashMap::new();
    let mut image_budget = ImageBudget { used: 0, limit: 0, exhausted: false };
    let mut ctx = InterpCtx {
        objects,
        total_budget: &mut total_budget,
        font_cache,
        images: &mut images,
        loaded_img_ids: &mut loaded_img_ids,
        image_budget: &mut image_budget,
        ops: &mut ops,
        lazy_source: None,
        text_only: true,
        emitted_clip: None,
    };
    let page_res = StreamResources {
        fonts: &fonts,
        xobjects: &xobjects,
        ext_gstates: &empty_egs,
        colorspaces: &empty_cs,
        shadings: &empty_sh,
    };
    interpret_stream(&stream_data, &page_res, GState::default(), 0, &mut ctx);
    coalesce_text_ops(&mut ops);
    ops
}

pub(crate) fn extract_pdf_image_standalone(
    obj_id: u32,
    obj: &PdfObj<'_>,
    mask_rgba: [u8; 4],
    objects: &HashMap<u32, PdfObj<'_>>,
    total_budget: &mut usize,
) -> Option<PdfImageAsset> {
    let mut budget = ImageBudget { used: 0, limit: MAX_PDF_MEDIA_BYTES, exhausted: false };
    extract_pdf_image(obj_id, obj, mask_rgba, objects, total_budget, &mut budget)
}

#[derive(Clone, Copy)]
struct Matrix([f32; 6]);

impl Matrix {
    fn identity() -> Self {
        Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }

    fn mul(self, rhs: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = rhs.0;
        Self([
            a1 * a2 + b1 * c2,
            a1 * b2 + b1 * d2,
            c1 * a2 + d1 * c2,
            c1 * b2 + d1 * d2,
            e1 * a2 + f1 * c2 + e2,
            e1 * b2 + f1 * d2 + f2,
        ])
    }

    fn point(self, x: f32, y: f32) -> [f32; 2] {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }

    fn scale_x(self) -> f32 {
        let [a, b, _, _, _, _] = self.0;
        (a * a + b * b).sqrt()
    }

    fn scale_y(self) -> f32 {
        let [_, _, c, d, _, _] = self.0;
        (c * c + d * d).sqrt()
    }
}

#[derive(Clone, Copy)]
struct GState {
    ctm: Matrix,
    fill: [u8; 3],
    stroke: [u8; 3],
    fill_alpha: u8,
    stroke_alpha: u8,
    fill_cs: ActiveColorSpace,
    stroke_cs: ActiveColorSpace,
    line_width: f32,
    tc: f32,
    tw: f32,
    tz: f32,
    text_render_mode: i32,
    text_rise: f32,
    clip_rect: Option<[f32; 4]>,
}

impl Default for GState {
    fn default() -> Self {
        Self {
            ctm: Matrix::identity(),
            fill: [0, 0, 0],
            stroke: [0, 0, 0],
            fill_alpha: 255,
            stroke_alpha: 255,
            fill_cs: ActiveColorSpace::Device,
            stroke_cs: ActiveColorSpace::Device,
            line_width: 1.0,
            tc: 0.0,
            tw: 0.0,
            tz: 1.0,
            text_render_mode: 0,
            text_rise: 0.0,
            clip_rect: None,
        }
    }
}

impl GState {
    fn fill_rgba(self) -> [u8; 4] {
        [self.fill[0], self.fill[1], self.fill[2], self.fill_alpha]
    }
    fn stroke_rgba(self) -> [u8; 4] {
        [self.stroke[0], self.stroke[1], self.stroke[2], self.stroke_alpha]
    }
}

struct StreamResources<'a> {
    fonts: &'a HashMap<Vec<u8>, Arc<FontDecoder>>,
    xobjects: &'a HashMap<Vec<u8>, u32>,
    ext_gstates: &'a HashMap<Vec<u8>, (Option<u8>, Option<u8>)>,
    colorspaces: &'a HashMap<Vec<u8>, ActiveColorSpace>,
    shadings: &'a HashMap<Vec<u8>, PdfShading>,
}

struct InterpCtx<'a, 'b> {
    objects: &'a HashMap<u32, PdfObj<'a>>,
    total_budget: &'b mut usize,
    font_cache: &'b mut PdfFontCache,
    images: &'b mut Vec<PdfImageAsset>,
    loaded_img_ids: &'b mut HashMap<u32, String>,
    image_budget: &'b mut ImageBudget,
    ops: &'b mut Vec<PdfDrawOp>,
    lazy_source: Option<&'a Arc<LazyPdfSource>>,
    text_only: bool,
    emitted_clip: Option<[f32; 4]>,
}

fn sync_clip(clip: Option<[f32; 4]>, ctx: &mut InterpCtx<'_, '_>) {
    if !ctx.text_only && ctx.emitted_clip != clip && ctx.ops.len() < MAX_OPS_PER_PAGE {
        ctx.emitted_clip = clip;
        ctx.ops.push(PdfDrawOp::SetClip(clip));
    }
}

fn intersect_clip(a: Option<[f32; 4]>, b: [f32; 4]) -> [f32; 4] {
    match a {
        Some(r) => [r[0].max(b[0]), r[1].max(b[1]), r[2].min(b[2]), r[3].min(b[3])],
        None => b,
    }
}

fn clip_is_empty(clip: Option<[f32; 4]>) -> bool {
    clip.is_some_and(|r| r[2] <= r[0] + 0.05 || r[3] <= r[1] + 0.05)
}

fn rects_disjoint(a: [f32; 4], b: [f32; 4]) -> bool {
    a[2] <= b[0] || a[0] >= b[2] || a[3] <= b[1] || a[1] >= b[3]
}

fn paths_bbox(paths: &[Vec<[f32; 2]>]) -> Option<[f32; 4]> {
    let mut bb = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    let mut any = false;
    for sp in paths {
        for &[x, y] in sp {
            bb[0] = bb[0].min(x);
            bb[1] = bb[1].min(y);
            bb[2] = bb[2].max(x);
            bb[3] = bb[3].max(y);
            any = true;
        }
    }
    any.then_some(bb)
}

fn collect_current_clip_paths(
    path_rects: &[([f32; 4], [[f32; 2]; 4])],
    subpaths: &[(Vec<[f32; 2]>, bool)],
    path_pts: &[[f32; 2]],
) -> (Option<[f32; 4]>, Vec<Vec<[f32; 2]>>) {
    let mut out = Vec::new();
    let mut total_pts = 0usize;
    let mut bb = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    let mut any = false;
    for &(r, quad) in path_rects {
        bb[0] = bb[0].min(r[0]);
        bb[1] = bb[1].min(r[1]);
        bb[2] = bb[2].max(r[2]);
        bb[3] = bb[3].max(r[3]);
        any = true;
        if total_pts + 4 <= 4096 {
            out.push(quad.to_vec());
            total_pts += 4;
        }
    }
    for (sp, _) in subpaths {
        for &[x, y] in sp {
            bb[0] = bb[0].min(x);
            bb[1] = bb[1].min(y);
            bb[2] = bb[2].max(x);
            bb[3] = bb[3].max(y);
            any = true;
        }
        if sp.len() >= 3 && total_pts + sp.len() <= 4096 {
            out.push(sp.clone());
            total_pts += sp.len();
        }
    }
    if !path_pts.is_empty() {
        for &[x, y] in path_pts {
            bb[0] = bb[0].min(x);
            bb[1] = bb[1].min(y);
            bb[2] = bb[2].max(x);
            bb[3] = bb[3].max(y);
            any = true;
        }
        if path_pts.len() >= 3 && total_pts + path_pts.len() <= 4096 {
            out.push(path_pts.to_vec());
        }
    }
    (any.then_some(bb), out)
}

fn apply_clip_update(
    gs: &mut GState,
    cur_clip_paths: &mut Vec<Vec<[f32; 2]>>,
    cur_clip_even_odd: &mut bool,
    even_odd: bool,
    bb_opt: Option<[f32; 4]>,
    paths: Vec<Vec<[f32; 2]>>,
) {
    let Some(new_bb) = bb_opt else { return };
    gs.clip_rect = Some(intersect_clip(gs.clip_rect, new_bb));
    if paths.is_empty() {
        return;
    }
    // Keep tighter existing vector clip paths when a subsequent page-bounds clip (e.g. `0 0 1920 1080 re W n`)
    // fully encloses them, so clipped gradient glyph fills (`/Sh1 sh`) stay clipped to the glyphs.
    if !cur_clip_paths.is_empty() {
        if let Some(old_bb) = paths_bbox(cur_clip_paths) {
            let encloses = new_bb[0] <= old_bb[0] + 0.5
                && new_bb[1] <= old_bb[1] + 0.5
                && new_bb[2] >= old_bb[2] - 0.5
                && new_bb[3] >= old_bb[3] - 0.5;
            if encloses {
                return;
            }
        }
    }
    *cur_clip_paths = paths;
    *cur_clip_even_odd = even_odd;
}

fn emit_shading_op(
    shading: &PdfShading,
    gs: &GState,
    cur_clip_paths: &[Vec<[f32; 2]>],
    cur_clip_even_odd: bool,
    ctx: &mut InterpCtx<'_, '_>,
) {
    let sample_at_point = |px: f32, py: f32| -> [u8; 3] {
        if let Some([x0, y0, x1, y1]) = shading.axial_coords {
            let a = gs.ctm.point(x0, y0);
            let b = gs.ctm.point(x1, y1);
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len2 = dx * dx + dy * dy;
            if len2 > 1e-4 {
                let t = ((px - a[0]) * dx + (py - a[1]) * dy) / len2;
                return shading.color_at(t);
            }
        }
        shading.color_at(0.5)
    };

    // For a simple axis-aligned rectangular clip + axial gradient, render smooth multi-stop strips.
    let is_simple_rect_clip = cur_clip_paths.is_empty() || (cur_clip_paths.len() == 1 && cur_clip_paths[0].len() == 4);
    if is_simple_rect_clip {
        let Some(r) = gs.clip_rect else { return };
        if let Some([x0, y0, x1, y1]) = shading.axial_coords {
            let a = gs.ctm.point(x0, y0);
            let b = gs.ctm.point(x1, y1);
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len2 = dx * dx + dy * dy;
            if len2 > 1e-2 && shading.stops.len() >= 2 {
                sync_clip(gs.clip_rect, ctx);
                const STRIPS: usize = 12;
                let vertical = dy.abs() >= dx.abs();
                for k in 0..STRIPS {
                    if ctx.ops.len() >= MAX_OPS_PER_PAGE {
                        break;
                    }
                    let f0 = k as f32 / STRIPS as f32;
                    let f1 = (k + 1) as f32 / STRIPS as f32;
                    let fm = 0.5 * (f0 + f1);
                    let (sr, cx, cy) = if vertical {
                        let y_a = r[1] + (r[3] - r[1]) * f0;
                        let y_b = r[1] + (r[3] - r[1]) * f1;
                        ([r[0], y_a, r[2], y_b], 0.5 * (r[0] + r[2]), r[1] + (r[3] - r[1]) * fm)
                    } else {
                        let x_a = r[0] + (r[2] - r[0]) * f0;
                        let x_b = r[0] + (r[2] - r[0]) * f1;
                        ([x_a, r[1], x_b, r[3]], r[0] + (r[2] - r[0]) * fm, 0.5 * (r[1] + r[3]))
                    };
                    let c = sample_at_point(cx, cy);
                    ctx.ops.push(PdfDrawOp::Rect {
                        rect: sr,
                        fill: Some([c[0], c[1], c[2], gs.fill_alpha]),
                        stroke: None,
                        line_width: 0.0,
                    });
                }
                return;
            }
        }
        let c = sample_at_point(0.5 * (r[0] + r[2]), 0.5 * (r[1] + r[3]));
        sync_clip(gs.clip_rect, ctx);
        ctx.ops.push(PdfDrawOp::Rect {
            rect: r,
            fill: Some([c[0], c[1], c[2], gs.fill_alpha]),
            stroke: None,
            line_width: 0.0,
        });
        return;
    }

    // Complex clipped vector outlines (e.g. Keynote gradient-filled headline glyphs):
    // fill the clipped shape(s) directly with the sampled gradient color!
    let Some(bb) = paths_bbox(cur_clip_paths) else { return };
    let c = sample_at_point(0.5 * (bb[0] + bb[2]), 0.5 * (bb[1] + bb[3]));
    let fill = Some([c[0], c[1], c[2], gs.fill_alpha]);
    sync_clip(gs.clip_rect, ctx);
    if cur_clip_paths.len() >= 2 {
        ctx.ops.push(PdfDrawOp::CompoundPath {
            subpaths: cur_clip_paths.to_vec(),
            even_odd: cur_clip_even_odd,
            fill,
            stroke: None,
            line_width: 1.0,
        });
    } else if let Some(pts) = cur_clip_paths.first() {
        ctx.ops.push(PdfDrawOp::Polyline { points: pts.clone(), closed: true, fill, stroke: None, line_width: 1.0 });
    }
}

enum TextAtom {
    Bytes(Vec<u8>),
    Adjust(f32),
}

fn interpret_stream(
    stream: &[u8],
    res: &StreamResources<'_>,
    initial_gs: GState,
    depth: usize,
    ctx: &mut InterpCtx<'_, '_>,
) {
    if depth >= MAX_FORM_DEPTH || ctx.ops.len() >= MAX_OPS_PER_PAGE {
        return;
    }
    struct SavedGState {
        gs: GState,
        clip_paths: Vec<Vec<[f32; 2]>>,
        clip_even_odd: bool,
    }
    let mut gs = initial_gs;
    let mut gstack: Vec<SavedGState> = Vec::new();
    let mut cur_clip_paths: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut cur_clip_even_odd = false;
    let mut pending_clip: Option<bool> = None;
    let mut subpaths: Vec<(Vec<[f32; 2]>, bool)> = Vec::new();
    let mut path_pts: Vec<[f32; 2]> = Vec::new();
    let mut path_rects: Vec<([f32; 4], [[f32; 2]; 4])> = Vec::new();
    let mut path_closed = false;

    let mut in_text = false;
    let mut tm = Matrix::identity();
    let mut tlm = Matrix::identity();
    let mut leading: f32 = 14.0;
    let mut font_size: f32 = 11.0;
    let mut current_font: Option<Vec<u8>> = None;

    let mut last_name: Option<Vec<u8>> = None;
    let mut nums: Vec<f32> = Vec::new();
    let mut atoms: Vec<TextAtom> = Vec::new();

    let mut i = 0;
    while i < stream.len() && ctx.ops.len() < MAX_OPS_PER_PAGE && !ctx.image_budget.exhausted {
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
            atoms.push(TextAtom::Bytes(raw));
            i += consumed.max(1);
            continue;
        }
        if b == b'<' && stream.get(i + 1) == Some(&b'<') {
            i = parser::find_dict_end(stream, i).unwrap_or(i + 2);
            continue;
        }
        if b == b'<' {
            if let Some(end) = stream[i + 1..].iter().position(|&c| c == b'>') {
                atoms.push(TextAtom::Bytes(decode_hex_bytes(&stream[i + 1..i + 1 + end])));
                i += end + 2;
                continue;
            }
        }
        if b == b'[' {
            let (arr_atoms, consumed) = parse_tj_atoms(&stream[i..]);
            atoms.extend(arr_atoms);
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
                if nums.len() < 32 {
                    nums.push(n);
                }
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
                b"BI" => {
                    // Safely skip inline image dictionary + binary data until `EI` delimiter.
                    if let Some(ei) = skip_inline_image(stream, i) {
                        i = ei;
                    }
                }
                b"q" => {
                    if gstack.len() < MAX_GSTATE_DEPTH {
                        gstack.push(SavedGState {
                            gs,
                            clip_paths: cur_clip_paths.clone(),
                            clip_even_odd: cur_clip_even_odd,
                        });
                    }
                }
                b"Q" => {
                    if let Some(prev) = gstack.pop() {
                        gs = prev.gs;
                        cur_clip_paths = prev.clip_paths;
                        cur_clip_even_odd = prev.clip_even_odd;
                    }
                }
                b"cm" if nums.len() >= 6 => {
                    let n = nums.len();
                    let m = Matrix([nums[n - 6], nums[n - 5], nums[n - 4], nums[n - 3], nums[n - 2], nums[n - 1]]);
                    gs.ctm = m.mul(gs.ctm);
                }
                b"w" if !nums.is_empty() => {
                    let lw = nums[nums.len() - 1].abs();
                    if lw.is_finite() {
                        gs.line_width = lw.min(1000.0);
                    }
                }
                b"gs" => {
                    if let Some(name) = last_name.take() {
                        if let Some(&(fa, sa)) = res.ext_gstates.get(&name) {
                            if let Some(a) = fa {
                                gs.fill_alpha = a;
                            }
                            if let Some(a) = sa {
                                gs.stroke_alpha = a;
                            }
                        }
                    }
                }
                b"cs" => {
                    if let Some(name) = last_name.take() {
                        gs.fill_cs = classify_named_colorspace(&name)
                            .or_else(|| res.colorspaces.get(&name).copied())
                            .unwrap_or(ActiveColorSpace::Device);
                    }
                }
                b"CS" => {
                    if let Some(name) = last_name.take() {
                        gs.stroke_cs = classify_named_colorspace(&name)
                            .or_else(|| res.colorspaces.get(&name).copied())
                            .unwrap_or(ActiveColorSpace::Device);
                    }
                }
                b"g" if !nums.is_empty() => {
                    let v = to_u8_color(nums[nums.len() - 1]);
                    gs.fill = [v, v, v];
                    gs.fill_cs = ActiveColorSpace::Gray;
                }
                b"G" if !nums.is_empty() => {
                    let v = to_u8_color(nums[nums.len() - 1]);
                    gs.stroke = [v, v, v];
                    gs.stroke_cs = ActiveColorSpace::Gray;
                }
                b"rg" if nums.len() >= 3 => {
                    let n = nums.len();
                    gs.fill = [to_u8_color(nums[n - 3]), to_u8_color(nums[n - 2]), to_u8_color(nums[n - 1])];
                    gs.fill_cs = ActiveColorSpace::Rgb;
                }
                b"RG" if nums.len() >= 3 => {
                    let n = nums.len();
                    gs.stroke = [to_u8_color(nums[n - 3]), to_u8_color(nums[n - 2]), to_u8_color(nums[n - 1])];
                    gs.stroke_cs = ActiveColorSpace::Rgb;
                }
                b"k" if nums.len() >= 4 => {
                    let n = nums.len();
                    gs.fill = cmyk_to_rgb(nums[n - 4], nums[n - 3], nums[n - 2], nums[n - 1]);
                    gs.fill_cs = ActiveColorSpace::Cmyk;
                }
                b"K" if nums.len() >= 4 => {
                    let n = nums.len();
                    gs.stroke = cmyk_to_rgb(nums[n - 4], nums[n - 3], nums[n - 2], nums[n - 1]);
                    gs.stroke_cs = ActiveColorSpace::Cmyk;
                }
                b"sc" | b"scn" if !nums.is_empty() => {
                    gs.fill = eval_color_operands(gs.fill_cs, &nums, gs.fill);
                }
                b"SC" | b"SCN" if !nums.is_empty() => {
                    gs.stroke = eval_color_operands(gs.stroke_cs, &nums, gs.stroke);
                }
                b"m" if nums.len() >= 2 => {
                    let n = nums.len();
                    if path_pts.len() >= 2 && subpaths.len() < 128 {
                        subpaths.push((std::mem::take(&mut path_pts), path_closed));
                    } else {
                        path_pts.clear();
                    }
                    path_closed = false;
                    path_pts.push(gs.ctm.point(nums[n - 2], nums[n - 1]));
                }
                b"l" if nums.len() >= 2 => {
                    let n = nums.len();
                    if path_pts.len() < 1024 {
                        path_pts.push(gs.ctm.point(nums[n - 2], nums[n - 1]));
                    }
                }
                b"c" if nums.len() >= 6 => {
                    let n = nums.len();
                    if let Some(&p0) = path_pts.last() {
                        let p1 = gs.ctm.point(nums[n - 6], nums[n - 5]);
                        let p2 = gs.ctm.point(nums[n - 4], nums[n - 3]);
                        let p3 = gs.ctm.point(nums[n - 2], nums[n - 1]);
                        push_cubic_bezier(&mut path_pts, p0, p1, p2, p3);
                    }
                }
                b"v" if nums.len() >= 4 => {
                    let n = nums.len();
                    if let Some(&p0) = path_pts.last() {
                        let p2 = gs.ctm.point(nums[n - 4], nums[n - 3]);
                        let p3 = gs.ctm.point(nums[n - 2], nums[n - 1]);
                        push_cubic_bezier(&mut path_pts, p0, p0, p2, p3);
                    }
                }
                b"y" if nums.len() >= 4 => {
                    let n = nums.len();
                    if let Some(&p0) = path_pts.last() {
                        let p1 = gs.ctm.point(nums[n - 4], nums[n - 3]);
                        let p3 = gs.ctm.point(nums[n - 2], nums[n - 1]);
                        push_cubic_bezier(&mut path_pts, p0, p1, p3, p3);
                    }
                }
                b"h" => path_closed = true,
                b"re" if nums.len() >= 4 => {
                    let n = nums.len();
                    let (rx, ry, rw, rh) = (nums[n - 4], nums[n - 3], nums[n - 2], nums[n - 1]);
                    let p00 = gs.ctm.point(rx, ry);
                    let p10 = gs.ctm.point(rx + rw, ry);
                    let p11 = gs.ctm.point(rx + rw, ry + rh);
                    let p01 = gs.ctm.point(rx, ry + rh);
                    let bbox = [
                        p00[0].min(p10[0]).min(p11[0]).min(p01[0]),
                        p00[1].min(p10[1]).min(p11[1]).min(p01[1]),
                        p00[0].max(p10[0]).max(p11[0]).max(p01[0]),
                        p00[1].max(p10[1]).max(p11[1]).max(p01[1]),
                    ];
                    if path_rects.len() < 512 {
                        path_rects.push((bbox, [p00, p10, p11, p01]));
                    }
                }
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                    let clip_update = pending_clip
                        .take()
                        .map(|eo| (eo, collect_current_clip_paths(&path_rects, &subpaths, &path_pts)));
                    if !ctx.text_only && !clip_is_empty(gs.clip_rect) {
                        let do_fill = matches!(op, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*");
                        let do_stroke = matches!(op, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                        let force_close = matches!(op, b"s" | b"b" | b"b*");
                        let even_odd = matches!(op, b"f*" | b"B*" | b"b*");
                        let fill = (do_fill && gs.fill_alpha > 0).then(|| gs.fill_rgba());
                        let stroke = (do_stroke && gs.stroke_alpha > 0).then(|| gs.stroke_rgba());
                        let ctm_scale = 0.5 * (gs.ctm.scale_x() + gs.ctm.scale_y());
                        let eff_lw = (gs.line_width * ctm_scale).clamp(0.25, 24.0);
                        if path_pts.len() >= 2 {
                            subpaths.push((std::mem::take(&mut path_pts), path_closed));
                        }
                        let total_filled = path_rects.len() + subpaths.iter().filter(|(pts, _)| pts.len() >= 3).count();
                        if fill.is_some() && total_filled >= 2 && ctx.ops.len() < MAX_OPS_PER_PAGE {
                            let mut compound = Vec::with_capacity(total_filled);
                            for (rect, quad) in path_rects.drain(..) {
                                if (rect[2] - rect[0]).abs() > 0.1 || (rect[3] - rect[1]).abs() > 0.1 {
                                    compound.push(quad.to_vec());
                                }
                            }
                            for (pts, sp_closed) in subpaths.drain(..) {
                                if pts.len() >= 3 {
                                    compound.push(pts);
                                } else if pts.len() >= 2 && stroke.is_some() && ctx.ops.len() < MAX_OPS_PER_PAGE {
                                    sync_clip(gs.clip_rect, ctx);
                                    ctx.ops.push(PdfDrawOp::Polyline {
                                        points: pts,
                                        closed: sp_closed || force_close,
                                        fill: None,
                                        stroke,
                                        line_width: eff_lw,
                                    });
                                }
                            }
                            if compound.len() >= 2 {
                                sync_clip(gs.clip_rect, ctx);
                                ctx.ops.push(PdfDrawOp::CompoundPath {
                                    subpaths: compound,
                                    even_odd,
                                    fill,
                                    stroke,
                                    line_width: eff_lw,
                                });
                            } else if let Some(pts) = compound.into_iter().next() {
                                sync_clip(gs.clip_rect, ctx);
                                ctx.ops.push(PdfDrawOp::Polyline {
                                    points: pts,
                                    closed: true,
                                    fill,
                                    stroke,
                                    line_width: eff_lw,
                                });
                            }
                        } else {
                            for (rect, _) in path_rects.drain(..) {
                                let w = (rect[2] - rect[0]).abs();
                                let h = (rect[3] - rect[1]).abs();
                                if (w > 0.1 || h > 0.1)
                                    && (fill.is_some() || stroke.is_some())
                                    && gs.clip_rect.is_none_or(|c| !rects_disjoint(rect, c))
                                    && ctx.ops.len() < MAX_OPS_PER_PAGE
                                {
                                    sync_clip(gs.clip_rect, ctx);
                                    ctx.ops.push(PdfDrawOp::Rect { rect, fill, stroke, line_width: eff_lw });
                                }
                            }
                            for (pts, sp_closed) in subpaths.drain(..) {
                                if pts.len() >= 2
                                    && (fill.is_some() || stroke.is_some())
                                    && ctx.ops.len() < MAX_OPS_PER_PAGE
                                {
                                    sync_clip(gs.clip_rect, ctx);
                                    ctx.ops.push(PdfDrawOp::Polyline {
                                        points: pts,
                                        closed: sp_closed || force_close,
                                        fill,
                                        stroke,
                                        line_width: eff_lw,
                                    });
                                }
                            }
                        }
                    }
                    if let Some((eo, (bb_opt, paths))) = clip_update {
                        apply_clip_update(&mut gs, &mut cur_clip_paths, &mut cur_clip_even_odd, eo, bb_opt, paths);
                    }
                    path_rects.clear();
                    subpaths.clear();
                    path_pts.clear();
                    path_closed = false;
                }
                b"W" | b"W*" => {
                    pending_clip = Some(op == b"W*");
                }
                b"n" => {
                    if let Some(eo) = pending_clip.take() {
                        let (bb_opt, paths) = collect_current_clip_paths(&path_rects, &subpaths, &path_pts);
                        apply_clip_update(&mut gs, &mut cur_clip_paths, &mut cur_clip_even_odd, eo, bb_opt, paths);
                    }
                    path_rects.clear();
                    subpaths.clear();
                    path_pts.clear();
                    path_closed = false;
                }
                b"sh" => {
                    if let Some(sh_name) = last_name.take() {
                        if !ctx.text_only && !clip_is_empty(gs.clip_rect) && gs.fill_alpha > 0 {
                            if let Some(shading) = res.shadings.get(&sh_name) {
                                emit_shading_op(shading, &gs, &cur_clip_paths, cur_clip_even_odd, ctx);
                            }
                        }
                    }
                }
                b"Do" => {
                    if let Some(xname) = last_name.take() {
                        if let Some(&obj_id) = res.xobjects.get(&xname) {
                            handle_xobject(obj_id, gs, &cur_clip_paths, cur_clip_even_odd, res, depth, ctx);
                        }
                    }
                }
                b"BT" => {
                    in_text = true;
                    tm = Matrix::identity();
                    tlm = Matrix::identity();
                }
                b"ET" => {
                    in_text = false;
                }
                b"Tf" => {
                    if let Some(name) = last_name.take() {
                        current_font = Some(name);
                    }
                    if let Some(&sz) = nums.last() {
                        if sz.is_finite() && sz.abs() > 0.1 {
                            font_size = sz.abs();
                        }
                    }
                }
                b"TL" if !nums.is_empty() => {
                    leading = nums[nums.len() - 1];
                }
                b"Tc" if !nums.is_empty() => {
                    let v = nums[nums.len() - 1];
                    if v.is_finite() {
                        gs.tc = v;
                    }
                }
                b"Tw" if !nums.is_empty() => {
                    let v = nums[nums.len() - 1];
                    if v.is_finite() {
                        gs.tw = v;
                    }
                }
                b"Tz" if !nums.is_empty() => {
                    let v = nums[nums.len() - 1];
                    if v.is_finite() && v > 0.0 {
                        gs.tz = (v * 0.01).clamp(0.01, 10.0);
                    }
                }
                b"Tr" if !nums.is_empty() => {
                    let v = nums[nums.len() - 1];
                    if v.is_finite() {
                        gs.text_render_mode = v.round() as i32;
                    }
                }
                b"Ts" if !nums.is_empty() => {
                    let v = nums[nums.len() - 1];
                    if v.is_finite() {
                        gs.text_rise = v.clamp(-200.0, 200.0);
                    }
                }
                b"Td" if nums.len() >= 2 => {
                    let n = nums.len();
                    let tr = Matrix([1.0, 0.0, 0.0, 1.0, nums[n - 2], nums[n - 1]]);
                    tlm = tr.mul(tlm);
                    tm = tlm;
                }
                b"TD" if nums.len() >= 2 => {
                    let n = nums.len();
                    let (tx, ty) = (nums[n - 2], nums[n - 1]);
                    leading = -ty;
                    let tr = Matrix([1.0, 0.0, 0.0, 1.0, tx, ty]);
                    tlm = tr.mul(tlm);
                    tm = tlm;
                }
                b"T*" => {
                    let tr = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, -leading]);
                    tlm = tr.mul(tlm);
                    tm = tlm;
                }
                b"Tm" if nums.len() >= 6 => {
                    let n = nums.len();
                    tm = Matrix([nums[n - 6], nums[n - 5], nums[n - 4], nums[n - 3], nums[n - 2], nums[n - 1]]);
                    tlm = tm;
                }
                b"Tj" | b"TJ" | b"'" | b"\"" if in_text => {
                    if op == b"\"" && nums.len() >= 2 {
                        let n = nums.len();
                        if nums[n - 2].is_finite() {
                            gs.tw = nums[n - 2];
                        }
                        if nums[n - 1].is_finite() {
                            gs.tc = nums[n - 1];
                        }
                    }
                    if matches!(op, b"'" | b"\"") {
                        let tr = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, -leading]);
                        tlm = tr.mul(tlm);
                        tm = tlm;
                    }
                    let decoder = current_font.as_ref().and_then(|n| res.fonts.get(n));
                    let style = decoder.map_or(PdfFontStyle::Regular, |d| d.style);
                    let invisible = gs.text_render_mode == 3;
                    let text_color = if gs.text_render_mode == 1 { gs.stroke_rgba() } else { gs.fill_rgba() };
                    let mut text = String::new();
                    let mut advance_local = 0.0f32;
                    let mut ink_end_local = 0.0f32;
                    for atom in atoms.drain(..) {
                        match atom {
                            TextAtom::Bytes(raw) => {
                                let s = decoder.map_or_else(|| parser::decode_pdf_bytes(&raw), |d| d.decode(&raw));
                                text.push_str(&s);
                                advance_local += decoder.map_or_else(
                                    || fallback_bytes_advance(&raw, font_size, gs.tc, gs.tw, gs.tz),
                                    |d| d.glyph_advance(&raw, font_size, gs.tc, gs.tw, gs.tz),
                                );
                                ink_end_local = ink_end_local.max(advance_local);
                            }
                            TextAtom::Adjust(adj) => {
                                let shift = (-adj * 0.001) * font_size * gs.tz;
                                if adj < -1200.0 && !text.is_empty() {
                                    let combined = tm.mul(gs.ctm);
                                    let pos = combined.point(0.0, gs.text_rise);
                                    let eff_size = (font_size * combined.scale_y()).clamp(4.0, 144.0);
                                    let raw_angle = combined.0[1].atan2(combined.0[0]);
                                    let angle = if raw_angle.abs() < 0.01 { 0.0 } else { raw_angle };
                                    sync_clip(gs.clip_rect, ctx);
                                    ctx.ops.push(PdfDrawOp::Text {
                                        x: pos[0],
                                        y: pos[1],
                                        font_size: eff_size,
                                        advance: (ink_end_local * combined.scale_x()).max(0.0),
                                        angle,
                                        style,
                                        color: text_color,
                                        invisible,
                                        text: expand_ligatures(&std::mem::take(&mut text)),
                                    });
                                    tm = Matrix([1.0, 0.0, 0.0, 1.0, advance_local + shift, 0.0]).mul(tm);
                                    advance_local = 0.0;
                                    ink_end_local = 0.0;
                                } else {
                                    if adj <= -180.0 && !text.ends_with(' ') && !text.is_empty() {
                                        text.push(' ');
                                    }
                                    advance_local += shift;
                                }
                            }
                        }
                    }
                    if !text.is_empty() {
                        let combined = tm.mul(gs.ctm);
                        let pos = combined.point(0.0, gs.text_rise);
                        let eff_size = (font_size * combined.scale_y()).clamp(4.0, 144.0);
                        let raw_angle = combined.0[1].atan2(combined.0[0]);
                        let angle = if raw_angle.abs() < 0.01 { 0.0 } else { raw_angle };
                        sync_clip(gs.clip_rect, ctx);
                        ctx.ops.push(PdfDrawOp::Text {
                            x: pos[0],
                            y: pos[1],
                            font_size: eff_size,
                            advance: (ink_end_local * combined.scale_x()).max(0.0),
                            angle,
                            style,
                            color: text_color,
                            invisible,
                            text: expand_ligatures(&text),
                        });
                        tm = Matrix([1.0, 0.0, 0.0, 1.0, advance_local, 0.0]).mul(tm);
                    } else if advance_local.abs() > 0.001 {
                        tm = Matrix([1.0, 0.0, 0.0, 1.0, advance_local, 0.0]).mul(tm);
                    }
                }
                _ => {}
            }
            nums.clear();
            atoms.clear();
            continue;
        }
        i += 1;
    }
}

fn handle_xobject(
    obj_id: u32,
    parent_gs: GState,
    clip_paths: &[Vec<[f32; 2]>],
    clip_even_odd: bool,
    parent_res: &StreamResources<'_>,
    depth: usize,
    ctx: &mut InterpCtx<'_, '_>,
) {
    let Some(obj) = ctx.objects.get(&obj_id) else { return };
    let Some(subtype) = parser::dict_value_slice(&obj.dict, b"/Subtype") else { return };
    if subtype.starts_with(b"/Image") {
        if ctx.text_only {
            return;
        }
        let is_mask = parser::dict_value_slice(&obj.dict, b"/ImageMask").is_some_and(|v| v.starts_with(b"true"));
        let img_id = if let Some(source) = ctx.lazy_source {
            let Some(width) = parser::dict_usize(&obj.dict, b"/Width").and_then(|v| u32::try_from(v).ok()) else {
                return;
            };
            let Some(height) = parser::dict_usize(&obj.dict, b"/Height").and_then(|v| u32::try_from(v).ok()) else {
                return;
            };
            if width == 0
                || height == 0
                || width > MAX_JPEG_IMAGE_DIM
                || height > MAX_JPEG_IMAGE_DIM
                || (width as usize).checked_mul(height as usize).is_none_or(|p| p > MAX_JPEG_IMAGE_PIXELS)
            {
                return;
            }
            if !is_mask {
                if let Some(existing) = ctx.loaded_img_ids.get(&obj_id) {
                    existing.clone()
                } else {
                    let id = format!("pdf-img-{obj_id}");
                    let lazy = LazyPdfImage::new(Arc::clone(source), obj_id, width, height, None);
                    ctx.loaded_img_ids.insert(obj_id, id.clone());
                    ctx.images.push(PdfImageAsset { id: id.clone(), payload: PdfImagePayload::Lazy(Arc::new(lazy)) });
                    id
                }
            } else {
                let id = format!("pdf-img-{obj_id}-m{}", ctx.images.len());
                let lazy = LazyPdfImage::new(Arc::clone(source), obj_id, width, height, Some(parent_gs.fill_rgba()));
                ctx.images.push(PdfImageAsset { id: id.clone(), payload: PdfImagePayload::Lazy(Arc::new(lazy)) });
                id
            }
        } else if !is_mask {
            if let Some(existing) = ctx.loaded_img_ids.get(&obj_id) {
                existing.clone()
            } else {
                let Some(asset) = extract_pdf_image(
                    obj_id,
                    obj,
                    parent_gs.fill_rgba(),
                    ctx.objects,
                    ctx.total_budget,
                    ctx.image_budget,
                ) else {
                    return;
                };
                let id = asset.id.clone();
                ctx.loaded_img_ids.insert(obj_id, id.clone());
                ctx.images.push(asset);
                id
            }
        } else {
            let Some(asset) =
                extract_pdf_image(obj_id, obj, parent_gs.fill_rgba(), ctx.objects, ctx.total_budget, ctx.image_budget)
            else {
                return;
            };
            let id = format!("{}-m{}", asset.id, ctx.images.len());
            ctx.images.push(PdfImageAsset { id: id.clone(), payload: asset.payload });
            id
        };
        let tl = parent_gs.ctm.point(0.0, 1.0);
        let tr = parent_gs.ctm.point(1.0, 1.0);
        let br = parent_gs.ctm.point(1.0, 0.0);
        let bl = parent_gs.ctm.point(0.0, 0.0);
        let min_x = tl[0].min(tr[0]).min(br[0]).min(bl[0]);
        let max_x = tl[0].max(tr[0]).max(br[0]).max(bl[0]);
        let min_y = tl[1].min(tr[1]).min(br[1]).min(bl[1]);
        let max_y = tl[1].max(tr[1]).max(br[1]).max(bl[1]);
        let img_rect = [min_x, min_y, max_x, max_y];
        if (max_x - min_x) > 0.5
            && (max_y - min_y) > 0.5
            && parent_gs.fill_alpha > 0
            && !clip_is_empty(parent_gs.clip_rect)
            && parent_gs.clip_rect.is_none_or(|c| !rects_disjoint(img_rect, c))
        {
            sync_clip(parent_gs.clip_rect, ctx);
            let clip_mask = (clip_paths.len() >= 2).then(|| (clip_paths.to_vec(), clip_even_odd));
            ctx.ops.push(PdfDrawOp::Image {
                image_id: img_id,
                rect: img_rect,
                quad: [tl, tr, br, bl],
                alpha: parent_gs.fill_alpha,
                clip_mask,
            });
        }
    } else if subtype.starts_with(b"/Form") {
        let Ok(form_bytes) = parser::decompress_stream(obj, ctx.total_budget) else { return };
        let form_matrix = parser::dict_f32_array(&obj.dict, b"/Matrix")
            .filter(|a| a.len() >= 6)
            .map(|a| Matrix([a[0], a[1], a[2], a[3], a[4], a[5]]))
            .unwrap_or_else(Matrix::identity);
        let form_ctm = form_matrix.mul(parent_gs.ctm);
        let mut form_clip = parent_gs.clip_rect;
        if let Some(bbox) = parser::dict_f32_array(&obj.dict, b"/BBox").filter(|a| a.len() >= 4) {
            let p0 = form_ctm.point(bbox[0], bbox[1]);
            let p1 = form_ctm.point(bbox[2], bbox[1]);
            let p2 = form_ctm.point(bbox[2], bbox[3]);
            let p3 = form_ctm.point(bbox[0], bbox[3]);
            let fb = [
                p0[0].min(p1[0]).min(p2[0]).min(p3[0]),
                p0[1].min(p1[1]).min(p2[1]).min(p3[1]),
                p0[0].max(p1[0]).max(p2[0]).max(p3[0]),
                p0[1].max(p1[1]).max(p2[1]).max(p3[1]),
            ];
            if (fb[2] - fb[0]) > 0.5 && (fb[3] - fb[1]) > 0.5 {
                form_clip = Some(intersect_clip(form_clip, fb));
            }
        }
        let form_gs = GState { ctm: form_ctm, clip_rect: form_clip, ..parent_gs };

        let mut merged_fonts = parent_res.fonts.clone();
        let mut merged_xobjs = parent_res.xobjects.clone();
        let mut merged_egs = parent_res.ext_gstates.clone();
        let mut merged_cs = parent_res.colorspaces.clone();
        let mut merged_sh = parent_res.shadings.clone();
        if let Some(res) = resolve_resources(&obj.dict, ctx.objects) {
            for (k, v) in build_fonts_from_resources(res, ctx.objects, ctx.total_budget, ctx.font_cache) {
                merged_fonts.insert(k, v);
            }
            for (k, v) in parse_xobject_map(res, ctx.objects) {
                merged_xobjs.insert(k, v);
            }
            for (k, v) in parse_ext_gstate_map(res, ctx.objects) {
                merged_egs.insert(k, v);
            }
            for (k, v) in parse_colorspace_map(res, ctx.objects) {
                merged_cs.insert(k, v);
            }
            for (k, v) in parse_shading_map(res, ctx.objects, ctx.total_budget) {
                merged_sh.insert(k, v);
            }
        }
        let form_res = StreamResources {
            fonts: &merged_fonts,
            xobjects: &merged_xobjs,
            ext_gstates: &merged_egs,
            colorspaces: &merged_cs,
            shadings: &merged_sh,
        };
        interpret_stream(&form_bytes, &form_res, form_gs, depth + 1, ctx);
    }
}

#[derive(Default)]
struct ImageBudget {
    used: usize,
    limit: usize,
    exhausted: bool,
}
impl ImageBudget {
    fn permits(&mut self, bytes: usize) -> bool {
        let used = self.used.saturating_add(bytes);
        if bytes > MAX_SINGLE_MEDIA_BYTES || used > MAX_PDF_MEDIA_BYTES {
            return false;
        }
        self.exhausted |= used > self.limit;
        !self.exhausted
    }
}

fn extract_pdf_image(
    obj_id: u32,
    obj: &PdfObj<'_>,
    mask_rgba: [u8; 4],
    objects: &HashMap<u32, PdfObj<'_>>,
    total_budget: &mut usize,
    budget: &mut ImageBudget,
) -> Option<PdfImageAsset> {
    if budget.used >= MAX_PDF_MEDIA_BYTES {
        return None;
    }
    let width = u32::try_from(parser::dict_usize(&obj.dict, b"/Width")?).ok()?;
    let height = u32::try_from(parser::dict_usize(&obj.dict, b"/Height")?).ok()?;
    let filters = parser::parse_filters(&obj.dict);
    let is_dct = filters.last() == Some(&Filter::Dct);
    let is_jpx = filters.last() == Some(&Filter::Jpx);
    let max_dim = if is_dct || is_jpx { MAX_JPEG_IMAGE_DIM } else { MAX_IMAGE_DIM };
    let max_pixels = if is_dct { MAX_JPEG_IMAGE_PIXELS } else { MAX_IMAGE_PIXELS };
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return None;
    }
    let pixels_count = (width as usize).checked_mul(height as usize)?;
    if pixels_count > max_pixels {
        return None;
    }

    let id = format!("pdf-img-{obj_id}");
    let is_image_mask = parser::dict_value_slice(&obj.dict, b"/ImageMask").is_some_and(|v| v.starts_with(b"true"));
    let decode_arr = parser::dict_f32_array(&obj.dict, b"/Decode");
    let invert_decode = decode_arr.as_ref().is_some_and(|d| d.len() >= 2 && d[0] > d[1]);

    if is_image_mask {
        if filters.contains(&Filter::Unknown) || filters.contains(&Filter::Dct) || filters.contains(&Filter::Jpx) {
            return None;
        }
        let rgba_len = pixels_count.checked_mul(4)?;
        if !budget.permits(rgba_len) {
            return None;
        }
        let raw = parser::decompress_stream(obj, total_budget).ok()?;
        let bits = unpack_subbyte_samples(&raw, width as usize, height as usize, 1, 1, false)?;
        let mut rgba = Vec::with_capacity(rgba_len);
        for &bit in &bits[..pixels_count] {
            let paint = if invert_decode { bit != 0 } else { bit == 0 };
            if paint {
                rgba.extend_from_slice(&mask_rgba);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
        budget.used += rgba.len();
        return Some(PdfImageAsset { id, payload: PdfImagePayload::Rgba { width, height, pixels: Arc::new(rgba) } });
    }

    // JPEG (/DCTDecode) — pass raw JPEG bytes directly (decoded & downsampled if huge via zune-jpeg
    // in app-ui), preserving `/SMask` soft alpha and `/ColorSpace`/`/Decode` tint/inversion semantics.
    if is_dct {
        let jpeg_color = resolve_jpeg_color(&obj.dict, objects, invert_decode);
        let jpeg_bytes = if filters.len() == 1 {
            let raw = obj.stream.as_deref()?;
            if raw.is_empty() || raw.len() > parser::MAX_STREAM_BYTES || !budget.permits(raw.len()) {
                return None;
            }
            raw.to_vec()
        } else {
            let decoded = parser::decompress_stream(obj, total_budget).ok()?;
            if !budget.permits(decoded.len()) {
                return None;
            }
            decoded.into_owned()
        };
        if let Some((aw, ah, alpha)) = extract_smask_alpha(&obj.dict, objects, total_budget) {
            let packed_len = 12usize.checked_add(jpeg_bytes.len())?.checked_add(alpha.len())?;
            if let Ok(jlen) = u32::try_from(jpeg_bytes.len()) {
                if budget.permits(packed_len) {
                    let mut packed = Vec::with_capacity(packed_len);
                    packed.extend_from_slice(&jlen.to_le_bytes());
                    packed.extend_from_slice(&aw.to_le_bytes());
                    packed.extend_from_slice(&ah.to_le_bytes());
                    packed.extend_from_slice(&jpeg_bytes);
                    packed.extend_from_slice(&alpha);
                    budget.used += packed.len();
                    return Some(PdfImageAsset {
                        id,
                        payload: PdfImagePayload::JpegMasked { data: Arc::new(packed), color: jpeg_color },
                    });
                }
            }
        }
        budget.used += jpeg_bytes.len();
        return Some(PdfImageAsset {
            id,
            payload: PdfImagePayload::Jpeg { bytes: Arc::new(jpeg_bytes), color: jpeg_color },
        });
    }

    // JPEG 2000 (/JPXDecode) — pure-Rust ISO 15444-1 decoder (with optional /SMask alpha).
    if is_jpx {
        let jpx_bytes = if filters.len() == 1 {
            let raw = obj.stream.as_deref()?;
            if raw.is_empty() || raw.len() > parser::MAX_STREAM_BYTES {
                return None;
            }
            std::borrow::Cow::Borrowed(raw)
        } else {
            parser::decompress_stream(obj, total_budget).ok()?
        };
        let (mut jw, mut jh, mut rgba) = crate::jpx::decode_jpx(&jpx_bytes, MAX_JPEG_IMAGE_PIXELS)?;
        if let Some((aw, ah, alpha)) = extract_smask_alpha(&obj.dict, objects, total_budget) {
            if aw > 0 && ah > 0 && !alpha.is_empty() {
                let (jw_u, jh_u, aw_u, ah_u) = (jw as usize, jh as usize, aw as usize, ah as usize);
                for y in 0..jh_u {
                    let ay = (y * ah_u) / jh_u;
                    for x in 0..jw_u {
                        let ax = (x * aw_u) / jw_u;
                        if let Some(&a) = alpha.get(ay * aw_u + ax) {
                            rgba[(y * jw_u + x) * 4 + 3] = a;
                        }
                    }
                }
            }
        }
        // Downsample very large decoded JPX images (e.g. > 2M px full-page book covers) to stay
        // strictly within `MAX_SINGLE_MEDIA_BYTES` and keep tab memory lean.
        while rgba.len() > MAX_SINGLE_MEDIA_BYTES && jw >= 2 && jh >= 2 {
            let (nw, nh) = ((jw / 2).max(1), (jh / 2).max(1));
            let (ow, nw_u, nh_u) = (jw as usize, nw as usize, nh as usize);
            let mut half = vec![0u8; nw_u * nh_u * 4];
            for y in 0..nh_u {
                let sy = y * 2;
                for x in 0..nw_u {
                    let sx = x * 2;
                    let i00 = (sy * ow + sx) * 4;
                    let i10 = (sy * ow + sx + 1) * 4;
                    let i01 = ((sy + 1) * ow + sx) * 4;
                    let i11 = ((sy + 1) * ow + sx + 1) * 4;
                    let dst = (y * nw_u + x) * 4;
                    for c in 0..4 {
                        let sum = u16::from(rgba[i00 + c])
                            + u16::from(rgba[i10 + c])
                            + u16::from(rgba[i01 + c])
                            + u16::from(rgba[i11 + c]);
                        half[dst + c] = ((sum + 2) >> 2) as u8;
                    }
                }
            }
            jw = nw;
            jh = nh;
            rgba = half;
        }
        if !budget.permits(rgba.len()) {
            return None;
        }
        budget.used += rgba.len();
        return Some(PdfImageAsset {
            id,
            payload: PdfImagePayload::Rgba { width: jw, height: jh, pixels: Arc::new(rgba) },
        });
    }

    // Unsupported image codec (JBIG2Decode / CCITTFaxDecode): skip cleanly.
    if filters.contains(&Filter::Unknown) {
        return None;
    }

    let bpc = parser::dict_usize(&obj.dict, b"/BitsPerComponent").unwrap_or(8);
    if !matches!(bpc, 1 | 2 | 4 | 8) {
        return None;
    }
    let cs = parse_colorspace(&obj.dict, objects, total_budget);
    let smask = parser::dict_ref(&obj.dict, b"/SMask")
        .and_then(|id| objects.get(&id))
        .and_then(|sobj| parser::decompress_stream(sobj, total_budget).ok())
        .map(|c| c.into_owned());

    let compact_indexed = matches!(&cs, ColorSpace::IndexedRgb(pal) if smask.is_none() && pal.len() <= 768);
    let compact_gray = matches!(&cs, ColorSpace::Gray | ColorSpace::Separation([0, 0, 0])) && smask.is_none();
    let needed_bytes = if compact_indexed {
        pixels_count.checked_add(770)?
    } else if compact_gray {
        pixels_count
    } else {
        pixels_count.checked_mul(4)?
    };
    if !budget.permits(needed_bytes) {
        return None;
    }
    let raw = parser::decompress_stream(obj, total_budget).ok()?;

    let components = match &cs {
        ColorSpace::Rgb => 3,
        ColorSpace::Gray | ColorSpace::IndexedRgb(_) | ColorSpace::Separation(_) => 1,
        ColorSpace::Cmyk => 4,
    };
    let scale_samples = !matches!(cs, ColorSpace::IndexedRgb(_));
    let mut samples = if bpc == 8 {
        raw.into_owned()
    } else {
        unpack_subbyte_samples(&raw, width as usize, height as usize, components, bpc, scale_samples)?
    };
    let effective_invert = match cs {
        ColorSpace::Separation([0, 0, 0]) => !invert_decode,
        ColorSpace::IndexedRgb(_) => false,
        _ => invert_decode,
    };
    if effective_invert {
        for s in &mut samples {
            *s = 255 - *s;
        }
    }

    if compact_gray {
        if samples.len() < pixels_count {
            return None;
        }
        samples.truncate(pixels_count);
        samples.shrink_to_fit();
        budget.used += samples.len();
        return Some(PdfImageAsset { id, payload: PdfImagePayload::Gray { width, height, pixels: Arc::new(samples) } });
    }

    if compact_indexed {
        if let ColorSpace::IndexedRgb(palette) = cs {
            if samples.len() < pixels_count {
                return None;
            }
            let pal_len = u16::try_from(palette.len()).ok()?;
            let mut packed = Vec::with_capacity(2 + palette.len() + pixels_count);
            packed.extend_from_slice(&pal_len.to_le_bytes());
            packed.extend_from_slice(&palette);
            packed.extend_from_slice(&samples[..pixels_count]);
            budget.used += packed.len();
            return Some(PdfImageAsset {
                id,
                payload: PdfImagePayload::Indexed { width, height, data: Arc::new(packed) },
            });
        }
    }

    let rgba_len = pixels_count.checked_mul(4)?;
    let mut rgba = Vec::with_capacity(rgba_len);
    match cs {
        ColorSpace::Rgb => {
            if samples.len() < pixels_count * 3 {
                return None;
            }
            for idx in 0..pixels_count {
                let a = smask.as_ref().and_then(|m| m.get(idx).copied()).unwrap_or(255);
                rgba.extend_from_slice(&[samples[idx * 3], samples[idx * 3 + 1], samples[idx * 3 + 2], a]);
            }
        }
        ColorSpace::Gray => {
            if samples.len() < pixels_count {
                return None;
            }
            for (idx, &g) in samples.iter().enumerate().take(pixels_count) {
                let a = smask.as_ref().and_then(|m| m.get(idx).copied()).unwrap_or(255);
                rgba.extend_from_slice(&[g, g, g, a]);
            }
        }
        ColorSpace::Cmyk => {
            if samples.len() < pixels_count * 4 {
                return None;
            }
            for idx in 0..pixels_count {
                let c = f32::from(samples[idx * 4]) / 255.0;
                let m = f32::from(samples[idx * 4 + 1]) / 255.0;
                let y = f32::from(samples[idx * 4 + 2]) / 255.0;
                let k = f32::from(samples[idx * 4 + 3]) / 255.0;
                let [r, g, b] = cmyk_to_rgb(c, m, y, k);
                let a = smask.as_ref().and_then(|sm| sm.get(idx).copied()).unwrap_or(255);
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
        ColorSpace::Separation(ink) => {
            if samples.len() < pixels_count {
                return None;
            }
            for (idx, &tint_u8) in samples.iter().enumerate().take(pixels_count) {
                let a = smask.as_ref().and_then(|sm| sm.get(idx).copied()).unwrap_or(255);
                if ink == [0, 0, 0] {
                    rgba.extend_from_slice(&[tint_u8, tint_u8, tint_u8, a]);
                } else {
                    let t = f32::from(tint_u8) / 255.0;
                    let mix = |ch: u8| ((255.0 * (1.0 - t) + f32::from(ch) * t).clamp(0.0, 255.0)).round() as u8;
                    rgba.extend_from_slice(&[mix(ink[0]), mix(ink[1]), mix(ink[2]), a]);
                }
            }
        }
        ColorSpace::IndexedRgb(palette) => {
            if samples.len() < pixels_count {
                return None;
            }
            for (idx, &s) in samples.iter().enumerate().take(pixels_count) {
                let pi = usize::from(s) * 3;
                let (r, g, b) =
                    if pi + 2 < palette.len() { (palette[pi], palette[pi + 1], palette[pi + 2]) } else { (0, 0, 0) };
                let a = smask.as_ref().and_then(|sm| sm.get(idx).copied()).unwrap_or(255);
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }
    }
    budget.used += rgba.len();
    Some(PdfImageAsset { id, payload: PdfImagePayload::Rgba { width, height, pixels: Arc::new(rgba) } })
}

/// Unpacks 1-, 2-, or 4-bit PDF image scanlines (byte-aligned per row, MSB-first) into 8-bit samples.
fn unpack_subbyte_samples(
    raw: &[u8],
    width: usize,
    height: usize,
    components: usize,
    bpc: usize,
    scale_to_u8: bool,
) -> Option<Vec<u8>> {
    let samples_per_row = width.checked_mul(components)?;
    let row_bytes = samples_per_row.checked_mul(bpc)?.div_ceil(8);
    if raw.len() < row_bytes.checked_mul(height)? {
        return None;
    }
    let total_samples = samples_per_row.checked_mul(height)?;
    let mask = ((1u16 << bpc) - 1) as u8;
    let mut out = Vec::with_capacity(total_samples);
    for y in 0..height {
        let row = &raw[y * row_bytes..(y + 1) * row_bytes];
        for s in 0..samples_per_row {
            let bit_pos = s * bpc;
            let shift = 8 - bpc - (bit_pos % 8);
            let val = (row[bit_pos / 8] >> shift) & mask;
            let byte = if scale_to_u8 { ((u16::from(val) * 255) / u16::from(mask)) as u8 } else { val };
            out.push(byte);
        }
    }
    Some(out)
}

enum ColorSpace {
    Rgb,
    Gray,
    Cmyk,
    Separation([u8; 3]),
    IndexedRgb(Vec<u8>),
}

fn resolve_jpeg_color(dict: &[u8], objects: &HashMap<u32, PdfObj<'_>>, invert_decode: bool) -> PdfJpegColor {
    let cs = parser::dict_value_slice(dict, b"/ColorSpace").map(|val| {
        let resolved = if let Some(r) = parser::dict_ref(dict, b"/ColorSpace") {
            objects.get(&r).map(|o| parser::skip_ws(&o.dict)).unwrap_or(val)
        } else {
            val
        };
        classify_colorspace_value(resolved, objects)
    });
    match cs {
        Some(ActiveColorSpace::Separation([0, 0, 0])) => {
            if invert_decode {
                PdfJpegColor::Normal
            } else {
                PdfJpegColor::Invert
            }
        }
        Some(ActiveColorSpace::Separation([255, 255, 255])) => PdfJpegColor::Normal,
        Some(ActiveColorSpace::Separation(ink)) => PdfJpegColor::Separation(ink),
        _ => {
            if invert_decode {
                PdfJpegColor::Invert
            } else {
                PdfJpegColor::Normal
            }
        }
    }
}

fn parse_colorspace(dict: &[u8], objects: &HashMap<u32, PdfObj<'_>>, total_budget: &mut usize) -> ColorSpace {
    let Some(val) = parser::dict_value_slice(dict, b"/ColorSpace") else {
        return ColorSpace::Rgb;
    };
    let resolved = if let Some(r) = parser::dict_ref(dict, b"/ColorSpace") {
        objects.get(&r).map(|o| parser::skip_ws(&o.dict)).unwrap_or(val)
    } else {
        val
    };
    if resolved.starts_with(b"[") && parser::contains_token(resolved, b"/Indexed") {
        let arr_end = parser::find_array_end(resolved, 0).unwrap_or(resolved.len());
        let inner = parser::skip_ws(&resolved[1..arr_end.saturating_sub(1)]);
        if let Some(after_idx) = inner.strip_prefix(b"/Indexed") {
            if let Some(pal) = parse_indexed_palette(after_idx, objects, total_budget) {
                return ColorSpace::IndexedRgb(pal);
            }
        }
    }
    match classify_colorspace_value(resolved, objects) {
        ActiveColorSpace::Gray => ColorSpace::Gray,
        ActiveColorSpace::Cmyk => ColorSpace::Cmyk,
        ActiveColorSpace::Separation(ink) => ColorSpace::Separation(ink),
        ActiveColorSpace::Rgb | ActiveColorSpace::Device => ColorSpace::Rgb,
    }
}

/// Parses `<base> <hival> <lookup>` inside a PDF `[/Indexed ...]` colorspace array and
/// normalizes the lookup table to 3-byte RGB entries.
fn parse_indexed_palette(
    after_indexed: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    total_budget: &mut usize,
) -> Option<Vec<u8>> {
    let rest = parser::skip_ws(after_indexed);
    let (base_comps, rest) = if rest.starts_with(b"[") {
        let end = parser::find_array_end(rest, 0)?;
        let base_slice = &rest[..end];
        let comps =
            if parser::contains_token(base_slice, b"/DeviceGray") || parser::contains_token(base_slice, b"/CalGray") {
                1
            } else if parser::contains_token(base_slice, b"/DeviceCMYK") {
                4
            } else {
                3
            };
        (comps, &rest[end..])
    } else if rest.starts_with(b"/") {
        let end = rest[1..].iter().position(|&b| parser::is_delim_or_ws(b)).map_or(rest.len(), |p| p + 1);
        let name = &rest[..end];
        let comps = if name == b"/DeviceGray" || name == b"/G" || name == b"/CalGray" {
            1
        } else if name == b"/DeviceCMYK" || name == b"/CMYK" {
            4
        } else {
            3
        };
        (comps, &rest[end..])
    } else if let Some((_, consumed)) = parse_ref_prefix(rest) {
        (3, &rest[consumed..])
    } else {
        return None;
    };

    let rest = parser::skip_ws(rest);
    let hival_end = rest.iter().position(|&b| !b.is_ascii_digit()).unwrap_or(rest.len());
    if hival_end == 0 {
        return None;
    }
    let rest = parser::skip_ws(&rest[hival_end..]);

    let raw_pal = if rest.starts_with(b"(") {
        parser::parse_literal_bytes(rest).0
    } else if rest.starts_with(b"<") && !rest.starts_with(b"<<") {
        let end = rest[1..].iter().position(|&b| b == b'>')?;
        decode_hex_bytes(&rest[1..1 + end])
    } else if let Some((ref_id, _)) = parse_ref_prefix(rest) {
        let obj = objects.get(&ref_id)?;
        if obj.stream.is_some() {
            parser::decompress_stream(obj, total_budget).ok()?.into_owned()
        } else {
            let d = parser::skip_ws(&obj.dict);
            if d.starts_with(b"(") {
                parser::parse_literal_bytes(d).0
            } else if d.starts_with(b"<") && !d.starts_with(b"<<") {
                let end = d[1..].iter().position(|&b| b == b'>')?;
                decode_hex_bytes(&d[1..1 + end])
            } else {
                return None;
            }
        }
    } else {
        return None;
    };
    if raw_pal.is_empty() {
        return None;
    }
    match base_comps {
        1 => {
            let mut rgb = Vec::with_capacity(raw_pal.len() * 3);
            for &g in &raw_pal {
                rgb.extend_from_slice(&[g, g, g]);
            }
            Some(rgb)
        }
        4 => {
            let mut rgb = Vec::with_capacity((raw_pal.len() / 4) * 3);
            for cmyk in raw_pal.as_chunks::<4>().0 {
                let [r, g, b] = cmyk_to_rgb(
                    f32::from(cmyk[0]) / 255.0,
                    f32::from(cmyk[1]) / 255.0,
                    f32::from(cmyk[2]) / 255.0,
                    f32::from(cmyk[3]) / 255.0,
                );
                rgb.extend_from_slice(&[r, g, b]);
            }
            Some(rgb)
        }
        _ => Some(raw_pal),
    }
}

fn resolve_resources<'a>(dict: &'a [u8], objects: &'a HashMap<u32, PdfObj<'a>>) -> Option<&'a [u8]> {
    let res_val = parser::dict_value_slice(dict, b"/Resources")?;
    if res_val.starts_with(b"<<") {
        return Some(parser::find_dict_end(res_val, 0).map_or(res_val, |e| &res_val[..e]));
    }
    let r = parser::extract_refs(res_val).into_iter().next()?;
    objects.get(&r).map(|o| o.dict.as_ref())
}

fn parse_xobject_map(res_dict: &[u8], objects: &HashMap<u32, PdfObj<'_>>) -> HashMap<Vec<u8>, u32> {
    let mut map = HashMap::new();
    let Some(xval) = parser::dict_value_slice(res_dict, b"/XObject") else { return map };
    let xdict = if xval.starts_with(b"<<") {
        parser::find_dict_end(xval, 0).map_or(xval, |e| &xval[..e])
    } else if let Some(r) = parser::extract_refs(xval).into_iter().next() {
        let Some(o) = objects.get(&r) else { return map };
        o.dict.as_ref()
    } else {
        return map;
    };

    let mut i = if xdict.starts_with(b"<<") { 2 } else { 0 };
    while i < xdict.len() {
        while i < xdict.len() && xdict[i].is_ascii_whitespace() {
            i += 1;
        }
        if xdict.get(i..i + 2) == Some(b">>") {
            break;
        }
        if xdict.get(i) != Some(&b'/') {
            i += 1;
            continue;
        }
        i += 1;
        let name_start = i;
        while i < xdict.len() && !parser::is_delim_or_ws(xdict[i]) {
            i += 1;
        }
        let name = xdict[name_start..i].to_vec();
        let rest = parser::skip_ws(&xdict[i..]);
        i = xdict.len() - rest.len();
        if let Some((ref_id, consumed)) = parse_ref_prefix(rest) {
            i += consumed;
            map.insert(name, ref_id);
        }
    }
    map
}

pub(crate) fn find_inherited_box<'a>(mut dict: &'a [u8], objects: &'a HashMap<u32, PdfObj<'a>>) -> Option<[f32; 4]> {
    for _ in 0..16 {
        for key in [b"/CropBox".as_slice(), b"/MediaBox".as_slice()] {
            if let Some(arr) = parser::dict_f32_array(dict, key) {
                if arr.len() >= 4 {
                    return Some([arr[0], arr[1], arr[2], arr[3]]);
                }
            }
        }
        let parent_id = parser::dict_ref(dict, b"/Parent")?;
        dict = &objects.get(&parent_id)?.dict;
    }
    None
}

pub(crate) fn find_inherited_rotate<'a>(mut dict: &'a [u8], objects: &'a HashMap<u32, PdfObj<'a>>) -> i32 {
    for _ in 0..16 {
        if let Some(rot) = parser::dict_i32(dict, b"/Rotate") {
            return rot;
        }
        let Some(parent_id) = parser::dict_ref(dict, b"/Parent") else { break };
        let Some(parent) = objects.get(&parent_id) else { break };
        dict = &parent.dict;
    }
    0
}

pub(crate) fn extract_page_annots_pub(
    page_dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
) -> (Vec<PdfLink>, Vec<PdfFormField>) {
    extract_page_annots(page_dict, objects, page_id_to_idx, named_dests)
}

fn extract_page_annots(
    page_dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
) -> (Vec<PdfLink>, Vec<PdfFormField>) {
    let mut links = Vec::new();
    let mut forms = Vec::new();
    let Some(val) = parser::dict_value_slice(page_dict, b"/Annots") else {
        return (links, forms);
    };
    let annots_slice = if val.starts_with(b"[") {
        let end = parser::find_array_end(val, 0).unwrap_or(val.len());
        &val[..end]
    } else if let Some(r) = parser::extract_refs(val).into_iter().next() {
        objects.get(&r).map(|o| o.dict.as_ref()).unwrap_or(&[])
    } else {
        &[]
    };
    let refs = parser::extract_refs(annots_slice);
    let inline_dicts = extract_inline_annot_dicts(annots_slice);

    let mut parse_annot = |rid: Option<u32>, dict: &[u8]| {
        let Some(rect_arr) = parser::dict_f32_array(dict, b"/Rect").filter(|a| a.len() >= 4) else {
            return;
        };
        let rect = [
            rect_arr[0].min(rect_arr[2]),
            rect_arr[1].min(rect_arr[3]),
            rect_arr[0].max(rect_arr[2]),
            rect_arr[1].max(rect_arr[3]),
        ];
        let Some(subtype) = parser::dict_value_slice(dict, b"/Subtype") else { return };
        if subtype.starts_with(b"/Link") {
            let uri = extract_link_uri(dict, objects);
            let dest_page = extract_dest_page(dict, objects, page_id_to_idx, named_dests);
            if uri.is_some() || dest_page.is_some() {
                links.push(PdfLink { rect, uri, dest_page });
            }
        } else if subtype.starts_with(b"/Widget") {
            let ft = parser::dict_value_slice(dict, b"/FT").or_else(|| {
                parser::dict_ref(dict, b"/Parent")
                    .and_then(|pid| objects.get(&pid))
                    .and_then(|p| parser::dict_value_slice(&p.dict, b"/FT"))
            });
            let name = extract_dict_string(dict, b"/T")
                .or_else(|| {
                    parser::dict_ref(dict, b"/Parent")
                        .and_then(|pid| objects.get(&pid))
                        .and_then(|p| extract_dict_string(&p.dict, b"/T"))
                })
                .unwrap_or_else(|| format!("field_{}", rid.unwrap_or(0)));
            if ft.is_some_and(|v| v.starts_with(b"/Tx")) {
                let value = extract_dict_string(dict, b"/V").unwrap_or_default();
                forms.push(PdfFormField { obj_id: rid, name, value, is_checkbox: false, checked: false, rect });
            } else if ft.is_some_and(|v| v.starts_with(b"/Btn")) {
                let v = parser::dict_value_slice(dict, b"/V").unwrap_or(b"/Off");
                let checked = !v.starts_with(b"/Off") || v.get(4).is_some_and(|&b| !parser::is_delim_or_ws(b));
                forms.push(PdfFormField {
                    obj_id: rid,
                    name,
                    value: if checked { "Yes".into() } else { "Off".into() },
                    is_checkbox: true,
                    checked,
                    rect,
                });
            }
        }
    };

    for rid in refs.into_iter().take(256) {
        if let Some(obj) = objects.get(&rid) {
            parse_annot(Some(rid), &obj.dict);
        }
    }
    for inline in inline_dicts.into_iter().take(256) {
        parse_annot(None, inline);
    }
    (links, forms)
}

fn extract_link_uri(annot_dict: &[u8], objects: &HashMap<u32, PdfObj<'_>>) -> Option<String> {
    let a_val = parser::dict_value_slice(annot_dict, b"/A")?;
    let a_dict = if a_val.starts_with(b"<<") {
        parser::find_dict_end(a_val, 0).map_or(a_val, |e| &a_val[..e])
    } else {
        let r = parser::extract_refs(a_val).into_iter().next()?;
        objects.get(&r)?.dict.as_ref()
    };
    extract_dict_string(a_dict, b"/URI")
}

fn extract_dest_page(
    dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
) -> Option<usize> {
    let dest = parser::dict_value_slice(dict, b"/Dest").or_else(|| {
        let a_val = parser::dict_value_slice(dict, b"/A")?;
        let a_dict = if a_val.starts_with(b"<<") {
            parser::find_dict_end(a_val, 0).map_or(a_val, |e| &a_val[..e])
        } else {
            let r = parser::extract_refs(a_val).into_iter().next()?;
            objects.get(&r)?.dict.as_ref()
        };
        parser::dict_value_slice(a_dict, b"/D")
    })?;
    if let Some(pg) = resolve_dest_array_page(dest, objects, page_id_to_idx) {
        return Some(pg);
    }
    if let Some(name) = extract_dest_name(dest) {
        return named_dests.get(&name).copied();
    }
    None
}

pub(crate) fn extract_outlines(
    root_ref: Option<u32>,
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
) -> Vec<PdfOutlineItem> {
    let mut out = Vec::new();
    let Some(root_id) = root_ref else { return out };
    let Some(root) = objects.get(&root_id) else { return out };
    let Some(outlines_id) = parser::dict_ref(&root.dict, b"/Outlines") else { return out };
    let Some(outlines_obj) = objects.get(&outlines_id) else { return out };
    let Some(first) = parser::dict_ref(&outlines_obj.dict, b"/First") else { return out };
    let mut visited = HashSet::new();
    walk_outline(first, 0, objects, page_id_to_idx, named_dests, &mut visited, &mut out);
    out
}

fn walk_outline(
    start_id: u32,
    level: u8,
    objects: &HashMap<u32, PdfObj<'_>>,
    page_id_to_idx: &HashMap<u32, usize>,
    named_dests: &HashMap<String, usize>,
    visited: &mut HashSet<u32>,
    out: &mut Vec<PdfOutlineItem>,
) {
    if level > 6 || out.len() >= 256 {
        return;
    }
    let mut cur = Some(start_id);
    while let Some(id) = cur {
        if out.len() >= 256 || !visited.insert(id) {
            break;
        }
        let Some(obj) = objects.get(&id) else { break };
        if let Some(title) = extract_dict_string(&obj.dict, b"/Title") {
            let page_index = extract_dest_page(&obj.dict, objects, page_id_to_idx, named_dests);
            out.push(PdfOutlineItem { title, page_index, level });
        }
        if let Some(child) = parser::dict_ref(&obj.dict, b"/First") {
            walk_outline(child, level + 1, objects, page_id_to_idx, named_dests, visited, out);
        }
        cur = parser::dict_ref(&obj.dict, b"/Next");
    }
}

pub(crate) fn extract_dict_string(dict: &[u8], key: &[u8]) -> Option<String> {
    let val = parser::dict_value_slice(dict, key)?;
    if val.starts_with(b"(") {
        let (s, _) = parser::parse_literal_string(val);
        return (!s.is_empty()).then_some(s);
    }
    if val.starts_with(b"<") && !val.starts_with(b"<<") {
        let end = val[1..].iter().position(|&b| b == b'>')?;
        let raw = decode_hex_bytes(&val[1..1 + end]);
        let s = parser::decode_pdf_bytes(&raw);
        return (!s.is_empty()).then_some(s);
    }
    None
}

fn skip_inline_image(stream: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    // Find `ID` operator followed by whitespace, then scan for `EI` surrounded by whitespace/delim.
    while i + 2 < stream.len() {
        if &stream[i..i + 2] == b"ID"
            && stream.get(i.wrapping_sub(1)).is_none_or(|&b| parser::is_delim_or_ws(b))
            && stream.get(i + 2).is_some_and(|&b| b.is_ascii_whitespace())
        {
            i += 3;
            while i + 2 <= stream.len() {
                if &stream[i..i + 2] == b"EI"
                    && stream.get(i.wrapping_sub(1)).is_some_and(|&b| b.is_ascii_whitespace())
                    && stream.get(i + 2).is_none_or(|&b| parser::is_delim_or_ws(b))
                {
                    return Some(i + 2);
                }
                i += 1;
            }
            return Some(stream.len());
        }
        i += 1;
    }
    None
}

fn parse_tj_atoms(slice: &[u8]) -> (Vec<TextAtom>, usize) {
    let mut out = Vec::new();
    let mut i = 1;
    while i < slice.len() && slice[i] != b']' {
        match slice[i] {
            b'(' => {
                let (raw, consumed) = parser::parse_literal_bytes(&slice[i..]);
                out.push(TextAtom::Bytes(raw));
                i += consumed.max(1);
            }
            b'<' => {
                if let Some(end) = slice[i + 1..].iter().position(|&c| c == b'>') {
                    out.push(TextAtom::Bytes(decode_hex_bytes(&slice[i + 1..i + 1 + end])));
                    i += end + 2;
                } else {
                    break;
                }
            }
            b'-' | b'+' | b'.' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < slice.len() && (slice[i].is_ascii_digit() || slice[i] == b'.') {
                    i += 1;
                }
                if let Ok(adj) = std::str::from_utf8(&slice[start..i]).unwrap_or("").parse::<f32>() {
                    if adj.is_finite() && adj.abs() > 0.01 {
                        out.push(TextAtom::Adjust(adj));
                    }
                }
            }
            _ => i += 1,
        }
    }
    (out, (i + 1).min(slice.len()))
}

fn to_u8_color(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Extracts an 8-bit grayscale `/SMask` alpha buffer `(width, height, alpha)` if present.
fn extract_smask_alpha(
    dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    total_budget: &mut usize,
) -> Option<(u32, u32, Vec<u8>)> {
    let smask_id = parser::dict_ref(dict, b"/SMask")?;
    let sobj = objects.get(&smask_id)?;
    let w = u32::try_from(parser::dict_usize(&sobj.dict, b"/Width")?).ok()?;
    let h = u32::try_from(parser::dict_usize(&sobj.dict, b"/Height")?).ok()?;
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return None;
    }
    let pixels = (w as usize).checked_mul(h as usize)?;
    if pixels > MAX_IMAGE_PIXELS {
        return None;
    }
    let bpc = parser::dict_usize(&sobj.dict, b"/BitsPerComponent").unwrap_or(8);
    if !matches!(bpc, 1 | 2 | 4 | 8) {
        return None;
    }
    let raw = parser::decompress_stream(sobj, total_budget).ok()?;
    let alpha = if bpc == 8 {
        if raw.len() < pixels {
            return None;
        }
        raw[..pixels].to_vec()
    } else {
        unpack_subbyte_samples(&raw, w as usize, h as usize, 1, bpc, true)?
    };
    Some((w, h, alpha))
}

/// Coalesces consecutive same-word glyph runs emitted by glyph-by-glyph PDF writers
/// (e.g. `[(c)]TJ dx 0 Td`) into contiguous word ops with exact PDF advance boxes.
///
/// Preserves exact word starts (justified spacing), subscripts/superscripts (`|dy| >= 0.05*fs`),
/// and fake-bold overprints (`next.x < prev.x + prev.advance * 0.45`), while cutting op/galley
/// count ~10× and letting plain-text URLs spanning multiple glyph ops auto-linkify cleanly.
fn coalesce_text_ops(ops: &mut Vec<PdfDrawOp>) {
    if ops.len() < 2 {
        return;
    }
    let drained = std::mem::take(ops);
    let mut out = Vec::with_capacity(drained.len());
    let mut broke_on_ws = false;

    for op in drained {
        if let PdfDrawOp::Text { x, y, font_size, advance, angle, style, color, invisible, text } = op {
            if !invisible && text.trim().is_empty() {
                broke_on_ws = true;
                continue;
            }
            let can_merge = if !broke_on_ws {
                matches!(
                    out.last(),
                    Some(PdfDrawOp::Text {
                        x: px,
                        y: py,
                        font_size: pfs,
                        advance: padv,
                        angle: pangle,
                        style: pstyle,
                        color: pcol,
                        invisible: pinv,
                        text: ptext,
                    }) if *pinv == invisible
                        && *pstyle == style
                        && *pcol == color
                        && (*pangle - angle).abs() < 0.01
                        && angle.abs() < 0.01
                        && (*pfs - font_size).abs() < 0.15
                        && (*py - y).abs() < pfs.max(font_size) * 0.05
                        && !ptext.ends_with(char::is_whitespace)
                        && !text.starts_with(char::is_whitespace)
                        && x >= *px + (*padv * 0.45).max(0.5)
                        && (x - (*px + *padv)) >= -pfs.max(font_size) * 0.25
                        && (x - (*px + *padv)) <= pfs.max(font_size) * 0.16
                )
            } else {
                false
            };
            broke_on_ws = false;
            if can_merge {
                if let Some(PdfDrawOp::Text { x: px, advance: padv, text: ptext, .. }) = out.last_mut() {
                    ptext.push_str(&text);
                    *padv = (x + advance - *px).max(*padv);
                    continue;
                }
            }
            out.push(PdfDrawOp::Text { x, y, font_size, advance, angle, style, color, invisible, text });
        } else {
            broke_on_ws = false;
            out.push(op);
        }
    }
    *ops = out;
}

/// Expands Unicode Latin presentation ligatures absent from bundled Inter (`ﬁ` -> `fi`, etc.).
fn expand_ligatures(s: &str) -> String {
    if !s.chars().any(|c| matches!(c, '\u{FB00}'..='\u{FB06}')) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        match ch {
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            _ => out.push(ch),
        }
    }
    out
}

/// Flattens a cubic Bézier curve into 8 smooth line segments (bounded to 1024 pts/subpath).
fn push_cubic_bezier(out: &mut Vec<[f32; 2]>, p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2]) {
    const STEPS: usize = 8;
    for k in 1..=STEPS {
        if out.len() >= 1024 {
            break;
        }
        let t = k as f32 / STEPS as f32;
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        let x = uu * u * p0[0] + 3.0 * uu * t * p1[0] + 3.0 * u * tt * p2[0] + tt * t * p3[0];
        let y = uu * u * p0[1] + 3.0 * uu * t * p1[1] + 3.0 * u * tt * p2[1] + tt * t * p3[1];
        out.push([x, y]);
    }
}

/// Converts print CMYK to sRGB using standard ISO Coated / SWOP primaries via trilinear
/// interpolation over the CMY cube (avoiding overly neon `#00FFFF` cyan / `#FF00FF` magenta).
fn cmyk_to_rgb(c: f32, m: f32, y: f32, k: f32) -> [u8; 3] {
    let c = c.clamp(0.0, 1.0);
    let m = m.clamp(0.0, 1.0);
    let y = y.clamp(0.0, 1.0);
    let k = k.clamp(0.0, 1.0);
    // 8 CMY cube corners in sRGB [0..1] (W, C, M, Y, CM=Blue, CY=Green, MY=Red, CMY=3-ink black).
    let (nc, nm, ny) = (1.0 - c, 1.0 - m, 1.0 - y);
    let w000 = nc * nm * ny;
    let w100 = c * nm * ny;
    let w010 = nc * m * ny;
    let w001 = nc * nm * y;
    let w110 = c * m * ny;
    let w101 = c * nm * y;
    let w011 = nc * m * y;
    let w111 = c * m * y;

    let r =
        w000 * 1.00 + w100 * 0.00 + w010 * 0.90 + w001 * 1.00 + w110 * 0.18 + w101 * 0.00 + w011 * 0.91 + w111 * 0.14;
    let g =
        w000 * 1.00 + w100 * 0.68 + w010 * 0.00 + w001 * 0.95 + w110 * 0.19 + w101 * 0.65 + w011 * 0.11 + w111 * 0.12;
    let b =
        w000 * 1.00 + w100 * 0.94 + w010 * 0.55 + w001 * 0.00 + w110 * 0.57 + w101 * 0.31 + w011 * 0.14 + w111 * 0.12;

    let k_scale = 1.0 - k;
    [
        (r * k_scale * 255.0).clamp(0.0, 255.0).round() as u8,
        (g * k_scale * 255.0).clamp(0.0, 255.0).round() as u8,
        (b * k_scale * 255.0).clamp(0.0, 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_path_emits_single_op_for_multi_subpath_fills() {
        let stream = b"\
0 0 0 rg
0 0 m 100 0 l 100 100 l 0 100 l h
10 10 m 10 90 l 90 90 l 90 10 l h
f
0 0 50 50 re
10 10 30 30 re
f*
";
        let objects = HashMap::new();
        let fonts = HashMap::new();
        let xobjects = HashMap::new();
        let ext_gstates = HashMap::new();
        let colorspaces = HashMap::new();
        let shadings = HashMap::new();
        let res = StreamResources {
            fonts: &fonts,
            xobjects: &xobjects,
            ext_gstates: &ext_gstates,
            colorspaces: &colorspaces,
            shadings: &shadings,
        };
        let mut total_budget = 0usize;
        let mut font_cache = PdfFontCache::default();
        let mut images = Vec::new();
        let mut loaded_img_ids = HashMap::new();
        let mut image_budget = ImageBudget { used: 0, limit: 0, exhausted: false };
        let mut ops = Vec::new();
        let mut ctx = InterpCtx {
            objects: &objects,
            total_budget: &mut total_budget,
            font_cache: &mut font_cache,
            images: &mut images,
            loaded_img_ids: &mut loaded_img_ids,
            image_budget: &mut image_budget,
            ops: &mut ops,
            lazy_source: None,
            text_only: false,
            emitted_clip: None,
        };
        interpret_stream(stream, &res, GState::default(), 0, &mut ctx);
        let compounds: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                PdfDrawOp::CompoundPath { subpaths, even_odd, fill, .. } => Some((subpaths.len(), *even_odd, *fill)),
                _ => None,
            })
            .collect();
        assert_eq!(compounds, vec![(2, false, Some([0, 0, 0, 255])), (2, true, Some([0, 0, 0, 255]))]);
    }

    #[test]
    fn clip_rect_and_shading_emit_set_clip_and_filled_glyph_path() {
        let stream = b"\
q
0 0 100 50 re W n
0 0 100 100 re f
Q
q
10 10 m 30 10 l 30 30 l 10 30 l h
15 15 m 15 25 l 25 25 l 25 15 l h W n
0 0 200 200 re W n
/Sh1 sh
Q
";
        let objects = HashMap::new();
        let fonts = HashMap::new();
        let xobjects = HashMap::new();
        let ext_gstates = HashMap::new();
        let colorspaces = HashMap::new();
        let mut shadings = HashMap::new();
        shadings.insert(
            b"Sh1".to_vec(),
            PdfShading { axial_coords: Some([0.0, 0.0, 100.0, 0.0]), stops: vec![[120, 40, 220], [180, 60, 240]] },
        );
        let res = StreamResources {
            fonts: &fonts,
            xobjects: &xobjects,
            ext_gstates: &ext_gstates,
            colorspaces: &colorspaces,
            shadings: &shadings,
        };
        let mut total_budget = 0usize;
        let mut font_cache = PdfFontCache::default();
        let mut images = Vec::new();
        let mut loaded_img_ids = HashMap::new();
        let mut image_budget = ImageBudget { used: 0, limit: 0, exhausted: false };
        let mut ops = Vec::new();
        let mut ctx = InterpCtx {
            objects: &objects,
            total_budget: &mut total_budget,
            font_cache: &mut font_cache,
            images: &mut images,
            loaded_img_ids: &mut loaded_img_ids,
            image_budget: &mut image_budget,
            ops: &mut ops,
            lazy_source: None,
            text_only: false,
            emitted_clip: None,
        };
        interpret_stream(stream, &res, GState::default(), 0, &mut ctx);
        assert!(ops.iter().any(|op| matches!(op, PdfDrawOp::SetClip(Some(r)) if (r[3] - 50.0).abs() < 0.1)));
        // Tighter 2-subpath clip preserved across enclosing `0 0 200 200 re W n` and painted by `/Sh1 sh`!
        assert!(ops
            .iter()
            .any(|op| matches!(op, PdfDrawOp::CompoundPath { subpaths, fill: Some(_), .. } if subpaths.len() == 2)));
    }
}
