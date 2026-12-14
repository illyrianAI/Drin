//! OpenDocument Text (.odt) decoder and encoder.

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
    for name in zip.entry_names() {
        if name.starts_with("Pictures/") || name.starts_with("Object ") {
            media_count += 1;
        }
    }
    let created_by_drin = zip
        .read_entry("meta.xml")?
        .and_then(|b| String::from_utf8(b).ok())
        .is_some_and(|s| s.contains("Drin Office Extension"));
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

    let (doc, drawings) = parse_content_xml(content_xml, &styles);
    let md = doc_to_markdown(&doc);
    let mut warnings = Vec::new();
    let img_total = media_count.max(drawings);
    if img_total > 0 {
        warnings.push(format!("{img_total} embedded image(s)/frame(s) omitted"));
    }
    let lossy = !created_by_drin || !warnings.is_empty();
    Ok(CodecDecoded { text: md, lossy, warnings, title: None })
}

#[derive(Default, Clone)]
struct StyleDef {
    parent: Option<String>,
    bold: bool,
    italic: bool,
    code: bool,
}

#[derive(Default, Clone, Copy)]
struct TextFmt {
    bold: bool,
    italic: bool,
    code: bool,
}

impl TextFmt {
    fn merge(self, other: Self) -> Self {
        Self { bold: self.bold || other.bold, italic: self.italic || other.italic, code: self.code || other.code }
    }
}

#[derive(Default)]
struct OdtStyles {
    text: HashMap<String, StyleDef>,
    list_ordered: HashMap<String, bool>,
}

impl OdtStyles {
    fn resolve(&self, name: &str) -> TextFmt {
        let mut fmt = TextFmt::default();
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
                "DrinCode" | "Source_20_Text" => fmt.code = true,
                _ => {}
            }
            if let Some(def) = self.text.get(id) {
                fmt.bold |= def.bold;
                fmt.italic |= def.italic;
                fmt.code |= def.code;
                cur = def.parent.as_deref();
            } else {
                break;
            }
        }
        fmt
    }
}

pub(crate) fn is_mono_font(font: &str) -> bool {
    let f = font.to_ascii_lowercase();
    f.contains("mono")
        || f.contains("courier")
        || f.contains("consolas")
        || f.contains("menlo")
        || f.contains("code")
        || f.contains("fixed")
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

#[derive(Default)]
struct OdtTableState {
    rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    in_cell: bool,
    cell_text: String,
}

#[derive(Default)]
struct OdtParaState {
    heading_level: Option<u8>,
    base_fmt: TextFmt,
    inlines: Vec<Inline>,
}

struct OdtLinkState {
    url: String,
    text: String,
}

fn parse_content_xml(xml_str: &str, styles: &OdtStyles) -> (Doc, usize) {
    let mut blocks = Vec::new();
    let mut drawings = 0usize;
    let mut in_body = false;

    let mut list_stack: Vec<bool> = Vec::new();
    let mut table_stack: Vec<OdtTableState> = Vec::new();
    let mut para_stack: Vec<OdtParaState> = Vec::new();
    let mut span_stack: Vec<TextFmt> = Vec::new();
    let mut link_stack: Vec<OdtLinkState> = Vec::new();

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "office:text" if !empty => in_body = true,
                "draw:frame" | "draw:image" => drawings += 1,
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
                "table:table-cell" if !empty => {
                    if let Some(tbl) = table_stack.last_mut() {
                        tbl.in_cell = true;
                        tbl.cell_text.clear();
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
                        para_stack.push(OdtParaState { heading_level: Some(level), base_fmt, inlines: Vec::new() });
                    }
                }
                "text:p" if in_body && !empty => {
                    if para_stack.len() < 32 {
                        let base_fmt =
                            xml::attr(&attrs, "text:style-name").map(|n| styles.resolve(n)).unwrap_or_default();
                        para_stack.push(OdtParaState { heading_level: None, base_fmt, inlines: Vec::new() });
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
                        link_stack.push(OdtLinkState { url: url.to_owned(), text: String::new() });
                    }
                }
                "text:s" if !para_stack.is_empty() => {
                    let count =
                        xml::attr(&attrs, "text:c").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).clamp(1, 256);
                    let spaces = " ".repeat(count);
                    if let Some(link) = link_stack.last_mut() {
                        link.text.push_str(&spaces);
                    } else if let Some(p) = para_stack.last_mut() {
                        p.inlines.push(Inline::Text(spaces));
                    }
                }
                "text:tab" if !para_stack.is_empty() => {
                    if let Some(link) = link_stack.last_mut() {
                        link.text.push('\t');
                    } else if let Some(p) = para_stack.last_mut() {
                        p.inlines.push(Inline::Text("\t".into()));
                    }
                }
                "text:line-break" if !para_stack.is_empty() => {
                    if let Some(p) = para_stack.last_mut() {
                        p.inlines.push(Inline::LineBreak);
                    }
                }
                _ => {}
            },
            Event::Text(t) if !para_stack.is_empty() => {
                if let Some(link) = link_stack.last_mut() {
                    link.text.push_str(&t);
                } else if let Some(p) = para_stack.last_mut() {
                    let span_fmt = span_stack.last().copied().unwrap_or_default();
                    let fmt = p.base_fmt.merge(span_fmt);
                    if fmt.code {
                        p.inlines.push(Inline::Code(t));
                    } else if fmt.bold && fmt.italic {
                        p.inlines.push(Inline::BoldItalic(t));
                    } else if fmt.bold {
                        p.inlines.push(Inline::Bold(t));
                    } else if fmt.italic {
                        p.inlines.push(Inline::Italic(t));
                    } else {
                        p.inlines.push(Inline::Text(t));
                    }
                }
            }
            Event::End(name) => match name {
                "office:text" => in_body = false,
                "text:list" => {
                    list_stack.pop();
                }
                "text:span" => {
                    span_stack.pop();
                }
                "text:a" => {
                    if let Some(link) = link_stack.pop() {
                        if let Some(p) = para_stack.last_mut() {
                            let text = if link.text.is_empty() { link.url.clone() } else { link.text };
                            p.inlines.push(Inline::Link { text, url: link.url });
                        }
                    }
                }
                "text:h" | "text:p" => {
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
                            if let Some(level) = p.heading_level {
                                blocks.push(Block::Heading { level, inlines: p.inlines });
                            } else if let Some(&is_ordered) = list_stack.last() {
                                if is_ordered {
                                    if let Some(Block::OrderedList(list)) = blocks.last_mut() {
                                        list.push(p.inlines);
                                    } else {
                                        blocks.push(Block::OrderedList(vec![p.inlines]));
                                    }
                                } else if let Some(Block::BulletList(list)) = blocks.last_mut() {
                                    list.push(p.inlines);
                                } else {
                                    blocks.push(Block::BulletList(vec![p.inlines]));
                                }
                            } else {
                                blocks.push(Block::Paragraph(p.inlines));
                            }
                        }
                    }
                }
                "table:table-cell" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if tbl.in_cell {
                            tbl.in_cell = false;
                            tbl.current_row.push(std::mem::take(&mut tbl.cell_text));
                        }
                    }
                }
                "table:table-row" => {
                    if let Some(tbl) = table_stack.last_mut() {
                        if !tbl.current_row.is_empty() {
                            tbl.rows.push(std::mem::take(&mut tbl.current_row));
                        }
                    }
                }
                "table:table" => {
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
            _ => {}
        }
    }
    (Doc { blocks }, drawings)
}

