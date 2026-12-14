//! Rich RTF (`.rtf`) decoder and encoder over `RichDoc` (headings via `\fs`, alignment,
//! underline/strikethrough, embedded `\pngblip`/`\jpegblip` images, `\field` hyperlinks, `\binN`).

use super::rich::{
    guess_mime, runs_plain_text, RichBlock, RichDoc, RichImage, RichListItem, RichRun, RichTableCell, RunStyle,
    TextAlign,
};
use crate::rtf::{win1252_to_char, write_rtf_escaped};

#[derive(Clone)]
struct RtfState {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    font_size_half_pt: u16,
    mono: bool,
    align: TextAlign,
    uc: usize,
    skip: bool,
    in_pict: bool,
    pict_mime: Option<&'static str>,
    pict_w_twips: Option<u32>,
    pict_h_twips: Option<u32>,
    in_fldinst: bool,
}

impl Default for RtfState {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            font_size_half_pt: 22,
            mono: false,
            align: TextAlign::Left,
            uc: 1,
            skip: false,
            in_pict: false,
            pict_mime: None,
            pict_w_twips: None,
            pict_h_twips: None,
            in_fldinst: false,
        }
    }
}

pub fn decode_rich(bytes: &[u8]) -> Result<RichDoc, String> {
    let text =
        std::str::from_utf8(bytes).map(str::to_owned).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
    if !text.trim_start().starts_with(r"{\rtf") {
        return Err(String::from("not a valid RTF document (missing {\\rtf header)"));
    }
    let created_by_drin = text.contains(r"{\*\generator Drin Office Extension}");
    let mut rich = RichDoc::default();
    let mut stack = vec![RtfState::default()];
    let mut cur_runs: Vec<RichRun> = Vec::new();
    let mut cur_text = String::new();
    let mut pict_hex = String::new();
    let mut fldinst_buf = String::new();
    let mut active_link: Option<String> = None;
    let mut table_rows: Vec<Vec<RichTableCell>> = Vec::new();
    let mut current_row: Vec<RichTableCell> = Vec::new();
    let mut pending_surrogate: Option<u16> = None;
    let mut para_max_fs: u16 = 22;
    let mut para_align = TextAlign::Left;
    let mut img_counter = 0usize;

    let flush_surrogate = |pending: &mut Option<u16>, cur_text: &mut String| {
        if pending.take().is_some() {
            cur_text.push('\u{FFFD}');
        }
    };

    let flush_run = |cur_text: &mut String, cur_runs: &mut Vec<RichRun>, st: &RtfState, link: &Option<String>| {
        if cur_text.is_empty() {
            return;
        }
        let s = std::mem::take(cur_text);
        let style = RunStyle {
            bold: st.bold,
            italic: st.italic,
            underline: st.underline,
            strike: st.strike,
            code: st.mono,
            color: None,
            highlight: None,
            font_size_pt: None,
        };
        cur_runs.push(RichRun { text: s, style, link: link.clone() });
    };

    let flush_table = |table_rows: &mut Vec<Vec<RichTableCell>>, blocks: &mut super::rich::RichBlocks| {
        if !table_rows.is_empty() {
            let rows = std::mem::take(table_rows);
            blocks.push(RichBlock::Table { rows });
        }
    };

    let flush_para = |cur_runs: &mut Vec<RichRun>,
                      table_rows: &mut Vec<Vec<RichTableCell>>,
                      blocks: &mut super::rich::RichBlocks,
                      max_fs: &mut u16,
                      align: &mut TextAlign| {
        if cur_runs.is_empty() {
            *max_fs = 22;
            return;
        }
        flush_table(table_rows, blocks);
        let runs = std::mem::take(cur_runs);
        let fs = *max_fs;
        let al = *align;
        *max_fs = 22;
        let plain = runs_plain_text(&runs);
        let trimmed = plain.trim();
        if trimmed == "---" {
            blocks.push(RichBlock::Rule);
        } else if fs >= 38 {
            blocks.push(RichBlock::Heading { level: 1, align: al, runs });
        } else if fs >= 30 {
            blocks.push(RichBlock::Heading { level: 2, align: al, runs });
        } else if fs >= 26 {
            blocks.push(RichBlock::Heading { level: 3, align: al, runs });
        } else {
            blocks.push(RichBlock::Paragraph { align: al, runs });
        }
    };

    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let st_top = stack.last().cloned().unwrap_or_default();
        match b[i] {
            b'{' => {
                flush_surrogate(&mut pending_surrogate, &mut cur_text);
                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                if stack.len() < 128 {
                    stack.push(st_top);
                }
                i += 1;
            }
            b'}' => {
                flush_surrogate(&mut pending_surrogate, &mut cur_text);
                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                if st_top.in_pict && !pict_hex.is_empty() {
                    let raw = decode_hex_str(&pict_hex);
                    pict_hex.clear();
                    if !raw.is_empty() {
                        let mime = st_top.pict_mime.map(str::to_owned).unwrap_or_else(|| guess_mime("", &raw));
                        if mime.starts_with("image/") {
                            img_counter += 1;
                            let id = format!("rtf-img-{img_counter}");
                            let width_pt = st_top.pict_w_twips.map(|t| (t / 20).clamp(16, 1000));
                            let height_pt = st_top.pict_h_twips.map(|t| (t / 20).clamp(16, 1200));
                            if rich.add_media(id.clone(), mime, raw).is_ok() {
                                flush_para(
                                    &mut cur_runs,
                                    &mut table_rows,
                                    &mut rich.blocks,
                                    &mut para_max_fs,
                                    &mut para_align,
                                );
                                rich.blocks.push(RichBlock::Image(RichImage {
                                    media_id: id,
                                    alt: format!("Embedded Image {img_counter}"),
                                    width_pt,
                                    height_pt,
                                    align: st_top.align,
                                }));
                            }
                        }
                    }
                }
                if st_top.in_fldinst {
                    if let Some(url) = extract_hyperlink_url(&fldinst_buf) {
                        active_link = Some(url);
                    }
                    fldinst_buf.clear();
                } else if active_link.is_some() && stack.len() <= 3 {
                    active_link = None;
                }
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\r' | b'\n' => i += 1,
            b'\\' => {
                i += 1;
                if i >= b.len() {
                    break;
                }
                match b[i] {
                    b'\\' | b'{' | b'}' => {
                        flush_surrogate(&mut pending_surrogate, &mut cur_text);
                        if !st_top.skip && !st_top.in_pict {
                            if st_top.in_fldinst {
                                fldinst_buf.push(b[i] as char);
                            } else {
                                cur_text.push(b[i] as char);
                            }
                        }
                        i += 1;
                    }
                    b'*' => {
                        if let Some(top) = stack.last_mut() {
                            top.skip = true;
                        }
                        i += 1;
                    }
                    b'\'' => {
                        flush_surrogate(&mut pending_surrogate, &mut cur_text);
                        if b.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
                            && b.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
                        {
                            if let Ok(hex) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                                if !st_top.skip && !st_top.in_pict {
                                    cur_text.push(win1252_to_char(hex));
                                }
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b'~' => {
                        if !st_top.skip && !st_top.in_pict {
                            cur_text.push(' ');
                        }
                        i += 1;
                    }
                    b'-' | b'_' => {
                        if !st_top.skip && !st_top.in_pict {
                            cur_text.push('-');
                        }
                        i += 1;
                    }
                    c if c.is_ascii_alphabetic() => {
                        let start = i;
                        while i < b.len() && b[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &text[start..i];
                        let neg = if i < b.len() && b[i] == b'-' {
                            i += 1;
                            true
                        } else {
                            false
                        };
                        let num_start = i;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param: Option<i32> = if i > num_start {
                            text[num_start..i].parse::<i32>().ok().map(|v| if neg { -v } else { v })
                        } else {
                            None
                        };
                        if i < b.len() && b[i] == b' ' {
                            i += 1;
                        }
                        if word != "u" {
                            flush_surrogate(&mut pending_surrogate, &mut cur_text);
                        }
                        match word {
                            "bin" => {
                                if let Some(n) = param.filter(|&v| v > 0) {
                                    i = i.saturating_add(n as usize).min(b.len());
                                }
                            }
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "header" | "footer" | "listtable"
                            | "listoverridetable" | "object" => {
                                if let Some(top) = stack.last_mut() {
                                    top.skip = true;
                                }
                            }
                            "fldinst" => {
                                if let Some(top) = stack.last_mut() {
                                    top.skip = false;
                                    top.in_fldinst = true;
                                }
                                fldinst_buf.clear();
                            }
                            "fldrslt" => {
                                if let Some(top) = stack.last_mut() {
                                    top.skip = false;
                                    top.in_fldinst = false;
                                }
                            }
                            "pict" => {
                                if let Some(top) = stack.last_mut() {
                                    top.skip = false;
                                    top.in_pict = true;
                                }
                                pict_hex.clear();
                            }
                            "pngblip" if st_top.in_pict => {
                                if let Some(top) = stack.last_mut() {
                                    top.pict_mime = Some("image/png");
                                }
                            }
                            "jpegblip" if st_top.in_pict => {
                                if let Some(top) = stack.last_mut() {
                                    top.pict_mime = Some("image/jpeg");
                                }
                            }
                            "picwgoal" if st_top.in_pict => {
                                if let (Some(top), Some(v)) = (stack.last_mut(), param.filter(|&v| v > 0)) {
                                    top.pict_w_twips = Some(v as u32);
                                }
                            }
                            "pichgoal" if st_top.in_pict => {
                                if let (Some(top), Some(v)) = (stack.last_mut(), param.filter(|&v| v > 0)) {
                                    top.pict_h_twips = Some(v as u32);
                                }
                            }
                            "page" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                flush_para(
                                    &mut cur_runs,
                                    &mut table_rows,
                                    &mut rich.blocks,
                                    &mut para_max_fs,
                                    &mut para_align,
                                );
                                rich.blocks.push(RichBlock::PageBreak);
                            }
                            "pard" if !st_top.skip && !st_top.in_pict => {
                                if let Some(top) = stack.last_mut() {
                                    top.align = TextAlign::Left;
                                }
                                para_align = TextAlign::Left;
                            }
                            "ql" if !st_top.skip => {
                                if let Some(top) = stack.last_mut() {
                                    top.align = TextAlign::Left;
                                }
                                para_align = TextAlign::Left;
                            }
                            "qc" if !st_top.skip => {
                                if let Some(top) = stack.last_mut() {
                                    top.align = TextAlign::Center;
                                }
                                para_align = TextAlign::Center;
                            }
                            "qr" if !st_top.skip => {
                                if let Some(top) = stack.last_mut() {
                                    top.align = TextAlign::Right;
                                }
                                para_align = TextAlign::Right;
                            }
                            "qj" if !st_top.skip => {
                                if let Some(top) = stack.last_mut() {
                                    top.align = TextAlign::Justify;
                                }
                                para_align = TextAlign::Justify;
                            }
                            "fs" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let (Some(top), Some(v)) = (stack.last_mut(), param.filter(|&v| v > 0)) {
                                    let fs = (v as u16).clamp(10, 144);
                                    top.font_size_half_pt = fs;
                                    para_max_fs = para_max_fs.max(fs);
                                }
                            }
                            "cell" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                let runs = if cur_runs.is_empty() {
                                    vec![RichRun::plain("")]
                                } else {
                                    std::mem::take(&mut cur_runs)
                                };
                                current_row.push(RichTableCell {
                                    runs,
                                    colspan: 1,
                                    rowspan: 1,
                                    header: table_rows.is_empty(),
                                    align: TextAlign::Left,
                                });
                            }
                            "row" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if !cur_runs.is_empty() {
                                    current_row.push(RichTableCell {
                                        runs: std::mem::take(&mut cur_runs),
                                        colspan: 1,
                                        rowspan: 1,
                                        header: table_rows.is_empty(),
                                        align: TextAlign::Left,
                                    });
                                }
                                if !current_row.is_empty() {
                                    table_rows.push(std::mem::take(&mut current_row));
                                }
                            }
                            "par" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                flush_para(
                                    &mut cur_runs,
                                    &mut table_rows,
                                    &mut rich.blocks,
                                    &mut para_max_fs,
                                    &mut para_align,
                                );
                            }
                            "line" if !st_top.skip && !st_top.in_pict => cur_text.push('\n'),
                            "tab" if !st_top.skip && !st_top.in_pict => cur_text.push('\t'),
                            "b" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let Some(top) = stack.last_mut() {
                                    top.bold = param != Some(0);
                                }
                            }
                            "i" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let Some(top) = stack.last_mut() {
                                    top.italic = param != Some(0);
                                }
                            }
                            "ul" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let Some(top) = stack.last_mut() {
                                    top.underline = param != Some(0);
                                }
                            }
                            "ulnone" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let Some(top) = stack.last_mut() {
                                    top.underline = false;
                                }
                            }
                            "strike" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let Some(top) = stack.last_mut() {
                                    top.strike = param != Some(0);
                                }
                            }
                            "plain" if !st_top.skip && !st_top.in_pict => {
                                flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
                                if let Some(top) = stack.last_mut() {
                                    top.bold = false;
                                    top.italic = false;
                                    top.underline = false;
                                    top.strike = false;
                                    top.mono = false;
                                }
                            }
                            "uc" => {
                                if let (Some(top), Some(n)) = (stack.last_mut(), param) {
                                    top.uc = n.clamp(0, 16) as usize;
                                }
                            }
                            "u" if !st_top.skip && !st_top.in_pict => {
                                if let Some(code) = param {
                                    let unit = if code < 0 { (code + 65536) as u32 } else { code as u32 };
                                    if (0xD800..=0xDBFF).contains(&unit) {
                                        flush_surrogate(&mut pending_surrogate, &mut cur_text);
                                        pending_surrogate = Some(unit as u16);
                                    } else if (0xDC00..=0xDFFF).contains(&unit) {
                                        if let Some(hi) = pending_surrogate.take() {
                                            let cp = 0x10000 + ((u32::from(hi) - 0xD800) << 10) + (unit - 0xDC00);
                                            if let Some(ch) = char::from_u32(cp) {
                                                cur_text.push(ch);
                                            }
                                        } else {
                                            cur_text.push('\u{FFFD}');
                                        }
                                    } else {
                                        flush_surrogate(&mut pending_surrogate, &mut cur_text);
                                        if let Some(ch) = char::from_u32(unit) {
                                            cur_text.push(ch);
                                        }
                                    }
                                    let mut skipped = 0;
                                    while skipped < st_top.uc && i < b.len() && b[i] != b'}' {
                                        if b[i] == b'\\'
                                            && i + 3 < b.len()
                                            && b[i + 1] == b'\''
                                            && b[i + 2].is_ascii_hexdigit()
                                            && b[i + 3].is_ascii_hexdigit()
                                        {
                                            i += 4;
                                        } else {
                                            i += text[i..].chars().next().map_or(1, char::len_utf8);
                                        }
                                        skipped += 1;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => i += text[i..].chars().next().map_or(1, char::len_utf8),
                }
            }
            _ => {
                flush_surrogate(&mut pending_surrogate, &mut cur_text);
                let ch = text[i..].chars().next().unwrap_or('\0');
                if st_top.in_pict {
                    if ch.is_ascii_hexdigit() && pict_hex.len() < 16 * 1024 * 1024 {
                        pict_hex.push(ch);
                    }
                } else if st_top.in_fldinst {
                    fldinst_buf.push(ch);
                } else if !st_top.skip {
                    cur_text.push(ch);
                }
                i += ch.len_utf8();
            }
        }
    }

    let st_top = stack.last().cloned().unwrap_or_default();
    flush_surrogate(&mut pending_surrogate, &mut cur_text);
    flush_run(&mut cur_text, &mut cur_runs, &st_top, &active_link);
    if !current_row.is_empty() {
        table_rows.push(current_row);
    }
    flush_table(&mut table_rows, &mut rich.blocks);
    flush_para(&mut cur_runs, &mut table_rows, &mut rich.blocks, &mut para_max_fs, &mut para_align);
    rich.lossy = !created_by_drin && !rich.warnings.is_empty();
    Ok(rich)
}

