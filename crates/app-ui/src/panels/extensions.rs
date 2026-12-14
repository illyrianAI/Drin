//! The Extensions side panel: what is installed, its state, permissions, contributions, settings, metrics and log.
//! Like every panel it only emits actions; nothing here runs extension code.
#![cfg_attr(not(feature = "plugins"), allow(dead_code))]

#[cfg(feature = "plugins")]
use crate::{actions::ExtAction, commands::Command};
use crate::{
    actions::{Action, Actions},
    theme,
};
#[cfg(feature = "plugins")]
use egui::Color32;
use egui::{RichText, Ui};
use std::collections::HashMap;

/// Which extensions the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    All,
    Enabled,
    Builtin,
    Wasm,
    Pack,
    Issues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtKind {
    Builtin,
    Wasm,
    Pack,
}

#[derive(Default)]
struct ParsedFilter {
    source: String,
    kind: Option<ExtKind>,
    only_enabled: bool,
    only_disabled: bool,
    only_issues: bool,
    contrib: Option<&'static str>,
    terms: Vec<String>,
}

impl ParsedFilter {
    fn refresh(&mut self, filter: &str) {
        if self.source != filter {
            *self = parse_filter(filter);
        }
    }
}

fn parse_filter(filter: &str) -> ParsedFilter {
    let mut parsed = ParsedFilter { source: filter.to_owned(), ..Default::default() };
    for token in filter.split_whitespace() {
        if token.eq_ignore_ascii_case("@builtin") {
            parsed.kind = Some(ExtKind::Builtin);
        } else if token.eq_ignore_ascii_case("@wasm") {
            parsed.kind = Some(ExtKind::Wasm);
        } else if token.eq_ignore_ascii_case("@pack") {
            parsed.kind = Some(ExtKind::Pack);
        } else if token.eq_ignore_ascii_case("@enabled") {
            parsed.only_enabled = true;
        } else if token.eq_ignore_ascii_case("@disabled") {
            parsed.only_disabled = true;
        } else if token.eq_ignore_ascii_case("@issues") {
            parsed.only_issues = true;
        } else if token.eq_ignore_ascii_case("@theme") {
            parsed.contrib = Some("theme:");
        } else if token.eq_ignore_ascii_case("@language") {
            parsed.contrib = Some("language:");
        } else if token.eq_ignore_ascii_case("@locale") {
            parsed.contrib = Some("locale:");
        } else if token.eq_ignore_ascii_case("@codec") {
            parsed.contrib = Some("codec:");
        } else if token.eq_ignore_ascii_case("@provider") {
            parsed.contrib = Some("provider:");
        } else if token.eq_ignore_ascii_case("@view") {
            parsed.contrib = Some("view:");
        } else {
            parsed.terms.push(token.to_lowercase());
        }
    }
    parsed
}

/// Whether an extension passes the scope chip, `@kind` / contribution tokens, and text filter.
#[cfg(test)]
fn keep(name: &str, id: &str, kind: ExtKind, enabled: bool, has_issue: bool, scope: Scope, filter: &str) -> bool {
    keep_with_contribs(name, id, kind, enabled, has_issue, &[], scope, &parse_filter(filter))
}

#[allow(clippy::too_many_arguments)]
fn keep_with_contribs(
    name: &str,
    id: &str,
    kind: ExtKind,
    enabled: bool,
    has_issue: bool,
    contribs: &[String],
    scope: Scope,
    parsed: &ParsedFilter,
) -> bool {
    let in_scope = match scope {
        Scope::All => true,
        Scope::Enabled => enabled,
        Scope::Builtin => kind == ExtKind::Builtin,
        Scope::Wasm => kind == ExtKind::Wasm,
        Scope::Pack => kind == ExtKind::Pack,
        Scope::Issues => has_issue,
    };
    if !in_scope {
        return false;
    }
    if parsed.kind.is_some_and(|k| k != kind)
        || (parsed.only_enabled && !enabled)
        || (parsed.only_disabled && enabled)
        || (parsed.only_issues && !has_issue)
    {
        return false;
    }
    if let Some(prefix) = parsed.contrib {
        if !contribs.iter().any(|c| c.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix))) {
            return false;
        }
    }
    if parsed.terms.is_empty() {
        return true;
    }
    let name_l = name.to_lowercase();
    let id_l = id.to_lowercase();
    parsed.terms.iter().all(|term| name_l.contains(term) || id_l.contains(term))
}

#[derive(Default)]
pub struct ExtPanelState {
    rows: RowHeights,
    parsed: ParsedFilter,
    pub scope: Scope,
    pub filter: String,
    pub selected: Option<String>,
    pub expanded: Option<String>,
    pub log_for: Option<String>,
    pub(crate) scroll_to_selected: bool,
    pub(crate) confirm_uninstall: Option<String>,
    /// Text settings being edited, committed when the field loses focus.
    pub(crate) editing: HashMap<(String, String), String>,
}

/// Each row is one scoped widget. Measure after a layout change, then reserve its exact
/// height and auto ID when clipped. Tab traversal and keyboard selection always build their rows.
#[derive(Default)]
struct RowHeights {
    layout: Option<egui::Id>,
    measured: HashMap<egui::Id, f32>,
    tabbing: bool,
    #[cfg(feature = "plugins")]
    catalog: std::sync::Weak<Vec<extensions::ExtensionView>>,
}

impl RowHeights {
    fn prepare(&mut self, ui: &Ui) {
        let layout = ui.make_persistent_id((
            ui.available_width().to_bits(),
            crate::theme::font_atlas_key(ui),
            crate::i18n::locale_generation(),
            ui.text_style_height(&egui::TextStyle::Body).to_bits(),
        ));
        if self.layout != Some(layout) {
            self.measured.clear();
            self.layout = Some(layout);
        }
        self.tabbing = ui.input(|input| input.key_pressed(egui::Key::Tab));
    }

    fn skip(&self, ui: &mut Ui, id: egui::Id) -> bool {
        let Some(&height) = self.measured.get(&id) else { return false };
        let y = ui.cursor().top();
        if self.tabbing || (y <= ui.clip_rect().bottom() && y + height >= ui.clip_rect().top()) {
            return false;
        }
        ui.allocate_space(egui::vec2(ui.available_width(), height));
        true
    }
}