/// Encodes `markdown` into an `.odt` archive, patching `content.xml` in-place inside
/// `original_odt` when present so `Pictures/*`, `styles.xml`, `<office:automatic-styles>`,
/// namespaces, `META-INF/manifest.xml`, and `mimetype` survive edit+save.
pub fn encode_preserving(markdown: &str, original_odt: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let Some(orig_bytes) = original_odt else {
        return encode(markdown);
    };
    let Ok(mut zip) = ZipReader::parse(orig_bytes) else {
        return encode(markdown);
    };
    let Ok(Some(content_bytes)) = zip.read_entry("content.xml") else {
        return encode(markdown);
    };
    let Ok(orig_xml) = std::str::from_utf8(&content_bytes) else {
        return encode(markdown);
    };
    let Some((prefix, suffix)) = split_office_text(orig_xml) else {
        return encode(markdown);
    };

    let doc = markdown_to_doc(markdown);
    let mut new_content = String::with_capacity(orig_xml.len().max(256));
    new_content.push_str(&prefix);
    write_odt_blocks(&mut new_content, &doc);
    new_content.push_str(&suffix);
    zip_io::patch_entry(orig_bytes, "content.xml", new_content.as_bytes())
}

pub fn encode(md: &str) -> Result<Vec<u8>, String> {
    let doc = markdown_to_doc(md);
    let mut content = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" office:version="1.2"><office:automatic-styles><style:style style:name="DrinBold" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="DrinItalic" style:family="text"><style:text-properties fo:font-style="italic"/></style:style><style:style style:name="DrinBoldItalic" style:family="text"><style:text-properties fo:font-weight="bold" fo:font-style="italic"/></style:style><style:style style:name="DrinCode" style:family="text"><style:text-properties style:font-name="Courier New" style:font-pitch="fixed"/></style:style><text:list-style style:name="DrinBullet"><text:list-level-style-bullet text:level="1" text:bullet-char="•"/></text:list-style><text:list-style style:name="DrinOrdered"><text:list-level-style-number text:level="1" style:num-format="1" style:num-suffix="."/></text:list-style></office:automatic-styles><office:body><office:text>"#,
    );
    write_odt_blocks(&mut content, &doc);
    content.push_str("</office:text></office:body></office:document-content>");

    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/></manifest:manifest>"#;
    let meta = r#"<?xml version="1.0" encoding="UTF-8"?><office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" office:version="1.2"><office:meta><meta:generator>Drin Office Extension</meta:generator></office:meta></office:document-meta>"#;

    let mut zip = ZipWriter::new();
    // ODF spec requires `mimetype` first and stored uncompressed.
    zip.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
    zip.add_deflated("META-INF/manifest.xml", manifest.as_bytes());
    zip.add_deflated("meta.xml", meta.as_bytes());
    zip.add_deflated("content.xml", content.as_bytes());
    Ok(zip.finish())
}

