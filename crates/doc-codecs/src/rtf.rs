//! Rich Text Format (.rtf) decoder and encoder.

use super::model::{doc_to_markdown, markdown_to_doc, plain_text, Block, Doc, Inline};
use super::CodecDecoded;

#[derive(Clone, Default)]
struct State {
    bold: bool,
    italic: bool,
    uc: usize,
    skip: bool,
}

pub fn decode(bytes: &[u8]) -> Result<CodecDecoded, String> {
    let text =
        std::str::from_utf8(bytes).map(str::to_owned).unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
    if !text.trim_start().starts_with(r"{\rtf") {
        return Err(String::from("not a valid RTF document (missing {\\rtf header)"));
    }
    let created_by_drin = text.contains(r"{\*\generator Drin Office Extension}");
    let mut stack = vec![State { uc: 1, ..State::default() }];
    let mut blocks: Vec<Block> = Vec::new();
    let mut cur_inlines: Vec<Inline> = Vec::new();
    let mut cur_text = String::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut pending_surrogate: Option<u16> = None;
    let mut media_count = 0usize;

    let flush_surrogate = |pending: &mut Option<u16>, cur_text: &mut String| {
        if pending.take().is_some() {
            cur_text.push('\u{FFFD}');
        }
    };

    let flush = |cur_text: &mut String, cur_inlines: &mut Vec<Inline>, st: &State| {
        if cur_text.is_empty() {
            return;
        }
        let s = std::mem::take(cur_text);
        if st.bold && st.italic {
            cur_inlines.push(Inline::BoldItalic(s));
        } else if st.bold {
            cur_inlines.push(Inline::Bold(s));
        } else if st.italic {
            cur_inlines.push(Inline::Italic(s));
        } else {
            cur_inlines.push(Inline::Text(s));
        }
    };

    let flush_table = |table_rows: &mut Vec<Vec<String>>, blocks: &mut Vec<Block>| {
        if !table_rows.is_empty() {
            let mut rows = std::mem::take(table_rows);
            let headers = rows.remove(0);
            blocks.push(Block::Table { headers, rows });
        }
    };

    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let st_top = stack.last().cloned().unwrap_or_default();
        match b[i] {
            b'{' => {
                flush_surrogate(&mut pending_surrogate, &mut cur_text);
                flush(&mut cur_text, &mut cur_inlines, &st_top);
                if stack.len() < 128 {
                    stack.push(st_top);
                }
                i += 1;
            }
            b'}' => {
                flush_surrogate(&mut pending_surrogate, &mut cur_text);
                flush(&mut cur_text, &mut cur_inlines, &st_top);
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
                        if !st_top.skip {
                            cur_text.push(b[i] as char);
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
                                if !st_top.skip {
                                    cur_text.push(win1252_to_char(hex));
                                }
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b'~' => {
                        flush_surrogate(&mut pending_surrogate, &mut cur_text);
                        if !st_top.skip {
                            cur_text.push(' ');
                        }
                        i += 1;
                    }
                    b'-' | b'_' => {
                        flush_surrogate(&mut pending_surrogate, &mut cur_text);
                        if !st_top.skip {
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
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "header" | "footer" | "listtable"
                            | "listoverridetable" => {
                                if let Some(top) = stack.last_mut() {
                                    top.skip = true;
                                }
                            }
                            "pict" | "object" => {
                                media_count += 1;
                                if let Some(top) = stack.last_mut() {
                                    top.skip = true;
                                }
                            }
                            "cell" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                let cell = plain_text(&cur_inlines).trim().to_owned();
                                cur_inlines.clear();
                                current_row.push(cell);
                            }
                            "row" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                if !cur_inlines.is_empty() {
                                    let cell = plain_text(&cur_inlines).trim().to_owned();
                                    cur_inlines.clear();
                                    current_row.push(cell);
                                }
                                if !current_row.is_empty() {
                                    table_rows.push(std::mem::take(&mut current_row));
                                }
                            }
                            "par" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                if !cur_inlines.is_empty() {
                                    flush_table(&mut table_rows, &mut blocks);
                                    blocks.push(Block::Paragraph(std::mem::take(&mut cur_inlines)));
                                }
                            }
                            "line" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                cur_inlines.push(Inline::LineBreak);
                            }
                            "tab" if !st_top.skip => cur_text.push('\t'),
                            "b" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                if let Some(top) = stack.last_mut() {
                                    top.bold = param != Some(0);
                                }
                            }
                            "i" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                if let Some(top) = stack.last_mut() {
                                    top.italic = param != Some(0);
                                }
                            }
                            "plain" if !st_top.skip => {
                                flush(&mut cur_text, &mut cur_inlines, &st_top);
                                if let Some(top) = stack.last_mut() {
                                    top.bold = false;
                                    top.italic = false;
                                }
                            }
                            "uc" => {
                                if let (Some(top), Some(n)) = (stack.last_mut(), param) {
                                    top.uc = n.clamp(0, 16) as usize;
                                }
                            }
                            "u" if !st_top.skip => {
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
                                    // Skip `uc` fallback bytes.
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
                if !st_top.skip {
                    cur_text.push(ch);
                }
                i += ch.len_utf8();
            }
        }
    }
    let st_top = stack.last().cloned().unwrap_or_default();
    flush_surrogate(&mut pending_surrogate, &mut cur_text);
    flush(&mut cur_text, &mut cur_inlines, &st_top);
    if !current_row.is_empty() {
        table_rows.push(current_row);
    }
    flush_table(&mut table_rows, &mut blocks);
    if !cur_inlines.is_empty() {
        blocks.push(Block::Paragraph(cur_inlines));
    }

    let md = doc_to_markdown(&Doc { blocks });
    let mut warnings = Vec::new();
    if media_count > 0 {
        warnings.push(format!("{media_count} embedded picture(s)/object(s) omitted"));
    }
    let lossy = !created_by_drin || !warnings.is_empty();
    Ok(CodecDecoded { text: md, lossy, warnings, title: None })
}

