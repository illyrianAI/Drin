//! Rich OOXML Word (`.docx`) decoder and media/style-preserving encoder over `RichDoc`.

use super::{
    rich::{
        format_hex_color, guess_mime, mime_extension, parse_hex_color, runs_plain_text, RichBlock, RichDoc, RichImage,
        RichListItem, RichRun, RichTableCell, RunStyle, TextAlign,
    },
    xml::{self, Event},
    zip_io::{self, ZipReader, ZipWriter},
};
use crate::docx::{
    build_styles_xml, extract_document_envelope, heading_from_name, is_mono_font, max_numeric_rid, parse_rels,
};
use std::collections::{HashMap, HashSet};

const EMU_PER_PT: u64 = 12_700;

pub fn decode_rich(bytes: &[u8]) -> Result<RichDoc, String> {
    let mut zip = ZipReader::parse(bytes)?;
    let mut title = None;
    let mut created_by_drin = false;
    let mut has_comments = false;
    let mut header_paths = Vec::new();
    let mut footer_paths = Vec::new();

    for name in zip.entry_names() {
        if name == "word/comments.xml" {
            has_comments = true;
        } else if name.starts_with("word/header") && name.ends_with(".xml") {
            header_paths.push(name.to_owned());
        } else if name.starts_with("word/footer") && name.ends_with(".xml") {
            footer_paths.push(name.to_owned());
        }
    }
    header_paths.sort();
    footer_paths.sort();

    if let Some(core_bytes) = zip.read_entry("docProps/core.xml")? {
        if let Ok(core_xml) = std::str::from_utf8(&core_bytes) {
            if core_xml.contains("Drin Office Extension") {
                created_by_drin = true;
            }
            title = extract_xml_tag_text(core_xml, "dc:title");
        }
    }

    let rels = match zip.read_entry("word/_rels/document.xml.rels")? {
        Some(b) => parse_rels(std::str::from_utf8(&b).unwrap_or("")),
        None => HashMap::new(),
    };
    let styles = match zip.read_entry("word/styles.xml")? {
        Some(b) => parse_styles(std::str::from_utf8(&b).unwrap_or("")),
        None => HashMap::new(),
    };
    let numbering = match zip.read_entry("word/numbering.xml")? {
        Some(b) => parse_numbering(std::str::from_utf8(&b).unwrap_or("")),
        None => HashMap::new(),
    };

    let doc_bytes = zip
        .read_entry("word/document.xml")?
        .ok_or_else(|| String::from("not a valid DOCX file (missing word/document.xml)"))?;
    let doc_xml = std::str::from_utf8(&doc_bytes).map_err(|_| String::from("word/document.xml is not valid UTF-8"))?;

    let (blocks, referenced_media) = parse_document_xml(doc_xml, &rels, &styles, &numbering);

    let mut rich = RichDoc { title, blocks: blocks.into(), ..RichDoc::default() };

    // Load referenced media payloads into `rich.media` (bomb-bounded via RichDoc::add_media).
    // Skip individual oversized images with a deduplicated warning instead of aborting remaining media.
    let mut loaded_media: HashSet<String> = HashSet::new();
    for zip_path in referenced_media {
        if !loaded_media.insert(zip_path.clone()) {
            continue;
        }
        match zip.read_media_entry(&zip_path, crate::rich::MAX_SINGLE_MEDIA_BYTES) {
            Ok(Some(data)) => {
                let mime = guess_mime(&zip_path, &data);
                if let Err(w) = rich.add_media(zip_path, mime, data) {
                    if !rich.warnings.contains(&w) {
                        rich.warnings.push(w.clone());
                    }
                    if w.contains("budget") || w.contains("image limit") {
                        break;
                    }
                }
            }
            Ok(None) => {}
            Err(_) => {
                let w = format!("Skipped oversized image ({zip_path})");
                if !rich.warnings.contains(&w) {
                    rich.warnings.push(w);
                }
            }
        }
    }

    // Extract headers, footers, and footnotes as readable supplementary sections.
    for hp in header_paths {
        if let Ok(Some(b)) = zip.read_entry(&hp) {
            if let Ok(s) = std::str::from_utf8(&b) {
                let txt = extract_plain_paragraphs(s);
                if !txt.is_empty() {
                    rich.headers.push(txt);
                }
            }
        }
    }
    for fp in footer_paths {
        if let Ok(Some(b)) = zip.read_entry(&fp) {
            if let Ok(s) = std::str::from_utf8(&b) {
                let txt = extract_plain_paragraphs(s);
                if !txt.is_empty() {
                    rich.footers.push(txt);
                }
            }
        }
    }
    if let Ok(Some(b)) = zip.read_entry("word/footnotes.xml") {
        if let Ok(s) = std::str::from_utf8(&b) {
            rich.footnotes = extract_footnotes(s);
        }
    }

    if has_comments {
        rich.warnings.push("Document comments are preserved in archive on save".into());
    }
    rich.lossy = !created_by_drin && !rich.warnings.is_empty();
    Ok(rich)
}

#[derive(Default, Clone)]
struct StyleInfo {
    name: Option<String>,
    based_on: Option<String>,
    outline_lvl: Option<u8>,
    is_quote: bool,
    is_code: bool,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<[u8; 3]>,
}

#[derive(Default, Clone, Copy)]
struct ResolvedStyle {
    heading: Option<u8>,
    is_quote: bool,
    is_code: bool,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<[u8; 3]>,
}

