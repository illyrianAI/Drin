//! Shared crisp geometric file-type icons painted with egui's painter using only `Palette` tokens.
//! Used consistently across File Explorer, Tabs, Open Editors, Source Control, Problems, and Welcome.

use crate::theme::Palette;
use egui::{pos2, vec2, Painter, Rect, Stroke, StrokeKind};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileIconKind {
    Rust,
    Json,
    Markdown,
    Code,
    Markup,
    Config,
    Table,
    Git,
    Lock,
    Shell,
    Image,
    Document,
}

/// Classifies a file by filename and/or extension (e.g. `Cargo.lock`, `.gitignore`, `main.rs`).
pub fn classify_path(path: &Path) -> FileIconKind {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|e| e.to_str());
    classify(name, ext)
}

/// Classifies a file given its optional filename and optional extension.
pub fn classify(name: &str, ext: Option<&str>) -> FileIconKind {
    let lower_name = name.to_ascii_lowercase();
    if matches!(lower_name.as_str(), ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" | ".gitconfig") {
        return FileIconKind::Git;
    }
    if lower_name.ends_with(".lock") || lower_name == "package-lock.json" {
        return FileIconKind::Lock;
    }
    let Some(ext) = ext else {
        return FileIconKind::Document;
    };
    match ext.to_ascii_lowercase().as_str() {
        "rs" => FileIconKind::Rust,
        "json" | "jsonc" | "jsonl" | "ndjson" => FileIconKind::Json,
        "md" | "markdown" | "mdx" => FileIconKind::Markdown,
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "py" | "go" | "c" | "cc" | "cpp" | "cxx" | "h" | "hpp"
        | "java" | "kt" | "swift" | "rb" | "php" | "cs" | "zig" | "lua" | "css" | "scss" | "less" | "sql" | "wasm" => {
            FileIconKind::Code
        }
        "html" | "htm" | "xml" | "svg" | "xhtml" => FileIconKind::Markup,
        "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "env" | "properties" => FileIconKind::Config,
        "csv" | "tsv" => FileIconKind::Table,
        "sh" | "bash" | "zsh" | "fish" | "ps1" | "psm1" | "bat" | "cmd" => FileIconKind::Shell,
        "lock" => FileIconKind::Lock,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => FileIconKind::Image,
        _ => FileIconKind::Document,
    }
}