struct NavItem<'a> {
    id: &'a str,
    is_builtin: bool,
    enabled: bool,
    toggleable: bool,
}

#[derive(Default, Clone, Copy)]
struct NavKeys {
    down: bool,
    up: bool,
    enter: bool,
    space: bool,
}

fn take_filter_nav_keys(ui: &Ui, filter_id: egui::Id) -> (bool, NavKeys) {
    let focused = ui.is_enabled() && ui.memory(|m| m.has_focus(filter_id));
    if !focused {
        return (false, NavKeys::default());
    }
    let keys = ui.input_mut(|i| NavKeys {
        down: i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
        up: i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
        enter: i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
        space: false,
    });
    (true, keys)
}

fn handle_keyboard_nav(
    ui: &Ui,
    state: &mut ExtPanelState,
    items: &[NavItem<'_>],
    filter_focused: bool,
    filter_keys: NavKeys,
    list_focused: bool,
    actions: &mut Actions,
) {
    if items.is_empty() || !ui.is_enabled() || !(filter_focused || list_focused) {
        return;
    }
    let current = state.selected.as_deref().or(state.expanded.as_deref());
    let cur_idx = current.and_then(|id| items.iter().position(|it| it.id == id));
    let (down, up) = if filter_focused {
        (filter_keys.down, filter_keys.up)
    } else {
        ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            )
        })
    };
    if down {
        let next = cur_idx.map_or(0, |idx| (idx + 1).min(items.len() - 1));
        state.selected = Some(items[next].id.to_owned());
        state.scroll_to_selected = true;
    } else if up {
        let prev = cur_idx.map_or(items.len() - 1, |idx| idx.saturating_sub(1));
        state.selected = Some(items[prev].id.to_owned());
        state.scroll_to_selected = true;
    }
    let active_idx = state.selected.as_deref().and_then(|id| items.iter().position(|it| it.id == id));
    if let Some(item) = active_idx.map(|i| &items[i]) {
        let enter = if filter_focused {
            filter_keys.enter
        } else {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        };
        let space = !filter_focused
            && item.toggleable
            && (filter_keys.space || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)));
        if enter {
            state.expanded = Some(item.id.to_owned());
            actions.push(Action::OpenExtDetails(item.id.to_owned()));
        } else if space {
            if item.is_builtin {
                actions.push(Action::SetBuiltinEnabled(item.id.to_owned(), !item.enabled));
            } else {
                #[cfg(feature = "plugins")]
                actions.push(Action::Ext(ExtAction::SetEnabled(item.id.to_owned(), !item.enabled)));
            }
        }
    }
}

fn list_focus_state(ui: &mut Ui) -> (egui::Id, bool) {
    let list_id = ui.make_persistent_id("ext_panel_list");
    let resp = ui.interact(ui.available_rect_before_wrap(), list_id, egui::Sense::focusable_noninteractive());
    let focused = resp.has_focus();
    if focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(list_id, egui::EventFilter { vertical_arrows: true, ..Default::default() });
        });
    }
    (list_id, focused)
}

#[cfg(feature = "plugins")]
fn view_kind(v: &extensions::ExtensionView) -> ExtKind {
    if v.origin == extensions::Origin::Builtin {
        ExtKind::Builtin
    } else if v.data_only {
        ExtKind::Pack
    } else {
        ExtKind::Wasm
    }
}

#[cfg(feature = "plugins")]
pub(super) fn show_header_actions(
    ui: &mut Ui,
    _state: &mut ExtPanelState,
    settings: &app_io::Settings,
    actions: &mut Actions,
) {
    let Some(runtime) = crate::ext::runtime() else { return };
    let p = theme::palette(ui);
    let developer_mode = settings.developer_mode;
    let compact = ui.available_width() < 180.0;
    ui.spacing_mut().item_spacing.x = 4.0;
    // Parent layout is opposite_horizontal: emit trailing item first so visual order is: + Install | Log | Dev.
    if runtime.developer_mode_available() {
        let fill = if developer_mode { p.accent.gamma_multiply(0.16) } else { p.bg };
        let stroke = if developer_mode { p.accent } else { p.line_strong() };
        let fg = if developer_mode { p.accent_text } else { p.fg };
        if header_icon_button(ui, if compact { "" } else { "Dev" }, fill, stroke, fg, p, |painter, r, c| {
            let s = egui::Stroke::new(1.15, c);
            let cy = r.center().y;
            let cx = r.center().x;
            painter.add(egui::Shape::closed_line(
                vec![
                    egui::pos2(r.left() + 0.5, cy),
                    egui::pos2(cx, r.top() + 2.0),
                    egui::pos2(r.right() - 0.5, cy),
                    egui::pos2(cx, r.bottom() - 2.0),
                ],
                s,
            ));
            painter.circle_filled(r.center(), 1.6, c);
        })
        .on_hover_text("Developer mode")
        .clicked()
        {
            actions.push(Action::Ext(ExtAction::SetDeveloperMode(!developer_mode)));
        }
    }
    if header_icon_button(ui, if compact { "" } else { "Log" }, p.bg, p.line_strong(), p.fg, p, |painter, r, c| {
        let s = egui::Stroke::new(1.1, c);
        let doc = r.shrink2(egui::vec2(1.5, 0.5));
        painter.rect_stroke(doc, 1.5, s, egui::StrokeKind::Inside);
        let y1 = doc.top() + doc.height() * 0.36;
        let y2 = doc.top() + doc.height() * 0.66;
        painter.line_segment([egui::pos2(doc.left() + 2.0, y1), egui::pos2(doc.right() - 2.0, y1)], s);
        painter.line_segment([egui::pos2(doc.left() + 2.0, y2), egui::pos2(doc.right() - 3.0, y2)], s);
    })
    .on_hover_text("Toggle extension log")
    .clicked()
    {
        actions.push(Action::ToggleExtLogPanel);
    }
    if header_icon_button(
        ui,
        if compact { "" } else { "Install" },
        p.bg,
        p.accent,
        p.accent_text,
        p,
        |painter, r, c| {
            let s = egui::Stroke::new(1.3, c);
            painter
                .line_segment([egui::pos2(r.center().x, r.top() + 1.5), egui::pos2(r.center().x, r.bottom() - 1.5)], s);
            painter
                .line_segment([egui::pos2(r.left() + 1.5, r.center().y), egui::pos2(r.right() - 1.5, r.center().y)], s);
        },
    )
    .on_hover_text("Install from File…")
    .clicked()
    {
        actions.push(Action::Run(Command::InstallExtension));
    }
}

