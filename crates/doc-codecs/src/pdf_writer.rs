//! Clean multi-page PDF 1.4 generator from Markdown (Type1 standard fonts, A4 layout).

const PAGE_W: f32 = 595.0; // A4 width in pt
const PAGE_H: f32 = 842.0; // A4 height in pt
const MARGIN: f32 = 54.0;
const CONTENT_W: f32 = PAGE_W - 2.0 * MARGIN;

#[derive(Clone, Copy)]
enum Font {
    Regular,
    Bold,
    Mono,
    Italic,
}

impl Font {
    fn tag(self) -> &'static str {
        match self {
            Font::Regular => "/F1",
            Font::Bold => "/F2",
            Font::Mono => "/F3",
            Font::Italic => "/F4",
        }
    }
}

struct DrawnLine {
    font: Font,
    size: f32,
    leading: f32,
    indent: f32,
    text: String,
    page_break: bool,
}

pub fn encode(md: &str) -> Result<Vec<u8>, String> {
    encode_with_warnings(md).map(|(bytes, _)| bytes)
}

/// Generates a rich multi-page PDF 1.4 directly from a [`super::rich::RichDoc`], preserving
/// inline bold/italic/bold-italic/code styles, colors, alignment, drawn table grids, horizontal
/// rules vs. explicit page breaks, clickable hyperlinks, and embedded JPEG images.
pub fn encode_rich(doc: &super::rich::RichDoc) -> Result<Vec<u8>, String> {
    use super::rich::{RichBlock, TextAlign};
    let mut page_streams: Vec<Vec<u8>> = Vec::new();
    let mut page_links: Vec<Vec<([f32; 4], String)>> = Vec::new();
    let mut cur_stream = String::new();
    let mut cur_links: Vec<([f32; 4], String)> = Vec::new();
    let mut y = PAGE_H - MARGIN;

    // Collect embeddable JPEG images as XObjects.
    let mut jpeg_images: Vec<(String, String, u32, u32, &[u8])> = Vec::new();
    for (idx, asset) in doc.media.iter().enumerate() {
        if asset.mime == "image/jpeg" {
            if let Some((w, h)) = probe_jpeg_dims(&asset.bytes) {
                jpeg_images.push((asset.id.clone(), format!("Im{}", idx + 1), w, h, &asset.bytes));
            }
        }
    }

    let flush_page = |cur_stream: &mut String,
                      cur_links: &mut Vec<([f32; 4], String)>,
                      page_streams: &mut Vec<Vec<u8>>,
                      page_links: &mut Vec<Vec<([f32; 4], String)>>| {
        page_streams.push(std::mem::take(cur_stream).into_bytes());
        page_links.push(std::mem::take(cur_links));
    };

    for block in doc.blocks.iter() {
        match block {
            RichBlock::PageBreak => {
                if !cur_stream.is_empty() {
                    flush_page(&mut cur_stream, &mut cur_links, &mut page_streams, &mut page_links);
                    y = PAGE_H - MARGIN;
                }
            }
            RichBlock::Rule => {
                if y - 16.0 < MARGIN {
                    flush_page(&mut cur_stream, &mut cur_links, &mut page_streams, &mut page_links);
                    y = PAGE_H - MARGIN;
                }
                y -= 10.0;
                cur_stream.push_str(&format!(
                    "q\n0.7 0.7 0.7 RG\n0.75 w\n{MARGIN:.1} {y:.1} m {:.1} {y:.1} l S\nQ\n",
                    PAGE_W - MARGIN
                ));
                y -= 8.0;
            }
            RichBlock::Heading { level, align, runs } => {
                let (size, leading) = match level {
                    1 => (20.0, 28.0),
                    2 => (16.0, 23.0),
                    3 => (13.5, 19.0),
                    _ => (12.0, 17.0),
                };
                draw_rich_runs_block(
                    runs,
                    size,
                    leading,
                    0.0,
                    true,
                    false,
                    *align,
                    &mut y,
                    &mut cur_stream,
                    &mut cur_links,
                    &mut page_streams,
                    &mut page_links,
                );
                y -= 4.0;
            }
            RichBlock::Paragraph { align, runs } => {
                draw_rich_runs_block(
                    runs,
                    11.0,
                    15.5,
                    0.0,
                    false,
                    false,
                    *align,
                    &mut y,
                    &mut cur_stream,
                    &mut cur_links,
                    &mut page_streams,
                    &mut page_links,
                );
                y -= 5.0;
            }
            RichBlock::Quote { runs } => {
                let start_y = y;
                draw_rich_runs_block(
                    runs,
                    11.0,
                    15.5,
                    16.0,
                    false,
                    true,
                    TextAlign::Left,
                    &mut y,
                    &mut cur_stream,
                    &mut cur_links,
                    &mut page_streams,
                    &mut page_links,
                );
                if start_y > y {
                    cur_stream.push_str(&format!(
                        "q\n0.65 0.65 0.72 RG\n2.0 w\n{:.1} {:.1} m {:.1} {:.1} l S\nQ\n",
                        MARGIN + 6.0,
                        start_y - 2.0,
                        MARGIN + 6.0,
                        y + 2.0
                    ));
                }
                y -= 5.0;
            }
            RichBlock::BulletList(items) => {
                for item in items {
                    let indent = 12.0 + f32::from(item.level.min(5)) * 14.0;
                    let mut pref = vec![super::rich::RichRun::plain("• ")];
                    pref.extend(item.runs.iter().cloned());
                    draw_rich_runs_block(
                        &pref,
                        11.0,
                        15.5,
                        indent,
                        false,
                        false,
                        TextAlign::Left,
                        &mut y,
                        &mut cur_stream,
                        &mut cur_links,
                        &mut page_streams,
                        &mut page_links,
                    );
                }
                y -= 4.0;
            }
            RichBlock::OrderedList(items) => {
                for (idx, item) in items.iter().enumerate() {
                    let indent = 12.0 + f32::from(item.level.min(5)) * 14.0;
                    let mut pref = vec![super::rich::RichRun::plain(format!("{}. ", idx + 1))];
                    pref.extend(item.runs.iter().cloned());
                    draw_rich_runs_block(
                        &pref,
                        11.0,
                        15.5,
                        indent,
                        false,
                        false,
                        TextAlign::Left,
                        &mut y,
                        &mut cur_stream,
                        &mut cur_links,
                        &mut page_streams,
                        &mut page_links,
                    );
                }
                y -= 4.0;
            }
            RichBlock::Code { code, .. } => {
                for raw_line in code.lines() {
                    for wrapped in wrap_text(raw_line, 9.5, true, 10.0) {
                        if y - 13.0 < MARGIN {
                            flush_page(&mut cur_stream, &mut cur_links, &mut page_streams, &mut page_links);
                            y = PAGE_H - MARGIN;
                        }
                        y -= 13.0;
                        cur_stream.push_str("BT\n0.15 0.15 0.18 rg\n/F3 9.5 Tf\n");
                        cur_stream.push_str(&format!("1 0 0 1 {:.1} {:.1} Tm\n(", MARGIN + 10.0, y));
                        let _ = write_pdf_escaped(&mut cur_stream, &wrapped);
                        cur_stream.push_str(") Tj\nET\n");
                    }
                }
                y -= 6.0;
            }
            RichBlock::Table { rows } => {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                let col_w = CONTENT_W / cols as f32;
                let row_h = 18.0f32;
                for (r_idx, row) in rows.iter().enumerate() {
                    if y - row_h < MARGIN {
                        flush_page(&mut cur_stream, &mut cur_links, &mut page_streams, &mut page_links);
                        y = PAGE_H - MARGIN;
                    }
                    let top_y = y;
                    y -= row_h;
                    let is_hdr = r_idx == 0 && row.iter().all(|c| c.header);
                    if is_hdr {
                        cur_stream.push_str(&format!(
                            "q\n0.93 0.94 0.96 rg\n{MARGIN:.1} {y:.1} {CONTENT_W:.1} {row_h:.1} re f\nQ\n"
                        ));
                    }
                    cur_stream.push_str(&format!(
                        "q\n0.72 0.74 0.78 RG\n0.5 w\n{MARGIN:.1} {y:.1} {CONTENT_W:.1} {row_h:.1} re S\n"
                    ));
                    for c in 1..cols {
                        let cx = MARGIN + c as f32 * col_w;
                        cur_stream.push_str(&format!("{cx:.1} {y:.1} m {cx:.1} {top_y:.1} l S\n"));
                    }
                    cur_stream.push_str("Q\n");
                    let max_chars = ((col_w - 8.0) / 5.2).max(4.0) as usize;
                    for (c_idx, cell) in row.iter().enumerate().take(cols) {
                        let txt = cell.plain_text();
                        let shown: String = txt.chars().take(max_chars).collect();
                        let tx = MARGIN + c_idx as f32 * col_w + 4.0;
                        let ty = y + 5.0;
                        let ftag = if is_hdr { "/F2" } else { "/F1" };
                        cur_stream.push_str(&format!("BT\n0 0 0 rg\n{ftag} 9.5 Tf\n1 0 0 1 {tx:.1} {ty:.1} Tm\n("));
                        let _ = write_pdf_escaped(&mut cur_stream, &shown);
                        cur_stream.push_str(") Tj\nET\n");
                    }
                }
                y -= 8.0;
            }
            RichBlock::Image(img) => {
                let target_w = img.width_pt.map_or(320.0, |w| (w as f32).min(CONTENT_W));
                let target_h = img.height_pt.map_or(200.0, |h| (h as f32).min(PAGE_H - 2.0 * MARGIN - 20.0));
                if y - target_h < MARGIN {
                    flush_page(&mut cur_stream, &mut cur_links, &mut page_streams, &mut page_links);
                    y = PAGE_H - MARGIN;
                }
                y -= target_h;
                let x = match img.align {
                    TextAlign::Center => MARGIN + ((CONTENT_W - target_w) * 0.5).max(0.0),
                    TextAlign::Right => PAGE_W - MARGIN - target_w,
                    _ => MARGIN,
                };
                if let Some((_, xname, _, _, _)) = jpeg_images.iter().find(|(id, _, _, _, _)| id == &img.media_id) {
                    cur_stream
                        .push_str(&format!("q\n{target_w:.1} 0 0 {target_h:.1} {x:.1} {y:.1} cm\n/{xname} Do\nQ\n"));
                } else {
                    // Clean bordered placeholder for non-JPEG embedded images when encoded without raster transcoding.
                    cur_stream.push_str(&format!(
                        "q\n0.95 0.95 0.97 rg\n0.7 0.7 0.75 RG\n0.75 w\n{x:.1} {y:.1} {target_w:.1} {target_h:.1} re B\nQ\n"
                    ));
                    let label = if img.alt.is_empty() { "Embedded Image" } else { &img.alt };
                    cur_stream.push_str(&format!(
                        "BT\n0.35 0.35 0.4 rg\n/F4 10.0 Tf\n1 0 0 1 {:.1} {:.1} Tm\n(",
                        x + 8.0,
                        y + target_h * 0.5
                    ));
                    let _ = write_pdf_escaped(&mut cur_stream, label);
                    cur_stream.push_str(") Tj\nET\n");
                }
                y -= 8.0;
            }
        }
    }

    if !cur_stream.is_empty() || page_streams.is_empty() {
        flush_page(&mut cur_stream, &mut cur_links, &mut page_streams, &mut page_links);
    }

    Ok(build_rich_pdf(doc.title.as_deref(), &page_streams, &page_links, &jpeg_images))
}

