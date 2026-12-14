//! Rich OpenDocument Text (`.odt`) decoder and image/style-preserving encoder over `RichDoc`.

use super::{
    rich::{
        format_hex_color, guess_mime, mime_extension, parse_hex_color, runs_plain_text, RichBlock, RichDoc, RichImage,
        RichListItem, RichRun, RichTableCell, RunStyle, TextAlign,
    },
    xml::{self, Event},
    zip_io::{self, ZipReader, ZipWriter},
};
use crate::odt::{is_mono_font, split_office_text};
use std::collections::{HashMap, HashSet};

pub fn decode_rich(bytes: &[u8]) -> Result<RichDoc, String> {
    let mut zip = ZipReader::parse(bytes)?;
    let mut created_by_drin = false;
    let mut title = None;

    if let Some(meta_bytes) = zip.read_entry("meta.xml")? {
        if let Ok(meta_xml) = std::str::from_utf8(&meta_bytes) {
            if meta_xml.contains("Drin Office Extension") {
                created_by_drin = true;
            }
            title = extract_tag_text(meta_xml, "dc:title");
        }
    }

    let mut styles = OdtStyles::default();
    if let Some(styles_bytes) = zip.read_entry("styles.xml")? {
        if let Ok(styles_xml) = std::str::from_utf8(&styles_bytes) {
            parse_styles_into(styles_xml, &mut styles);
        }
    }

    let content_bytes =
        zip.read_entry("content.xml")?.ok_or_else(|| String::from("not a valid ODT file (missing content.xml)"))?;
    let content_xml =
        std::str::from_utf8(&content_bytes).map_err(|_| String::from("content.xml is not valid UTF-8"))?;
    parse_styles_into(content_xml, &mut styles);

    let (blocks, referenced_media) = parse_content_xml(content_xml, &styles);
    let mut rich = RichDoc { title, blocks: blocks.into(), ..RichDoc::default() };

    let mut seen = HashSet::new();
    for path in referenced_media {
        if !seen.insert(path.clone()) {
            continue;
        }
        let lookup = path.trim_start_matches("./");
        match zip.read_media_entry(lookup, crate::rich::MAX_SINGLE_MEDIA_BYTES) {
            Ok(Some(data)) => {
                let mime = guess_mime(lookup, &data);
                if let Err(w) = rich.add_media(lookup.to_owned(), mime, data) {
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
                let w = format!("Skipped oversized image ({lookup})");
                if !rich.warnings.contains(&w) {
                    rich.warnings.push(w);
                }
            }
        }
    }

    rich.lossy = !created_by_drin && !rich.warnings.is_empty();
    Ok(rich)
}

#[derive(Default, Clone)]
struct StyleDef {
    parent: Option<String>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    color: Option<[u8; 3]>,
    align: Option<TextAlign>,
    break_before: bool,
}

#[derive(Default, Clone, Copy)]
struct ResolvedFmt {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    color: Option<[u8; 3]>,
    align: Option<TextAlign>,
    break_before: bool,
}

impl ResolvedFmt {
    fn merge(self, other: Self) -> Self {
        Self {
            bold: self.bold || other.bold,
            italic: self.italic || other.italic,
            underline: self.underline || other.underline,
            strike: self.strike || other.strike,
            code: self.code || other.code,
            color: other.color.or(self.color),
            align: other.align.or(self.align),
            break_before: self.break_before || other.break_before,
        }
    }

    fn to_run_style(self) -> RunStyle {
        RunStyle {
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            code: self.code,
            color: self.color,
            highlight: None,
            font_size_pt: None,
        }
    }
}

#[derive(Default)]
struct OdtStyles {
    text: HashMap<String, StyleDef>,
    list_ordered: HashMap<String, bool>,
}

impl OdtStyles {
    fn resolve(&self, name: &str) -> ResolvedFmt {
        let mut fmt = ResolvedFmt::default();
        let mut cur = Some(name);
        let mut depth = 0usize;
        while let Some(id) = cur {
            if depth >= 16 {
                break;
            }
            depth += 1;
            match id {
                "DrinBold" => fmt.bold = true,
                "DrinItalic" => fmt.italic = true,
                "DrinBoldItalic" => {
                    fmt.bold = true;
                    fmt.italic = true;
                }
                "DrinUnderline" => fmt.underline = true,
                "DrinStrike" => fmt.strike = true,
                "DrinCode" | "Source_20_Text" => fmt.code = true,
                "DrinCenter" => fmt.align = Some(TextAlign::Center),
                "DrinRight" => fmt.align = Some(TextAlign::Right),
                "DrinJustify" => fmt.align = Some(TextAlign::Justify),
                "DrinPageBreak" => fmt.break_before = true,
                _ => {}
            }
            if let Some(def) = self.text.get(id) {
                fmt.bold |= def.bold;
                fmt.italic |= def.italic;
                fmt.underline |= def.underline;
                fmt.strike |= def.strike;
                fmt.code |= def.code;
                fmt.break_before |= def.break_before;
                if fmt.color.is_none() {
                    fmt.color = def.color;
                }
                if fmt.align.is_none() {
                    fmt.align = def.align;
                }
                cur = def.parent.as_deref();
            } else {
                break;
            }
        }
        fmt
    }
}

fn parse_styles_into(xml_str: &str, out: &mut OdtStyles) {
    let mut cur_style: Option<(String, StyleDef)> = None;
    let mut cur_list_style: Option<String> = None;

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "style:style" if !empty => {
                    if let Some(sname) = xml::attr(&attrs, "style:name") {
                        let parent = xml::attr(&attrs, "style:parent-style-name").map(str::to_owned);
                        cur_style = Some((sname.to_owned(), StyleDef { parent, ..StyleDef::default() }));
                    }
                }
                "style:paragraph-properties" => {
                    if let Some((_, def)) = cur_style.as_mut() {
                        if let Some(a) = xml::attr(&attrs, "fo:text-align") {
                            def.align = Some(match a {
                                "center" => TextAlign::Center,
                                "end" | "right" => TextAlign::Right,
                                "justify" => TextAlign::Justify,
                                _ => TextAlign::Left,
                            });
                        }
                        if xml::attr(&attrs, "fo:break-before") == Some("page") {
                            def.break_before = true;
                        }
                    }
                }
                "style:text-properties" => {
                    if let Some((_, def)) = cur_style.as_mut() {
                        if let Some(w) = xml::attr(&attrs, "fo:font-weight") {
                            let wl = w.to_ascii_lowercase();
                            if wl == "bold" || matches!(wl.as_str(), "700" | "800" | "900") {
                                def.bold = true;
                            }
                        }
                        if let Some(st) = xml::attr(&attrs, "fo:font-style") {
                            let sl = st.to_ascii_lowercase();
                            if sl == "italic" || sl == "oblique" {
                                def.italic = true;
                            }
                        }
                        if xml::attr(&attrs, "style:text-underline-style").is_some_and(|v| v != "none") {
                            def.underline = true;
                        }
                        if xml::attr(&attrs, "style:text-line-through-style").is_some_and(|v| v != "none") {
                            def.strike = true;
                        }
                        if let Some(col) = xml::attr(&attrs, "fo:color") {
                            def.color = parse_hex_color(col);
                        }
                        if xml::attr(&attrs, "style:font-pitch") == Some("fixed") {
                            def.code = true;
                        }
                        if let Some(font) =
                            xml::attr(&attrs, "style:font-name").or_else(|| xml::attr(&attrs, "fo:font-family"))
                        {
                            if is_mono_font(font) {
                                def.code = true;
                            }
                        }
                    }
                }
                "text:list-style" if !empty => {
                    cur_list_style = xml::attr(&attrs, "style:name").map(str::to_owned);
                }
                "text:list-level-style-number" => {
                    if let Some(lname) = &cur_list_style {
                        let lvl = xml::attr(&attrs, "text:level");
                        if lvl.is_none() || lvl == Some("1") || !out.list_ordered.contains_key(lname) {
                            out.list_ordered.insert(lname.clone(), true);
                        }
                    }
                }
                "text:list-level-style-bullet" => {
                    if let Some(lname) = &cur_list_style {
                        let lvl = xml::attr(&attrs, "text:level");
                        if lvl.is_none() || lvl == Some("1") || !out.list_ordered.contains_key(lname) {
                            out.list_ordered.insert(lname.clone(), false);
                        }
                    }
                }
                _ => {}
            },
            Event::End("style:style") => {
                if let Some((sname, def)) = cur_style.take() {
                    out.text.insert(sname, def);
                }
            }
            Event::End("text:list-style") => cur_list_style = None,
            _ => {}
        }
    }
}