pub fn encode_rich(doc: &RichDoc) -> Result<Vec<u8>, String> {
    let mut out = String::from(
        r"{\rtf1\ansi\ansicpg1252\uc1{\fonttbl{\f0 Helvetica;}{\f1 Courier New;}}{\*\generator Drin Office Extension}",
    );
    for block in doc.blocks.iter() {
        match block {
            RichBlock::Heading { level, align, runs } => {
                let fs = match level {
                    1 => 40,
                    2 => 32,
                    3 => 28,
                    _ => 24,
                };
                out.push_str(&format!(r"\pard{}\b\fs{fs} ", rtf_align(*align)));
                write_rtf_runs(&mut out, runs);
                out.push_str("\\b0\\fs22\\par\n");
            }
            RichBlock::Paragraph { align, runs } => {
                out.push_str(&format!(r"\pard{}\fs22 ", rtf_align(*align)));
                write_rtf_runs(&mut out, runs);
                out.push_str("\\par\n");
            }
            RichBlock::Quote { runs } => {
                out.push_str(r"\pard\li720\i\fs22 ");
                write_rtf_runs(&mut out, runs);
                out.push_str("\\i0\\par\n");
            }
            RichBlock::BulletList(items) => {
                for RichListItem { level, runs } in items {
                    let ind = 360 + u32::from(*level) * 360;
                    out.push_str(&format!(r"\pard\li{ind}\fs22 \u8226? "));
                    write_rtf_runs(&mut out, runs);
                    out.push_str("\\par\n");
                }
            }
            RichBlock::OrderedList(items) => {
                for (idx, RichListItem { level, runs }) in items.iter().enumerate() {
                    let ind = 360 + u32::from(*level) * 360;
                    out.push_str(&format!(r"\pard\li{ind}\fs22 {}. ", idx + 1));
                    write_rtf_runs(&mut out, runs);
                    out.push_str("\\par\n");
                }
            }
            RichBlock::Code { code, .. } => {
                for line in code.lines() {
                    out.push_str(r"\pard\f1\fs20 ");
                    write_rtf_escaped(&mut out, line);
                    out.push_str("\\f0\\fs22\\par\n");
                }
            }
            RichBlock::Table { rows } => {
                for (r_idx, row) in rows.iter().enumerate() {
                    let cols = row.len().max(1);
                    let col_w = 9000 / cols;
                    out.push_str(r"\trowd");
                    for c in 1..=cols {
                        out.push_str(&format!(r"\cellx{}", c * col_w));
                    }
                    out.push('\n');
                    for cell in row {
                        out.push_str(if r_idx == 0 && cell.header { r"\pard\intbl\b " } else { r"\pard\intbl " });
                        write_rtf_runs(&mut out, &cell.runs);
                        out.push_str(if r_idx == 0 && cell.header { r"\b0\cell " } else { r"\cell " });
                    }
                    out.push_str("\\row\n");
                }
            }
            RichBlock::Image(img) => {
                if let Some(asset) = doc.find_media(&img.media_id) {
                    let blip = match asset.mime.as_str() {
                        "image/png" => Some(r"\pngblip"),
                        "image/jpeg" => Some(r"\jpegblip"),
                        _ => None,
                    };
                    if let Some(blip_tag) = blip {
                        let w_twips = img.width_pt.unwrap_or(300) * 20;
                        let h_twips = img.height_pt.unwrap_or(200) * 20;
                        out.push_str(&format!(
                            r"\pard{}{{\pict{blip_tag}\picwgoal{w_twips}\pichgoal{h_twips} ",
                            rtf_align(img.align)
                        ));
                        for &byte in asset.bytes.iter() {
                            out.push_str(&format!("{byte:02x}"));
                        }
                        out.push_str("}\\par\n");
                    }
                }
            }
            RichBlock::Rule => out.push_str("\\pard ---\\par\n"),
            RichBlock::PageBreak => out.push_str("\\page\n"),
        }
    }
    out.push('}');
    Ok(out.into_bytes())
}