#[allow(clippy::too_many_arguments)]
fn draw_rich_runs_block(
    runs: &[super::rich::RichRun],
    size: f32,
    leading: f32,
    indent: f32,
    force_bold: bool,
    force_italic: bool,
    align: super::rich::TextAlign,
    y: &mut f32,
    cur_stream: &mut String,
    cur_links: &mut Vec<([f32; 4], String)>,
    page_streams: &mut Vec<Vec<u8>>,
    page_links: &mut Vec<Vec<([f32; 4], String)>>,
) {
    // Word-wrap runs across lines while preserving per-run font style, color, and hyperlinks.
    let avail_w = (CONTENT_W - indent).max(120.0);
    let mut lines: Vec<Vec<(super::rich::RichRun, f32)>> = vec![Vec::new()];
    let mut line_w = 0.0f32;

    for run in runs {
        let char_w = if run.style.code { size * 0.60 } else { size * 0.50 };
        for (l_i, segment) in run.text.split('\n').enumerate() {
            if l_i > 0 {
                lines.push(Vec::new());
                line_w = 0.0;
            }
            for word in segment.split_inclusive(' ') {
                let ww = word.chars().count() as f32 * char_w;
                if line_w > 0.0 && line_w + ww > avail_w {
                    lines.push(Vec::new());
                    line_w = 0.0;
                }
                if let Some(last_line) = lines.last_mut() {
                    if let Some((prev, prev_w)) =
                        last_line.last_mut().filter(|(p, _)| p.style == run.style && p.link == run.link)
                    {
                        prev.text.push_str(word);
                        *prev_w += ww;
                    } else {
                        let mut piece = run.clone();
                        piece.text = word.to_owned();
                        last_line.push((piece, ww));
                    }
                }
                line_w += ww;
            }
        }
    }

    for line in lines {
        if *y - leading < MARGIN {
            page_streams.push(std::mem::take(cur_stream).into_bytes());
            page_links.push(std::mem::take(cur_links));
            *y = PAGE_H - MARGIN;
        }
        *y -= leading;
        let total_w: f32 = line.iter().map(|(_, w)| *w).sum();
        let mut x = match align {
            super::rich::TextAlign::Center => MARGIN + indent + ((avail_w - total_w) * 0.5).max(0.0),
            super::rich::TextAlign::Right => PAGE_W - MARGIN - total_w.min(avail_w),
            _ => MARGIN + indent,
        };
        for (piece, w) in line {
            if piece.text.is_empty() {
                continue;
            }
            let bold = force_bold || piece.style.bold;
            let italic = force_italic || piece.style.italic;
            let ftag = if piece.style.code {
                "/F3"
            } else if bold && italic {
                "/F5"
            } else if bold {
                "/F2"
            } else if italic {
                "/F4"
            } else {
                "/F1"
            };
            let [r, g, b] = piece.style.color.unwrap_or(if piece.link.is_some() { [25, 95, 190] } else { [0, 0, 0] });
            cur_stream.push_str(&format!(
                "BT\n{:.3} {:.3} {:.3} rg\n{ftag} {:.1} Tf\n1 0 0 1 {x:.1} {:.1} Tm\n(",
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                size,
                *y
            ));
            let _ = write_pdf_escaped(cur_stream, &piece.text);
            cur_stream.push_str(") Tj\nET\n");
            if piece.style.underline || piece.link.is_some() {
                cur_stream.push_str(&format!(
                    "q\n{:.3} {:.3} {:.3} RG\n0.6 w\n{x:.1} {:.1} m {:.1} {:.1} l S\nQ\n",
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                    *y - 1.5,
                    x + w,
                    *y - 1.5
                ));
            }
            if piece.style.strike {
                cur_stream.push_str(&format!(
                    "q\n{:.3} {:.3} {:.3} RG\n0.6 w\n{x:.1} {:.1} m {:.1} {:.1} l S\nQ\n",
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                    *y + size * 0.3,
                    x + w,
                    *y + size * 0.3
                ));
            }
            if let Some(url) = piece.link {
                cur_links.push(([x, *y - 2.0, x + w, *y + size], url));
            }
            x += w;
        }
    }
}