fn parse_length_pt(val: &str) -> Option<u32> {
    let s = val.trim();
    if let Some(cm) = s.strip_suffix("cm").and_then(|n| n.trim().parse::<f32>().ok()) {
        return Some((cm * 28.3465).round().clamp(16.0, 1400.0) as u32);
    }
    if let Some(mm) = s.strip_suffix("mm").and_then(|n| n.trim().parse::<f32>().ok()) {
        return Some((mm * 2.83465).round().clamp(16.0, 1400.0) as u32);
    }
    if let Some(inch) = s.strip_suffix("in").and_then(|n| n.trim().parse::<f32>().ok()) {
        return Some((inch * 72.0).round().clamp(16.0, 1400.0) as u32);
    }
    if let Some(pt) = s.strip_suffix("pt").and_then(|n| n.trim().parse::<f32>().ok()) {
        return Some(pt.round().clamp(16.0, 1400.0) as u32);
    }
    if let Some(px) = s.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()) {
        return Some((px * 0.75).round().clamp(16.0, 1400.0) as u32);
    }
    None
}

#[derive(Default)]
struct OdtTableState {
    rows: Vec<Vec<RichTableCell>>,
    current_row: Vec<RichTableCell>,
    in_cell: bool,
    cell_runs: Vec<RichRun>,
    cell_colspan: u16,
    cell_repeat: usize,
    deferred_images: Vec<RichImage>,
}