fn parse_styles(xml_str: &str) -> HashMap<String, StyleInfo> {
    let mut map = HashMap::new();
    let mut cur_id: Option<String> = None;
    let mut cur = StyleInfo::default();
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "w:style" if !empty => {
                    cur_id = xml::attr(&attrs, "w:styleId").map(str::to_owned);
                    cur = StyleInfo::default();
                }
                "w:name" if cur_id.is_some() => {
                    if let Some(val) = xml::attr(&attrs, "w:val") {
                        cur.name = Some(val.to_owned());
                    }
                }
                "w:basedOn" if cur_id.is_some() => {
                    if let Some(val) = xml::attr(&attrs, "w:val") {
                        cur.based_on = Some(val.to_owned());
                    }
                }
                "w:outlineLvl" if cur_id.is_some() => {
                    if let Some(val) = xml::attr(&attrs, "w:val").and_then(|v| v.parse::<u8>().ok()) {
                        if val < 9 {
                            cur.outline_lvl = Some((val + 1).clamp(1, 6));
                        }
                    }
                }
                "w:b" if cur_id.is_some() => {
                    cur.bold = xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                }
                "w:i" if cur_id.is_some() => {
                    cur.italic = xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                }
                "w:u" if cur_id.is_some() => {
                    cur.underline = xml::attr(&attrs, "w:val") != Some("none");
                }
                "w:strike" if cur_id.is_some() => {
                    cur.strike = xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                }
                "w:color" if cur_id.is_some() => {
                    if let Some(val) = xml::attr(&attrs, "w:val") {
                        if !val.eq_ignore_ascii_case("auto") {
                            cur.color = parse_hex_color(val);
                        }
                    }
                }
                "w:rFonts" if cur_id.is_some() => {
                    if let Some(font) = xml::attr(&attrs, "w:ascii").or_else(|| xml::attr(&attrs, "w:hAnsi")) {
                        if is_mono_font(font) {
                            cur.is_code = true;
                        }
                    }
                }
                _ => {}
            },
            Event::End("w:style") => {
                if let Some(id) = cur_id.take() {
                    let lower_id = id.to_ascii_lowercase();
                    let lower_name = cur.name.as_deref().unwrap_or("").to_ascii_lowercase();
                    if lower_id.contains("quote") || lower_name.contains("quote") {
                        cur.is_quote = true;
                    }
                    if lower_id == "code" || lower_name == "code" || lower_name.contains("code") {
                        cur.is_code = true;
                    }
                    map.insert(id, std::mem::take(&mut cur));
                }
            }
            _ => {}
        }
    }
    map
}

fn resolve_style(style_id: &str, styles: &HashMap<String, StyleInfo>) -> ResolvedStyle {
    let mut res = ResolvedStyle::default();
    let mut cur_id = Some(style_id);
    let mut depth = 0usize;
    while let Some(id) = cur_id {
        if depth >= 16 {
            break;
        }
        depth += 1;
        if res.heading.is_none() {
            res.heading = heading_from_name(id);
        }
        let lower = id.to_ascii_lowercase();
        if lower.contains("quote") {
            res.is_quote = true;
        }
        if lower == "code" {
            res.is_code = true;
        }
        if let Some(info) = styles.get(id) {
            if res.heading.is_none() {
                res.heading = info.outline_lvl.or_else(|| info.name.as_deref().and_then(heading_from_name));
            }
            res.is_quote |= info.is_quote;
            res.is_code |= info.is_code;
            res.bold |= info.bold;
            res.italic |= info.italic;
            res.underline |= info.underline;
            res.strike |= info.strike;
            if res.color.is_none() {
                res.color = info.color;
            }
            cur_id = info.based_on.as_deref();
        } else {
            break;
        }
    }
    res
}

fn parse_numbering(xml_str: &str) -> HashMap<(String, u8), bool> {
    let mut abstract_levels: HashMap<(String, u8), bool> = HashMap::new();
    let mut num_to_abstract: HashMap<String, String> = HashMap::new();
    let mut cur_abstract: Option<String> = None;
    let mut cur_lvl: u8 = 0;
    let mut cur_num: Option<String> = None;

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "w:abstractNum" if !empty => {
                    cur_abstract = xml::attr(&attrs, "w:abstractNumId").map(str::to_owned);
                    cur_lvl = 0;
                }
                "w:lvl" if cur_abstract.is_some() => {
                    cur_lvl = xml::attr(&attrs, "w:ilvl").and_then(|v| v.parse::<u8>().ok()).unwrap_or(0).min(8);
                }
                "w:numFmt" if cur_abstract.is_some() => {
                    if let (Some(abs_id), Some(val)) = (&cur_abstract, xml::attr(&attrs, "w:val")) {
                        let is_ordered = !matches!(val, "bullet" | "none");
                        abstract_levels.insert((abs_id.clone(), cur_lvl), is_ordered);
                    }
                }
                "w:num" if !empty => {
                    cur_num = xml::attr(&attrs, "w:numId").map(str::to_owned);
                }
                "w:abstractNumId" if cur_num.is_some() => {
                    if let (Some(num_id), Some(val)) = (&cur_num, xml::attr(&attrs, "w:val")) {
                        num_to_abstract.insert(num_id.clone(), val.to_owned());
                    }
                }
                _ => {}
            },
            Event::End("w:abstractNum") => cur_abstract = None,
            Event::End("w:num") => cur_num = None,
            _ => {}
        }
    }

    let mut out = HashMap::new();
    for (num_id, abs_id) in num_to_abstract {
        for lvl in 0..=8u8 {
            if let Some(&ordered) = abstract_levels.get(&(abs_id.clone(), lvl)) {
                out.insert((num_id.clone(), lvl), ordered);
            }
        }
    }
    out
}

fn push_sanitized_word_text(dst: &mut String, text: &str) {
    if !text.chars().any(|c| ('\u{F000}'..='\u{F0FF}').contains(&c)) {
        dst.push_str(text);
        return;
    }
    for ch in text.chars() {
        let mapped = match ch {
            '\u{F0B7}' | '\u{F06C}' | '\u{F075}' => '•',
            '\u{F0A7}' | '\u{F06E}' => '▪',
            '\u{F0D8}' | '\u{F0E1}' => '↑',
            '\u{F0DA}' | '\u{F0E2}' => '↓',
            '\u{F0DF}' | '\u{F0AC}' => '←',
            '\u{F0E0}' | '\u{F0AE}' | '\u{F0DE}' | '\u{F0F0}' => '→',
            '\u{F0FC}' => '✓',
            '\u{F0FB}' => '✗',
            '\u{F0B1}' => '±',
            '\u{F0B3}' => '≥',
            '\u{F0A3}' => '≤',
            '\u{F0B9}' => '≠',
            '\u{F0BB}' => '≈',
            '\u{F061}' => 'α',
            '\u{F062}' => 'β',
            '\u{F067}' => 'γ',
            '\u{F064}' => 'δ',
            '\u{F06D}' => 'μ',
            '\u{F044}' => 'Δ',
            other => other,
        };
        dst.push(mapped);
    }
}

