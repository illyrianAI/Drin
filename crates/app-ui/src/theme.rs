//! Drin Pro look: dense IDE chrome. Cool near-black / white surfaces, quiet greys, one teal accent for what is
//! live or chosen. Flat fills, 1px lines, 3px radius: everything here is cheap for the CPU renderer.

use app_io::Settings;
use egui::{
    epaint::Shadow, Color32, Context, CornerRadius, FontId, Stroke, TextStyle, Theme, ThemePreference, Ui, Visuals,
};

pub const MIN_FONT: f32 = app_io::settings::MIN_FONT_SIZE;
pub const MAX_FONT: f32 = app_io::settings::MAX_FONT_SIZE;
pub const DEFAULT_FONT: f32 = app_io::settings::DEFAULT_FONT_SIZE;

/// Colour tokens, one set per theme.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub row: Color32,
    pub line: Color32,
    pub fg: Color32,
    pub dim: Color32,
    pub faint: Color32,
    /// Fills and marks (dots, bars, caret).
    pub accent: Color32,
    /// Accent used for text; darker on the light theme so it stays readable.
    pub accent_text: Color32,
}

pub const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x11, 0x13, 0x17),
    surface: Color32::from_rgb(0x16, 0x18, 0x1D),
    row: Color32::from_rgb(0x1F, 0x23, 0x2A),
    line: Color32::from_rgb(0x25, 0x29, 0x30),
    fg: Color32::from_rgb(0xE6, 0xE8, 0xEB),
    dim: Color32::from_rgb(0xA0, 0xA7, 0xB1),
    faint: Color32::from_rgb(0x8E, 0x96, 0xA3),
    accent: Color32::from_rgb(0x2D, 0xD4, 0xBF),
    accent_text: Color32::from_rgb(0x2D, 0xD4, 0xBF),
};

pub const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    surface: Color32::from_rgb(0xF5, 0xF6, 0xF8),
    row: Color32::from_rgb(0xEB, 0xEE, 0xF2),
    line: Color32::from_rgb(0xDC, 0xE0, 0xE5),
    fg: Color32::from_rgb(0x15, 0x18, 0x1C),
    dim: Color32::from_rgb(0x4F, 0x56, 0x61),
    faint: Color32::from_rgb(0x5F, 0x66, 0x70),
    accent: Color32::from_rgb(0x0F, 0x76, 0x6E),
    accent_text: Color32::from_rgb(0x0C, 0x6B, 0x63),
};

const fn is_dark_color(c: Color32) -> bool {
    (c.r() as u32 * 2126 + c.g() as u32 * 7152 + c.b() as u32 * 722) < 1_280_000
}

fn shift_rgb(c: Color32, delta: i16) -> Color32 {
    let ch = |v: u8| (i16::from(v) + delta).clamp(0, 255) as u8;
    Color32::from_rgb(ch(c.r()), ch(c.g()), ch(c.b()))
}

impl Palette {
    pub const fn is_dark(self) -> bool {
        is_dark_color(self.bg)
    }

    /// Outer shell chrome (menu bar, activity bar, tab strip, status bar).
    pub fn chrome(self) -> Color32 {
        if self == DARK {
            Color32::from_rgb(0x0C, 0x0D, 0x10)
        } else if self == LIGHT {
            Color32::from_rgb(0xEB, 0xED, 0xF0)
        } else if self.is_dark() {
            self.bg.gamma_multiply(0.82)
        } else {
            self.surface.gamma_multiply(0.95)
        }
    }

    /// Elevated surface for popups, menus, find box, and modal dialogs.
    pub fn raised(self) -> Color32 {
        if self == DARK {
            Color32::from_rgb(0x1C, 0x1F, 0x25)
        } else if self == LIGHT {
            Color32::from_rgb(0xFF, 0xFF, 0xFF)
        } else {
            shift_rgb(self.surface, if self.is_dark() { 8 } else { -8 })
        }
    }

    /// Active/selected row fill.
    pub fn row_active(self) -> Color32 {
        if self == DARK {
            Color32::from_rgb(0x26, 0x2B, 0x33)
        } else if self == LIGHT {
            Color32::from_rgb(0xE5, 0xE9, 0xEE)
        } else {
            shift_rgb(self.row, if self.is_dark() { 10 } else { -10 })
        }
    }

