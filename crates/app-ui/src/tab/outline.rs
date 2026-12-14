//! Built-in document outline extractor (used when no extension outline provider supplies items).
//! Bounded to [`MAX_OUTLINE_BYTES`] and [`MAX_OUTLINE_ITEMS`] so large files stay O(1) on the UI thread.

use crate::panels::outline::OutlineRow;
use std::path::Path;

pub(crate) const MAX_OUTLINE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_OUTLINE_ITEMS: usize = 500;

/// Extracts a structural outline for `text` using `format_id` and optional file `path`.
pub(crate) fn extract(text: &str, format_id: &str, path: Option<&Path>) -> Vec<OutlineRow> {
    if text.is_empty() || text.len() > MAX_OUTLINE_BYTES {
        return Vec::new();
    }
    let ext =
        path.and_then(|p| p.extension()).and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let mut rows = Vec::new();
    match format_id {
        "markdown" => extract_markdown(text, &mut rows),
        "json" | "jsonc" => extract_json(text, &mut rows),
        "toml" | "ini" => extract_sections(text, &mut rows),
        "yaml" => extract_yaml(text, &mut rows),
        "html" => extract_html(text, &mut rows),
        _ => extract_code(text, &ext, &mut rows),
    }
    rows
}

fn push(rows: &mut Vec<OutlineRow>, line: usize, level: u8, title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return true;
    }
    if rows.len() >= MAX_OUTLINE_ITEMS {
        return false;
    }
    let clipped: String = trimmed.chars().take(120).collect();
    rows.push(OutlineRow { extension_name: "Built-in".into(), line, level: level.clamp(1, 6), title: clipped });
    rows.len() < MAX_OUTLINE_ITEMS
}

fn extract_markdown(text: &str, rows: &mut Vec<OutlineRow>) {
    let mut in_fence = false;
    let mut prev_line: Option<(usize, &str)> = None;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            prev_line = None;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with('#') {
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) {
                let rest = trimmed[hashes..].trim();
                if trimmed.as_bytes().get(hashes).is_some_and(|&b| b == b' ' || b == b'\t') {
                    let title = rest.trim_end_matches('#').trim();
                    if !push(rows, line_no, hashes as u8, title) {
                        return;
                    }
                    prev_line = None;
                    continue;
                }
            }
        }
        if let Some((prev_no, prev_text)) = prev_line {
            if trimmed.len() >= 2 && trimmed.bytes().all(|b| b == b'=') {
                if !push(rows, prev_no, 1, prev_text) {
                    return;
                }
                prev_line = None;
                continue;
            }
            if trimmed.len() >= 2 && trimmed.bytes().all(|b| b == b'-') {
                if !push(rows, prev_no, 2, prev_text) {
                    return;
                }
                prev_line = None;
                continue;
            }
        }
        prev_line = if trimmed.is_empty() { None } else { Some((line_no, trimmed)) };
    }
}

fn extract_json(text: &str, rows: &mut Vec<OutlineRow>) {
    let mut depth: i32 = 0;
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        let start_depth = depth;
        if (1..=2).contains(&start_depth) && trimmed.starts_with('"') {
            if let Some(end) = trimmed[1..].find('"') {
                let rest = trimmed[end + 2..].trim_start();
                if rest.starts_with(':') {
                    let key = &trimmed[1..1 + end];
                    if !push(rows, idx + 1, start_depth as u8, key) {
                        return;
                    }
                }
            }
        }
        let mut in_str = false;
        let mut esc = false;
        for b in trimmed.bytes() {
            if esc {
                esc = false;
                continue;
            }
            match b {
                b'\\' if in_str => esc = true,
                b'"' => in_str = !in_str,
                b'{' | b'[' if !in_str => depth += 1,
                b'}' | b']' if !in_str => depth = (depth - 1).max(0),
                _ => {}
            }
        }
    }
}

fn extract_sections(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with("[[") && trimmed.contains("]]") {
            if let Some(end) = trimmed.find("]]") {
                let name = trimmed[2..end].trim();
                let level = (name.split('.').count()).clamp(1, 6) as u8;
                if !push(rows, idx + 1, level, name) {
                    return;
                }
            }
        } else if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
            if let Some(end) = trimmed.find(']') {
                let name = trimmed[1..end].trim();
                let level = (name.split('.').count()).clamp(1, 6) as u8;
                if !push(rows, idx + 1, level, name) {
                    return;
                }
            }
        }
    }
}

fn extract_yaml(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') || trimmed.starts_with("---") {
            continue;
        }
        let indent = raw.len() - trimmed.len();
        if indent > 4 {
            continue;
        }
        if let Some(colon) = trimmed.find(':') {
            let key = trimmed[..colon].trim();
            let after = trimmed[colon + 1..].trim();
            let valid_key = !key.is_empty() && !key.contains(' ') && (after.is_empty() || indent == 0);
            if valid_key {
                let level = if indent == 0 {
                    1
                } else if indent <= 2 {
                    2
                } else {
                    3
                };
                if !push(rows, idx + 1, level, key) {
                    return;
                }
            }
        }
    }
}