pub fn encode(md: &str) -> Result<Vec<u8>, String> {
    let doc = markdown_to_doc(md);
    let mut out = String::from(
        r"{\rtf1\ansi\ansicpg1252\uc1{\fonttbl{\f0 Helvetica;}{\f1 Courier New;}}{\*\generator Drin Office Extension}",
    );
    for block in &doc.blocks {
        match block {
            Block::Heading { level, inlines } => {
                let fs = match level {
                    1 => 40,
                    2 => 32,
                    3 => 28,
                    _ => 24,
                };
                out.push_str(&format!(r"\pard\b\fs{fs} "));
                write_rtf_inlines(&mut out, inlines);
                out.push_str(r"\b0\fs22\par");
                out.push('\n');
            }
            Block::Paragraph(inlines) | Block::Quote(inlines) => {
                out.push_str(r"\pard\fs22 ");
                write_rtf_inlines(&mut out, inlines);
                out.push_str(r"\par");
                out.push('\n');
            }
            Block::BulletList(items) => {
                for item in items {
                    out.push_str(r"\pard\fs22 - ");
                    write_rtf_inlines(&mut out, item);
                    out.push_str(r"\par");
                    out.push('\n');
                }
            }
            Block::OrderedList(items) => {
                for (idx, item) in items.iter().enumerate() {
                    out.push_str(&format!(r"\pard\fs22 {}. ", idx + 1));
                    write_rtf_inlines(&mut out, item);
                    out.push_str(r"\par");
                    out.push('\n');
                }
            }
            Block::Code { code, .. } => {
                for line in code.lines() {
                    out.push_str(r"\pard\f1\fs20 ");
                    write_rtf_escaped(&mut out, line);
                    out.push_str(r"\f0\fs22\par");
                    out.push('\n');
                }
            }
            Block::Table { headers, rows } => {
                write_rtf_row(&mut out, headers, true);
                for row in rows {
                    write_rtf_row(&mut out, row, false);
                }
            }
            Block::Rule => out.push_str("\\pard ---\\par\n"),
        }
    }
    out.push('}');
    Ok(out.into_bytes())
}

fn write_rtf_inlines(out: &mut String, inlines: &[Inline]) {
    for item in inlines {
        match item {
            Inline::Text(s) => write_rtf_escaped(out, s),
            Inline::Bold(s) => {
                out.push_str(r"{\b ");
                write_rtf_escaped(out, s);
                out.push('}');
            }
            Inline::Italic(s) => {
                out.push_str(r"{\i ");
                write_rtf_escaped(out, s);
                out.push('}');
            }
            Inline::BoldItalic(s) => {
                out.push_str(r"{\b\i ");
                write_rtf_escaped(out, s);
                out.push('}');
            }
            Inline::Code(s) => {
                out.push_str(r"{\f1 ");
                write_rtf_escaped(out, s);
                out.push('}');
            }
            Inline::Link { text, url } => {
                write_rtf_escaped(out, text);
                out.push_str(" (");
                write_rtf_escaped(out, url);
                out.push(')');
            }
            Inline::LineBreak => out.push_str(r"\line "),
        }
    }
}

fn write_rtf_row(out: &mut String, cells: &[String], bold: bool) {
    let cols = cells.len().max(1);
    let col_w = 9000 / cols;
    out.push_str(r"\trowd");
    for i in 1..=cols {
        out.push_str(&format!(r"\cellx{}", i * col_w));
    }
    out.push('\n');
    for cell in cells {
        out.push_str(if bold { r"\pard\intbl\b " } else { r"\pard\intbl " });
        write_rtf_escaped(out, cell);
        out.push_str(if bold { r"\b0\cell " } else { r"\cell " });
    }
    out.push_str("\\row\n");
}

pub(crate) fn write_rtf_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '\\' | '{' | '}' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str(r"\line "),
            c if (c as u32) < 128 => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for &unit in c.encode_utf16(&mut units).iter() {
                    let signed = unit as i16;
                    out.push_str(&format!(r"\u{signed}?"));
                }
            }
        }
    }
}

pub(crate) fn win1252_to_char(b: u8) -> char {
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