    /// Stronger divider/input border.
    pub fn line_strong(self) -> Color32 {
        if self == DARK {
            Color32::from_rgb(0x35, 0x3A, 0x44)
        } else if self == LIGHT {
            Color32::from_rgb(0xC3, 0xC9, 0xD1)
        } else {
            shift_rgb(self.line, if self.is_dark() { 18 } else { -18 })
        }
    }

    /// Foreground on an accent-filled pill or primary button.
    pub const fn on_accent(self) -> Color32 {
        if is_dark_color(self.accent) {
            Color32::WHITE
        } else {
            Color32::from_rgb(0x04, 0x20, 0x1C)
        }
    }

    pub const fn ok(self) -> Color32 {
        if self.is_dark() {
            Color32::from_rgb(0x4C, 0xC3, 0x8A)
        } else {
            Color32::from_rgb(0x12, 0x6E, 0x3E)
        }
    }

    pub const fn warn(self) -> Color32 {
        if self.is_dark() {
            Color32::from_rgb(0xE5, 0xA7, 0x3A)
        } else {
            Color32::from_rgb(0x8A, 0x50, 0x05)
        }
    }

    pub const fn danger(self) -> Color32 {
        if self.is_dark() {
            Color32::from_rgb(0xF2, 0x77, 0x7F)
        } else {
            Color32::from_rgb(0xB8, 0x25, 0x33)
        }
    }

    pub const fn info(self) -> Color32 {
        if self.is_dark() {
            Color32::from_rgb(0x6C, 0xA8, 0xF7)
        } else {
            Color32::from_rgb(0x1F, 0x5F, 0xC4)
        }
    }
}

/// A theme contributed by an extension, resolved to colours.
#[derive(Clone, Copy, PartialEq)]
pub struct Custom {
    pub dark: bool,
    pub palette: Palette,
    /// Syntax colours by `formats::syntax::Kind::ALL` index; `None` keeps the built-in colour.
    pub syntax: [Option<Color32>; 11],
}

static ACTIVE: std::sync::RwLock<Option<Custom>> = std::sync::RwLock::new(None);

/// Background of a find match (`--find`).
pub fn find_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgba_unmultiplied(0xE5, 0xA7, 0x3A, 71)
    } else {
        Color32::from_rgba_unmultiplied(0xF5, 0xB4, 0x28, 77)
    }
}

/// Background of the currently active find match (`--find-cur`).
pub fn find_current_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgba_unmultiplied(0xE5, 0xA7, 0x3A, 115)
    } else {
        Color32::from_rgba_unmultiplied(0xF5, 0xA0, 0x14, 153)
    }
}

/// The extension theme in force, if any.
pub fn active() -> Option<Custom> {
    *ACTIVE.read().unwrap_or_else(|p| p.into_inner())
}

fn set_active(custom: Option<Custom>) {
    *ACTIVE.write().unwrap_or_else(|p| p.into_inner()) = custom;
}

/// The palette of the theme `ui` is currently drawn in: the selected extension theme for its own mode, else ours.
pub fn palette(ui: &Ui) -> Palette {
    palette_for(ui.visuals().dark_mode)
}

pub fn palette_for(dark: bool) -> Palette {
    match active() {
        Some(c) if c.dark == dark => c.palette,
        _ if dark => DARK,
        _ => LIGHT,
    }
}

/// An extension theme's colour for a syntax token, when the active theme sets one for this mode.
pub fn syntax_color(kind: formats::syntax::Kind, dark: bool) -> Option<Color32> {
    let c = active().filter(|c| c.dark == dark)?;
    let index = formats::syntax::Kind::ALL.iter().position(|k| *k == kind)?;
    c.syntax[index]
}

