//! Per-document toolbar at the right end of the tab strip: view mode switcher, word wrap, capability-driven
//! format/minify actions, and bounded custom extension actions (at most 3 per extension, 6 total).

use crate::{
    actions::{Action, Actions},
    commands::Command,
    i18n::tr,
    theme,
};
use app_io::editor_settings::ViewMode;
use egui::{pos2, vec2, Align, CornerRadius, FontId, Painter, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

#[cfg(feature = "plugins")]
pub const MAX_CUSTOM_PER_EXTENSION: usize = 3;
pub const MAX_CUSTOM_TOTAL: usize = 6;

/// Allowlisted vector icons that extension commands may place on the document toolbar.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomIcon {
    Minify,
    Format,
    Sort,
    Check,
    Sparkle,
    Code,
    Transform,
    Play,
    Filter,
    Copy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomTool {
    pub icon: CustomIcon,
    pub tip: String,
    pub command: Command,
}

pub struct DocTools<'a> {
    pub word_wrap: bool,
    pub can_format: bool,
    pub can_minify: bool,
    pub view_mode: Option<ViewMode>,
    pub custom: &'a [CustomTool],
}

#[derive(Clone, Copy)]
enum Glyph {
    Wrap,
    Custom(CustomIcon),
}

/// Collects custom extension toolbar buttons applicable to `format_id`, enforcing per-extension and total caps.
#[cfg(feature = "plugins")]
pub fn collect_custom_tools(
    ctx: &egui::Context,
    format_id: &str,
    commands: &[crate::ext::ExtCommand],
) -> Vec<CustomTool> {
    use extensions::manifest::ToolbarIcon;
    use std::collections::HashMap;
    let mut per_ext: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::new();
    for cmd in commands {
        let Some(tb) = &cmd.toolbar else { continue };
        if !tb.formats.is_empty() && !tb.formats.iter().any(|f| f == format_id) {
            continue;
        }
        let count = per_ext.entry(cmd.extension.as_str()).or_default();
        if *count >= MAX_CUSTOM_PER_EXTENSION {
            continue;
        }
        *count += 1;
        let icon = match tb.icon {
            ToolbarIcon::Minify => CustomIcon::Minify,
            ToolbarIcon::Format => CustomIcon::Format,
            ToolbarIcon::Sort => CustomIcon::Sort,
            ToolbarIcon::Check => CustomIcon::Check,
            ToolbarIcon::Sparkle => CustomIcon::Sparkle,
            ToolbarIcon::Code => CustomIcon::Code,
            ToolbarIcon::Transform => CustomIcon::Transform,
            ToolbarIcon::Play => CustomIcon::Play,
            ToolbarIcon::Filter => CustomIcon::Filter,
            ToolbarIcon::Copy => CustomIcon::Copy,
        };
        let command = Command::Extension(cmd.handle);
        let tip = match crate::keybindings::label(ctx, command, cmd.shortcut) {
            Some(shortcut) => format!("{} ({shortcut})", cmd.label),
            None => cmd.label.clone(),
        };
        out.push(CustomTool { icon, tip, command });
        if out.len() >= MAX_CUSTOM_TOTAL {
            break;
        }
    }
    out
}

/// Measures the exact width needed by the document toolbar so the tab strip never collides with it.
pub fn desired_width(ui: &Ui, tools: &DocTools<'_>) -> f32 {
    let custom_count = tools.custom.len().min(MAX_CUSTOM_TOTAL);
    let buttons = 1 + usize::from(tools.can_format) + usize::from(tools.can_minify) + custom_count;
    let gaps = buttons.saturating_sub(1);
    let base = buttons as f32 * 26.0 + gaps as f32 * 2.0 + 6.0 + 8.0;
    if tools.view_mode.is_none() {
        return base;
    }
    let font = FontId::proportional(12.0);
    let labels = [
        tr("doc_toolbar.mode_edit", "Edit"),
        tr("doc_toolbar.mode_split", "Split"),
        tr("doc_toolbar.mode_preview", "Preview"),
    ];
    let text_w: f32 = ui.fonts_mut(|f| {
        labels
            .iter()
            .map(|label| f.layout_no_wrap(label.as_ref().to_owned(), font.clone(), egui::Color32::WHITE).size().x)
            .sum()
    });
    // Each button has 6px left + 6px right padding (plus rounding headroom), 1px gaps, frame margin/stroke, and 4px spacer.
    let switcher_w = text_w + 3.0 * 14.0 + 2.0 + 4.0 + 2.0 + 4.0 + 8.0;
    (base + switcher_w).ceil()
}