#[cfg(feature = "plugins")]
fn header_icon_button(
    ui: &mut Ui,
    label: &str,
    fill: Color32,
    stroke: Color32,
    fg: Color32,
    p: theme::Palette,
    paint_icon: impl FnOnce(&egui::Painter, egui::Rect, Color32),
) -> egui::Response {
    let pad_x = 6.0;
    let icon_w = 10.0;
    let gap = 4.0;
    let (size, galley) = if label.is_empty() {
        (egui::vec2(pad_x * 2.0 + icon_w, 22.0), None)
    } else {
        let galley = ui.painter().layout_no_wrap(label.to_owned(), egui::FontId::proportional(12.0), fg);
        (egui::vec2(pad_x * 2.0 + icon_w + gap + galley.size().x, 22.0), Some(galley))
    };
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let bg = if resp.hovered() { p.row } else { fill };
    ui.painter().rect_filled(rect, 3.0, bg);
    ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let icon_center =
        if galley.is_some() { egui::pos2(rect.left() + pad_x + icon_w * 0.5, rect.center().y) } else { rect.center() };
    let icon_rect = egui::Rect::from_center_size(icon_center, egui::vec2(icon_w, icon_w));
    paint_icon(ui.painter(), icon_rect, fg);
    if let Some(galley) = galley {
        let text_pos = egui::pos2(icon_rect.right() + gap, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(text_pos, galley, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[cfg(feature = "plugins")]
pub fn show(ui: &mut Ui, state: &mut ExtPanelState, settings: &app_io::Settings, actions: &mut Actions) {
    let p = theme::palette(ui);
    let developer_mode = settings.developer_mode;
    let active_runtime = crate::ext::runtime();
    if let Some(runtime) = &active_runtime {
        if runtime.developer_mode_available() && developer_mode {
            egui::Frame::new()
                .fill(p.bg)
                .stroke(egui::Stroke::new(1.0, p.line))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new("DEV").monospace().size(11.0).strong().color(p.accent_text));
                        if compact_button(ui, "Load…", p).on_hover_text("Load a package for development").clicked() {
                            actions.push(Action::Run(Command::LoadDevExtension));
                        }
                        if compact_button(ui, "Reload", p).clicked() {
                            actions.push(Action::Run(Command::ReloadDevExtensions));
                        }
                    });
                });
            ui.add_space(4.0);
        } else if !runtime.developer_mode_available() {
            ui.label(RichText::new("Developer mode is not allowed on this computer.").small().color(p.faint));
            ui.add_space(4.0);
        }
        let reason = runtime.disabled_reason().or_else(|| runtime.policy_summary());
        if let Some(reason) = reason {
            egui::Frame::new()
                .fill(p.warn().gamma_multiply(0.14))
                .stroke(egui::Stroke::new(1.0, p.warn().gamma_multiply(0.4)))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.label(RichText::new(reason).small().color(p.warn()));
                });
            ui.add_space(4.0);
        }
    }
    let catalog = active_runtime.map(|runtime| runtime.catalog());
    let views = catalog.as_deref().map_or(&[][..], Vec::as_slice);
    let identity = catalog.as_ref().map_or_else(std::sync::Weak::new, std::sync::Arc::downgrade);
    if !identity.ptr_eq(&state.rows.catalog) {
        state.rows.measured.clear();
        state.rows.catalog = identity;
    }
    let issue = |v: &extensions::ExtensionView| v.status.as_ref().is_some_and(|s| s.failure.is_some());
    let builtins_enabled = crate::builtins::ALL.iter().filter(|b| settings.is_builtin_enabled(b.id)).count();
    let native_builtins = views.iter().filter(|v| v.origin == extensions::Origin::Builtin).count();
    let wasm_count = views.iter().filter(|v| view_kind(v) == ExtKind::Wasm).count();
    let pack_count = views.iter().filter(|v| view_kind(v) == ExtKind::Pack).count();
    let filter_id = ui.make_persistent_id("ext_panel_filter");
    let (filter_focused, filter_keys) = take_filter_nav_keys(ui, filter_id);
    filter_box(
        ui,
        &mut state.filter,
        filter_id,
        crate::i18n::tr("ext.filter_hint", "Filter (@builtin @wasm @pack)").as_ref(),
        p,
    );
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        let counts = [
            (Scope::All, crate::i18n::tr("ext.scope_all", "All"), views.len() + crate::builtins::ALL.len()),
            (
                Scope::Enabled,
                crate::i18n::tr("ext.scope_enabled", "Enabled"),
                views.iter().filter(|v| v.enabled).count() + builtins_enabled,
            ),
            (
                Scope::Builtin,
                crate::i18n::tr("ext.scope_builtin", "Built-in"),
                crate::builtins::ALL.len() + native_builtins,
            ),
            (Scope::Wasm, crate::i18n::tr("ext.scope_wasm", "WASM"), wasm_count),
            (Scope::Pack, crate::i18n::tr("ext.scope_pack", "Packs"), pack_count),
            (Scope::Issues, crate::i18n::tr("ext.scope_issues", "Issues"), views.iter().filter(|v| issue(v)).count()),
        ];
        for (scope, label, count) in counts {
            scope_chip(ui, &mut state.scope, scope, &format!("{label} {count}"), p);
        }
    });
    ui.add_space(2.0);
    ui.separator();
    state.parsed.refresh(&state.filter);
    let (shown_native, shown_installed): (Vec<_>, Vec<_>) = views
        .iter()
        .filter(|v| {
            keep_with_contribs(
                &v.name,
                &v.id,
                view_kind(v),
                v.enabled,
                issue(v),
                &v.declarative,
                state.scope,
                &state.parsed,
            )
        })
        .partition(|v| v.origin == extensions::Origin::Builtin);
    let shown_builtins: Vec<_> = crate::builtins::ALL
        .iter()
        .filter(|b| {
            keep_with_contribs(
                b.name,
                b.id,
                ExtKind::Builtin,
                settings.is_builtin_enabled(b.id),
                false,
                &[],
                state.scope,
                &state.parsed,
            )
        })
        .collect();
    let mut nav_items = Vec::with_capacity(shown_installed.len() + shown_native.len() + shown_builtins.len());
    for v in &shown_installed {
        nav_items.push(NavItem {
            id: &v.id,
            is_builtin: false,
            enabled: v.enabled,
            toggleable: v.origin == extensions::Origin::Installed,
        });
    }
    for v in &shown_native {
        nav_items.push(NavItem { id: &v.id, is_builtin: false, enabled: v.enabled, toggleable: true });
    }
    for b in &shown_builtins {
        nav_items.push(NavItem {
            id: b.id,
            is_builtin: true,
            enabled: settings.is_builtin_enabled(b.id),
            toggleable: !app_io::Settings::is_builtin_locked_disabled(b.id),
        });
    }
    let (list_id, list_focused) = list_focus_state(ui);
    handle_keyboard_nav(ui, state, &nav_items, filter_focused, filter_keys, list_focused, actions);
    if shown_installed.is_empty() && shown_builtins.is_empty() && shown_native.is_empty() {
        ui.label(RichText::new(crate::i18n::tr("ext.no_matches", "No extensions match.")).color(p.dim));
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        state.rows.prepare(ui);
        if !shown_installed.is_empty() {
            super::ext_details::bold_label(ui, crate::i18n::tr("ext.installed", "INSTALLED").as_ref(), 12.0, p.dim);
            ui.add_space(4.0);
            for view in shown_installed {
                entry(ui, state, view, list_id, actions);
            }
            ui.add_space(8.0);
        }
        if !shown_builtins.is_empty() || !shown_native.is_empty() {
            super::ext_details::bold_label(ui, crate::i18n::tr("ext.builtin", "BUILT-IN").as_ref(), 12.0, p.dim);
            ui.add_space(4.0);
            for view in shown_native {
                entry(ui, state, view, list_id, actions);
            }
            for b in shown_builtins {
                builtin_entry(ui, state, b, settings.is_builtin_enabled(b.id), list_id, actions);
            }
        }
    });
}

