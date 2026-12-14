use crate::{
    actions::{Action, Actions},
    commands::Command,
    i18n::tr,
    tab::Tab,
    theme::{self, Palette},
};
use app_io::ExternalChange;
use egui::{pos2, Align, Button, Color32, Label, RichText, ScrollArea, Sense, Stroke, Ui, Vec2};
use std::{
    borrow::Cow,
    collections::HashMap,
    path::{Component, Path},
};

/// A non-document tab entry in the tab strip (read-only viewer, Settings, Welcome, extension details).
pub struct PageTab {
    pub badge: Option<&'static str>,
    pub title: String,
    pub tooltip: Cow<'static, str>,
    pub selected: bool,
    pub reveal: bool,
    pub activate: Action,
    pub close: Option<Action>,
}

/// An unloaded session file pinned to a slot in the tab strip (`0..=tabs.len()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredTab {
    pub path: std::path::PathBuf,
    pub before_tab: usize,
}

#[derive(Clone, PartialEq, Eq)]
enum ActiveStripItem {
    Tab(u64),
    Page(Option<&'static str>, String),
    None,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    tabs: &[Tab],
    active: usize,
    pages: &[PageTab],
    deferred: &[DeferredTab],
    tools: Option<&super::doc_toolbar::DocTools<'_>>,
    targets: &[(app_shell::WindowKey, String)],
    actions: &mut Actions,
) {
    let mut drop_zone = super::tab_drop::Zone { rect: ui.available_rect_before_wrap(), tabs: Vec::new() };
    let p = theme::palette(ui);
    let tools_w = tools.map_or(0.0, |t| super::doc_toolbar::desired_width(ui, t));
    let pinned_w = if tabs.len() > 1 { 52.0 } else { 28.0 };
    let avail_w = ui.available_width();
    let show_tools_now = tools.is_some() && avail_w >= 60.0 + pinned_w + tools_w;
    let reserved_tools = if show_tools_now { tools_w } else { 0.0 };
    let strip_w = (avail_w - reserved_tools).max(60.0).min(avail_w);
    let scroll_max_w = (strip_w - pinned_w).max(0.0);
    let row_h = ui.available_height().max(26.0);
    let active_mem_id = ui.make_persistent_id("tabs-bar-last-active");
    let current_active = if let Some(page) = pages.iter().find(|p| p.selected) {
        ActiveStripItem::Page(page.badge, page.title.clone())
    } else if let Some(tab) = tabs.get(active) {
        ActiveStripItem::Tab(tab.uid)
    } else {
        ActiveStripItem::None
    };
    let prev_active = ui.ctx().data(|d| d.get_temp::<ActiveStripItem>(active_mem_id));
    let selection_changed = prev_active.as_ref().is_some_and(|prev| prev != &current_active);
    ui.ctx().data_mut(|d| d.insert_temp(active_mem_id, current_active));
    ui.with_layout(crate::i18n::horizontal(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(Vec2::new(strip_w, row_h), crate::i18n::horizontal(Align::Center), |ui| {
            ui.set_min_size(Vec2::new(strip_w, row_h));
            ui.set_max_width(strip_w);
            ui.spacing_mut().item_spacing.x = 0.0;
            ScrollArea::horizontal().max_width(scroll_max_w).auto_shrink([true, true]).show(ui, |ui| {
                ui.with_layout(crate::i18n::horizontal(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let suffixes = disambiguated_suffixes(tabs);
                    let mut deferred_idx = 0;
                    for (i, tab) in tabs.iter().enumerate() {
                        while let Some(item) = deferred.get(deferred_idx) {
                            if item.before_tab > i {
                                break;
                            }
                            deferred_tab(ui, &item.path, p, actions);
                            deferred_idx += 1;
                        }
                        let disambig = suffixes.get(i).and_then(Option::as_deref);
                        let rect = tab_button(
                            ui,
                            i,
                            tabs.len(),
                            active,
                            tab,
                            disambig,
                            i == active,
                            i == active && selection_changed,
                            p,
                            targets,
                            actions,
                        );
                        drop_zone.tabs.push((tab.uid, rect));
                    }
                    for item in &deferred[deferred_idx..] {
                        deferred_tab(ui, &item.path, p, actions);
                    }
                    for page in pages {
                        page_tab(ui, page, page.reveal || (page.selected && selection_changed), p, actions);
                    }
                });
            });
            // Pinned controls outside the horizontal ScrollArea so they never scroll off-screen.
            ui.add_space(4.0);
            if ui
                .add(Button::new("+").frame(false))
                .on_hover_ui(|ui| {
                    ui.label(crate::keybindings::replace_shortcut_hint(
                        ui.ctx(),
                        &tr("tabs.new_tip", "New tab (Ctrl+N)"),
                        "Ctrl+N",
                        Command::NewTab,
                    ));
                })
                .clicked()
            {
                actions.push(Action::Run(Command::NewTab));
            }
            if tabs.len() > 1 {
                ui.menu_button(egui::RichText::new("v").small().color(p.dim), |ui| {
                    ui.set_min_width(180.0);
                    for (i, tab) in tabs.iter().enumerate() {
                        let label = if tab.is_dirty() { format!("* {}", tab.title()) } else { tab.title() };
                        if ui.selectable_label(i == active, label).clicked() {
                            actions.push(Action::Activate(i));
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("All open tabs");
            }
        });
        if show_tools_now {
            if let Some(tools) = tools {
                ui.allocate_ui_with_layout(
                    Vec2::new(tools_w, row_h),
                    crate::i18n::opposite_horizontal(Align::Center),
                    |ui| {
                        ui.set_min_size(Vec2::new(tools_w, row_h));
                        super::doc_toolbar::show(ui, tools, actions);
                    },
                );
            }
        }
    });
    if crate::i18n::is_rtl() {
        drop_zone.rect.min.x = (drop_zone.rect.max.x - scroll_max_w).max(drop_zone.rect.min.x);
    } else {
        drop_zone.rect.max.x = (drop_zone.rect.min.x + scroll_max_w).min(drop_zone.rect.max.x);
    }
    super::tab_drop::store(ui.ctx(), drop_zone);
}

const MAX_SUFFIX_CHARS: usize = 28;

fn parent_segments(path: &Path) -> Vec<String> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let mut segs = Vec::new();
    let mut has_root = false;
    for comp in parent.components() {
        match comp {
            Component::Normal(s) => segs.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => segs.push("..".to_owned()),
            Component::Prefix(p) => segs.push(p.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => has_root = true,
            Component::CurDir => {}
        }
    }
    if segs.is_empty() && has_root {
        segs.push("/".to_owned());
    }
    segs
}

fn format_suffix(segments: &[String]) -> Option<String> {
    if segments.is_empty() {
        return None;
    }
    let full = segments.join("/");
    if full.chars().count() <= MAX_SUFFIX_CHARS {
        return Some(full);
    }
    for start in 1..segments.len() {
        if let Some(tail_segs) = segments.get(start..) {
            let tail = tail_segs.join("/");
            if tail.chars().count() + 4 <= MAX_SUFFIX_CHARS {
                return Some(format!(".../{tail}"));
            }
        }
    }
    let last = segments.last()?;
    let prefix = if segments.len() > 1 { ".../" } else { "..." };
    let keep = MAX_SUFFIX_CHARS.saturating_sub(prefix.len());
    let skip = last.chars().count().saturating_sub(keep);
    let tail: String = last.chars().skip(skip).collect();
    Some(format!("{prefix}{tail}"))
}

/// Computes the shortest unique parent-directory suffix for tabs sharing the same filename.
fn disambiguated_suffixes(tabs: &[Tab]) -> Vec<Option<String>> {
    let mut out = vec![None; tabs.len()];
    if tabs.len() < 2 {
        return out;
    }
    let mut groups: HashMap<String, Vec<(usize, &Path)>> = HashMap::new();
    for (i, tab) in tabs.iter().enumerate() {
        if let Some(path) = tab.path() {
            groups.entry(tab.title()).or_default().push((i, path));
        }
    }
    for group in groups.into_values() {
        if group.len() < 2 {
            continue;
        }
        let segs: Vec<Vec<String>> = group.iter().map(|(_, path)| parent_segments(path)).collect();
        let mut depths: Vec<usize> = segs.iter().map(|s| usize::from(!s.is_empty())).collect();
        loop {
            let mut counts: HashMap<&[String], usize> = HashMap::with_capacity(group.len());
            for (s, &d) in segs.iter().zip(&depths) {
                let start = s.len().saturating_sub(d);
                let key: &[String] = s.get(start..).unwrap_or_default();
                *counts.entry(key).or_insert(0) += 1;
            }
            let mut changed = false;
            for (s, d) in segs.iter().zip(&mut depths) {
                let start = s.len().saturating_sub(*d);
                let key: &[String] = s.get(start..).unwrap_or_default();
                if counts.get(key).copied().unwrap_or(0) > 1 && *d < s.len() {
                    *d += 1;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for ((tab_idx, _), (s, d)) in group.into_iter().zip(segs.iter().zip(depths)) {
            let start = s.len().saturating_sub(d);
            if let Some(slot) = out.get_mut(tab_idx) {
                *slot = format_suffix(s.get(start..).unwrap_or_default());
            }
        }
    }
    out
}

fn diagnostic_tooltip(d: &formats::Diagnostic) -> String {
    match d.pos {
        Some(pos) => format!("{} {}: {}", tr("status.ln", "Ln"), pos.line, d.message),
        None => d.message.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn tab_button(
    ui: &mut Ui,
    index: usize,
    total: usize,
    active: usize,
    tab: &Tab,
    disambig: Option<&str>,
    selected: bool,
    reveal: bool,
    p: Palette,
    targets: &[(app_shell::WindowKey, String)],
    actions: &mut Actions,
) -> egui::Rect {
    let fill = if selected { p.bg } else { Color32::TRANSPARENT };
    let diag = tab.diagnostic();
    let mut diag_rect: Option<egui::Rect> = None;
    let mut close_rect: Option<egui::Rect> = None;
    let mut dirty_pinned_rect: Option<egui::Rect> = None;
    let group = egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_max_width(if disambig.is_some() { 280.0 } else { 220.0 });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let color = if diag.is_some() {
                p.danger()
            } else if selected {
                p.fg
            } else {
                p.dim
            };
            if tab.pinned {
                let (pr, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                let c = pr.center();
                ui.painter().circle_filled(c, 3.0, p.accent);
                ui.painter().line_segment([pos2(c.x, c.y + 2.0), pos2(c.x, c.y + 5.0)], Stroke::new(1.2, p.accent));
            }
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            if let Some(path) = tab.path() {
                super::file_icons::paint_for_path(ui.painter(), icon_rect, path, p);
            } else {
                let ext = (tab.format.id() != "plain").then_some(tab.format.id());
                super::file_icons::paint_for_ext(ui.painter(), icon_rect, ext, p);
            }
            let mut title = RichText::new(tab.title()).color(color);
            if tab.preview_tab {
                title = title.italics();
            }
            if selected {
                title = title.strong();
            }
            ui.add(Label::new(title).truncate().selectable(false));
            if let Some(suffix) = disambig {
                ui.add(Label::new(RichText::new(suffix).size(11.0).color(p.faint)).truncate().selectable(false));
            }
            if tab.external.is_some() {
                let (wrect, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                let c = wrect.center();
                let ws = Stroke::new(1.2, p.warn());
                ui.painter().line_segment([pos2(c.x, c.y - 4.0), pos2(c.x + 4.5, c.y + 4.0)], ws);
                ui.painter().line_segment([pos2(c.x + 4.5, c.y + 4.0), pos2(c.x - 4.5, c.y + 4.0)], ws);
                ui.painter().line_segment([pos2(c.x - 4.5, c.y + 4.0), pos2(c.x, c.y - 4.0)], ws);
            }
            if diag.is_some() {
                let (brect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                diag_rect = Some(brect);
            }
            // Reserve a fixed 16x16 trailing slot on non-pinned tabs to eliminate hover width jitter.
            if !tab.pinned {
                let (slot, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                close_rect = Some(slot);
            } else if tab.is_dirty() {
                let (slot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                dirty_pinned_rect = Some(slot);
            }
        });
    });
    if reveal {
        group.response.scroll_to_me_animation(Some(Align::Center), egui::style::ScrollAnimation::none());
    }
    let r = group.response.rect;
    let hovered = ui.rect_contains_pointer(r);
    // Full tab frame interaction registered first; trailing close slot is registered on top so it wins clicks.
    let mut frame_resp = ui
        .interact(r, ui.make_persistent_id(("tab-frame", tab.uid)), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut diag_hovered = false;
    if let (Some(brect), Some(d)) = (diag_rect, diag) {
        let err = p.danger();
        ui.painter().rect_filled(brect, 7.0, err.gamma_multiply(0.18));
        ui.painter().text(brect.center(), egui::Align2::CENTER_CENTER, "1", egui::FontId::monospace(9.5), err);
        let id = ui.make_persistent_id(("tab-diag", tab.uid));
        let dresp = ui.interact(brect, id, Sense::hover()).on_hover_ui(|ui| {
            ui.label(diagnostic_tooltip(d));
        });
        diag_hovered = dresp.hovered();
    }
    if let Some(slot) = close_rect {
        if tab.is_dirty() && !hovered {
            ui.painter().circle_filled(slot.center(), 3.5, p.accent);
            let dresp = ui
                .interact(slot, ui.make_persistent_id(("tab-close", tab.uid)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr("tabs.dirty_close_tip", "Unsaved changes — click to close"));
            if dresp.clicked() || dresp.middle_clicked() {
                actions.push(Action::CloseTab(index));
            }
        } else if selected || hovered {
            let cresp = ui
                .interact(slot, ui.make_persistent_id(("tab-close", tab.uid)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr("tabs.close_tip", "Close tab"));
            if cresp.hovered() {
                ui.painter().rect_filled(slot, 3.0, p.row);
            }
            ui.painter().text(
                slot.center(),
                egui::Align2::CENTER_CENTER,
                "×",
                egui::FontId::proportional(13.0),
                if cresp.hovered() { p.fg } else { p.dim },
            );
            if cresp.clicked() || cresp.middle_clicked() {
                actions.push(Action::CloseTab(index));
            }
        }
    } else if let Some(slot) = dirty_pinned_rect {
        ui.painter().circle_filled(slot.center(), 3.5, p.accent);
    }
    if !diag_hovered {
        if let Some(path) = tab.path() {
            frame_resp = frame_resp.on_hover_ui(|ui| {
                ui.label(app_io::files::display_path(path));
            });
        }
    }
    if frame_resp.double_clicked() && tab.preview_tab {
        actions.push(Action::PromotePreviewTab(index));
    } else if frame_resp.clicked() {
        actions.push(Action::Activate(index));
    }
    if frame_resp.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), tab.uid);
        actions.push(Action::BeginTabDrag(tab.uid));
    }
    if frame_resp.middle_clicked() {
        actions.push(Action::CloseTab(index));
    }
    frame_resp.context_menu(|ui| super::tab_menu::show(ui, index, total, active, tab, targets, actions));
    ui.painter().line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0, p.line));
    if selected {
        ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(2.0, p.accent));
    }
    r
}

/// Renders an unloaded session file as a regular inactive tab; loads from disk only when opened.
fn deferred_tab(ui: &mut Ui, path: &std::path::Path, p: Palette, actions: &mut Actions) {
    let group =
        egui::Frame::new().fill(Color32::TRANSPARENT).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_max_width(220.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                super::file_icons::paint_for_path(ui.painter(), icon_rect, path, p);
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                ui.add(Label::new(RichText::new(name).color(p.dim)).truncate().selectable(false));
                let (slot, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                slot
            })
        });
    let r = group.response.rect;
    let slot = group.inner.inner;
    let hovered = ui.rect_contains_pointer(r);
    let frame_resp = ui
        .interact(r, ui.make_persistent_id(("deferred-tab-frame", path)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            ui.label(app_io::files::display_path(path));
        });
    if hovered {
        let cresp = ui
            .interact(slot, ui.make_persistent_id(("deferred-tab-close", path)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr("tabs.close_tip", "Close tab"));
        if cresp.hovered() {
            ui.painter().rect_filled(slot, 3.0, p.row);
        }
        ui.painter().text(
            slot.center(),
            egui::Align2::CENTER_CENTER,
            "×",
            egui::FontId::proportional(13.0),
            if cresp.hovered() { p.fg } else { p.dim },
        );
        if cresp.clicked() || cresp.middle_clicked() {
            actions.push(Action::ForgetDeferred(path.to_path_buf()));
        }
    }
    if frame_resp.clicked() {
        actions.push(Action::OpenPath(path.to_path_buf()));
    }
    if frame_resp.middle_clicked() {
        actions.push(Action::ForgetDeferred(path.to_path_buf()));
    }
    ui.painter().line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0, p.line));
}

/// Human-readable description of an external change for the banner.
pub fn describe(change: ExternalChange, tab: &Tab) -> String {
    let name = tab.title();
    match change {
        ExternalChange::Modified => {
            tr("banner.external_modified", "“{name}” was modified on disk by another program.").replace("{name}", &name)
        }
        ExternalChange::Deleted => {
            tr("banner.external_deleted", "“{name}” was deleted from disk.").replace("{name}", &name)
        }
        ExternalChange::Unchanged => String::new(),
    }
}

/// A non-document tab (viewer, Settings, Welcome, extension details): optional badge, title and close button.
fn page_tab(ui: &mut Ui, page: &PageTab, reveal: bool, p: Palette, actions: &mut Actions) {
    let fill = if page.selected { p.bg } else { Color32::TRANSPARENT };
    let mut close_rect: Option<egui::Rect> = None;
    let group = egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_max_width(220.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(badge) = page.badge {
                ui.label(RichText::new(badge).monospace().size(11.0).strong().color(p.accent_text));
            } else {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, p.accent);
            }
            let color = if page.selected { p.fg } else { p.dim };
            let mut text = RichText::new(&page.title).color(color);
            if page.badge == Some("RO") {
                text = text.italics();
            }
            if page.selected {
                text = text.strong();
            }
            ui.add(Label::new(text).truncate().selectable(false));
            if page.close.is_some() {
                let (slot, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                close_rect = Some(slot);
            }
        });
    });
    if reveal {
        group.response.scroll_to_me_animation(Some(Align::Center), egui::style::ScrollAnimation::none());
    }
    let r = group.response.rect;
    let frame_resp = ui
        .interact(r, ui.make_persistent_id(("page-tab-frame", page.badge, &page.title)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(page.tooltip.as_ref());
    if let (Some(slot), Some(close)) = (close_rect, &page.close) {
        let cresp = ui
            .interact(slot, ui.make_persistent_id(("page-tab-close", page.badge, &page.title)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr("tabs.close_tip", "Close tab"));
        if cresp.hovered() {
            ui.painter().rect_filled(slot, 3.0, p.row);
        }
        ui.painter().text(
            slot.center(),
            egui::Align2::CENTER_CENTER,
            "×",
            egui::FontId::proportional(13.0),
            if cresp.hovered() { p.fg } else { p.dim },
        );
        if cresp.clicked() || cresp.middle_clicked() {
            actions.push(close.clone());
        }
    }
    if frame_resp.clicked() {
        actions.push(page.activate.clone());
    }
    if frame_resp.middle_clicked() {
        if let Some(close) = &page.close {
            actions.push(close.clone());
        }
    }
    ui.painter().line_segment([r.right_top(), r.right_bottom()], Stroke::new(1.0, p.line));
    if page.selected {
        ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(2.0, p.accent));
    }
}

/// A short, tinted file-type mark shown before the tab title; plain text gets none.
pub(crate) fn format_badge(id: &str, p: Palette) -> Option<(&'static str, Color32)> {
    let dark = p.is_dark();
    let (text, color) = match id {
        "json" | "jsonc" | "ndjson" => ("{ }", p.warn()),
        "markdown" => ("MD", p.info()),
        "toml" => ("TML", theme::syntax_color(formats::syntax::Kind::Number, dark).unwrap_or_else(|| p.warn())),
        "yaml" => ("YML", theme::syntax_color(formats::syntax::Kind::Keyword, dark).unwrap_or(p.accent_text)),
        "html" => ("< >", p.danger()),
        "csv" => ("CSV", p.ok()),
        "tsv" => ("TSV", p.ok()),
        "ini" => ("INI", theme::syntax_color(formats::syntax::Kind::Key, dark).unwrap_or_else(|| p.info())),
        "plain" => return None,
        _ => ("•", p.accent_text),
    };
    Some((text, color))
}

#[cfg(test)]
mod badge_tests {
    use super::*;

    #[test]
    fn known_formats_get_a_mark_and_plain_text_gets_none() {
        let p = theme::DARK;
        for id in ["json", "markdown", "toml", "yaml", "html", "csv", "tsv", "ini", "jsonc", "ndjson"] {
            assert!(format_badge(id, p).is_some(), "{id}");
        }
        assert!(format_badge("plain", p).is_none());
        assert!(format_badge("some-extension-format", p).is_some());
    }

    #[test]
    fn unselected_tab_close_button_stays_clickable_when_pointer_moves_onto_it() {
        use egui::{epaint::Shape, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
        fn text_center(shape: &Shape, text: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() * 0.5),
                Shape::Vec(v) => v.iter().find_map(|s| text_center(s, text)),
                _ => None,
            }
        }
        let tabs = [Tab::untitled(1), Tab::untitled(2)];
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut actions = Actions::new();
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 60.0))),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| show(ui, &tabs, 0, &[], &[], None, &[], &mut actions),
            );
            out.textures_delta.clear();
            let close_pos = out.shapes.iter().rev().find_map(|s| text_center(&s.shape, "×"));
            let label_pos = out.shapes.iter().find_map(|s| text_center(&s.shape, &tabs[1].title()));
            (actions, label_pos, close_pos)
        };
        let (_, label_pos, _) = frame(vec![]);
        let label_pos = label_pos.unwrap();
        let (_, _, close_pos) = frame(vec![Event::PointerMoved(label_pos)]);
        let close_pos = close_pos.expect("hovering unselected tab shows close button");
        let click = |pressed| Event::PointerButton {
            pos: close_pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let (actions, _, _) = frame(vec![Event::PointerMoved(close_pos), click(true), click(false)]);
        assert!(actions.contains(&Action::CloseTab(1)), "expected CloseTab(1), got {actions:?}");
    }

    #[test]
    fn doc_toolbar_is_pinned_to_right_edge_without_overlapping_new_tab_button() {
        use egui::{epaint::Shape, Pos2, RawInput, Rect};
        fn text_rect(shape: &Shape, text: &str) -> Option<Rect> {
            match shape {
                Shape::Text(t) if t.galley.text() == text => Some(Rect::from_min_size(t.pos, t.galley.size())),
                Shape::Vec(v) => v.iter().find_map(|s| text_rect(s, text)),
                _ => None,
            }
        }
        let tabs = [Tab::untitled(1)];
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 40.0))),
                focused: true,
                ..Default::default()
            },
            |ui| {
                let tools = crate::panels::doc_toolbar::DocTools {
                    word_wrap: false,
                    can_format: true,
                    can_minify: true,
                    view_mode: Some(app_io::editor_settings::ViewMode::Preview),
                    custom: &[],
                };
                show(ui, &tabs, 0, &[], &[], Some(&tools), &[], &mut actions);
            },
        );
        out.textures_delta.clear();
        let plus = out.shapes.iter().find_map(|s| text_rect(&s.shape, "+")).expect("new-tab +");
        let edit = out.shapes.iter().find_map(|s| text_rect(&s.shape, "Edit")).expect("Edit button");
        let split = out.shapes.iter().find_map(|s| text_rect(&s.shape, "Split")).expect("Split button");
        let preview = out.shapes.iter().find_map(|s| text_rect(&s.shape, "Preview")).expect("Preview button");
        assert!(plus.max.x < 300.0, "expected + near single tab on left, got {plus:?}");
        assert!(edit.min.x > 650.0, "expected doc_toolbar pinned on right, got {edit:?}");
        assert!(plus.max.x < edit.min.x, "+ overlapped Edit: plus={plus:?}, edit={edit:?}");
        assert!(edit.max.x < split.min.x && split.max.x < preview.min.x);
        assert!(preview.max.x < 920.0, "expected Wrap/Format/More to the right of Preview, got {preview:?}");
    }

    #[test]
    fn deferred_files_render_as_tabs_without_overflow_or_session_buttons() {
        use egui::{epaint::Shape, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
        use std::path::PathBuf;
        fn collect_texts(shape: &Shape, out: &mut Vec<(String, Pos2)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5)),
                Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
                _ => {}
            }
        }
        let tabs = [Tab::untitled(1)];
        let md = PathBuf::from("/tmp/engine_swarm_prompts.md");
        let toml = PathBuf::from("/tmp/Cargo.toml");
        let deferred =
            [DeferredTab { path: md.clone(), before_tab: 1 }, DeferredTab { path: toml.clone(), before_tab: 1 }];
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut actions = Actions::new();
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 60.0))),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| show(ui, &tabs, 0, &[], &deferred, None, &[], &mut actions),
            );
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for s in &out.shapes {
                collect_texts(&s.shape, &mut texts);
            }
            (actions, texts)
        };
        let click = |pos, button| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton { pos, button, pressed: true, modifiers: Modifiers::NONE },
                Event::PointerButton { pos, button, pressed: false, modifiers: Modifiers::NONE },
            ]
        };

        let (_, texts) = frame(vec![]);
        let labels: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
        assert!(!labels.contains(&"MD"), "deferred tabs use painted icons, not duplicate text badges: {labels:?}");
        assert!(!labels.contains(&"TML"), "deferred tabs use painted icons, not duplicate text badges: {labels:?}");
        assert!(labels.contains(&"engine_swarm_prompts.md"), "{labels:?}");
        assert!(labels.contains(&"Cargo.toml"), "{labels:?}");
        assert!(!labels.contains(&"..."), "overflow menu button should be removed: {labels:?}");
        assert!(!labels.iter().any(|l| l.contains("session")), "session button should be removed: {labels:?}");

        let md_pos = texts.iter().find(|(t, _)| t == "engine_swarm_prompts.md").unwrap().1;
        let (actions, _) = frame(click(md_pos, PointerButton::Primary));
        assert!(actions.contains(&Action::OpenPath(md.clone())), "expected OpenPath({md:?}), got {actions:?}");

        let toml_pos = texts.iter().find(|(t, _)| t == "Cargo.toml").unwrap().1;
        let (_, hovered_texts) = frame(vec![Event::PointerMoved(toml_pos)]);
        let close_pos = hovered_texts
            .iter()
            .rev()
            .find(|(t, pos)| t == "×" && pos.x > toml_pos.x)
            .expect("hovering deferred tab shows close button")
            .1;
        let (actions, _) = frame(click(close_pos, PointerButton::Primary));
        assert!(
            actions.contains(&Action::ForgetDeferred(toml.clone())),
            "expected ForgetDeferred({toml:?}), got {actions:?}"
        );
        assert!(
            !actions.contains(&Action::OpenPath(toml.clone())),
            "closing deferred tab must not open it: {actions:?}"
        );
    }

    #[test]
    fn deferred_tabs_render_at_their_saved_positions_around_loaded_tabs() {
        use egui::{epaint::Shape, Pos2, RawInput, Rect};
        use std::path::PathBuf;
        fn collect_texts(shape: &Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), t.pos.x)),
                Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
                _ => {}
            }
        }
        let tabs = [Tab::untitled(1)];
        let deferred = [
            DeferredTab { path: PathBuf::from("/tmp/first.md"), before_tab: 0 },
            DeferredTab { path: PathBuf::from("/tmp/last.toml"), before_tab: 1 },
        ];
        let ctx = egui::Context::default();
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 60.0))),
                focused: true,
                ..Default::default()
            },
            |ui| show(ui, &tabs, 0, &[], &deferred, None, &[], &mut actions),
        );
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for s in &out.shapes {
            collect_texts(&s.shape, &mut texts);
        }
        let x_of = |needle: &str| texts.iter().find(|(t, _)| t == needle).expect(needle).1;
        let first_x = x_of("first.md");
        let mid_x = x_of(&tabs[0].title());
        let last_x = x_of("last.toml");
        assert!(first_x < mid_x && mid_x < last_x, "expected first < loaded < last: {first_x}, {mid_x}, {last_x}");
    }

    #[test]
    fn file_icon_classification_and_painting_cover_all_categories() {
        use crate::panels::file_icons::{classify, paint_for_ext, FileIconKind};
        for ext in ["json", "jsonc", "jsonl", "JSON"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Json, "{ext}");
        }
        for ext in ["md", "markdown", "MD"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Markdown, "{ext}");
        }
        for ext in ["rs", "RS"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Rust, "{ext}");
        }
        for ext in ["js", "ts", "tsx", "jsx", "py", "go", "c", "cpp", "h", "java"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Code, "{ext}");
        }
        for ext in ["sh", "ps1", "bat"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Shell, "{ext}");
        }
        for ext in ["html", "htm", "xml", "svg"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Markup, "{ext}");
        }
        for ext in ["toml", "yaml", "yml", "ini", "cfg"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Config, "{ext}");
        }
        for ext in ["csv", "tsv"] {
            assert_eq!(classify("", Some(ext)), FileIconKind::Table, "{ext}");
        }
        assert_eq!(classify("", None), FileIconKind::Document);
        assert_eq!(classify("", Some("txt")), FileIconKind::Document);

        let ctx = egui::Context::default();
        let samples: &[Option<&str>] = &[
            Some("json"),
            Some("md"),
            Some("rs"),
            Some("html"),
            Some("toml"),
            Some("csv"),
            Some("sh"),
            Some("lock"),
            None,
        ];
        for pal in [theme::DARK, theme::LIGHT] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(200.0, 40.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| {
                        for &ext in samples {
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                            paint_for_ext(ui.painter(), rect, ext, pal);
                        }
                    });
                },
            );
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty(), "expected painted vector shapes for file icons");
        }
    }

    fn tab_at(n: u32, path: &str) -> Tab {
        let mut tab = Tab::untitled(n);
        tab.doc.path = Some(std::path::PathBuf::from(path));
        tab
    }

    #[test]
    fn disambiguated_suffixes_resolves_unique_and_colliding_tabs() {
        let unique = [tab_at(1, "crates/app-ui/src/main.rs"), tab_at(2, "crates/editor-core/src/lib.rs")];
        assert_eq!(disambiguated_suffixes(&unique), vec![None, None]);

        let one_level = [tab_at(1, "crates/app-ui/src/tab/mod.rs"), tab_at(2, "crates/app-ui/src/window/mod.rs")];
        assert_eq!(disambiguated_suffixes(&one_level), vec![Some("tab".to_owned()), Some("window".to_owned())]);

        let two_level = [tab_at(1, "crates/app-ui/src/lib.rs"), tab_at(2, "crates/editor-core/src/lib.rs")];
        let expected_two = vec![Some("app-ui/src".to_owned()), Some("editor-core/src".to_owned())];
        assert_eq!(disambiguated_suffixes(&two_level), expected_two);

        let untitled = [Tab::untitled(1), Tab::untitled(1), Tab::untitled(2)];
        assert_eq!(disambiguated_suffixes(&untitled), vec![None, None, None]);

        let mixed =
            [Tab::untitled(1), tab_at(2, "crates/app-ui/src/lib.rs"), tab_at(3, "crates/editor-core/src/lib.rs")];
        let expected_mixed = vec![None, Some("app-ui/src".to_owned()), Some("editor-core/src".to_owned())];
        assert_eq!(disambiguated_suffixes(&mixed), expected_mixed);

        let long = [
            tab_at(1, "alpha/very-long-intermediate-dir/components/src/lib.rs"),
            tab_at(2, "beta/very-long-intermediate-dir/components/src/lib.rs"),
        ];
        let capped = disambiguated_suffixes(&long);
        let expected_long = vec![Some(".../components/src".to_owned()), Some(".../components/src".to_owned())];
        assert_eq!(capped, expected_long);
        assert!(capped.iter().flatten().all(|s| s.chars().count() <= MAX_SUFFIX_CHARS));
    }

    #[test]
    fn tab_with_diagnostic_renders_badge_without_panic() {
        use egui::{epaint::Shape, Pos2, RawInput, Rect};
        fn collect_texts(shape: &Shape, out: &mut Vec<String>) {
            match shape {
                Shape::Text(t) => out.push(t.galley.text().to_owned()),
                Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
                _ => {}
            }
        }
        let _serial = perfkit::serial();
        formats::registry::set_disabled([]);
        let mut bad = tab_at(1, "crates/app-ui/src/config.json");
        bad.format = formats::registry::by_id("json").unwrap();
        bad.replace_text("{invalid");
        bad.refresh_diagnostic_in(false, None);
        let diag = bad.diagnostic().expect("invalid json should produce a diagnostic");
        let tip = diagnostic_tooltip(diag);
        assert!(tip.contains(&diag.message), "tooltip should include diagnostic message: {tip}");

        let ok = tab_at(2, "crates/editor-core/src/config.json");
        let tabs = [bad, ok];
        let ctx = egui::Context::default();
        for active in [0, 1] {
            let mut actions = Actions::new();
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 60.0))),
                    focused: true,
                    ..Default::default()
                },
                |ui| show(ui, &tabs, active, &[], &[], None, &[], &mut actions),
            );
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for s in &out.shapes {
                collect_texts(&s.shape, &mut texts);
            }
            assert!(texts.iter().any(|t| t == "1"), "expected diagnostic badge '1' in {texts:?}");
            assert!(texts.iter().any(|t| t == "app-ui/src"), "expected suffix in {texts:?}");
            assert!(texts.iter().any(|t| t == "editor-core/src"), "expected suffix in {texts:?}");
        }
    }
}
