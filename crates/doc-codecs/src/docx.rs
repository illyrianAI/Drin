//! OOXML Word (.docx) decoder and encoder.

use super::CodecDecoded;
use super::{
    model::{doc_to_markdown, markdown_to_doc, plain_text, Block, Doc, Inline},
    xml::{self, Event},
    zip_io::{self, ZipReader, ZipWriter},
};
use std::collections::HashMap;

pub fn decode(bytes: &[u8]) -> Result<CodecDecoded, String> {
    let mut zip = ZipReader::parse(bytes)?;
    let mut media_count = 0usize;
    let mut has_comments = false;
    let mut has_headers_footers = false;
    let mut created_by_drin = false;
    for name in zip.entry_names() {
        if name.starts_with("word/media/") {
            media_count += 1;
        } else if name == "word/comments.xml" {
            has_comments = true;
        } else if name.starts_with("word/header") || name.starts_with("word/footer") {
            has_headers_footers = true;
        }
    }
    if let Some(core_bytes) = zip.read_entry("docProps/core.xml")? {
        if let Ok(core_xml) = std::str::from_utf8(&core_bytes) {
            if core_xml.contains("Drin Office Extension") {
                created_by_drin = true;
            }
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

    let (doc, drawings) = parse_document_xml(doc_xml, &rels, &styles, &numbering);
    let md = doc_to_markdown(&doc);

    let mut warnings = Vec::new();
    let img_total = media_count.max(drawings);
    if img_total > 0 {
        warnings.push(format!("{img_total} embedded image(s)/drawing(s) omitted"));
    }
    if has_comments {
        warnings.push("comments are not preserved".into());
    }
    if has_headers_footers {
        warnings.push("headers/footers are not preserved".into());
    }
    let lossy = !created_by_drin || !warnings.is_empty();
    Ok(CodecDecoded { text: md, lossy, warnings, title: None })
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
}

#[derive(Default, Clone, Copy)]
struct ResolvedStyle {
    heading: Option<u8>,
    is_quote: bool,
    is_code: bool,
    bold: bool,
    italic: bool,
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
            cur_id = info.based_on.as_deref();
        } else {
            break;
        }
    }
    res
}

pub(crate) fn heading_from_name(name: &str) -> Option<u8> {
    let lower = name.trim().to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    for prefix in ["heading", "titre", "überschrift", "encabezado"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if let Ok(n) = rest.trim().parse::<u8>() {
                return Some(n.clamp(1, 6));
            }
        }
    }
    None
}

fn parse_numbering(xml_str: &str) -> HashMap<String, bool> {
    let mut abstract_ordered: HashMap<String, bool> = HashMap::new();
    let mut num_to_abstract: HashMap<String, String> = HashMap::new();
    let mut cur_abstract: Option<String> = None;
    let mut cur_lvl_zero = false;
    let mut cur_num: Option<String> = None;

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "w:abstractNum" if !empty => {
                    cur_abstract = xml::attr(&attrs, "w:abstractNumId").map(str::to_owned);
                    cur_lvl_zero = false;
                }
                "w:lvl" if cur_abstract.is_some() => {
                    cur_lvl_zero = xml::attr(&attrs, "w:ilvl") == Some("0");
                }
                "w:numFmt" if cur_abstract.is_some() => {
                    if let (Some(abs_id), Some(val)) = (&cur_abstract, xml::attr(&attrs, "w:val")) {
                        let is_ordered = !matches!(val, "bullet" | "none");
                        if cur_lvl_zero || !abstract_ordered.contains_key(abs_id) {
                            abstract_ordered.insert(abs_id.clone(), is_ordered);
                        }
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
            Event::End("w:abstractNum") => {
                cur_abstract = None;
                cur_lvl_zero = false;
            }
            Event::End("w:lvl") => cur_lvl_zero = false,
            Event::End("w:num") => cur_num = None,
            _ => {}
        }
    }

    num_to_abstract
        .into_iter()
        .filter_map(|(num_id, abs_id)| abstract_ordered.get(&abs_id).map(|&ordered| (num_id, ordered)))
        .collect()
}