fn normalize_word_target(target: &str) -> String {
    let cleaned = target.trim().trim_start_matches("./");
    if let Some(abs) = cleaned.strip_prefix('/') {
        abs.to_owned()
    } else if cleaned.starts_with("word/") {
        cleaned.to_owned()
    } else {
        format!("word/{cleaned}")
    }
}

fn highlight_rgb(name: &str) -> Option<[u8; 3]> {
    match name.to_ascii_lowercase().as_str() {
        "yellow" => Some([255, 245, 157]),
        "green" => Some([185, 246, 202]),
        "cyan" => Some([178, 235, 242]),
        "magenta" => Some([248, 187, 208]),
        "blue" => Some([187, 222, 251]),
        "red" => Some([255, 205, 210]),
        "lightgray" | "lightgrey" => Some([224, 224, 224]),
        _ => None,
    }
}

#[derive(Default)]
struct TableState {
    rows: Vec<Vec<RichTableCell>>,
    current_row: Vec<RichTableCell>,
    row_is_header: bool,
    in_cell: bool,
    cell_runs: Vec<RichRun>,
    cell_colspan: u16,
    deferred_images: Vec<RichImage>,
}

#[derive(Default)]
struct ParaState {
    heading: Option<u8>,
    align: TextAlign,
    is_list: bool,
    list_level: u8,
    num_id: Option<String>,
    is_quote: bool,
    is_code: bool,
    page_break_before: bool,
    runs: Vec<RichRun>,
    images: Vec<RichImage>,
}

#[derive(Default)]
struct RunState {
    style: RunStyle,
    text: String,
    in_t: bool,
    has_page_break: bool,
}

#[derive(Default)]
struct DrawingState {
    alt: String,
    width_pt: Option<u32>,
    height_pt: Option<u32>,
    embed_rid: Option<String>,
}

struct LinkState {
    url: String,
    runs: Vec<RichRun>,
}