pub fn show(ui: &mut Ui, tools: &DocTools<'_>, actions: &mut Actions) {
    let p = theme::palette(ui);
    ui.with_layout(crate::i18n::opposite_horizontal(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for custom in tools.custom.iter().take(MAX_CUSTOM_TOTAL).rev() {
            if tool_response(ui, Glyph::Custom(custom.icon), false, &custom.tip).clicked() {
                actions.push(Action::Run(custom.command));
            }
        }
        if tools.can_minify {
            let minify_tip = crate::keybindings::with_shortcut(
                ui.ctx(),
                &tr("doc_toolbar.minify", "Minify document"),
                Command::MinifyDoc,
            );
            if tool_response(ui, Glyph::Custom(CustomIcon::Minify), false, &minify_tip).clicked() {
                actions.push(Action::Run(Command::MinifyDoc));
            }
        }
        if tools.can_format {
            let format_tip = crate::keybindings::with_shortcut(
                ui.ctx(),
                &tr("doc_toolbar.format", "Format document"),
                Command::FormatDoc,
            );
            if tool_response(ui, Glyph::Custom(CustomIcon::Format), false, &format_tip).clicked() {
                actions.push(Action::Run(Command::FormatDoc));
            }
        }
        let wrap_tip = crate::keybindings::with_shortcut(
            ui.ctx(),
            &tr("doc_toolbar.wrap", "Toggle word wrap"),
            Command::ToggleWrap,
        );
        if tool_response(ui, Glyph::Wrap, tools.word_wrap, &wrap_tip).clicked() {
            actions.push(Action::Run(Command::ToggleWrap));
        }
        if let Some(current) = tools.view_mode {
            ui.add_space(4.0);
            view_mode_switcher(ui, current, actions);
        }
        // Left 1px divider separating the document toolbar from the tabs.
        let (sep, _) = ui.allocate_exact_size(vec2(6.0, 20.0), Sense::hover());
        ui.painter().line_segment(
            [pos2(sep.center().x, sep.top()), pos2(sep.center().x, sep.bottom())],
            Stroke::new(1.0, p.line),
        );
    });
}

fn view_mode_switcher(ui: &mut Ui, current: ViewMode, actions: &mut Actions) {
    let p = theme::palette(ui);
    egui::Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(2, 1))
        .show(ui, |ui| {
            ui.with_layout(crate::i18n::horizontal(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 1.0;
                ui.spacing_mut().button_padding = vec2(6.0, 2.0);
                ui.spacing_mut().interact_size.x = 0.0;
                for (mode, label, tip) in [
                    (
                        ViewMode::Edit,
                        tr("doc_toolbar.mode_edit", "Edit"),
                        tr("doc_toolbar.mode_edit_tip", "Edit source only"),
                    ),
                    (
                        ViewMode::Split,
                        tr("doc_toolbar.mode_split", "Split"),
                        tr("doc_toolbar.mode_split_tip", "Side-by-side editor and live preview"),
                    ),
                    (
                        ViewMode::Preview,
                        tr("doc_toolbar.mode_preview", "Preview"),
                        tr("doc_toolbar.mode_preview_tip", "Full-width rendered preview"),
                    ),
                ] {
                    let active = current == mode;
                    let text_color = if active { p.fg } else { p.dim };
                    let button = egui::Button::new(RichText::new(label.as_ref()).size(12.0).color(text_color))
                        .fill(if active { p.row_active() } else { egui::Color32::TRANSPARENT })
                        .corner_radius(CornerRadius::same(2))
                        .min_size(vec2(0.0, 20.0));
                    let resp = ui.add(button).on_hover_ui(|ui| {
                        ui.label(crate::keybindings::with_shortcut(ui.ctx(), tip.as_ref(), Command::TogglePreview));
                    });
                    if resp.clicked() && !active {
                        actions.push(Action::SetViewMode(mode));
                    }
                }
            });
        });
}

fn tool_response(ui: &mut Ui, glyph: Glyph, on: bool, tip: &str) -> egui::Response {
    let p = theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 24.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, 3.0, p.row_active());
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, p.row);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, 3.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    }
    let stroke = Stroke::new(1.4, if on || resp.hovered() { p.fg } else { p.dim });
    draw(ui.painter(), glyph, rect.center(), stroke);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