pub(crate) fn parse_rels(xml_str: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for ev in xml::tokenize(xml_str) {
        if let Event::Start { name: "Relationship", attrs, .. } = ev {
            if let (Some(id), Some(target)) = (xml::attr(&attrs, "Id"), xml::attr(&attrs, "Target")) {
                map.insert(id.to_owned(), target.to_owned());
            }
        }
    }
    map
}

pub(crate) fn is_mono_font(font: &str) -> bool {
    let f = font.to_ascii_lowercase();
    f.contains("mono") || f.contains("courier") || f.contains("consolas") || f.contains("menlo") || f.contains("code")
}

#[derive(Default)]
struct TableState {
    rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    in_cell: bool,
    cell_text: String,
}

#[derive(Default)]
struct ParaState {
    heading: Option<u8>,
    is_list: bool,
    num_id: Option<String>,
    is_quote: bool,
    is_code: bool,
    inlines: Vec<Inline>,
}

#[derive(Default)]
struct RunState {
    bold: bool,
    italic: bool,
    code: bool,
    text: String,
    in_t: bool,
}

struct LinkState {
    url: String,
    text: String,
}

fn parse_document_xml(
    xml_str: &str,
    rels: &HashMap<String, String>,
    styles: &HashMap<String, StyleInfo>,
    numbering: &HashMap<String, bool>,
) -> (Doc, usize) {
    let events = xml::tokenize(xml_str);
    let mut blocks: Vec<Block> = Vec::new();
    let mut drawings = 0usize;

    let mut table_stack: Vec<TableState> = Vec::new();
    let mut para_stack: Vec<ParaState> = Vec::new();
    let mut run_stack: Vec<RunState> = Vec::new();
    let mut link_stack: Vec<LinkState> = Vec::new();
    let mut in_num_pr = false;
    let mut fallback_depth = 0usize;

    for ev in events {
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
                "w:drawing" | "w:pict" => drawings += 1,
                "w:tbl" if !empty => {
                    if table_stack.len() < 32 {
                        table_stack.push(TableState::default());
                    }
                }
                "w:tr" if !empty => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.current_row.clear();
                    }
                }
                "w:tc" if !empty => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.in_cell = true;
                        tbl.cell_text.clear();
                    }
                }
                "w:p" if !empty => {
                    if para_stack.len() < 32 {
                        para_stack.push(ParaState::default());
                    }
                }
                "w:pStyle" => {
                    if let (Some(p), Some(val)) = (para_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        let resolved = resolve_style(val, styles);
                        if resolved.heading.is_some() {
                            p.heading = resolved.heading;
                        }
                        if resolved.is_quote {
                            p.is_quote = true;
                        }
                        if resolved.is_code {
                            p.is_code = true;
                        }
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
                "w:numId" if in_num_pr => {
                    if let (Some(p), Some(val)) = (para_stack.last_mut(), xml::attr(&attrs, "w:val")) {
                        p.num_id = Some(val.to_owned());
                    }
                }
                "w:hyperlink" if !empty && !para_stack.is_empty() => {
                    if let Some(url) = xml::attr(&attrs, "r:id").and_then(|id| rels.get(id)).cloned() {
                        link_stack.push(LinkState { url, text: String::new() });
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
                        r.bold |= resolved.bold;
                        r.italic |= resolved.italic;
                        r.code |= resolved.is_code;
                    }
                }
                "w:b" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.bold = xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                    }
                }
                "w:i" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.italic =
                            xml::attr(&attrs, "w:val") != Some("0") && xml::attr(&attrs, "w:val") != Some("false");
                    }
                }
                "w:rFonts" => {
                    if let Some(r) = run_stack.last_mut() {
                        if let Some(font) = xml::attr(&attrs, "w:ascii").or_else(|| xml::attr(&attrs, "w:hAnsi")) {
                            if is_mono_font(font) {
                                r.code = true;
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
                        r.text.push('\n');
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
                        r.text.push_str(&t);
                    }
                }
            }
            Event::End(name) => match name {
                "w:numPr" => in_num_pr = false,
                "w:t" => {
                    if let Some(r) = run_stack.last_mut() {
                        r.in_t = false;
                    }
                }
                "w:r" => {
                    if let Some(r) = run_stack.pop() {
                        if !r.text.is_empty() {
                            if let Some(link) = link_stack.last_mut() {
                                link.text.push_str(&r.text);
                            } else if let Some(p) = para_stack.last_mut() {
                                if r.code {
                                    p.inlines.push(Inline::Code(r.text));
                                } else if r.bold && r.italic {
                                    p.inlines.push(Inline::BoldItalic(r.text));
                                } else if r.bold {
                                    p.inlines.push(Inline::Bold(r.text));
                                } else if r.italic {
                                    p.inlines.push(Inline::Italic(r.text));
                                } else {
                                    p.inlines.push(Inline::Text(r.text));
                                }
                            }
                        }
                    }
                }
                "w:hyperlink" => {
                    if let Some(link) = link_stack.pop() {
                        if let Some(p) = para_stack.last_mut() {
                            let text = if link.text.is_empty() { link.url.clone() } else { link.text };
                            p.inlines.push(Inline::Link { text, url: link.url });
                        }
                    }
                }
                "w:p" => {
                    if let Some(p) = para_stack.pop() {
                        let in_cell = table_stack.last().is_some_and(|t| t.in_cell) && para_stack.is_empty();
                        if in_cell {
                            if let Some(tbl) = table_stack.last_mut() {
                                let txt = plain_text(&p.inlines);
                                if !tbl.cell_text.is_empty() && !txt.is_empty() {
                                    tbl.cell_text.push(' ');
                                }
                                tbl.cell_text.push_str(txt.trim());
                            }
                        } else if !p.inlines.is_empty() {
                            if let Some(level) = p.heading {
                                blocks.push(Block::Heading { level, inlines: p.inlines });
                            } else if p.is_code {
                                let line = plain_text(&p.inlines);
                                if let Some(Block::Code { code, .. }) = blocks.last_mut() {
                                    code.push('\n');
                                    code.push_str(&line);
                                } else {
                                    blocks.push(Block::Code { lang: String::new(), code: line });
                                }
                            } else if p.is_list {
                                let is_ordered =
                                    p.num_id.as_deref().and_then(|id| numbering.get(id).copied()).unwrap_or(false);
                                if is_ordered {
                                    if let Some(Block::OrderedList(items)) = blocks.last_mut() {
                                        items.push(p.inlines);
                                    } else {
                                        blocks.push(Block::OrderedList(vec![p.inlines]));
                                    }
                                } else if let Some(Block::BulletList(items)) = blocks.last_mut() {
                                    items.push(p.inlines);
                                } else {
                                    blocks.push(Block::BulletList(vec![p.inlines]));
                                }
                            } else if p.is_quote {
                                blocks.push(Block::Quote(p.inlines));
                            } else {
                                blocks.push(Block::Paragraph(p.inlines));
                            }
                        }
                    }
                }
                "w:tc" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if tbl.in_cell {
                            tbl.in_cell = false;
                            tbl.current_row.push(std::mem::take(&mut tbl.cell_text));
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
                    if let Some(mut tbl) = table_stack.pop() {
                        if !tbl.rows.is_empty() {
                            if let Some(outer) = table_stack.last_mut() {
                                if outer.in_cell {
                                    let flat: Vec<String> = tbl.rows.into_iter().map(|r| r.join(" | ")).collect();
                                    if !outer.cell_text.is_empty() {
                                        outer.cell_text.push(' ');
                                    }
                                    outer.cell_text.push_str(&flat.join("; "));
                                    continue;
                                }
                            }
                            let headers = tbl.rows.remove(0);
                            blocks.push(Block::Table { headers, rows: tbl.rows });
                        }
                    }
                }
                _ => {}
            },
        }
    }
    (Doc { blocks }, drawings)
}