fn extract_html(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let lower = raw.to_ascii_lowercase();
        for h in 1u8..=6 {
            let open = format!("<h{h}");
            if let Some(pos) = lower.find(&open) {
                if let Some(gt) = raw[pos..].find('>') {
                    let after = &raw[pos + gt + 1..];
                    let close = format!("</h{h}>");
                    let content = match after.to_ascii_lowercase().find(&close) {
                        Some(end) => &after[..end],
                        None => after,
                    };
                    let clean = strip_tags(content);
                    if !push(rows, idx + 1, h, &clean) {
                        return;
                    }
                }
                break;
            }
        }
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn extract_code(text: &str, ext: &str, rows: &mut Vec<OutlineRow>) {
    match ext {
        "rs" => extract_rust(text, rows),
        "py" => extract_python(text, rows),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => extract_js_ts(text, rows),
        "go" => extract_go(text, rows),
        "sh" | "bash" | "zsh" => extract_shell(text, rows),
        "sql" => extract_sql(text, rows),
        "css" | "scss" => extract_css(text, rows),
        "c" | "h" | "cpp" | "hpp" | "cc" | "java" | "cs" | "kt" | "swift" => extract_c_family(text, rows),
        _ => {}
    }
}

fn ident_prefix(s: &str) -> &str {
    let end =
        s.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'$' | b':' | b'<')).count();
    let s = &s[..end];
    s.split('<').next().unwrap_or(s).trim_end_matches(':')
}

fn extract_rust(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        let indent = raw.len() - trimmed.len();
        let mut s = trimmed;
        if let Some(rest) = s.strip_prefix("pub(") {
            if let Some(end) = rest.find(')') {
                s = rest[end + 1..].trim_start();
            }
        } else if let Some(rest) = s.strip_prefix("pub ") {
            s = rest.trim_start();
        }
        for kw in ["default ", "async ", "unsafe ", "const "] {
            if let Some(rest) = s.strip_prefix(kw) {
                if !rest.starts_with(|c: char| c.is_ascii_uppercase()) {
                    s = rest.trim_start();
                }
            }
        }
        let level = if indent == 0 { 1 } else { 2 };
        for (prefix, tag) in [
            ("fn ", "fn "),
            ("struct ", "struct "),
            ("enum ", "enum "),
            ("trait ", "trait "),
            ("mod ", "mod "),
            ("type ", "type "),
            ("impl ", "impl "),
            ("impl<", "impl "),
        ] {
            if let Some(rest) = s.strip_prefix(prefix) {
                let name = if prefix.starts_with("impl") {
                    let head = trimmed.trim_end_matches('{').trim();
                    head
                } else {
                    ident_prefix(rest)
                };
                if !name.is_empty() {
                    let label = if prefix.starts_with("impl") { name.to_owned() } else { format!("{tag}{name}") };
                    if !push(rows, idx + 1, level, &label) {
                        return;
                    }
                }
                break;
            }
        }
    }
}

fn extract_python(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        let indent = raw.len() - trimmed.len();
        let level = if indent == 0 {
            1
        } else if indent <= 4 {
            2
        } else {
            3
        };
        let s = trimmed.strip_prefix("async ").unwrap_or(trimmed);
        for (kw, tag) in [("class ", "class "), ("def ", "def ")] {
            if let Some(rest) = s.strip_prefix(kw) {
                let name = ident_prefix(rest);
                if !name.is_empty() && !push(rows, idx + 1, level, &format!("{tag}{name}")) {
                    return;
                }
                break;
            }
        }
    }
}

fn extract_js_ts(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        let indent = raw.len() - trimmed.len();
        let level = if indent == 0 { 1 } else { 2 };
        let mut s = trimmed;
        for kw in ["export ", "default ", "declare ", "abstract ", "async "] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
            }
        }
        for (kw, tag) in [
            ("function ", "fn "),
            ("function*", "fn "),
            ("class ", "class "),
            ("interface ", "interface "),
            ("type ", "type "),
            ("enum ", "enum "),
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                let name = ident_prefix(rest.trim_start());
                if !name.is_empty() && !push(rows, idx + 1, level, &format!("{tag}{name}")) {
                    return;
                }
                break;
            }
        }
    }
}

fn extract_go(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        if let Some(rest) = trimmed.strip_prefix("func ") {
            let head = rest.split('{').next().unwrap_or(rest).trim();
            if !push(rows, idx + 1, 1, &format!("func {head}")) {
                return;
            }
        } else if let Some(rest) = trimmed.strip_prefix("type ") {
            let name = ident_prefix(rest);
            if !name.is_empty() && !push(rows, idx + 1, 1, &format!("type {name}")) {
                return;
            }
        }
    }
}

fn extract_shell(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("function ") {
            let name = ident_prefix(rest.trim_start());
            if !name.is_empty() && !push(rows, idx + 1, 1, name) {
                return;
            }
        } else if let Some(pos) = trimmed.find("()") {
            let name = trimmed[..pos].trim();
            if !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && !push(rows, idx + 1, 1, name)
            {
                return;
            }
        }
    }
}

