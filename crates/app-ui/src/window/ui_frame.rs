//! Per-frame drawing and input handling for a window.

use super::{EditorWindow, Prompt, POLL_FOCUSED, POLL_UNFOCUSED};
use crate::{
    actions::{Action, Actions},
    commands::Command,
    editor_view::{self, EditorOptions},
    panels::{banner, find_bar, menubar, palette, statusbar, tabs_bar, welcome},
    preview,
    shared::Shared,
};
use egui::{Context, Panel, Ui, ViewportCommand};
use std::time::Instant;

impl EditorWindow {
    /// Draws the static Ctrl+Tab MRU switcher overlay while active and commits on Ctrl release or Enter.
    fn show_mru_picker(&mut self, ctx: &Context, actions: &mut Actions) {
        let Some(sel) = self.mru_picker else { return };
        if self.tabs.len() < 2 {
            self.mru_picker = None;
            return;
        }
        let order = self.mru_ordered_indices();
        let sel = sel.min(order.len().saturating_sub(1));
        let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc {
            self.mru_picker = None;
            return;
        }
        let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let mod_held = ctx.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
        let mut commit: Option<usize> = if enter || !mod_held { Some(order[sel]) } else { None };
        if commit.is_none() {
            let p = crate::theme::palette_for(ctx.global_style().visuals.dark_mode);
            egui::Area::new(egui::Id::unique("mru-tab-picker"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::CENTER_TOP, [0.0, 72.0])
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0, p.line))
                        .corner_radius(3)
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_min_width(260.0);
                            ui.set_max_width(420.0);
                            for (row_idx, &tab_idx) in order.iter().enumerate() {
                                let tab = &self.tabs[tab_idx];
                                let title = if tab.is_dirty() { format!("* {}", tab.title()) } else { tab.title() };
                                let is_sel = row_idx == sel;
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width().max(240.0), 24.0),
                                    egui::Sense::click(),
                                );
                                if is_sel {
                                    ui.painter().rect_filled(rect, 3.0, p.row_active());
                                    ui.painter().rect_filled(
                                        egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
                                        0.0,
                                        p.accent,
                                    );
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(rect, 3.0, p.row);
                                }
                                ui.painter().text(
                                    egui::pos2(rect.left() + 10.0, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    title,
                                    egui::FontId::proportional(13.0),
                                    if is_sel { p.fg } else { p.dim },
                                );
                                if resp.clicked() {
                                    commit = Some(tab_idx);
                                }
                            }
                        });
                });
        }
        if let Some(target_idx) = commit {
            self.mru_picker = None;
            actions.push(Action::Activate(target_idx));
        }
    }

    /// Returns extension outline rows when available, falling back to the cached built-in outline.
    pub(super) fn effective_outline(&mut self) -> std::sync::Arc<Vec<crate::panels::outline::OutlineRow>> {
        if let Some(outline) = self.ext_outline_snapshot() {
            return outline;
        }
        if self.page.is_some() {
            return Default::default();
        }
        self.tabs[self.active].builtin_outline()
    }

    /// Draws the whole window; call once per frame from the window's viewport.
    pub fn ui(&mut self, ui: &mut Ui, sh: &mut Shared) {
        let ctx = ui.ctx().clone();
        crate::theme::install_fonts(&ctx);
        self.open_jobs.context = Some(ctx.clone());
        self.poll_save(sh);
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        self.advance_git_save(sh);
        self.poll_transform(sh);
        self.poll_export(sh.other_document_bytes);
        self.poll_open_jobs(sh);
        #[cfg(feature = "plugins")]
        {
            self.ext.insight.need_status = !self.focus && sh.settings.show_status_bar;
            self.ext.insight.need_outline = !self.focus
                && ((sh.settings.show_breadcrumbs && self.page.is_none())
                    || self.palette.open
                    || self.is_dock_view_visible("outline", sh.settings));
        }
        self.ext_frame(&ctx, sh);
        self.handle_close_request(&ctx, sh);

        self.poll_disk(&ctx);
        self.track_geometry(&ctx);
        self.touch_mru();
        #[cfg(all(not(target_os = "android"), feature = "agent"))]
        self.poll_agent(&ctx, sh);

        if self.tabs.iter_mut().fold(false, |any, t| t.ensure_format_available() | any) {
            self.toast(crate::i18n::tr(
                "ui.ext_format_disabled",
                "An extension format was turned off; affected tabs use automatic detection again.",
            ));
        }
        for uid in self.closed_uids.drain(..) {
            crate::editor_view::forget_widget_state(&ctx, uid);
            crate::preview::forget_tab(&ctx, uid);
            crate::doc_view::forget_tab(&ctx, uid);
        }
        let mut actions = Actions::new();
        self.collect_shortcuts(&ctx, sh, &mut actions);
        let find_bar_area = self.draw_panels(ui, sh, &mut actions);
        let file_ext = self.tab().path().and_then(|p| p.extension()).and_then(|e| e.to_str()).map(str::to_owned);
        let overlay_open = self.has_modal_overlay();
        let open_tabs: Vec<(String, usize)> = if self.palette.needs_tabs() {
            self.tabs.iter().enumerate().map(|(i, t)| (t.title(), i)).collect()
        } else {
            Vec::new()
        };
        let palette_outline = self.palette.needs_symbols().then(|| self.effective_outline());
        palette::show(
            &ctx,
            &mut self.palette,
            file_ext.as_deref(),
            Some(sh.settings),
            &open_tabs,
            palette_outline.as_deref().map_or(&[], Vec::as_slice),
            &mut actions,
        );
        if let Some(cmd) = self.palette.take_pending_rebind() {
            actions.push(Action::EditShortcut(cmd));
        }
        self.show_prompt(&ctx, sh);
        self.show_dialog(&ctx, sh);
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        self.show_git_worktree_change(&ctx, sh);
        self.show_compare(&ctx, !overlay_open, sh.other_document_bytes);
        self.show_mru_picker(&ctx, &mut actions);
        if let Some(editor_area) = find_bar_area {
            // Drawn after modals, palette, dialogs and compare so Esc closes the topmost overlay first.
            find_bar::show_floating_with_escape(&ctx, editor_area, &mut self.find, !overlay_open, &mut actions);
            #[cfg(all(not(target_os = "android"), feature = "agent"))]
            if self.agent.panel.inline.open && crate::builtins::agent_enabled(sh.settings) {
                let mut inline_actions = Vec::new();
                crate::panels::agent::inline_prompt::show(
                    &ctx,
                    &mut self.agent.panel.inline,
                    editor_area,
                    &mut inline_actions,
                );
                if !inline_actions.is_empty() {
                    self.handle_agent_actions(&ctx, inline_actions, sh);
                }
            }
        }
        self.tick_viewer(&ctx);
        self.apply_all(actions, sh);
        self.poll_open_jobs(sh);
        // A tab in the background (or an active tab hidden behind Preview / a PageTab) keeps nothing laid out;
        // it is rebuilt on demand when the editor becomes visible again.
        let preview_page = self.is_preview_page(&ctx);
        let active_editor_visible = self.page.is_none() && !preview_page;
        let split_tab = self.visible_split_tab(&ctx);
        let visible = (
            self.tab().uid,
            split_tab.and_then(|i| self.tabs.get(i)).map(|t| t.uid),
            self.page.is_some(),
            preview_page,
            self.tabs.len(),
        );
        let visibility_changed = self.cache_visibility.replace(visible) != Some(visible);
        let mut freed_bytes = 0usize;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let drop_layout = if i == self.active { !active_editor_visible } else { Some(i) != split_tab };
            // Only the foreground tab polls preview jobs. A split editor keeps
            // its text layout, but it must release any queued model and lease.
            let drop_preview =
                (i != self.active || self.page.is_some()) && (visibility_changed || tab.has_preview_cache());
            if !drop_layout && !drop_preview {
                continue;
            }
            let dropped_preview = drop_preview && tab.has_preview_cache();
            if drop_preview {
                tab.release_preview();
                preview::release_cached_state(&ctx, tab.uid);
                crate::doc_view::release_cached(&ctx, tab.uid);
            }
            let dropped_rows = drop_layout && tab.view.clear_row_cache();
            let dropped_layout = if drop_layout {
                tab.git_head_path = None;
                let layout = tab.layout_cache.take().is_some();
                let diff = tab.diff_cache.take().is_some();
                let head = tab.git_head.take().is_some();
                layout || diff || head
            } else {
                false
            };
            if dropped_preview || dropped_layout {
                freed_bytes = freed_bytes.saturating_add(tab.doc.buffer().len().saturating_mul(160).max(256 * 1024));
            } else if dropped_rows {
                freed_bytes = freed_bytes.saturating_add(256 * 1024);
            }
        }
        if freed_bytes > 0 {
            memtrim::after_work(freed_bytes);
        }
        if self.focus != self.focus_applied {
            self.focus_applied = self.focus;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.focus));
        }
        #[cfg(not(target_os = "android"))]
        self.handle_borderless_window_frame(&ctx, crate::theme::palette(ui));
        self.update_title(&ctx);
    }

    #[cfg(not(target_os = "android"))]
    fn handle_borderless_window_frame(&self, ctx: &Context, p: crate::theme::Palette) {
        if self.focus || self.drag_window {
            return;
        }
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if maximized {
            return;
        }
        let rect = ctx.content_rect();
        if !rect.is_positive() {
            return;
        }
        let fg = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("window-border")));
        fg.rect_stroke(rect, 0.0, egui::Stroke::new(1.0, p.line_strong()), egui::StrokeKind::Inside);

        if ctx.egui_is_using_pointer() || egui::Popup::is_any_open(ctx) {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let Some((dir, icon)) = borderless_resize_hit(rect, pos) else {
            return;
        };
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }
}

#[cfg(not(target_os = "android"))]
fn borderless_resize_hit(rect: egui::Rect, pos: egui::Pos2) -> Option<(egui::ResizeDirection, egui::CursorIcon)> {
    use egui::{CursorIcon, ResizeDirection};
    const MARGIN: f32 = 4.0;
    if !rect.contains(pos) {
        return None;
    }
    let left = pos.x - rect.left() <= MARGIN;
    let right = rect.right() - pos.x <= MARGIN;
    let top = pos.y - rect.top() <= MARGIN;
    let bottom = rect.bottom() - pos.y <= MARGIN;
    match (left, right, top, bottom) {
        (true, false, true, false) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
        (false, true, true, false) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
        (true, false, false, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
        (false, true, false, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
        (true, false, false, false) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
        (false, true, false, false) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
        (false, false, true, false) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
        (false, false, false, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
        _ => None,
    }
}

fn draggable_dock_tab(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    view_id: std::borrow::Cow<'static, str>,
    slot: app_io::settings::DockSlot,
) -> egui::Response {
    let resp = ui.add(egui::Button::selectable(selected, label).sense(egui::Sense::click_and_drag()));
    crate::panels::dock_drop::start_drag(ui, &resp, view_id, slot);
    resp
}

#[allow(clippy::too_many_arguments)]
fn draggable_dock_icon(
    ui: &mut Ui,
    selected: bool,
    view_id: std::borrow::Cow<'static, str>,
    fallback_label: &str,
    slot: app_io::settings::DockSlot,
    ext_has_issue: bool,
    git_changes: Option<usize>,
    problem_count: usize,
) -> egui::Response {
    let p = crate::theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(28.0, 26.0), egui::Sense::click_and_drag());
    crate::panels::dock_drop::start_drag(ui, &resp, view_id.clone(), slot);
    if selected {
        ui.painter().rect_filled(rect, egui::CornerRadius::same(3), p.row_active());
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 4.0, rect.bottom() - 2.0),
            egui::vec2(rect.width() - 8.0, 2.0),
        );
        ui.painter().rect_filled(bar, egui::CornerRadius::ZERO, p.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, egui::CornerRadius::same(3), p.row);
    }
    let badge = crate::panels::activity::view_badge(view_id.as_ref(), ext_has_issue, git_changes, problem_count, p);
    let color = if selected || resp.hovered() { p.fg } else { p.dim };
    let center = if badge.is_some() { rect.center() + egui::vec2(-2.0, -1.0) } else { rect.center() };
    crate::panels::activity::paint_view_icon(ui.painter(), view_id.as_ref(), center, egui::Stroke::new(1.25, color));
    if let Some((text, fill)) = badge {
        crate::panels::activity::paint_badge(ui, rect, &text, fill, p);
    }
    let tip = crate::panels::activity::view_tooltip(ui.ctx(), view_id.as_ref(), fallback_label);
    resp.on_hover_text(tip)
}

impl EditorWindow {
    fn is_dock_view_visible(&self, view_id: &str, settings: &app_io::Settings) -> bool {
        match settings.dock_slot_for(view_id) {
            app_io::settings::DockSlot::Primary => {
                settings.show_sidebar
                    && self.primary_override.as_deref().unwrap_or_else(|| self.side.mode.id()) == view_id
            }
            app_io::settings::DockSlot::Secondary => settings.show_secondary_sidebar && self.secondary_view == view_id,
            app_io::settings::DockSlot::Bottom => {
                (settings.show_bottom_panel || self.ext_log.open) && self.bottom_view == view_id
            }
        }
    }