/// Converts a parsed extension theme into a `Custom` palette and syntax table.
pub fn custom_from_info(entry: &crate::ext::ThemeInfo) -> Option<Custom> {
    let color = |name: &str| {
        let [r, g, b] = entry.colors.get(name).copied()?;
        Some(Color32::from_rgb(r, g, b))
    };
    let palette = Palette {
        bg: color("bg")?,
        surface: color("surface")?,
        row: color("row")?,
        line: color("line")?,
        fg: color("fg")?,
        dim: color("dim")?,
        faint: color("faint")?,
        accent: color("accent")?,
        accent_text: color("accent_text")?,
    };
    let mut syntax = [None; 11];
    for (i, kind) in formats::syntax::Kind::ALL.iter().enumerate() {
        syntax[i] = entry.syntax.get(kind.name()).map(|[r, g, b]| Color32::from_rgb(*r, *g, *b));
    }
    Some(Custom { dark: entry.dark, palette, syntax })
}

/// Resolves the `theme` setting against the installed themes. `None` when it names no available theme.
pub fn resolve(key: Option<&str>) -> Option<Custom> {
    let key = key?;
    let themes = crate::ext::themes();
    let entry = themes.iter().find(|t| t.key == key)?;
    custom_from_info(entry)
}

/// A fingerprint of the theme the settings select right now (0: built-in), to notice when it must be re-applied.
pub fn fingerprint(settings: &Settings) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some(c) = resolve(settings.theme.as_deref()) else { return 0 };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    settings.theme.hash(&mut h);
    c.dark.hash(&mut h);
    for color in [c.palette.bg, c.palette.fg, c.palette.accent, c.palette.surface, c.palette.dim] {
        color.to_array().hash(&mut h);
    }
    h.finish() | 1
}

fn visuals(p: Palette, dark: bool) -> Visuals {
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.raised();
    v.extreme_bg_color = p.surface;
    v.faint_bg_color = p.row;
    v.code_bg_color = p.row;
    v.window_stroke = Stroke::new(1.0, p.line_strong());
    v.window_corner_radius = CornerRadius::same(3);
    v.menu_corner_radius = CornerRadius::same(3);
    v.window_shadow =
        Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(if dark { 115 } else { 36 }) };
    v.popup_shadow = v.window_shadow;
    v.weak_text_color = Some(p.dim);
    v.warn_fg_color = p.warn();
    v.error_fg_color = p.danger();
    v.hyperlink_color = p.accent_text;
    v.selection.bg_fill = p.accent.gamma_multiply(0.24);
    v.selection.stroke = Stroke::new(1.0, p.accent_text);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);
    v.text_cursor.blink = false;

    let radius = CornerRadius::same(3);
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.fg);
    w.noninteractive.bg_fill = p.bg;
    w.noninteractive.weak_bg_fill = p.bg;
    for (state, fill, fg) in [
        (&mut w.inactive, Color32::TRANSPARENT, p.dim),
        (&mut w.hovered, p.row, p.fg),
        (&mut w.active, p.row, p.fg),
        (&mut w.open, p.row, p.fg),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.fg_stroke = Stroke::new(1.0, fg);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    w.inactive.bg_stroke = Stroke::NONE;
    w.hovered.bg_stroke = Stroke::new(1.0, p.line);
    w.active.bg_stroke = Stroke::new(1.0, p.accent_text);
    w.open.bg_stroke = Stroke::new(1.0, p.line);
    v
}

/// Applies dark/light mode, full-app UI zoom, and the editor font size.
pub fn apply(ctx: &Context, settings: &Settings) {
    // Zoom is ours (Ctrl +/-/0); egui's built-in zoom_with_keyboard would swallow the keys.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.set_zoom_factor(settings.ui_zoom.clamp(app_io::settings::MIN_UI_ZOOM, app_io::settings::MAX_UI_ZOOM));
    install_fonts(ctx);
    set_active(resolve(settings.theme.as_deref()));
    ctx.set_visuals_of(Theme::Dark, visuals(palette_for(true), true));
    ctx.set_visuals_of(Theme::Light, visuals(palette_for(false), false));
    ctx.set_theme(if settings.dark_mode { ThemePreference::Dark } else { ThemePreference::Light });
    let size = settings.font_size.clamp(MIN_FONT, MAX_FONT);
    const UI_FONT: f32 = 13.5;
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(TextStyle::Monospace, FontId::monospace(size));
        style.text_styles.insert(TextStyle::Body, FontId::proportional(UI_FONT));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(UI_FONT));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(18.0));
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.button_padding = egui::vec2(10.0, 3.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.menu_margin = egui::Margin::same(4);
    });
}

