//! Format-neutral preview model; renderers match on this, never on the format.

use serde_json::Value;

/// Hard upper bound on pages produced by [`split_markdown_pages`] for hostile inputs.
pub const MAX_DOCUMENT_PAGES: usize = 2_048;

/// Maximum byte length retained for an extracted page title.
const MAX_PAGE_TITLE_BYTES: usize = 160;

/// One page of a paginated document preview (bounded, CPU-only, zero GPU).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPage {
    /// 1-based page number.
    pub number: usize,
    /// Optional heading extracted from the first Markdown heading on the page.
    pub title: Option<String>,
    /// Markdown body for this page.
    pub markdown: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Preview {
    /// Collapsible tree (JSON, TOML, YAML, HTML DOM).
    Tree(Value),
    /// Source-backed tree for larger JSON documents.
    IndexedJson(crate::indexed_json::IndexedJson),
    /// Rendered rich text from Markdown source.
    Markdown(String),
    /// Paginated Markdown document (e.g., extracted PDF pages).
    Pages(Vec<DocumentPage>),
    Table(Table),
    /// Source-backed packed table for CSV/TSV previews.
    IndexedCsv(crate::indexed_csv::IndexedCsv),
    /// The document exceeds the format's preview limit; nothing was built.
    TooLarge {
        limit_bytes: usize,
    },
    /// Nothing meaningful to show.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// More rows existed than were loaded (the row cap was hit).
    pub truncated: bool,
    /// Widest row (or the header), computed once when the table is built.
    pub columns: usize,
}

/// Splits page-delimited Markdown (`---` horizontal rule lines outside fenced code blocks,
/// as emitted by `drin.pdf`) into 1-based numbered [`DocumentPage`] values, extracting the
/// first Markdown heading per page as [`DocumentPage::title`] when present.
pub fn split_markdown_pages(markdown: &str) -> Vec<DocumentPage> {
    if markdown.trim().is_empty() {
        return Vec::new();
    }

    let mut pages = Vec::new();
    let mut current = String::new();
    let mut fence_char: Option<u8> = None;

    for raw_line in markdown.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();

        if let Some(fc) = fence_char {
            if is_fence_close(trimmed, fc) {
                fence_char = None;
            }
            push_line(&mut current, line);
            continue;
        }

        if let Some(fc) = fence_open(trimmed) {
            fence_char = Some(fc);
            push_line(&mut current, line);
            continue;
        }

        if is_page_break_rule(trimmed) {
            push_page(&mut pages, &mut current);
            if pages.len() >= MAX_DOCUMENT_PAGES {
                return pages;
            }
            continue;
        }

        push_line(&mut current, line);
    }

    if pages.len() < MAX_DOCUMENT_PAGES {
        push_page(&mut pages, &mut current);
    }
    pages
}

fn push_line(buf: &mut String, line: &str) {
    if !buf.is_empty() {
        buf.push('\n');
    }
    buf.push_str(line);
}

fn push_page(pages: &mut Vec<DocumentPage>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        let body = trimmed.to_owned();
        let title = extract_first_heading(&body);
        pages.push(DocumentPage { number: pages.len() + 1, title, markdown: body });
    }
    current.clear();
}

fn fence_open(trimmed: &str) -> Option<u8> {
    if trimmed.starts_with("```") {
        Some(b'`')
    } else if trimmed.starts_with("~~~") {
        Some(b'~')
    } else {
        None
    }
}

fn is_fence_close(trimmed: &str, fc: u8) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() >= 3 && bytes.iter().all(|&b| b == fc)
}

fn is_page_break_rule(trimmed: &str) -> bool {
    trimmed == "---"
}

fn extract_first_heading(markdown: &str) -> Option<String> {
    let mut fence_char: Option<u8> = None;
    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim();
        if let Some(fc) = fence_char {
            if is_fence_close(trimmed, fc) {
                fence_char = None;
            }
            continue;
        }
        if let Some(fc) = fence_open(trimmed) {
            fence_char = Some(fc);
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) {
            let rest = trimmed.get(hashes..).unwrap_or("");
            if rest.starts_with(' ') || rest.starts_with('\t') {
                let heading = rest.trim().trim_end_matches('#').trim();
                if !heading.is_empty() {
                    return Some(truncate_utf8(heading, MAX_PAGE_TITLE_BYTES));
                }
            }
        }
    }
    None
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or("").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_markdown_pages_and_extracts_titles() {
        let md =
            "# Cover\n\nIntro paragraph.\n\n---\n\n## Chapter 1 ##\n\nBody text.\n\n---\n\nPlain page without heading.";
        let pages = split_markdown_pages(md);
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0].number, 1);
        assert_eq!(pages[0].title.as_deref(), Some("Cover"));
        assert!(pages[0].markdown.contains("Intro paragraph."));
        assert_eq!(pages[1].number, 2);
        assert_eq!(pages[1].title.as_deref(), Some("Chapter 1"));
        assert_eq!(pages[2].number, 3);
        assert_eq!(pages[2].title, None);
        assert_eq!(pages[2].markdown, "Plain page without heading.");
    }

    #[test]
    fn ignores_rules_and_headings_inside_fenced_code_blocks() {
        let md = "```yaml\n---\n# not a heading\n```\n\n## Real Heading\n\n---\n\nPage 2";
        let pages = split_markdown_pages(md);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].title.as_deref(), Some("Real Heading"));
        assert!(pages[0].markdown.contains("---\n# not a heading"));
        assert_eq!(pages[1].number, 2);
        assert_eq!(pages[1].markdown, "Page 2");
    }

    #[test]
    fn handles_crlf_empty_input_and_single_page() {
        assert!(split_markdown_pages("").is_empty());
        assert!(split_markdown_pages("   \n\t\n").is_empty());
        let single = split_markdown_pages("# Solo\r\n\r\nText");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].title.as_deref(), Some("Solo"));

        let crlf = split_markdown_pages("Page A\r\n---\r\nPage B\r\n");
        assert_eq!(crlf.len(), 2);
        assert_eq!(crlf[0].markdown, "Page A");
        assert_eq!(crlf[1].markdown, "Page B");
    }

    #[test]
    fn caps_hostile_page_count_without_panicking() {
        let hostile = "x\n---\n".repeat(MAX_DOCUMENT_PAGES + 50);
        let pages = split_markdown_pages(&hostile);
        assert_eq!(pages.len(), MAX_DOCUMENT_PAGES);
        assert_eq!(pages.last().map(|p| p.number), Some(MAX_DOCUMENT_PAGES));
    }
}
