//! Pure-Rust export of a document preview to a self-contained HTML file (no external tools or network).

use formats::Preview;

use std::fmt::Write as _;

fn push_escaped_html(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}

fn render_markdown_body(out: &mut String, md: &str) {
    let mut in_code = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            if in_code {
                out.push_str("</code></pre>\n");
            } else {
                out.push_str("<pre><code>");
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            push_escaped_html(out, line);
            out.push('\n');
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (open, close, text) = if let Some(rest) = trimmed.strip_prefix("### ") {
            ("<h3>", "</h3>\n", rest)
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            ("<h2>", "</h2>\n", rest)
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            ("<h1>", "</h1>\n", rest)
        } else if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            ("<li>", "</li>\n", rest)
        } else {
            ("<p>", "</p>\n", trimmed)
        };
        out.push_str(open);
        push_escaped_html(out, text);
        out.push_str(close);
    }
    if in_code {
        out.push_str("</code></pre>\n");
    }
}

/// Renders `preview` into a standalone HTML document with embedded styles.
pub fn to_html(title: &str, preview: &Preview) -> Option<String> {
    if matches!(preview, Preview::TooLarge { .. } | Preview::None) {
        return None;
    }
    let mut html = String::with_capacity(512);
    html.push_str("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>");
    push_escaped_html(&mut html, title);
    html.push_str(
        "</title>\
        <style>body{font-family:system-ui,sans-serif;max-width:820px;margin:2rem auto;padding:0 1rem;line-height:1.6}\
        pre{background:#f4f4f6;padding:1rem;border-radius:4px;overflow:auto}\
        table{border-collapse:collapse;width:100%}th,td{border:1px solid #d0d4da;padding:6px 10px;text-align:left}\
        @media(prefers-color-scheme:dark){body{background:#121316;color:#e4e6eb}pre{background:#1b1d22}\
        th,td{border-color:#2c303a}}</style></head><body>\n",
    );
    match preview {
        Preview::Markdown(md) => render_markdown_body(&mut html, md),
        Preview::Pages(pages) => {
            for (idx, page) in pages.iter().enumerate() {
                if idx > 0 {
                    html.push_str("<hr>\n");
                }
                let _ = writeln!(html, "<section data-page=\"{}\">", page.number);
                render_markdown_body(&mut html, &page.markdown);
                html.push_str("</section>\n");
            }
        }
        Preview::Table(t) => render_table(&mut html, t),
        Preview::IndexedCsv(csv) => {
            let t = csv.to_table();
            render_table(&mut html, &t);
        }
        Preview::Tree(v) => render_tree(&mut html, v)?,
        Preview::IndexedJson(indexed) => {
            // Build the ordinary Value only for an explicit export, preserving the exact existing HTML output.
            let value = indexed.to_value().ok()?;
            render_tree(&mut html, &value)?;
        }
        Preview::TooLarge { .. } | Preview::None => return None,
    }
    html.push_str("</body></html>\n");
    Some(html)
}

fn render_table(html: &mut String, t: &formats::Table) {
    html.push_str("<table><thead><tr><th>#</th>");
    for h in &t.headers {
        html.push_str("<th>");
        push_escaped_html(html, h);
        html.push_str("</th>");
    }
    html.push_str("</tr></thead><tbody>\n");
    for (idx, row) in t.rows.iter().enumerate() {
        let _ = write!(html, "<tr><td>{}</td>", idx + 1);
        for cell in row {
            html.push_str("<td>");
            push_escaped_html(html, cell);
            html.push_str("</td>");
        }
        html.push_str("</tr>\n");
    }
    html.push_str("</tbody></table>\n");
}

fn render_tree(html: &mut String, value: &serde_json::Value) -> Option<()> {
    let pretty = serde_json::to_string_pretty(value).ok()?;
    html.push_str("<pre><code>");
    push_escaped_html(html, &pretty);
    html.push_str("</code></pre>\n");
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_markdown_and_escapes_html_entities() {
        let html = to_html("a<b", &Preview::Markdown("# Hi <script>\n\nHello & welcome".into())).unwrap();
        assert!(html.contains("<title>a&lt;b</title>"));
        assert!(html.contains("<h1>Hi &lt;script&gt;</h1>"));
        assert!(html.contains("<p>Hello &amp; welcome</p>"));
    }

    #[test]
    fn indexed_json_export_matches_the_existing_tree_including_escapes_and_numeric_spelling() {
        let input = r#"{"a":[1E2,"<script>",true],"b":"a\nb","c":-0}"#;
        let indexed = formats::indexed_json::try_build(input.into()).unwrap();
        let original = Preview::Tree(serde_json::from_str(input).unwrap());
        assert_eq!(to_html("test", &Preview::IndexedJson(indexed)), to_html("test", &original));
    }

    #[test]
    fn returns_none_when_preview_is_empty() {
        assert!(to_html("x", &Preview::None).is_none());
    }

    #[test]
    fn html_export_escapes_script_injection_in_table_tree_and_code_blocks() {
        let table = Preview::Table(formats::Table {
            headers: vec!["<th onload=alert(1)>".into()],
            rows: vec![vec!["<script>alert('xss')</script> & \"quote\"".into()]],
            columns: 1,
            truncated: false,
        });
        let html = to_html("</title><script>", &table).unwrap();
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<th onload="));
        assert!(html.contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt; &amp; &quot;quote&quot;"));

        let tree = Preview::Tree(serde_json::json!({ "k": "<img src=x onerror=alert(1)>" }));
        let tree_html = to_html("doc", &tree).unwrap();
        assert!(!tree_html.contains("<img"));
        assert!(tree_html.contains("&lt;img src=x onerror=alert(1)&gt;"));

        let md = Preview::Markdown("```\n<script>bad()</script>\n```".into());
        let md_html = to_html("doc", &md).unwrap();
        assert!(!md_html.contains("<script>"));
        assert!(md_html.contains("&lt;script&gt;bad()&lt;/script&gt;"));
    }
}