fn build_rich_pdf(
    title: Option<&str>,
    page_streams: &[Vec<u8>],
    page_links: &[Vec<([f32; 4], String)>],
    jpeg_images: &[(String, String, u32, u32, &[u8])],
) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0]; // obj 0

    // Reserve IDs:
    // 1: Catalog, 2: Pages, 3..=7: Fonts (F1..F5), 8: Info
    // Next: JPEG XObjects, then Link Annots + Pages + Content streams.
    let mut next_id = 9usize;
    let mut img_ids = Vec::with_capacity(jpeg_images.len());
    for _ in jpeg_images {
        img_ids.push(next_id);
        next_id += 1;
    }
    let mut page_entries = Vec::with_capacity(page_streams.len());
    for links in page_links {
        let mut link_ids = Vec::with_capacity(links.len());
        for _ in links {
            link_ids.push(next_id);
            next_id += 1;
        }
        let page_id = next_id;
        let content_id = next_id + 1;
        next_id += 2;
        page_entries.push((page_id, content_id, link_ids));
    }

    let kids: Vec<String> = page_entries.iter().map(|(pid, _, _)| format!("{pid} 0 R")).collect();
    push_obj(&mut pdf, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(
        &mut pdf,
        &mut offsets,
        2,
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), page_streams.len()).as_bytes(),
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        3,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        4,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        5,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        6,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        7,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-BoldOblique /Encoding /WinAnsiEncoding >>",
    );

    let mut info = String::from("<< /Producer (Drin PDF Extension)");
    if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
        let mut esc = String::new();
        let _ = write_pdf_escaped(&mut esc, t);
        info.push_str(&format!(" /Title ({esc})"));
    }
    info.push_str(" >>");
    push_obj(&mut pdf, &mut offsets, 8, info.as_bytes());

    let mut xobj_res = String::new();
    for ((_, xname, w, h, data), &id) in jpeg_images.iter().zip(&img_ids) {
        xobj_res.push_str(&format!("/{xname} {id} 0 R "));
        let mut body = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            data.len()
        )
        .into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offsets, id, &body);
    }
    let xobj_part = if xobj_res.is_empty() { String::new() } else { format!(" /XObject << {xobj_res}>>") };

    for ((raw_stream, links), (page_id, content_id, link_ids)) in page_streams.iter().zip(page_links).zip(&page_entries)
    {
        for ((rect, url), &aid) in links.iter().zip(link_ids) {
            let mut esc_u = String::new();
            let _ = write_pdf_escaped(&mut esc_u, url);
            let abody = format!(
                "<< /Type /Annot /Subtype /Link /Rect [{:.1} {:.1} {:.1} {:.1}] /Border [0 0 0] /A << /S /URI /URI ({esc_u}) >> >>",
                rect[0], rect[1], rect[2], rect[3]
            );
            push_obj(&mut pdf, &mut offsets, aid, abody.as_bytes());
        }
        let annots_part = if link_ids.is_empty() {
            String::new()
        } else {
            let refs: Vec<String> = link_ids.iter().map(|id| format!("{id} 0 R")).collect();
            format!(" /Annots [{}]", refs.join(" "))
        };
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(raw_stream, 6);
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W:.0} {PAGE_H:.0}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R /F5 7 0 R >>{xobj_part} >>{annots_part} /Contents {content_id} 0 R >>"
        );
        push_obj(&mut pdf, &mut offsets, *page_id, page_dict.as_bytes());
        let mut content_obj = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", compressed.len()).into_bytes();
        content_obj.extend_from_slice(&compressed);
        content_obj.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offsets, *content_id, &content_obj);
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R /Info 8 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n", offsets.len())
            .as_bytes(),
    );
    pdf
}

