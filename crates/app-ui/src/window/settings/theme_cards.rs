//! Miniature editor preview cards for built-in and extension themes.
//! Each card is painted with that theme's own nine `Palette` tokens and syntax colours.

use crate::{
    actions::{Action, Actions},
    highlight,
    i18n::{self, tr},
    theme::{self, Palette},
};
use app_io::Settings;
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui};
use formats::syntax::Kind;

struct CardSpec {
    key: Option<String>,
    name: String,
    source: String,
    dark: bool,
    palette: Palette,
    syntax: [Option<Color32>; 11],
}

impl CardSpec {
    fn syntax_color(&self, kind: Kind) -> Color32 {
        let idx = Kind::ALL.iter().position(|k| *k == kind);
        idx.and_then(|i| self.syntax[i]).unwrap_or_else(|| highlight::builtin_color(kind, self.dark))
    }
}

/// Renders all available theme cards (built-in Dark, Light, and every installed extension theme).
pub(super) fn show(ui: &mut Ui, s: &Settings, actions: &mut Actions) {
    let extension = crate::ext::themes();
    let custom = s.theme.as_deref().filter(|k| extension.iter().any(|t| t.key == *k));

    let built_in = tr("settings.theme.built_in", "Built in");
    let mut cards = vec![
        CardSpec {
            key: None,
            name: tr("menubar.theme_dark", "Drin Dark").into_owned(),
            source: built_in.clone().into_owned(),
            dark: true,
            palette: theme::DARK,
            syntax: [None; 11],
        },
        CardSpec {
            key: None,
            name: tr("menubar.theme_light", "Drin Light").into_owned(),
            source: built_in.into_owned(),
            dark: false,
            palette: theme::LIGHT,
            syntax: [None; 11],
        },
    ];
    for entry in extension.iter() {
        if let Some(c) = theme::custom_from_info(entry) {
            let mode = if entry.dark { tr("settings.theme.dark", "dark") } else { tr("settings.theme.light", "light") };
            let data_only = tr("settings.theme.data_only", "data only");
            cards.push(CardSpec {
                key: Some(entry.key.clone()),
                name: entry.name.clone(),
                source: format!("{} · {mode} · {data_only}", entry.extension_name),
                dark: entry.dark,
                palette: c.palette,
                syntax: c.syntax,
            });
        }
    }

    let avail = ui.available_width().max(180.0);
    let gap = 12.0;
    let cols = ((avail + gap) / 216.0).floor().clamp(1.0, 4.0) as usize;
    let card_w = ((avail - gap * cols.saturating_sub(1) as f32) / cols as f32).max(160.0);

    for (row_idx, row_cards) in cards.chunks(cols).enumerate() {
        if row_idx > 0 {
            ui.add_space(gap);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for card in row_cards {
                let selected = match &card.key {
                    None => custom.is_none() && s.dark_mode == card.dark,
                    Some(k) => custom == Some(k.as_str()) && s.dark_mode == card.dark,
                };
                if draw_card(ui, card, selected, card_w).clicked() {
                    actions.push(Action::SetTheme(card.key.clone(), card.dark));
                }
            }
        });
    }
}