/// Encodes `markdown` into a `.docx` archive, patching `word/document.xml` in-place inside
/// `original_docx` when present so embedded media, styles, numbering, headers, footers, themes,
/// comments, and trailing `<w:sectPr>` page layout survive edit+save.
pub fn encode_preserving(markdown: &str, original_docx: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let Some(orig_bytes) = original_docx else {
        return encode(markdown);
    };
    let Ok(mut zip) = ZipReader::parse(orig_bytes) else {
        return encode(markdown);
    };
    let Ok(Some(doc_bytes)) = zip.read_entry("word/document.xml") else {
        return encode(markdown);
    };
    let Ok(orig_xml) = std::str::from_utf8(&doc_bytes) else {
        return encode(markdown);
    };
    let Some((doc_open, sect_pr)) = extract_document_envelope(orig_xml) else {
        return encode(markdown);
    };

    let orig_rels_xml =
        zip.read_entry("word/_rels/document.xml.rels").ok().flatten().and_then(|b| String::from_utf8(b).ok());
    let next_rid = orig_rels_xml.as_deref().map_or(10, max_numeric_rid).saturating_add(1).max(10);

    let doc = markdown_to_doc(markdown);
    let mut new_xml = String::with_capacity(orig_xml.len().max(256));
    new_xml.push_str(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#);
    new_xml.push_str(doc_open);
    new_xml.push_str("<w:body>");
    let mut new_rels: Vec<(String, String)> = Vec::new();
    write_body_blocks(&mut new_xml, &doc, &mut new_rels, next_rid);
    new_xml.push_str(sect_pr);
    new_xml.push_str("</w:body></w:document>");

    if !new_rels.is_empty() {
        if let Some(existing_rels) = orig_rels_xml {
            if let Some(updated_rels) = append_hyperlink_rels(&existing_rels, &new_rels) {
                return zip_io::patch_entries(
                    orig_bytes,
                    &[
                        ("word/document.xml", new_xml.as_bytes()),
                        ("word/_rels/document.xml.rels", updated_rels.as_bytes()),
                    ],
                );
            }
        }
    }
    zip_io::patch_entry(orig_bytes, "word/document.xml", new_xml.as_bytes())
}

pub fn encode(md: &str) -> Result<Vec<u8>, String> {
    let doc = markdown_to_doc(md);
    let mut body = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>"#,
    );
    let mut rels: Vec<(String, String)> = Vec::new();
    write_body_blocks(&mut body, &doc, &mut rels, 10);
    body.push_str("</w:body></w:document>");

    let mut rels_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    for (id, target) in &rels {
        rels_xml.push_str(&format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="{}" TargetMode="External"/>"#,
            xml::escape(target)
        ));
    }
    rels_xml.push_str("</Relationships>");

    let styles_xml = build_styles_xml();
    let numbering_xml = build_numbering_xml();
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#;
    let core_props = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Drin Office Extension</dc:creator></cp:coreProperties>"#;

    let mut zip = ZipWriter::new();
    zip.add_deflated("[Content_Types].xml", content_types.as_bytes());
    zip.add_deflated("_rels/.rels", root_rels.as_bytes());
    zip.add_deflated("docProps/core.xml", core_props.as_bytes());
    zip.add_deflated("word/document.xml", body.as_bytes());
    zip.add_deflated("word/styles.xml", styles_xml.as_bytes());
    zip.add_deflated("word/numbering.xml", numbering_xml.as_bytes());
    zip.add_deflated("word/_rels/document.xml.rels", rels_xml.as_bytes());
    Ok(zip.finish())
}