pub(crate) fn probe_jpeg_dims(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        let marker = *data.get(i)?;
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let seg_len = u16::from_be_bytes([*data.get(i)?, *data.get(i + 1)?]) as usize;
        if seg_len < 2 {
            break;
        }
        if matches!(marker, 0xC0..=0xC2) && i + 7 <= data.len() {
            let h = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
            let w = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
            if w > 0 && h > 0 && w <= 8192 && h <= 8192 {
                return Some((w, h));
            }
        }
        i = i.saturating_add(seg_len);
    }
    None
}

pub fn encode_with_warnings(md: &str) -> Result<(Vec<u8>, Vec<String>), String> {
    let layout = layout_markdown(md);
    let (pages, replaced_count) = paginate(&layout);
    let mut warnings = Vec::new();
    let encode_warning = if replaced_count > 0 {
        let msg = format!("{replaced_count} character(s) outside WinAnsi encoding were replaced with '?' in the PDF");
        warnings.push(msg.clone());
        Some(msg)
    } else {
        None
    };
    Ok((build_pdf(&pages, encode_warning.as_deref()), warnings))
}

fn layout_markdown(md: &str) -> Vec<DrawnLine> {
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw in md.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            for wrapped in wrap_text(raw, 9.5, true, 0.0) {
                lines.push(DrawnLine {
                    font: Font::Mono,
                    size: 9.5,
                    leading: 13.0,
                    indent: 8.0,
                    text: wrapped,
                    page_break: false,
                });
            }
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            lines.push(DrawnLine {
                font: Font::Regular,
                size: 11.0,
                leading: 16.0,
                indent: 0.0,
                text: String::new(),
                page_break: true,
            });
            continue;
        }
        if trimmed.is_empty() {
            lines.push(DrawnLine {
                font: Font::Regular,
                size: 11.0,
                leading: 10.0,
                indent: 0.0,
                text: String::new(),
                page_break: false,
            });
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = strip_inline_md(trimmed[hashes + 1..].trim());
            let (size, leading) = match hashes {
                1 => (20.0, 28.0),
                2 => (16.0, 23.0),
                3 => (13.5, 19.0),
                _ => (12.0, 17.0),
            };
            for wrapped in wrap_text(&title, size, false, 0.0) {
                lines.push(DrawnLine {
                    font: Font::Bold,
                    size,
                    leading,
                    indent: 0.0,
                    text: wrapped,
                    page_break: false,
                });
            }
            continue;
        }
        if is_table_sep(trimmed) {
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() > 2 {
            let row_text = format_table_row(trimmed);
            for wrapped in wrap_text(&row_text, 10.0, false, 0.0) {
                lines.push(DrawnLine {
                    font: Font::Regular,
                    size: 10.0,
                    leading: 14.5,
                    indent: 0.0,
                    text: wrapped,
                    page_break: false,
                });
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ").or_else(|| (trimmed == ">").then_some("")) {
            let clean = strip_inline_md(rest.trim());
            for wrapped in wrap_text(&clean, 11.0, false, 16.0) {
                lines.push(DrawnLine {
                    font: Font::Italic,
                    size: 11.0,
                    leading: 15.5,
                    indent: 16.0,
                    text: wrapped,
                    page_break: false,
                });
            }
            continue;
        }
        if let Some(rest) =
            trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")).or_else(|| trimmed.strip_prefix("+ "))
        {
            let clean = format!("• {}", strip_inline_md(rest.trim()));
            for wrapped in wrap_text(&clean, 11.0, false, 12.0) {
                lines.push(DrawnLine {
                    font: Font::Regular,
                    size: 11.0,
                    leading: 15.5,
                    indent: 12.0,
                    text: wrapped,
                    page_break: false,
                });
            }
            continue;
        }
        let clean = strip_inline_md(trimmed);
        for wrapped in wrap_text(&clean, 11.0, false, 0.0) {
            lines.push(DrawnLine {
                font: Font::Regular,
                size: 11.0,
                leading: 15.5,
                indent: 0.0,
                text: wrapped,
                page_break: false,
            });
        }
    }
    if lines.is_empty() {
        lines.push(DrawnLine {
            font: Font::Regular,
            size: 11.0,
            leading: 15.5,
            indent: 0.0,
            text: String::new(),
            page_break: false,
        });
    }
    lines
}