fn parse_document_xml(
    xml_str: &str,
    rels: &HashMap<String, String>,
    styles: &HashMap<String, StyleInfo>,
    numbering: &HashMap<(String, u8), bool>,
) -> (Vec<RichBlock>, Vec<String>) {
    let mut blocks: Vec<RichBlock> = Vec::new();
    let mut referenced_media: Vec<String> = Vec::new();

    let mut table_stack: Vec<TableState> = Vec::new();
    let mut para_stack: Vec<ParaState> = Vec::new();
    let mut run_stack: Vec<RunState> = Vec::new();
    let mut link_stack: Vec<LinkState> = Vec::new();
    let mut drawing_stack: Vec<DrawingState> = Vec::new();
    let mut in_num_pr = false;
    let mut fallback_depth = 0usize;

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name: "mc:Fallback", empty, .. } => {
                if !empty {
                    fallback_depth += 1;
                }
                continue;
            }
            Event::End("mc:Fallback") => {
                fallback_depth = fallback_depth.saturating_sub(1);
                continue;
            }
            _ if fallback_depth > 0 => continue,
            _ => {}
        }

        match ev {
            Event::Start { name, attrs, empty } => match name {
                "w:drawing" | "w:pict" if !empty => {
                    if drawing_stack.len() < 16 {
                        drawing_stack.push(DrawingState::default());
                    }
                }
                "wp:extent" => {
                    if let Some(d) = drawing_stack.last_mut() {
                        if let Some(cx) = xml::attr(&attrs, "cx").and_then(|v| v.parse::<u64>().ok()) {
                            let pt = (cx / EMU_PER_PT).clamp(16, 1200) as u32;
                            d.width_pt = Some(pt);
                        }
                        if let Some(cy) = xml::attr(&attrs, "cy").and_then(|v| v.parse::<u64>().ok()) {
                            let pt = (cy / EMU_PER_PT).clamp(16, 1600) as u32;
                            d.height_pt = Some(pt);
                        }
                    }
                }
                "wp:docPr" => {
                    if let Some(d) = drawing_stack.last_mut() {
                        let descr = xml::attr(&attrs, "descr").filter(|s| !s.trim().is_empty());
                        let nm = xml::attr(&attrs, "name").filter(|s| !s.trim().is_empty());
                        if let Some(alt) = descr.or(nm) {
                            d.alt = alt.to_owned();
                        }
                    }
                }
                "a:blip" => {
                    if let Some(d) = drawing_stack.last_mut() {
                        if let Some(rid) = xml::attr(&attrs, "r:embed").or_else(|| xml::attr(&attrs, "r:link")) {
                            d.embed_rid = Some(rid.to_owned());
                        }
                    }
                }
                "v:imagedata" => {
                    if let Some(d) = drawing_stack.last_mut() {
                        if let Some(rid) = xml::attr(&attrs, "r:id").or_else(|| xml::attr(&attrs, "o:relid")) {
                            d.embed_rid = Some(rid.to_owned());
                        }
                    }
                }
                "w:tbl" if !empty => {
                    if table_stack.len() < 32 {
                        table_stack.push(TableState::default());
                    }
                }
                "w:tr" if !empty => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.current_row.clear();
                        tbl.row_is_header = false;
                    }
                }
                "w:tblHeader" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.row_is_header = true;
                    }
                }
                "w:tc" if !empty => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.in_cell = true;
                        tbl.cell_runs.clear();
                        tbl.cell_colspan = 1;
                    }
                }
                "w:gridSpan" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if tbl.in_cell {
                            if let Some(v) = xml::attr(&attrs, "w:val").and_then(|s| s.parse::<u16>().ok()) {
                                tbl.cell_colspan = v.clamp(1, 32);
                            }
                        }
                    }
                }
                "w:p" if !empty => {
                    if para_stack.len() < 32 {
                        para_stack.push(ParaState::default());
                    }
                }
                "w:jc" => {
                    if let (Some(p), Some(val)) = (para_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        p.align = match val {
                            "center" => TextAlign::Center,
                            "right" | "end" => TextAlign::Right,
                            "both" | "distribute" => TextAlign::Justify,
                            _ => TextAlign::Left,
                        };
                    }
                }
                "w:pageBreakBefore" => {
                    if let Some(p) = para_stack.last_mut() {
                        if xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false") {
                            p.page_break_before = true;
                        }
                    }
                }
                "w:pStyle" => {
                    if let (Some(p), Some(val)) = (para_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        let resolved = resolve_style(val, styles);
                        if resolved.heading.is_some() {
                            p.heading = resolved.heading;
                        }
                        p.is_quote |= resolved.is_quote;
                        p.is_code |= resolved.is_code;
                    }
                }
                "w:outlineLvl" => {
                    if let (Some(p), Some(val)) =
                        (para_stack.last_mut(), xml::attr(&attrs, "w:val").and_then(|v| v.parse::<u8>().ok()))
                    {
                        if val < 9 && p.heading.is_none() {
                            p.heading = Some((val + 1).clamp(1, 6));
                        }
                    }
                }
                "w:numPr" => {
                    if let Some(p) = para_stack.last_mut() {
                        p.is_list = true;
                        if !empty {
                            in_num_pr = true;
                        }
                    }
                }
                "w:ilvl" if in_num_pr => {
                    if let (Some(p), Some(val)) =
                        (para_stack.last_mut(), xml::attr(&attrs, "w:val").and_then(|v| v.parse::<u8>().ok()))
                    {
                        p.list_level = val.min(5);
                    }
                }
                "w:numId" if in_num_pr => {
                    if let (Some(p), Some(val)) = (para_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        p.num_id = Some(val.to_owned());
                    }
                }
                "w:hyperlink" if !empty && !para_stack.is_empty() => {
                    if let Some(url) = xml::attr(&attrs, "r:id").and_then(|id| rels.get(id)).cloned() {
                        link_stack.push(LinkState { url, runs: Vec::new() });
                    }
                }
                "w:r" if !empty && !para_stack.is_empty() => {
                    if run_stack.len() < 32 {
                        run_stack.push(RunState::default());
                    }
                }
                "w:rStyle" => {
                    if let (Some(r), Some(val)) = (run_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        let resolved = resolve_style(val, styles);
                        r.style.bold |= resolved.bold;
                        r.style.italic |= resolved.italic;
                        r.style.underline |= resolved.underline;
                        r.style.strike |= resolved.strike;
                        r.style.code |= resolved.is_code;
                        if r.style.color.is_none() {
                            r.style.color = resolved.color;
                        }
                    }
                }
                "w:b" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.style.bold =
                            xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                    }
                }
                "w:i" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.style.italic =
                            xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                    }
                }
                "w:u" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.style.underline = xml::attr(&attrs, "w:val") != Some("none");
                    }
                }
                "w:strike" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.style.strike =
                            xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                    }
                }
                "w:color" => {
                    if let (Some(r), Some(val)) = (run_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        if !val.eq_ignore_ascii_case("auto") {
                            r.style.color = parse_hex_color(val);
                        }
                    }
                }
                "w:highlight" => {
                    if let (Some(r), Some(val)) = (run_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        r.style.highlight = highlight_rgb(val);
                    }
                }
                "w:sz" => {
                    if let (Some(r), Some(half_pt)) =
                        (run_stack.last_mut(), xml::attr(&attrs, "w:val").and_then(|v| v.parse::<u16>().ok()))
                    {
                        let pt = (half_pt / 2).clamp(6, 72);
                        r.style.font_size_pt = Some(pt);
                    }
                }
                "w:rFonts" => {
                    if let Some(r) = run_stack.last_mut() {
                        if let Some(font) = xml::attr(&attrs, "w:ascii").or_else(|| xml::attr(&attrs, "w:hAnsi")) {
                            if is_mono_font(font) {
                                r.style.code = true;
                            }
                        }
                    }
                }
                "w:t" if !empty => {
                    if let Some(r) = run_stack.last_mut() {
                        r.in_t = true;
                    }
                }
                "w:br" => {
                    if let Some(r) = run_stack.last_mut() {
                        if xml::attr(&attrs, "w:type") == Some("page") {
                            r.has_page_break = true;
                        } else {
                            r.text.push('\n');
                        }
                    }
                }
                "w:tab" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.text.push('\t');
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some(r) = run_stack.last_mut() {
                    if r.in_t {
                        push_sanitized_word_text(&mut r.text, &t);
                    }
                }
            }
            Event::End(name) => match name {
                "w:drawing" | "w:pict" => {
                    if let Some(d) = drawing_stack.pop() {
                        if let Some(rid) = d.embed_rid {
                            if let Some(target) = rels.get(&rid) {
                                let zip_path = normalize_word_target(target);
                                referenced_media.push(zip_path.clone());
                                let align = para_stack.last().map_or(TextAlign::Left, |p| p.align);
                                let img = RichImage {
                                    media_id: zip_path,
                                    alt: d.alt,
                                    width_pt: d.width_pt,
                                    height_pt: d.height_pt,
                                    align,
                                };
                                if let Some(p) = para_stack.last_mut() {
                                    p.images.push(img);
                                } else {
                                    blocks.push(RichBlock::Image(img));
                                }
                            }
                        }
                    }
                }
                "w:numPr" => in_num_pr = false,
                "w:t" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.in_t = false;
                    }
                }
                "w:r" => {
                    if let Some(r) = run_stack.pop() {
                        if r.has_page_break && table_stack.is_empty() && para_stack.len() <= 1 {
                            blocks.push(RichBlock::PageBreak);
                        }
                        if !r.text.is_empty() {
                            let run = RichRun { text: r.text, style: r.style, link: None };
                            if let Some(link) = link_stack.last_mut() {
                                link.runs.push(run);
                            } else if let Some(p) = para_stack.last_mut() {
                                push_merged_run(&mut p.runs, run);
                            }
                        }
                    }
                }
                "w:hyperlink" => {
                    if let Some(link) = link_stack.pop() {
                        if let Some(p) = para_stack.last_mut() {
                            if link.runs.is_empty() {
                                p.runs.push(RichRun::link(link.url.clone(), link.url));
                            } else {
                                for mut r in link.runs {
                                    r.link = Some(link.url.clone());
                                    p.runs.push(r);
                                }
                            }
                        }
                    }
                }
                "w:p" => {
                    if let Some(p) = para_stack.pop() {
                        if p.page_break_before && table_stack.is_empty() && para_stack.is_empty() {
                            blocks.push(RichBlock::PageBreak);
                        }
                        let in_cell = table_stack.last().is_some_and(|t| t.in_cell) && para_stack.is_empty();
                        if in_cell {
                            if let Some(tbl) = table_stack.last_mut() {
                                if !tbl.cell_runs.is_empty() && !p.runs.is_empty() {
                                    tbl.cell_runs.push(RichRun::plain(" "));
                                }
                                tbl.cell_runs.extend(p.runs);
                                tbl.deferred_images.extend(p.images);
                            }
                        } else {
                            if !p.runs.is_empty() {
                                if let Some(level) = p.heading {
                                    blocks.push(RichBlock::Heading { level, align: p.align, runs: p.runs });
                                } else if p.is_code {
                                    let line = runs_plain_text(&p.runs);
                                    if let Some(RichBlock::Code { code, .. }) = blocks.last_mut() {
                                        code.push('\n');
                                        code.push_str(&line);
                                    } else {
                                        blocks.push(RichBlock::Code { lang: String::new(), code: line });
                                    }
                                } else if p.is_list {
                                    let is_ordered = p
                                        .num_id
                                        .as_deref()
                                        .and_then(|id| {
                                            numbering
                                                .get(&(id.to_owned(), p.list_level))
                                                .or_else(|| numbering.get(&(id.to_owned(), 0)))
                                                .copied()
                                        })
                                        .unwrap_or(false);
                                    let item = RichListItem { level: p.list_level, runs: p.runs };
                                    if is_ordered {
                                        if let Some(RichBlock::OrderedList(items)) = blocks.last_mut() {
                                            items.push(item);
                                        } else {
                                            blocks.push(RichBlock::OrderedList(vec![item]));
                                        }
                                    } else if let Some(RichBlock::BulletList(items)) = blocks.last_mut() {
                                        items.push(item);
                                    } else {
                                        blocks.push(RichBlock::BulletList(vec![item]));
                                    }
                                } else if p.is_quote {
                                    blocks.push(RichBlock::Quote { runs: p.runs });
                                } else {
                                    blocks.push(RichBlock::Paragraph { align: p.align, runs: p.runs });
                                }
                            }
                            for img in p.images {
                                blocks.push(RichBlock::Image(img));
                            }
                        }
                    }
                }
                "w:tc" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if tbl.in_cell {
                            tbl.in_cell = false;
                            let runs = std::mem::take(&mut tbl.cell_runs);
                            tbl.current_row.push(RichTableCell {
                                runs: if runs.is_empty() { vec![RichRun::plain("")] } else { runs },
                                colspan: tbl.cell_colspan,
                                rowspan: 1,
                                header: tbl.row_is_header || tbl.rows.is_empty(),
                                align: TextAlign::Left,
                            });
                        }
                    }
                }
                "w:tr" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if !tbl.current_row.is_empty() {
                            tbl.rows.push(std::mem::take(&mut tbl.current_row));
                        }
                    }
                }
                "w:tbl" => {
                    if let Some(tbl) = table_stack.pop() {
                        if !tbl.rows.is_empty() {
                            if let Some(outer) = table_stack.last_mut() {
                                if outer.in_cell {
                                    let flat: Vec<String> = tbl
                                        .rows
                                        .iter()
                                        .map(|r| {
                                            r.iter().map(RichTableCell::plain_text).collect::<Vec<_>>().join(" | ")
                                        })
                                        .collect();
                                    if !outer.cell_runs.is_empty() {
                                        outer.cell_runs.push(RichRun::plain(" "));
                                    }
                                    outer.cell_runs.push(RichRun::plain(flat.join("; ")));
                                    outer.deferred_images.extend(tbl.deferred_images);
                                    continue;
                                }
                            }
                            blocks.push(RichBlock::Table { rows: tbl.rows });
                        }
                        for img in tbl.deferred_images {
                            blocks.push(RichBlock::Image(img));
                        }
                    }
                }
                _ => {}
            },
        }
    }

    (blocks, referenced_media)
}

