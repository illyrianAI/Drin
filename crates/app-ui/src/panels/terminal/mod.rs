//! Per-window integrated terminal manager: multiple groups, split panes, profiles, Find, and links.

mod colors;
mod find;
mod input;
mod selection;
mod sidebar;
mod view;

use crate::theme;
use app_io::Settings;
use egui::{vec2, RichText, Stroke, Ui};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use terminal::{
    discover_profiles, resolve_cwd, resolve_profile, CursorStyle, DetectedLink, PtySize, ShellProfile, TerminalSession,
    DEFAULT_SCROLLBACK,
};

const MAX_TERMINALS: usize = 8;
const MAX_SPLITS_PER_GROUP: usize = 4;
const DEFAULT_SIDEBAR_W: f32 = 148.0;
const MIN_SIDEBAR_W: f32 = 36.0;
const COMPACT_SIDEBAR_THRESHOLD: f32 = 72.0;
const NARROW_STACK_THRESHOLD: f32 = 300.0;

/// Actions emitted by the terminal panel back to `EditorWindow`.
pub enum TerminalAction {
    OpenFile { path: PathBuf, line: Option<usize>, col: Option<usize> },
    Toast(String),
}

/// One live terminal pane inside a group.
pub(super) struct TerminalPane {
    pub id: u64,
    pub session: TerminalSession,
    pub custom_label: Option<String>,
    pub scroll_offset: usize,
    selection: Option<selection::Selection>,
    pub selecting: bool,
    pub hover_link: Option<DetectedLink>,
    pub hover_link_key: Option<(usize, usize, u64)>,
    pub last_size: PtySize,
    pub last_scrollback_limit: usize,
    visible: Arc<AtomicBool>,
    missed_wake: Arc<AtomicBool>,
    row_cache: view::RowGalleyCache,
}

impl TerminalPane {
    fn clear(&mut self) {
        self.session.clear();
        self.scroll_offset = 0;
        self.selection = None;
        self.selecting = false;
    }

    fn copy_selection(&self, ctx: &egui::Context) -> bool {
        let Some(selected) = &self.selection else { return false };
        let Some(text) = self.session.with_state(|st| selected.text(&st.grid)) else { return false };
        if !text.is_empty() {
            ctx.copy_text(text);
        }
        true
    }

    pub(super) fn display_title(&self) -> String {
        if let Some(ref custom) = self.custom_label {
            return custom.clone();
        }
        let osc_title = self.session.with_state(|st| st.grid.title.clone());
        if let Some(title) = osc_title.filter(|t| !t.trim().is_empty()) {
            return shorten_shell_title(&title);
        }
        self.session.profile.label.clone()
    }
}

/// Turns verbose OS paths emitted as OSC titles (e.g. `C:\WINDOWS\...\powershell.exe`) into a short label.
fn shorten_shell_title(raw: &str) -> String {
    let trimmed = raw.trim();
    let looks_like_path = trimmed.contains('\\') || trimmed.starts_with('/');
    if looks_like_path {
        if let Some(last) = trimmed.rsplit(['\\', '/']).find(|seg| !seg.is_empty()) {
            let stem = last.strip_suffix(".exe").or_else(|| last.strip_suffix(".EXE")).unwrap_or(last);
            if !stem.is_empty() {
                return stem.to_owned();
            }
        }
    }
    trimmed.to_owned()
}

/// One terminal group containing 1..=4 side-by-side split panes.
pub(super) struct TerminalGroup {
    pub panes: Vec<TerminalPane>,
    pub active_pane: usize,
}

/// Manages all terminal sessions for one `EditorWindow`.
pub struct TerminalManager {
    pub(super) groups: Vec<TerminalGroup>,
    pub(super) active_group: usize,
    next_id: u64,
    pub(super) find: find::TerminalFindState,
    pub(super) renaming: Option<(u64, String)>,
    focus_requested: bool,
    pub has_focus: bool,
    profiles_cache: Option<Vec<ShellProfile>>,
    sidebar_width: f32,
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            active_group: 0,
            next_id: 0,
            find: find::TerminalFindState::default(),
            renaming: None,
            focus_requested: false,
            has_focus: false,
            profiles_cache: None,
            sidebar_width: DEFAULT_SIDEBAR_W,
        }
    }
}