#[cfg(not(feature = "plugins"))]
pub fn show(ui: &mut Ui, state: &mut ExtPanelState, settings: &app_io::Settings, actions: &mut Actions) {
    let p = theme::palette(ui);
    let builtins_enabled = crate::builtins::ALL.iter().filter(|b| settings.is_builtin_enabled(b.id)).count();
    let filter_id = ui.make_persistent_id("ext_panel_filter");
    let (filter_focused, filter_keys) = take_filter_nav_keys(ui, filter_id);
    filter_box(
        ui,
        &mut state.filter,
        filter_id,
        crate::i18n::tr("ext.filter_builtin_hint", "Filter built-in").as_ref(),
        p,
    );
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        for (scope, label, count) in [
            (Scope::All, crate::i18n::tr("ext.scope_all", "All"), crate::builtins::ALL.len()),
            (Scope::Enabled, crate::i18n::tr("ext.scope_enabled", "Enabled"), builtins_enabled),
            (Scope::Builtin, crate::i18n::tr("ext.scope_builtin", "Built-in"), crate::builtins::ALL.len()),
        ] {
            scope_chip(ui, &mut state.scope, scope, &format!("{label} {count}"), p);
        }
    });
    ui.add_space(2.0);
    ui.separator();
    state.parsed.refresh(&state.filter);
    let shown: Vec<_> = crate::builtins::ALL
        .iter()
        .filter(|b| {
            keep_with_contribs(
                b.name,
                b.id,
                ExtKind::Builtin,
                settings.is_builtin_enabled(b.id),
                false,
                &[],
                state.scope,
                &state.parsed,
            )
        })
        .collect();
    let nav_items: Vec<_> = shown
        .iter()
        .map(|b| NavItem {
            id: b.id,
            is_builtin: true,
            enabled: settings.is_builtin_enabled(b.id),
            toggleable: !app_io::Settings::is_builtin_locked_disabled(b.id),
        })
        .collect();
    let (list_id, list_focused) = list_focus_state(ui);
    handle_keyboard_nav(ui, state, &nav_items, filter_focused, filter_keys, list_focused, actions);
    if shown.is_empty() {
        ui.label(RichText::new(crate::i18n::tr("ext.no_matches", "No extensions match.")).color(p.dim));
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        state.rows.prepare(ui);
        if !shown.is_empty() {
            ui.label(RichText::new(crate::i18n::tr("ext.builtin", "BUILT-IN")).size(12.0).strong().color(p.faint));
            for b in shown {
                builtin_entry(ui, state, b, settings.is_builtin_enabled(b.id), list_id, actions);
            }
        }
    });
}

fn filter_box(ui: &mut Ui, filter: &mut String, id: egui::Id, hint: &str, p: theme::Palette) {
    let focused = ui.memory(|m| m.has_focus(id));
    let stroke = if focused { p.accent } else { p.line_strong() };
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(7, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Painted magnifying glass icon (zero font-glyph dependencies).
                let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                let center = icon_rect.left_top() + egui::vec2(5.0, 5.0);
                let s = egui::Stroke::new(1.2, p.faint);
                ui.painter().circle_stroke(center, 3.6, s);
                ui.painter()
                    .line_segment([center + egui::vec2(2.6, 2.6), icon_rect.right_bottom() - egui::vec2(0.5, 0.5)], s);
                ui.add(
                    egui::TextEdit::singleline(filter)
                        .id(id)
                        .frame(egui::Frame::NONE)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                );
            });
        });
}