fn rtf_align(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "",
        TextAlign::Center => r"\qc",
        TextAlign::Right => r"\qr",
        TextAlign::Justify => r"\qj",
    }
}

fn write_rtf_runs(out: &mut String, runs: &[RichRun]) {
    for run in runs {
        let mut inner = String::new();
        if run.style.bold {
            inner.push_str(r"\b");
        }
        if run.style.italic {
            inner.push_str(r"\i");
        }
        if run.style.underline {
            inner.push_str(r"\ul");
        }
        if run.style.strike {
            inner.push_str(r"\strike");
        }
        if run.style.code {
            inner.push_str(r"\f1");
        }
        let body = if inner.is_empty() {
            let mut s = String::new();
            write_rtf_escaped(&mut s, &run.text);
            s
        } else {
            let mut s = format!("{{{inner} ");
            write_rtf_escaped(&mut s, &run.text);
            s.push('}');
            s
        };
        if let Some(url) = &run.link {
            let mut esc_url = String::new();
            write_rtf_escaped(&mut esc_url, url);
            out.push_str(&format!(r#"{{\field{{\*\fldinst HYPERLINK "{esc_url}"}}{{\fldrslt {body}}}}}"#));
        } else {
            out.push_str(&body);
        }
    }
}

fn extract_hyperlink_url(fldinst: &str) -> Option<String> {
    let idx = fldinst.to_ascii_uppercase().find("HYPERLINK")?;
    let rest = fldinst[idx + 9..].trim();
    if let Some(after_q) = rest.strip_prefix('"') {
        let end = after_q.find('"')?;
        Some(after_q[..end].to_owned())
    } else {
        rest.split_whitespace().next().map(str::to_owned)
    }
}

fn decode_hex_str(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i + 1 < b.len() {
        let hi = hex_nibble(b[i]);
        let lo = hex_nibble(b[i + 1]);
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}