impl TerminalManager {
    pub fn total_panes(&self) -> usize {
        self.groups.iter().map(|g| g.panes.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn request_focus(&mut self) {
        self.focus_requested = true;
    }

    pub fn profiles(&mut self) -> &[ShellProfile] {
        self.profiles_cache.get_or_insert_with(discover_profiles)
    }

    /// Ensures at least one terminal exists, spawning the default profile if empty.
    pub fn ensure_one(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        workspace: Option<&Path>,
        active_file: Option<&Path>,
    ) -> Result<(), String> {
        if self.groups.is_empty() {
            self.new_terminal(ctx, settings, None, workspace, active_file)?;
        }
        Ok(())
    }

    /// Spawns a new terminal group with `profile_id` (or the user's configured default).
    pub fn new_terminal(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        profile_id: Option<&str>,
        workspace: Option<&Path>,
        active_file: Option<&Path>,
    ) -> Result<(), String> {
        if self.total_panes() >= MAX_TERMINALS {
            return Err(format!("Maximum of {MAX_TERMINALS} terminals reached."));
        }
        let pane = self.spawn_pane(ctx, settings, profile_id, resolve_cwd(workspace, active_file))?;
        self.groups.push(TerminalGroup { panes: vec![pane], active_pane: 0 });
        self.active_group = self.groups.len() - 1;
        self.focus_requested = true;
        Ok(())
    }

    /// Splits the active (or specified) terminal group with a side-by-side pane.
    pub fn split_terminal(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        group_idx: Option<usize>,
        workspace: Option<&Path>,
        active_file: Option<&Path>,
    ) -> Result<(), String> {
        if self.groups.is_empty() {
            return self.new_terminal(ctx, settings, None, workspace, active_file);
        }
        if self.total_panes() >= MAX_TERMINALS {
            return Err(format!("Maximum of {MAX_TERMINALS} terminals reached."));
        }
        let g_idx = group_idx.unwrap_or(self.active_group).min(self.groups.len() - 1);
        if self.groups[g_idx].panes.len() >= MAX_SPLITS_PER_GROUP {
            return Err(format!("Maximum of {MAX_SPLITS_PER_GROUP} split panes per terminal group."));
        }
        let cwd = self.groups[g_idx]
            .panes
            .get(self.groups[g_idx].active_pane)
            .map(|p| p.session.current_cwd())
            .unwrap_or_else(|| resolve_cwd(workspace, active_file));
        let pane = self.spawn_pane(ctx, settings, None, cwd)?;
        let group = &mut self.groups[g_idx];
        group.panes.push(pane);
        group.active_pane = group.panes.len() - 1;
        self.active_group = g_idx;
        self.focus_requested = true;
        Ok(())
    }

    pub fn kill_active(&mut self) {
        if self.groups.is_empty() {
            return;
        }
        let g_idx = self.active_group.min(self.groups.len() - 1);
        let p_idx = self.groups[g_idx].active_pane;
        self.kill_pane(g_idx, p_idx);
    }

    pub fn kill_pane(&mut self, g_idx: usize, p_idx: usize) {
        let Some(group) = self.groups.get_mut(g_idx) else { return };
        if p_idx < group.panes.len() {
            group.panes.remove(p_idx);
            if group.panes.is_empty() {
                self.groups.remove(g_idx);
                if self.active_group >= self.groups.len() {
                    self.active_group = self.groups.len().saturating_sub(1);
                }
            } else if group.active_pane >= group.panes.len() {
                group.active_pane = group.panes.len() - 1;
            }
        }
    }

    pub fn kill_all(&mut self) {
        self.groups.clear();
        self.active_group = 0;
        self.has_focus = false;
        self.find.close();
    }

    pub fn clear_active(&mut self) {
        if let Some(pane) = self.active_pane_mut() {
            pane.clear();
        }
    }

    pub fn focus_next(&mut self) {
        if self.groups.is_empty() {
            return;
        }
        let g = &mut self.groups[self.active_group];
        if g.active_pane + 1 < g.panes.len() {
            g.active_pane += 1;
        } else {
            self.active_group = (self.active_group + 1) % self.groups.len();
            self.groups[self.active_group].active_pane = 0;
        }
        self.focus_requested = true;
    }

    pub fn focus_prev(&mut self) {
        if self.groups.is_empty() {
            return;
        }
        let g = &mut self.groups[self.active_group];
        if g.active_pane > 0 {
            g.active_pane -= 1;
        } else {
            self.active_group = if self.active_group == 0 { self.groups.len() - 1 } else { self.active_group - 1 };
            let last = self.groups[self.active_group].panes.len().saturating_sub(1);
            self.groups[self.active_group].active_pane = last;
        }
        self.focus_requested = true;
    }

    fn active_pane_mut(&mut self) -> Option<&mut TerminalPane> {
        let group = self.groups.get_mut(self.active_group)?;
        group.panes.get_mut(group.active_pane)
    }

    fn spawn_pane(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        profile_id: Option<&str>,
        cwd: PathBuf,
    ) -> Result<TerminalPane, String> {
        let configured =
            settings.builtin_setting("drin.terminal", "default_profile").and_then(|v| v.as_str()).unwrap_or("auto");
        let chosen = profile_id.unwrap_or(configured);
        let profile = resolve_profile(chosen).ok_or_else(|| "No compatible shell found on this system.".to_owned())?;
        let scrollback = scrollback_setting(settings);
        let initial_size = PtySize { cols: 100, rows: 24 };
        let wake_ctx = ctx.clone();
        let visible = Arc::new(AtomicBool::new(true));
        let missed_wake = Arc::new(AtomicBool::new(false));
        let wake_vis = Arc::clone(&visible);
        let wake_missed = Arc::clone(&missed_wake);
        let session = TerminalSession::spawn(
            profile,
            cwd,
            initial_size,
            scrollback,
            Arc::new(move || {
                if wake_vis.load(Ordering::Acquire) {
                    wake_ctx.request_repaint();
                } else {
                    wake_missed.store(true, Ordering::Release);
                }
            }),
        )
        .map_err(|e| e.to_string())?;
        self.next_id += 1;
        Ok(TerminalPane {
            id: self.next_id,
            session,
            custom_label: None,
            scroll_offset: 0,
            selection: None,
            selecting: false,
            hover_link: None,
            hover_link_key: None,
            last_size: initial_size,
            last_scrollback_limit: scrollback,
            visible,
            missed_wake,
            row_cache: view::RowGalleyCache::default(),
        })
    }

    /// Draws compact painted terminal toolbar actions inside the panel header bar.
    pub fn show_header_actions(
        &mut self,
        ui: &mut Ui,
        settings: &Settings,
        workspace: Option<&Path>,
        active_file: Option<&Path>,
        out: &mut Vec<TerminalAction>,
    ) {
        ui.spacing_mut().item_spacing.x = 2.0;
        if term_icon_button(ui, "Clear Active Terminal", paint_clear_icon).clicked() {
            self.clear_active();
        }
        if term_icon_button(ui, "Kill Active Terminal", paint_trash_icon).clicked() {
            self.kill_active();
        }
        if term_icon_button(ui, "Split Terminal (Ctrl+Shift+5)", paint_split_icon).clicked() {
            if let Err(e) = self.split_terminal(ui.ctx(), settings, None, workspace, active_file) {
                out.push(TerminalAction::Toast(e));
            }
        }
        // Profile picker dropdown
        let profiles = self.profiles().to_vec();
        let mut launch_profile: Option<String> = None;
        let chevron_resp = term_icon_button(ui, "New Terminal Profile", paint_chevron_down);
        egui::Popup::from_toggle_button_response(&chevron_resp).show(|ui| {
            ui.set_min_width(140.0);
            for prof in &profiles {
                if ui.button(&prof.label).clicked() {
                    launch_profile = Some(prof.id.clone());
                    ui.close();
                }
            }
        });
        if let Some(pid) = launch_profile {
            if let Err(e) = self.new_terminal(ui.ctx(), settings, Some(&pid), workspace, active_file) {
                out.push(TerminalAction::Toast(e));
            }
        }
        if term_icon_button(ui, "New Terminal (Ctrl+Shift+`)", paint_plus_icon).clicked() {
            if let Err(e) = self.new_terminal(ui.ctx(), settings, None, workspace, active_file) {
                out.push(TerminalAction::Toast(e));
            }
        }
    }

    /// Renders the terminal body (active group's split panes + Find bar + resizable right-hand list).
    pub fn show_body(
        &mut self,
        ui: &mut Ui,
        settings: &Settings,
        workspace: Option<&Path>,
        active_file: Option<&Path>,
    ) -> Vec<TerminalAction> {
        let mut out = Vec::new();
        let p = theme::palette(ui);

        // Gate PTY wakes so hidden terminal groups never trigger UI repaints.
        for (gi, group) in self.groups.iter().enumerate() {
            let is_vis_group = gi == self.active_group;
            for pane in &group.panes {
                pane.visible.store(is_vis_group, Ordering::Release);
                if is_vis_group && pane.missed_wake.swap(false, Ordering::AcqRel) {
                    ui.ctx().request_repaint();
                }
            }
        }

        if self.groups.is_empty() {
            if let Err(e) = self.ensure_one(ui.ctx(), settings, workspace, active_file) {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new(e).color(p.danger()));
                });
                return out;
            }
        }