fn scope_chip(ui: &mut Ui, current: &mut Scope, value: Scope, label: &str, p: theme::Palette) {
    let active = *current == value;
    let fill = if active { p.accent.gamma_multiply(0.16) } else { egui::Color32::TRANSPARENT };
    let stroke = if active { egui::Stroke::new(1.0, p.accent.gamma_multiply(0.45)) } else { egui::Stroke::NONE };
    let text = if active {
        RichText::new(label).small().strong().color(p.accent_text)
    } else {
        RichText::new(label).small().color(p.dim)
    };
    if ui.add(egui::Button::new(text).fill(fill).stroke(stroke).corner_radius(3)).clicked() {
        *current = value;
    }
}

fn compact_button(ui: &mut Ui, label: &str, p: theme::Palette) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(p.fg))
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line_strong()))
            .corner_radius(3)
            .min_size(egui::vec2(54.0, 24.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn locked_button(ui: &mut Ui, p: theme::Palette) -> egui::Response {
    ui.add_enabled(
        false,
        egui::Button::new(RichText::new("Locked").size(12.0).color(p.faint))
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(3)
            .min_size(egui::vec2(54.0, 24.0)),
    )
    .on_disabled_hover_text("Disabled and locked; cannot be enabled by users.")
}

fn builtin_entry(
    ui: &mut Ui,
    state: &mut ExtPanelState,
    b: &crate::builtins::BuiltinExt,
    enabled: bool,
    list_id: egui::Id,
    actions: &mut Actions,
) {
    let p = theme::palette(ui);
    let selected = state.selected.as_deref() == Some(b.id) || state.expanded.as_deref() == Some(b.id);
    let kind_label = if !b.format_ids.is_empty() { "format" } else { "tool" };
    let row_id = ui.make_persistent_id(("ext_builtin_row", b.id));
    let height_key = row_id.with(enabled);
    if !selected && state.rows.skip(ui, height_key) {
        return;
    }
    let row_hovered =
        !selected && ui.ctx().data(|d| d.get_temp::<egui::Rect>(row_id)).is_some_and(|r| ui.rect_contains_pointer(r));
    let mut button_clicked = false;
    let resp = ui
        .scope_builder(egui::UiBuilder::new().id_salt(("ext_builtin_row", b.id)).sense(egui::Sense::click()), |ui| {
            let fill = if selected {
                p.accent.gamma_multiply(0.12)
            } else if row_hovered {
                p.row
            } else {
                egui::Color32::TRANSPARENT
            };
            egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(8, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (ib, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::empty());
                    ui.painter().rect_filled(ib, 3.0, p.bg);
                    ui.painter().rect_stroke(
                        ib,
                        3.0,
                        egui::Stroke::new(1.0, p.line_strong()),
                        egui::StrokeKind::Inside,
                    );
                    super::ext_details::paint_bold_centered(
                        ui.painter(),
                        ib.center(),
                        b.badge,
                        egui::FontId::monospace(11.0),
                        if enabled { p.accent_text } else { p.fg },
                    );
                    ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                        if app_io::Settings::is_builtin_locked_disabled(b.id) {
                            locked_button(ui, p);
                        } else {
                            let label = if enabled { "Disable" } else { "Enable" };
                            if compact_button(ui, label, p).clicked() {
                                actions.push(Action::SetBuiltinEnabled(b.id.to_owned(), !enabled));
                                button_clicked = true;
                            }
                        }
                        ui.add_space(6.0);
                        ui.with_layout(egui::Layout::top_down(crate::i18n::leading()), |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                super::ext_details::bold_label_truncated(ui, b.name, 13.0, p.fg, ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("· {kind_label} · 0 perms")).size(12.0).color(p.faint),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                            });
                            ui.add(
                                egui::Label::new(RichText::new(b.description).size(12.0).color(p.dim))
                                    .selectable(false)
                                    .truncate(),
                            );
                        });
                    });
                });
            });
        })
        .response
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = resp.rect;
    state.rows.measured.insert(height_key, r.height());
    ui.ctx().data_mut(|d| d.insert_temp(row_id, r));
    if state.scroll_to_selected && state.selected.as_deref() == Some(b.id) {
        resp.scroll_to_me(None);
        state.scroll_to_selected = false;
    }
    ui.painter().line_segment(
        [egui::pos2(r.left() + 8.0, r.bottom()), egui::pos2(r.right() - 8.0, r.bottom())],
        egui::Stroke::new(1.0, p.line.gamma_multiply(0.55)),
    );
    if selected {
        let bar_x = if crate::i18n::is_rtl() { r.right() - 1.0 } else { r.left() + 1.0 };
        ui.painter().line_segment(
            [egui::pos2(bar_x, r.top() + 1.0), egui::pos2(bar_x, r.bottom() - 1.0)],
            egui::Stroke::new(2.0, p.accent),
        );
    }
    if !button_clicked && resp.clicked() {
        ui.memory_mut(|m| m.request_focus(list_id));
        state.selected = Some(b.id.to_owned());
        state.expanded = Some(b.id.to_owned());
        actions.push(Action::OpenExtDetails(b.id.to_owned()));
    }
}

fn status_pill(ui: &mut Ui, label: &str, color: egui::Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.15))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(label).size(11.0).strong().color(color)).extend());
        });
}

fn pill(ui: &mut Ui, label: &str, color: egui::Color32, p: theme::Palette) {
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(5, 0))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(label).size(11.0).color(color)).extend());
        });
}

#[cfg(feature = "plugins")]
pub(crate) fn status_line(
    view: &extensions::ExtensionView,
    dim: Color32,
    error: Color32,
    ok: Color32,
) -> (Color32, String) {
    use extensions::Origin;
    let badge = match view.origin {
        Origin::Development => " · DEV",
        Origin::System => " · managed",
        Origin::Installed => "",
        Origin::Builtin => " · built in",
    };
    let badge = if view.data_only { format!("{badge} · data only") } else { badge.to_owned() };
    match &view.status {
        None if view.origin == Origin::Builtin && view.enabled => (ok, format!("on{badge}")),
        None => (dim, format!("off{badge}")),
        Some(s) if s.failure.is_some() => (error, format!("failed{badge}")),
        Some(_) if view.data_only => (ok, format!("on{badge}")),
        Some(s) if s.loaded => (ok, format!("active{badge}")),
        Some(_) => (dim, format!("idle{badge}")),
    }
}

