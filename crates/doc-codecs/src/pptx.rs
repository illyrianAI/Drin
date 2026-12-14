//! Pure-Rust OOXML PowerPoint (`.pptx`) presentation decoder (zero external crates, zero unsafe).
//!
//! Extracts slide dimensions, slide backgrounds, positioned text shapes (paragraphs, runs, bullets,
//! alignment, colors, font sizes), embedded images, tables, and speaker notes from `.pptx` ZIP
//! containers with strict bomb bounds.

use super::{
    rich::{
        guess_mime, parse_hex_color, runs_plain_text, MediaAsset, RichRun, RichTableCell, RunStyle, TextAlign,
        MAX_MEDIA_ASSETS, MAX_SINGLE_MEDIA_BYTES, MAX_TOTAL_MEDIA_BYTES,
    },
    xml::{self, Event},
    zip_io::ZipReader,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub const MAX_SLIDES: usize = 512;
const EMU_PER_PT: f32 = 12_700.0;
const DEFAULT_SLIDE_W_PT: f32 = 720.0;
const DEFAULT_SLIDE_H_PT: f32 = 405.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideRect {
    pub x_pt: f32,
    pub y_pt: f32,
    pub w_pt: f32,
    pub h_pt: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SlideParagraph {
    pub runs: Vec<RichRun>,
    pub align: TextAlign,
    pub bullet: bool,
    pub level: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SlideItem {
    TextBox { rect: Option<SlideRect>, paragraphs: Vec<SlideParagraph>, fill: Option<[u8; 3]>, is_title: bool },
    Image { rect: Option<SlideRect>, media_id: String, alt: String },
    Table { rect: Option<SlideRect>, rows: Vec<Vec<RichTableCell>> },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Slide {
    pub index: usize,
    pub title: String,
    pub background: Option<[u8; 3]>,
    pub items: Vec<SlideItem>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Presentation {
    pub title: Option<String>,
    pub slide_w_pt: f32,
    pub slide_h_pt: f32,
    pub slides: Vec<Slide>,
    pub media: Vec<MediaAsset>,
    pub warnings: Vec<String>,
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            title: None,
            slide_w_pt: DEFAULT_SLIDE_W_PT,
            slide_h_pt: DEFAULT_SLIDE_H_PT,
            slides: Vec::new(),
            media: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

impl Presentation {
    pub fn memory_bytes(&self) -> usize {
        self.memory_bytes_with(&mut HashSet::new())
    }

    pub fn memory_bytes_with(&self, seen: &mut HashSet<usize>) -> usize {
        let mut total = std::mem::size_of::<Self>() + self.title.as_ref().map_or(0, String::capacity);
        for s in &self.slides {
            total += std::mem::size_of::<Slide>() + s.title.capacity() + s.notes.capacity();
            for item in &s.items {
                total += std::mem::size_of::<SlideItem>();
                match item {
                    SlideItem::TextBox { paragraphs, .. } => {
                        for p in paragraphs {
                            total += std::mem::size_of::<SlideParagraph>();
                            for r in &p.runs {
                                total += std::mem::size_of::<RichRun>() + r.text.capacity();
                            }
                        }
                    }
                    SlideItem::Image { media_id, alt, .. } => {
                        total += media_id.capacity() + alt.capacity();
                    }
                    SlideItem::Table { rows, .. } => {
                        for row in rows {
                            for cell in row {
                                total += std::mem::size_of::<RichTableCell>();
                                for r in &cell.runs {
                                    total += std::mem::size_of::<RichRun>() + r.text.capacity();
                                }
                            }
                        }
                    }
                }
            }
        }
        for m in &self.media {
            let ptr = Arc::as_ptr(&m.bytes) as usize;
            if seen.insert(ptr) {
                total += m.id.capacity() + m.mime.capacity() + m.bytes.capacity();
            }
        }
        total
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        if let Some(title) = &self.title {
            if !title.trim().is_empty() {
                out.push_str("# ");
                out.push_str(title.trim());
                out.push_str("\n\n");
            }
        }
        for (i, slide) in self.slides.iter().enumerate() {
            if i > 0 {
                out.push_str("\n---\n\n");
            }
            if slide.title.is_empty() {
                out.push_str(&format!("## Slide {}\n\n", slide.index + 1));
            } else {
                out.push_str(&format!("## Slide {}: {}\n\n", slide.index + 1, slide.title));
            }
            for item in &slide.items {
                match item {
                    SlideItem::TextBox { paragraphs, is_title, .. } => {
                        for p in paragraphs {
                            let line = runs_plain_text(&p.runs);
                            let trimmed = line.trim();
                            if trimmed.is_empty() || (*is_title && trimmed == slide.title) {
                                continue;
                            }
                            if p.bullet {
                                for _ in 0..p.level.min(4) {
                                    out.push_str("  ");
                                }
                                out.push_str("- ");
                                out.push_str(trimmed);
                                out.push('\n');
                            } else {
                                out.push_str(trimmed);
                                out.push_str("\n\n");
                            }
                        }
                    }
                    SlideItem::Image { media_id, alt, .. } => {
                        let label = if alt.trim().is_empty() { media_id.as_str() } else { alt.trim() };
                        out.push_str(&format!("![{label}]({media_id})\n\n"));
                    }
                    SlideItem::Table { rows, .. } => {
                        for (r_i, row) in rows.iter().enumerate() {
                            out.push('|');
                            for cell in row {
                                out.push(' ');
                                out.push_str(&cell.plain_text().replace('|', "\\|").replace('\n', " "));
                                out.push_str(" |");
                            }
                            out.push('\n');
                            if r_i == 0 {
                                out.push('|');
                                for _ in row {
                                    out.push_str(" --- |");
                                }
                                out.push('\n');
                            }
                        }
                        out.push('\n');
                    }
                }
            }
            if !slide.notes.trim().is_empty() {
                out.push_str("> **Notes:** ");
                out.push_str(&slide.notes.trim().replace('\n', "\n> "));
                out.push_str("\n\n");
            }
        }
        out
    }
}

pub fn decode(bytes: &[u8]) -> Result<crate::CodecDecoded, String> {
    let pres = decode_presentation(bytes)?;
    let warnings = pres.warnings.clone();
    Ok(crate::CodecDecoded { text: pres.to_markdown(), title: pres.title, lossy: true, warnings })
}

pub fn decode_presentation(bytes: &[u8]) -> Result<Presentation, String> {
    let mut zip = ZipReader::parse(bytes)?;
    let mut warnings: Vec<String> = Vec::new();

    let title =
        zip.read_entry("docProps/core.xml")?.and_then(|b| std::str::from_utf8(&b).ok().and_then(extract_core_title));

    let pres_rels = match zip.read_entry("ppt/_rels/presentation.xml.rels")? {
        Some(b) => parse_rels(std::str::from_utf8(&b).unwrap_or(""), "ppt/"),
        None => HashMap::new(),
    };

    let (slide_w_pt, slide_h_pt, mut slide_paths) = match zip.read_entry("ppt/presentation.xml")? {
        Some(b) => {
            let xml_s = std::str::from_utf8(&b).map_err(|_| String::from("ppt/presentation.xml is not valid UTF-8"))?;
            parse_presentation_xml(xml_s, &pres_rels)
        }
        None => return Err(String::from("not a valid PPTX file (missing ppt/presentation.xml)")),
    };

    if slide_paths.is_empty() {
        slide_paths = discover_slide_paths(&zip);
    }
    if slide_paths.len() > MAX_SLIDES {
        slide_paths.truncate(MAX_SLIDES);
        warnings.push(format!("Presentation truncated to {MAX_SLIDES} slides"));
    }

    // Parse presentation theme color scheme (`ppt/theme/theme1.xml`) and master `<p:clrMap>` + `<p:bg>`.
    let theme_colors = parse_theme_colors(&mut zip);
    let master_bg = discover_master_background(&mut zip, &theme_colors);

    let mut slides = Vec::with_capacity(slide_paths.len());
    let mut referenced_media: Vec<String> = Vec::new();

    for (idx, slide_path) in slide_paths.iter().enumerate() {
        let Some(slide_bytes) = zip.read_entry(slide_path)? else {
            continue;
        };
        let Ok(slide_xml) = std::str::from_utf8(&slide_bytes) else {
            continue;
        };
        let rels_path = slide_rels_path(slide_path);
        let rels = match zip.read_entry(&rels_path)? {
            Some(b) => parse_rels(std::str::from_utf8(&b).unwrap_or(""), parent_dir(slide_path)),
            None => HashMap::new(),
        };
        let mut slide = parse_slide_xml(idx, slide_xml, &rels, &theme_colors, &mut referenced_media);
        if slide.background.is_none() {
            if let Some(layout_path) = rels.values().find(|t| t.contains("slideLayouts/")) {
                if let Ok(Some(lb)) = zip.read_entry(layout_path) {
                    if let Ok(lxml) = std::str::from_utf8(&lb) {
                        slide.background = extract_bg_color(lxml, &theme_colors);
                    }
                }
            }
            if slide.background.is_none() {
                slide.background = master_bg;
            }
        }

        // Load speaker notes if linked from this slide's rels.
        if let Some(notes_path) = rels.values().find(|t| t.contains("notesSlides/")) {
            if let Ok(Some(nb)) = zip.read_entry(notes_path) {
                if let Ok(nxml) = std::str::from_utf8(&nb) {
                    slide.notes = extract_notes_text(nxml);
                }
            }
        }
        slides.push(slide);
    }

    // Load referenced media payloads within bomb bounds without aborting on one oversized asset.
    let mut media = Vec::new();
    let mut loaded: HashSet<String> = HashSet::new();
    let mut total_media = 0usize;
    for path in referenced_media {
        if !loaded.insert(path.clone()) {
            continue;
        }
        if media.len() >= MAX_MEDIA_ASSETS {
            let w = format!("Presentation media capped at {MAX_MEDIA_ASSETS} images");
            if !warnings.contains(&w) {
                warnings.push(w);
            }
            break;
        }
        match zip.read_media_entry(&path, MAX_SINGLE_MEDIA_BYTES) {
            Ok(Some(data)) => {
                if total_media.saturating_add(data.len()) > MAX_TOTAL_MEDIA_BYTES {
                    let w = format!("Presentation media exceeds {} MiB budget", MAX_TOTAL_MEDIA_BYTES / (1024 * 1024));
                    if !warnings.contains(&w) {
                        warnings.push(w);
                    }
                    break;
                }
                let mime = guess_mime(&path, &data);
                if mime.starts_with("image/") {
                    total_media += data.len();
                    media.push(MediaAsset { id: path, mime, bytes: data.into() });
                }
            }
            Ok(None) => {}
            Err(_) => {
                let w = format!("Skipped oversized image ({path})");
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
            }
        }
    }

    Ok(Presentation { title, slide_w_pt, slide_h_pt, slides, media, warnings })
}

fn parse_theme_colors(zip: &mut ZipReader<'_>) -> HashMap<String, [u8; 3]> {
    let mut map: HashMap<String, [u8; 3]> = HashMap::new();
    let theme_path =
        zip.entry_names().find(|n| n.starts_with("ppt/theme/theme") && n.ends_with(".xml")).map(str::to_owned);
    if let Some(path) = theme_path {
        if let Ok(Some(bytes)) = zip.read_entry(&path) {
            if let Ok(xml_str) = std::str::from_utf8(&bytes) {
                let mut in_scheme = false;
                let mut cur_slot: Option<String> = None;
                for ev in xml::tokenize(xml_str) {
                    match ev {
                        Event::Start { name: "a:clrScheme", empty: false, .. } => in_scheme = true,
                        Event::Start { name, attrs, empty } if in_scheme => {
                            if let Some(slot) = cur_slot.as_deref() {
                                let hex = match name {
                                    "a:srgbClr" => xml::attr(&attrs, "val"),
                                    "a:sysClr" => xml::attr(&attrs, "lastClr"),
                                    _ => None,
                                };
                                if let Some(rgb) = hex.and_then(parse_hex_color) {
                                    map.entry(slot.to_owned()).or_insert(rgb);
                                }
                            } else if !empty && name.starts_with("a:") {
                                cur_slot = Some(name.trim_start_matches("a:").to_owned());
                            }
                        }
                        Event::End("a:clrScheme") => {
                            in_scheme = false;
                            cur_slot = None;
                        }
                        Event::End(name) if in_scheme && cur_slot.as_deref() == Some(name.trim_start_matches("a:")) => {
                            cur_slot = None;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    // Apply `<p:clrMap bg1="dk1" tx1="lt1" .../>` from slideMaster1 so `bg1`/`tx1` resolve properly.
    let master_path = zip
        .entry_names()
        .find(|n| n.starts_with("ppt/slideMasters/slideMaster") && n.ends_with(".xml"))
        .map(str::to_owned);
    if let Some(mp) = master_path {
        if let Ok(Some(bytes)) = zip.read_entry(&mp) {
            if let Ok(xml_str) = std::str::from_utf8(&bytes) {
                for ev in xml::tokenize(xml_str) {
                    if let Event::Start { name: "p:clrMap", attrs, .. } = ev {
                        for (k, v) in &attrs {
                            if let Some(&rgb) = map.get(v.as_str()) {
                                map.insert((*k).to_owned(), rgb);
                            }
                        }
                        break;
                    }
                }
            }
        }
    }
    map
}

fn extract_bg_color(xml_str: &str, theme: &HashMap<String, [u8; 3]>) -> Option<[u8; 3]> {
    let mut in_bg = false;
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name: "p:bg", empty: false, .. } => in_bg = true,
            Event::Start { name: "a:srgbClr", attrs, .. } if in_bg => {
                if let Some(rgb) = xml::attr(&attrs, "val").and_then(parse_hex_color) {
                    return Some(rgb);
                }
            }
            Event::Start { name: "a:schemeClr", attrs, .. } if in_bg => {
                if let Some(rgb) = xml::attr(&attrs, "val").and_then(|k| theme.get(k).copied()) {
                    return Some(rgb);
                }
            }
            Event::End("p:bg") => in_bg = false,
            _ => {}
        }
    }
    None
}

fn discover_master_background(zip: &mut ZipReader<'_>, theme: &HashMap<String, [u8; 3]>) -> Option<[u8; 3]> {
    let masters: Vec<String> = zip
        .entry_names()
        .filter(|n| n.starts_with("ppt/slideMasters/slideMaster") && n.ends_with(".xml"))
        .map(str::to_owned)
        .collect();
    for m in masters {
        if let Ok(Some(bytes)) = zip.read_entry(&m) {
            if let Ok(s) = std::str::from_utf8(&bytes) {
                if let Some(bg) = extract_bg_color(s, theme) {
                    return Some(bg);
                }
            }
        }
    }
    None
}

fn extract_core_title(xml_str: &str) -> Option<String> {
    let mut in_title = false;
    let mut out = String::new();
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name: "dc:title", empty: false, .. } => in_title = true,
            Event::Text(t) if in_title => out.push_str(&t),
            Event::End("dc:title") if in_title => {
                let trimmed = out.trim();
                return (!trimmed.is_empty()).then(|| trimmed.to_owned());
            }
            _ => {}
        }
    }
    None
}

fn parse_rels(xml_str: &str, base_dir: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for ev in xml::tokenize(xml_str) {
        if let Event::Start { name: "Relationship", attrs, .. } = ev {
            if let (Some(id), Some(target)) = (xml::attr(&attrs, "Id"), xml::attr(&attrs, "Target")) {
                if xml::attr(&attrs, "TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("External")) {
                    continue;
                }
                map.insert(id.to_owned(), resolve_rel_path(base_dir, target));
            }
        }
    }
    map
}

fn parent_dir(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..=i])
}

fn slide_rels_path(slide_path: &str) -> String {
    match slide_path.rfind('/') {
        Some(i) => format!("{}_rels/{}.rels", &slide_path[..=i], &slide_path[i + 1..]),
        None => format!("_rels/{slide_path}.rels"),
    }
}

fn resolve_rel_path(base_dir: &str, target: &str) -> String {
    let cleaned = target.trim().replace('\\', "/");
    if let Some(abs) = cleaned.strip_prefix('/') {
        return abs.to_owned();
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in cleaned.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn parse_presentation_xml(xml_str: &str, rels: &HashMap<String, String>) -> (f32, f32, Vec<String>) {
    let mut w_pt = DEFAULT_SLIDE_W_PT;
    let mut h_pt = DEFAULT_SLIDE_H_PT;
    let mut slides = Vec::new();
    for ev in xml::tokenize(xml_str) {
        if let Event::Start { name, attrs, .. } = ev {
            match name {
                "p:sldSz" => {
                    if let Some(cx) = xml::attr(&attrs, "cx").and_then(|v| v.parse::<f32>().ok()) {
                        let w = (cx / EMU_PER_PT).clamp(200.0, 2400.0);
                        if w.is_finite() {
                            w_pt = w;
                        }
                    }
                    if let Some(cy) = xml::attr(&attrs, "cy").and_then(|v| v.parse::<f32>().ok()) {
                        let h = (cy / EMU_PER_PT).clamp(150.0, 1800.0);
                        if h.is_finite() {
                            h_pt = h;
                        }
                    }
                }
                "p:sldId" => {
                    if let Some(rid) = xml::attr(&attrs, "r:id").or_else(|| xml::attr(&attrs, "id")) {
                        if let Some(target) = rels.get(rid) {
                            slides.push(target.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (w_pt, h_pt, slides)
}

fn discover_slide_paths(zip: &ZipReader<'_>) -> Vec<String> {
    let mut found: Vec<(usize, String)> = zip
        .entry_names()
        .filter_map(|n| {
            let rest = n.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
            let num = rest.parse::<usize>().ok()?;
            Some((num, n.to_owned()))
        })
        .collect();
    found.sort_by_key(|(n, _)| *n);
    found.into_iter().map(|(_, p)| p).collect()
}

#[derive(Default)]
struct XfrmState {
    x_pt: Option<f32>,
    y_pt: Option<f32>,
    w_pt: Option<f32>,
    h_pt: Option<f32>,
}

impl XfrmState {
    fn to_rect(&self) -> Option<SlideRect> {
        let (x, y, w, h) = (self.x_pt?, self.y_pt?, self.w_pt?, self.h_pt?);
        if w > 1.0 && h > 1.0 {
            Some(SlideRect { x_pt: x, y_pt: y, w_pt: w, h_pt: h })
        } else {
            None
        }
    }
}

#[derive(Default)]
struct ShapeState {
    xfrm: XfrmState,
    in_xfrm: bool,
    in_sp_pr: bool,
    in_solid_fill: bool,
    fill: Option<[u8; 3]>,
    is_title: bool,
    is_body: bool,
    in_tx_body: bool,
    paragraphs: Vec<SlideParagraph>,
    cur_para: Option<SlideParagraph>,
    in_r: bool,
    in_r_pr: bool,
    in_r_solid_fill: bool,
    in_t: bool,
    cur_run_style: RunStyle,
    cur_run_text: String,
    alt: String,
    embed_rid: Option<String>,
}

#[derive(Default)]
struct PptTableState {
    xfrm: XfrmState,
    in_xfrm: bool,
    rows: Vec<Vec<RichTableCell>>,
    cur_row: Vec<RichTableCell>,
    in_cell: bool,
    cell_runs: Vec<RichRun>,
    cell_colspan: u16,
    in_r: bool,
    in_r_pr: bool,
    in_t: bool,
    cur_style: RunStyle,
    cur_text: String,
}

fn parse_slide_xml(
    index: usize,
    xml_str: &str,
    rels: &HashMap<String, String>,
    theme: &HashMap<String, [u8; 3]>,
    referenced_media: &mut Vec<String>,
) -> Slide {
    let mut background: Option<[u8; 3]> = None;
    let mut items: Vec<SlideItem> = Vec::new();
    let mut title = String::new();

    let mut in_bg = false;
    let mut shape_kind: Option<u8> = None; // 1 = p:sp, 2 = p:pic
    let mut shape = ShapeState::default();
    let mut in_graphic_frame = false;
    let mut tbl = PptTableState::default();
    let mut in_tbl = false;

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "p:bg" if !empty => in_bg = true,
                "a:srgbClr" if in_bg && background.is_none() => {
                    if let Some(hex) = xml::attr(&attrs, "val") {
                        background = parse_hex_color(hex);
                    }
                }
                "a:schemeClr" if in_bg && background.is_none() => {
                    if let Some(k) = xml::attr(&attrs, "val") {
                        background = theme.get(k).copied();
                    }
                }
                "p:sp" if !empty && shape_kind.is_none() && !in_graphic_frame => {
                    shape_kind = Some(1);
                    shape = ShapeState::default();
                }
                "p:pic" if !empty && shape_kind.is_none() && !in_graphic_frame => {
                    shape_kind = Some(2);
                    shape = ShapeState::default();
                }
                "p:graphicFrame" if !empty && shape_kind.is_none() => {
                    in_graphic_frame = true;
                    tbl = PptTableState::default();
                    in_tbl = false;
                }
                "p:xfrm" | "a:xfrm" if !empty => {
                    if in_graphic_frame && !in_tbl {
                        tbl.in_xfrm = true;
                    } else if shape_kind.is_some() && !shape.in_tx_body {
                        shape.in_xfrm = true;
                    }
                }
                "a:off" => {
                    let x = xml::attr(&attrs, "x").and_then(|v| v.parse::<f32>().ok()).map(|v| v / EMU_PER_PT);
                    let y = xml::attr(&attrs, "y").and_then(|v| v.parse::<f32>().ok()).map(|v| v / EMU_PER_PT);
                    if in_graphic_frame && tbl.in_xfrm {
                        tbl.xfrm.x_pt = x;
                        tbl.xfrm.y_pt = y;
                    } else if shape_kind.is_some() && shape.in_xfrm {
                        shape.xfrm.x_pt = x;
                        shape.xfrm.y_pt = y;
                    }
                }
                "a:ext" => {
                    let cx = xml::attr(&attrs, "cx").and_then(|v| v.parse::<f32>().ok()).map(|v| v / EMU_PER_PT);
                    let cy = xml::attr(&attrs, "cy").and_then(|v| v.parse::<f32>().ok()).map(|v| v / EMU_PER_PT);
                    if in_graphic_frame && tbl.in_xfrm {
                        tbl.xfrm.w_pt = cx;
                        tbl.xfrm.h_pt = cy;
                    } else if shape_kind.is_some() && shape.in_xfrm {
                        shape.xfrm.w_pt = cx;
                        shape.xfrm.h_pt = cy;
                    }
                }
                // Graphic frame tables
                "a:tbl" if in_graphic_frame && !empty => in_tbl = true,
                "a:tr" if in_tbl && !empty => tbl.cur_row.clear(),
                "a:tc" if in_tbl && !empty => {
                    tbl.in_cell = true;
                    tbl.cell_runs.clear();
                    tbl.cell_colspan =
                        xml::attr(&attrs, "gridSpan").and_then(|v| v.parse::<u16>().ok()).unwrap_or(1).clamp(1, 32);
                }
                "a:r" if in_tbl && tbl.in_cell && !empty => {
                    tbl.in_r = true;
                    tbl.cur_style = RunStyle::default();
                    tbl.cur_text.clear();
                }
                "a:rPr" if in_tbl && tbl.in_r => {
                    apply_a_rpr(&attrs, &mut tbl.cur_style);
                    if !empty {
                        tbl.in_r_pr = true;
                    }
                }
                "a:t" if in_tbl && tbl.in_r && !empty => tbl.in_t = true,
                "a:br" if in_tbl && tbl.in_cell => tbl.cell_runs.push(RichRun::plain("\n")),

                // Shapes & pictures
                "p:cNvPr" if shape_kind.is_some() => {
                    let descr = xml::attr(&attrs, "descr").filter(|s| !s.trim().is_empty());
                    let nm = xml::attr(&attrs, "name").filter(|s| !s.trim().is_empty());
                    if let Some(a) = descr.or(nm) {
                        shape.alt = a.to_owned();
                    }
                }
                "p:ph" if shape_kind == Some(1) => match xml::attr(&attrs, "type") {
                    Some("title" | "ctrTitle") => shape.is_title = true,
                    Some("body" | "subTitle") | None => shape.is_body = true,
                    _ => {}
                },
                "a:blip" if shape_kind == Some(2) => {
                    if let Some(rid) = xml::attr(&attrs, "r:embed").or_else(|| xml::attr(&attrs, "r:link")) {
                        shape.embed_rid = Some(rid.to_owned());
                    }
                }
                "p:spPr" if shape_kind.is_some() && !empty => shape.in_sp_pr = true,
                "a:solidFill" if shape.in_sp_pr && !shape.in_tx_body && !empty => shape.in_solid_fill = true,
                "a:srgbClr" if shape.in_solid_fill && !shape.in_tx_body => {
                    if let Some(hex) = xml::attr(&attrs, "val") {
                        shape.fill = parse_hex_color(hex);
                    }
                }
                "a:schemeClr" if shape.in_solid_fill && !shape.in_tx_body => {
                    if let Some(k) = xml::attr(&attrs, "val") {
                        shape.fill = theme.get(k).copied();
                    }
                }
                "p:txBody" if shape_kind == Some(1) && !empty => shape.in_tx_body = true,
                "a:p" if shape.in_tx_body && !empty => {
                    shape.cur_para = Some(SlideParagraph {
                        runs: Vec::new(),
                        align: if shape.is_title { TextAlign::Center } else { TextAlign::Left },
                        bullet: false,
                        level: 0,
                    });
                }
                "a:pPr" if shape.in_tx_body => {
                    if let Some(p) = shape.cur_para.as_mut() {
                        if let Some(algn) = xml::attr(&attrs, "algn") {
                            p.align = match algn {
                                "ctr" => TextAlign::Center,
                                "r" => TextAlign::Right,
                                "just" => TextAlign::Justify,
                                _ => TextAlign::Left,
                            };
                        }
                        if let Some(lvl) = xml::attr(&attrs, "lvl").and_then(|v| v.parse::<u8>().ok()) {
                            p.level = lvl.min(5);
                            if lvl > 0 {
                                p.bullet = true;
                            }
                        }
                    }
                }
                "a:buChar" | "a:buAutoNum" if shape.in_tx_body => {
                    if let Some(p) = shape.cur_para.as_mut() {
                        p.bullet = true;
                    }
                }
                "a:buNone" if shape.in_tx_body => {
                    if let Some(p) = shape.cur_para.as_mut() {
                        p.bullet = false;
                    }
                }
                "a:r" if shape.in_tx_body && !empty => {
                    shape.in_r = true;
                    shape.cur_run_style = RunStyle::default();
                    shape.cur_run_text.clear();
                }
                "a:rPr" if shape.in_tx_body && shape.in_r => {
                    apply_a_rpr(&attrs, &mut shape.cur_run_style);
                    if !empty {
                        shape.in_r_pr = true;
                    }
                }
                "a:solidFill" if shape.in_r_pr && !empty => shape.in_r_solid_fill = true,
                "a:srgbClr" if shape.in_r_solid_fill => {
                    if let Some(hex) = xml::attr(&attrs, "val") {
                        shape.cur_run_style.color = parse_hex_color(hex);
                    }
                }
                "a:schemeClr" if shape.in_r_solid_fill => {
                    if let Some(k) = xml::attr(&attrs, "val") {
                        shape.cur_run_style.color = theme.get(k).copied();
                    }
                }
                "a:t" if shape.in_tx_body && shape.in_r && !empty => shape.in_t = true,
                "a:br" if shape.in_tx_body => {
                    if let Some(p) = shape.cur_para.as_mut() {
                        p.runs.push(RichRun::plain("\n"));
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if in_tbl && tbl.in_t {
                    tbl.cur_text.push_str(&t);
                } else if shape.in_tx_body && shape.in_t {
                    shape.cur_run_text.push_str(&t);
                }
            }
            Event::End(name) => match name {
                "p:bg" => in_bg = false,
                "p:xfrm" | "a:xfrm" => {
                    tbl.in_xfrm = false;
                    shape.in_xfrm = false;
                }
                "a:t" => {
                    tbl.in_t = false;
                    shape.in_t = false;
                }
                "a:solidFill" => {
                    shape.in_solid_fill = false;
                    shape.in_r_solid_fill = false;
                }
                "a:rPr" => {
                    tbl.in_r_pr = false;
                    shape.in_r_pr = false;
                    shape.in_r_solid_fill = false;
                }
                "a:r" => {
                    if in_tbl && tbl.in_r {
                        tbl.in_r = false;
                        if !tbl.cur_text.is_empty() {
                            tbl.cell_runs.push(RichRun {
                                text: std::mem::take(&mut tbl.cur_text),
                                style: tbl.cur_style.clone(),
                                link: None,
                            });
                        }
                    } else if shape.in_tx_body && shape.in_r {
                        shape.in_r = false;
                        if !shape.cur_run_text.is_empty() {
                            if let Some(p) = shape.cur_para.as_mut() {
                                p.runs.push(RichRun {
                                    text: std::mem::take(&mut shape.cur_run_text),
                                    style: shape.cur_run_style.clone(),
                                    link: None,
                                });
                            }
                        }
                    }
                }
                "a:p" if shape.in_tx_body => {
                    if let Some(p) = shape.cur_para.take() {
                        if !p.runs.is_empty() {
                            shape.paragraphs.push(p);
                        }
                    }
                }
                "p:txBody" => shape.in_tx_body = false,
                "p:spPr" => {
                    shape.in_sp_pr = false;
                    shape.in_solid_fill = false;
                }
                "a:tc" if in_tbl && tbl.in_cell => {
                    tbl.in_cell = false;
                    let runs = std::mem::take(&mut tbl.cell_runs);
                    tbl.cur_row.push(RichTableCell {
                        runs: if runs.is_empty() { vec![RichRun::plain("")] } else { runs },
                        colspan: tbl.cell_colspan,
                        rowspan: 1,
                        header: tbl.rows.is_empty(),
                        align: TextAlign::Left,
                    });
                }
                "a:tr" if in_tbl => {
                    if !tbl.cur_row.is_empty() {
                        tbl.rows.push(std::mem::take(&mut tbl.cur_row));
                    }
                }
                "a:tbl" if in_tbl => in_tbl = false,
                "p:graphicFrame" if in_graphic_frame => {
                    in_graphic_frame = false;
                    if !tbl.rows.is_empty() {
                        items.push(SlideItem::Table { rect: tbl.xfrm.to_rect(), rows: std::mem::take(&mut tbl.rows) });
                    }
                }
                "p:sp" if shape_kind == Some(1) => {
                    shape_kind = None;
                    if !shape.paragraphs.is_empty() {
                        if shape.is_title && title.is_empty() {
                            title = shape
                                .paragraphs
                                .iter()
                                .map(|p| runs_plain_text(&p.runs))
                                .collect::<Vec<_>>()
                                .join(" ")
                                .trim()
                                .to_owned();
                        }
                        items.push(SlideItem::TextBox {
                            rect: shape.xfrm.to_rect(),
                            paragraphs: std::mem::take(&mut shape.paragraphs),
                            fill: shape.fill,
                            is_title: shape.is_title,
                        });
                    }
                }
                "p:pic" if shape_kind == Some(2) => {
                    shape_kind = None;
                    if let Some(rid) = shape.embed_rid.take() {
                        if let Some(target) = rels.get(&rid) {
                            referenced_media.push(target.clone());
                            items.push(SlideItem::Image {
                                rect: shape.xfrm.to_rect(),
                                media_id: target.clone(),
                                alt: std::mem::take(&mut shape.alt),
                            });
                        }
                    }
                }
                _ => {}
            },
        }
    }

    if title.is_empty() {
        for item in &items {
            if let SlideItem::TextBox { paragraphs, .. } = item {
                if let Some(first) = paragraphs.first() {
                    let s = runs_plain_text(&first.runs);
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        title = trimmed.chars().take(80).collect();
                        break;
                    }
                }
            }
        }
    }

    Slide { index, title, background, items, notes: String::new() }
}

fn apply_a_rpr(attrs: &[(&str, String)], style: &mut RunStyle) {
    if let Some(b) = xml::attr(attrs, "b") {
        style.bold = b == "1" || b.eq_ignore_ascii_case("true");
    }
    if let Some(i) = xml::attr(attrs, "i") {
        style.italic = i == "1" || i.eq_ignore_ascii_case("true");
    }
    if let Some(u) = xml::attr(attrs, "u") {
        style.underline = !u.eq_ignore_ascii_case("none");
    }
    if let Some(strike) = xml::attr(attrs, "strike") {
        style.strike = !strike.eq_ignore_ascii_case("noStrike");
    }
    if let Some(sz) = xml::attr(attrs, "sz").and_then(|v| v.parse::<u32>().ok()) {
        // DrawingML font size is in hundredths of a point (e.g. 1800 = 18 pt).
        let pt = (sz / 100).clamp(6, 72) as u16;
        style.font_size_pt = Some(pt);
    }
}

fn extract_notes_text(xml_str: &str) -> String {
    let mut in_body = false;
    let mut in_t = false;
    let mut in_p = false;
    let mut is_sld_num = false;
    let mut out = String::new();
    let mut cur = String::new();

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "p:ph" => {
                    is_sld_num = xml::attr(&attrs, "type") == Some("sldNum");
                }
                "p:txBody" if !empty && !is_sld_num => in_body = true,
                "a:p" if in_body && !empty => {
                    in_p = true;
                    cur.clear();
                }
                "a:t" if in_p && !empty => in_t = true,
                _ => {}
            },
            Event::Text(t) if in_t => cur.push_str(&t),
            Event::End(name) => match name {
                "a:t" => in_t = false,
                "a:p" if in_p => {
                    in_p = false;
                    let trimmed = cur.trim();
                    if !trimmed.is_empty() {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(trimmed);
                    }
                }
                "p:txBody" => in_body = false,
                "p:sp" => {
                    in_body = false;
                    is_sld_num = false;
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip_io::ZipWriter;

    fn sample_pptx() -> Vec<u8> {
        let mut z = ZipWriter::new();
        z.add_deflated(
            "docProps/core.xml",
            br#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Hemostasis Deck</dc:title></cp:coreProperties>"#,
        );
        z.add_deflated(
            "ppt/presentation.xml",
            br#"<?xml version="1.0"?><p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#,
        );
        z.add_deflated(
            "ppt/_rels/presentation.xml.rels",
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/></Relationships>"#,
        );
        z.add_deflated(
            "ppt/slides/slide1.xml",
            br#"<?xml version="1.0"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val="F8FAFC"/></a:solidFill></p:bgPr></p:bg><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274638"/><a:ext cx="8229600" cy="1143000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:rPr b="1" sz="3200"/><a:t>Overview</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="Content"/><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="1600200"/><a:ext cx="8229600" cy="4525963"/></a:xfrm></p:spPr><p:txBody><a:p><a:pPr lvl="0"><a:buChar char="*"/></a:pPr><a:r><a:rPr sz="1800"/><a:t>First key point</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#,
        );
        z.add_deflated(
            "ppt/slides/_rels/slide1.xml.rels",
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#,
        );
        z.add_deflated(
            "ppt/notesSlides/notesSlide1.xml",
            br#"<?xml version="1.0"?><p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Speaker note line</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#,
        );
        z.finish()
    }

    #[test]
    fn decodes_slides_dimensions_background_bullets_and_notes() {
        let pres = decode_presentation(&sample_pptx()).unwrap();
        assert_eq!(pres.title.as_deref(), Some("Hemostasis Deck"));
        assert!((pres.slide_w_pt - 960.0).abs() < 1.0);
        assert!((pres.slide_h_pt - 540.0).abs() < 1.0);
        assert_eq!(pres.slides.len(), 1);
        let s = &pres.slides[0];
        assert_eq!(s.title, "Overview");
        assert_eq!(s.background, Some([0xF8, 0xFA, 0xFC]));
        assert_eq!(s.notes, "Speaker note line");
        assert_eq!(s.items.len(), 2);
        let md = pres.to_markdown();
        assert!(md.contains("Hemostasis Deck"));
        assert!(md.contains("- First key point"));
        assert!(md.contains("Speaker note line"));
    }
}