/// Paints a crisp 12x12 geometric file-type icon centered in `rect` using only `Palette` colors.
pub fn paint(painter: &Painter, rect: Rect, kind: FileIconKind, pal: Palette) {
    let c = rect.center();
    match kind {
        FileIconKind::Rust => {
            // Crisp painted gear/cog representing Rust.
            let color = pal.warn();
            let s = Stroke::new(1.2, color);
            painter.circle_stroke(c, 3.2, s);
            painter.circle_filled(c, 1.1, color);
            for k in 0..6 {
                let a = k as f32 * (std::f32::consts::TAU / 6.0);
                let dir = vec2(a.cos(), a.sin());
                painter.line_segment([c + dir * 3.4, c + dir * 5.0], Stroke::new(1.3, color));
            }
        }
        FileIconKind::Json => {
            let s = Stroke::new(1.2, pal.warn());
            // Left `{` brace
            painter.line_segment([pos2(c.x - 1.5, c.y - 4.5), pos2(c.x - 3.2, c.y - 4.5)], s);
            painter.line_segment([pos2(c.x - 3.2, c.y - 4.5), pos2(c.x - 3.2, c.y - 1.2)], s);
            painter.line_segment([pos2(c.x - 3.2, c.y - 1.2), pos2(c.x - 4.6, c.y)], s);
            painter.line_segment([pos2(c.x - 4.6, c.y), pos2(c.x - 3.2, c.y + 1.2)], s);
            painter.line_segment([pos2(c.x - 3.2, c.y + 1.2), pos2(c.x - 3.2, c.y + 4.5)], s);
            painter.line_segment([pos2(c.x - 3.2, c.y + 4.5), pos2(c.x - 1.5, c.y + 4.5)], s);
            // Right `}` brace
            painter.line_segment([pos2(c.x + 1.5, c.y - 4.5), pos2(c.x + 3.2, c.y - 4.5)], s);
            painter.line_segment([pos2(c.x + 3.2, c.y - 4.5), pos2(c.x + 3.2, c.y - 1.2)], s);
            painter.line_segment([pos2(c.x + 3.2, c.y - 1.2), pos2(c.x + 4.6, c.y)], s);
            painter.line_segment([pos2(c.x + 4.6, c.y), pos2(c.x + 3.2, c.y + 1.2)], s);
            painter.line_segment([pos2(c.x + 3.2, c.y + 1.2), pos2(c.x + 3.2, c.y + 4.5)], s);
            painter.line_segment([pos2(c.x + 3.2, c.y + 4.5), pos2(c.x + 1.5, c.y + 4.5)], s);
        }
        FileIconKind::Markdown => {
            let color = pal.info();
            let head = Stroke::new(1.6, color);
            let body = Stroke::new(1.2, color);
            painter.line_segment([pos2(c.x - 4.5, c.y - 3.2), pos2(c.x + 4.5, c.y - 3.2)], head);
            painter.line_segment([pos2(c.x - 4.5, c.y), pos2(c.x + 3.5, c.y)], body);
            painter.line_segment([pos2(c.x - 4.5, c.y + 3.0), pos2(c.x + 2.0, c.y + 3.0)], body);
        }
        FileIconKind::Code => {
            let s = Stroke::new(1.3, pal.accent);
            painter.line_segment([pos2(c.x - 1.5, c.y - 3.5), pos2(c.x - 4.8, c.y)], s);
            painter.line_segment([pos2(c.x - 4.8, c.y), pos2(c.x - 1.5, c.y + 3.5)], s);
            painter.line_segment([pos2(c.x + 1.5, c.y - 3.5), pos2(c.x + 4.8, c.y)], s);
            painter.line_segment([pos2(c.x + 4.8, c.y), pos2(c.x + 1.5, c.y + 3.5)], s);
        }
        FileIconKind::Markup => {
            let s = Stroke::new(1.2, pal.danger());
            painter.line_segment([pos2(c.x - 2.4, c.y - 3.0), pos2(c.x - 5.0, c.y)], s);
            painter.line_segment([pos2(c.x - 5.0, c.y), pos2(c.x - 2.4, c.y + 3.0)], s);
            painter.line_segment([pos2(c.x - 1.0, c.y + 3.8), pos2(c.x + 1.0, c.y - 3.8)], s);
            painter.line_segment([pos2(c.x + 2.4, c.y - 3.0), pos2(c.x + 5.0, c.y)], s);
            painter.line_segment([pos2(c.x + 5.0, c.y), pos2(c.x + 2.4, c.y + 3.0)], s);
        }
        FileIconKind::Config => {
            let color = pal.accent_text;
            let s = Stroke::new(1.2, color);
            painter.line_segment([pos2(c.x - 4.5, c.y - 2.5), pos2(c.x + 4.5, c.y - 2.5)], s);
            painter.circle_filled(pos2(c.x - 1.5, c.y - 2.5), 1.6, color);
            painter.line_segment([pos2(c.x - 4.5, c.y + 2.5), pos2(c.x + 4.5, c.y + 2.5)], s);
            painter.circle_filled(pos2(c.x + 1.8, c.y + 2.5), 1.6, color);
        }
        FileIconKind::Table => {
            let s = Stroke::new(1.1, pal.ok());
            let box_rect = Rect::from_center_size(c, vec2(9.0, 8.0));
            painter.rect_stroke(box_rect, 1.0, s, StrokeKind::Inside);
            painter.line_segment([pos2(c.x - 4.5, c.y), pos2(c.x + 4.5, c.y)], s);
            painter.line_segment([pos2(c.x, c.y - 4.0), pos2(c.x, c.y + 4.0)], s);
        }
        FileIconKind::Git => {
            let color = pal.danger();
            let s = Stroke::new(1.15, color);
            painter.add(egui::Shape::closed_line(
                vec![c + vec2(0.0, -4.6), c + vec2(4.6, 0.0), c + vec2(0.0, 4.6), c + vec2(-4.6, 0.0)],
                s,
            ));
            painter.circle_filled(c, 1.3, color);
        }
        FileIconKind::Lock => {
            let color = pal.dim;
            let s = Stroke::new(1.15, color);
            let body = Rect::from_center_size(c + vec2(0.0, 1.8), vec2(7.6, 5.4));
            painter.rect_stroke(body, 1.0, s, StrokeKind::Inside);
            painter.line(
                vec![
                    c + vec2(-2.0, -0.9),
                    c + vec2(-2.0, -3.2),
                    c + vec2(-0.8, -4.4),
                    c + vec2(0.8, -4.4),
                    c + vec2(2.0, -3.2),
                    c + vec2(2.0, -0.9),
                ],
                s,
            );
        }
        FileIconKind::Shell => {
            let color = pal.ok();
            let s = Stroke::new(1.2, color);
            let frame = Rect::from_center_size(c, vec2(10.0, 8.4));
            painter.rect_stroke(frame, 1.5, s, StrokeKind::Inside);
            painter.line(vec![c + vec2(-3.0, -1.8), c + vec2(-1.0, 0.0), c + vec2(-3.0, 1.8)], s);
            painter.line_segment([c + vec2(0.5, 1.8), c + vec2(3.2, 1.8)], s);
        }
        FileIconKind::Image => {
            let color = pal.info();
            let s = Stroke::new(1.1, color);
            let frame = Rect::from_center_size(c, vec2(9.6, 8.0));
            painter.rect_stroke(frame, 1.0, s, StrokeKind::Inside);
            painter.circle_filled(c + vec2(-2.2, -1.6), 1.0, color);
            painter.line(
                vec![
                    c + vec2(-3.8, 3.0),
                    c + vec2(-1.0, 0.2),
                    c + vec2(1.0, 2.0),
                    c + vec2(2.4, 0.8),
                    c + vec2(3.8, 3.0),
                ],
                s,
            );
        }
        FileIconKind::Document => {
            let s = Stroke::new(1.1, pal.dim);
            let l = c.x - 3.8;
            let r = c.x + 3.8;
            let t = c.y - 4.8;
            let b = c.y + 4.8;
            let fold = 2.8;
            painter.line_segment([pos2(l, t), pos2(r - fold, t)], s);
            painter.line_segment([pos2(r - fold, t), pos2(r, t + fold)], s);
            painter.line_segment([pos2(r, t + fold), pos2(r, b)], s);
            painter.line_segment([pos2(r, b), pos2(l, b)], s);
            painter.line_segment([pos2(l, b), pos2(l, t)], s);
            painter.line_segment([pos2(r - fold, t), pos2(r - fold, t + fold)], s);
            painter.line_segment([pos2(r - fold, t + fold), pos2(r, t + fold)], s);
        }
    }
}