        // Sync live scrollback cap setting
        let scrollback = scrollback_setting(settings);
        let cursor_style = cursor_style_setting(settings);
        let font_size = font_size_setting(settings);

        // Optional Find bar at top of terminal area
        let find_counter = find::show(ui, &mut self.find);

        // Allocate ONE bounded container rect so inner layouts can never expand a parent SidePanel.
        let full_rect = ui.available_rect_before_wrap();
        if full_rect.width() < 20.0 || full_rect.height() < 20.0 {
            return out;
        }
        ui.allocate_rect(full_rect, egui::Sense::hover());

        let total = self.total_panes();
        let narrow = full_rect.width() < NARROW_STACK_THRESHOLD;
        let show_top_switcher = narrow && total > 1;
        let show_right_sidebar = !narrow && (total > 1 || full_rect.width() > 540.0);

        let mut any_focused = false;
        let mut clicked_pane: Option<usize> = None;
        let mut sidebar_action = sidebar::SidebarAction::None;

        let main_rect = if show_top_switcher {
            let strip_h = 24.0;
            let strip_rect = egui::Rect::from_min_size(full_rect.min, vec2(full_rect.width(), strip_h));
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("term-top-switcher")
                    .max_rect(strip_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    ui.shrink_clip_rect(strip_rect);
                    sidebar_action = sidebar::show_compact_strip(ui, self);
                },
            );
            ui.painter().hline(full_rect.x_range(), strip_rect.bottom(), Stroke::new(1.0, p.line));
            egui::Rect::from_min_max(egui::pos2(full_rect.left(), strip_rect.bottom() + 1.0), full_rect.max)
        } else {
            full_rect
        };

        let (body_rect, sidebar_rect) = if show_right_sidebar {
            let divider_w = 6.0;
            let max_sidebar = (main_rect.width() - 140.0 - divider_w).clamp(MIN_SIDEBAR_W, 340.0);
            let sw = self.sidebar_width.clamp(MIN_SIDEBAR_W, max_sidebar);
            let body_right = (main_rect.right() - sw - divider_w).max(main_rect.left() + 60.0);
            let b_rect = egui::Rect::from_min_max(main_rect.min, egui::pos2(body_right, main_rect.bottom()));
            let d_rect = egui::Rect::from_min_max(
                egui::pos2(body_right, main_rect.top()),
                egui::pos2((body_right + divider_w).min(main_rect.right()), main_rect.bottom()),
            );
            let s_rect = egui::Rect::from_min_max(egui::pos2(d_rect.right(), main_rect.top()), main_rect.max);

            let div_resp = ui.interact(d_rect, ui.scope_id().with("term-sidebar-split"), egui::Sense::click_and_drag());
            if div_resp.hovered() || div_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if div_resp.dragged() {
                let dx = div_resp.drag_delta().x;
                if dx.abs() > 0.0 {
                    self.sidebar_width = (self.sidebar_width - dx).clamp(MIN_SIDEBAR_W, max_sidebar);
                }
            }
            if div_resp.double_clicked() {
                self.sidebar_width =
                    if self.sidebar_width <= COMPACT_SIDEBAR_THRESHOLD { DEFAULT_SIDEBAR_W } else { MIN_SIDEBAR_W };
            }
            let line_color = if div_resp.hovered() || div_resp.dragged() { p.accent } else { p.line };
            let line_w = if div_resp.hovered() || div_resp.dragged() { 2.0 } else { 1.0 };
            ui.painter().vline(d_rect.center().x, d_rect.y_range(), Stroke::new(line_w, line_color));

            (b_rect, Some(s_rect))
        } else {
            (main_rect, None)
        };

        // Left: active group's split panes, strictly clipped to `body_rect`.
        if let Some(group) = self.groups.get_mut(self.active_group) {
            let count = group.panes.len().max(1);
            let divider_w = 1.0;
            let total_div = divider_w * (count.saturating_sub(1) as f32);
            let pane_w = ((body_rect.width() - total_div) / count as f32).max(20.0);
            let active_p = group.active_pane.min(count - 1);
            let show_focus_border = count > 1;

            for (idx, pane) in group.panes.iter_mut().enumerate() {
                let x0 = body_rect.left() + (idx as f32) * (pane_w + divider_w);
                if idx > 0 {
                    ui.painter().vline(x0 - divider_w * 0.5, body_rect.y_range(), Stroke::new(1.0, p.line));
                }
                let x1 = if idx + 1 == count { body_rect.right() } else { (x0 + pane_w).min(body_rect.right()) };
                let pane_rect =
                    egui::Rect::from_min_max(egui::pos2(x0, body_rect.top()), egui::pos2(x1, body_rect.bottom()));
                if pane.last_scrollback_limit != scrollback {
                    pane.session.set_scrollback_limit(scrollback);
                    pane.last_scrollback_limit = scrollback;
                }
                let is_active = idx == active_p;
                let req_focus = is_active && self.focus_requested;
                let mut params = view::ViewParams {
                    font_size,
                    cursor_style,
                    is_active_pane: is_active,
                    show_focus_border,
                    workspace_root: workspace,
                    find: &mut self.find,
                };
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .id_salt(("term-pane", pane.id))
                        .max_rect(pane_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        ui.shrink_clip_rect(pane_rect);
                        let (focused, acts) = view::show_pane(ui, pane, &mut params, req_focus);
                        if focused {
                            any_focused = true;
                            if idx != active_p {
                                clicked_pane = Some(idx);
                            }
                        }
                        out.extend(acts);
                    },
                );
            }
            self.focus_requested = false;
        }

        if let Some(rect) = find_counter {
            find::paint_counter(ui, rect, &self.find);
        }

        // Right: resizable VS Code-style terminal list, strictly clipped to `sidebar_rect`.
        if let Some(s_rect) = sidebar_rect {
            let compact = s_rect.width() < COMPACT_SIDEBAR_THRESHOLD;
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("term-sidebar-box")
                    .max_rect(s_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| {
                    ui.shrink_clip_rect(s_rect);
                    sidebar_action = sidebar::show(ui, self, compact);
                },
            );
        }

        if let Some(p_idx) = clicked_pane {
            if let Some(group) = self.groups.get_mut(self.active_group) {
                group.active_pane = p_idx;
                ui.request_repaint();
            }
        }
        self.has_focus = any_focused;

        if !matches!(sidebar_action, sidebar::SidebarAction::None) {
            // Sidebar commands run after the counter and terminal grid have painted.
            ui.request_repaint();
        }
        match sidebar_action {
            sidebar::SidebarAction::None => {}
            sidebar::SidebarAction::Select(g_idx, p_idx) => {
                if g_idx < self.groups.len() {
                    self.active_group = g_idx;
                    self.groups[g_idx].active_pane = p_idx.min(self.groups[g_idx].panes.len().saturating_sub(1));
                    self.focus_requested = true;
                }
            }
            sidebar::SidebarAction::Split(g_idx) => {
                if let Err(e) = self.split_terminal(ui.ctx(), settings, Some(g_idx), workspace, active_file) {
                    out.push(TerminalAction::Toast(e));
                }
            }
            sidebar::SidebarAction::Clear(g_idx, p_idx) => {
                if let Some(pane) = self.groups.get_mut(g_idx).and_then(|g| g.panes.get_mut(p_idx)) {
                    pane.clear();
                }
            }
            sidebar::SidebarAction::Kill(g_idx, p_idx) => {
                self.kill_pane(g_idx, p_idx);
            }
        }

        out
    }
}