fn push_merged_run(runs: &mut Vec<RichRun>, next: RichRun) {
    if let Some(prev) = runs.last_mut() {
        if prev.style == next.style && prev.link == next.link {
            prev.text.push_str(&next.text);
            return;
        }
    }
    runs.push(next);
}

fn extract_xml_tag_text(xml_str: &str, tag: &str) -> Option<String> {
    let mut inside = false;
    let mut out = String::new();
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, empty, .. } if name == tag && !empty => inside = true,
            Event::Text(t) if inside => out.push_str(&t),
            Event::End(name) if name == tag => break,
            _ => {}
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn extract_plain_paragraphs(xml_str: &str) -> String {
    let mut in_t = false;
    let mut lines = Vec::new();
    let mut cur = String::new();
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name: "w:t", empty: false, .. } => in_t = true,
            Event::Text(t) if in_t => cur.push_str(&t),
            Event::End("w:t") => in_t = false,
            Event::End("w:p") => {
                let s = cur.trim();
                if !s.is_empty() {
                    lines.push(s.to_owned());
                }
                cur.clear();
            }
            _ => {}
        }
    }
    lines.join("\n")
}

fn extract_footnotes(xml_str: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fn = false;
    let mut in_t = false;
    let mut cur = String::new();
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name: "w:footnote", attrs, empty: false } => {
                let ftype = xml::attr(&attrs, "w:type").unwrap_or("");
                in_fn = !matches!(ftype, "separator" | "continuationSeparator");
                cur.clear();
            }
            Event::Start { name: "w:t", empty: false, .. } if in_fn => in_t = true,
            Event::Text(t) if in_fn && in_t => cur.push_str(&t),
            Event::End("w:t") => in_t = false,
            Event::End("w:footnote") => {
                if in_fn {
                    let s = cur.trim();
                    if !s.is_empty() {
                        out.push(s.to_owned());
                    }
                }
                in_fn = false;
                cur.clear();
            }
            _ => {}
        }
    }
    out
}

