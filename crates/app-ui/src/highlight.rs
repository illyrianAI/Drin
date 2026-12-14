//! Maps a document format to a highlighter language and builds the highlighted layout.

use egui::{text::LayoutJob, Color32, Style, Ui};
use formats::{
    syntax::{self, Kind},
    Format,
};
use std::{path::Path, sync::Arc, time::Duration};

/// Above this size highlighting is skipped (the whole text is re-highlighted on every edit).
pub const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;
/// Documents bigger than this are shown unhighlighted while typing and highlighted once typing pauses.
const TYPING_DEBOUNCE_FROM: usize = 16 * 1024;
const TYPING_DEBOUNCE: Duration = Duration::from_millis(150);

/// Whether to syntax-highlight right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Highlight {
    Off,
    /// Typing in a mid-sized document: plain for now, highlight after the given wait.
    Deferred(Duration),
    On,
}

pub fn plan(len: usize, language: &str, idle: Duration) -> Highlight {
    if language == "txt" || len > MAX_HIGHLIGHT_BYTES {
        Highlight::Off
    } else if len > TYPING_DEBOUNCE_FROM && idle < TYPING_DEBOUNCE {
        Highlight::Deferred(TYPING_DEBOUNCE - idle)
    } else {
        Highlight::On
    }
}

/// Everything a laid-out galley depends on. While it is unchanged (scrolling, caret blink, idle repaints) the
/// galley is reused instead of re-copying and re-hashing the whole text every frame.
pub struct LayoutCache {
    revision: u64,
    wrap_bits: u32,
    font_bits: u32,
    font_atlas: u64,
    tab_width: u8,
    dark: bool,
    highlighted: bool,
    language: String,
    spell: u64,
    galley: Arc<egui::Galley>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LayoutKey<'a> {
    pub revision: u64,
    pub wrap_bits: u32,
    pub font_bits: u32,
    pub font_atlas: u64,
    pub tab_width: u8,
    pub dark: bool,
    pub highlighted: bool,
    pub language: &'a str,
    /// Generation of the spelling marks drawn (0: none).
    pub spell: u64,
}

impl LayoutCache {
    pub fn new(key: LayoutKey, galley: Arc<egui::Galley>) -> Self {
        Self {
            revision: key.revision,
            wrap_bits: key.wrap_bits,
            font_bits: key.font_bits,
            font_atlas: key.font_atlas,
            tab_width: key.tab_width,
            dark: key.dark,
            highlighted: key.highlighted,
            language: key.language.to_owned(),
            spell: key.spell,
            galley,
        }
    }

    pub fn hit(&self, key: LayoutKey) -> Option<Arc<egui::Galley>> {
        let same = self.revision == key.revision
            && self.wrap_bits == key.wrap_bits
            && self.font_bits == key.font_bits
            && self.font_atlas == key.font_atlas
            && self.tab_width == key.tab_width
            && self.dark == key.dark
            && self.highlighted == key.highlighted
            && self.language == key.language
            && self.spell == key.spell;
        same.then(|| self.galley.clone())
    }

    /// The text changed through the widget this frame: the cached galley already shows the new text.
    pub fn follow_revision(&mut self, revision: u64) {
        self.revision = revision;
    }

    pub fn galley(&self) -> &Arc<egui::Galley> {
        &self.galley
    }
}

/// Extensions highlighted with the generic code scanner.
const CODE_EXTENSIONS: &[&str] = &[
    "rs",
    "py",
    "sh",
    "bash",
    "zsh",
    "js",
    "mjs",
    "ts",
    "tsx",
    "jsx",
    "c",
    "h",
    "cpp",
    "hpp",
    "cc",
    "java",
    "go",
    "rb",
    "php",
    "cs",
    "swift",
    "kt",
    "lua",
    "pl",
    "ini",
    "cfg",
    "conf",
    "css",
    "sql",
    "mk",
    "dockerfile",
];