/// Forgets every glyph egui has rasterised. egui keeps the glyphs of *every* font size it has ever drawn, so zooming
/// through the sizes grows the atlas (and the renderer's copy of it) for good; after a zoom only the current size
/// is needed and it is re-rasterised on demand. egui rebuilds its fonts only when the definitions differ, so every
/// font application bumps a monotonic `atlas_gen` encoded into an invisible vertical offset of `Inter`.
pub fn reset_font_atlas(ctx: &Context) {
    apply_fonts(ctx, true);
}

#[derive(Clone, Copy, Default)]
struct FontState {
    atlas_gen: u64,
    widths: u32,
    generation: Option<u64>,
}

const LOCALE_FONT_NAME: &str = "Drin locale fallback";

fn font_state_id() -> egui::Id {
    egui::Id::NULL.with("drin-font-state")
}

fn atlas_y_offset(atlas_gen: u64) -> f32 {
    if atlas_gen == 0 {
        0.0
    } else {
        1e-7 * ((atlas_gen % 4096) as f32 + 1.0)
    }
}

/// Fingerprint of the font atlas currently active in `ui` (active `FontDefinitions` + `pixels_per_point`).
/// Keying cached `Arc<egui::Galley>` entries off this prevents stale UV coordinates after `reset_font_atlas`,
/// locale/tab font updates, or DPI changes without racing with egui's next-frame `set_fonts` deferral.
pub(crate) fn font_atlas_key(ui: &Ui) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ui.fonts(|fonts| {
        let defs = fonts.definitions();
        defs.font_data.get("Inter").map_or(0u32, |f| f.tweak.y_offset_factor.to_bits()).hash(&mut h);
        defs.font_data.len().hash(&mut h);
        defs.font_data.contains_key(LOCALE_FONT_NAME).hash(&mut h);
    });
    ui.pixels_per_point().to_bits().hash(&mut h);
    h.finish()
}

fn apply_fonts(ctx: &Context, repaint: bool) {
    let state = ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<FontState>(font_state_id());
        state.atlas_gen = state.atlas_gen.wrapping_add(1);
        *state
    });
    ctx.set_fonts(font_definitions_with(state.atlas_gen, state.widths, crate::i18n::font()));
    if repaint {
        ctx.request_repaint();
    }
}

const INTER: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");

/// Inter for the interface and JetBrains Mono for text and numbers, both compiled in (SIL OFL, licences next to the
/// files) with cross-family fallback so every UI glyph exists without shipping `epaint_default_fonts` (~1.4 MB).
/// `flip` toggles the invisible offset that makes egui rebuild its fonts (see [`reset_font_atlas`]).
#[cfg(test)]
fn font_definitions(flip: bool) -> egui::FontDefinitions {
    font_definitions_with(u64::from(flip), 0, None)
}

fn font_definitions_with(
    atlas_gen: u64,
    widths: u32,
    locale: Option<std::sync::Arc<egui::FontData>>,
) -> egui::FontDefinitions {
    use egui::{FontData, FontFamily};
    let mut definitions = egui::FontDefinitions::empty();
    definitions.font_data.insert("Inter".to_owned(), std::sync::Arc::new(FontData::from_static(INTER)));
    definitions
        .font_data
        .insert("JetBrains Mono".to_owned(), std::sync::Arc::new(FontData::from_static(JETBRAINS_MONO)));
    definitions.families.insert(FontFamily::Proportional, vec!["Inter".to_owned(), "JetBrains Mono".to_owned()]);
    definitions.families.insert(FontFamily::Monospace, vec!["JetBrains Mono".to_owned(), "Inter".to_owned()]);
    if let Some(font) = definitions.font_data.get_mut("Inter") {
        std::sync::Arc::make_mut(font).tweak.y_offset_factor = atlas_y_offset(atlas_gen);
    }
    for width in 1..=app_io::editor_settings::MAX_TAB_WIDTH {
        if widths & (1 << width) == 0 {
            continue;
        }
        let egui::FontFamily::Name(name) = tab_font(width) else { continue };
        let mut font = FontData::from_static(JETBRAINS_MONO);
        font.tweak.tab_size = f32::from(width);
        let name = name.to_string();
        definitions.font_data.insert(name.clone(), std::sync::Arc::new(font));
        definitions.families.insert(tab_font(width), vec![name, "JetBrains Mono".to_owned(), "Inter".to_owned()]);
    }
    if let Some(font) = locale {
        definitions.font_data.insert(LOCALE_FONT_NAME.into(), font);
        for family in definitions.families.values_mut() {
            family.push(LOCALE_FONT_NAME.into());
        }
    }
    definitions
}

