//! Zooming (Ctrl +/-) changes the font size; every new size adds glyphs to egui's font atlas. These tests pin how
//! much memory repeated zooming may keep.

use crate::{shared::Shared, theme, window::EditorWindow};
use egui::{Context, Pos2, RawInput, Rect, Vec2};
use perfkit::{measure, serial};

struct Rig {
    ctx: Context,
    window: EditorWindow,
    settings: app_io::Settings,
    atlas_bytes: usize,
}

impl Rig {
    fn new(text: &str) -> Self {
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [900.0, 600.0]));
        window.tabs[0].replace_text(text);
        let settings = app_io::Settings::default();
        let ctx = Context::default();
        theme::apply(&ctx, &settings);
        Self { ctx, window, settings, atlas_bytes: 0 }
    }

    fn frame(&mut self) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            focused: true,
            ..Default::default()
        };
        let mut spawn = Vec::new();
        let mut sh = Shared {
            settings: &mut self.settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let window = &mut self.window;
        let mut out = self.ctx.run_ui(input, |ui| window.ui(ui, &mut sh));
        for deltas in out.textures_delta.set.values() {
            for delta in deltas.iter().filter(|d| d.pos.is_none()) {
                self.atlas_bytes = delta.image.width() * delta.image.height() * 4;
                // a whole new atlas image
            }
        }
        out.textures_delta.clear();
    }

    fn set_size(&mut self, size: f32, reset: bool) {
        self.settings.font_size = size;
        theme::apply(&self.ctx, &self.settings);
        if reset {
            theme::reset_font_atlas(&self.ctx);
        }
        self.frame();
        self.frame();
    }
}

fn text(lines: usize) -> String {
    "The quick brown fox jumps over the lazy dog 0123456789 {}[]()<>;:,.\n".repeat(lines)
}

fn zoom_through_all_sizes(reset: bool) -> (usize, usize) {
    let mut rig = Rig::new(&text(300));
    rig.frame();
    rig.frame();
    let ((), stats) = measure(|| {
        let mut size = theme::DEFAULT_FONT;
        while size < theme::MAX_FONT {
            size += 1.0;
            rig.set_size(size, reset);
        }
    });
    (stats.retained, rig.atlas_bytes)
}

#[test]
fn zooming_through_every_size_keeps_bounded_memory() {
    let _serial = serial();
    let (kept, atlas) = zoom_through_all_sizes(false);
    let (kept_reset, atlas_reset) = zoom_through_all_sizes(true);
    assert!(
        kept > 2 * 1024 * 1024 && atlas >= 2 * 1024 * 1024,
        "without a reset egui keeps every size: {kept} / {atlas}"
    );
    assert!(kept_reset < 1024 * 1024, "after resets only the current size is kept: {kept_reset} bytes");
    assert!(atlas_reset * 4 <= atlas, "the atlas texture the renderer copies shrinks too: {atlas_reset} vs {atlas}");
}

#[test]
fn resetting_the_atlas_does_not_change_how_text_is_measured() {
    let _serial = serial();
    let mut rig = Rig::new("hello");
    rig.frame();
    let font = egui::FontId::monospace(14.0);
    let width = |rig: &Rig| rig.ctx.fonts_mut(|f| f.glyph_width(&font, 'W'));
    let before = width(&rig);
    for _ in 0..3 {
        theme::reset_font_atlas(&rig.ctx);
        rig.frame();
        rig.frame();
        assert!((width(&rig) - before).abs() < 0.01, "glyph width {} vs {before}", width(&rig));
    }
    assert!(rig.window.tab().text().starts_with("hello"));
}

#[test]
fn only_a_changed_font_size_counts_as_a_zoom() {
    use crate::app::font_size_changed;
    let (a, b) = ((true, 14.0f32.to_bits(), 1.0f32.to_bits()), (true, 15.0f32.to_bits(), 1.0f32.to_bits()));
    assert!(!font_size_changed(None, &a), "the first application is not a zoom");
    assert!(!font_size_changed(Some(&a), &a));
    assert!(!font_size_changed(Some(&a), &(false, a.1, a.2)), "switching theme keeps the glyphs");
    assert!(font_size_changed(Some(&a), &b));
    assert!(font_size_changed(Some(&a), &(true, a.1, 1.1f32.to_bits())));
}

#[test]
fn zooming_in_and_back_out_returns_to_the_starting_memory() {
    let _serial = serial();
    let mut rig = Rig::new(&text(300));
    rig.frame();
    rig.frame();
    let before = rig.atlas_bytes;
    for size in (15..=40).chain((14..=39).rev()) {
        rig.set_size(size as f32, true);
    }
    rig.set_size(theme::DEFAULT_FONT, true);
    assert!(
        rig.atlas_bytes <= before.max(1024 * 1024),
        "atlas {} after a full zoom cycle vs {before} before",
        rig.atlas_bytes
    );
}
