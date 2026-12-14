//! Notices: one inline banner style (tinted bar with a dot, a message and buttons) and one toast style.

use super::{modal, tabs_bar::describe};
use crate::{
    actions::{Action, Actions},
    i18n::{self, tr},
    tab::Tab,
    theme,
};
use app_io::ExternalChange;
use egui::{Color32, Frame, Margin, RichText, Stroke, Ui};
use std::time::{Duration, Instant};

pub const TOAST_TIME: Duration = Duration::from_secs(4);

#[derive(Clone, Copy)]
pub enum Tone {
    Info,
    Warn,
    Error,
}

impl Tone {
    fn color(self, ui: &Ui) -> Color32 {
        let p = theme::palette(ui);
        match self {
            Tone::Info => p.info(),
            Tone::Warn => p.warn(),
            Tone::Error => p.danger(),
        }
    }
}

/// The one banner: a tinted bar with a semantic icon, the message, then whatever `buttons` adds.
pub fn notice(ui: &mut Ui, tone: Tone, message: &str, buttons: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui);
    let color = tone.color(ui);
    let mix = |bg: u8, fg: u8| ((u16::from(bg) * 86 + u16::from(fg) * 14) / 100) as u8;
    let fill = Color32::from_rgb(mix(p.bg.r(), color.r()), mix(p.bg.g(), color.g()), mix(p.bg.b(), color.b()));
    Frame::new().fill(fill).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let (icon, _) = ui.allocate_exact_size(egui::Vec2::splat(13.0), egui::Sense::hover());
            let c = icon.center();
            let s = Stroke::new(1.3, color);
            match tone {
                Tone::Info => {
                    ui.painter().circle_stroke(c, 5.0, s);
                    ui.painter().circle_filled(c + egui::vec2(0.0, -2.0), 0.9, color);
                    ui.painter().line_segment([c + egui::vec2(0.0, 0.0), c + egui::vec2(0.0, 2.8)], s);
                }
                Tone::Warn => {
                    ui.painter().line_segment([c + egui::vec2(0.0, -5.0), c + egui::vec2(5.0, 4.5)], s);
                    ui.painter().line_segment([c + egui::vec2(5.0, 4.5), c + egui::vec2(-5.0, 4.5)], s);
                    ui.painter().line_segment([c + egui::vec2(-5.0, 4.5), c + egui::vec2(0.0, -5.0)], s);
                }
                Tone::Error => {
                    ui.painter().circle_stroke(c, 5.0, s);
                    ui.painter().line_segment([c + egui::vec2(-2.2, -2.2), c + egui::vec2(2.2, 2.2)], s);
                    ui.painter().line_segment([c + egui::vec2(2.2, -2.2), c + egui::vec2(-2.2, 2.2)], s);
                }
            }
            ui.label(message);
            buttons(ui);
        });
    });
}

/// While files are dragged over the window: an accent outline and a card that says what dropping does.
pub fn drop_hint(ctx: &egui::Context) {
    let count = ctx.input(|i| i.raw.hovered_files.len());
    if count == 0 {
        return;
    }
    let p = theme::palette_for(ctx.theme() == egui::Theme::Dark);
    let area = ctx.content_rect();
    egui::Area::new(egui::Id::unique("drop-hint"))
        .order(egui::Order::Foreground)
        .fixed_pos(area.min)
        .interactable(false)
        .show(ctx, |ui| {
            ui.painter().rect_filled(area, 0.0, p.bg.gamma_multiply(0.7));
            ui.painter().rect_stroke(area.shrink(6.0), 3.0, Stroke::new(2.0, p.accent), egui::StrokeKind::Inside);
            let noun = if count == 1 { tr("banner.file_one", "file") } else { tr("banner.file_many", "files") };
            let card_w = (area.width() - 24.0).clamp(160.0, 300.0);
            let card = egui::Rect::from_center_size(area.center(), egui::vec2(card_w, 64.0));
            ui.painter().rect_filled(card, 3.0, p.surface);
            ui.painter().rect_stroke(card, 3.0, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
            ui.painter().text(
                card.center(),
                egui::Align2::CENTER_CENTER,
                format!("{} {count} {noun}", tr("banner.drop_to_open", "Drop to open")),
                egui::FontId::proportional(15.0),
                p.fg,
            );
        });
}

/// The one toast: a small raised box at the bottom right that disappears after [`TOAST_TIME`].
pub fn toast(ctx: &egui::Context, toast: Option<&(String, Instant)>) {
    let Some((msg, at)) = toast.filter(|(_, at)| at.elapsed() < TOAST_TIME) else { return };
    let p = theme::palette_for(ctx.theme() == egui::Theme::Dark);
    let (anchor, offset) = if i18n::is_rtl() {
        (egui::Align2::LEFT_BOTTOM, [16.0, -36.0])
    } else {
        (egui::Align2::RIGHT_BOTTOM, [-16.0, -36.0])
    };
    let max_width = (ctx.content_rect().width() - 32.0).clamp(160.0, 360.0);
    egui::Area::new(egui::Id::unique("toast"))
        .order(egui::Order::Foreground)
        .anchor(anchor, offset)
        .interactable(false)
        .show(ctx, |ui| {
            Frame::popup(ui.style())
                .fill(p.raised())
                .stroke(egui::Stroke::new(1.0, p.line_strong()))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_max_width(max_width);
                    ui.horizontal_wrapped(|ui| {
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.0, p.accent);
                        ui.label(RichText::new(msg).color(p.fg));
                    });
                });
        });
    ctx.request_repaint_after(TOAST_TIME.saturating_sub(at.elapsed()));
}

pub fn show(ui: &mut Ui, active: usize, tab: &Tab, actions: &mut Actions) {
    if let Some(change) = tab.external {
        let tone = if change == ExternalChange::Deleted { Tone::Error } else { Tone::Warn };
        notice(ui, tone, &describe(change, tab), |ui| match change {
            ExternalChange::Modified => {
                if modal::plain(ui, &tr("banner.reload", "Reload")) {
                    actions.push(Action::ReloadActive);
                }
                if modal::primary(ui, &tr("banner.keep_mine", "Keep mine")) {
                    actions.push(Action::KeepMineActive);
                }
            }
            _ => {
                if modal::primary(ui, &tr("banner.keep_buffer", "Keep buffer")) {
                    actions.push(Action::KeepMineActive);
                }
                if modal::plain(ui, &tr("tabs.close_tip", "Close tab")) {
                    actions.push(Action::CloseTab(active));
                }
            }
        });
    }
    if let Some(codec) = tab.codec.as_ref().filter(|c| c.lossy) {
        notice(ui, Tone::Warn, &codec.banner_summary(), |ui| {
            if modal::plain(ui, &tr("cmd.save-as", "Save As…")) {
                actions.push(Action::Run(crate::commands::Command::SaveAs));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, RawInput};

    fn texts(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            _ => {}
        }
    }

    fn drawn(hovered: usize) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut found = Vec::new();
        for _ in 0..2 {
            let input = RawInput { hovered_files: vec![egui::HoveredFile::default(); hovered], ..Default::default() };
            let mut out = ctx.run_ui(input, |_| drop_hint(&ctx));
            out.textures_delta.clear();
            found.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        }
        found
    }

    #[test]
    fn the_drop_hint_appears_only_while_files_hover_and_counts_them() {
        assert!(drawn(0).is_empty());
        assert!(drawn(1).iter().any(|t| t == "Drop to open 1 file"));
        assert!(drawn(3).iter().any(|t| t == "Drop to open 3 files"));
    }
}