#[cfg(feature = "plugins")]
fn monogram(name: &str) -> String {
    let mut words = name.split_whitespace();
    let chars: String = if let (Some(first), Some(second)) = (words.next(), words.next()) {
        first.chars().take(1).chain(second.chars().take(1)).collect()
    } else {
        name.chars().take(2).collect()
    };
    chars.to_uppercase()
}

#[cfg(feature = "plugins")]
fn entry(
    ui: &mut Ui,
    state: &mut ExtPanelState,
    view: &extensions::ExtensionView,
    list_id: egui::Id,
    actions: &mut Actions,
) {
    let p = theme::palette(ui);
    let selected =
        state.selected.as_deref() == Some(view.id.as_str()) || state.expanded.as_deref() == Some(view.id.as_str());
    let row_id = ui.make_persistent_id(("ext_row", &view.id));
    let height_key = row_id.with(state.confirm_uninstall.as_deref() == Some(view.id.as_str()));
    if !selected && state.rows.skip(ui, height_key) {
        return;
    }
    let (color, status) = status_line(view, p.dim, p.danger(), p.ok());
    let row_hovered =
        !selected && ui.ctx().data(|d| d.get_temp::<egui::Rect>(row_id)).is_some_and(|r| ui.rect_contains_pointer(r));
    let fill = if selected {
        p.accent.gamma_multiply(0.12)
    } else if row_hovered {
        p.row
    } else {
        Color32::TRANSPARENT
    };
    let is_dev = view.origin == extensions::Origin::Development;
    let removable = view.origin == extensions::Origin::Installed;
    let mut button_clicked = false;
    let resp = ui
        .scope_builder(egui::UiBuilder::new().id_salt(("ext_row", &view.id)).sense(egui::Sense::click()), |ui| {
            egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(8, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    // 32x32 framed extension icon box (matches BUILT-IN badge boxes).
                    let (ib, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::empty());
                    ui.painter().rect_filled(ib, 3.0, p.bg);
                    ui.painter().rect_stroke(
                        ib,
                        3.0,
                        egui::Stroke::new(1.0, p.line_strong()),
                        egui::StrokeKind::Inside,
                    );
                    let ic = if view.status.as_ref().is_some_and(|s| s.failure.is_some()) {
                        p.danger()
                    } else if view.enabled {
                        p.accent_text
                    } else {
                        p.fg
                    };
                    super::ext_details::paint_bold_centered(
                        ui.painter(),
                        ib.center(),
                        &monogram(&view.name),
                        egui::FontId::monospace(11.0),
                        ic,
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if removable || view.origin == extensions::Origin::Builtin {
                                    let toggle_label = if view.enabled { "Disable" } else { "Enable" };
                                    if compact_button(ui, toggle_label, p).clicked() {
                                        state.confirm_uninstall = None;
                                        actions
                                            .push(Action::Ext(ExtAction::SetEnabled(view.id.clone(), !view.enabled)));
                                        button_clicked = true;
                                    }
                                }
                                ui.with_layout(crate::i18n::horizontal(egui::Align::Center), |ui| {
                                    let max_w = ui.available_width();
                                    super::ext_details::bold_label_truncated(ui, &view.name, 13.0, p.fg, max_w);
                                });
                            });
                        });
                        if !view.description.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(&view.description).small().color(p.dim))
                                    .selectable(false)
                                    .truncate(),
                            );
                        }
                        ui.horizontal_wrapped(|ui| {
                            status_pill(ui, &status, color);
                            ui.label(RichText::new(&view.version).monospace().size(12.0).color(p.faint));
                            if view.data_only {
                                pill(ui, "pack", p.dim, p);
                            } else if view.origin == extensions::Origin::Builtin {
                                pill(ui, "sandboxed", p.dim, p);
                            } else if view.permissions.is_empty() {
                                pill(ui, "0 perms", p.faint, p);
                            } else {
                                for perm in view.permissions.iter().take(4) {
                                    let (label, pc) = match perm.as_str() {
                                        "document:read" => ("read", p.dim),
                                        "document:replace" => ("edit", p.dim),
                                        "internet" => ("internet", p.warn()),
                                        other => (other, p.dim),
                                    };
                                    pill(ui, label, pc, p);
                                }
                            }
                            if matches!(view.origin, extensions::Origin::Installed | extensions::Origin::System) {
                                match (&view.signer, view.trusted) {
                                    (Some(_), true) => pill(ui, "trusted", p.ok(), p),
                                    (Some(_), false) => pill(ui, "unknown key", p.warn(), p),
                                    (None, _) => pill(ui, "unsigned", p.faint, p),
                                }
                            }
                        });
                        if removable {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let confirming = state.confirm_uninstall.as_deref() == Some(view.id.as_str());
                                if confirming {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Confirm").small().color(p.danger()))
                                                .stroke(egui::Stroke::new(1.0, p.danger())),
                                        )
                                        .clicked()
                                    {
                                        state.confirm_uninstall = None;
                                        actions.push(Action::Ext(ExtAction::Uninstall(view.id.clone())));
                                        button_clicked = true;
                                    }
                                    if ui.small_button("×").on_hover_text("Cancel uninstall").clicked() {
                                        state.confirm_uninstall = None;
                                        button_clicked = true;
                                    }
                                } else if ui
                                    .add(
                                        egui::Button::new(RichText::new("Uninstall").small().color(p.dim)).frame(false),
                                    )
                                    .clicked()
                                {
                                    state.confirm_uninstall = Some(view.id.clone());
                                    button_clicked = true;
                                }
                            });
                        }
                        if let Some(failure) = view.status.as_ref().and_then(|s| s.failure.as_ref()) {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(failure).small().color(p.danger()));
                                if ui.small_button("Re-enable").clicked() {
                                    actions.push(Action::Ext(ExtAction::Reenable(view.id.clone())));
                                    button_clicked = true;
                                }
                            });
                        }
                    });
                });
            });
        })
        .response
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = resp.rect;
    state.rows.measured.insert(height_key, r.height());
    ui.ctx().data_mut(|d| d.insert_temp(row_id, r));
    if state.scroll_to_selected && state.selected.as_deref() == Some(view.id.as_str()) {
        resp.scroll_to_me(None);
        state.scroll_to_selected = false;
    }
    ui.painter().line_segment(
        [egui::pos2(r.left() + 8.0, r.bottom()), egui::pos2(r.right() - 8.0, r.bottom())],
        egui::Stroke::new(1.0, p.line.gamma_multiply(0.55)),
    );
    if selected || is_dev {
        let bar = if selected { p.accent } else { p.info() };
        let bar_x = if crate::i18n::is_rtl() { r.right() - 1.0 } else { r.left() + 1.0 };
        ui.painter().line_segment(
            [egui::pos2(bar_x, r.top() + 2.0), egui::pos2(bar_x, r.bottom() - 2.0)],
            egui::Stroke::new(2.0, bar),
        );
    }
    if !button_clicked && resp.clicked() {
        ui.memory_mut(|m| m.request_focus(list_id));
        state.selected = Some(view.id.clone());
        state.expanded = Some(view.id.clone());
        actions.push(Action::OpenExtDetails(view.id.clone()));
    }
}