fn tab_font(width: u8) -> egui::FontFamily {
    egui::FontFamily::Name(format!("Drin monospace tab {width}").into())
}

/// Requests the uncommon tab widths only when a visible document needs them.
pub(crate) fn tab_font_for(ctx: &Context, width: u8) -> Option<egui::FontFamily> {
    if !(1..=app_io::editor_settings::MAX_TAB_WIDTH).contains(&width)
        || width == app_io::editor_settings::DEFAULT_TAB_WIDTH
    {
        return None;
    }
    let family = tab_font(width);
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        return Some(family);
    }
    let added = ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<FontState>(font_state_id());
        let bit = 1 << width;
        if state.widths & bit != 0 {
            return false;
        }
        state.widths |= bit;
        true
    });
    if added {
        apply_fonts(ctx, true);
    }
    ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)).then_some(family)
}

/// Installs fonts for the current locale on each window's own context.
pub(crate) fn install_fonts(ctx: &Context) {
    let generation = crate::i18n::font_generation();
    let next = ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<FontState>(font_state_id());
        if state.generation == Some(generation) {
            return None;
        }
        let replacing = state.generation.is_some();
        state.generation = Some(generation);
        Some(replacing)
    });
    if let Some(replacing) = next {
        apply_fonts(ctx, replacing);
    }
}

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn the_bundled_fonts_lead_their_families_and_cross_fallback() {
        let d = font_definitions(false);
        assert_eq!(d.font_data.len(), 2);
        assert_eq!(
            d.families.get(&egui::FontFamily::Proportional).map(Vec::as_slice),
            Some(["Inter".to_owned(), "JetBrains Mono".to_owned()].as_slice())
        );
        assert_eq!(
            d.families.get(&egui::FontFamily::Monospace).map(Vec::as_slice),
            Some(["JetBrains Mono".to_owned(), "Inter".to_owned()].as_slice())
        );
        // The two states differ only by the invisible offset, so flipping forces egui to rebuild its fonts.
        assert_ne!(
            font_definitions(false).font_data["Inter"].tweak.y_offset_factor,
            font_definitions(true).font_data["Inter"].tweak.y_offset_factor
        );
        assert!(INTER.len() > 100_000 && JETBRAINS_MONO.len() > 100_000);
    }

    /// Heap cost of the two bundled fonts on top of egui's built-in ones, measured over a frame that lays out text in
    /// both families (the font files themselves are static and not counted).
    #[test]
    fn the_bundled_fonts_add_little_heap() {
        let _serial = perfkit::serial();
        let frame = |bundled: bool| {
            let ctx = Context::default();
            if bundled {
                ctx.set_fonts(font_definitions(false));
            }
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("The quick brown fox jumps over the lazy dog 0123456789 {}[]()");
                ui.label(egui::RichText::new("fn main() { println!(\"hello\"); } // 0123456789").monospace());
            });
            out.textures_delta.clear();
        };
        let ((), base) = perfkit::measure(|| frame(false));
        let ((), with) = perfkit::measure(|| frame(true));
        eprintln!("heap peak: built-in fonts {} B, bundled fonts {} B", base.peak_extra, with.peak_extra);
        assert!(with.peak_extra < base.peak_extra + 6 * 1024 * 1024, "bundled fonts cost {} B", with.peak_extra);
    }

    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// A symbol none of the fonts has is drawn as an empty box. Every non-ASCII character in a string literal of the UI
    /// must exist in the proportional or the monospace family (the bundled fonts, then egui's built-in fallbacks).
    #[test]
    fn every_symbol_the_ui_prints_has_a_glyph() {
        let ctx = Context::default();
        ctx.set_fonts(font_definitions(false));
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let (proportional, monospace) = (egui::FontId::proportional(14.0), egui::FontId::monospace(14.0));
        let mut files = Vec::new();
        rust_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut missing = std::collections::BTreeMap::<char, String>::new();
        for file in files {
            let Ok(source) = std::fs::read_to_string(&file) else { continue };
            // Doc and line comments may use any symbol; only code can reach the screen.
            // Test code may carry any text (CJK samples, say); only product code reaches the screen.
            let product = source.split("#[cfg(test)]").next().unwrap_or_default();
            let code: String =
                product.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
            for literal in code.split('"').skip(1).step_by(2) {
                for c in literal.chars().filter(|c| !c.is_ascii()) {
                    let has = ctx.fonts_mut(|f| f.has_glyph(&proportional, c) || f.has_glyph(&monospace, c));
                    if !has {
                        missing.entry(c).or_insert_with(|| file.display().to_string());
                    }
                }
            }
        }
        for s in crate::i18n::all_builtin_strings() {
            for c in s.chars().filter(|c| !c.is_ascii()) {
                let has = ctx.fonts_mut(|f| f.has_glyph(&proportional, c) || f.has_glyph(&monospace, c));
                if !has {
                    missing.entry(c).or_insert_with(|| "i18n".to_owned());
                }
            }
        }
        assert!(missing.is_empty(), "symbols without a glyph (drawn as boxes): {missing:#?}");
    }

    #[test]
    fn custom_themes_derive_distinct_elevated_and_active_tokens() {
        let custom_dark = Palette {
            bg: Color32::from_rgb(0x18, 0x1A, 0x20),
            surface: Color32::from_rgb(0x20, 0x24, 0x2C),
            row: Color32::from_rgb(0x28, 0x2D, 0x36),
            line: Color32::from_rgb(0x34, 0x3A, 0x44),
            fg: Color32::from_rgb(0xE6, 0xE8, 0xEB),
            dim: Color32::from_rgb(0xA0, 0xA7, 0xB1),
            faint: Color32::from_rgb(0x8E, 0x96, 0xA3),
            accent: Color32::from_rgb(0x2D, 0xD4, 0xBF),
            accent_text: Color32::from_rgb(0x2D, 0xD4, 0xBF),
        };
        assert_ne!(custom_dark.raised(), custom_dark.surface);
        assert!(custom_dark.raised().r() > custom_dark.surface.r());
        assert_ne!(custom_dark.row_active(), custom_dark.row);
        assert!(custom_dark.row_active().r() > custom_dark.row.r());
        assert_ne!(custom_dark.line_strong(), custom_dark.line);
        assert!(custom_dark.line_strong().r() > custom_dark.line.r());

        let custom_light = Palette {
            bg: Color32::from_rgb(0xFD, 0xF6, 0xE3),
            surface: Color32::from_rgb(0xF5, 0xEE, 0xDC),
            row: Color32::from_rgb(0xEE, 0xE8, 0xD5),
            line: Color32::from_rgb(0xE0, 0xDC, 0xCC),
            fg: Color32::from_rgb(0x2A, 0x2A, 0x2A),
            dim: Color32::from_rgb(0x5C, 0x61, 0x66),
            faint: Color32::from_rgb(0x7A, 0x7F, 0x85),
            accent: Color32::from_rgb(0x2A, 0xA1, 0x98),
            accent_text: Color32::from_rgb(0x00, 0x65, 0x5E),
        };
        assert_ne!(custom_light.raised(), custom_light.surface);
        assert!(custom_light.raised().r() < custom_light.surface.r());
        assert_ne!(custom_light.row_active(), custom_light.row);
        assert!(custom_light.row_active().r() < custom_light.row.r());
        assert_ne!(custom_light.line_strong(), custom_light.line);
        assert!(custom_light.line_strong().r() < custom_light.line.r());
    }
}
