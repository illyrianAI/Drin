//! Welcome start page: a real non-document tab shown on an empty window; never saved, journaled, or restored.

use crate::{
    actions::{Action, Actions},
    commands::Command,
    i18n::{self, tr},
    tab::Tab,
    theme,
};
use app_io::Settings;
use egui::{vec2, Align2, Color32, Context, CornerRadius, FontId, Frame, Margin, RichText, Sense, Stroke, Ui};

const RECENT_SHOWN: usize = 6;

/// Whether the start page applies: exactly one tab, with nothing in it and nothing to save.
pub fn applies(tabs: &[Tab]) -> bool {
    matches!(tabs, [t] if t.path().is_none() && !t.is_dirty() && t.doc.buffer().is_empty())
}

fn shortcut(ctx: &Context, command: Command) -> String {
    crate::keybindings::command_label(ctx, command).unwrap_or_default()
}

/// Draws a bordered monospace keycap chip (also reused in tooltips and the command palette).
pub fn keycap(ui: &mut Ui, text: &str) {
    let p = theme::palette(ui);
    let size = (egui::TextStyle::Small.resolve(ui.style()).size - 1.0).max(10.0);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line_strong()))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(size).color(p.fg));
        });
}

/// Splits a shortcut string (`Ctrl++`, `Ctrl+Shift+H`, `Ctrl+K Ctrl+S`) into keycap tokens.
pub(crate) fn keycap_tokens(shortcut: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for chord in shortcut.split_whitespace() {
        if chord == "+" {
            out.push("+");
        } else if let Some(prefix) = chord.strip_suffix("++") {
            out.extend(prefix.split('+').filter(|s| !s.is_empty()));
            out.push("+");
        } else {
            out.extend(chord.split('+').filter(|s| !s.is_empty()));
        }
    }
    out
}

/// Splits a shortcut string (`Ctrl+Shift+H`) into separate keycap chips (always left-to-right).
pub fn keycaps(ui: &mut Ui, shortcut: &str) {
    let parts = keycap_tokens(shortcut);
    if ui.layout().main_dir() == egui::Direction::RightToLeft {
        for part in parts.into_iter().rev() {
            keycap(ui, part);
        }
    } else {
        for part in parts {
            keycap(ui, part);
        }
    }
}