#[cfg(feature = "plugins")]
pub(crate) fn show_ext_settings(
    ui: &mut Ui,
    state: &mut ExtPanelState,
    view: &extensions::ExtensionView,
    actions: &mut Actions,
    first_row: bool,
) {
    use extensions::settings::SettingKind;
    use serde_json::Value;
    let p = theme::palette(ui);
    for (idx, (spec, value)) in view.settings.iter().enumerate() {
        if !first_row || idx > 0 {
            ui.add_space(10.0);
            super::ext_details::paint_divider(ui, p.line);
            ui.add_space(10.0);
        }
        let set = |v: Value| Action::Ext(ExtAction::SetSetting(view.id.clone(), spec.id.clone(), v));
        let is_modified = value != &spec.default;
        super::ext_details::setting_row(ui, &spec.title, "", |ui| {
            if is_modified
                && ui
                    .add(egui::Button::new(RichText::new("Reset").small().color(p.dim)).frame(false))
                    .on_hover_text("Reset to default value")
                    .clicked()
            {
                state.editing.remove(&(view.id.clone(), spec.id.clone()));
                actions.push(set(spec.default.clone()));
            }
            match spec.kind {
                SettingKind::Bool => {
                    let mut on = value.as_bool().unwrap_or(false);
                    if crate::window::settings::toggle(ui, &mut on).changed() {
                        actions.push(set(Value::Bool(on)));
                    }
                }
                SettingKind::Int => {
                    let mut n = value.as_i64().unwrap_or(0);
                    let min = spec.min.unwrap_or(i64::from(i32::MIN));
                    let max = spec.max.unwrap_or(i64::from(i32::MAX));
                    if super::ext_details::int_stepper(ui, &mut n, min, max, p) {
                        actions.push(set(Value::from(n)));
                    }
                }
                SettingKind::Enum => {
                    let current = value.as_str().unwrap_or("").to_owned();
                    egui::ComboBox::from_id_salt((&view.id, &spec.id)).selected_text(&current).show_ui(ui, |ui| {
                        for option in spec.values.iter().flatten() {
                            if ui.selectable_label(*option == current, option).clicked() && *option != current {
                                actions.push(set(Value::String(option.clone())));
                            }
                        }
                    });
                }
                SettingKind::String => {
                    let key = (view.id.clone(), spec.id.clone());
                    let text =
                        state.editing.entry(key.clone()).or_insert_with(|| value.as_str().unwrap_or("").to_owned());
                    let response = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
                    if response.lost_focus() {
                        let committed = state.editing.remove(&key).unwrap_or_default();
                        if Some(committed.as_str()) != value.as_str() {
                            actions.push(set(Value::String(committed)));
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    #[test]
    fn clipped_rows_keep_their_height_and_participate_in_tab_navigation() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut rows = RowHeights::default();
            rows.prepare(ui);
            let id = ui.make_persistent_id("row");
            rows.measured.insert(id, 42.);
            let top = ui.cursor().top();
            ui.set_clip_rect(egui::Rect::from_min_size(egui::pos2(0., top + 100.), egui::vec2(300., 100.)));
            assert!(rows.skip(ui, id));
            assert!((ui.cursor().top() - top - 42. - ui.spacing().item_spacing.y).abs() < 0.1);
            rows.tabbing = true;
            assert!(!rows.skip(ui, id));
        });
        out.textures_delta.clear();
    }

    #[test]
    fn chips_and_text_narrow_the_list() {
        // (name, id, kind, enabled, has_issue)
        let ext = ("Task Lists", "drin-examples.tasks", ExtKind::Wasm, true, false);
        let bad = ("INI pilot", "drin-examples.ini-pilot", ExtKind::Wasm, true, true);
        let pack = ("Paper Theme", "acme.paper", ExtKind::Pack, true, false);
        let bi = ("Markdown", "drin.markdown", ExtKind::Builtin, false, false);
        let k = |e: (&str, &str, ExtKind, bool, bool), scope, text| keep(e.0, e.1, e.2, e.3, e.4, scope, text);
        for e in [ext, bad, pack, bi] {
            assert!(k(e, Scope::All, ""));
        }
        assert!(k(ext, Scope::Enabled, "") && k(bad, Scope::Enabled, "") && !k(bi, Scope::Enabled, ""));
        assert!(k(bi, Scope::Builtin, "") && !k(ext, Scope::Builtin, ""));
        assert!(k(ext, Scope::Wasm, "") && !k(pack, Scope::Wasm, "") && !k(bi, Scope::Wasm, ""));
        assert!(k(pack, Scope::Pack, "") && !k(ext, Scope::Pack, ""));
        assert!(!k(ext, Scope::Issues, "") && k(bad, Scope::Issues, "") && !k(bi, Scope::Issues, ""));
        assert!(k(ext, Scope::All, "TASK") && !k(bad, Scope::All, "task"), "case-insensitive on the name");
        assert!(k(bi, Scope::All, "drin.mark"), "also matches the id");
        assert!(k(bi, Scope::All, "  @builtin mark "), "@builtin prefix filters built-ins cleanly");
        assert!(k(ext, Scope::All, "@wasm @enabled task") && !k(bi, Scope::All, "@wasm"));
        assert!(k(pack, Scope::All, "@pack paper") && !k(ext, Scope::All, "@pack"));
    }

    #[test]
    fn keyboard_nav_does_not_hijack_keys_when_editor_or_other_widget_has_focus() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let settings = app_io::Settings::default();
        let mut state = ExtPanelState { selected: Some(crate::builtins::ALL[0].id.to_owned()), ..Default::default() };
        let mut editor_text = String::from("hello");
        let editor_id = egui::Id::unique("mock-editor");

        // Frame 1: render mock editor and extensions panel; focus the editor.
        let mut actions = Actions::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                focused: true,
                ..Default::default()
            },
            |ui| {
                let ed = ui.add(egui::TextEdit::singleline(&mut editor_text).id(editor_id));
                ed.request_focus();
                show(ui, &mut state, &settings, &mut actions);
            },
        );
        out.textures_delta.clear();
        assert!(ctx.memory(|m| m.has_focus(editor_id)));

        // Frame 2: send Space, Enter, ArrowDown, ArrowUp while editor holds focus.
        let key_press = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        actions.clear();
        let initial_sel = state.selected.clone();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                focused: true,
                events: vec![
                    key_press(egui::Key::ArrowDown),
                    key_press(egui::Key::ArrowUp),
                    key_press(egui::Key::Enter),
                    key_press(egui::Key::Space),
                ],
                ..Default::default()
            },
            |ui| {
                ui.add(egui::TextEdit::singleline(&mut editor_text).id(editor_id));
                show(ui, &mut state, &settings, &mut actions);
            },
        );
        out.textures_delta.clear();
        assert_eq!(state.selected, initial_sel, "editor keys must not change extensions selection");
        assert!(actions.is_empty(), "editor keys must not trigger extension actions: {actions:?}");
    }

    #[test]
    fn clicking_enable_disable_button_toggles_builtin_without_row_stealing_click() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let settings = app_io::Settings::default();
        let mut state = ExtPanelState::default();
        let mut actions = Actions::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 600.0));

        // Frame 1: lay out the sidebar and locate the first Enable/Disable button center.
        let mut out =
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show(ui, &mut state, &settings, &mut actions));
            });
        fn find_button(shape: &egui::epaint::Shape) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(t) if matches!(t.galley.text(), "Enable" | "Disable") => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(find_button),
                _ => None,
            }
        }
        let pos = out.shapes.iter().find_map(|s| find_button(&s.shape)).expect("Enable/Disable button");
        out.textures_delta.clear();

        // Frame 2: hover + press on the button, Frame 3: release.
        for events in [
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            actions.clear();
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), focused: true, events, ..Default::default() },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| show(ui, &mut state, &settings, &mut actions));
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            actions.iter().any(|a| matches!(a, Action::SetBuiltinEnabled(_, _))),
            "expected SetBuiltinEnabled from clicking row button, got {actions:?}"
        );
        assert!(
            !actions.iter().any(|a| matches!(a, Action::OpenExtDetails(_))),
            "clicking Enable/Disable must not also open details: {actions:?}"
        );

        // Clicking the description area of the row (far from icon & name) must open details.
        let mut out =
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show(ui, &mut state, &settings, &mut actions));
            });
        fn find_desc(shape: &egui::epaint::Shape) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text().starts_with("JSON formatting") => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(find_desc),
                _ => None,
            }
        }
        let desc_pos = out.shapes.iter().find_map(|s| find_desc(&s.shape)).expect("row description text");
        out.textures_delta.clear();
        for events in [
            vec![
                egui::Event::PointerMoved(desc_pos),
                egui::Event::PointerButton {
                    pos: desc_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerButton {
                pos: desc_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            actions.clear();
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), focused: true, events, ..Default::default() },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| show(ui, &mut state, &settings, &mut actions));
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            actions.iter().any(|a| matches!(a, Action::OpenExtDetails(id) if id == "drin.json")),
            "clicking row description must open extension details, got {actions:?}"
        );
        assert!(
            crate::builtins::ALL.iter().all(|b| !b.changelog.is_empty()),
            "every built-in extension must declare a changelog"
        );
    }

    #[cfg(all(not(target_os = "android"), feature = "agent"))]
    #[test]
    fn locked_builtin_shows_locked_and_cannot_be_toggled_by_keyboard() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let settings = app_io::Settings::default();
        let mut state =
            ExtPanelState { filter: "drin.agent".into(), selected: Some("drin.agent".into()), ..Default::default() };
        let mut actions = Actions::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 600.0));

        let mut out =
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), focused: true, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show(ui, &mut state, &settings, &mut actions));
            });
        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for s in &out.shapes {
            collect_texts(&s.shape, &mut texts);
        }
        out.textures_delta.clear();
        assert!(texts.iter().any(|t| t == "Locked"), "locked built-in must show Locked badge: {texts:?}");
        assert!(
            !texts.iter().any(|t| matches!(t.as_str(), "Enable" | "Disable")),
            "locked built-in must not render an Enable/Disable button: {texts:?}"
        );

        // Pressing Space while focused on the list must not emit SetBuiltinEnabled for a locked built-in.
        let space = egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        actions.clear();
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), focused: true, events: vec![space], ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| show(ui, &mut state, &settings, &mut actions));
            },
        );
        out.textures_delta.clear();
        assert!(
            !actions.iter().any(|a| matches!(a, Action::SetBuiltinEnabled(id, _) if id == "drin.agent")),
            "Space must not toggle a locked built-in: {actions:?}"
        );
    }
}
