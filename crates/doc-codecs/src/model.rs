//! Shared document IR and bidirectional Markdown conversion for `drin.office`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Bold(String),
    Italic(String),
    BoldItalic(String),
    Code(String),
    Link { text: String, url: String },
    LineBreak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, inlines: Vec<Inline> },
    Paragraph(Vec<Inline>),
    BulletList(Vec<Vec<Inline>>),
    OrderedList(Vec<Vec<Inline>>),
    Code { lang: String, code: String },
    Quote(Vec<Inline>),
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    Rule,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Doc {
    pub blocks: Vec<Block>,
}

pub fn plain_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for item in inlines {
        match item {
            Inline::Text(s) | Inline::Bold(s) | Inline::Italic(s) | Inline::BoldItalic(s) | Inline::Code(s) => {
                out.push_str(s)
            }
            Inline::Link { text, .. } => out.push_str(text),
            Inline::LineBreak => out.push('\n'),
        }
    }
    out
}

pub fn doc_to_markdown(doc: &Doc) -> String {
    let mut out = String::new();
    for (i, block) in doc.blocks.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        match block {
            Block::Heading { level, inlines } => {
                for _ in 0..(*level).clamp(1, 6) {
                    out.push('#');
                }
                out.push(' ');
                write_inlines(&mut out, inlines);
            }
            Block::Paragraph(inlines) => write_inlines(&mut out, inlines),
            Block::BulletList(items) => {
                for (j, item) in items.iter().enumerate() {
                    if j > 0 {
                        out.push('\n');
                    }
                    out.push_str("- ");
                    write_inlines(&mut out, item);
                }
            }
            Block::OrderedList(items) => {
                for (j, item) in items.iter().enumerate() {
                    if j > 0 {
                        out.push('\n');
                    }
                    out.push_str(&format!("{}. ", j + 1));
                    write_inlines(&mut out, item);
                }
            }
            Block::Code { lang, code } => {
                out.push_str("```");
                out.push_str(lang);
                out.push('\n');
                out.push_str(code);
                if !code.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("```");
            }
            Block::Quote(inlines) => {
                out.push_str("> ");
                write_inlines(&mut out, inlines);
            }
            Block::Table { headers, rows } => {
                let cols = headers.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
                if cols == 0 {
                    continue;
                }
                write_table_row(&mut out, headers, cols);
                out.push('\n');
                out.push('|');
                for _ in 0..cols {
                    out.push_str(" --- |");
                }
                for row in rows {
                    out.push('\n');
                    write_table_row(&mut out, row, cols);
                }
            }
            Block::Rule => out.push_str("---"),
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn write_table_row(out: &mut String, cells: &[String], cols: usize) {
    out.push('|');
    for i in 0..cols {
        out.push(' ');
        let cell = cells.get(i).map(String::as_str).unwrap_or("");
        for ch in cell.chars() {
            match ch {
                '|' => out.push_str("\\|"),
                '\n' | '\r' => out.push(' '),
                _ => out.push(ch),
            }
        }
        out.push_str(" |");
    }
}

fn write_inlines(out: &mut String, inlines: &[Inline]) {
    for item in inlines {
        match item {
            Inline::Text(s) => write_md_escaped_text(out, s),
            Inline::Bold(s) => {
                out.push_str("**");
                write_md_escaped_span(out, s);
                out.push_str("**");
            }
            Inline::Italic(s) => {
                out.push('*');
                write_md_escaped_span(out, s);
                out.push('*');
            }
            Inline::BoldItalic(s) => {
                out.push_str("***");
                write_md_escaped_span(out, s);
                out.push_str("***");
            }
            Inline::Code(s) => {
                if s.contains('`') {
                    out.push_str("`` ");
                    out.push_str(s);
                    out.push_str(" ``");
                } else {
                    out.push('`');
                    out.push_str(s);
                    out.push('`');
                }
            }
            Inline::Link { text, url } => {
                out.push('[');
                for ch in text.chars() {
                    if ch == ']' || ch == '\\' {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out.push_str("](");
                for ch in url.chars() {
                    if ch == ')' || ch == '\\' {
                        out.push('\\');
                    }
                    out.push(ch);
                }
                out.push(')');
            }
            Inline::LineBreak => out.push_str("  \n"),
        }
    }
}

fn write_md_escaped_text(out: &mut String, s: &str) {
    for ch in s.chars() {
        if matches!(ch, '\\' | '*' | '`' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
}

fn write_md_escaped_span(out: &mut String, s: &str) {
    for ch in s.chars() {
        if matches!(ch, '\\' | '*') {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// Reject structurally dense conversion inputs before collecting every line
/// and expanding short delimiter sequences into owned runs or table cells.
pub fn check_conversion_budget(md: &str) -> Result<(), String> {
    const STRUCTURE_BYTES: usize = 64 * 1024 * 1024;
    let mut left = STRUCTURE_BYTES;
    for byte in md.bytes() {
        let cost = match byte {
            b'\n' => size_of::<&str>() + size_of::<Block>() + size_of::<super::rich::RichBlock>(),
            b'|' => size_of::<String>() * 2,
            b'*' | b'`' | b'[' => size_of::<Inline>() + size_of::<super::rich::RichRun>(),
            _ => continue,
        };
        let Some(rest) = left.checked_sub(cost) else {
            return Err("Too many lines, cells or formatting marks for document conversion.".into());
        };
        left = rest;
    }
    Ok(())
}

pub fn markdown_to_doc(md: &str) -> Doc {
    let lines: Vec<&str> = md.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_owned();
            i += 1;
            let mut code = String::new();
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(Block::Code { lang, code });
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }
        if let Some((level, text)) = parse_heading(trimmed) {
            blocks.push(Block::Heading { level, inlines: parse_inlines(text) });
            i += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ") {
            blocks.push(Block::Quote(parse_inlines(rest)));
            i += 1;
            continue;
        }
        if trimmed.starts_with("|") && i + 1 < lines.len() && is_table_sep(lines[i + 1]) {
            let headers = split_table_cells(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(split_table_cells(lines[i].trim()));
                i += 1;
            }
            blocks.push(Block::Table { headers, rows });
            continue;
        }
        if is_bullet(trimmed) {
            let mut items = Vec::new();
            while i < lines.len() && is_bullet(lines[i].trim()) {
                items.push(parse_inlines(lines[i].trim()[2..].trim()));
                i += 1;
            }
            blocks.push(Block::BulletList(items));
            continue;
        }
        if parse_ordered_item(trimmed).is_some() {
            let mut items = Vec::new();
            while i < lines.len() {
                let Some(text) = parse_ordered_item(lines[i].trim()) else { break };
                items.push(parse_inlines(text));
                i += 1;
            }
            blocks.push(Block::OrderedList(items));
            continue;
        }
        let mut para = String::from(trimmed);
        i += 1;
        while i < lines.len() {
            let next = lines[i].trim();
            if next.is_empty()
                || next.starts_with("```")
                || parse_heading(next).is_some()
                || is_bullet(next)
                || parse_ordered_item(next).is_some()
                || next.starts_with("> ")
                || next == "---"
                || next.starts_with('|')
            {
                break;
            }
            para.push(' ');
            para.push_str(next);
            i += 1;
        }
        blocks.push(Block::Paragraph(parse_inlines(&para)));
    }
    Doc { blocks }
}

fn parse_heading(s: &str) -> Option<(u8, &str)> {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && s.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes as u8, s[hashes + 1..].trim()))
    } else {
        None
    }
}

fn is_bullet(s: &str) -> bool {
    s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ")
}

fn parse_ordered_item(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && s.as_bytes().get(digits) == Some(&b'.') && s.as_bytes().get(digits + 1) == Some(&b' ') {
        Some(s[digits + 2..].trim())
    } else {
        None
    }
}

fn is_table_sep(s: &str) -> bool {
    let t = s.trim();
    t.starts_with('|') && t.bytes().all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t')) && t.contains('-')
}

fn split_table_cells(s: &str) -> Vec<String> {
    let trimmed = s.trim();
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = if trimmed.ends_with('|') && !ends_with_escaped_pipe(trimmed) {
        &trimmed[..trimmed.len() - 1]
    } else {
        trimmed
    };
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = trimmed.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if next == '|' {
                    cur.push('|');
                } else {
                    cur.push('\\');
                    cur.push(next);
                }
            } else {
                cur.push('\\');
            }
        } else if ch == '|' {
            cells.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_owned());
    cells
}

fn ends_with_escaped_pipe(s: &str) -> bool {
    let Some(before_pipe) = s.strip_suffix('|') else { return false };
    let backslashes = before_pipe.bytes().rev().take_while(|&b| b == b'\\').count();
    backslashes % 2 == 1
}

pub fn parse_inlines(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut link_possible = true;
    let flush = |buf: &mut String, out: &mut Vec<Inline>| {
        if !buf.is_empty() {
            out.push(Inline::Text(std::mem::take(buf)));
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if matches!(next, b'\\' | b'*' | b'`' | b'[' | b']' | b'|' | b'_' | b'(' | b')') {
                buf.push(next as char);
                i += 2;
                continue;
            }
        }
        if bytes[i..].starts_with(b"***") {
            if let Some(end) = find_unescaped(&text[i + 3..], "***") {
                if end > 0 {
                    flush(&mut buf, &mut out);
                    out.push(Inline::BoldItalic(unescape_md(&text[i + 3..i + 3 + end])));
                    i += end + 6;
                    continue;
                }
            }
        }
        if bytes[i..].starts_with(b"**") {
            if let Some(end) = find_unescaped(&text[i + 2..], "**") {
                if end > 0 {
                    flush(&mut buf, &mut out);
                    out.push(Inline::Bold(unescape_md(&text[i + 2..i + 2 + end])));
                    i += end + 4;
                    continue;
                }
            }
        }
        if bytes[i] == b'*' {
            if let Some(end) = find_unescaped(&text[i + 1..], "*") {
                if end > 0 {
                    flush(&mut buf, &mut out);
                    out.push(Inline::Italic(unescape_md(&text[i + 1..i + 1 + end])));
                    i += end + 2;
                    continue;
                }
            }
        }
        if bytes[i..].starts_with(b"``") {
            if let Some(end) = text[i + 2..].find("``") {
                flush(&mut buf, &mut out);
                let inner = &text[i + 2..i + 2 + end];
                let trimmed = inner.strip_prefix(' ').and_then(|s| s.strip_suffix(' ')).unwrap_or(inner);
                out.push(Inline::Code(trimmed.to_owned()));
                i += end + 4;
                continue;
            }
        }
        if bytes[i] == b'`' {
            if let Some(end) = text[i + 1..].find('`') {
                flush(&mut buf, &mut out);
                out.push(Inline::Code(text[i + 1..i + 1 + end].to_owned()));
                i += end + 2;
                continue;
            }
        }
        if link_possible && bytes[i] == b'[' {
            if let Some(close_b) = find_unescaped(&text[i + 1..], "](") {
                let url_start = i + 1 + close_b + 2;
                if let Some(close_p) = find_unescaped(&text[url_start..], ")") {
                    flush(&mut buf, &mut out);
                    out.push(Inline::Link {
                        text: unescape_md(&text[i + 1..i + 1 + close_b]),
                        url: unescape_md(&text[url_start..url_start + close_p]),
                    });
                    i = url_start + close_p + 1;
                    continue;
                }
            }
            // We already searched the entire remaining suffix. Another '['
            // cannot find a closer where the first search found none.
            link_possible = false;
        }
        let ch = text[i..].chars().next().unwrap_or('\0');
        buf.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut buf, &mut out);
    out
}

fn find_unescaped(s: &str, needle: &str) -> Option<usize> {
    let b = s.as_bytes();
    let n = needle.as_bytes();
    let mut i = 0;
    while i + n.len() <= b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 2;
            continue;
        }
        if &b[i..i + n.len()] == n {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn unescape_md(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if matches!(next, '\\' | '*' | '`' | '[' | ']' | '|' | '_' | '(' | ')') {
                    out.push(next);
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}