/// Highlighter language for a tab: the format id, or `code` for known source extensions, else `txt` (none).
pub fn language_for(format: &dyn Format, path: Option<&Path>) -> String {
    let id = format.id();
    if syntax::supported(id) {
        return id.to_owned();
    }
    let ext = path.and_then(Path::extension).and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    // A language an extension contributes (with a grammar) wins over the generic code scanner.
    if let Some(lang) = ext.as_deref().and_then(formats::languages::by_extension).filter(|l| l.grammar.is_some()) {
        return format!("{}{}", syntax::GRAMMAR_PREFIX, lang.key);
    }
    match ext {
        Some(e) if CODE_EXTENSIONS.contains(&e.as_str()) => "code".to_owned(),
        _ => "txt".to_owned(),
    }
}

/// Built-in colour of a token kind (without consulting the active extension theme).
pub fn builtin_color(kind: Kind, dark: bool) -> Color32 {
    let (d, l) = match kind {
        Kind::Comment => ((0x7D, 0x86, 0x93), (0x5F, 0x68, 0x73)),
        Kind::String => ((0x8F, 0xD1, 0x9E), (0x1A, 0x7F, 0x37)),
        Kind::Number => ((0xF0, 0xA8, 0x68), (0xA5, 0x4F, 0x00)),
        Kind::Keyword => ((0xC4, 0x9B, 0xF2), (0x7C, 0x3A, 0xED)),
        Kind::Key => ((0x6C, 0xC4, 0xF5), (0x0B, 0x5F, 0xAE)),
        Kind::Punct => ((0x8E, 0x96, 0xA2), (0x55, 0x5D, 0x67)),
        Kind::Heading => ((0x2D, 0xD4, 0xBF), (0x0F, 0x76, 0x6E)),
        Kind::Emphasis => ((0xE9, 0xC4, 0x6A), (0x83, 0x54, 0x00)),
        Kind::Code => ((0xE8, 0xA0, 0xBF), (0xB4, 0x23, 0x6B)),
        Kind::Tag => ((0xF2, 0x8B, 0x82), (0xC2, 0x27, 0x2D)),
        Kind::Attr => ((0xF0, 0xA8, 0x68), (0xA5, 0x4F, 0x00)),
    };
    let (r, g, b) = if dark { d } else { l };
    Color32::from_rgb(r, g, b)
}

/// Colour of a token kind; the light palette is darker for contrast on a pale background.
pub fn color(kind: Kind, dark: bool) -> Color32 {
    crate::theme::syntax_color(kind, dark).unwrap_or_else(|| builtin_color(kind, dark))
}

#[inline]
fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Comment => 0,
        Kind::String => 1,
        Kind::Number => 2,
        Kind::Keyword => 3,
        Kind::Key => 4,
        Kind::Punct => 5,
        Kind::Heading => 6,
        Kind::Emphasis => 7,
        Kind::Code => 8,
        Kind::Tag => 9,
        Kind::Attr => 10,
    }
}

/// Snapshots the active 11-colour syntax palette once per layout pass (avoiding per-token lock + scan).
fn syntax_palette(dark: bool) -> [Color32; 11] {
    let custom = crate::theme::active().filter(|c| c.dark == dark);
    let mut colors = [Color32::TRANSPARENT; 11];
    for (i, kind) in Kind::ALL.into_iter().enumerate() {
        colors[i] = custom.and_then(|c| c.syntax[i]).unwrap_or_else(|| builtin_color(kind, dark));
    }
    colors
}

/// Builds the layout: plain text in the default colour, token spans in their own colours. `marks` (sorted byte
/// ranges of `text`) get a wavy-looking underline in the error colour: misspelled words.
pub fn layout_job(
    style: &Style,
    text: &str,
    language: &str,
    highlighted: bool,
    marks: &[std::ops::Range<usize>],
) -> LayoutJob {
    let font = egui::TextStyle::Monospace.resolve(style);
    styled_layout_job(style, text, language, highlighted, marks, font)
}