fn draw_card(ui: &mut Ui, card: &CardSpec, selected: bool, card_w: f32) -> egui::Response {
    let host = theme::palette(ui);
    let size = vec2(card_w, 142.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();

    if resp.has_focus() {
        p.rect_stroke(rect.expand(1.5), CornerRadius::same(4), Stroke::new(1.5, host.accent), StrokeKind::Outside);
    } else if selected {
        p.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(4),
            Stroke::new(2.0, host.accent.gamma_multiply(0.22)),
            StrokeKind::Inside,
        );
    }
    let border = if selected {
        Stroke::new(1.5, host.accent)
    } else if resp.hovered() {
        Stroke::new(1.0, host.dim)
    } else {
        Stroke::new(1.0, host.line)
    };
    p.rect_filled(rect, CornerRadius::same(3), host.surface);
    p.rect_stroke(rect, CornerRadius::same(3), border, StrokeKind::Inside);

    // Miniature editor preview drawn with the card's own nine tokens.
    let c = card.palette;
    let preview = Rect::from_min_max(rect.min + vec2(6.0, 6.0), pos2(rect.right() - 6.0, rect.top() + 102.0));
    p.rect_filled(preview, CornerRadius::same(3), c.bg);

    // Chrome bar + active tab with accent top edge.
    let bar = Rect::from_min_max(preview.min, pos2(preview.right(), preview.top() + 16.0));
    p.rect_filled(bar, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, c.chrome());
    p.line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, c.line));
    let chip = Rect::from_min_size(bar.min + vec2(5.0, 4.0), vec2(8.0, 8.0));
    p.rect_filled(chip, CornerRadius::same(2), c.accent);
    let tab = Rect::from_min_max(pos2(chip.right() + 5.0, bar.top()), pos2(chip.right() + 56.0, bar.bottom()));
    p.rect_filled(tab, CornerRadius::ZERO, c.bg);
    p.line_segment([tab.left_top(), tab.right_top()], Stroke::new(2.0, c.accent));
    p.text(pos2(tab.left() + 5.0, tab.center().y), Align2::LEFT_CENTER, "notes.sql", FontId::proportional(8.5), c.fg);

    // Six coloured miniature SQL lines with per-token syntax colouring.
    let lines: &[&[(Option<Kind>, &str)]] = &[
        &[(Some(Kind::Comment), "-- open tasks per section")],
        &[(Some(Kind::Keyword), "select"), (None, " section, "), (Some(Kind::Keyword), "count"), (None, "(*)")],
        &[(Some(Kind::Keyword), "from"), (None, " tasks")],
        &[(Some(Kind::Keyword), "where"), (None, " done = "), (Some(Kind::Number), "0")],
        &[(Some(Kind::Keyword), "and"), (None, " list = "), (Some(Kind::String), "'docs'")],
        &[(Some(Kind::Keyword), "group by"), (None, " section;")],
    ];
    let mono = FontId::monospace(8.5);
    let mut y = bar.bottom() + 3.0;
    for (i, runs) in lines.iter().enumerate() {
        let row_rect = Rect::from_min_size(pos2(preview.left() + 1.0, y), vec2(preview.width() - 2.0, 10.5));
        if i == 2 {
            p.rect_filled(row_rect, CornerRadius::ZERO, c.row);
            p.line_segment([row_rect.left_top(), row_rect.left_bottom()], Stroke::new(2.0, c.accent));
        }
        p.text(
            pos2(preview.left() + 10.0, row_rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{}", i + 1),
            mono.clone(),
            c.faint,
        );
        let mut x = preview.left() + 15.0;
        for &(kind, text) in *runs {
            let color = kind.map_or(c.fg, |k| card.syntax_color(k));
            let g = p.text(pos2(x, row_rect.center().y), Align2::LEFT_CENTER, text, mono.clone(), color);
            x = g.right();
        }
        y += 10.5;
    }

    // Status strip at the bottom of the preview.
    let status = Rect::from_min_max(pos2(preview.left(), preview.bottom() - 13.0), preview.max);
    p.rect_filled(status, CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 }, c.chrome());
    p.line_segment([status.left_top(), status.right_top()], Stroke::new(1.0, c.line));
    p.text(
        pos2(status.left() + 5.0, status.center().y),
        Align2::LEFT_CENTER,
        "SQL · SQL Language",
        FontId::proportional(7.5),
        c.dim,
    );
    p.text(
        pos2(status.right() - 5.0, status.center().y),
        Align2::RIGHT_CENTER,
        "Ln 3, Col 8",
        FontId::proportional(7.5),
        c.dim,
    );
    p.rect_stroke(preview, CornerRadius::same(3), Stroke::new(1.0, c.line), StrokeKind::Inside);

    // Card footer: name, source, and "In use" pill with painted checkmark when selected.
    let rtl = i18n::is_rtl();
    let footer_y = preview.bottom() + 7.0;
    let in_use = tr("settings.theme.in_use", "In use");
    let pill_font = FontId::proportional(9.5);
    let pill_w = if selected {
        let text_w = ui
            .fonts_mut(|f| f.layout_no_wrap(in_use.clone().into_owned(), pill_font.clone(), host.on_accent()).size().x);
        (text_w + 22.0).clamp(44.0, rect.width() * 0.55)
    } else {
        0.0
    };
    let footer_clip = if rtl {
        let left = if selected { rect.left() + pill_w + 12.0 } else { rect.left() + 8.0 };
        Rect::from_min_max(pos2(left.min(rect.right() - 8.0), footer_y), pos2(rect.right() - 8.0, rect.bottom() - 4.0))
    } else {
        let right = if selected { rect.right() - pill_w - 12.0 } else { rect.right() - 8.0 };
        Rect::from_min_max(pos2(rect.left() + 8.0, footer_y), pos2(right.max(rect.left() + 8.0), rect.bottom() - 4.0))
    };
    let (text_x, text_align) =
        if rtl { (rect.right() - 8.0, Align2::RIGHT_TOP) } else { (rect.left() + 8.0, Align2::LEFT_TOP) };
    let fp = p.with_clip_rect(footer_clip);
    fp.text(pos2(text_x, footer_y), text_align, &card.name, FontId::proportional(11.5), host.fg);
    fp.text(pos2(text_x, footer_y + 15.0), text_align, &card.source, FontId::proportional(9.5), host.dim);
    if selected {
        let pill_x = if rtl { rect.left() + 8.0 } else { rect.right() - 8.0 - pill_w };
        let pill = Rect::from_min_size(pos2(pill_x, footer_y + 2.0), vec2(pill_w, 17.0));
        p.rect_filled(pill, CornerRadius::same(3), host.accent);
        let cs = Stroke::new(1.5, host.on_accent());
        let cc = if rtl { pos2(pill.right() - 8.0, pill.center().y) } else { pos2(pill.left() + 8.0, pill.center().y) };
        p.line_segment([cc + vec2(-2.5, 0.0), cc + vec2(-0.5, 2.0)], cs);
        p.line_segment([cc + vec2(-0.5, 2.0), cc + vec2(3.0, -2.5)], cs);
        let (pill_text_x, pill_align) =
            if rtl { (pill.right() - 15.0, Align2::RIGHT_CENTER) } else { (pill.left() + 15.0, Align2::LEFT_CENTER) };
        p.with_clip_rect(pill).text(
            pos2(pill_text_x, pill.center().y),
            pill_align,
            in_use,
            pill_font,
            host.on_accent(),
        );
    }

    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, card.name.clone()));
    resp.on_hover_text(format!("{}\n{}", card.name, card.source))
}