/// Encodes `RichDoc` to `.docx`, preserving original ZIP entries (headers/footers/styles/themes/media)
/// when `original_docx` is supplied, anchoring every image in `<w:drawing>`, and syncing
/// `word/media/*`, `word/_rels/document.xml.rels`, and `[Content_Types].xml`.
pub fn encode_rich_preserving(doc: &RichDoc, original_docx: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let Some(orig_bytes) = original_docx else {
        return encode_rich_fresh(doc);
    };
    let Ok(mut zip) = ZipReader::parse(orig_bytes) else {
        return encode_rich_fresh(doc);
    };
    let Ok(Some(doc_bytes)) = zip.read_entry("word/document.xml") else {
        return encode_rich_fresh(doc);
    };
    let Ok(orig_xml) = std::str::from_utf8(&doc_bytes) else {
        return encode_rich_fresh(doc);
    };
    let Some((doc_open_raw, sect_pr)) = extract_document_envelope(orig_xml) else {
        return encode_rich_fresh(doc);
    };
    let doc_open = ensure_drawing_namespaces(doc_open_raw);

    let orig_rels_xml =
        zip.read_entry("word/_rels/document.xml.rels").ok().flatten().and_then(|b| String::from_utf8(b).ok());
    let existing_rels = orig_rels_xml.as_deref().map(parse_rels).unwrap_or_default();
    let mut next_rid = orig_rels_xml.as_deref().map_or(10, max_numeric_rid).saturating_add(1).max(10);

    // Map media_id -> (zip_path, rel_target, rId)
    let mut media_rel_map: HashMap<String, String> = HashMap::new();
    let mut new_rels: Vec<(String, String, &'static str, bool)> = Vec::new();
    let mut media_updates: Vec<(String, &[u8])> = Vec::new();
    let mut needed_exts: HashSet<(&'static str, &'static str)> = HashSet::new();

    let mut used_zip_paths: HashSet<String> = zip.entries().iter().map(|e| e.name.clone()).collect();
    let mut next_img = 1usize;

    for asset in &doc.media {
        let ext = mime_extension(&asset.mime);
        needed_exts.insert((ext, content_type_for_ext(ext)));
        let (zip_path, is_existing) = if asset.id.starts_with("word/media/") {
            let exists = zip.entries().iter().any(|e| e.name == asset.id);
            (asset.id.clone(), exists)
        } else {
            let mut candidate = format!("word/media/drin_img_{next_img}.{ext}");
            while !used_zip_paths.insert(candidate.clone()) {
                next_img += 1;
                candidate = format!("word/media/drin_img_{next_img}.{ext}");
            }
            next_img += 1;
            (candidate, false)
        };
        let rel_target = zip_path.strip_prefix("word/").unwrap_or(&zip_path).to_owned();
        if let Some((existing_id, _)) = existing_rels
            .iter()
            .find(|(_, t)| normalize_word_target(t) == zip_path || t.as_str() == rel_target.as_str())
        {
            media_rel_map.insert(asset.id.clone(), existing_id.clone());
        } else {
            let rid = format!("rId{next_rid}");
            next_rid += 1;
            media_rel_map.insert(asset.id.clone(), rid.clone());
            new_rels.push((rid, rel_target, REL_TYPE_IMAGE, false));
        }
        if !is_existing {
            media_updates.push((zip_path, &asset.bytes));
        }
    }

    let mut new_xml = String::with_capacity(orig_xml.len().max(512));
    new_xml.push_str(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#);
    new_xml.push_str(&doc_open);
    new_xml.push_str("<w:body>");
    let mut next_doc_pr = 1usize;
    write_rich_blocks(&mut new_xml, doc, &media_rel_map, &mut new_rels, &mut next_rid, &mut next_doc_pr);
    new_xml.push_str(sect_pr);
    new_xml.push_str("</w:body></w:document>");

    let mut owned_updates: Vec<(String, Vec<u8>)> = Vec::new();
    owned_updates.push(("word/document.xml".to_owned(), new_xml.into_bytes()));

    if !new_rels.is_empty() {
        let updated_rels = match orig_rels_xml {
            Some(existing) => append_rels(&existing, &new_rels).unwrap_or_else(|| build_rels_xml(&new_rels, false)),
            None => build_rels_xml(&new_rels, false),
        };
        owned_updates.push(("word/_rels/document.xml.rels".to_owned(), updated_rels.into_bytes()));
    }

    if !needed_exts.is_empty() {
        if let Ok(Some(ct_bytes)) = zip.read_entry("[Content_Types].xml") {
            if let Ok(ct_xml) = std::str::from_utf8(&ct_bytes) {
                if let Some(updated_ct) = ensure_content_types(ct_xml, &needed_exts) {
                    owned_updates.push(("[Content_Types].xml".to_owned(), updated_ct.into_bytes()));
                }
            }
        }
    }

    // Ensure numbering.xml exists if the document has lists and original had none.
    let has_lists = doc.blocks.iter().any(|b| matches!(b, RichBlock::BulletList(_) | RichBlock::OrderedList(_)));
    if has_lists && !zip.entries().iter().any(|e| e.name == "word/numbering.xml") {
        owned_updates.push(("word/numbering.xml".to_owned(), build_numbering_xml().as_bytes().to_vec()));
    }

    let mut refs: Vec<(&str, &[u8])> = owned_updates.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    refs.extend(media_updates.iter().map(|(k, v)| (k.as_str(), *v)));
    zip_io::patch_entries(orig_bytes, &refs)
}

pub fn encode_rich_fresh(doc: &RichDoc) -> Result<Vec<u8>, String> {
    let mut next_rid = 10usize;
    let mut media_rel_map: HashMap<String, String> = HashMap::new();
    let mut rels: Vec<(String, String, &'static str, bool)> = Vec::new();
    let mut media_entries: Vec<(String, &[u8])> = Vec::new();
    let mut needed_exts: HashSet<(&'static str, &'static str)> = HashSet::new();

    for (idx, asset) in doc.media.iter().enumerate() {
        let ext = mime_extension(&asset.mime);
        needed_exts.insert((ext, content_type_for_ext(ext)));
        let zip_path = if asset.id.starts_with("word/media/") {
            asset.id.clone()
        } else {
            format!("word/media/image{}.{ext}", idx + 1)
        };
        let rel_target = zip_path.strip_prefix("word/").unwrap_or(&zip_path).to_owned();
        let rid = format!("rId{next_rid}");
        next_rid += 1;
        media_rel_map.insert(asset.id.clone(), rid.clone());
        rels.push((rid, rel_target, REL_TYPE_IMAGE, false));
        media_entries.push((zip_path, &asset.bytes));
    }

    let mut body = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#,
    );
    let mut next_doc_pr = 1usize;
    write_rich_blocks(&mut body, doc, &media_rel_map, &mut rels, &mut next_rid, &mut next_doc_pr);
    body.push_str(r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:body></w:document>"#);

    let rels_xml = build_rels_xml(&rels, true);
    let styles_xml = build_styles_xml();
    let numbering_xml = build_numbering_xml();
    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
    );
    for (ext, ct) in &needed_exts {
        content_types.push_str(&format!(r#"<Default Extension="{ext}" ContentType="{ct}"/>"#));
    }
    content_types.push_str(
        r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/></Types>"#,
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#;
    let title_xml = doc
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("<dc:title>{}</dc:title>", xml::escape(t)))
        .unwrap_or_default();
    let core_props = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">{title_xml}<dc:creator>Drin Office Extension</dc:creator></cp:coreProperties>"#
    );

    let mut zip = ZipWriter::new();
    zip.add_deflated("[Content_Types].xml", content_types.as_bytes());
    zip.add_deflated("_rels/.rels", root_rels.as_bytes());
    zip.add_deflated("docProps/core.xml", core_props.as_bytes());
    zip.add_deflated("word/document.xml", body.as_bytes());
    zip.add_deflated("word/styles.xml", styles_xml.as_bytes());
    zip.add_deflated("word/numbering.xml", numbering_xml.as_bytes());
    zip.add_deflated("word/_rels/document.xml.rels", rels_xml.as_bytes());
    for (path, data) in media_entries {
        zip.add_stored(&path, data);
    }
    Ok(zip.finish())
}

const REL_TYPE_IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const REL_TYPE_LINK: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";

fn content_type_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

fn align_xml(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "",
        TextAlign::Center => r#"<w:jc w:val="center"/>"#,
        TextAlign::Right => r#"<w:jc w:val="right"/>"#,
        TextAlign::Justify => r#"<w:jc w:val="both"/>"#,
    }
}

fn write_rich_blocks(
    out: &mut String,
    doc: &RichDoc,
    media_rels: &HashMap<String, String>,
    rels: &mut Vec<(String, String, &'static str, bool)>,
    next_rid: &mut usize,
    next_doc_pr: &mut usize,
) {
    for block in doc.blocks.iter() {
        match block {
            RichBlock::Heading { level, align, runs } => {
                out.push_str(&format!(
                    r#"<w:p><w:pPr><w:pStyle w:val="Heading{}"/>{}</w:pPr>"#,
                    (*level).clamp(1, 6),
                    align_xml(*align)
                ));
                write_rich_runs(out, runs, rels, next_rid);
                out.push_str("</w:p>");
            }
            RichBlock::Paragraph { align, runs } => {
                out.push_str("<w:p>");
                let a = align_xml(*align);
                if !a.is_empty() {
                    out.push_str("<w:pPr>");
                    out.push_str(a);
                    out.push_str("</w:pPr>");
                }
                write_rich_runs(out, runs, rels, next_rid);
                out.push_str("</w:p>");
            }
            RichBlock::BulletList(items) => {
                for item in items {
                    out.push_str(&format!(
                        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{}"/><w:numId w:val="1"/></w:numPr></w:pPr>"#,
                        item.level.min(5)
                    ));
                    write_rich_runs(out, &item.runs, rels, next_rid);
                    out.push_str("</w:p>");
                }
            }
            RichBlock::OrderedList(items) => {
                for item in items {
                    out.push_str(&format!(
                        r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{}"/><w:numId w:val="2"/></w:numPr></w:pPr>"#,
                        item.level.min(5)
                    ));
                    write_rich_runs(out, &item.runs, rels, next_rid);
                    out.push_str("</w:p>");
                }
            }
            RichBlock::Code { code, .. } => {
                for line in code.lines() {
                    out.push_str(r#"<w:p><w:pPr><w:pStyle w:val="Code"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/></w:rPr><w:t xml:space="preserve">"#);
                    out.push_str(&xml::escape(line));
                    out.push_str("</w:t></w:r></w:p>");
                }
            }
            RichBlock::Quote { runs } => {
                out.push_str(r#"<w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>"#);
                write_rich_runs(out, runs, rels, next_rid);
                out.push_str("</w:p>");
            }
            RichBlock::Table { rows } => {
                let cols =
                    rows.iter().map(|r| r.iter().map(|c| usize::from(c.colspan.max(1))).sum()).max().unwrap_or(1);
                let col_w = 9360 / cols.max(1);
                out.push_str(
                    r#"<w:tbl><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tblBorders></w:tblPr><w:tblGrid>"#,
                );
                for _ in 0..cols {
                    out.push_str(&format!(r#"<w:gridCol w:w="{col_w}"/>"#));
                }
                out.push_str("</w:tblGrid>");
                for (r_idx, row) in rows.iter().enumerate() {
                    let is_hdr = r_idx == 0 && row.iter().all(|c| c.header);
                    out.push_str("<w:tr>");
                    if is_hdr {
                        out.push_str("<w:trPr><w:tblHeader/></w:trPr>");
                    }
                    for cell in row {
                        out.push_str("<w:tc>");
                        if cell.colspan > 1 {
                            out.push_str(&format!(r#"<w:tcPr><w:gridSpan w:val="{}"/></w:tcPr>"#, cell.colspan));
                        }
                        out.push_str("<w:p>");
                        if is_hdr {
                            let bold_runs: Vec<RichRun> = cell
                                .runs
                                .iter()
                                .map(|r| {
                                    let mut r2 = r.clone();
                                    r2.style.bold = true;
                                    r2
                                })
                                .collect();
                            write_rich_runs(out, &bold_runs, rels, next_rid);
                        } else {
                            write_rich_runs(out, &cell.runs, rels, next_rid);
                        }
                        out.push_str("</w:p></w:tc>");
                    }
                    out.push_str("</w:tr>");
                }
                out.push_str("</w:tbl>");
            }
            RichBlock::Image(img) => {
                if let Some(rid) = media_rels.get(&img.media_id) {
                    let id = *next_doc_pr;
                    *next_doc_pr += 1;
                    let cx = u64::from(img.width_pt.unwrap_or(320).clamp(16, 1000)) * EMU_PER_PT;
                    let cy = u64::from(img.height_pt.unwrap_or(200).clamp(16, 1200)) * EMU_PER_PT;
                    let alt = xml::escape(if img.alt.is_empty() { "Image" } else { &img.alt });
                    out.push_str("<w:p>");
                    let a = align_xml(img.align);
                    if !a.is_empty() {
                        out.push_str("<w:pPr>");
                        out.push_str(a);
                        out.push_str("</w:pPr>");
                    }
                    out.push_str(&format!(
                        r#"<w:r><w:drawing><wp:inline><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="Picture {id}" descr="{alt}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="Picture {id}" descr="{alt}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
                    ));
                }
            }
            RichBlock::Rule => {
                out.push_str(r#"<w:p><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="auto"/></w:pBdr></w:pPr></w:p>"#);
            }
            RichBlock::PageBreak => {
                out.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
            }
        }
    }
}

fn write_rich_runs(
    out: &mut String,
    runs: &[RichRun],
    rels: &mut Vec<(String, String, &'static str, bool)>,
    next_rid: &mut usize,
) {
    for run in runs {
        let mut rpr = String::new();
        if run.style.bold {
            rpr.push_str("<w:b/>");
        }
        if run.style.italic {
            rpr.push_str("<w:i/>");
        }
        if run.style.underline {
            rpr.push_str(r#"<w:u w:val="single"/>"#);
        }
        if run.style.strike {
            rpr.push_str("<w:strike/>");
        }
        if run.style.code {
            rpr.push_str(r#"<w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/>"#);
        }
        if let Some(rgb) = run.style.color {
            rpr.push_str(&format!(r#"<w:color w:val="{}"/>"#, format_hex_color(rgb)));
        }
        if let Some(pt) = run.style.font_size_pt {
            rpr.push_str(&format!(r#"<w:sz w:val="{}"/>"#, pt.clamp(6, 72) * 2));
        }

        let mut run_xml = String::new();
        for (idx, part) in run.text.split('\n').enumerate() {
            if idx > 0 {
                run_xml.push_str("<w:r><w:br/></w:r>");
            }
            if !part.is_empty() || run.text.is_empty() {
                run_xml.push_str("<w:r>");
                if !rpr.is_empty() {
                    run_xml.push_str("<w:rPr>");
                    run_xml.push_str(&rpr);
                    run_xml.push_str("</w:rPr>");
                }
                run_xml.push_str(r#"<w:t xml:space="preserve">"#);
                run_xml.push_str(&xml::escape(part));
                run_xml.push_str("</w:t></w:r>");
            }
        }

        if let Some(url) = &run.link {
            let rid = format!("rId{}", *next_rid);
            *next_rid += 1;
            rels.push((rid.clone(), url.clone(), REL_TYPE_LINK, true));
            out.push_str(&format!(r#"<w:hyperlink r:id="{rid}">{run_xml}</w:hyperlink>"#));
        } else {
            out.push_str(&run_xml);
        }
    }
}

fn ensure_drawing_namespaces(doc_open: &str) -> String {
    let mut s = doc_open.to_owned();
    let Some(gt) = s.rfind('>') else { return s };
    let mut extra = String::new();
    for (prefix, uri) in [
        ("xmlns:r", "http://schemas.openxmlformats.org/officeDocument/2006/relationships"),
        ("xmlns:wp", "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"),
        ("xmlns:a", "http://schemas.openxmlformats.org/drawingml/2006/main"),
        ("xmlns:pic", "http://schemas.openxmlformats.org/drawingml/2006/picture"),
    ] {
        if !s.contains(prefix) {
            extra.push_str(&format!(r#" {prefix}="{uri}""#));
        }
    }
    if !extra.is_empty() {
        s.insert_str(gt, &extra);
    }
    s
}

fn build_rels_xml(rels: &[(String, String, &'static str, bool)], include_defaults: bool) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    if include_defaults {
        out.push_str(r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#);
    }
    for (id, target, rtype, external) in rels {
        if *external {
            out.push_str(&format!(
                r#"<Relationship Id="{id}" Type="{rtype}" Target="{}" TargetMode="External"/>"#,
                xml::escape(target)
            ));
        } else {
            out.push_str(&format!(r#"<Relationship Id="{id}" Type="{rtype}" Target="{}"/>"#, xml::escape(target)));
        }
    }
    out.push_str("</Relationships>");
    out
}

fn append_rels(existing: &str, new_rels: &[(String, String, &'static str, bool)]) -> Option<String> {
    let close = existing.rfind("</Relationships>")?;
    let mut out = String::with_capacity(existing.len() + new_rels.len() * 140);
    out.push_str(&existing[..close]);
    for (id, target, rtype, external) in new_rels {
        if *external {
            out.push_str(&format!(
                r#"<Relationship Id="{id}" Type="{rtype}" Target="{}" TargetMode="External"/>"#,
                xml::escape(target)
            ));
        } else {
            out.push_str(&format!(r#"<Relationship Id="{id}" Type="{rtype}" Target="{}"/>"#, xml::escape(target)));
        }
    }
    out.push_str(&existing[close..]);
    Some(out)
}

fn ensure_content_types(ct_xml: &str, needed: &HashSet<(&str, &str)>) -> Option<String> {
    let close = ct_xml.rfind("</Types>")?;
    let mut add = String::new();
    for &(ext, ct) in needed {
        let probe = format!(r#"Extension="{ext}""#);
        if !ct_xml.contains(&probe) {
            add.push_str(&format!(r#"<Default Extension="{ext}" ContentType="{ct}"/>"#));
        }
    }
    if add.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(ct_xml.len() + add.len());
    out.push_str(&ct_xml[..close]);
    out.push_str(&add);
    out.push_str(&ct_xml[close..]);
    Some(out)
}

fn build_numbering_xml() -> String {
    let mut s = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="0">"#,
    );
    for lvl in 0..6u32 {
        let ind = 720 + lvl * 360;
        s.push_str(&format!(
            r#"<w:lvl w:ilvl="{lvl}"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{ind}" w:hanging="360"/></w:pPr></w:lvl>"#
        ));
    }
    s.push_str(r#"</w:abstractNum><w:abstractNum w:abstractNumId="1">"#);
    for lvl in 0..6u32 {
        let ind = 720 + lvl * 360;
        s.push_str(&format!(
            r#"<w:lvl w:ilvl="{lvl}"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%{}."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{ind}" w:hanging="360"/></w:pPr></w:lvl>"#,
            lvl + 1
        ));
    }
    s.push_str(r#"</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#);
    s
}