/// Draws the Welcome page inside the central panel as a real non-document tab.
pub fn show_page(ui: &mut Ui, settings: &Settings, actions: &mut Actions) {
    let p = theme::palette(ui);
    let ctx = ui.ctx().clone();
    let compact = ui.available_width() < 560.0;
    egui::ScrollArea::vertical().id_salt("welcome-page").auto_shrink([false, false]).show(ui, |ui| {
        let content_w = if compact {
            (ui.available_width() - 24.0).max(0.0)
        } else {
            (ui.available_width() - 64.0).clamp(320.0, 820.0)
        };
        let side = ((ui.available_width() - content_w) * 0.5).max(if compact { 12.0 } else { 16.0 });
        let rect=egui::Rect::from_min_size(ui.cursor().min+vec2(side,0.0),vec2(content_w,ui.available_height()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
            Frame::new().inner_margin(Margin { left: 0, right: 0, top: 28, bottom: 28 }).show(ui, |ui| {
            ui.style_mut().text_styles.insert(egui::TextStyle::Body,FontId::proportional(16.0));
            ui.style_mut().text_styles.insert(egui::TextStyle::Button,FontId::proportional(16.0));
            ui.style_mut().text_styles.insert(egui::TextStyle::Small,FontId::proportional(13.0));
            ui.set_width(content_w);
            ui.set_max_width(content_w);

            // Header: painted accent badge + title + subtitle.
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                ui.painter().rect_filled(badge, CornerRadius::same(3), p.accent);
                super::brand::paint_d(ui.painter(), badge.center(), 2.0, Stroke::new(2.0, p.on_accent()));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Drin").size(28.0).strong().color(p.fg));
                    ui.label(
                        RichText::new(tr(
                            "welcome.subtitle",
                            "A fast text editor with live previews for JSON, Markdown, TOML, YAML, HTML and CSV.",
                        ))
                        .color(p.dim),
                    );
                });
            });
            ui.add_space(24.0);

            // Two columns: Start actions on the left, Recent files on the right.
            let col_gap = 24.0;
            let (col_w, sections) = if compact {
                (content_w, egui::Layout::top_down(egui::Align::Min))
            } else {
                (((content_w - col_gap) * 0.5).max(140.0), egui::Layout::left_to_right(egui::Align::Min))
            };
            ui.with_layout(sections, |ui| {
                if !compact {
                    ui.spacing_mut().item_spacing.x = 0.0;
                }
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    heading(ui, &tr("welcome.start", "Start"), p.dim);
                    ui.add_space(4.0);
                    for (english, command) in [
                        ("New Tab", Command::NewTab),
                        ("Open…", Command::Open),
                        ("Open Folder…", Command::OpenFolder),
                        ("Open Read-Only…", Command::OpenReadOnly),
                        ("Settings…", Command::Settings),
                    ] {
                        let label = i18n::command_label(command, english);
                        let hint = if compact { String::new() } else { shortcut(&ctx, command) };
                        if start_row(ui, &label, &hint, p) {
                            actions.push(Action::Run(command));
                        }
                        ui.add_space(4.0);
                    }
                });
                ui.add_space(if compact { 20.0 } else { col_gap });
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    heading(ui, &tr("welcome.recent", "Recent"), p.dim);
                    ui.add_space(4.0);
                    if settings.recent_files.is_empty() {
                        ui.label(
                            RichText::new(tr("welcome.no_recent", "No recent files yet.")).small().color(p.faint),
                        );
                    } else {
                        for path in settings.recent_files.iter().take(RECENT_SHOWN) {
                            let full_display = app_io::files::display_path(path);
                            let name = path
                                .file_name()
                                .map_or_else(|| full_display.clone(), |n| n.to_string_lossy().into_owned());
                            let icon_kind = super::file_icons::classify_path(path);
                            let resp = recent_row(ui, icon_kind, &name, &full_display, p);
                            if resp.clicked() {
                                actions.push(Action::OpenPath(path.clone()));
                            }
                            if resp.secondary_clicked() {
                                actions.push(Action::OpenPathInNewWindow(path.clone()));
                            }
                        }
                    }
                });
            });
            ui.add_space(20.0);

            // Keyboard shortcuts with keycap chips (3 columns, 2 rows).
            if !compact {
                keyboard_shortcuts(ui, &ctx, content_w, p);
                ui.add_space(14.0);
            }

            ui.with_layout(sections, |ui| {
                if !compact {
                    ui.spacing_mut().item_spacing.x = 0.0;
                }
                info_card(
                    ui,
                    col_w,
                    &tr("welcome.offline_title", "Offline by design"),
                    &tr(
                        "welcome.offline_body",
                        "Local editing works offline. Drin collects no telemetry. Installable extensions run in a sandbox.",
                    ),
                    p,
                );
                ui.add_space(if compact { 16.0 } else { col_gap });
                info_card(
                    ui,
                    col_w,
                    &tr("welcome.journal_title", "Crash recovery"),
                    &tr(
                        "welcome.journal_body",
                        "Drin can recover unsaved work after a crash. Save regularly to keep your latest edits.",
                    ),
                    p,
                );
            });
            });
        });
    });
}

fn keyboard_shortcuts(ui: &mut Ui, ctx: &Context, content_w: f32, p: theme::Palette) {
    heading(ui, &tr("welcome.keyboard", "Keyboard"), p.dim);
    ui.add_space(6.0);
    let cols = if content_w < 460.0 {
        1
    } else if content_w < 740.0 {
        2
    } else {
        3
    };
    let k_w = ((content_w - 8.0 * (cols - 1) as f32) / cols as f32).max(120.0);
    let shortcuts = [
        ("Command Palette", Command::Palette),
        ("Find", Command::Find),
        ("Find in Files", Command::FindInFiles),
        ("Toggle Preview", Command::TogglePreview),
        ("Format Document", Command::FormatDoc),
        ("Focus Mode", Command::ToggleFocus),
    ];
    for row_items in shortcuts.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for &(english, command) in row_items {
                let label = i18n::command_label(command, english);
                Frame::new()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width((k_w - 22.0).max(90.0));
                        ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                            let keys = shortcut(ctx, command);
                            if !keys.is_empty() {
                                keycaps(ui, &keys);
                            }
                            ui.with_layout(crate::i18n::horizontal(egui::Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(label.as_ref()).small().color(p.dim))
                                        .truncate()
                                        .selectable(false),
                                );
                            });
                        });
                    });
            }
        });
        ui.add_space(6.0);
    }
}