fn is_table_sep(s: &str) -> bool {
    s.starts_with('|') && s.bytes().all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t')) && s.contains('-')
}

fn format_table_row(s: &str) -> String {
    let inner = s.trim_start_matches('|').trim_end_matches('|');
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if next == '|' {
                    cur.push('|');
                } else {
                    cur.push('\\');
                    cur.push(next);
                }
            }
        } else if ch == '|' {
            cells.push(strip_inline_md(cur.trim()));
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(strip_inline_md(cur.trim()));
    cells.join("  |  ")
}

fn strip_inline_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if matches!(next, b'\\' | b'*' | b'`' | b'[' | b']' | b'|' | b'_' | b'(' | b')') {
                out.push(next as char);
                i += 2;
                continue;
            }
        }
        if bytes[i..].starts_with(b"***") {
            if let Some(end) = s[i + 3..].find("***") {
                if end > 0 {
                    out.push_str(&strip_inline_md(&s[i + 3..i + 3 + end]));
                    i += end + 6;
                    continue;
                }
            }
        }
        if bytes[i..].starts_with(b"**") {
            if let Some(end) = s[i + 2..].find("**") {
                if end > 0 {
                    out.push_str(&strip_inline_md(&s[i + 2..i + 2 + end]));
                    i += end + 4;
                    continue;
                }
            }
        }
        if bytes[i] == b'*' {
            if let Some(end) = s[i + 1..].find('*') {
                let inner = &s[i + 1..i + 1 + end];
                if end > 0 && !inner.starts_with(' ') && !inner.ends_with(' ') {
                    out.push_str(&strip_inline_md(inner));
                    i += end + 2;
                    continue;
                }
            }
        }
        if bytes[i] == b'`' {
            if let Some(end) = s[i + 1..].find('`') {
                out.push_str(&s[i + 1..i + 1 + end]);
                i += end + 2;
                continue;
            }
        }
        if bytes[i] == b'[' {
            if let Some(close_b) = s[i + 1..].find("](") {
                let url_start = i + 1 + close_b + 2;
                if let Some(close_p) = s[url_start..].find(')') {
                    let label = &s[i + 1..i + 1 + close_b];
                    let url = &s[url_start..url_start + close_p];
                    out.push_str(&strip_inline_md(label));
                    if !url.is_empty() && url != label {
                        out.push_str(" (");
                        out.push_str(url);
                        out.push(')');
                    }
                    i = url_start + close_p + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn wrap_text(text: &str, font_size: f32, mono: bool, indent: f32) -> Vec<String> {
    let avg_char_w = if mono { font_size * 0.60 } else { font_size * 0.52 };
    let avail_w = (CONTENT_W - indent).max(120.0);
    let max_chars = ((avail_w / avg_char_w) as usize).max(20);
    if text.chars().count() <= max_chars {
        return vec![text.to_owned()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let cur_len = current.chars().count();
        let word_len = word.chars().count();
        if cur_len > 0 && cur_len + 1 + word_len > max_chars {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        out.push(current);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn paginate(lines: &[DrawnLine]) -> (Vec<Vec<u8>>, usize) {
    let mut pages = Vec::new();
    let mut stream = String::new();
    let mut y = PAGE_H - MARGIN;
    let mut replaced_count = 0usize;

    let finish_page = |stream: &mut String, pages: &mut Vec<Vec<u8>>| {
        if !stream.is_empty() {
            pages.push(std::mem::take(stream).into_bytes());
        }
    };

    for line in lines {
        if line.page_break {
            finish_page(&mut stream, &mut pages);
            y = PAGE_H - MARGIN;
            continue;
        }
        if y - line.leading < MARGIN {
            finish_page(&mut stream, &mut pages);
            y = PAGE_H - MARGIN;
        }
        y -= line.leading;
        if !line.text.is_empty() {
            stream.push_str("BT\n");
            stream.push_str(&format!("{} {:.1} Tf\n", line.font.tag(), line.size));
            stream.push_str(&format!("1 0 0 1 {:.1} {:.1} Tm\n", MARGIN + line.indent, y));
            stream.push('(');
            replaced_count += write_pdf_escaped(&mut stream, &line.text);
            stream.push_str(") Tj\nET\n");
        }
    }
    finish_page(&mut stream, &mut pages);
    if pages.is_empty() {
        pages.push(Vec::new());
    }
    (pages, replaced_count)
}

fn write_pdf_escaped(out: &mut String, s: &str) -> usize {
    let mut replaced = 0usize;
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if (c as u32) >= 0x20 && (c as u32) <= 0x7E => out.push(c),
            c => {
                if let Some(code) = char_to_winansi(c) {
                    out.push_str(&format!("\\{code:03o}"));
                } else {
                    out.push('?');
                    replaced += 1;
                }
            }
        }
    }
    replaced
}

pub(crate) fn char_to_winansi(ch: char) -> Option<u8> {
    let code = match ch {
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8A,
        '‹' => 0x8B,
        'Œ' => 0x8C,
        'Ž' => 0x8E,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9A,
        '›' => 0x9B,
        'œ' => 0x9C,
        'ž' => 0x9E,
        'Ÿ' => 0x9F,
        c if (c as u32) >= 0xA0 && (c as u32) <= 0xFF => c as u8,
        _ => return None,
    };
    Some(code)
}

fn build_pdf(page_streams: &[Vec<u8>], encode_warning: Option<&str>) -> Vec<u8> {
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0]; // obj 0 (free)

    // Objects:
    // 1: Catalog
    // 2: Pages
    // 3: Font F1 (Helvetica)
    // 4: Font F2 (Helvetica-Bold)
    // 5: Font F3 (Courier)
    // 6: Font F4 (Helvetica-Oblique)
    // 7: Info
    // 8 + 2*i: Page i
    // 9 + 2*i: Content stream i
    let page_count = page_streams.len();
    let kids: Vec<String> = (0..page_count).map(|i| format!("{} 0 R", 8 + 2 * i)).collect();

    push_obj(&mut pdf, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(
        &mut pdf,
        &mut offsets,
        2,
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), page_count).as_bytes(),
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        3,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        4,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        5,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        6,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique /Encoding /WinAnsiEncoding >>",
    );
    let info_dict = if let Some(warn) = encode_warning {
        let mut escaped = String::new();
        write_pdf_escaped(&mut escaped, warn);
        format!("<< /Producer (Drin PDF Extension) /DrinEncodeWarning ({escaped}) >>")
    } else {
        String::from("<< /Producer (Drin PDF Extension) >>")
    };
    push_obj(&mut pdf, &mut offsets, 7, info_dict.as_bytes());

    for (i, raw_stream) in page_streams.iter().enumerate() {
        let page_id = 8 + 2 * i;
        let content_id = page_id + 1;
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(raw_stream, 6);
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W:.0} {PAGE_H:.0}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R >> >> /Contents {content_id} 0 R >>"
        );
        push_obj(&mut pdf, &mut offsets, page_id, page_dict.as_bytes());
        let mut content_obj = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", compressed.len()).into_bytes();
        content_obj.extend_from_slice(&compressed);
        content_obj.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offsets, content_id, &content_obj);
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R /Info 7 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n", offsets.len())
            .as_bytes(),
    );
    pdf
}

fn push_obj(pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, id: usize, body: &[u8]) {
    offsets.push(pdf.len());
    pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
    pdf.extend_from_slice(body);
    pdf.extend_from_slice(b"\nendobj\n");
}