fn term_icon_button(ui: &mut Ui, tooltip: &str, paint: fn(&egui::Painter, egui::Pos2, Stroke)) -> egui::Response {
    let p = theme::palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, p.row);
    }
    let color = if resp.hovered() { p.fg } else { p.dim };
    paint(ui.painter(), rect.center(), Stroke::new(1.3, color));
    resp.on_hover_text(tooltip)
}

fn paint_plus_icon(g: &egui::Painter, c: egui::Pos2, s: Stroke) {
    g.line_segment([c + vec2(-4.0, 0.0), c + vec2(4.0, 0.0)], s);
    g.line_segment([c + vec2(0.0, -4.0), c + vec2(0.0, 4.0)], s);
}

fn paint_chevron_down(g: &egui::Painter, c: egui::Pos2, s: Stroke) {
    g.line(vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.8), c + vec2(3.0, -1.5)], s);
}

fn paint_split_icon(g: &egui::Painter, c: egui::Pos2, s: Stroke) {
    g.rect_stroke(egui::Rect::from_center_size(c, vec2(10.0, 9.0)), 1.0, s, egui::StrokeKind::Inside);
    g.line_segment([c + vec2(0.0, -4.5), c + vec2(0.0, 4.5)], s);
}

fn paint_trash_icon(g: &egui::Painter, c: egui::Pos2, s: Stroke) {
    g.line_segment([c + vec2(-4.5, -3.0), c + vec2(4.5, -3.0)], s);
    g.line_segment([c + vec2(-2.0, -4.5), c + vec2(2.0, -4.5)], s);
    g.rect_stroke(egui::Rect::from_min_max(c + vec2(-3.2, -3.0), c + vec2(3.2, 4.5)), 1.0, s, egui::StrokeKind::Inside);
}