fn heading(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text.to_uppercase()).size(12.5).strong().color(color));
}

fn start_row(ui: &mut Ui, label: &str, key: &str, p: theme::Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    let fill = if resp.hovered() { p.row } else { p.surface };
    ui.painter().rect_filled(rect, CornerRadius::same(3), fill);
    ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.5, p.accent), egui::StrokeKind::Inside);
    }
    let key_galley =
        (!key.is_empty()).then(|| ui.painter().layout_no_wrap(key.to_owned(), FontId::monospace(12.0), p.dim));
    let label_left = rect.left() + 10.0;
    let label_right = match &key_galley {
        Some(g) => (rect.right() - 10.0 - g.size().x - 8.0).max(label_left),
        None => (rect.right() - 10.0).max(label_left),
    };
    let label_clip =
        egui::Rect::from_min_max(egui::pos2(label_left, rect.top()), egui::pos2(label_right, rect.bottom()));
    ui.painter_at(label_clip).text(
        egui::pos2(label_left, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(16.0),
        p.fg,
    );
    if let Some(galley) = key_galley {
        let pos = egui::pos2(rect.right() - 10.0 - galley.size().x, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, p.dim);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn recent_row(
    ui: &mut Ui,
    icon_kind: super::file_icons::FileIconKind,
    name: &str,
    full_path: &str,
    p: theme::Palette,
) -> egui::Response {
    const ICON_COL_W: f32 = 18.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.5, p.accent), egui::StrokeKind::Inside);
    }
    let icon_rect = egui::Rect::from_center_size(egui::pos2(rect.left() + 14.0, rect.center().y), vec2(12.0, 12.0));
    super::file_icons::paint(ui.painter(), icon_rect, icon_kind, p);
    let name_x = rect.left() + 8.0 + ICON_COL_W + 4.0;
    let row_right = (rect.right() - 8.0).max(name_x);
    let max_w = (row_right - name_x).max(0.0);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_w;
    job.wrap.max_rows = 1;
    job.append(name, 0.0, egui::TextFormat::simple(FontId::proportional(14.5), p.fg));
    let galley = ui.painter().layout_job(job);
    let text_clip = egui::Rect::from_min_max(egui::pos2(name_x, rect.top()), egui::pos2(row_right, rect.bottom()));
    ui.painter_at(text_clip).galley(egui::pos2(name_x, rect.center().y - galley.size().y * 0.5), galley, p.fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{full_path}\n{}", tr("welcome.recent_tip", "Right-click to open in a new window")))
}