#[derive(Clone, Copy)]
struct SpanStyle {
    color: Color32,
    italics: bool,
    strikethrough: Option<egui::Stroke>,
    underline: Option<egui::Stroke>,
    background: Color32,
}

impl SpanStyle {
    const fn fg(color: Color32) -> Self {
        Self { color, italics: false, strikethrough: None, underline: None, background: Color32::TRANSPARENT }
    }
}

fn styled_layout_job(
    style: &Style,
    text: &str,
    language: &str,
    highlighted: bool,
    marks: &[std::ops::Range<usize>],
    font: egui::FontId,
) -> LayoutJob {
    let base = style.visuals.text_color();
    let dark = style.visuals.dark_mode;
    let error_underline = egui::Stroke::new(1.5, style.visuals.error_fg_color);
    let mut job = LayoutJob::default();
    let mut add = |range: std::ops::Range<usize>, span_style: SpanStyle| {
        let mut pos = range.start;
        let first = marks.partition_point(|m| m.end <= range.start);
        let mut emit = |part: std::ops::Range<usize>, marked: bool| {
            if part.start < part.end {
                if let Some(piece) = text.get(part) {
                    let mut format = egui::TextFormat::simple(font.clone(), span_style.color);
                    format.italics = span_style.italics;
                    format.background = span_style.background;
                    if let Some(strike) = span_style.strikethrough {
                        format.strikethrough = strike;
                    }
                    if marked {
                        format.underline = error_underline;
                    } else if let Some(u) = span_style.underline {
                        format.underline = u;
                    }
                    job.append(piece, 0.0, format);
                }
            }
        };
        for m in marks[first..].iter().take_while(|m| m.start < range.end) {
            emit(pos..m.start.max(pos), false);
            let (s, e) = (m.start.max(pos), m.end.min(range.end));
            emit(s..e, true);
            pos = pos.max(e);
        }
        emit(pos..range.end, false);
    };
    let spans = if highlighted { syntax::highlight(language, text) } else { Vec::new() };
    let colorize_brackets = highlighted && language != "markdown" && language != "txt";
    let pal = crate::theme::palette_for(dark);
    let bracket_colors = [pal.accent, pal.warn(), pal.ok()];
    let mut bracket_depth: usize = 0;
    let mut add_styled = |range: std::ops::Range<usize>, span_style: SpanStyle, scan_brackets: bool| {
        if !scan_brackets || range.start >= range.end {
            add(range, span_style);
            return;
        }
        let Some(slice) = text.get(range.clone()) else {
            return;
        };
        let mut seg_start = range.start;
        for (rel, &b) in slice.as_bytes().iter().enumerate() {
            let color = match b {
                b'(' | b'[' | b'{' => {
                    let c = bracket_colors[bracket_depth % 3];
                    bracket_depth = bracket_depth.saturating_add(1);
                    Some(c)
                }
                b')' | b']' | b'}' => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    Some(bracket_colors[bracket_depth % 3])
                }
                _ => None,
            };
            if let Some(c) = color {
                let abs = range.start + rel;
                add(seg_start..abs, span_style);
                add(abs..abs + 1, SpanStyle::fg(c));
                seg_start = abs + 1;
            }
        }
        add(seg_start..range.end, span_style);
    };
    let mut pos = 0;
    if !spans.is_empty() {
        let palette = syntax_palette(dark);
        let token_color = |kind: Kind| palette[kind_index(kind)];
        let punct = token_color(Kind::Punct);
        let code_bg = style.visuals.code_bg_color;
        for span in &spans {
            add_styled(pos..span.range.start, SpanStyle::fg(base), colorize_brackets);
            if language == "markdown" {
                let piece = text.get(span.range.clone()).unwrap_or("");
                let r = span.range.clone();
                match span.kind {
                    Kind::Heading => {
                        let lead = piece.len() - piece.trim_start().len();
                        let hashes = piece[lead..].bytes().take_while(|&b| b == b'#').count();
                        let after_hashes = lead + hashes;
                        let marker_end = if matches!(piece.as_bytes().get(after_hashes), Some(b' ' | b'\t')) {
                            after_hashes + 1
                        } else {
                            after_hashes
                        };
                        add_styled(r.start..r.start + marker_end, SpanStyle::fg(punct), false);
                        add_styled(r.start + marker_end..r.end, SpanStyle::fg(token_color(Kind::Heading)), false);
                    }
                    Kind::Code if piece.starts_with('`') && piece.ends_with('`') && piece.len() >= 2 => {
                        let mut inner = SpanStyle::fg(token_color(Kind::Code));
                        inner.background = code_bg;
                        add_styled(r.start..r.start + 1, SpanStyle::fg(punct), false);
                        add_styled(r.start + 1..r.end - 1, inner, false);
                        add_styled(r.end - 1..r.end, SpanStyle::fg(punct), false);
                    }
                    Kind::Code => {
                        let mut block = SpanStyle::fg(token_color(Kind::Code));
                        block.background = code_bg;
                        add_styled(r, block, false);
                    }
                    Kind::Emphasis
                        if ((piece.starts_with("**") && piece.ends_with("**"))
                            || (piece.starts_with("__") && piece.ends_with("__")))
                            && piece.len() >= 4 =>
                    {
                        add_styled(r.start..r.start + 2, SpanStyle::fg(punct), false);
                        add_styled(r.start + 2..r.end - 2, SpanStyle::fg(token_color(Kind::Emphasis)), false);
                        add_styled(r.end - 2..r.end, SpanStyle::fg(punct), false);
                    }
                    Kind::Emphasis if piece.starts_with("~~") && piece.ends_with("~~") && piece.len() >= 4 => {
                        let mut strike = SpanStyle::fg(punct);
                        strike.strikethrough = Some(egui::Stroke::new(1.0, punct));
                        add_styled(r.start..r.start + 2, SpanStyle::fg(punct), false);
                        add_styled(r.start + 2..r.end - 2, strike, false);
                        add_styled(r.end - 2..r.end, SpanStyle::fg(punct), false);
                    }
                    Kind::Emphasis
                        if ((piece.starts_with('*') && piece.ends_with('*'))
                            || (piece.starts_with('_') && piece.ends_with('_')))
                            && piece.len() >= 2 =>
                    {
                        let mut italic = SpanStyle::fg(base);
                        italic.italics = true;
                        add_styled(r.start..r.start + 1, SpanStyle::fg(punct), false);
                        add_styled(r.start + 1..r.end - 1, italic, false);
                        add_styled(r.end - 1..r.end, SpanStyle::fg(punct), false);
                    }
                    Kind::Key if piece.starts_with('[') && piece.ends_with(']') && piece.len() >= 2 => {
                        let link_color = token_color(Kind::Key);
                        let mut link = SpanStyle::fg(link_color);
                        link.underline = Some(egui::Stroke::new(1.0, link_color));
                        add_styled(r.start..r.start + 1, SpanStyle::fg(punct), false);
                        add_styled(r.start + 1..r.end - 1, link, false);
                        add_styled(r.end - 1..r.end, SpanStyle::fg(punct), false);
                    }
                    kind => add_styled(r, SpanStyle::fg(token_color(kind)), false),
                }
            } else {
                let scan_punct = colorize_brackets && span.kind == Kind::Punct;
                add_styled(span.range.clone(), SpanStyle::fg(token_color(span.kind)), scan_punct);
            }
            pos = span.range.end;
        }
    }
    add_styled(pos..text.len(), SpanStyle::fg(base), colorize_brackets);
    job
}