#[derive(Default)]
struct OdtParaState {
    heading_level: Option<u8>,
    base_fmt: ResolvedFmt,
    is_quote: bool,
    runs: Vec<RichRun>,
    images: Vec<RichImage>,
}

#[derive(Default)]
struct FrameState {
    alt: String,
    width_pt: Option<u32>,
    height_pt: Option<u32>,
    href: Option<String>,
}

struct OdtLinkState {
    url: String,
    runs: Vec<RichRun>,
}

fn parse_content_xml(xml_str: &str, styles: &OdtStyles) -> (Vec<RichBlock>, Vec<String>) {
    let mut blocks = Vec::new();
    let mut referenced_media = Vec::new();
    let mut in_body = false;

    let mut list_stack: Vec<bool> = Vec::new();
    let mut table_stack: Vec<OdtTableState> = Vec::new();
    let mut para_stack: Vec<OdtParaState> = Vec::new();
    let mut span_stack: Vec<ResolvedFmt> = Vec::new();
    let mut link_stack: Vec<OdtLinkState> = Vec::new();
    let mut frame_stack: Vec<FrameState> = Vec::new();

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "office:text" if !empty => in_body = true,
                "draw:frame" if in_body && !empty => {
                    if frame_stack.len() < 16 {
                        frame_stack.push(FrameState {
                            alt: xml::attr(&attrs, "draw:name").unwrap_or("").to_owned(),
                            width_pt: xml::attr(&attrs, "svg:width").and_then(parse_length_pt),
                            height_pt: xml::attr(&attrs, "svg:height").and_then(parse_length_pt),
                            href: None,
                        });
                    }
                }
                "draw:image" if in_body => {
                    if let Some(href) = xml::attr(&attrs, "xlink:href") {
                        let cleaned = href.trim_start_matches("./").to_owned();
                        if let Some(f) = frame_stack.last_mut() {
                            f.href = Some(cleaned);
                        } else {
                            referenced_media.push(cleaned.clone());
                            blocks.push(RichBlock::Image(RichImage {
                                media_id: cleaned,
                                alt: String::new(),
                                width_pt: None,
                                height_pt: None,
                                align: TextAlign::Left,
                            }));
                        }
                    }
                }
                "text:list" if in_body && !empty => {
                    if list_stack.len() < 32 {
                        let ordered = xml::attr(&attrs, "text:style-name")
                            .and_then(|n| styles.list_ordered.get(n).copied())
                            .unwrap_or_else(|| list_stack.last().copied().unwrap_or(false));
                        list_stack.push(ordered);
                    }
                }
                "table:table" if in_body && !empty => {
                    if table_stack.len() < 32 {
                        table_stack.push(OdtTableState::default());
                    }
                }
                "table:table-row" if !empty => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.current_row.clear();
                    }
                }
                "table:table-cell" => {
                    let repeat = xml::attr(&attrs, "table:number-columns-repeated")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 64);
                    let colspan = xml::attr(&attrs, "table:number-columns-spanned")
                        .and_then(|v| v.parse::<u16>().ok())
                        .unwrap_or(1)
                        .clamp(1, 32);
                    if let Some(tbl) = table_stack.last_mut() {
                        if empty {
                            let is_hdr = tbl.rows.is_empty();
                            for _ in 0..repeat {
                                tbl.current_row.push(RichTableCell {
                                    runs: vec![RichRun::plain("")],
                                    colspan,
                                    rowspan: 1,
                                    header: is_hdr,
                                    align: TextAlign::Left,
                                });
                            }
                        } else {
                            tbl.in_cell = true;
                            tbl.cell_runs.clear();
                            tbl.cell_colspan = colspan;
                            tbl.cell_repeat = repeat;
                        }
                    }
                }
                "text:h" if in_body && !empty => {
                    if para_stack.len() < 32 {
                        let level = xml::attr(&attrs, "text:outline-level")
                            .and_then(|v| v.parse::<u8>().ok())
                            .unwrap_or(1)
                            .clamp(1, 6);
                        let base_fmt =
                            xml::attr(&attrs, "text:style-name").map(|n| styles.resolve(n)).unwrap_or_default();
                        para_stack.push(OdtParaState {
                            heading_level: Some(level),
                            base_fmt,
                            ..OdtParaState::default()
                        });
                    }
                }
                "text:p" if in_body && !empty => {
                    if para_stack.len() < 32 {
                        let sname = xml::attr(&attrs, "text:style-name").unwrap_or("");
                        let base_fmt = if sname.is_empty() { ResolvedFmt::default() } else { styles.resolve(sname) };
                        let is_quote = sname.to_ascii_lowercase().contains("quote");
                        para_stack.push(OdtParaState {
                            heading_level: None,
                            base_fmt,
                            is_quote,
                            ..OdtParaState::default()
                        });
                    }
                }
                "text:span" if !para_stack.is_empty() && !empty => {
                    if span_stack.len() < 32 {
                        let parent = span_stack.last().copied().unwrap_or_default();
                        let cur = xml::attr(&attrs, "text:style-name").map(|n| styles.resolve(n)).unwrap_or_default();
                        span_stack.push(parent.merge(cur));
                    }
                }
                "text:a" if !para_stack.is_empty() && !empty => {
                    if let Some(url) = xml::attr(&attrs, "xlink:href") {
                        link_stack.push(OdtLinkState { url: url.to_owned(), runs: Vec::new() });
                    }
                }
                "text:s" if !para_stack.is_empty() => {
                    let count =
                        xml::attr(&attrs, "text:c").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).clamp(1, 256);
                    let spaces = " ".repeat(count);
                    if let Some(link) = link_stack.last_mut() {
                        link.runs.push(RichRun::plain(spaces));
                    } else if let Some(p) = para_stack.last_mut() {
                        p.runs.push(RichRun::plain(spaces));
                    }
                }
                "text:tab" if !para_stack.is_empty() => {
                    if let Some(link) = link_stack.last_mut() {
                        link.runs.push(RichRun::plain("\t"));
                    } else if let Some(p) = para_stack.last_mut() {
                        p.runs.push(RichRun::plain("\t"));
                    }
                }
                "text:line-break" if !para_stack.is_empty() => {
                    if let Some(p) = para_stack.last_mut() {
                        p.runs.push(RichRun::plain("\n"));
                    }
                }
                _ => {}
            },
            Event::Text(t) if !para_stack.is_empty() => {
                if let Some(link) = link_stack.last_mut() {
                    let fmt = span_stack.last().copied().unwrap_or_default();
                    link.runs.push(RichRun::styled(t, fmt.to_run_style()));
                } else if let Some(p) = para_stack.last_mut() {
                    let span_fmt = span_stack.last().copied().unwrap_or_default();
                    let fmt = p.base_fmt.merge(span_fmt);
                    p.runs.push(RichRun::styled(t, fmt.to_run_style()));
                }
            }
            Event::End(name) => match name {
                "office:text" => in_body = false,
                "draw:frame" => {
                    if let Some(f) = frame_stack.pop() {
                        if let Some(href) = f.href {
                            referenced_media.push(href.clone());
                            let align = para_stack.last().and_then(|p| p.base_fmt.align).unwrap_or(TextAlign::Left);
                            let img = RichImage {
                                media_id: href,
                                alt: f.alt,
                                width_pt: f.width_pt,
                                height_pt: f.height_pt,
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
                "text:list" => {
                    list_stack.pop();
                }
                "text:span" => {
                    span_stack.pop();
                }
                "text:a" => {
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
                "text:h" | "text:p" => {
                    if let Some(p) = para_stack.pop() {
                        if p.base_fmt.break_before && table_stack.is_empty() && para_stack.is_empty() {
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
                            let align = p.base_fmt.align.unwrap_or(TextAlign::Left);
                            if !p.runs.is_empty() {
                                if let Some(level) = p.heading_level {
                                    blocks.push(RichBlock::Heading { level, align, runs: p.runs });
                                } else if let Some(&is_ordered) = list_stack.last() {
                                    let lvl = list_stack.len().saturating_sub(1).min(5) as u8;
                                    let item = RichListItem { level: lvl, runs: p.runs };
                                    if is_ordered {
                                        if let Some(RichBlock::OrderedList(list)) = blocks.last_mut() {
                                            list.push(item);
                                        } else {
                                            blocks.push(RichBlock::OrderedList(vec![item]));
                                        }
                                    } else if let Some(RichBlock::BulletList(list)) = blocks.last_mut() {
                                        list.push(item);
                                    } else {
                                        blocks.push(RichBlock::BulletList(vec![item]));
                                    }
                                } else if p.is_quote {
                                    blocks.push(RichBlock::Quote { runs: p.runs });
                                } else if p.runs.len() == 1 && runs_plain_text(&p.runs).trim() == "---" {
                                    blocks.push(RichBlock::Rule);
                                } else {
                                    blocks.push(RichBlock::Paragraph { align, runs: p.runs });
                                }
                            }
                            for img in p.images {
                                blocks.push(RichBlock::Image(img));
                            }
                        }
                    }
                }
                "table:table-cell" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if tbl.in_cell {
                            tbl.in_cell = false;
                            let runs = std::mem::take(&mut tbl.cell_runs);
                            let is_hdr = tbl.rows.is_empty();
                            let cell = RichTableCell {
                                runs: if runs.is_empty() { vec![RichRun::plain("")] } else { runs },
                                colspan: tbl.cell_colspan,
                                rowspan: 1,
                                header: is_hdr,
                                align: TextAlign::Left,
                            };
                            let rep = tbl.cell_repeat.min(16);
                            for _ in 0..rep {
                                tbl.current_row.push(cell.clone());
                            }
                        }
                    }
                }
                "table:table-row" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        while tbl.current_row.len() > 1
                            && tbl.current_row.last().is_some_and(|c| c.plain_text().trim().is_empty())
                        {
                            tbl.current_row.pop();
                        }
                        if !tbl.current_row.is_empty() {
                            tbl.rows.push(std::mem::take(&mut tbl.current_row));
                        }
                    }
                }
                "table:table" => {
                    if let Some(mut tbl) = table_stack.pop() {
                        // Trim trailing columns that are whitespace-only across every row.
                        let max_non_empty_col = tbl
                            .rows
                            .iter()
                            .filter_map(|r| r.iter().rposition(|c| !c.plain_text().trim().is_empty()))
                            .max()
                            .map_or(1, |i| i + 1);
                        for r in &mut tbl.rows {
                            if r.len() > max_non_empty_col {
                                r.truncate(max_non_empty_col);
                            }
                        }
                        if !tbl.rows.is_empty() {
                            blocks.push(RichBlock::Table { rows: tbl.rows });
                        }
                        for img in tbl.deferred_images {
                            blocks.push(RichBlock::Image(img));
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    (blocks, referenced_media)
}

fn extract_tag_text(xml_str: &str, tag: &str) -> Option<String> {
    let mut inside = false;
    let mut out = String::new();
    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, empty: false, .. } if name == tag => inside = true,
            Event::Text(t) if inside => out.push_str(&t),
            Event::End(name) if name == tag => break,
            _ => {}
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

const DRIN_ODT_AUTO_STYLES: &str = r#"<style:style style:name="DrinBold" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="DrinItalic" style:family="text"><style:text-properties fo:font-style="italic"/></style:style><style:style style:name="DrinBoldItalic" style:family="text"><style:text-properties fo:font-weight="bold" fo:font-style="italic"/></style:style><style:style style:name="DrinUnderline" style:family="text"><style:text-properties style:text-underline-style="solid" style:text-underline-width="auto" style:text-underline-color="font-color"/></style:style><style:style style:name="DrinStrike" style:family="text"><style:text-properties style:text-line-through-style="solid"/></style:style><style:style style:name="DrinCode" style:family="text"><style:text-properties style:font-name="Courier New" style:font-pitch="fixed"/></style:style><style:style style:name="DrinCenter" style:family="paragraph"><style:paragraph-properties fo:text-align="center"/></style:style><style:style style:name="DrinRight" style:family="paragraph"><style:paragraph-properties fo:text-align="end"/></style:style><style:style style:name="DrinJustify" style:family="paragraph"><style:paragraph-properties fo:text-align="justify"/></style:style><style:style style:name="DrinQuote" style:family="paragraph"><style:paragraph-properties fo:margin-left="1cm"/><style:text-properties fo:font-style="italic"/></style:style><style:style style:name="DrinPageBreak" style:family="paragraph"><style:paragraph-properties fo:break-before="page"/></style:style><text:list-style style:name="DrinBullet"><text:list-level-style-bullet text:level="1" text:bullet-char="•"/></text:list-style><text:list-style style:name="DrinOrdered"><text:list-level-style-number text:level="1" style:num-format="1" style:num-suffix="."/></text:list-style>"#;

/// Encodes `RichDoc` to `.odt`, preserving existing `Pictures/*`, `styles.xml`, namespaces,
/// `META-INF/manifest.xml`, and `mimetype`, while injecting Drin automatic-styles so formatting
/// and `<draw:frame><draw:image>` anchors stay valid in LibreOffice/Word.
pub fn encode_rich_preserving(doc: &RichDoc, original_odt: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let Some(orig_bytes) = original_odt else {
        return encode_rich_fresh(doc);
    };
    let Ok(mut zip) = ZipReader::parse(orig_bytes) else {
        return encode_rich_fresh(doc);
    };
    let Ok(Some(content_bytes)) = zip.read_entry("content.xml") else {
        return encode_rich_fresh(doc);
    };
    let Ok(orig_xml) = std::str::from_utf8(&content_bytes) else {
        return encode_rich_fresh(doc);
    };
    let Some((prefix_raw, suffix)) = split_office_text(orig_xml) else {
        return encode_rich_fresh(doc);
    };

    let mut prefix = ensure_odt_namespaces(&prefix_raw);
    prefix = inject_drin_auto_styles(&prefix);

    let mut media_paths: HashMap<String, String> = HashMap::new();
    let mut new_media: Vec<(String, String, &[u8])> = Vec::new();
    let mut used_zip_paths: std::collections::HashSet<String> = zip.entries().iter().map(|e| e.name.clone()).collect();
    let mut next_img = 1usize;
    for asset in &doc.media {
        let ext = mime_extension(&asset.mime);
        let (path, is_existing) = if asset.id.starts_with("Pictures/") {
            let exists = zip.entries().iter().any(|e| e.name == asset.id);
            (asset.id.clone(), exists)
        } else {
            let mut candidate = format!("Pictures/drin_img_{next_img}.{ext}");
            while !used_zip_paths.insert(candidate.clone()) {
                next_img += 1;
                candidate = format!("Pictures/drin_img_{next_img}.{ext}");
            }
            next_img += 1;
            (candidate, false)
        };
        media_paths.insert(asset.id.clone(), path.clone());
        if !is_existing {
            new_media.push((path, asset.mime.clone(), &asset.bytes));
        }
    }

    let mut new_content = String::with_capacity(orig_xml.len().max(512));
    new_content.push_str(&prefix);
    write_rich_odt_blocks(&mut new_content, doc, &media_paths);
    new_content.push_str(&suffix);

    let mut updates: Vec<(String, Vec<u8>)> = vec![("content.xml".to_owned(), new_content.into_bytes())];
    if !new_media.is_empty() {
        if let Ok(Some(man_bytes)) = zip.read_entry("META-INF/manifest.xml") {
            if let Ok(man_xml) = std::str::from_utf8(&man_bytes) {
                if let Some(updated_man) = append_manifest_entries(man_xml, &new_media) {
                    updates.push(("META-INF/manifest.xml".to_owned(), updated_man.into_bytes()));
                }
            }
        }
    }
    let mut refs: Vec<(&str, &[u8])> = updates.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    refs.extend(new_media.iter().map(|(k, _, v)| (k.as_str(), *v)));
    zip_io::patch_entries(orig_bytes, &refs)
}

pub fn encode_rich_fresh(doc: &RichDoc) -> Result<Vec<u8>, String> {
    let mut media_paths: HashMap<String, String> = HashMap::new();
    let mut media_entries: Vec<(String, &str, &[u8])> = Vec::new();
    for (idx, asset) in doc.media.iter().enumerate() {
        let ext = mime_extension(&asset.mime);
        let path = if asset.id.starts_with("Pictures/") {
            asset.id.clone()
        } else {
            format!("Pictures/image{}.{ext}", idx + 1)
        };
        media_paths.insert(asset.id.clone(), path.clone());
        media_entries.push((path, &asset.mime, &asset.bytes));
    }

    let mut content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" office:version="1.2"><office:automatic-styles>{DRIN_ODT_AUTO_STYLES}</office:automatic-styles><office:body><office:text>"#
    );
    write_rich_odt_blocks(&mut content, doc, &media_paths);
    content.push_str("</office:text></office:body></office:document-content>");

    let mut manifest = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/>"#,
    );
    for (path, mime, _) in &media_entries {
        manifest.push_str(&format!(
            r#"<manifest:file-entry manifest:full-path="{}" manifest:media-type="{mime}"/>"#,
            xml::escape(path)
        ));
    }
    manifest.push_str("</manifest:manifest>");

    let title_xml = doc
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("<dc:title>{}</dc:title>", xml::escape(t)))
        .unwrap_or_default();
    let meta = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.2"><office:meta>{title_xml}<meta:generator>Drin Office Extension</meta:generator></office:meta></office:document-meta>"#
    );

    let mut zip = ZipWriter::new();
    zip.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
    zip.add_deflated("META-INF/manifest.xml", manifest.as_bytes());
    zip.add_deflated("meta.xml", meta.as_bytes());
    zip.add_deflated("content.xml", content.as_bytes());
    for (path, _, data) in media_entries {
        zip.add_stored(&path, data);
    }
    Ok(zip.finish())
}