fn extract_sql(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("CREATE ") {
            let head = trimmed.split('(').next().unwrap_or(trimmed).trim_end_matches(';').trim();
            if !push(rows, idx + 1, 1, head) {
                return;
            }
        }
    }
}

fn extract_css(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("/*") || trimmed.starts_with('*') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if indent == 0 && trimmed.ends_with('{') {
            let sel = trimmed.trim_end_matches('{').trim();
            let level = if sel.starts_with('@') { 1 } else { 2 };
            if !push(rows, idx + 1, level, sel) {
                return;
            }
        }
    }
}

fn extract_c_family(text: &str, rows: &mut Vec<OutlineRow>) {
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        let indent = raw.len() - trimmed.len();
        let level = if indent == 0 { 1 } else { 2 };
        let mut s = trimmed;
        for kw in ["public ", "private ", "protected ", "internal ", "static ", "final ", "abstract ", "override "] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
            }
        }
        for (kw, tag) in [
            ("class ", "class "),
            ("struct ", "struct "),
            ("enum ", "enum "),
            ("interface ", "interface "),
            ("namespace ", "namespace "),
            ("protocol ", "protocol "),
            ("func ", "func "),
            ("fun ", "fun "),
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                let name = ident_prefix(rest);
                if !name.is_empty() && !push(rows, idx + 1, level, &format!("{tag}{name}")) {
                    return;
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_markdown_atx_and_setext_skipping_fences() {
        let md = "Title\n=====\n\n## Intro\n```\n# Not a heading\n```\nSub\n---\n";
        let rows = extract(md, "markdown", None);
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].line, rows[0].level, rows[0].title.as_str()), (1, 1, "Title"));
        assert_eq!((rows[1].line, rows[1].level, rows[1].title.as_str()), (4, 2, "Intro"));
        assert_eq!((rows[2].line, rows[2].level, rows[2].title.as_str()), (8, 2, "Sub"));
    }

    #[test]
    fn extracts_json_toml_yaml_and_html() {
        let json = "{\n  \"name\": \"drin\",\n  \"deps\": {\n    \"egui\": \"0.37\"\n  }\n}\n";
        let j = extract(json, "json", None);
        assert_eq!(
            j.iter().map(|r| (r.line, r.level, r.title.as_str())).collect::<Vec<_>>(),
            vec![(2, 1, "name"), (3, 1, "deps"), (4, 2, "egui"),]
        );

        let toml = "[package]\nname = \"drin\"\n[dependencies.serde]\n";
        let t = extract(toml, "toml", None);
        assert_eq!(
            t.iter().map(|r| (r.level, r.title.as_str())).collect::<Vec<_>>(),
            vec![(1, "package"), (2, "dependencies.serde"),]
        );

        let yaml = "server:\n  host: localhost\nlogging:\n";
        let y = extract(yaml, "yaml", None);
        assert_eq!(
            y.iter().map(|r| (r.level, r.title.as_str())).collect::<Vec<_>>(),
            vec![(1, "server"), (1, "logging"),]
        );

        let html = "<h1>Hello <b>World</b></h1>\n<h2>Details</h2>\n";
        let h = extract(html, "html", None);
        assert_eq!(
            h.iter().map(|r| (r.level, r.title.as_str())).collect::<Vec<_>>(),
            vec![(1, "Hello World"), (2, "Details"),]
        );
    }

    #[test]
    fn extracts_rust_python_and_ts_symbols() {
        let rs = "pub struct Foo {}\nimpl Foo {\n    pub async fn bar() {}\n}\n";
        let r = extract(rs, "plain", Some(Path::new("lib.rs")));
        assert_eq!(
            r.iter().map(|x| (x.level, x.title.as_str())).collect::<Vec<_>>(),
            vec![(1, "struct Foo"), (1, "impl Foo"), (2, "fn bar"),]
        );

        let py = "class App:\n    async def run(self):\n        pass\n";
        let p = extract(py, "plain", Some(Path::new("app.py")));
        assert_eq!(
            p.iter().map(|x| (x.level, x.title.as_str())).collect::<Vec<_>>(),
            vec![(1, "class App"), (2, "def run"),]
        );

        let ts = "export interface Config {}\nexport async function start() {}\n";
        let t = extract(ts, "plain", Some(Path::new("main.ts")));
        assert_eq!(
            t.iter().map(|x| (x.level, x.title.as_str())).collect::<Vec<_>>(),
            vec![(1, "interface Config"), (1, "fn start"),]
        );
    }

    #[test]
    fn respects_size_and_item_caps() {
        let huge = "# H\n".repeat(MAX_OUTLINE_BYTES / 3);
        assert!(extract(&huge, "markdown", None).is_empty());
        let many = "# Heading\n".repeat(MAX_OUTLINE_ITEMS + 50);
        assert_eq!(extract(&many, "markdown", None).len(), MAX_OUTLINE_ITEMS);
    }
}