fn info_card(ui: &mut Ui, width: f32, title: &str, body: &str, p: theme::Palette) {
    let inner = (width - 22.0).max(120.0);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(inner);
                ui.set_max_width(inner);
                ui.label(RichText::new(title).strong().color(p.fg));
                ui.add_space(2.0);
                ui.label(RichText::new(body).small().color(p.dim));
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, Pos2, RawInput, Rect};

    fn texts(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            _ => {}
        }
    }

    #[test]
    fn the_start_page_offers_open_recent_files_and_the_offline_note() {
        let settings = Settings { recent_files: vec!["/home/ada/notes.md".into()], ..Default::default() };
        let ctx = Context::default();
        let mut actions = Actions::new();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 640.0))),
            focused: true,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| show_page(ui, &settings, &mut actions));
        });
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        for needle in ["Drin", "Open…", "Open Folder…", "Settings…", "notes.md", "Command Palette", "Offline by design"]
        {
            assert!(found.iter().any(|t| t.contains(needle)), "{needle} missing in {found:?}");
        }
        assert!(
            !found.iter().any(|t| t.contains("/home/ada")),
            "recent rows should show only file names, not parent paths: {found:?}"
        );
    }

    #[test]
    fn regression_welcome_content_is_centered_in_wide_windows() {
        let _serial = perfkit::serial();
        fn title_x(shape: &Shape) -> Option<f32> {
            match shape {
                Shape::Text(t) if t.galley.text() == "Drin" => Some(t.pos.x),
                Shape::Vec(v) => v.iter().find_map(title_x),
                _ => None,
            }
        }
        fn footer_pos(shape: &Shape) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == "Offline by design" => Some(t.pos),
                Shape::Vec(v) => v.iter().find_map(footer_pos),
                _ => None,
            }
        }
        let mut xs = Vec::new();
        for width in [960.0, 1920.0, 2560.0] {
            let ctx = Context::default();
            let settings = Settings::default();
            theme::apply(&ctx, &settings);
            let mut actions = Actions::new();
            let mut x = None;
            let mut footer = None;
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 900.0))),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| show_page(ui, &settings, &mut actions));
                    },
                );
                x = out.shapes.iter().find_map(|s| title_x(&s.shape));
                footer = out.shapes.iter().find_map(|s| footer_pos(&s.shape));
                out.textures_delta.clear();
            }
            xs.push(x.expect("welcome title rendered"));
            let footer = footer.expect("welcome footer rendered");
            assert!(footer.x >= 0.0 && footer.x < width && footer.y > 200.0 && footer.y < 900.0, "{footer:?}");
        }
        assert!((xs[1] - xs[0] - 480.0).abs() < 2.0, "{xs:?}");
        assert!((xs[2] - xs[1] - 320.0).abs() < 2.0, "{xs:?}");
    }

    #[test]
    fn welcome_badge_uses_a_closed_d_outline() {
        let _serial = perfkit::serial();
        fn collect(shape: &Shape, rects: &mut Vec<Rect>, lines: &mut Vec<[Pos2; 2]>) {
            match shape {
                Shape::Rect(r) if r.rect.size() == vec2(44.0, 44.0) => rects.push(r.rect),
                Shape::LineSegment { points, .. } => lines.push(*points),
                Shape::Vec(v) => {
                    for s in v {
                        collect(s, rects, lines)
                    }
                }
                _ => {}
            }
        }
        let ctx = Context::default();
        let settings = Settings::default();
        theme::apply(&ctx, &settings);
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 640.0))), ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_page(ui, &settings, &mut actions));
            },
        );
        let mut rects = vec![];
        let mut lines = vec![];
        for s in &out.shapes {
            collect(&s.shape, &mut rects, &mut lines);
        }
        out.textures_delta.clear();
        let badge = rects.first().expect("Welcome badge");
        let lines: Vec<_> = lines.into_iter().filter(|p| badge.contains(p[0]) && badge.contains(p[1])).collect();
        assert_eq!(lines.len(), 6, "D has six outline edges, not an R crossbar/leg");
        let c = badge.center();
        let expected = [[-3.0, -5.0], [-3.0, 5.0], [1.0, 5.0], [3.5, 2.5], [3.5, -2.5], [1.0, -5.0], [-3.0, -5.0]];
        for (line, pair) in lines.iter().zip(expected.windows(2)) {
            assert_eq!(*line, [c + vec2(pair[0][0], pair[0][1]) * 2.0, c + vec2(pair[1][0], pair[1][1]) * 2.0]);
        }
        out.textures_delta.clear();
    }

    #[test]
    fn welcome_text_is_readable_without_changing_global_ui_fonts() {
        let _serial = perfkit::serial();
        fn fonts(shape: &Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                Shape::Text(t) => {
                    if let Some(section) = t.galley.job.sections.first() {
                        out.push((t.galley.text().to_owned(), section.format.font_id.size));
                    }
                }
                Shape::Vec(v) => {
                    for s in v {
                        fonts(s, out)
                    }
                }
                _ => {}
            }
        }
        let ctx = Context::default();
        let settings = Settings::default();
        theme::apply(&ctx, &settings);
        let original = egui::TextStyle::Body.resolve(&ctx.style_of(ctx.theme()));
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 900.0))), ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_page(ui, &settings, &mut actions));
            },
        );
        let mut found = vec![];
        for shape in &out.shapes {
            fonts(&shape.shape, &mut found);
        }
        out.textures_delta.clear();
        let new_tab = if cfg!(target_os = "macos") { "Cmd+N" } else { "Ctrl+N" };
        for (text, minimum) in [("Drin", 28.0), ("New Tab", 16.0), (new_tab, 12.0), ("START", 12.0)] {
            let size = found.iter().find(|(t, _)| t == text).expect("Welcome text").1;
            assert!(size >= minimum, "{text}: {size}");
        }
        assert_eq!(egui::TextStyle::Body.resolve(&ctx.style_of(ctx.theme())), original);
    }

    #[test]
    fn it_applies_only_to_one_empty_untitled_tab() {
        let one = vec![Tab::untitled(1)];
        assert!(applies(&one));
        let two = vec![Tab::untitled(1), Tab::untitled(2)];
        assert!(!applies(&two));
        let mut typed = vec![Tab::untitled(1)];
        typed[0].replace_text("x");
        assert!(!applies(&typed));
    }

    #[test]
    fn welcome_renders_in_dark_and_light() {
        let _serial = perfkit::serial();
        for (dark, name, size) in [
            (true, "welcome-dark", vec2(960.0, 640.0)),
            (false, "welcome-light", vec2(960.0, 640.0)),
            (true, "welcome-wide-dark", vec2(1920.0, 900.0)),
            (false, "welcome-wide-light", vec2(1920.0, 900.0)),
        ] {
            let ctx = Context::default();
            let settings = Settings {
                dark_mode: dark,
                recent_files: vec!["/home/ada/README.md".into(), "/home/ada/Cargo.toml".into()],
                ..Default::default()
            };
            theme::apply(&ctx, &settings);
            let mut actions = Actions::new();
            #[cfg(feature = "dev-tools")]
            let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba);
            for step in 0..3 {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    focused: true,
                    time: Some(step as f64 * 0.25),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| show_page(ui, &settings, &mut actions));
                });
                #[cfg(feature = "dev-tools")]
                {
                    let (w, h) = (size.x as usize, size.y as usize);
                    let mut pixels = vec![[0u8; 4]; w * h];
                    let prims = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
                    let mut buffer = softrender::BufferMutRef::new(&mut pixels, w, h);
                    renderer.render(&mut buffer, &prims, &out.textures_delta, out.pixels_per_point);
                    if step == 2 {
                        if let Some(dir) = std::env::var_os("DRIN_TEST_PNG") {
                            let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                            let file = std::fs::File::create(path).unwrap();
                            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
                            enc.set_color(png::ColorType::Rgba);
                            enc.set_depth(png::BitDepth::Eight);
                            let data: Vec<u8> = pixels.iter().flatten().copied().collect();
                            enc.write_header().unwrap().write_image_data(&data).unwrap();
                        }
                    }
                }
                #[cfg(not(feature = "dev-tools"))]
                let _ = name;
                out.textures_delta.clear();
            }
        }
    }

    #[test]
    fn narrow_desktop_viewport_switches_welcome_to_compact_layout() {
        let _serial = perfkit::serial();
        let ctx = Context::default();
        let settings = Settings { recent_files: vec!["/home/ada/notes.md".into()], ..Default::default() };
        theme::apply(&ctx, &settings);
        let mut actions = Actions::new();
        let mut found = Vec::new();
        let mut start_pos = None;
        let mut recent_pos = None;
        fn find_pos(shape: &Shape, needle: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == needle => Some(t.pos),
                Shape::Vec(v) => v.iter().find_map(|s| find_pos(s, needle)),
                _ => None,
            }
        }
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(440.0, 800.0))),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| show_page(ui, &settings, &mut actions));
                },
            );
            found.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
            start_pos = out.shapes.iter().find_map(|s| find_pos(&s.shape, "START"));
            recent_pos = out.shapes.iter().find_map(|s| find_pos(&s.shape, "RECENT"));
            out.textures_delta.clear();
        }
        let start = start_pos.expect("START heading rendered");
        let recent = recent_pos.expect("RECENT heading rendered");
        assert!(recent.y > start.y + 80.0, "compact layout should stack Recent below Start: {start:?} vs {recent:?}");
        assert!(!found.iter().any(|t| t == "KEYBOARD"), "compact layout hides the 3-column keyboard grid: {found:?}");
    }
}