    #[cfg(feature = "plugins")]
    fn draw_docked_ext_view(
        &mut self,
        ui: &mut Ui,
        view_id: &str,
        view: &extensions::ExtensionViewContribution,
        slot: app_io::settings::DockSlot,
        actions: &mut Actions,
    ) {
        let p = crate::theme::palette(ui);
        ui.vertical(|ui| {
            if slot != app_io::settings::DockSlot::Bottom {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    let title = view.title.to_uppercase();
                    let title_resp = ui.add(
                        egui::Label::new(egui::RichText::new(title).size(10.5).strong().color(p.dim))
                            .sense(egui::Sense::click_and_drag()),
                    );
                    crate::panels::dock_drop::start_drag(
                        ui,
                        &title_resp,
                        std::borrow::Cow::Owned(view_id.to_owned()),
                        slot,
                    );
                    ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                        crate::panels::side::dock_move_menu(
                            ui,
                            std::borrow::Cow::Owned(view_id.to_owned()),
                            slot,
                            actions,
                        );
                    });
                });
                ui.separator();
            }
            self.draw_ext_view(ui, view);
        });
    }

    #[cfg(not(target_os = "android"))]
    fn draw_terminal_view(
        &mut self,
        ui: &mut Ui,
        slot: app_io::settings::DockSlot,
        settings: &app_io::Settings,
        active_file: Option<&std::path::Path>,
        actions: &mut Actions,
        term_actions: &mut Vec<crate::panels::terminal::TerminalAction>,
    ) {
        let p = crate::theme::palette(ui);
        if slot == app_io::settings::DockSlot::Bottom {
            term_actions.extend(self.terminals.show_body(
                ui,
                settings,
                settings.workspace_root.as_deref(),
                active_file,
            ));
            return;
        }
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                let title_resp = ui.add(
                    egui::Label::new(egui::RichText::new("TERMINAL").size(10.5).strong().color(p.dim))
                        .sense(egui::Sense::click_and_drag()),
                );
                crate::panels::dock_drop::start_drag(ui, &title_resp, std::borrow::Cow::Borrowed("terminal"), slot);
                ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                    crate::panels::side::dock_move_menu(ui, std::borrow::Cow::Borrowed("terminal"), slot, actions);
                    self.terminals.show_header_actions(
                        ui,
                        settings,
                        settings.workspace_root.as_deref(),
                        active_file,
                        term_actions,
                    );
                });
            });
            ui.separator();
            term_actions.extend(self.terminals.show_body(
                ui,
                settings,
                settings.workspace_root.as_deref(),
                active_file,
            ));
        });
    }

    #[cfg(all(not(target_os = "android"), feature = "agent"))]
    fn draw_agent_view(
        &mut self,
        ui: &mut Ui,
        slot: app_io::settings::DockSlot,
        settings: &app_io::Settings,
        actions: &mut Actions,
        agent_actions: &mut Vec<crate::panels::agent::AgentUiAction>,
    ) {
        self.ensure_agent_loaded(settings);
        let active_hint = self.active_tab_hint();
        crate::panels::agent::show(
            ui,
            &mut self.agent.panel,
            settings,
            active_hint.as_ref(),
            slot,
            actions,
            agent_actions,
        );
    }

    #[cfg(not(feature = "plugins"))]
    pub(super) fn ext_job_status(&self) -> Option<(String, bool, Option<(usize, usize)>)> {
        None
    }

    #[cfg(not(feature = "plugins"))]
    #[allow(dead_code)]
    pub(super) fn cancel_ext_command(&mut self) {}

    fn git_status_branch(&self) -> Option<(&str, bool)> {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            if crate::ext::runtime().is_some_and(|runtime| runtime.has_git_provider()) {
                self.side.git.branch()
            } else {
                None
            }
        }
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        {
            None
        }
    }

    pub(super) fn has_modal_overlay(&self) -> bool {
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        let git_confirming = self.confirming_git_worktree_change();
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        let git_confirming = false;
        self.prompt.is_some()
            || self.dialog.is_some()
            || self.palette.open
            || self.ext_dialog_open()
            || git_confirming
            || self.quit_prompt
    }

    fn collect_shortcuts(&mut self, ctx: &Context, sh: &Shared, actions: &mut Actions) {
        let settings = &*sh.settings;
        use crate::keybindings::Target;
        self.shortcuts.sync(ctx, settings);
        let recording = self.page == Some(super::Page::Settings) && self.settings_state.shortcuts.recording();
        let modal_overlay = self.has_modal_overlay();
        let terminal_focused = self.terminal_has_focus();
        let blocked =
            recording || modal_overlay || self.viewer_showing() || egui::Popup::is_any_open(ctx) || terminal_focused;
        if !blocked && self.page.is_none() && self.tabs[self.active].snippet_session.is_some() {
            let (esc, shift_tab, tab_key) = ctx.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                    i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
                )
            });
            if esc {
                self.tabs[self.active].snippet_session = None;
            } else if shift_tab {
                self.tabs[self.active].step_snippet_stop(false);
            } else if tab_key {
                self.tabs[self.active].step_snippet_stop(true);
            }
        }
        #[cfg(feature = "plugins")]
        if !blocked
            && self.page.is_none()
            && self.ext.completion.popup.is_none()
            && self.tabs[self.active].native_doc.is_none()
            && self.tabs[self.active].snippet_session.is_none()
            && self.tabs[self.active].extra_carets.is_empty()
            && self.tabs[self.active].caret.is_empty()
            && ctx.input(|i| i.key_pressed(egui::Key::Tab) && i.modifiers == egui::Modifiers::NONE)
        {
            let tab = &self.tabs[self.active];
            let file_ext = tab.path().and_then(|p| p.extension()).and_then(|e| e.to_str()).map(str::to_owned);
            let (word, _) = super::ext_complete::context(tab.doc.buffer(), tab.caret.end);
            if !word.is_empty() {
                let prefix = tab.doc.buffer().slice_string(word.clone());
                let matched_body = crate::ext::runtime().and_then(|rt| {
                    rt.snippets()
                        .iter()
                        .find(|s| s.applies_to(file_ext.as_deref()) && s.prefix == prefix)
                        .map(|s| s.body.clone())
                });
                if let Some(body) = matched_body {
                    ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
                    let limit = self.open_limit(sh);
                    let tab = &mut self.tabs[self.active];
                    tab.set_edit_budget(limit);
                    let original = std::mem::replace(&mut tab.caret, word);
                    if !tab.insert_snippet(&body) {
                        tab.caret = original;
                        self.toast("The snippet does not fit the document memory budget.");
                    }
                }
            }
        }
        if terminal_focused && !recording && !modal_overlay {
            for cmd in [
                Command::ToggleTerminal,
                Command::NewTerminal,
                Command::SplitTerminal,
                Command::ToggleBottomPanel,
                Command::Palette,
                Command::ZoomIn,
                Command::ZoomOut,
                Command::ZoomReset,
            ] {
                if crate::builtins::command_enabled(cmd, settings) {
                    if let Some(sc) = crate::commands::shortcut(cmd) {
                        if ctx.input_mut(|i| i.consume_shortcut(&sc)) {
                            actions.push(Action::Run(cmd));
                        }
                    }
                }
            }
        }
        if !blocked {
            if self.chord_pending {
                let chord_cmd = ctx.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                        return Some(None);
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::W)
                        || i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)
                    {
                        return Some(Some(Action::CloseAllTabs));
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Z)
                        || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)
                    {
                        return Some(Some(Action::Run(Command::ToggleFocus)));
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::S)
                        || i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)
                    {
                        return Some(Some(Action::Run(Command::Settings)));
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::M)
                        || i.consume_key(egui::Modifiers::COMMAND, egui::Key::M)
                    {
                        return Some(Some(Action::Run(Command::ToggleCenteredLayout)));
                    }
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::P)
                        || i.consume_key(egui::Modifiers::COMMAND, egui::Key::P)
                    {
                        return Some(Some(Action::Run(Command::TogglePinTab)));
                    }
                    let any_key = i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. }));
                    if any_key {
                        Some(None)
                    } else {
                        None
                    }
                });
                if let Some(maybe_action) = chord_cmd {
                    self.chord_pending = false;
                    if let Some(act) = maybe_action {
                        actions.push(act);
                    }
                }
            } else if ctx
                .input_mut(|i| i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::K)))
            {
                self.chord_pending = true;
            }
            self.ext_keys(ctx, sh);
            if self.focus
                && !self.find.visible
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.focus = false;
                self.shortcuts.cancel();
            }
        }
        let document_active = self.page.is_none();
        let editing = document_active
            && ctx.memory(|memory| {
                self.tabs.iter().any(|tab| {
                    memory.has_focus(editor_view::widget_id(tab.uid))
                        || memory.has_focus(crate::large_view::widget_id(tab.uid))
                })
            });
        let mut hits = Vec::new();
        self.shortcuts.dispatch(ctx, blocked, editing, document_active, &mut hits);
        if recording && !modal_overlay {
            self.settings_state.shortcuts.capture_input(ctx);
        } else {
            self.settings_state.shortcuts.cancel();
        }
        for target in hits {
            match target {
                Target::Command(command) => actions.push(Action::Run(command)),
                Target::RecentTab => {
                    if self.tabs.len() >= 2 {
                        let reverse = ctx.input(|i| i.modifiers.shift);
                        let len = self.tabs.len();
                        let next = match self.mru_picker {
                            None => {
                                if reverse {
                                    len - 1
                                } else {
                                    1
                                }
                            }
                            Some(cur) => {
                                if reverse {
                                    (cur + len - 1) % len
                                } else {
                                    (cur + 1) % len
                                }
                            }
                        };
                        self.mru_picker = Some(next);
                    }
                }
                Target::Tab(index) => {
                    let index = if index == 8 { self.tabs.len().saturating_sub(1) } else { index };
                    if index < self.tabs.len() {
                        actions.push(Action::Activate(index));
                    }
                }
            }
        }
    }

    fn draw_panels(&mut self, ui: &mut Ui, sh: &mut Shared, actions: &mut Actions) -> Option<egui::Rect> {
        crate::panels::dock_drop::clear_zones(ui.ctx());
        // Switching or opening a document tab leaves any non-document page; the page stays open as its own tab.
        let now = (self.active, self.tabs.len());
        if self.page.is_some() && now != self.page_seen {
            self.page = None;
        }
        let welcome_open = !self.welcome_dismissed && welcome::applies(&self.tabs);
        if self.page == Some(super::Page::Welcome) && !welcome_open {
            self.page = None;
        }
        // Sync programmatic/test mutations of `side.ext.expanded` / `side.ext.log_for` to the details tab and log panel.
        if let Some(id) = &self.side.ext.expanded {
            if self.ext_details.as_deref() != Some(id.as_str()) {
                self.ext_details = Some(id.clone());
                self.page = Some(super::Page::ExtDetails(id.clone()));
            }
        }
        if let Some(id) = &self.side.ext.log_for {
            if !self.ext_log.open {
                self.ext_log.open = true;
                self.ext_log.filter_ext = Some(id.clone());
            }
        }
        if self.page.is_none() {
            self.page_seen = now;
        }
        let p = crate::theme::palette(ui);
        let effective_editor = self.tab().editor_settings(sh.settings);
        let workspace_name =
            sh.settings.workspace_root.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().into_owned());
        let menu = menubar::MenuState {
            settings: sh.settings,
            effective_editor,
            current_format: self.tab().format.id(),
            current_view_mode: preview::available(self.tab()).then_some(self.tab().view_mode),
            search_query: self.palette.query(),
            split_editor: self.split_editor,
            can_go_back: self.can_go_back(),
            can_go_forward: self.can_go_forward(),
            workspace_name: workspace_name.as_deref(),
        };
        // The held document window starts with its tab strip, like a browser tear-off.
        if !self.focus && !self.drag_window {
            let menu_margin = if cfg!(target_os = "android") {
                egui::Margin::symmetric(8, 2)
            } else if crate::i18n::is_rtl() {
                egui::Margin { left: 0, right: 8, top: 0, bottom: 0 }
            } else {
                egui::Margin { left: 8, right: 0, top: 0, bottom: 0 }
            };
            let menu_frame = egui::Frame::new().fill(p.chrome()).inner_margin(menu_margin);
            Panel::top("menubar").frame(menu_frame).show(ui, |ui| {
                menubar::show_bar(ui, &menu, self.focus, actions);
            });
        }
        // Full-width 24px `--chrome` StatusBar across the bottom.
        self.usage_visible =
            !self.focus && sh.settings.show_status_bar && sh.settings.show_resource_usage && ui.input(|i| i.focused);
        if !self.focus && sh.settings.show_status_bar {
            let usage = if sh.settings.show_resource_usage { crate::usage::readout(Instant::now()) } else { None };
            let status_frame = egui::Frame::new().fill(p.chrome()).inner_margin(egui::Margin::symmetric(12, 3));
            let page_status = match self.page {
                Some(super::Page::Welcome) => Some(crate::i18n::tr("status.ready", "Ready")),
                Some(super::Page::Settings) => Some(self.settings_state.save_status.label()),
                Some(super::Page::ExtDetails(_)) => Some(crate::i18n::tr("tabs.page.ext_tip", "Extension details")),
                Some(super::Page::Viewer) => Some(crate::i18n::tr("status.read_only", "Read-only")),
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                Some(super::Page::GitDiff(_)) => Some(crate::i18n::tr("scm.diff_title", "Git diff")),
                None => None,
            };
            let git_branch = self.git_status_branch();
            let mut clear_notifications = false;
            Panel::bottom("status").frame(status_frame).show(ui, |ui| {
                let job = if self.open_jobs.paths().next().is_some() {
                    Some(statusbar::Job {
                        label: crate::i18n::tr("status.loading_files", "Loading files…"),
                        cancel: Some(Action::CancelLoading),
                        progress: self.open_jobs.progress(),
                    })
                } else if self.transform_job.is_some() {
                    Some(statusbar::Job {
                        label: crate::i18n::tr("status.formatting", "Formatting…"),
                        cancel: Some(Action::CancelFormatting),
                        progress: None,
                    })
                } else if self.has_save_pending() {
                    Some(statusbar::Job {
                        label: crate::i18n::tr("status.saving", "Saving…"),
                        cancel: None,
                        progress: None,
                    })
                } else if let Some((label, cancellable, progress)) = self.ext_job_status() {
                    Some(statusbar::Job {
                        label: std::borrow::Cow::Owned(label),
                        cancel: cancellable.then_some(Action::CancelExtCommand),
                        progress,
                    })
                } else {
                    None
                };
                let chord_hint = self.chord_pending.then_some(if cfg!(target_os = "macos") {
                    "(⌘K) was pressed. Waiting for second key (W, Z, S, M, P)…"
                } else {
                    "(Ctrl+K) was pressed. Waiting for second key (W, Z, S, M, P)…"
                });
                statusbar::show_extended(
                    ui,
                    &self.tabs[self.active],
                    job,
                    usage,
                    self.ext_status(),
                    sh.settings.font_size,
                    self.window_pos,
                    workspace_name.as_deref(),
                    page_status.as_deref(),
                    git_branch,
                    Some(statusbar::StatusExtras {
                        notifications: &self.notifications,
                        chord_hint,
                        clear_notifications: &mut clear_notifications,
                        indentation: Some((
                            effective_editor.indentation.unwrap_or_default(),
                            effective_editor.tab_width.unwrap_or(app_io::editor_settings::DEFAULT_TAB_WIDTH),
                        )),
                        problems: self.collect_problems().len(),
                    }),
                    actions,
                );
            });
            if clear_notifications {
                self.notifications.clear();
            }
        }
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        let git_available = crate::ext::runtime().is_some_and(|runtime| runtime.has_git_provider());
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        let git_available = false;
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        let git_changes = git_available.then(|| self.side.git.change_count());
        #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
        let git_changes = None;
        if !git_available && self.side.mode == crate::panels::side::SideMode::SourceControl {
            self.side.mode = crate::panels::side::SideMode::Files;
        }
        let term_enabled = crate::builtins::terminal_enabled(sh.settings);
        let agent_enabled = crate::builtins::agent_enabled(sh.settings);
        #[cfg(feature = "plugins")]
        let ext_views = crate::ext::views();
        #[cfg(feature = "plugins")]
        let mut visible_ext_handles: Vec<u32> = Vec::new();
        let all_dock_candidates: Vec<(
            std::borrow::Cow<'static, str>,
            std::borrow::Cow<'static, str>,
            app_io::settings::DockSlot,
        )> = {
            #[cfg_attr(not(feature = "plugins"), allow(unused_mut))]
            let mut list: Vec<_> = crate::panels::side::ALL_DOCK_VIEWS
                .iter()
                .filter(|(id, _)| {
                    (*id != "terminal" || term_enabled)
                        && (*id != "agent" || agent_enabled)
                        && (*id != "source-control" || git_available)
                })
                .map(|&(id, label)| {
                    let def = match id {
                        "problems" | "output" | "terminal" => app_io::settings::DockSlot::Bottom,
                        "agent" => app_io::settings::DockSlot::Secondary,
                        _ => app_io::settings::DockSlot::Primary,
                    };
                    (std::borrow::Cow::Borrowed(id), std::borrow::Cow::Borrowed(label), def)
                })
                .collect();
            #[cfg(feature = "plugins")]
            for v in ext_views.iter() {
                let def = match v.default_slot {
                    extensions::manifest::ViewSlot::Primary => app_io::settings::DockSlot::Primary,
                    extensions::manifest::ViewSlot::Secondary => app_io::settings::DockSlot::Secondary,
                    extensions::manifest::ViewSlot::Bottom => app_io::settings::DockSlot::Bottom,
                };
                list.push((
                    std::borrow::Cow::Owned(super::ext_views::dock_id(v)),
                    std::borrow::Cow::Owned(v.title.clone()),
                    def,
                ));
            }
            list
        };
        let primary_views = sh.settings.ordered_cow_views_in(app_io::settings::DockSlot::Primary, &all_dock_candidates);
        let primary_view: Option<std::borrow::Cow<'static, str>> = self
            .primary_override
            .as_ref()
            .filter(|v| primary_views.iter().any(|(id, _)| id.as_ref() == v.as_ref()))
            .cloned()
            .or_else(|| {
                let cur = self.side.mode.id();
                primary_views.iter().any(|(id, _)| id.as_ref() == cur).then_some(std::borrow::Cow::Borrowed(cur))
            })
            .or_else(|| primary_views.first().map(|(id, _)| id.clone()));
        let problems = if sh.settings.show_sidebar
            || sh.settings.show_secondary_sidebar
            || sh.settings.show_bottom_panel
            || sh.settings.show_activity_bar
        {
            self.collect_problems()
        } else {
            Vec::new()
        };
        // Independent 44px `--chrome` ActivityBar rail, outside Focus mode when enabled.
        let primary_on_right = sh.settings.sidebar_side == app_io::settings::SidebarSide::Right;
        if !self.focus && sh.settings.show_activity_bar {
            let rail_frame = egui::Frame::new().fill(p.chrome());
            let active_primary = sh.settings.show_sidebar.then_some(primary_view.as_deref()).flatten();
            let settings_active = self.page == Some(super::Page::Settings);
            let ext_has_issue = ext_has_failure();
            let rail = if primary_on_right {
                crate::i18n::trailing_panel("activity")
            } else {
                crate::i18n::leading_panel("activity")
            };
            rail.exact_size(44.0).resizable(false).frame(rail_frame).show(
                ui,
                |ui| match crate::panels::activity::show(
                    ui,
                    &primary_views,
                    active_primary,
                    settings_active,
                    ext_has_issue,
                    git_changes,
                    problems.len(),
                ) {
                    Some(crate::panels::activity::Click::View(view_id)) => {
                        if sh.settings.show_sidebar && primary_view.as_deref() == Some(view_id.as_ref()) {
                            sh.settings.show_sidebar = false;
                        } else {
                            if let Some(m) = crate::panels::side::SideMode::from_id(view_id.as_ref()) {
                                self.side.mode = m;
                                self.primary_override = None;
                            } else {
                                self.primary_override = Some(view_id);
                            }
                            sh.settings.show_sidebar = true;
                        }
                    }
                    Some(crate::panels::activity::Click::Settings) => actions.push(Action::Run(Command::Settings)),
                    None => {}
                },
            );
        }
        self.side.init_root(sh.settings.workspace_root.as_deref());
        #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
        {
            let folder = self
                .side
                .tree
                .root
                .as_deref()
                .or_else(|| self.tabs[self.active].path().and_then(std::path::Path::parent));
            let reviewing = matches!(self.page, Some(super::Page::GitDiff(_)));
            self.side.git.poll(folder, self.tabs[self.active].path(), reviewing, actions);
            if let Some((path, head_gen, blob)) = self.side.git.poll_head_blob() {
                for tab in &mut self.tabs {
                    if tab.path() == Some(path.as_path()) && !tab.is_large() {
                        tab.git_head = blob
                            .as_ref()
                            .map(|text| (head_gen.max(1), editor_core::Buffer::from_text_normalizing(text)));
                        tab.git_head_path = Some((path.clone(), head_gen));
                        tab.diff_cache = None;
                    }
                }
            }
            if let Some((line, res)) = self.side.git.poll_blame_line() {
                let message = match res {
                    Ok(Some(b)) => match b.commit {
                        Some(sha) => format!("Blame L{line}: {sha} · {} ({}) — {}", b.author, b.date, b.summary),
                        None => format!("Blame L{line}: {}", b.author),
                    },
                    Ok(None) => "No Git blame available for this line.".to_owned(),
                    Err(err) => err,
                };
                self.toast(message);
            }
            let active_editor_visible = self.page.is_none() && !self.is_preview_page(ui.ctx());
            let active_tab = &self.tabs[self.active];
            let head_gen = self.side.git.head_generation();
            if active_editor_visible
                && git_available
                && self.side.git.has_status()
                && !active_tab.is_large()
                && active_tab.doc.buffer().len() <= crate::editor_decor::MAX_GUTTER_DIFF_BYTES
            {
                if let Some(path) = active_tab.path() {
                    if active_tab.git_head_path.as_ref().is_none_or(|(p, g)| p != path || *g != head_gen) {
                        self.side.git.ensure_head_blob(ui.ctx(), path);
                    }
                }
            }
            if git_available
                && sh.settings.show_sidebar
                && self.side.mode == crate::panels::side::SideMode::Files
                && !self.focus
            {
                self.side.git.refresh_explorer(ui.ctx());
            }
        }

        let active_file = self.tabs[self.active].path().map(ToOwned::to_owned);
        let outline_needed = !self.focus
            && ((sh.settings.show_breadcrumbs && self.page.is_none())
                || self.is_dock_view_visible("outline", sh.settings));
        let outline = outline_needed.then(|| self.effective_outline());
        let shared_outline = outline.as_deref().map_or(&[][..], Vec::as_slice);
        self.side.caret_line = if self.page.is_none() {
            let tab = &self.tabs[self.active];
            Some(tab.doc.buffer().line_col(tab.caret.end).line)
        } else {
            None
        };
        if self.is_dock_view_visible("search", sh.settings) {
            self.side.search.set_open_editors(self.tabs.iter().filter_map(|t| t.path().map(std::path::Path::to_owned)));
        }
        let files_dock_open = !self.focus
            && match sh.settings.dock_slot_for("files") {
                app_io::settings::DockSlot::Primary => sh.settings.show_sidebar,
                app_io::settings::DockSlot::Secondary => sh.settings.show_secondary_sidebar,
                app_io::settings::DockSlot::Bottom => sh.settings.show_bottom_panel || self.ext_log.open,
            };
        let open_editors: Vec<crate::panels::side::OpenEditorRow> = if files_dock_open && !welcome_open {
            self.tabs
                .iter()
                .enumerate()
                .map(|(index, tab)| crate::panels::side::OpenEditorRow {
                    index,
                    title: tab.title(),
                    active: self.page.is_none() && index == self.active,
                    dirty: tab.is_dirty(),
                })
                .collect()
        } else {
            Vec::new()
        };
        #[cfg(not(target_os = "android"))]
        let mut terminal_rendered = false;
        #[cfg(not(target_os = "android"))]
        let mut docked_term_actions = Vec::new();
        #[cfg(all(not(target_os = "android"), feature = "agent"))]
        let mut agent_rendered = false;
        #[cfg(all(not(target_os = "android"), feature = "agent"))]
        let mut docked_agent_actions = Vec::new();
        if sh.settings.show_sidebar && !self.focus {
            let side_frame = egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 6));
            let avail_w = ui.available_width();
            let max_w = (avail_w - 200.0).max(200.0);
            let default_w = sh.settings.primary_sidebar_width.clamp(160.0, max_w);
            let sidebar = if primary_on_right {
                crate::i18n::trailing_panel("sidebar")
            } else {
                crate::i18n::leading_panel("sidebar")
            }
            .resizable(true)
            .default_size(default_w)
            .min_size(160.0)
            .max_size(max_w)
            .frame(side_frame);
            let mut primary_strip_rect = None;
            let mut primary_tab_rects: Vec<(std::borrow::Cow<'static, str>, egui::Rect)> = Vec::new();
            let primary_resp = sidebar.show(ui, |ui| {
                let panel_rect = ui.available_rect_before_wrap();
                ui.expand_to_include_rect(panel_rect);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect));
                child.set_clip_rect(panel_rect.intersect(child.clip_rect()));
                let ui = &mut child;
                if let Some(view_id) = primary_view.as_ref() {
                    if primary_views.len() > 1 && !sh.settings.show_activity_bar {
                        let strip_resp = ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (id, label) in &primary_views {
                                let resp = draggable_dock_icon(
                                    ui,
                                    view_id.as_ref() == id.as_ref(),
                                    id.clone(),
                                    label.as_ref(),
                                    app_io::settings::DockSlot::Primary,
                                    ext_has_failure(),
                                    git_changes,
                                    problems.len(),
                                );
                                primary_tab_rects.push((id.clone(), resp.rect));
                                if resp.clicked() {
                                    actions.push(Action::SelectDockView {
                                        slot: app_io::settings::DockSlot::Primary,
                                        view: id.clone(),
                                    });
                                }
                            }
                        });
                        primary_strip_rect = Some(strip_resp.response.rect);
                        ui.separator();
                    }
                    #[cfg(feature = "plugins")]
                    let ext_match =
                        ext_views.iter().find(|v| super::ext_views::dock_id(v) == view_id.as_ref()).cloned();
                    #[cfg(not(feature = "plugins"))]
                    let ext_match: Option<()> = None;
                    if let Some(_ext_v) = ext_match {
                        #[cfg(feature = "plugins")]
                        {
                            visible_ext_handles.push(_ext_v.handle);
                            self.draw_docked_ext_view(
                                ui,
                                view_id,
                                &_ext_v,
                                app_io::settings::DockSlot::Primary,
                                actions,
                            );
                        }
                    } else if view_id.as_ref() == "terminal" && term_enabled {
                        #[cfg(not(target_os = "android"))]
                        {
                            terminal_rendered = true;
                            self.draw_terminal_view(
                                ui,
                                app_io::settings::DockSlot::Primary,
                                sh.settings,
                                active_file.as_deref(),
                                actions,
                                &mut docked_term_actions,
                            );
                        }
                    } else if view_id.as_ref() == "agent" && agent_enabled {
                        #[cfg(all(not(target_os = "android"), feature = "agent"))]
                        {
                            agent_rendered = true;
                            self.draw_agent_view(
                                ui,
                                app_io::settings::DockSlot::Primary,
                                sh.settings,
                                actions,
                                &mut docked_agent_actions,
                            );
                        }
                    } else {
                        self.side.show_dock_view(
                            ui,
                            view_id.as_ref(),
                            app_io::settings::DockSlot::Primary,
                            active_file.as_deref(),
                            &open_editors,
                            sh.dirty_paths,
                            sh.settings,
                            shared_outline,
                            &problems,
                            &mut self.ext_log,
                            actions,
                        );
                    }
                } else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        ui.label(egui::RichText::new("No views in Primary Side Bar.").color(p.dim));
                        ui.add_space(8.0);
                        if crate::panels::modal::plain(ui, "Reset Panel Locations") {
                            actions.push(Action::ResetPanelLocations);
                        }
                    });
                }
            });
            let w = primary_resp.response.rect.width();
            if w.is_finite() && (w - sh.settings.primary_sidebar_width).abs() > 2.0 {
                sh.settings.primary_sidebar_width =
                    w.clamp(app_io::settings::MIN_SIDEBAR_WIDTH, app_io::settings::MAX_SIDEBAR_WIDTH);
            }
            crate::panels::dock_drop::register_zone(
                ui.ctx(),
                crate::panels::dock_drop::DockZone {
                    slot: app_io::settings::DockSlot::Primary,
                    rect: primary_resp.response.rect,
                    strip_rect: primary_strip_rect,
                    axis: crate::panels::dock_drop::DockAxis::Horizontal,
                    items: primary_tab_rects,
                    is_edge: false,
                },
            );
        }
        if sh.settings.show_secondary_sidebar && !self.focus {
            let sec_views =
                sh.settings.ordered_cow_views_in(app_io::settings::DockSlot::Secondary, &all_dock_candidates);
            let sec_view: Option<std::borrow::Cow<'static, str>> = sec_views
                .iter()
                .find(|(id, _)| id.as_ref() == self.secondary_view.as_ref())
                .or_else(|| sec_views.first())
                .map(|(id, _)| id.clone());
            let side_frame = egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 6));
            let avail_w = ui.available_width();
            let max_w = (avail_w - 200.0).max(200.0);
            let default_w = sh.settings.secondary_sidebar_width.clamp(160.0, max_w);
            let sec_panel = if primary_on_right {
                crate::i18n::leading_panel("secondary-sidebar")
            } else {
                crate::i18n::trailing_panel("secondary-sidebar")
            }
            .resizable(true)
            .default_size(default_w)
            .min_size(160.0)
            .max_size(max_w)
            .frame(side_frame);
            let mut sec_strip_rect = None;
            let mut sec_tab_rects: Vec<(std::borrow::Cow<'static, str>, egui::Rect)> = Vec::new();
            let sec_resp = sec_panel.show(ui, |ui| {
                let panel_rect = ui.available_rect_before_wrap();
                ui.expand_to_include_rect(panel_rect);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect));
                child.set_clip_rect(panel_rect.intersect(child.clip_rect()));
                let ui = &mut child;
                if let Some(view_id) = sec_view.as_ref() {
                    if sec_views.len() > 1 {
                        let strip_resp = ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (id, label) in &sec_views {
                                let resp = draggable_dock_icon(
                                    ui,
                                    view_id.as_ref() == id.as_ref(),
                                    id.clone(),
                                    label.as_ref(),
                                    app_io::settings::DockSlot::Secondary,
                                    ext_has_failure(),
                                    git_changes,
                                    problems.len(),
                                );
                                sec_tab_rects.push((id.clone(), resp.rect));
                                if resp.clicked() {
                                    actions.push(Action::SelectDockView {
                                        slot: app_io::settings::DockSlot::Secondary,
                                        view: id.clone(),
                                    });
                                }
                            }
                        });
                        sec_strip_rect = Some(strip_resp.response.rect);
                        ui.separator();
                    }
                    #[cfg(feature = "plugins")]
                    let ext_match =
                        ext_views.iter().find(|v| super::ext_views::dock_id(v) == view_id.as_ref()).cloned();
                    #[cfg(not(feature = "plugins"))]
                    let ext_match: Option<()> = None;
                    if let Some(_ext_v) = ext_match {
                        #[cfg(feature = "plugins")]
                        {
                            visible_ext_handles.push(_ext_v.handle);
                            self.draw_docked_ext_view(
                                ui,
                                view_id,
                                &_ext_v,
                                app_io::settings::DockSlot::Secondary,
                                actions,
                            );
                        }
                    } else if view_id.as_ref() == "terminal" && term_enabled {
                        #[cfg(not(target_os = "android"))]
                        {
                            terminal_rendered = true;
                            self.draw_terminal_view(
                                ui,
                                app_io::settings::DockSlot::Secondary,
                                sh.settings,
                                active_file.as_deref(),
                                actions,
                                &mut docked_term_actions,
                            );
                        }
                    } else if view_id.as_ref() == "agent" && agent_enabled {
                        #[cfg(all(not(target_os = "android"), feature = "agent"))]
                        {
                            agent_rendered = true;
                            self.draw_agent_view(
                                ui,
                                app_io::settings::DockSlot::Secondary,
                                sh.settings,
                                actions,
                                &mut docked_agent_actions,
                            );
                        }
                    } else {
                        self.side.show_dock_view(
                            ui,
                            view_id.as_ref(),
                            app_io::settings::DockSlot::Secondary,
                            active_file.as_deref(),
                            &open_editors,
                            sh.dirty_paths,
                            sh.settings,
                            shared_outline,
                            &problems,
                            &mut self.ext_log,
                            actions,
                        );
                    }
                } else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        ui.label(egui::RichText::new("Secondary Side Bar").strong().color(p.fg));
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("Drag any view here, use its … header menu, or pick one below:")
                                .color(p.dim),
                        );
                        ui.add_space(10.0);
                        for (id, label) in [("outline", "Outline"), ("search", "Search"), ("problems", "Problems")] {
                            if crate::panels::modal::plain(ui, &format!("Move {label} here")) {
                                actions.push(Action::MoveView {
                                    view: std::borrow::Cow::Borrowed(id),
                                    slot: app_io::settings::DockSlot::Secondary,
                                });
                            }
                            ui.add_space(4.0);
                        }
                    });
                }
            });
            let w = sec_resp.response.rect.width();
            if w.is_finite() && (w - sh.settings.secondary_sidebar_width).abs() > 2.0 {
                sh.settings.secondary_sidebar_width =
                    w.clamp(app_io::settings::MIN_SIDEBAR_WIDTH, app_io::settings::MAX_SIDEBAR_WIDTH);
            }
            crate::panels::dock_drop::register_zone(
                ui.ctx(),
                crate::panels::dock_drop::DockZone {
                    slot: app_io::settings::DockSlot::Secondary,
                    rect: sec_resp.response.rect,
                    strip_rect: sec_strip_rect,
                    axis: crate::panels::dock_drop::DockAxis::Horizontal,
                    items: sec_tab_rects,
                    is_edge: false,
                },
            );
        }
        // Inner 34px `--chrome` TabStrip inside the editor column (to the right of ActivityBar + Sidebar).
        if !self.focus {
            let tab_frame = egui::Frame::new().fill(p.chrome());
            Panel::top("tabs").frame(tab_frame).show(ui, |ui| {
                let mut pages = Vec::new();
                if let Some(title) = self.viewer_title() {
                    pages.push(tabs_bar::PageTab {
                        badge: Some("RO"),
                        title,
                        tooltip: crate::i18n::tr(
                            "tabs.page.viewer_tip",
                            "Read-only viewer: nothing is loaded into memory or written",
                        ),
                        selected: self.page == Some(super::Page::Viewer),
                        reveal: false,
                        activate: Action::ActivateViewer,
                        close: Some(Action::CloseViewer),
                    });
                }
                if self.settings_open {
                    pages.push(tabs_bar::PageTab {
                        badge: Some("SET"),
                        title: crate::i18n::tr("tabs.page.settings_title", "Settings").into_owned(),
                        tooltip: crate::keybindings::replace_shortcut_hint(
                            ui.ctx(),
                            &crate::i18n::tr("tabs.page.settings_tip", "Application settings (Ctrl+,)"),
                            "Ctrl+,",
                            Command::Settings,
                        )
                        .into(),
                        selected: self.page == Some(super::Page::Settings),
                        reveal: false,
                        activate: Action::ActivateSettings,
                        close: Some(Action::CloseSettings),
                    });
                }
                if welcome_open {
                    pages.push(tabs_bar::PageTab {
                        badge: None,
                        title: crate::i18n::tr("tabs.page.welcome_title", "Welcome").into_owned(),
                        tooltip: crate::i18n::tr("tabs.page.welcome_tip", "Start page"),
                        selected: self.page == Some(super::Page::Welcome),
                        reveal: false,
                        activate: Action::ActivateWelcome,
                        close: (!self.welcome_is_only_tab()).then_some(Action::CloseWelcome),
                    });
                }
                if let Some(id) = &self.ext_details {
                    pages.push(tabs_bar::PageTab {
                        badge: Some("EXT"),
                        title: ext_display_name(id),
                        tooltip: crate::i18n::tr("tabs.page.ext_tip", "Extension details"),
                        selected: self.page.as_ref() == Some(&super::Page::ExtDetails(id.clone())),
                        reveal: false,
                        activate: Action::OpenExtDetails(id.clone()),
                        close: Some(Action::CloseExtDetails),
                    });
                }
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                self.add_git_diff_pages(&mut pages);
                let active = if self.page.is_some() { usize::MAX } else { self.active };
                let tab = self.tab();
                let tab_view_mode = preview::available(tab).then_some(tab.view_mode);
                let word_wrap = effective_editor.word_wrap.unwrap_or(sh.settings.word_wrap);
                #[cfg(feature = "plugins")]
                let custom_tools =
                    crate::panels::doc_toolbar::collect_custom_tools(ui.ctx(), tab.format.id(), &crate::ext::table());
                #[cfg(not(feature = "plugins"))]
                let custom_tools: Vec<crate::panels::doc_toolbar::CustomTool> = Vec::new();
                let doc_tools =
                    (self.page.is_none() && tab.native_doc.is_none()).then_some(crate::panels::doc_toolbar::DocTools {
                        word_wrap,
                        can_format: tab.format.can_format(),
                        can_minify: tab.format.can_minify(),
                        view_mode: tab_view_mode,
                        custom: &custom_tools,
                    });
                tabs_bar::show(
                    ui,
                    if welcome_open { &[] } else { &self.tabs },
                    active,
                    &pages,
                    &self.deferred_files,
                    doc_tools.as_ref(),
                    &self.transfer_targets,
                    actions,
                )
            });
            if sh.settings.show_breadcrumbs && self.page.is_none() {
                let caret_line = self.tab().caret_pos().line;
                Panel::top("breadcrumbs").frame(egui::Frame::new()).show(ui, |ui| {
                    crate::panels::breadcrumbs::show(
                        ui,
                        self.tab().path(),
                        sh.settings.workspace_root.as_deref(),
                        shared_outline,
                        caret_line,
                        actions,
                    );
                });
            }
        }
        if !self.focus && self.page.is_none() {
            let uid = self.tabs[self.active].uid;
            if let Some(sug) = self.tabs[self.active]
                .path()
                .and_then(|p| cached_suggest_any(ui.ctx(), self.key, p, sh.settings))
                .filter(|s| !self.dismissed_tab_suggestions.contains(&(uid, s.id.clone())))
            {
                let mut dismiss_now = false;
                Panel::top("ext-suggest").frame(egui::Frame::new()).show(ui, |ui| {
                    let msg = format!(
                        "{} {}",
                        sug.name,
                        crate::i18n::tr(
                            "ui.ext_suggest_suffix",
                            "support is installed as an extension (currently disabled)."
                        )
                    );
                    banner::notice(ui, banner::Tone::Info, &msg, |ui| {
                        if crate::panels::modal::primary(
                            ui,
                            &format!("{} {}", crate::i18n::tr("ui.enable", "Enable"), sug.name),
                        ) {
                            if sug.is_builtin {
                                actions.push(Action::SetBuiltinEnabled(sug.id.clone(), true));
                            } else {
                                #[cfg(feature = "plugins")]
                                actions.push(Action::Ext(crate::actions::ExtAction::SetEnabled(sug.id.clone(), true)));
                            }
                        }
                        if crate::panels::modal::plain(ui, &crate::i18n::tr("ui.dont_ask_again", "Don't ask again")) {
                            actions.push(Action::DismissSuggestion(sug.id.clone()));
                        }
                        if crate::panels::modal::plain(ui, &crate::i18n::tr("ui.dismiss", "Dismiss")) {
                            dismiss_now = true;
                        }
                    });
                });
                if dismiss_now {
                    self.dismissed_tab_suggestions.insert((uid, sug.id));
                }
            }
        }
        if self.page.is_none() && (self.tab().external.is_some() || self.tab().codec.as_ref().is_some_and(|c| c.lossy))
        {
            let active = self.active;
            Panel::top("banner")
                .frame(egui::Frame::new())
                .show(ui, |ui| banner::show(ui, active, &self.tabs[active], actions));
        }
        if let Some(notice) = &self.notice {
            let mut dismiss = notice.failed_save.is_some_and(|(uid, _)| !self.tabs.iter().any(|t| t.uid == uid));
            if !dismiss {
                Panel::top("notice").frame(egui::Frame::new()).show(ui, |ui| {
                    banner::notice(ui, notice.tone, &notice.text, |ui| {
                        if let Some((uid, needs_path)) = notice.failed_save {
                            let retry =
                                !needs_path && crate::panels::modal::plain(ui, &crate::i18n::tr("ui.retry", "Retry"));
                            if retry || crate::panels::modal::plain(ui, &crate::i18n::tr("cmd.save-as", "Save As…")) {
                                actions.push(Action::RetrySave { uid, save_as: !retry });
                                dismiss = true;
                            }
                        }
                        dismiss |= crate::panels::modal::plain(ui, &crate::i18n::tr("ui.dismiss", "Dismiss"));
                    });
                });
            }
            if dismiss {
                self.notice = None;
            }
        }
        if self.find.visible && self.page.is_none() {
            self.find.refresh(&self.tabs[self.active], ui.ctx());
        } else {
            self.find.suspend();
        }
        // Keep the diagnostic fresh. With the preview pane hidden this only validates; it never builds a preview tree.
        if !self.tabs[self.active].is_large() {
            let visible = !self.focus
                && self.tabs[self.active].view_mode != app_io::editor_settings::ViewMode::Edit
                && preview::available(self.tab());
            if let Some(wait) = self.tabs[self.active].refresh_diagnostic_in(visible, Some(ui.ctx())) {
                ui.ctx().request_repaint_after(wait);
            }
        }
        let bottom_open = sh.settings.show_bottom_panel || self.ext_log.open;
        if bottom_open && !self.focus {
            let term_enabled = crate::builtins::terminal_enabled(sh.settings);
            let bottom_views =
                sh.settings.ordered_cow_views_in(app_io::settings::DockSlot::Bottom, &all_dock_candidates);
            let active_bottom: std::borrow::Cow<'static, str> = if self.ext_log.open && !sh.settings.show_bottom_panel {
                std::borrow::Cow::Borrowed("output")
            } else if bottom_views.iter().any(|(id, _)| id.as_ref() == self.bottom_view.as_ref()) {
                self.bottom_view.clone()
            } else if let Some((first, _)) = bottom_views.first() {
                first.clone()
            } else {
                std::borrow::Cow::Borrowed("problems")
            };
            self.bottom_maximized = sh.settings.bottom_panel_maximized;
            let log_frame = egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(10, 6));
            let avail_h = ui.available_height();
            let max_h = (avail_h - 100.0).max(120.0);
            let default_h =
                if self.bottom_maximized { max_h } else { sh.settings.bottom_panel_height.clamp(110.0, max_h) };
            let mut close_bottom = false;
            #[cfg(not(target_os = "android"))]
            let mut term_actions = Vec::new();
            let mut bottom_strip_rect = None;
            let mut bottom_tab_rects: Vec<(std::borrow::Cow<'static, str>, egui::Rect)> = Vec::new();
            let bottom_resp = Panel::bottom("bottom-dock")
                .resizable(!self.bottom_maximized)
                .default_size(default_h)
                .min_size(110.0)
                .max_size(max_h)
                .frame(log_frame)
                .show(ui, |ui| {
                    let panel_rect = ui.available_rect_before_wrap();
                    ui.expand_to_include_rect(panel_rect);
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect));
                    child.set_clip_rect(panel_rect.intersect(child.clip_rect()));
                    let ui = &mut child;
                    let strip_resp = ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (id, label) in &bottom_views {
                            let text = if id.as_ref() == "problems" && !problems.is_empty() {
                                format!("{label} ({})", problems.len())
                            } else {
                                label.as_ref().to_owned()
                            };
                            let resp = draggable_dock_tab(
                                ui,
                                active_bottom.as_ref() == id.as_ref(),
                                &text,
                                id.clone(),
                                app_io::settings::DockSlot::Bottom,
                            );
                            bottom_tab_rects.push((id.clone(), resp.rect));
                            if resp.clicked() {
                                self.bottom_view = id.clone();
                                sh.settings.show_bottom_panel = true;
                                self.ext_log.open = id.as_ref() == "output";
                            }
                        }
                        ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(egui::RichText::new("×").color(p.dim)).frame(false))
                                .on_hover_text(crate::i18n::tr("find.close", "Close"))
                                .clicked()
                            {
                                close_bottom = true;
                            }
                            let max_glyph = if self.bottom_maximized { "v" } else { "^" };
                            if ui
                                .add(egui::Button::new(egui::RichText::new(max_glyph).color(p.dim)).frame(false))
                                .on_hover_text("Maximize / Restore Panel")
                                .clicked()
                            {
                                self.bottom_maximized = !self.bottom_maximized;
                                sh.settings.bottom_panel_maximized = self.bottom_maximized;
                            }
                            crate::panels::side::dock_move_menu(
                                ui,
                                active_bottom.clone(),
                                app_io::settings::DockSlot::Bottom,
                                actions,
                            );
                            #[cfg(not(target_os = "android"))]
                            if active_bottom.as_ref() == "terminal" && term_enabled {
                                self.terminals.show_header_actions(
                                    ui,
                                    sh.settings,
                                    sh.settings.workspace_root.as_deref(),
                                    active_file.as_deref(),
                                    &mut term_actions,
                                );
                            }
                        });
                    });
                    bottom_strip_rect = Some(strip_resp.response.rect);
                    ui.separator();
                    #[cfg(feature = "plugins")]
                    let ext_match =
                        ext_views.iter().find(|v| super::ext_views::dock_id(v) == active_bottom.as_ref()).cloned();
                    #[cfg(not(feature = "plugins"))]
                    let ext_match: Option<()> = None;
                    if let Some(_ext_v) = ext_match {
                        #[cfg(feature = "plugins")]
                        {
                            visible_ext_handles.push(_ext_v.handle);
                            self.draw_docked_ext_view(
                                ui,
                                &active_bottom,
                                &_ext_v,
                                app_io::settings::DockSlot::Bottom,
                                actions,
                            );
                        }
                    } else if active_bottom.as_ref() == "terminal" && term_enabled {
                        #[cfg(not(target_os = "android"))]
                        {
                            terminal_rendered = true;
                            self.draw_terminal_view(
                                ui,
                                app_io::settings::DockSlot::Bottom,
                                sh.settings,
                                active_file.as_deref(),
                                actions,
                                &mut term_actions,
                            );
                        }
                    } else if active_bottom.as_ref() == "agent" && agent_enabled {
                        #[cfg(all(not(target_os = "android"), feature = "agent"))]
                        {
                            agent_rendered = true;
                            self.draw_agent_view(
                                ui,
                                app_io::settings::DockSlot::Bottom,
                                sh.settings,
                                actions,
                                &mut docked_agent_actions,
                            );
                        }
                    } else {
                        self.side.show_dock_view(
                            ui,
                            active_bottom.as_ref(),
                            app_io::settings::DockSlot::Bottom,
                            active_file.as_deref(),
                            &open_editors,
                            sh.dirty_paths,
                            sh.settings,
                            shared_outline,
                            &problems,
                            &mut self.ext_log,
                            actions,
                        );
                    }
                });
            if !self.bottom_maximized {
                let h = bottom_resp.response.rect.height();
                if h.is_finite() && (h - sh.settings.bottom_panel_height).abs() > 2.0 {
                    sh.settings.bottom_panel_height = h.clamp(110.0, 1200.0);
                }
            }
            crate::panels::dock_drop::register_zone(
                ui.ctx(),
                crate::panels::dock_drop::DockZone {
                    slot: app_io::settings::DockSlot::Bottom,
                    rect: bottom_resp.response.rect,
                    strip_rect: bottom_strip_rect,
                    axis: crate::panels::dock_drop::DockAxis::Horizontal,
                    items: bottom_tab_rects,
                    is_edge: false,
                },
            );
            #[cfg(not(target_os = "android"))]
            docked_term_actions.extend(term_actions);
            if close_bottom {
                sh.settings.show_bottom_panel = false;
                sh.settings.bottom_panel_maximized = false;
                self.ext_log.open = false;
                self.bottom_maximized = false;
                self.side.ext.log_for = None;
            }
        }
        if !self.focus && crate::panels::dock_drop::is_dragging(ui.ctx()) {
            let content = ui.ctx().content_rect();
            let edge = crate::panels::dock_drop::EDGE_ZONE_PX;
            let rtl = crate::i18n::is_rtl();
            let left_slot = if primary_on_right ^ rtl {
                app_io::settings::DockSlot::Secondary
            } else {
                app_io::settings::DockSlot::Primary
            };
            let right_slot = if left_slot == app_io::settings::DockSlot::Primary {
                app_io::settings::DockSlot::Secondary
            } else {
                app_io::settings::DockSlot::Primary
            };
            for (slot, rect) in [
                (left_slot, egui::Rect::from_min_max(content.min, egui::pos2(content.left() + edge, content.bottom()))),
                (right_slot, egui::Rect::from_min_max(egui::pos2(content.right() - edge, content.top()), content.max)),
                (
                    app_io::settings::DockSlot::Bottom,
                    egui::Rect::from_min_max(egui::pos2(content.left(), content.bottom() - edge), content.max),
                ),
            ] {
                crate::panels::dock_drop::register_zone(
                    ui.ctx(),
                    crate::panels::dock_drop::DockZone {
                        slot,
                        rect,
                        strip_rect: None,
                        axis: crate::panels::dock_drop::DockAxis::Horizontal,
                        items: Vec::new(),
                        is_edge: true,
                    },
                );
            }
            if let Some((payload, target)) = crate::panels::dock_drop::finish_frame(ui.ctx(), p) {
                let all_ids: Vec<&str> = all_dock_candidates.iter().map(|(id, _, _)| id.as_ref()).collect();
                sh.settings.move_view_to_slot(payload.view_id.as_ref(), target.slot, target.insert_index, &all_ids);
                actions.push(Action::MoveView { view: payload.view_id, slot: target.slot });
            }
        }
        #[cfg(feature = "plugins")]
        self.poll_ext_views(ui.ctx(), &visible_ext_handles, sh);
        #[cfg(not(target_os = "android"))]
        {
            if !terminal_rendered {
                self.terminals.has_focus = false;
            }
            for act in docked_term_actions {
                match act {
                    crate::panels::terminal::TerminalAction::OpenFile { path, line, col } => {
                        if let Some(line_num) = line {
                            self.open_file_at_line(&path, line_num, col, sh);
                        } else {
                            actions.push(Action::OpenPath(path));
                        }
                    }
                    crate::panels::terminal::TerminalAction::Toast(msg) => self.toast(msg),
                }
            }
        }
        #[cfg(all(not(target_os = "android"), feature = "agent"))]
        {
            if !agent_rendered {
                self.agent.panel.clear_caches_if_hidden();
            }
            if !docked_agent_actions.is_empty() {
                let ctx = ui.ctx().clone();
                self.handle_agent_actions(&ctx, docked_agent_actions, sh);
            }
        }
        banner::toast(ui.ctx(), self.toast.as_ref());
        banner::drop_hint(ui.ctx());
        let tab_mode = if !self.focus && self.page.is_none() && preview::available(self.tab()) {
            self.tab().view_mode
        } else {
            app_io::editor_settings::ViewMode::Edit
        };
        let preview_visible = tab_mode != app_io::editor_settings::ViewMode::Edit;
        let preview_page = tab_mode == app_io::editor_settings::ViewMode::Preview
            || (tab_mode == app_io::editor_settings::ViewMode::Split
                && cfg!(target_os = "android")
                && ui.ctx().content_rect().width() < 600.0);
        if preview_visible && !preview_page {
            let avail_w = ui.available_width();
            let max_w = (avail_w - 200.0).max(200.0);
            let width = (avail_w * 0.4).clamp(180.0, max_w);
            let preview_frame = egui::Frame::new().fill(ui.visuals().panel_fill);
            crate::i18n::trailing_panel("preview")
                .resizable(true)
                .default_size(width)
                .min_size(180.0)
                .max_size(max_w)
                .frame(preview_frame)
                .show(ui, |ui| {
                    if self.preview_contents(ui, sh.settings, actions, false) {
                        actions.push(Action::SetViewMode(app_io::editor_settings::ViewMode::Edit));
                    }
                });
        } else if !preview_visible {
            self.preview.release_with_ctx(ui.ctx());
            self.tabs[self.active].release_preview();
            preview::release_cached_state(ui.ctx(), self.tabs[self.active].uid);
        }

        let edit_budget = self.open_limit(sh);
        self.tabs[self.active].set_edit_budget(edit_budget);
        let split_open =
            self.split_editor && !self.focus && !preview_page && self.page.is_none() && !self.tabs.is_empty();
        let split_tab = if split_open { self.split_tab_index() } else { None };
        if split_open {
            let resolved_other = split_tab;
            if let Some(other) = resolved_other {
                self.tabs[other].set_edit_budget(edit_budget);
            }
            let mut close_split = false;
            let mut swap_split: Option<usize> = None;
            let mut next_target = self.split.target;
            let mut toggle_axis = false;
            let split_axis = self.split.axis;
            let split_frame = egui::Frame::new().fill(ui.visuals().panel_fill);
            let active_uid = self.tabs[self.active].uid;
            let tab_choices: Vec<(u64, String)> =
                self.tabs.iter().filter(|t| t.uid != active_uid).map(|t| (t.uid, t.title())).collect();
            let mut draw_split_body = |ui: &mut Ui,
                                       tabs: &mut [crate::tab::Tab],
                                       active: usize,
                                       same_scroll: &mut egui::Vec2,
                                       actions: &mut Actions| {
                let header_title = match resolved_other {
                    Some(idx) => tabs[idx].title(),
                    None => format!("{} (same file)", tabs[active].title()),
                };
                let header_resp = egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(crate::i18n::tr("split.badge", "SPLIT"))
                                    .size(9.5)
                                    .strong()
                                    .color(p.accent_text),
                            );
                            egui::ComboBox::from_id_salt("split-target-picker")
                                .selected_text(egui::RichText::new(&header_title).small().strong().color(p.fg))
                                .show_ui(ui, |ui| {
                                    if ui.selectable_label(resolved_other.is_none(), "Same file (synced)").clicked() {
                                        next_target = super::SplitTarget::SameTab;
                                    }
                                    for (uid, title) in &tab_choices {
                                        let sel = resolved_other.is_some_and(|idx| tabs[idx].uid == *uid);
                                        if ui.selectable_label(sel, title).clicked() {
                                            next_target = super::SplitTarget::Tab(*uid);
                                        }
                                    }
                                });
                            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(egui::RichText::new("×").color(p.dim)).frame(false))
                                    .on_hover_ui(|ui| {
                                        ui.label(crate::keybindings::with_shortcut(
                                            ui.ctx(),
                                            &crate::i18n::tr("split.close_tip", "Close split editor"),
                                            Command::ToggleSplitEditor,
                                        ));
                                    })
                                    .clicked()
                                {
                                    close_split = true;
                                }
                                let axis_label = match split_axis {
                                    super::SplitAxis::Vertical => "H",
                                    super::SplitAxis::Horizontal => "V",
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(axis_label).monospace().small().color(p.dim),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text("Toggle vertical / horizontal split")
                                    .clicked()
                                {
                                    toggle_axis = true;
                                }
                                if let Some(other) = resolved_other {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(crate::i18n::tr("split.swap", "Swap"))
                                                    .small()
                                                    .color(p.dim),
                                            )
                                            .frame(false),
                                        )
                                        .on_hover_text(crate::i18n::tr("split.swap_tip", "Make this tab active"))
                                        .clicked()
                                    {
                                        swap_split = Some(other);
                                    }
                                }
                            });
                        });
                    })
                    .response;
                ui.painter().hline(
                    header_resp.rect.x_range(),
                    header_resp.rect.bottom() - 0.5,
                    egui::Stroke::new(1.0, p.line),
                );
                if let Some(other) = resolved_other {
                    let split_effective = tabs[other].editor_settings(sh.settings);
                    let split_repaint_visible =
                        has_active_spelling_provider(split_effective.spell_check.unwrap_or(true));
                    let split_opts =
                        EditorOptions::from_overrides(split_effective, sh.settings, false, &[], split_repaint_visible);
                    editor_view::show(ui, &mut tabs[other], &split_opts, actions);
                } else {
                    // Scroll-independent synchronized read-only viewport of the active tab.
                    let tab = &tabs[active];
                    let buf = tab.doc.buffer();
                    let lines = buf.len_lines();
                    let row_h = (ui.text_style_height(&egui::TextStyle::Monospace) + 2.0).max(16.0);
                    let font = egui::TextStyle::Monospace.resolve(ui.style());
                    let out = egui::ScrollArea::both()
                        .id_salt(("split-same-tab", tab.uid))
                        .scroll_offset(*same_scroll)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_h, lines, |ui, range| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for line in range {
                                let text = buf.line_prefix(line, 400);
                                let text = text.trim_end_matches(['\r', '\n']);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!("{:>4} ", line + 1))
                                            .font(font.clone())
                                            .color(p.faint),
                                    );
                                    ui.label(egui::RichText::new(text).font(font.clone()).color(p.fg));
                                });
                            }
                        });
                    *same_scroll = out.state.clamped_offset();
                }
            };
            match split_axis {
                super::SplitAxis::Vertical => {
                    let avail_w = ui.available_width();
                    let max_w = (avail_w - 200.0).max(200.0);
                    let split_w = (avail_w * 0.45).clamp(180.0, max_w);
                    crate::i18n::trailing_panel("split-editor")
                        .resizable(true)
                        .default_size(split_w)
                        .min_size(180.0)
                        .max_size(max_w)
                        .frame(split_frame)
                        .show(ui, |ui| {
                            draw_split_body(ui, &mut self.tabs, self.active, &mut self.split.same_tab_scroll, actions);
                        });
                }
                super::SplitAxis::Horizontal => {
                    let avail_h = ui.available_height();
                    let max_h = (avail_h - 140.0).max(140.0);
                    let split_h = (avail_h * 0.45).clamp(120.0, max_h);
                    Panel::bottom("split-editor-h")
                        .resizable(true)
                        .default_size(split_h)
                        .min_size(120.0)
                        .max_size(max_h)
                        .frame(split_frame)
                        .show(ui, |ui| {
                            draw_split_body(ui, &mut self.tabs, self.active, &mut self.split.same_tab_scroll, actions);
                        });
                }
            }
            self.split.target = next_target;
            if toggle_axis {
                self.split.axis = match self.split.axis {
                    super::SplitAxis::Vertical => super::SplitAxis::Horizontal,
                    super::SplitAxis::Horizontal => super::SplitAxis::Vertical,
                };
            }
            if close_split {
                self.split_editor = false;
            } else if let Some(other) = swap_split {
                actions.push(Action::Activate(other));
            }
        }
        if self.focus && cfg!(target_os = "android") {
            Panel::top("android-focus-exit").show(ui, |ui| {
                if ui
                    .add_sized(
                        [ui.available_width(), 48.0],
                        egui::Button::new(crate::i18n::tr("android.focus.exit", "Exit focus mode")),
                    )
                    .clicked()
                {
                    actions.push(Action::Run(Command::ToggleFocus));
                }
            });
        } else if self.focus {
            let status = if self.tab().is_dirty() {
                crate::i18n::tr("focus.unsaved", "Unsaved")
            } else {
                crate::i18n::tr("focus.saved", "Saved")
            };
            let header = format!("{} · {status}", self.tab().title());
            let (focus_anchor, focus_offset) = if crate::i18n::is_rtl() {
                (egui::Align2::LEFT_TOP, [16.0, 10.0])
            } else {
                (egui::Align2::RIGHT_TOP, [-16.0, 10.0])
            };
            egui::Area::new(egui::Id::unique("focus_top")).anchor(focus_anchor, focus_offset).interactable(false).show(
                ui.ctx(),
                |ui| {
                    ui.label(egui::RichText::new(header).size(11.0).color(p.faint));
                },
            );
            egui::Area::new(egui::Id::unique("focus_hint"))
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -14.0])
                .interactable(false)
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0, p.line))
                        .corner_radius(3)
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                crate::panels::welcome::keycap(ui, "Esc");
                                ui.label(
                                    egui::RichText::new(crate::i18n::tr("focus.leave_hint", "leave focus"))
                                        .small()
                                        .color(p.dim),
                                );
                            });
                        });
                });
        }
        let central = if self.focus {
            let side = ((ui.available_width() - 720.0) * 0.5).clamp(16.0, 120.0) as i8;
            egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin {
                left: side,
                right: side,
                top: 44,
                bottom: 28,
            })
        } else {
            egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(0, 8))
        };
        let editor_area = match self.page {
            None if preview_page => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(ui.visuals().panel_fill))
                    .show(ui, |ui| {
                        if self.preview_contents(ui, sh.settings, actions, true) {
                            actions.push(Action::SetViewMode(app_io::editor_settings::ViewMode::Edit));
                        }
                    })
                    .response
                    .rect
            }
            Some(super::Page::Viewer) if self.viewer.is_some() => {
                egui::CentralPanel::default()
                    .frame(central)
                    .show(ui, |ui| {
                        self.draw_viewer_page(ui);
                    })
                    .response
                    .rect
            }
            Some(super::Page::Settings) if self.settings_open => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(ui.visuals().panel_fill))
                    .show(ui, |ui| {
                        let doc = super::settings::editor::DocumentScope::from_tab(&self.tabs[self.active]);
                        super::settings::show_page(ui, &mut self.settings_state, sh.settings, actions, &doc);
                    })
                    .response
                    .rect
            }
            Some(super::Page::Welcome) if welcome_open => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(ui.visuals().panel_fill))
                    .show(ui, |ui| {
                        welcome::show_page(ui, sh.settings, actions);
                    })
                    .response
                    .rect
            }
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Some(super::Page::GitDiff(id)) => {
                egui::CentralPanel::default()
                    .frame(central)
                    .show(ui, |ui| self.draw_git_diff(ui, id, actions))
                    .response
                    .rect
            }
            Some(super::Page::ExtDetails(ref id)) => {
                let id = id.clone();
                let log_for =
                    self.ext_log.open.then_some(self.ext_log.filter_ext.as_deref()).flatten().map(str::to_owned);
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(ui.visuals().panel_fill))
                    .show(ui, |ui| {
                        crate::panels::ext_details::show_page(
                            ui,
                            &id,
                            &mut self.side.ext,
                            sh.settings,
                            log_for.as_deref(),
                            actions,
                        );
                    })
                    .response
                    .rect
            }
            _ if self.tabs[self.active].native_doc.is_some() => {
                egui::CentralPanel::default()
                    .frame(central)
                    .show(ui, |ui| {
                        let tab = &mut self.tabs[self.active];
                        let uid = tab.uid;
                        if let Some(native) = &mut tab.native_doc {
                            let prev_rev = native.revision;
                            let events = crate::doc_view::show(ui, uid, native, sh.settings);
                            let changed = native.revision != prev_rev;
                            if changed {
                                tab.sync_native_revision();
                            }
                            for ev in events {
                                match ev {
                                    crate::doc_view::DocViewEvent::RunCommand(cmd) => actions.push(Action::Run(cmd)),
                                    crate::doc_view::DocViewEvent::RequestInsertImage { insert_at } => {
                                        actions.push(Action::InsertDocImage { uid, insert_at });
                                    }
                                }
                            }
                        }
                    })
                    .response
                    .rect
            }
            _ => {
                let centered = sh.settings.centered_layout;
                let active_repaint_visible = self.find.visible
                    || preview_visible
                    || has_active_spelling_provider(effective_editor.spell_check.unwrap_or(true));
                let opts = EditorOptions::from_overrides(
                    effective_editor,
                    sh.settings,
                    self.focus,
                    if self.find.visible { &self.find.matches } else { &[] },
                    active_repaint_visible,
                );
                egui::CentralPanel::default()
                    .frame(central)
                    .show(ui, |ui| {
                        let avail = ui.available_rect_before_wrap();
                        if centered && avail.width() > 1080.0 {
                            let max_w = 960.0_f32.min(avail.width());
                            let pad = ((avail.width() - max_w) * 0.5).floor();
                            let inner = egui::Rect::from_min_max(
                                egui::pos2(avail.min.x + pad, avail.min.y),
                                egui::pos2(avail.max.x - pad, avail.max.y),
                            );
                            ui.painter()
                                .line_segment([inner.left_top(), inner.left_bottom()], egui::Stroke::new(1.0, p.line));
                            ui.painter().line_segment(
                                [inner.right_top(), inner.right_bottom()],
                                egui::Stroke::new(1.0, p.line),
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                                editor_view::show(ui, &mut self.tabs[self.active], &opts, actions);
                            });
                        } else {
                            editor_view::show(ui, &mut self.tabs[self.active], &opts, actions);
                        }
                    })
                    .response
                    .rect
            }
        };
        let over_editor = self.page.is_none()
            && !preview_page
            && !self.has_modal_overlay()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|pos| editor_area.contains(pos));
        if over_editor {
            let (raw_steps, raw_accum) = ui.ctx().input(|i| {
                let mut steps = 0.0_f32;
                let mut accum = 0.0_f32;
                for ev in &i.events {
                    match ev {
                        egui::Event::MouseWheel { unit, delta, modifiers, .. }
                            if modifiers.command || modifiers.ctrl =>
                        {
                            match unit {
                                egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => {
                                    if delta.y.abs() > 0.0 {
                                        steps += delta.y.signum();
                                    }
                                }
                                egui::MouseWheelUnit::Point => {
                                    accum += delta.y / 36.0;
                                }
                            }
                        }
                        egui::Event::Zoom(factor) if (*factor - 1.0).abs() > 0.001 => {
                            accum += factor.ln() * 12.0;
                        }
                        _ => {}
                    }
                }
                (steps, accum)
            });
            self.font_wheel_accum += raw_accum;
            let whole = self.font_wheel_accum.trunc();
            self.font_wheel_accum -= whole;
            let total_steps = raw_steps + whole;
            if total_steps != 0.0 {
                let next =
                    (sh.settings.font_size + total_steps).round().clamp(crate::theme::MIN_FONT, crate::theme::MAX_FONT);
                if (next - sh.settings.font_size).abs() > 0.01 {
                    sh.settings.font_size = next;
                    self.toast(format!("Font {} px", next.round() as u32));
                    ui.ctx().request_repaint();
                }
            }
        } else {
            self.font_wheel_accum = 0.0;
        }
        let find_bar_area = (self.find.visible && self.page.is_none() && !preview_page).then_some(editor_area);
        self.track_nav_caret();
        let input_rejected = self.tabs[self.active].take_input_rejected()
            || split_tab.is_some_and(|i| self.tabs[i].take_input_rejected());
        if input_rejected {
            self.toast("Input exceeds the document memory or 32 MiB per-insertion limit.");
            ui.ctx().request_repaint();
        }
        let clipboard_rejected = self.tabs[self.active].take_clipboard_rejected()
            || split_tab.is_some_and(|i| self.tabs[i].take_clipboard_rejected());
        if clipboard_rejected {
            self.toast("Selection exceeds the 32 MiB clipboard limit.");
            ui.ctx().request_repaint();
        }
        find_bar_area
    }

    fn preview_contents(
        &mut self,
        ui: &mut Ui,
        settings: &app_io::Settings,
        actions: &mut Actions,
        full_page: bool,
    ) -> bool {
        let mut close = false;
        if cfg!(target_os = "android") {
            let p = crate::theme::palette(ui);
            egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                close = ui
                    .add_sized(
                        [ui.available_width(), 48.0],
                        egui::Button::new(crate::i18n::tr("android.preview.close", "Back to editor")),
                    )
                    .clicked();
            });
        }
        let tab = &mut self.tabs[self.active];
        ui.add_space(6.0);
        let avail = ui.available_rect_before_wrap();
        // Expand content bounds to the panel's full allocated rect so padding doesn't shrink PanelState every frame.
        ui.expand_to_include_rect(avail);
        let pad = if full_page && tab.format.id() == "markdown" {
            reading_column_pad(avail.width())
        } else {
            8.0f32.min((avail.width() * 0.25).max(0.0))
        };
        let body_rect = egui::Rect::from_min_max(
            egui::pos2(avail.left() + pad, avail.top()),
            egui::pos2((avail.right() - pad).max(avail.left() + pad), avail.bottom()),
        );
        let outcome = ui
            .scope_builder(egui::UiBuilder::new().max_rect(body_rect), |ui| {
                self.preview.show_background(ui, tab, settings, !full_page)
            })
            .inner;
        if let Some(byte) = outcome.sync_editor_byte {
            tab.pending_scroll_sync = Some(crate::tab::EditorScrollSync::Byte(byte));
        } else if let Some(ratio) = outcome.sync_editor_ratio {
            tab.pending_scroll_sync = Some(crate::tab::EditorScrollSync::Ratio(ratio));
        }
        if let Some(range) = outcome.jump {
            // Apply selection after this frame because the editor treats preview clicks as outside input.
            actions.push(Action::SelectPreviewSource { uid: tab.uid, revision: tab.revision, range });
        }
        if let Some((range, replacement)) = outcome.patch {
            actions.push(Action::PatchPreviewSource { uid: tab.uid, revision: tab.revision, range, replacement });
        }
        close
    }

    pub(super) fn request_close_window(&mut self) {
        if self.window_close_blocked() {
            return self.toast(crate::i18n::tr("scm.switch_wait", "Wait for the current file or Git operation."));
        }
        if self.has_dirty() {
            self.prompt = Some(Prompt::CloseWindow);
        } else {
            self.closed = true;
        }
    }

    fn handle_close_request(&mut self, ctx: &Context, sh: &mut Shared) {
        if sh.quitting || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        self.request_close_window();
    }

    pub(super) fn is_tab_pollable(tab: &crate::tab::Tab) -> bool {
        tab.path().is_some() && tab.external.is_none() && !tab.detached
    }

    #[cfg(test)]
    pub(crate) fn force_disk_poll_due_for_test(&mut self) {
        self.last_poll = Instant::now() - POLL_UNFOCUSED - std::time::Duration::from_secs(1);
    }

    /// Checks one tab for external disk changes and queues a background reload if clean and modified.
    pub(super) fn poll_tab_external(&mut self, index: usize) {
        let Some(tab) = self.tabs.get_mut(index) else { return };
        if self.save_job.as_ref().is_some_and(|j| j.uid == tab.uid) || !Self::is_tab_pollable(tab) {
            return;
        }
        if tab.check_external() == Some(app_io::ExternalChange::Modified) && !tab.is_dirty() {
            self.queue_reload(index);
        }
    }

    /// Detects files changed by other programs: visible tabs every 2 s while focused, newly activated tabs
    /// immediately on switch, and all tabs on focus regain or the 10 s unfocused cadence.
    fn poll_disk(&mut self, ctx: &Context) {
        self.finish_disk_sweep();
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let regained = focused && !self.was_focused;
        self.was_focused = focused;
        let split_tab = self.visible_split_tab(ctx);
        let activated = !self.mru_tabs.is_empty()
            && self.tabs.get(self.active).is_some_and(|t| self.mru_tabs.last() != Some(&t.uid));
        if activated {
            self.poll_tab_external(self.active);
        }
        if !self.tabs.iter().any(Self::is_tab_pollable) {
            return;
        }
        let interval = if focused { POLL_FOCUSED } else { POLL_UNFOCUSED };
        let visible_pollable = self.tabs.get(self.active).is_some_and(Self::is_tab_pollable)
            || split_tab.and_then(|i| self.tabs.get(i)).is_some_and(Self::is_tab_pollable);
        if focused && !regained && !visible_pollable {
            return;
        }
        if regained || self.last_poll.elapsed() >= interval {
            self.last_poll = Instant::now();
            if regained || !focused {
                self.poll_hidden_files(ctx, split_tab);
            }
            if !activated {
                self.poll_tab_external(self.active);
            }
            if let Some(other) = split_tab.filter(|&i| i != self.active) {
                self.poll_tab_external(other);
            }
        }
        let still_pollable = if focused {
            self.tabs.get(self.active).is_some_and(Self::is_tab_pollable)
                || split_tab.and_then(|i| self.tabs.get(i)).is_some_and(Self::is_tab_pollable)
        } else {
            self.tabs.iter().any(Self::is_tab_pollable)
        };
        if still_pollable {
            ctx.request_repaint_after(interval);
        }
    }

    /// Position is unavailable on Wayland (and some compositors report no rects at all),
    /// so each is tracked independently and size falls back to the content area.
    fn track_geometry(&mut self, ctx: &Context) {
        let (outer, inner) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
        let size = inner.map_or_else(|| ctx.content_rect().size(), |r| r.size());
        self.geometry = (outer.map(|r| r.min.into()), Some(size.into()));
    }

    fn is_preview_page(&self, ctx: &Context) -> bool {
        let tab_mode = if !self.focus && self.page.is_none() && preview::available(self.tab()) {
            self.tab().view_mode
        } else {
            app_io::editor_settings::ViewMode::Edit
        };
        tab_mode == app_io::editor_settings::ViewMode::Preview
            || (tab_mode == app_io::editor_settings::ViewMode::Split
                && cfg!(target_os = "android")
                && ctx.content_rect().width() < 600.0)
    }

    fn visible_split_tab(&self, ctx: &Context) -> Option<usize> {
        if self.split_editor && !self.focus && self.page.is_none() && !self.is_preview_page(ctx) {
            self.split_tab_index()
        } else {
            None
        }
    }

    pub(super) fn split_tab_index(&self) -> Option<usize> {
        if self.tabs.len() < 2 || self.split.target == super::SplitTarget::SameTab {
            return None;
        }
        if let super::SplitTarget::Tab(uid) = self.split.target {
            if let Some(i) = self.tabs.iter().position(|t| t.uid == uid).filter(|&i| i != self.active) {
                return Some(i);
            }
        }
        Some((self.active + 1) % self.tabs.len())
    }

    fn active_page_title(&self) -> Option<std::borrow::Cow<'static, str>> {
        match self.page.as_ref()? {
            super::Page::Viewer => self.viewer_title().map(std::borrow::Cow::Owned),
            super::Page::Settings => Some(crate::i18n::tr("tabs.page.settings_title", "Settings")),
            super::Page::Welcome => Some(crate::i18n::tr("tabs.page.welcome_title", "Welcome")),
            super::Page::ExtDetails(id) => Some(std::borrow::Cow::Owned(ext_display_name(id))),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            super::Page::GitDiff(id) => self.git_diff_title(*id).map(std::borrow::Cow::Owned),
        }
    }

    fn update_title(&mut self, ctx: &Context) {
        if let Some(page_title) = self.active_page_title() {
            if matches_title(&self.last_title, "", &page_title) {
                return;
            }
            let title = format!("{page_title} — Drin");
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
            return;
        }
        let tab = self.tab();
        let prefix = if tab.is_dirty() { "● " } else { "" };
        if let Some(name) = tab.path().and_then(std::path::Path::file_name) {
            let name = name.to_string_lossy();
            if matches_title(&self.last_title, prefix, &name) {
                return;
            }
            let title = format!("{prefix}{name} — Drin");
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        } else {
            if matches_untitled_title(&self.last_title, prefix, tab.untitled_n) {
                return;
            }
            let title = format!("{prefix}Untitled {} — Drin", tab.untitled_n);
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

fn matches_title(current: &str, prefix: &str, name: &str) -> bool {
    current.strip_prefix(prefix).and_then(|s| s.strip_suffix(" — Drin")) == Some(name)
}

fn matches_untitled_title(current: &str, prefix: &str, n: u32) -> bool {
    let Some(rest) = current.strip_prefix(prefix).and_then(|s| s.strip_suffix(" — Drin")) else {
        return false;
    };
    rest.strip_prefix("Untitled ").and_then(|d| d.parse::<u32>().ok()) == Some(n)
}

fn has_active_spelling_provider(spell_check: bool) -> bool {
    if !spell_check {
        return false;
    }
    #[cfg(feature = "plugins")]
    {
        crate::ext::runtime().is_some_and(|r| r.has_provider(extensions::manifest::ProviderKind::Spelling))
    }
    #[cfg(not(feature = "plugins"))]
    {
        false
    }
}

struct SuggestCache {
    ext: String,
    enabled_builtins: Vec<String>,
    dismissed_suggestions: Vec<String>,
    runtime_key: (u64, u64),
    suggestion: Option<crate::builtins::Suggestion>,
}

fn cached_suggest_any(
    ctx: &Context,
    window_key: app_shell::WindowKey,
    path: &std::path::Path,
    settings: &app_io::Settings,
) -> Option<crate::builtins::Suggestion> {
    let ext = path.extension().and_then(|e| e.to_str())?;
    let runtime_key = crate::ext::runtime_key();
    let id = egui::Id::unique(("drin-ext-suggest-cache", window_key));
    let hit = ctx.data(|d| {
        d.get_temp::<std::sync::Arc<SuggestCache>>(id).and_then(|c| {
            (c.ext == ext
                && c.runtime_key == runtime_key
                && c.enabled_builtins == settings.enabled_builtins
                && c.dismissed_suggestions == settings.dismissed_suggestions)
                .then(|| c.suggestion.clone())
        })
    });
    if let Some(suggestion) = hit {
        return suggestion;
    }
    let suggestion = crate::builtins::suggest_any(path, settings);
    let entry = std::sync::Arc::new(SuggestCache {
        ext: ext.to_owned(),
        enabled_builtins: settings.enabled_builtins.clone(),
        dismissed_suggestions: settings.dismissed_suggestions.clone(),
        runtime_key,
        suggestion: suggestion.clone(),
    });
    ctx.data_mut(|d| d.insert_temp(id, entry));
    suggestion
}

#[cfg(feature = "plugins")]
fn ext_display_name(id: &str) -> String {
    crate::builtins::by_id(id)
        .map(|b| b.name.to_owned())
        .or_else(|| crate::ext::runtime().and_then(|r| r.display_name(id)))
        .unwrap_or_else(|| id.to_owned())
}

#[cfg(not(feature = "plugins"))]
fn ext_display_name(id: &str) -> String {
    crate::builtins::by_id(id).map_or_else(|| id.to_owned(), |b| b.name.to_owned())
}

#[cfg(feature = "plugins")]
fn ext_has_failure() -> bool {
    crate::ext::runtime().is_some_and(|r| r.has_failure())
}

#[cfg(not(feature = "plugins"))]
fn ext_has_failure() -> bool {
    false
}

/// Horizontal padding for centered full-page Markdown reading column (`MAX_COLUMN = 820px`).
fn reading_column_pad(avail_w: f32) -> f32 {
    const MAX_COLUMN: f32 = 820.0;
    let min_pad = if cfg!(target_os = "android") || avail_w < 600.0 { 12.0 } else { 24.0 };
    ((avail_w - MAX_COLUMN) * 0.5).max(min_pad).min(((avail_w - 120.0) * 0.5).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_column_pad_centers_desktop_and_stays_compact_on_narrow() {
        assert_eq!(reading_column_pad(1920.0), 550.0);
        assert!(reading_column_pad(840.0) >= 20.0);
        assert_eq!(reading_column_pad(500.0), 12.0);
        assert_eq!(reading_column_pad(100.0), 0.0);
    }

    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    #[test]
    fn git_worktree_change_blocks_shortcuts_and_focus_escape() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        w.focus = true;
        w.git_worktree.force_confirming_for_test = true;
        assert!(w.has_modal_overlay());
        let ctx = Context::default();
        let mut settings = app_io::Settings::default();
        let sh = Shared {
            settings: &mut settings,
            spawn: &mut Vec::new(),
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let mut actions = Actions::new();
        let events = vec![
            egui::Event::Key {
                key: egui::Key::N,
                physical_key: Some(egui::Key::N),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            },
            egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events,
                focused: true,
                ..Default::default()
            },
            |ui| w.collect_shortcuts(ui.ctx(), &sh, &mut actions),
        );
        out.textures_delta.clear();
        assert!(actions.is_empty(), "shortcuts must be blocked while confirming git worktree change: {actions:?}");
        assert!(w.focus, "Focus-mode Esc must be blocked while confirming git worktree change");
    }

    #[test]
    fn modal_overlays_prevent_find_bar_and_compare_view_from_consuming_escape() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [1000.0, 700.0]));
        w.welcome_dismissed = true;
        w.page = None;
        w.tab_mut().replace_text("alpha\nbeta\n");
        let old = editor_core::Buffer::from_text_normalizing("alpha\nbeta\n");
        let new = editor_core::Buffer::from_text_normalizing("alpha\ngamma\n");
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let ctx = Context::default();
        let esc = || egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut run_frame = |w: &mut EditorWindow, settings: &mut app_io::Settings, events: Vec<egui::Event>| {
            let mut esc_remaining = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let mut sh = Shared {
                        settings,
                        spawn: &mut spawn,
                        quitting: false,
                        request_quit: false,
                        dirty_paths: &[],
                        other_document_bytes: 0,
                    };
                    w.ui(ui, &mut sh);
                    esc_remaining = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
                },
            );
            out.textures_delta.clear();
            esc_remaining
        };

        // 1. Command Palette open: Esc closes palette only; compare_view and find_bar remain open.
        w.find.open(false, None);
        w.compare = Some(super::super::compare_view::CompareView::build("a → b", &old, &new).unwrap());
        w.palette.open();
        run_frame(&mut w, &mut settings, vec![]);
        run_frame(&mut w, &mut settings, vec![esc()]);
        assert!(!w.palette.open, "palette should close on Esc");
        assert!(w.compare.is_some(), "compare_view must stay open when palette handles Esc");
        assert!(w.find.visible, "find_bar must stay open when palette handles Esc");

        // 2. Modal prompt open: Esc closes prompt only; compare_view and find_bar remain open.
        w.prompt = Some(Prompt::CloseWindow);
        run_frame(&mut w, &mut settings, vec![]);
        run_frame(&mut w, &mut settings, vec![esc()]);
        assert!(w.prompt.is_none(), "prompt should close on Esc");
        assert!(w.compare.is_some(), "compare_view must stay open when prompt handles Esc");
        assert!(w.find.visible, "find_bar must stay open when prompt handles Esc");

        // 3. App-level quit_prompt active: neither compare_view nor find_bar consumes Esc.
        w.quit_prompt = true;
        run_frame(&mut w, &mut settings, vec![]);
        let esc_remaining = run_frame(&mut w, &mut settings, vec![esc()]);
        assert!(esc_remaining, "Esc must remain unconsumed for the app-level quit prompt");
        assert!(w.compare.is_some(), "compare_view must stay open while quit_prompt is active");
        assert!(w.find.visible, "find_bar must stay open while quit_prompt is active");

        // 4. Once overlays clear, Esc closes compare_view first, then find_bar on the next Esc.
        w.quit_prompt = false;
        run_frame(&mut w, &mut settings, vec![esc()]);
        assert!(w.compare.is_none(), "compare_view should close on Esc when no modal overlay is open");
        assert!(w.find.visible, "find_bar should stay open while compare_view consumes Esc");
        run_frame(&mut w, &mut settings, vec![esc()]);
        assert!(!w.find.visible, "find_bar should close on Esc once compare_view is gone");
    }

    #[test]
    fn split_preview_panel_keeps_stable_width_and_settles_to_idle() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [1000.0, 700.0]));
        w.welcome_dismissed = true;
        w.page = None;
        w.tab_mut().format = formats::registry::by_id("markdown").unwrap();
        w.tab_mut().replace_text("# Heading\n\nSome paragraph content.\n\n");
        w.tab_mut().view_mode = app_io::editor_settings::ViewMode::Split;

        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);

        let mut widths = Vec::new();
        let mut calm = 0;
        let mut settled = false;
        for i in 0..15 {
            let mut panel_width = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
                    time: Some(i as f64 / 60.0),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let preview_id = ui.scope_id().with("preview");
                    let mut sh = Shared {
                        settings: &mut settings,
                        spawn: &mut spawn,
                        quitting: false,
                        request_quit: false,
                        dirty_paths: &[],
                        other_document_bytes: 0,
                    };
                    w.ui(ui, &mut sh);
                    panel_width = egui::panel::PanelState::load(ui, preview_id).map(|s| s.outer_rect.width());
                },
            );
            out.textures_delta.clear();
            if let Some(pw) = panel_width {
                widths.push(pw);
            }
            let delay =
                out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            if delay > std::time::Duration::from_millis(100) {
                calm += 1;
                if calm >= 2 {
                    settled = true;
                }
            } else {
                calm = 0;
            }
        }
        assert!(settled, "split preview window must settle cleanly to idle");
        assert!(widths.len() >= 10, "expected preview PanelState widths across frames: {widths:?}");
        let base = widths[1];
        for (idx, width) in widths.iter().enumerate().skip(2) {
            assert!(
                (width - base).abs() < 0.1,
                "split preview panel drifted on frame {idx}: base={base}, width={width}, all={widths:?}"
            );
        }
    }

    #[test]
    fn split_preview_scroll_syncs_editor_without_oscillation() {
        let _serial = perfkit::serial();
        let mut md = String::new();
        for i in 0..120 {
            use std::fmt::Write;
            writeln!(md, "## Section {i}\n\nSome paragraph content for section {i}.\n").unwrap();
        }
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [1000.0, 700.0]));
        w.welcome_dismissed = true;
        w.page = None;
        w.tab_mut().format = formats::registry::by_id("markdown").unwrap();
        w.tab_mut().replace_text(&md);
        w.tab_mut().view_mode = app_io::editor_settings::ViewMode::Split;

        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);

        let mut t = 0.0;
        let mut run_events = |w: &mut EditorWindow,
                              settings: &mut app_io::Settings,
                              time: f64,
                              events: Vec<egui::Event>|
         -> (std::time::Duration, Option<egui::Rect>) {
            let mut preview_rect = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
                    time: Some(time),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let preview_id = ui.scope_id().with("preview");
                    let mut sh = Shared {
                        settings,
                        spawn: &mut spawn,
                        quitting: false,
                        request_quit: false,
                        dirty_paths: &[],
                        other_document_bytes: 0,
                    };
                    w.ui(ui, &mut sh);
                    if let Some(state) = egui::panel::PanelState::load(ui, preview_id) {
                        preview_rect = Some(state.outer_rect);
                    }
                },
            );
            out.textures_delta.clear();
            let delay =
                out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            (delay, preview_rect)
        };

        let mut last_preview_rect = None;
        for _ in 0..4 {
            t += 0.05;
            last_preview_rect = run_events(&mut w, &mut settings, t, vec![]).1;
        }
        let preview_center = last_preview_rect.expect("preview panel state").center();
        t += 0.05;
        run_events(
            &mut w,
            &mut settings,
            t,
            vec![
                egui::Event::PointerMoved(preview_center),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -18.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ],
        );

        let mut calm = 0;
        let mut settled = false;
        for _ in 0..20 {
            t += 0.05;
            if run_events(&mut w, &mut settings, t, vec![]).0 > std::time::Duration::from_millis(100) {
                calm += 1;
                if calm >= 3 {
                    settled = true;
                    break;
                }
            } else {
                calm = 0;
            }
        }
        assert!(settled, "preview-driven editor scroll must settle without oscillation");
        assert!(
            w.tab().editor_scroll.y > 50.0,
            "expected scrolling preview to scroll editor, got {}",
            w.tab().editor_scroll.y
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn borderless_resize_hit_detects_all_edges_and_corners_and_ignores_interior() {
        use egui::{pos2, vec2, CursorIcon, Rect, ResizeDirection};
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        assert_eq!(
            borderless_resize_hit(r, pos2(1.0, 1.0)),
            Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(799.0, 1.0)),
            Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(1.0, 599.0)),
            Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(799.0, 599.0)),
            Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(2.0, 300.0)),
            Some((ResizeDirection::West, CursorIcon::ResizeHorizontal))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(798.0, 300.0)),
            Some((ResizeDirection::East, CursorIcon::ResizeHorizontal))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(400.0, 2.0)),
            Some((ResizeDirection::North, CursorIcon::ResizeVertical))
        );
        assert_eq!(
            borderless_resize_hit(r, pos2(400.0, 598.0)),
            Some((ResizeDirection::South, CursorIcon::ResizeVertical))
        );
        assert_eq!(borderless_resize_hit(r, pos2(400.0, 300.0)), None);
        assert_eq!(borderless_resize_hit(r, pos2(780.0, 15.0)), None);
    }

    #[test]
    fn secondary_sidebar_keeps_stable_width_across_frames_without_drift() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [1000.0, 700.0]));
        let mut settings =
            app_io::Settings { show_secondary_sidebar: true, secondary_sidebar_width: 340.0, ..Default::default() };
        let mut spawn = Vec::new();
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);

        let mut widths = Vec::new();
        for i in 0..12 {
            let mut panel_width = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
                    time: Some(i as f64 / 60.0),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let sec_id = ui.scope_id().with("secondary-sidebar");
                    let mut sh = Shared {
                        settings: &mut settings,
                        spawn: &mut spawn,
                        quitting: false,
                        request_quit: false,
                        dirty_paths: &[],
                        other_document_bytes: 0,
                    };
                    w.ui(ui, &mut sh);
                    panel_width = egui::panel::PanelState::load(ui, sec_id).map(|s| s.outer_rect.width());
                },
            );
            out.textures_delta.clear();
            if let Some(pw) = panel_width {
                widths.push(pw);
            }
        }
        assert!(widths.len() >= 10, "expected secondary sidebar widths: {widths:?}");
        let base = widths[1];
        for (idx, width) in widths.iter().enumerate().skip(2) {
            assert!(
                (width - base).abs() < 0.1,
                "secondary sidebar drifted on frame {idx}: base={base}, width={width}, all={widths:?}"
            );
        }
    }

    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    #[test]
    fn source_control_in_secondary_and_primary_sidebars_never_drifts_width() {
        let _serial = perfkit::serial();
        struct ResetRuntime;
        impl Drop for ResetRuntime {
            fn drop(&mut self) {
                crate::ext::set_runtime(None);
            }
        }
        let _reset = ResetRuntime;
        let dir = tempfile::tempdir().unwrap();
        let runtime = extensions::Runtime::start(extensions::StartOptions {
            root: Some(dir.path().to_owned()),
            builtin_git: true,
            ..extensions::StartOptions::default()
        });
        crate::ext::set_runtime(Some(runtime));
        let head = "a".repeat(40);
        let status = git_companion::Status {
            repository: serde_json::from_str(r#"{"worktree":[0,0],"git_dir":[0,0],"common_dir":[0,0]}"#).unwrap(),
            worktree_root: dir.path().to_path_buf(),
            branch: "main".into(),
            ahead: 1,
            behind: 0,
            head: Some(head.clone()),
            merge: None,
            changes: (0..15)
                .map(|i| git_companion::Change {
                    path: format!("crates/app-ui/src/panels/file_{i}.rs").into_bytes(),
                    index: if i < 3 { b'M' } else { b'.' },
                    worktree: b'M',
                    untracked: false,
                    conflicted: false,
                    conflict: None,
                    repository: false,
                })
                .collect(),
            truncated: false,
        };
        let history: Vec<git_companion::Commit> = (0..12)
            .map(|i| git_companion::Commit {
                id: format!("{:040x}", i + 1),
                parents: if i + 1 < 12 { vec![format!("{:040x}", i + 2)] } else { Vec::new() },
                author: "Runepad dev".into(),
                date: "2026-12-09".into(),
                summary: format!("feat(ui): very long commit summary line number {i} to test horizontal overflow"),
                refs: if i == 0 { vec!["main".into(), "origin/main".into()] } else { Vec::new() },
            })
            .collect();

        for (slot_name, is_secondary, init_w, ppp) in [
            ("secondary-320-1x", true, 320.0, 1.0f32),
            ("secondary-220-1x", true, 220.0, 1.0),
            ("secondary-320-1.25x", true, 320.0, 1.25),
            ("secondary-320-1.5x", true, 320.0, 1.5),
            ("primary-280-1.25x", false, 280.0, 1.25),
        ] {
            let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [1100.0, 720.0]));
            w.side.tree.set_root(dir.path().to_owned());
            w.side.git.seed_review(
                git_companion::Status {
                    repository: status.repository.clone(),
                    worktree_root: status.worktree_root.clone(),
                    branch: status.branch.clone(),
                    ahead: status.ahead,
                    behind: status.behind,
                    head: status.head.clone(),
                    merge: status.merge.clone(),
                    changes: status
                        .changes
                        .iter()
                        .map(|c| git_companion::Change {
                            path: c.path.clone(),
                            index: c.index,
                            worktree: c.worktree,
                            untracked: c.untracked,
                            conflicted: c.conflicted,
                            conflict: c.conflict.clone(),
                            repository: c.repository,
                        })
                        .collect(),
                    truncated: false,
                },
                history
                    .iter()
                    .map(|c| git_companion::Commit {
                        id: c.id.clone(),
                        parents: c.parents.clone(),
                        author: c.author.clone(),
                        date: c.date.clone(),
                        summary: c.summary.clone(),
                        refs: c.refs.clone(),
                    })
                    .collect(),
            );
            let mut settings = app_io::Settings {
                show_sidebar: !is_secondary,
                show_secondary_sidebar: is_secondary,
                primary_sidebar_width: init_w,
                secondary_sidebar_width: init_w,
                ..Default::default()
            };
            settings.view_locations.insert(
                "source-control".into(),
                if is_secondary { app_io::settings::DockSlot::Secondary } else { app_io::settings::DockSlot::Primary },
            );
            w.secondary_view = std::borrow::Cow::Borrowed("source-control");
            w.side.mode = crate::panels::side::SideMode::SourceControl;
            let mut spawn = Vec::new();
            let ctx = Context::default();
            ctx.set_pixels_per_point(ppp);
            crate::theme::install_fonts(&ctx);

            let mut widths = Vec::new();
            let mut saw_scm = false;
            let panel_key = if is_secondary { "secondary-sidebar" } else { "sidebar" };
            for i in 0..15 {
                let mut panel_width = None;
                let pointer_x = if is_secondary { 1100.0 - init_w * 0.5 } else { init_w * 0.5 };
                let events = if i == 3 {
                    vec![egui::Event::PointerMoved(egui::pos2(pointer_x, 300.0))]
                } else if i == 5 {
                    vec![egui::Event::PointerMoved(egui::pos2(pointer_x, 520.0))]
                } else if i == 7 {
                    // Simulate clicking inside the Commit Graph area
                    vec![
                        egui::Event::PointerMoved(egui::pos2(pointer_x, 520.0)),
                        egui::Event::PointerButton {
                            pos: egui::pos2(pointer_x, 520.0),
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::PointerButton {
                            pos: egui::pos2(pointer_x, 520.0),
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]
                } else {
                    Vec::new()
                };
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 720.0))),
                        time: Some(i as f64 / 60.0),
                        focused: true,
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let pid = ui.scope_id().with(panel_key);
                        let mut sh = Shared {
                            settings: &mut settings,
                            spawn: &mut spawn,
                            quitting: false,
                            request_quit: false,
                            dirty_paths: &[],
                            other_document_bytes: 0,
                        };
                        w.ui(ui, &mut sh);
                        panel_width = egui::panel::PanelState::load(ui, pid).map(|s| s.outer_rect.width());
                    },
                );
                fn has_text(shape: &egui::epaint::Shape, needle: &str) -> bool {
                    match shape {
                        egui::epaint::Shape::Text(t) => t.galley.text().contains(needle),
                        egui::epaint::Shape::Vec(v) => v.iter().any(|s| has_text(s, needle)),
                        _ => false,
                    }
                }
                if out.shapes.iter().any(|s| has_text(&s.shape, "Commit Graph")) {
                    saw_scm = true;
                }
                out.textures_delta.clear();
                if let Some(pw) = panel_width {
                    widths.push(pw);
                }
            }
            assert!(saw_scm, "{slot_name}: Source Control Commit Graph was never rendered!");
            assert!(widths.len() >= 10, "{slot_name}: expected widths, got {widths:?}");
            let base = widths[0];
            for (idx, width) in widths.iter().enumerate().skip(1) {
                assert!(
                    (width - base).abs() < 0.01 && (width - init_w).abs() < 0.01,
                    "{slot_name} Source Control sidebar drifted/expanded on frame {idx}: init={init_w}, base={base}, width={width}, all={widths:?}"
                );
            }
        }
    }

    #[test]
    fn ctrl_scroll_and_ctrl_zero_resize_editor_code_and_render_distinct_heights() {
        let _serial = perfkit::serial();
        let size = egui::vec2(1000.0, 640.0);
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [size.x, size.y]));
        w.tabs[0].replace_text(
            "#![cfg_attr(not(debug_assertions), windows_subsystem = \"windows\")]\n\n\
             fn main() -> Result<(), Box<dyn std::error::Error>> {\n\
                 let args: Vec<String> = std::env::args().skip(1).collect();\n\
                 println!(\"Drin editor font QA: {:?}\", args);\n\
                 Ok(())\n\
             }\n",
        );
        w.page = None;
        let mut settings = app_io::Settings {
            font_size: 8.0,
            ui_zoom: 1.0,
            show_sidebar: true,
            show_secondary_sidebar: false,
            ..Default::default()
        };
        let mut spawn = Vec::new();
        let ctx = Context::default();
        crate::theme::apply(&ctx, &settings);
        let mut last_style = (settings.font_size.to_bits(), settings.ui_zoom.to_bits());
        #[cfg(feature = "dev-tools")]
        let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba);
        let mut time = 0.0_f64;

        let mut run_frame = |w: &mut EditorWindow,
                             settings: &mut app_io::Settings,
                             events: Vec<egui::Event>,
                             png: Option<&str>|
         -> (Vec<String>, Option<f32>, Option<f32>, Option<f32>) {
            time += 0.05;
            let wanted = (settings.font_size.to_bits(), settings.ui_zoom.to_bits());
            if wanted != last_style {
                crate::theme::apply(&ctx, settings);
                crate::theme::reset_font_atlas(&ctx);
                last_style = wanted;
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_style(ctx.style_of(ctx.theme()));
                    let mut sh = Shared {
                        settings,
                        spawn: &mut spawn,
                        quitting: false,
                        request_quit: false,
                        dirty_paths: &[],
                        other_document_bytes: 0,
                    };
                    w.ui(ui, &mut sh);
                },
            );
            let mut found = Vec::new();
            let mut code_row_h: Option<f32> = None;
            let mut menu_h: Option<f32> = None;
            let mut status_h: Option<f32> = None;
            fn inspect(
                shape: &egui::epaint::Shape,
                texts: &mut Vec<String>,
                code_h: &mut Option<f32>,
                menu_h: &mut Option<f32>,
                status_h: &mut Option<f32>,
            ) {
                match shape {
                    egui::epaint::Shape::Text(t) => {
                        let s = t.galley.text();
                        texts.push(s.to_owned());
                        if s.contains("fn main()") && !t.galley.rows.is_empty() {
                            *code_h = Some(t.galley.rows[0].height());
                        } else if s == "File" {
                            *menu_h = Some(t.galley.size().y);
                        } else if s.starts_with("Ln ") {
                            *status_h = Some(t.galley.size().y);
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| inspect(s, texts, code_h, menu_h, status_h)),
                    _ => {}
                }
            }
            out.shapes.iter().for_each(|s| inspect(&s.shape, &mut found, &mut code_row_h, &mut menu_h, &mut status_h));
            #[cfg(feature = "dev-tools")]
            {
                let (width, height) = (size.x as usize, size.y as usize);
                let mut pixels = vec![[0u8; 4]; width * height];
                let prims = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
                let mut buffer = softrender::BufferMutRef::new(&mut pixels, width, height);
                renderer.render(&mut buffer, &prims, &out.textures_delta, out.pixels_per_point);
                if let (Some(name), Some(dir)) = (png, std::env::var_os("DRIN_TEST_PNG")) {
                    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                    let file = std::fs::File::create(path).unwrap();
                    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
                    encoder.set_color(png::ColorType::Rgba);
                    encoder.set_depth(png::BitDepth::Eight);
                    let data: Vec<u8> = pixels.iter().flatten().copied().collect();
                    encoder.write_header().unwrap().write_image_data(&data).unwrap();
                }
            }
            #[cfg(not(feature = "dev-tools"))]
            let _ = png;
            out.textures_delta.clear();
            (found, code_row_h, menu_h, status_h)
        };

        let editor_pos = egui::pos2(600.0, 260.0);
        // Step A: Initial 8 px
        let _ = run_frame(&mut w, &mut settings, vec![egui::Event::PointerMoved(editor_pos)], None);
        let (texts_8, h_8, menu_8, status_8) = run_frame(&mut w, &mut settings, vec![], Some("qa_font_8px"));
        let h_8 = h_8.expect("fn main() galley height at 8px");
        let menu_8 = menu_8.expect("File menu height at 8px");
        let status_8 = status_8.expect("status bar height at 8px");
        assert!(texts_8.iter().any(|t| t == "8 px"), "expected 8 px pill in {texts_8:?}");

        // Step B: Ctrl+Scroll UP x 6 notches over editor -> 14 px
        let ctrl_mod = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        for _ in 0..6 {
            let _ = run_frame(
                &mut w,
                &mut settings,
                vec![
                    egui::Event::PointerMoved(editor_pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(0.0, 3.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: ctrl_mod,
                    },
                ],
                None,
            );
        }
        assert!((settings.font_size - 14.0).abs() < 0.01, "expected 14 px after 6 notches, got {}", settings.font_size);
        assert!((settings.ui_zoom - 1.0).abs() < 0.01, "Ctrl+Scroll must not change ui_zoom");
        let _ = run_frame(&mut w, &mut settings, vec![], None);
        let (texts_14, h_14, menu_14, status_14) =
            run_frame(&mut w, &mut settings, vec![], Some("qa_font_14px_after_ctrl_scroll"));
        let h_14 = h_14.expect("fn main() galley height at 14px");
        assert!(!texts_14.iter().any(|t| t == "8 px"), "8 px pill should disappear at default 14px");
        assert!(h_14 > h_8 * 1.5, "14px row height ({h_14}) should be >1.5x 8px height ({h_8})");
        assert!((menu_14.unwrap() - menu_8).abs() < 0.5, "menu chrome must not scale with editor font_size");
        assert!((status_14.unwrap() - status_8).abs() < 0.5, "status chrome must not scale with editor font_size");

        // Step C: Ctrl+Scroll UP x 6 more notches -> 20 px
        for _ in 0..6 {
            let _ = run_frame(
                &mut w,
                &mut settings,
                vec![
                    egui::Event::PointerMoved(editor_pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(0.0, 3.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: ctrl_mod,
                    },
                ],
                None,
            );
        }
        assert!((settings.font_size - 20.0).abs() < 0.01, "expected 20 px, got {}", settings.font_size);
        let _ = run_frame(&mut w, &mut settings, vec![], None);
        let (texts_20, h_20, _, _) = run_frame(&mut w, &mut settings, vec![], Some("qa_font_20px_after_ctrl_scroll"));
        let h_20 = h_20.expect("fn main() galley height at 20px");
        assert!(texts_20.iter().any(|t| t == "20 px"), "expected 20 px pill in {texts_20:?}");
        assert!(h_20 > h_14 * 1.25, "20px row height ({h_20}) should be >1.25x 14px height ({h_14})");

        // Step C2: Max 40 px — verify UI chrome (menu & status bar) remains completely constant!
        settings.font_size = crate::theme::MAX_FONT;
        let _ = run_frame(&mut w, &mut settings, vec![], None);
        let (texts_40, h_40, menu_40, status_40) = run_frame(&mut w, &mut settings, vec![], Some("qa_font_40px"));
        let h_40 = h_40.expect("fn main() galley height at 40px");
        let menu_40 = menu_40.expect("File menu height at 40px");
        let status_40 = status_40.expect("status bar height at 40px");
        assert!(texts_40.iter().any(|t| t == "40 px"), "expected 40 px pill in {texts_40:?}");
        assert!(h_40 > h_20 * 1.5, "40px row height ({h_40}) should be >1.5x 20px ({h_20})");
        assert!(
            (menu_40 - menu_8).abs() < 0.5 && menu_40 <= 20.0,
            "menu chrome swelled at 40px: 8px={menu_8}, 40px={menu_40}"
        );
        assert!(
            (status_40 - status_8).abs() < 0.5 && status_40 <= 20.0,
            "status bar swelled at 40px: 8px={status_8}, 40px={status_40}"
        );

        // Step D: Ctrl+0 resets font_size back to 14 px and ui_zoom to 1.0
        settings.ui_zoom = 1.5;
        let _ = run_frame(
            &mut w,
            &mut settings,
            vec![egui::Event::Key {
                key: egui::Key::Num0,
                physical_key: Some(egui::Key::Num0),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            None,
        );
        assert!((settings.font_size - 14.0).abs() < 0.01, "Ctrl+0 must reset font_size to 14");
        assert!((settings.ui_zoom - 1.0).abs() < 0.01, "Ctrl+0 must reset ui_zoom to 1.0");
        let _ = run_frame(&mut w, &mut settings, vec![], None);
        let (_, h_reset, _, _) = run_frame(&mut w, &mut settings, vec![], Some("qa_font_14px_after_ctrl_zero"));
        let h_reset = h_reset.expect("fn main() galley height after Ctrl+0");
        assert!((h_reset - h_14).abs() < 0.5, "reset height ({h_reset}) should match 14px ({h_14})");
    }
}