fn write_body_blocks(body: &mut String, doc: &Doc, rels: &mut Vec<(String, String)>, next_rid: usize) {
    for block in &doc.blocks {
        match block {
            Block::Heading { level, inlines } => {
                body.push_str(&format!(r#"<w:p><w:pPr><w:pStyle w:val="Heading{}"/></w:pPr>"#, (*level).clamp(1, 6)));
                write_runs(body, inlines, rels, next_rid);
                body.push_str("</w:p>");
            }
            Block::Paragraph(inlines) => {
                body.push_str("<w:p>");
                write_runs(body, inlines, rels, next_rid);
                body.push_str("</w:p>");
            }
            Block::BulletList(items) => {
                for item in items {
                    body.push_str(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>"#);
                    write_runs(body, item, rels, next_rid);
                    body.push_str("</w:p>");
                }
            }
            Block::OrderedList(items) => {
                for item in items {
                    body.push_str(r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr>"#);
                    write_runs(body, item, rels, next_rid);
                    body.push_str("</w:p>");
                }
            }
            Block::Code { code, .. } => {
                for line in code.lines() {
                    body.push_str(r#"<w:p><w:pPr><w:pStyle w:val="Code"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/></w:rPr><w:t xml:space="preserve">"#);
                    body.push_str(&xml::escape(line));
                    body.push_str("</w:t></w:r></w:p>");
                }
            }
            Block::Quote(inlines) => {
                body.push_str(r#"<w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>"#);
                write_runs(body, inlines, rels, next_rid);
                body.push_str("</w:p>");
            }
            Block::Table { headers, rows } => {
                let cols = headers.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
                let col_w = 9360 / cols;
                body.push_str(
                    r#"<w:tbl><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tblBorders></w:tblPr><w:tblGrid>"#,
                );
                for _ in 0..cols {
                    body.push_str(&format!(r#"<w:gridCol w:w="{col_w}"/>"#));
                }
                body.push_str("</w:tblGrid>");
                write_tbl_row(body, headers, cols, true);
                for row in rows {
                    write_tbl_row(body, row, cols, false);
                }
                body.push_str("</w:tbl>");
            }
            Block::Rule => {
                body.push_str(r#"<w:p><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="auto"/></w:pBdr></w:pPr></w:p>"#);
            }
        }
    }
}

pub(crate) fn extract_document_envelope(xml_str: &str) -> Option<(&str, &str)> {
    let doc_start = xml_str.find("<w:document")?;
    let after = &xml_str[doc_start + "<w:document".len()..];
    if !after.starts_with(|c: char| c == '>' || c.is_ascii_whitespace()) {
        return None;
    }
    let open_end = crate::xml::find_tag_close(&xml_str[doc_start..])?;
    let doc_open = &xml_str[doc_start..=doc_start + open_end];

    let body_close = xml_str.rfind("</w:body>")?;
    let before_close = xml_str[..body_close].trim_end();
    let sect_pr = if before_close.ends_with("</w:sectPr>") {
        before_close
            .rfind("<w:sectPr")
            .filter(|&start| {
                before_close[start + "<w:sectPr".len()..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace())
            })
            .map_or("", |start| &before_close[start..])
    } else if before_close.ends_with("/>") {
        before_close
            .rfind('<')
            .filter(|&start| {
                let tag = &before_close[start..];
                tag.starts_with("<w:sectPr")
                    && tag["<w:sectPr".len()..].starts_with(|c: char| c == '/' || c.is_ascii_whitespace())
            })
            .map_or("", |start| &before_close[start..])
    } else {
        ""
    };
    Some((doc_open, sect_pr))
}

pub(crate) fn max_numeric_rid(rels_xml: &str) -> usize {
    let mut max_id = 0usize;
    for ev in xml::tokenize(rels_xml) {
        if let Event::Start { name: "Relationship", attrs, .. } = ev {
            if let Some(num) =
                xml::attr(&attrs, "Id").and_then(|id| id.strip_prefix("rId")).and_then(|n| n.parse().ok())
            {
                max_id = max_id.max(num);
            }
        }
    }
    max_id
}

fn append_hyperlink_rels(rels_xml: &str, new_rels: &[(String, String)]) -> Option<String> {
    let close = rels_xml.rfind("</Relationships>")?;
    let mut out = String::with_capacity(rels_xml.len() + new_rels.len() * 128);
    out.push_str(&rels_xml[..close]);
    for (id, target) in new_rels {
        out.push_str(&format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="{}" TargetMode="External"/>"#,
            xml::escape(target)
        ));
    }
    out.push_str(&rels_xml[close..]);
    Some(out)
}

pub(crate) fn build_styles_xml() -> String {
    let mut s = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#,
    );
    let sizes = [40, 32, 28, 24, 22, 20];
    for (idx, sz) in sizes.iter().enumerate() {
        let level = idx + 1;
        s.push_str(&format!(
            r#"<w:style w:type="paragraph" w:styleId="Heading{level}"><w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:pPr><w:outlineLvl w:val="{idx}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{sz}"/></w:rPr></w:style>"#
        ));
    }
    s.push_str(
        r#"<w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:pPr><w:ind w:left="720"/></w:pPr><w:rPr><w:i/></w:rPr></w:style>"#,
    );
    s.push_str(
        r#"<w:style w:type="paragraph" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="Normal"/><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/><w:sz w:val="20"/></w:rPr></w:style>"#,
    );
    s.push_str("</w:styles>");
    s
}

fn build_numbering_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#
}

fn write_runs(out: &mut String, inlines: &[Inline], rels: &mut Vec<(String, String)>, next_rid: usize) {
    for item in inlines {
        match item {
            Inline::Text(s) => {
                out.push_str(r#"<w:r><w:t xml:space="preserve">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</w:t></w:r>");
            }
            Inline::Bold(s) => {
                out.push_str(r#"<w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</w:t></w:r>");
            }
            Inline::Italic(s) => {
                out.push_str(r#"<w:r><w:rPr><w:i/></w:rPr><w:t xml:space="preserve">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</w:t></w:r>");
            }
            Inline::BoldItalic(s) => {
                out.push_str(r#"<w:r><w:rPr><w:b/><w:i/></w:rPr><w:t xml:space="preserve">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</w:t></w:r>");
            }
            Inline::Code(s) => {
                out.push_str(r#"<w:r><w:rPr><w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/></w:rPr><w:t xml:space="preserve">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</w:t></w:r>");
            }
            Inline::Link { text, url } => {
                let id = format!("rId{}", rels.len() + next_rid);
                rels.push((id.clone(), url.clone()));
                out.push_str(&format!(r#"<w:hyperlink r:id="{id}"><w:r><w:t xml:space="preserve">"#));
                out.push_str(&xml::escape(text));
                out.push_str("</w:t></w:r></w:hyperlink>");
            }
            Inline::LineBreak => out.push_str("<w:r><w:br/></w:r>"),
        }
    }
}

fn write_tbl_row(out: &mut String, cells: &[String], cols: usize, header: bool) {
    out.push_str("<w:tr>");
    if header {
        out.push_str("<w:trPr><w:tblHeader/></w:trPr>");
    }
    for i in 0..cols {
        let cell = cells.get(i).map(String::as_str).unwrap_or("");
        out.push_str("<w:tc><w:p><w:r>");
        if header {
            out.push_str("<w:rPr><w:b/></w:rPr>");
        }
        out.push_str(r#"<w:t xml:space="preserve">"#);
        out.push_str(&xml::escape(cell));
        out.push_str("</w:t></w:r></w:p></w:tc>");
    }
    out.push_str("</w:tr>");
}