fn paint_clear_icon(g: &egui::Painter, c: egui::Pos2, s: Stroke) {
    g.line_segment([c + vec2(-4.5, -3.0), c + vec2(1.5, -3.0)], s);
    g.line_segment([c + vec2(-4.5, 0.0), c + vec2(0.5, 0.0)], s);
    g.line_segment([c + vec2(-4.5, 3.0), c + vec2(0.5, 3.0)], s);
    g.line_segment([c + vec2(2.0, 0.0), c + vec2(5.0, 3.0)], s);
    g.line_segment([c + vec2(5.0, 0.0), c + vec2(2.0, 3.0)], s);
}

fn scrollback_setting(settings: &Settings) -> usize {
    settings
        .builtin_setting("drin.terminal", "scrollback_lines")
        .and_then(|v| v.as_i64())
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(DEFAULT_SCROLLBACK)
        .clamp(500, terminal::MAX_SCROLLBACK)
}

fn cursor_style_setting(settings: &Settings) -> CursorStyle {
    settings
        .builtin_setting("drin.terminal", "cursor_style")
        .and_then(|v| v.as_str())
        .map(CursorStyle::from_setting)
        .unwrap_or(CursorStyle::Block)
}

fn font_size_setting(settings: &Settings) -> f32 {
    let raw = settings.builtin_setting("drin.terminal", "font_size").and_then(|v| v.as_i64()).unwrap_or(0);
    if raw <= 0 {
        (settings.font_size - 1.0).clamp(9.0, 32.0)
    } else {
        (raw as f32).clamp(8.0, 40.0)
    }
}