/// Lays out `text` for the text widget, honouring word-wrap.
pub fn galley(
    ui: &Ui,
    text: &str,
    language: &str,
    wrap_width: Option<f32>,
    highlighted: bool,
    marks: &[std::ops::Range<usize>],
    tab_font: Option<egui::FontFamily>,
) -> Arc<egui::Galley> {
    let mut font = egui::TextStyle::Monospace.resolve(ui.style());
    if let Some(family) = tab_font {
        font.family = family;
    }
    let mut job = styled_layout_job(ui.style(), text, language, highlighted, marks, font);
    job.wrap.max_width = wrap_width.unwrap_or(f32::INFINITY);
    ui.fonts_mut(|f| f.layout_job(job))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Duration = Duration::from_secs(1);
    const TYPING: Duration = Duration::from_millis(10);

    #[test]
    fn highlighting_policy() {
        let _serial = perfkit::serial();
        assert_eq!(plan(1_000, "json", TYPING), Highlight::On, "small documents highlight even while typing");
        assert_eq!(plan(30_000, "json", IDLE), Highlight::On);
        assert!(matches!(plan(30_000, "json", TYPING), Highlight::Deferred(w) if w <= TYPING_DEBOUNCE));
        assert_eq!(plan(MAX_HIGHLIGHT_BYTES + 1, "json", IDLE), Highlight::Off);
        assert_eq!(plan(100, "txt", IDLE), Highlight::Off, "plain text has nothing to highlight");
    }

    #[test]
    fn layout_cache_hits_only_for_an_identical_key() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut warmup = ctx.run_ui(egui::RawInput::default(), |_| {}); // fonts exist after the first frame
        warmup.textures_delta.clear();
        let galley = ctx.fonts_mut(|f| {
            f.layout_job(LayoutJob::simple(
                "x".into(),
                egui::FontId::monospace(14.0),
                egui::Color32::WHITE,
                f32::INFINITY,
            ))
        });
        let key = LayoutKey {
            revision: 3,
            wrap_bits: 0,
            font_bits: 14f32.to_bits(),
            font_atlas: 2,
            tab_width: 4,
            dark: true,
            highlighted: true,
            language: "json",
            spell: 0,
        };
        let mut cache = LayoutCache::new(key, galley.clone());
        assert!(Arc::ptr_eq(&cache.hit(key).unwrap(), &galley));
        for changed in [
            LayoutKey { revision: 4, ..key },
            LayoutKey { wrap_bits: 1, ..key },
            LayoutKey { font_bits: 15f32.to_bits(), ..key },
            LayoutKey { font_atlas: 3, ..key },
            LayoutKey { tab_width: 8, ..key },
            LayoutKey { dark: false, ..key },
            LayoutKey { highlighted: false, ..key },
            LayoutKey { language: "md", ..key },
            LayoutKey { spell: 1, ..key },
        ] {
            assert!(cache.hit(changed).is_none());
        }
        cache.follow_revision(4);
        assert!(cache.hit(LayoutKey { revision: 4, ..key }).is_some());
    }

    #[test]
    fn markdown_live_preview_preserves_one_to_one_text_and_styles() {
        let _serial = perfkit::serial();
        let style = Style::default();
        let text = "# Title\n- [x] **bold** *ital* ~~old~~ `code` [link](https://x)\n> quote\n";
        let job = layout_job(&style, text, "markdown", true, std::slice::from_ref(&(2..5)));
        assert_eq!(job.text, text);
        assert!(job.sections.iter().any(|s| s.format.italics));
        assert!(job.sections.iter().any(|s| s.format.strikethrough != egui::Stroke::NONE));
        assert!(job.sections.iter().any(|s| s.format.background != Color32::TRANSPARENT));
        assert!(job.sections.iter().any(|s| s.format.underline != egui::Stroke::NONE));
    }

    #[test]
    fn markdown_code_bg_is_non_transparent_under_drin_theme_and_short_markers_do_not_panic() {
        let _serial = perfkit::serial();
        for dark_mode in [true, false] {
            let ctx = egui::Context::default();
            let settings = app_io::Settings { dark_mode, ..app_io::Settings::default() };
            crate::theme::apply(&ctx, &settings);
            let style = ctx.style_of(if dark_mode { egui::Theme::Dark } else { egui::Theme::Light });
            assert_eq!(style.visuals.widgets.inactive.bg_fill, Color32::TRANSPARENT);
            assert_ne!(style.visuals.code_bg_color, Color32::TRANSPARENT);

            let text = "inline `code` ** ** *** __ ___ **bold** __strong__\n```rs\nlet x = 1;\n```\n";
            let job = layout_job(&style, text, "markdown", true, &[]);
            assert_eq!(job.text, text);
            let section_text = |s: &egui::text::LayoutSection| {
                &job.text[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)]
            };
            let inline_code = job.sections.iter().find(|s| section_text(s) == "code").expect("inline code section");
            assert_eq!(inline_code.format.background, style.visuals.code_bg_color);
            assert_ne!(inline_code.format.background, Color32::TRANSPARENT);
            let fenced_code =
                job.sections.iter().find(|s| section_text(s) == "let x = 1;").expect("fenced code section");
            assert_eq!(fenced_code.format.background, style.visuals.code_bg_color);
            assert_ne!(fenced_code.format.background, Color32::TRANSPARENT);
        }
    }

    #[test]
    fn syntax_palette_snapshot_matches_per_kind_color() {
        let _serial = perfkit::serial();
        for dark in [true, false] {
            let palette = syntax_palette(dark);
            for (i, kind) in Kind::ALL.into_iter().enumerate() {
                assert_eq!(kind_index(kind), i);
                assert_eq!(palette[kind_index(kind)], color(kind, dark));
            }
        }
    }

    #[test]
    fn bracket_pair_colorization_cycles_palette_by_depth_and_ignores_strings() {
        let _serial = perfkit::serial();
        for dark_mode in [true, false] {
            let ctx = egui::Context::default();
            let settings = app_io::Settings { dark_mode, ..app_io::Settings::default() };
            crate::theme::apply(&ctx, &settings);
            let style = ctx.style_of(if dark_mode { egui::Theme::Dark } else { egui::Theme::Light });
            let pal = crate::theme::palette_for(dark_mode);

            let job = layout_job(&style, "({[]})", "code", true, &[]);
            assert_eq!(job.text, "({[]})");
            let colors: Vec<Color32> = job.sections.iter().map(|s| s.format.color).collect();
            // Adjacent `[]` share depth-2 `pal.ok()` and coalesce into a single section.
            assert_eq!(colors, vec![pal.accent, pal.warn(), pal.ok(), pal.warn(), pal.accent]);
            assert_ne!(pal.accent, pal.warn());
            assert_ne!(pal.warn(), pal.ok());
            assert_ne!(pal.accent, pal.ok());

            // Brackets inside strings must not shift nesting depth; unmatched closing brackets stay at depth 0.
            let mixed = "}(\"(\" + [1])";
            let job = layout_job(&style, mixed, "code", true, &[]);
            assert_eq!(job.text, mixed);
            let bracket_color_at = |byte: usize| {
                job.sections
                    .iter()
                    .find(|s| usize::from(s.byte_range.start) <= byte && byte < usize::from(s.byte_range.end))
                    .map(|s| s.format.color)
            };
            assert_eq!(bracket_color_at(0), Some(pal.accent));
            assert_eq!(bracket_color_at(1), Some(pal.accent));
            assert_eq!(bracket_color_at(8), Some(pal.warn()));
            assert_eq!(bracket_color_at(10), Some(pal.warn()));
            assert_eq!(bracket_color_at(11), Some(pal.accent));
        }
    }
}