fn write_odt_blocks(content: &mut String, doc: &Doc) {
    for block in &doc.blocks {
        match block {
            Block::Heading { level, inlines } => {
                content.push_str(&format!(r#"<text:h text:outline-level="{}">"#, (*level).clamp(1, 6)));
                write_odt_inlines(content, inlines);
                content.push_str("</text:h>");
            }
            Block::Paragraph(inlines) | Block::Quote(inlines) => {
                content.push_str("<text:p>");
                write_odt_inlines(content, inlines);
                content.push_str("</text:p>");
            }
            Block::BulletList(items) => {
                content.push_str(r#"<text:list text:style-name="DrinBullet">"#);
                for item in items {
                    content.push_str("<text:list-item><text:p>");
                    write_odt_inlines(content, item);
                    content.push_str("</text:p></text:list-item>");
                }
                content.push_str("</text:list>");
            }
            Block::OrderedList(items) => {
                content.push_str(r#"<text:list text:style-name="DrinOrdered">"#);
                for item in items {
                    content.push_str("<text:list-item><text:p>");
                    write_odt_inlines(content, item);
                    content.push_str("</text:p></text:list-item>");
                }
                content.push_str("</text:list>");
            }
            Block::Code { code, .. } => {
                for line in code.lines() {
                    content.push_str(r#"<text:p><text:span text:style-name="DrinCode">"#);
                    content.push_str(&xml::escape(line));
                    content.push_str("</text:span></text:p>");
                }
            }
            Block::Table { headers, rows } => {
                content.push_str("<table:table>");
                write_odt_row(content, headers);
                for row in rows {
                    write_odt_row(content, row);
                }
                content.push_str("</table:table>");
            }
            Block::Rule => content.push_str("<text:p>---</text:p>"),
        }
    }
}

pub(crate) fn split_office_text(xml_str: &str) -> Option<(String, String)> {
    let mut search = 0;
    while let Some(rel) = xml_str[search..].find("<office:text") {
        let start = search + rel;
        let after = &xml_str[start + "<office:text".len()..];
        if after.starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace()) {
            let open_rel = crate::xml::find_tag_close(&xml_str[start..])?;
            let open_end = start + open_rel;
            let open_tag = &xml_str[start..=open_end];
            if open_tag.ends_with("/>") {
                let mut prefix = String::with_capacity(open_end);
                prefix.push_str(&xml_str[..open_end - 1]);
                prefix.push('>');
                let mut suffix = String::from("</office:text>");
                suffix.push_str(&xml_str[open_end + 1..]);
                return Some((prefix, suffix));
            }
            let close_rel = xml_str[open_end + 1..].rfind("</office:text>")?;
            let close_start = open_end + 1 + close_rel;
            return Some((xml_str[..=open_end].to_owned(), xml_str[close_start..].to_owned()));
        }
        search = start + "<office:text".len();
    }
    None
}

fn write_odt_inlines(out: &mut String, inlines: &[Inline]) {
    for item in inlines {
        match item {
            Inline::Text(s) => out.push_str(&xml::escape(s)),
            Inline::Bold(s) => {
                out.push_str(r#"<text:span text:style-name="DrinBold">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</text:span>");
            }
            Inline::Italic(s) => {
                out.push_str(r#"<text:span text:style-name="DrinItalic">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</text:span>");
            }
            Inline::BoldItalic(s) => {
                out.push_str(r#"<text:span text:style-name="DrinBoldItalic">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</text:span>");
            }
            Inline::Code(s) => {
                out.push_str(r#"<text:span text:style-name="DrinCode">"#);
                out.push_str(&xml::escape(s));
                out.push_str("</text:span>");
            }
            Inline::Link { text, url } => {
                out.push_str(&format!(r#"<text:a xlink:type="simple" xlink:href="{}">"#, xml::escape(url)));
                out.push_str(&xml::escape(text));
                out.push_str("</text:a>");
            }
            Inline::LineBreak => out.push_str("<text:line-break/>"),
        }
    }
}

fn write_odt_row(out: &mut String, cells: &[String]) {
    out.push_str("<table:table-row>");
    for cell in cells {
        out.push_str("<table:table-cell><text:p>");
        out.push_str(&xml::escape(cell));
        out.push_str("</text:p></table:table-cell>");
    }
    out.push_str("</table:table-row>");
}