fn draw(g: &Painter, glyph: Glyph, c: egui::Pos2, s: Stroke) {
    let at = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    match glyph {
        Glyph::Wrap => {
            g.line_segment([at(-7.0, -5.0), at(7.0, -5.0)], s);
            g.line_segment([at(-7.0, 0.0), at(4.0, 0.0)], s);
            g.line_segment([at(4.0, 0.0), at(4.0, 5.0)], s);
            g.line_segment([at(4.0, 5.0), at(-1.0, 5.0)], s);
        }
        Glyph::Custom(CustomIcon::Format) => {
            for (i, w) in [7.0, 4.0, 7.0, 4.0].into_iter().enumerate() {
                let y = -6.0 + i as f32 * 4.0;
                g.line_segment([at(-7.0, y), at(-7.0 + w * 2.0, y)], s);
            }
        }
        Glyph::Custom(CustomIcon::Minify) => {
            g.line_segment([at(0.0, -6.0), at(0.0, 6.0)], s);
            g.line_segment([at(-6.5, 0.0), at(-2.5, 0.0)], s);
            g.line_segment([at(-4.5, -2.5), at(-2.0, 0.0)], s);
            g.line_segment([at(-4.5, 2.5), at(-2.0, 0.0)], s);
            g.line_segment([at(6.5, 0.0), at(2.5, 0.0)], s);
            g.line_segment([at(4.5, -2.5), at(2.0, 0.0)], s);
            g.line_segment([at(4.5, 2.5), at(2.0, 0.0)], s);
        }
        Glyph::Custom(CustomIcon::Sort) => {
            g.line_segment([at(-3.0, 5.0), at(-3.0, -5.0)], s);
            g.line_segment([at(-5.5, -2.5), at(-3.0, -5.0)], s);
            g.line_segment([at(-0.5, -2.5), at(-3.0, -5.0)], s);
            g.line_segment([at(3.0, -5.0), at(3.0, 5.0)], s);
            g.line_segment([at(0.5, 2.5), at(3.0, 5.0)], s);
            g.line_segment([at(5.5, 2.5), at(3.0, 5.0)], s);
        }
        Glyph::Custom(CustomIcon::Check) => {
            g.line_segment([at(-5.0, 0.5), at(-1.5, 4.5)], s);
            g.line_segment([at(-1.5, 4.5), at(5.5, -4.0)], s);
        }
        Glyph::Custom(CustomIcon::Sparkle) => {
            g.line_segment([at(0.0, -6.0), at(0.0, 6.0)], s);
            g.line_segment([at(-6.0, 0.0), at(6.0, 0.0)], s);
            g.line_segment([at(-3.0, -3.0), at(3.0, 3.0)], s);
            g.line_segment([at(-3.0, 3.0), at(3.0, -3.0)], s);
        }
        Glyph::Custom(CustomIcon::Code) => {
            g.line_segment([at(-2.5, -3.5), at(-6.0, 0.0)], s);
            g.line_segment([at(-6.0, 0.0), at(-2.5, 3.5)], s);
            g.line_segment([at(2.5, -3.5), at(6.0, 0.0)], s);
            g.line_segment([at(6.0, 0.0), at(2.5, 3.5)], s);
            g.line_segment([at(-1.0, 4.5), at(1.0, -4.5)], s);
        }
        Glyph::Custom(CustomIcon::Transform) => {
            g.line_segment([at(-5.5, -2.5), at(5.5, -2.5)], s);
            g.line_segment([at(3.0, -5.0), at(5.5, -2.5)], s);
            g.line_segment([at(3.0, 0.0), at(5.5, -2.5)], s);
            g.line_segment([at(5.5, 2.5), at(-5.5, 2.5)], s);
            g.line_segment([at(-3.0, 0.0), at(-5.5, 2.5)], s);
            g.line_segment([at(-3.0, 5.0), at(-5.5, 2.5)], s);
        }
        Glyph::Custom(CustomIcon::Play) => {
            g.line_segment([at(-3.5, -5.0), at(5.0, 0.0)], s);
            g.line_segment([at(5.0, 0.0), at(-3.5, 5.0)], s);
            g.line_segment([at(-3.5, 5.0), at(-3.5, -5.0)], s);
        }
        Glyph::Custom(CustomIcon::Filter) => {
            g.line_segment([at(-6.0, -4.5), at(6.0, -4.5)], s);
            g.line_segment([at(-6.0, -4.5), at(-1.5, 1.0)], s);
            g.line_segment([at(6.0, -4.5), at(1.5, 1.0)], s);
            g.line_segment([at(-1.5, 1.0), at(-1.5, 5.5)], s);
            g.line_segment([at(1.5, 1.0), at(1.5, 5.5)], s);
            g.line_segment([at(-1.5, 5.5), at(1.5, 5.5)], s);
        }
        Glyph::Custom(CustomIcon::Copy) => {
            g.rect_stroke(Rect::from_min_max(at(-5.5, -5.5), at(1.5, 2.5)), 1.0, s, StrokeKind::Inside);
            g.rect_stroke(Rect::from_min_max(at(-1.5, -2.5), at(5.5, 5.5)), 1.0, s, StrokeKind::Inside);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    fn collect_texts(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
            _ => {}
        }
    }

    #[test]
    fn toolbar_shows_minify_and_format_only_when_supported_and_has_no_more_menu() {
        let _serial = perfkit::serial();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 32.0));
        let render = |can_format, can_minify| {
            let ctx = egui::Context::default();
            let mut actions = Actions::new();
            let tools = DocTools { word_wrap: false, can_format, can_minify, view_mode: None, custom: &[] };
            let mut out = ctx.run_ui(RawInput { screen_rect: Some(rect), focused: true, ..Default::default() }, |ui| {
                show(ui, &tools, &mut actions);
            });
            out.textures_delta.clear();
            let mut texts = Vec::new();
            out.shapes.iter().for_each(|s| collect_texts(&s.shape, &mut texts));
            let mut w = 0.0;
            let mut w_out = ctx.run_ui(RawInput::default(), |ui| w = desired_width(ui, &tools));
            w_out.textures_delta.clear();
            (texts, w)
        };

        // Markdown/Plain: Format + Wrap (no Minify, no ...).
        let (md_texts, _) = render(true, false);
        assert!(md_texts.is_empty());

        // Clicking rightmost button when JSON has Format + Minify runs MinifyDoc directly (no popup menu).
        let ctx = egui::Context::default();
        let tools = DocTools { word_wrap: false, can_format: true, can_minify: true, view_mode: None, custom: &[] };
        let click_pos = Pos2::new(rect.right() - 13.0, 14.0);
        let click = |pressed| Event::PointerButton {
            pos: click_pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = Actions::new();
        let mut layout_out =
            ctx.run_ui(RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| show(ui, &tools, &mut actions));
        layout_out.textures_delta.clear();
        actions.clear();
        let mut click_out = ctx.run_ui(
            RawInput {
                screen_rect: Some(rect),
                events: vec![Event::PointerMoved(click_pos), click(true), click(false)],
                focused: true,
                ..Default::default()
            },
            |ui| show(ui, &tools, &mut actions),
        );
        click_out.textures_delta.clear();
        assert!(actions.contains(&Action::Run(Command::MinifyDoc)), "expected direct MinifyDoc, got {actions:?}");
        assert!(render(false, true).1 < render(true, true).1, "width shrinks when format is unsupported");
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn custom_toolbar_icons_cap_at_three_per_extension_and_six_total_and_run_extension_commands() {
        use crate::ext::ExtCommand;
        use extensions::manifest::{ToolbarIcon, ToolbarSpec};

        let mk = |handle, ext: &str, icon, formats: &[&str]| ExtCommand {
            handle,
            id: format!("{ext}/c{handle}"),
            label: format!("Tool {handle}"),
            extension: ext.into(),
            menu: None,
            shortcut: None,
            conflict: None,
            toolbar: Some(ToolbarSpec { icon, formats: formats.iter().map(|s| (*s).to_owned()).collect() }),
        };
        let cmds = vec![
            // Extension A declares 4 matching items -> capped at 3.
            mk(1, "acme.a", ToolbarIcon::Sort, &["json"]),
            mk(2, "acme.a", ToolbarIcon::Check, &[]),
            mk(3, "acme.a", ToolbarIcon::Sparkle, &["json"]),
            mk(4, "acme.a", ToolbarIcon::Play, &["json"]),
            // Extension B skips markdown-only item, adds 3 matching items -> 6 total.
            mk(5, "acme.b", ToolbarIcon::Code, &["markdown"]),
            mk(6, "acme.b", ToolbarIcon::Transform, &["json"]),
            mk(7, "acme.b", ToolbarIcon::Filter, &[]),
            mk(8, "acme.b", ToolbarIcon::Copy, &["json"]),
            // Extension C exceeds total cap of 6 -> dropped.
            mk(9, "acme.c", ToolbarIcon::Play, &[]),
        ];

        let ctx = egui::Context::default();
        let collected = collect_custom_tools(&ctx, "json", &cmds);
        let handles: Vec<u32> = collected
            .iter()
            .filter_map(|t| match t.command {
                Command::Extension(h) => Some(h),
                _ => None,
            })
            .collect();
        assert_eq!(handles, vec![1, 2, 3, 6, 7, 8], "expected max 3/ext and 6 total, got {collected:?}");

        // Clicking the rightmost custom icon emits Action::Run(Command::Extension(8)).
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 32.0));
        let tools =
            DocTools { word_wrap: false, can_format: true, can_minify: true, view_mode: None, custom: &collected };
        let click_pos = Pos2::new(rect.right() - 13.0, 14.0);
        let click = |pressed| Event::PointerButton {
            pos: click_pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut actions = Actions::new();
        let mut layout_out =
            ctx.run_ui(RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| show(ui, &tools, &mut actions));
        layout_out.textures_delta.clear();
        actions.clear();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(rect),
                events: vec![Event::PointerMoved(click_pos), click(true), click(false)],
                focused: true,
                ..Default::default()
            },
            |ui| show(ui, &tools, &mut actions),
        );
        out.textures_delta.clear();
        assert!(actions.contains(&Action::Run(Command::Extension(8))), "got {actions:?}");
    }
}
