//! Rich document AST (`RichDoc`) with embedded media, formatting, tables, headers/footers,
//! footnotes, and clean conversions to/from Markdown for Office and PDF codecs.

mod blocks;
pub use blocks::RichBlocks;
use std::{collections::HashSet, sync::Arc};

pub const MAX_MEDIA_ASSETS: usize = 256;
pub const MAX_SINGLE_MEDIA_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TOTAL_MEDIA_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaAsset {
    pub id: String,
    pub mime: String,
    pub bytes: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub color: Option<[u8; 3]>,
    pub highlight: Option<[u8; 3]>,
    pub font_size_pt: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichRun {
    pub text: String,
    pub style: RunStyle,
    pub link: Option<String>,
}

impl RichRun {
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), style: RunStyle::default(), link: None }
    }

    pub fn styled(text: impl Into<String>, style: RunStyle) -> Self {
        Self { text: text.into(), style, link: None }
    }

    pub fn link(text: impl Into<String>, url: impl Into<String>) -> Self {
        Self { text: text.into(), style: RunStyle::default(), link: Some(url.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichTableCell {
    pub runs: Vec<RichRun>,
    pub colspan: u16,
    pub rowspan: u16,
    pub header: bool,
    pub align: TextAlign,
}

impl RichTableCell {
    pub fn text(s: impl Into<String>, header: bool) -> Self {
        Self { runs: vec![RichRun::plain(s)], colspan: 1, rowspan: 1, header, align: TextAlign::Left }
    }

    pub fn plain_text(&self) -> String {
        runs_plain_text(&self.runs)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichListItem {
    pub level: u8,
    pub runs: Vec<RichRun>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichImage {
    pub media_id: String,
    pub alt: String,
    pub width_pt: Option<u32>,
    pub height_pt: Option<u32>,
    pub align: TextAlign,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RichBlock {
    Heading { level: u8, align: TextAlign, runs: Vec<RichRun> },
    Paragraph { align: TextAlign, runs: Vec<RichRun> },
    BulletList(Vec<RichListItem>),
    OrderedList(Vec<RichListItem>),
    Code { lang: String, code: String },
    Quote { runs: Vec<RichRun> },
    Table { rows: Vec<Vec<RichTableCell>> },
    Image(RichImage),
    Rule,
    PageBreak,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RichDoc {
    pub title: Option<String>,
    pub headers: Vec<String>,
    pub footers: Vec<String>,
    pub footnotes: Vec<String>,
    pub blocks: RichBlocks,
    pub media: Vec<MediaAsset>,
    pub warnings: Vec<String>,
    pub lossy: bool,
}

impl RichDoc {
    pub fn find_media(&self, id: &str) -> Option<&MediaAsset> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn total_media_bytes(&self) -> usize {
        self.media.iter().map(|m| m.bytes.len()).sum()
    }

    pub fn add_media(&mut self, id: String, mime: String, bytes: Vec<u8>) -> Result<(), String> {
        if self.media.len() >= MAX_MEDIA_ASSETS {
            return Err(format!("document exceeds maximum image limit ({MAX_MEDIA_ASSETS})"));
        }
        if bytes.len() > MAX_SINGLE_MEDIA_BYTES {
            return Err(format!("image exceeds maximum size ({} MiB)", MAX_SINGLE_MEDIA_BYTES / (1024 * 1024)));
        }
        if self.total_media_bytes().saturating_add(bytes.len()) > MAX_TOTAL_MEDIA_BYTES {
            return Err(format!("document media exceeds {} MiB budget", MAX_TOTAL_MEDIA_BYTES / (1024 * 1024)));
        }
        if let Some(existing) = self.media.iter_mut().find(|m| m.id == id) {
            existing.mime = mime;
            existing.bytes = Arc::new(bytes);
        } else {
            self.media.push(MediaAsset { id, mime, bytes: Arc::new(bytes) });
        }
        Ok(())
    }

    pub fn memory_bytes(&self) -> usize {
        self.memory_bytes_with(&mut HashSet::new())
    }

    pub fn memory_bytes_with(&self, seen: &mut HashSet<usize>) -> usize {
        let strings =
            self.headers.iter().chain(&self.footers).chain(&self.footnotes).chain(&self.warnings).chain(&self.title);
        self.blocks
            .memory_bytes_with(seen)
            .saturating_add(strings.map(|s| size_of::<String>() + s.capacity()).sum())
            .saturating_add(media_bytes_with(&self.media, seen))
    }

    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            match block {
                RichBlock::Heading { runs, .. } | RichBlock::Paragraph { runs, .. } | RichBlock::Quote { runs } => {
                    out.push_str(&runs_plain_text(runs));
                }
                RichBlock::BulletList(items) | RichBlock::OrderedList(items) => {
                    for (j, item) in items.iter().enumerate() {
                        if j > 0 {
                            out.push('\n');
                        }
                        out.push_str(&runs_plain_text(&item.runs));
                    }
                }
                RichBlock::Code { code, .. } => out.push_str(code),
                RichBlock::Table { rows } => {
                    for (r, row) in rows.iter().enumerate() {
                        if r > 0 {
                            out.push('\n');
                        }
                        let line: Vec<String> = row.iter().map(RichTableCell::plain_text).collect();
                        out.push_str(&line.join("\t"));
                    }
                }
                RichBlock::Image(img) => {
                    if !img.alt.is_empty() {
                        out.push_str(&img.alt);
                    }
                }
                RichBlock::Rule | RichBlock::PageBreak => out.push_str("---"),
            }
        }
        out
    }

    /// Exports this rich document as clean Markdown (explicit conversion path).
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            match block {
                RichBlock::Heading { level, runs, .. } => {
                    for _ in 0..(*level).clamp(1, 6) {
                        out.push('#');
                    }
                    out.push(' ');
                    write_md_runs(&mut out, runs);
                }
                RichBlock::Paragraph { runs, .. } => write_md_runs(&mut out, runs),
                RichBlock::BulletList(items) => {
                    for (j, item) in items.iter().enumerate() {
                        if j > 0 {
                            out.push('\n');
                        }
                        for _ in 0..(item.level.min(5)) {
                            out.push_str("  ");
                        }
                        out.push_str("- ");
                        write_md_runs(&mut out, &item.runs);
                    }
                }
                RichBlock::OrderedList(items) => {
                    let mut counters = [0usize; 6];
                    for (j, item) in items.iter().enumerate() {
                        if j > 0 {
                            out.push('\n');
                        }
                        let lvl = (item.level as usize).min(5);
                        counters[lvl] += 1;
                        for c in &mut counters[lvl + 1..] {
                            *c = 0;
                        }
                        for _ in 0..lvl {
                            out.push_str("  ");
                        }
                        out.push_str(&format!("{}. ", counters[lvl]));
                        write_md_runs(&mut out, &item.runs);
                    }
                }
                RichBlock::Code { lang, code } => {
                    out.push_str("```");
                    out.push_str(lang);
                    out.push('\n');
                    out.push_str(code);
                    if !code.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str("```");
                }
                RichBlock::Quote { runs } => {
                    out.push_str("> ");
                    write_md_runs(&mut out, runs);
                }
                RichBlock::Table { rows } => {
                    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
                    if cols == 0 {
                        continue;
                    }
                    write_md_table_row(&mut out, &rows[0], cols);
                    out.push('\n');
                    out.push('|');
                    for _ in 0..cols {
                        out.push_str(" --- |");
                    }
                    for row in rows.iter().skip(1) {
                        out.push('\n');
                        write_md_table_row(&mut out, row, cols);
                    }
                }
                RichBlock::Image(img) => {
                    out.push_str("![");
                    out.push_str(&img.alt.replace(']', "\\]"));
                    out.push_str("](");
                    out.push_str(&img.media_id);
                    out.push(')');
                }
                RichBlock::Rule | RichBlock::PageBreak => out.push_str("---"),
            }
        }
        if !self.footnotes.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            for (i, note) in self.footnotes.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                out.push_str(&format!("[^{}]: {note}", i + 1));
            }
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    /// Parses Markdown into a `RichDoc` (used when converting Markdown to DOCX/ODT/RTF/PDF).
    #[cfg(feature = "office")]
    pub fn from_markdown(md: &str) -> Self {
        use super::model::{markdown_to_doc, Block, Inline};
        let doc = markdown_to_doc(md);
        let conv_inlines = |inlines: Vec<Inline>| -> Vec<RichRun> {
            inlines
                .into_iter()
                .map(|item| match item {
                    Inline::Text(s) => RichRun::plain(s),
                    Inline::Bold(s) => RichRun::styled(s, RunStyle { bold: true, ..RunStyle::default() }),
                    Inline::Italic(s) => RichRun::styled(s, RunStyle { italic: true, ..RunStyle::default() }),
                    Inline::BoldItalic(s) => {
                        RichRun::styled(s, RunStyle { bold: true, italic: true, ..RunStyle::default() })
                    }
                    Inline::Code(s) => RichRun::styled(s, RunStyle { code: true, ..RunStyle::default() }),
                    Inline::Link { text, url } => RichRun::link(text, url),
                    Inline::LineBreak => RichRun::plain("\n"),
                })
                .collect()
        };
        let blocks = doc
            .blocks
            .into_iter()
            .map(|b| match b {
                Block::Heading { level, inlines } => {
                    RichBlock::Heading { level, align: TextAlign::Left, runs: conv_inlines(inlines) }
                }
                Block::Paragraph(inlines) => {
                    RichBlock::Paragraph { align: TextAlign::Left, runs: conv_inlines(inlines) }
                }
                Block::BulletList(items) => RichBlock::BulletList(
                    items.into_iter().map(|it| RichListItem { level: 0, runs: conv_inlines(it) }).collect(),
                ),
                Block::OrderedList(items) => RichBlock::OrderedList(
                    items.into_iter().map(|it| RichListItem { level: 0, runs: conv_inlines(it) }).collect(),
                ),
                Block::Code { lang, code } => RichBlock::Code { lang, code },
                Block::Quote(inlines) => RichBlock::Quote { runs: conv_inlines(inlines) },
                Block::Table { headers, rows } => {
                    let mut all_rows = Vec::with_capacity(rows.len() + 1);
                    all_rows.push(headers.into_iter().map(|h| RichTableCell::text(h, true)).collect());
                    for row in rows {
                        all_rows.push(row.into_iter().map(|c| RichTableCell::text(c, false)).collect());
                    }
                    RichBlock::Table { rows: all_rows }
                }
                Block::Rule => RichBlock::Rule,
            })
            .collect();
        Self { blocks, ..Self::default() }
    }
}

pub(crate) fn media_bytes_with(media: &[MediaAsset], seen: &mut HashSet<usize>) -> usize {
    std::mem::size_of_val(media)
        + media
            .iter()
            .map(|m| {
                m.id.capacity()
                    + m.mime.capacity()
                    + if seen.insert(Arc::as_ptr(&m.bytes) as usize) { m.bytes.capacity() } else { 0 }
            })
            .sum::<usize>()
}

pub fn runs_plain_text(runs: &[RichRun]) -> String {
    let mut out = String::new();
    for r in runs {
        out.push_str(&r.text);
    }
    out
}

pub fn guess_mime(path_or_ext: &str, bytes: &[u8]) -> String {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return String::from("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return String::from("image/jpeg");
    }
    if bytes.starts_with(b"BM") {
        return String::from("image/bmp");
    }
    if bytes.starts_with(b"GIF8") {
        return String::from("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return String::from("image/webp");
    }
    let lower = path_or_ext.to_ascii_lowercase();
    if lower.ends_with(".png") {
        String::from("image/png")
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        String::from("image/jpeg")
    } else if lower.ends_with(".bmp") {
        String::from("image/bmp")
    } else if lower.ends_with(".gif") {
        String::from("image/gif")
    } else if lower.ends_with(".webp") {
        String::from("image/webp")
    } else {
        String::from("application/octet-stream")
    }
}

pub fn mime_extension(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/bmp" => "bmp",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "bin",
    }
}

pub fn parse_hex_color(hex: &str) -> Option<[u8; 3]> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some([r, g, b])
}

pub fn format_hex_color(rgb: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

fn write_md_table_row(out: &mut String, cells: &[RichTableCell], cols: usize) {
    out.push('|');
    for i in 0..cols {
        out.push(' ');
        if let Some(cell) = cells.get(i) {
            let txt = cell.plain_text();
            for ch in txt.chars() {
                match ch {
                    '|' => out.push_str("\\|"),
                    '\n' | '\r' => out.push(' '),
                    _ => out.push(ch),
                }
            }
        }
        out.push_str(" |");
    }
}

fn write_md_runs(out: &mut String, runs: &[RichRun]) {
    for run in runs {
        if run.text == "\n" {
            out.push_str("  \n");
            continue;
        }
        if let Some(url) = &run.link {
            out.push('[');
            for ch in run.text.chars() {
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
            continue;
        }
        if run.style.code {
            if run.text.contains('`') {
                out.push_str("`` ");
                out.push_str(&run.text);
                out.push_str(" ``");
            } else {
                out.push('`');
                out.push_str(&run.text);
                out.push('`');
            }
            continue;
        }
        let mut s = String::new();
        for ch in run.text.chars() {
            if matches!(ch, '\\' | '*' | '`' | '[' | ']') {
                s.push('\\');
            }
            s.push(ch);
        }
        if run.style.strike {
            out.push_str("~~");
        }
        if run.style.bold && run.style.italic {
            out.push_str("***");
            out.push_str(&s);
            out.push_str("***");
        } else if run.style.bold {
            out.push_str("**");
            out.push_str(&s);
            out.push_str("**");
        } else if run.style.italic {
            out.push('*');
            out.push_str(&s);
            out.push('*');
        } else {
            out.push_str(&s);
        }
        if run.style.strike {
            out.push_str("~~");
        }
    }
}
