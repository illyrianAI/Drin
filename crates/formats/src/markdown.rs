use crate::{Diagnostic, Format, FormatLimits, FormatResult, Preview};
use pulldown_cmark::{Options, Parser};

pub struct Markdown;

const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);

impl Format for Markdown {
    fn id(&self) -> &str {
        "markdown"
    }
    fn name(&self) -> &str {
        "Markdown"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["md", "markdown", "mdown", "mkd"])
    }

    /// Re-prints through a CommonMark parser, which keeps a lot of state; capped to keep memory bounded.
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 3 * 1024 * 1024, max_preview_bytes: 256 * 1024 }
    }

    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }

    /// Round-trips through the CommonMark parser to normalise syntax.
    fn format_to(&self, text: &str, out: &mut dyn std::fmt::Write) -> FormatResult<()> {
        const CHUNK_THRESHOLD: usize = 64 * 1024;
        if text.len() > CHUNK_THRESHOLD && !has_cross_section_refs(text) {
            if let Some(chunks) = split_atx_sections(text, CHUNK_THRESHOLD) {
                for (idx, chunk) in chunks.into_iter().enumerate() {
                    if idx > 0 {
                        out.write_str("\n\n").map_err(crate::write_failed)?;
                    }
                    pulldown_cmark_to_cmark::cmark(Parser::new_ext(chunk, OPTIONS), &mut *out, OPTIONS)
                        .map_err(|e| Diagnostic::new(e.to_string()))?;
                }
                return out.write_char('\n').map_err(crate::write_failed);
            }
        }
        pulldown_cmark_to_cmark::cmark(Parser::new_ext(text, OPTIONS), &mut *out, OPTIONS)
            .map_err(|e| Diagnostic::new(e.to_string()))?;
        out.write_char('\n').map_err(crate::write_failed)
    }

    /// Every text is valid Markdown, so there is nothing to check (and nothing to copy).
    fn validate(&self, _text: &str) -> FormatResult<()> {
        Ok(())
    }

    fn preview(&self, text: &str) -> FormatResult<Preview> {
        Ok(Preview::Markdown(text.to_owned()))
    }
}

/// Conservative check for reference-style links or footnotes that could span ATX sections.
fn has_cross_section_refs(text: &str) -> bool {
    if text.contains("[^") {
        return true;
    }
    for line in text.lines() {
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() <= 3 && trimmed.starts_with('[') && trimmed.contains("]:") {
            return true;
        }
    }
    false
}

/// Splits a large Markdown document into top-level ATX heading sections outside code fences
/// and YAML frontmatter so `pulldown_cmark` + `pulldown_cmark_to_cmark` peak memory stays bounded.
fn split_atx_sections(text: &str, target_chunk: usize) -> Option<Vec<&str>> {
    let bytes = text.as_bytes();
    let mut chunks = Vec::new();
    let mut chunk_start = 0usize;
    let mut offset = 0usize;
    let mut in_fence: Option<(u8, usize)> = None;
    let mut in_frontmatter = false;
    let mut prev_blank = true;
    let mut line_no = 0usize;

    while offset < bytes.len() {
        let line_start = offset;
        let rel_nl = memchr::memchr(b'\n', &bytes[offset..]).map_or(bytes.len() - offset, |i| i + 1);
        offset += rel_nl;
        let raw = &text[line_start..offset];
        let line = raw.trim_end_matches('\n').trim_end_matches('\r');

        if line_no == 0 && line == "---" {
            in_frontmatter = true;
            prev_blank = false;
            line_no += 1;
            continue;
        }
        line_no += 1;

        if in_frontmatter {
            if line == "---" || line == "..." {
                in_frontmatter = false;
            }
            prev_blank = false;
            continue;
        }

        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();

        if let Some((fch, flen)) = in_fence {
            if indent <= 3 {
                let run = trimmed.bytes().take_while(|&b| b == fch).count();
                if run >= flen && trimmed[run..].bytes().all(|b| b == b' ' || b == b'\t') {
                    in_fence = None;
                }
            }
            prev_blank = false;
            continue;
        }

        if indent <= 3 {
            if trimmed.starts_with("```") {
                let run = trimmed.bytes().take_while(|&b| b == b'`').count();
                if !trimmed[run..].contains('`') {
                    in_fence = Some((b'`', run));
                    prev_blank = false;
                    continue;
                }
            } else if trimmed.starts_with("~~~") {
                let run = trimmed.bytes().take_while(|&b| b == b'~').count();
                in_fence = Some((b'~', run));
                prev_blank = false;
                continue;
            }
        }

        let is_top_heading = prev_blank
            && indent == 0
            && (line.starts_with("# ")
                || line.starts_with("## ")
                || line.starts_with("### ")
                || line.starts_with("#\t")
                || line.starts_with("##\t")
                || line.starts_with("###\t"));

        if is_top_heading && line_start - chunk_start >= target_chunk {
            let prev = text[chunk_start..line_start].trim_end_matches(['\r', '\n']);
            if !prev.is_empty() {
                chunks.push(prev);
            }
            chunk_start = line_start;
        }

        prev_blank = line.bytes().all(|b| b == b' ' || b == b'\t');
    }

    if chunks.is_empty() {
        return None;
    }
    let tail = text[chunk_start..].trim_end_matches(['\r', '\n']);
    if !tail.is_empty() {
        chunks.push(tail);
    }
    (chunks.len() >= 2).then_some(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_normalises_and_is_stable() {
        let once = Markdown.format("Title\n=====\n\n* a\n* b\n").unwrap();
        assert!(once.starts_with("# Title"));
        assert_eq!(Markdown.format(&once).unwrap(), once);
    }

    #[test]
    fn front_matter_survives() {
        let src = "---\ntitle: Hi\ntags: [a, b]\n---\n\n# Body\n";
        let out = Markdown.format(src).unwrap();
        assert!(out.starts_with("---\ntitle: Hi\ntags: [a, b]\n---"), "{out}");
        assert!(out.contains("# Body"));
    }

    #[test]
    fn tables_survive() {
        let out = Markdown.format("|a|b|\n|-|-|\n|1|2|\n").unwrap();
        assert!(out.contains('|') && out.contains('1'));
    }

    #[test]
    fn chunked_large_markdown_matches_whole_document() {
        let mut doc = String::with_capacity(140_000);
        for s in 0..40 {
            doc.push_str(&format!("# Section {s}\n\nParagraph {s} with *emphasis* and `code`.\n\n"));
            doc.push_str("```rust\n# not a heading inside fence\nlet x = 1;\n```\n\n");
            for i in 0..40 {
                doc.push_str(&format!("- Item {i} in section {s} with some filler text to cross 64 KiB\n"));
            }
            doc.push('\n');
        }
        assert!(doc.len() > 64 * 1024);
        assert!(!has_cross_section_refs(&doc));
        assert!(split_atx_sections(&doc, 64 * 1024).is_some());

        let chunked = Markdown.format(&doc).unwrap();
        let mut whole = String::with_capacity(doc.len());
        pulldown_cmark_to_cmark::cmark(Parser::new_ext(&doc, OPTIONS), &mut whole, OPTIONS).unwrap();
        whole.push('\n');
        assert_eq!(chunked, whole);
    }
}