fn para_style_attr(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "",
        TextAlign::Center => r#" text:style-name="DrinCenter""#,
        TextAlign::Right => r#" text:style-name="DrinRight""#,
        TextAlign::Justify => r#" text:style-name="DrinJustify""#,
    }
}

fn write_rich_odt_blocks(out: &mut String, doc: &RichDoc, media_paths: &HashMap<String, String>) {
    for block in doc.blocks.iter() {
        match block {
            RichBlock::Heading { level, align, runs } => {
                out.push_str(&format!(
                    r#"<text:h text:outline-level="{}"{}>"#,
                    (*level).clamp(1, 6),
                    para_style_attr(*align)
                ));
                write_rich_odt_runs(out, runs);
                out.push_str("</text:h>");
            }
            RichBlock::Paragraph { align, runs } => {
                out.push_str(&format!("<text:p{}>", para_style_attr(*align)));
                write_rich_odt_runs(out, runs);
                out.push_str("</text:p>");
            }
            RichBlock::Quote { runs } => {
                out.push_str(r#"<text:p text:style-name="DrinQuote">"#);
                write_rich_odt_runs(out, runs);
                out.push_str("</text:p>");
            }
            RichBlock::BulletList(items) => {
                out.push_str(r#"<text:list text:style-name="DrinBullet">"#);
                for item in items {
                    out.push_str("<text:list-item><text:p>");
                    write_rich_odt_runs(out, &item.runs);
                    out.push_str("</text:p></text:list-item>");
                }
                out.push_str("</text:list>");
            }
            RichBlock::OrderedList(items) => {
                out.push_str(r#"<text:list text:style-name="DrinOrdered">"#);
                for item in items {
                    out.push_str("<text:list-item><text:p>");
                    write_rich_odt_runs(out, &item.runs);
                    out.push_str("</text:p></text:list-item>");
                }
                out.push_str("</text:list>");
            }
            RichBlock::Code { code, .. } => {
                for line in code.lines() {
                    out.push_str(r#"<text:p><text:span text:style-name="DrinCode">"#);
                    out.push_str(&xml::escape(line));
                    out.push_str("</text:span></text:p>");
                }
            }
            RichBlock::Table { rows } => {
                out.push_str("<table:table>");
                for row in rows {
                    out.push_str("<table:table-row>");
                    for cell in row {
                        if cell.colspan > 1 {
                            out.push_str(&format!(
                                r#"<table:table-cell table:number-columns-spanned="{}"><text:p>"#,
                                cell.colspan
                            ));
                        } else {
                            out.push_str("<table:table-cell><text:p>");
                        }
                        write_rich_odt_runs(out, &cell.runs);
                        out.push_str("</text:p></table:table-cell>");
                    }
                    out.push_str("</table:table-row>");
                }
                out.push_str("</table:table>");
            }
            RichBlock::Image(img) => {
                if let Some(href) = media_paths.get(&img.media_id) {
                    let w = img.width_pt.unwrap_or(320).clamp(16, 1000);
                    let h = img.height_pt.unwrap_or(200).clamp(16, 1200);
                    let alt = xml::escape(if img.alt.is_empty() { "Image" } else { &img.alt });
                    out.push_str(&format!(
                        r#"<text:p{}><draw:frame draw:name="{alt}" text:anchor-type="as-char" svg:width="{w}pt" svg:height="{h}pt"><draw:image xlink:href="{}" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/></draw:frame></text:p>"#,
                        para_style_attr(img.align),
                        xml::escape(href)
                    ));
                }
            }
            RichBlock::Rule => out.push_str("<text:p>---</text:p>"),
            RichBlock::PageBreak => out.push_str(r#"<text:p text:style-name="DrinPageBreak"/>"#),
        }
    }
}

fn write_rich_odt_runs(out: &mut String, runs: &[RichRun]) {
    for run in runs {
        let style_name = if run.style.code {
            Some("DrinCode")
        } else if run.style.bold && run.style.italic {
            Some("DrinBoldItalic")
        } else if run.style.bold {
            Some("DrinBold")
        } else if run.style.italic {
            Some("DrinItalic")
        } else if run.style.underline {
            Some("DrinUnderline")
        } else if run.style.strike {
            Some("DrinStrike")
        } else {
            None
        };
        let mut inner = String::new();
        for (i, part) in run.text.split('\n').enumerate() {
            if i > 0 {
                inner.push_str("<text:line-break/>");
            }
            inner.push_str(&xml::escape(part));
        }
        let body = if let Some(sn) = style_name {
            format!(r#"<text:span text:style-name="{sn}">{inner}</text:span>"#)
        } else {
            inner
        };
        if let Some(url) = &run.link {
            out.push_str(&format!(r#"<text:a xlink:type="simple" xlink:href="{}">{body}</text:a>"#, xml::escape(url)));
        } else {
            out.push_str(&body);
        }
        let _ = format_hex_color;
    }
}

fn ensure_odt_namespaces(prefix: &str) -> String {
    let Some(start) = prefix.find("<office:document-content") else { return prefix.to_owned() };
    let Some(rel_end) = crate::xml::find_tag_close(&prefix[start..]) else { return prefix.to_owned() };
    let gt = start + rel_end;
    let tag = &prefix[start..=gt];
    let mut extra = String::new();
    for (attr, uri) in [
        ("xmlns:draw", "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"),
        ("xmlns:svg", "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"),
        ("xmlns:xlink", "http://www.w3.org/1999/xlink"),
        ("xmlns:table", "urn:oasis:names:tc:opendocument:xmlns:table:1.0"),
        ("xmlns:fo", "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"),
    ] {
        if !tag.contains(attr) {
            extra.push_str(&format!(r#" {attr}="{uri}""#));
        }
    }
    if extra.is_empty() {
        return prefix.to_owned();
    }
    let mut out = prefix.to_owned();
    out.insert_str(gt, &extra);
    out
}

fn inject_drin_auto_styles(prefix: &str) -> String {
    if prefix.contains(r#"style:name="DrinBold""#) {
        return prefix.to_owned();
    }
    if let Some(close) = prefix.find("</office:automatic-styles>") {
        let mut out = String::with_capacity(prefix.len() + DRIN_ODT_AUTO_STYLES.len());
        out.push_str(&prefix[..close]);
        out.push_str(DRIN_ODT_AUTO_STYLES);
        out.push_str(&prefix[close..]);
        return out;
    }
    if let Some(body) = prefix.find("<office:body") {
        let mut out = String::with_capacity(prefix.len() + DRIN_ODT_AUTO_STYLES.len() + 64);
        out.push_str(&prefix[..body]);
        out.push_str("<office:automatic-styles>");
        out.push_str(DRIN_ODT_AUTO_STYLES);
        out.push_str("</office:automatic-styles>");
        out.push_str(&prefix[body..]);
        return out;
    }
    prefix.to_owned()
}

fn append_manifest_entries(man_xml: &str, entries: &[(String, String, &[u8])]) -> Option<String> {
    let close = man_xml.rfind("</manifest:manifest>")?;
    let mut out = String::with_capacity(man_xml.len() + entries.len() * 120);
    out.push_str(&man_xml[..close]);
    for (path, mime, _) in entries {
        out.push_str(&format!(
            r#"<manifest:file-entry manifest:full-path="{}" manifest:media-type="{mime}"/>"#,
            xml::escape(path)
        ));
    }
    out.push_str(&man_xml[close..]);
    Some(out)
}