/// Convenience helper: classifies `path` and paints its icon into `rect`.
pub fn paint_for_path(painter: &Painter, rect: Rect, path: &Path, pal: Palette) {
    paint(painter, rect, classify_path(path), pal);
}

/// Convenience helper: classifies an optional extension (and optional filename) and paints its icon into `rect`.
pub fn paint_for_ext(painter: &Painter, rect: Rect, ext: Option<&str>, pal: Palette) {
    paint(painter, rect, classify("", ext), pal);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_extensions_and_dotfiles() {
        assert_eq!(classify_path(Path::new("src/main.rs")), FileIconKind::Rust);
        assert_eq!(classify_path(Path::new(".gitignore")), FileIconKind::Git);
        assert_eq!(classify_path(Path::new("Cargo.lock")), FileIconKind::Lock);
        assert_eq!(classify_path(Path::new("build-release.bat")), FileIconKind::Shell);
        assert_eq!(classify_path(Path::new("Cargo.toml")), FileIconKind::Config);
        assert_eq!(classify_path(Path::new("README.md")), FileIconKind::Markdown);
        assert_eq!(classify_path(Path::new("index.html")), FileIconKind::Markup);
        assert_eq!(classify_path(Path::new("data.json")), FileIconKind::Json);
        assert_eq!(classify_path(Path::new("notes.txt")), FileIconKind::Document);
    }
}
