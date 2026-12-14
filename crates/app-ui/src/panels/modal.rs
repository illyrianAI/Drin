//! Shared dialog footer and button roles: the primary action sits rightmost in the accent colour, a destructive
//! action is outlined in red and is never the default, everything else is a plain button.

use crate::{i18n, theme};
use egui::{Align, Button, RichText, Stroke, Ui};

/// A footer row with `hint` at the leading side and buttons at the trailing side, inside a `--surface` footer strip.
/// Add the buttons in the order primary, plain, destructive: they are laid out from the trailing edge inwards.
pub fn footer(ui: &mut Ui, hint: &str, buttons: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui);
    ui.add_space(8.0);
    ui.separator();
    egui::Frame::new()
        .fill(p.surface)
        .corner_radius(egui::CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 })
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            if avail_w < 360.0 {
                ui.vertical(|ui| {
                    ui.set_width(avail_w);
                    if !hint.is_empty() {
                        ui.label(RichText::new(hint).small().color(p.faint));
                        ui.add_space(4.0);
                    }
                    ui.horizontal_wrapped(buttons);
                });
            } else {
                let row_h = ui.spacing().interact_size.y.max(24.0);
                ui.allocate_ui_with_layout(egui::vec2(avail_w, row_h), i18n::horizontal(Align::Center), |ui| {
                    if !hint.is_empty() {
                        ui.label(RichText::new(hint).small().color(p.faint));
                    }
                    ui.with_layout(i18n::opposite_horizontal(Align::Center), buttons);
                });
            }
        });
}

/// The title row of every dialog: title on the leading side and close button on the trailing side; true when closing.
pub fn title_bar(ui: &mut Ui, title: &str) -> bool {
    let mut close = false;
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 32.0), i18n::horizontal(Align::Center), |ui| {
        ui.label(RichText::new(title).strong().size(13.0));
        ui.with_layout(i18n::opposite_horizontal(Align::Center), |ui| {
            let dim = theme::palette(ui).dim;
            if ui
                .add(Button::new(RichText::new("×").size(16.0).color(dim)).frame(false))
                .on_hover_text(i18n::tr("find.close_tip", "Close (Esc)"))
                .clicked()
            {
                close = true;
            }
        });
    });
    ui.separator();
    close
}

pub fn primary(ui: &mut Ui, label: &str) -> bool {
    let p = theme::palette(ui);
    ui.add(Button::new(RichText::new(label).strong().color(p.on_accent())).fill(p.accent)).clicked()
}

pub fn plain(ui: &mut Ui, label: &str) -> bool {
    let p = theme::palette(ui);
    ui.add(Button::new(RichText::new(label).color(p.fg)).stroke(Stroke::new(1.0, p.line_strong()))).clicked()
}

pub fn destructive(ui: &mut Ui, label: &str) -> bool {
    let red = theme::palette(ui).danger();
    ui.add(Button::new(RichText::new(label).color(red)).stroke(Stroke::new(1.0, red))).clicked()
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

    #[test]
    fn the_title_bar_shows_the_title_and_a_close_button_and_footer_roles_draw_their_labels() {
        let ctx = egui::Context::default();
        let mut closed = true;
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            closed = title_bar(ui, "Unsaved changes");
            footer(ui, "Esc cancels", |ui| {
                primary(ui, "Save");
                plain(ui, "Cancel");
                destructive(ui, "Don't save");
            });
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        for needle in ["Unsaved changes", "×", "Esc cancels", "Save", "Cancel", "Don't save"] {
            assert!(found.iter().any(|t| t == needle), "{needle} missing in {found:?}");
        }
        assert!(!closed, "nothing was clicked");
    }
}
