//! Dockable workbench views: Explorer, Search, Outline, Source Control, Extensions, Problems, Output.

use super::{extensions::ExtPanelState, file_tree::FileTree, search_panel::SearchPanel};
use crate::actions::{Action, Actions};
use app_io::settings::DockSlot;
use egui::{
    pos2, vec2, Align2, CornerRadius, CursorIcon, FontId, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui,
};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

/// Lightweight descriptor for one open document tab shown in Explorer's "OPEN EDITORS" section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenEditorRow {
    pub index: usize,
    pub title: String,
    pub active: bool,
    pub dirty: bool,
}

/// Every dockable workbench view `(id, display_name)` in default presentation order.
pub const ALL_DOCK_VIEWS: &[(&str, &str)] = &[
    ("files", "Explorer"),
    ("search", "Search"),
    ("outline", "Outline"),
    ("source-control", "Source Control"),
    ("extensions", "Extensions"),
    ("problems", "Problems"),
    ("output", "Output"),
    ("terminal", "Terminal"),
    ("agent", "Gemini Agent"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SideMode {
    #[default]
    Files,
    Search,
    Outline,
    Extensions,
    SourceControl,
}

impl SideMode {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Search => "search",
            Self::Outline => "outline",
            Self::SourceControl => "source-control",
            Self::Extensions => "extensions",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "files" => Some(Self::Files),
            "search" => Some(Self::Search),
            "outline" => Some(Self::Outline),
            "source-control" => Some(Self::SourceControl),
            "extensions" => Some(Self::Extensions),
            _ => None,
        }
    }
}

/// Compact header menu (`…`) allowing any dockable view to be moved between Primary, Secondary, and Bottom docks.
pub fn dock_move_menu(ui: &mut Ui, view_id: Cow<'static, str>, current: DockSlot, actions: &mut Actions) {
    let p = crate::theme::palette(ui);
    ui.menu_button(RichText::new("…").color(p.dim), |ui| {
        if current != DockSlot::Primary
            && ui.button(crate::i18n::tr("dock.move_primary", "Move to Primary Side Bar").as_ref()).clicked()
        {
            actions.push(Action::MoveView { view: view_id.clone(), slot: DockSlot::Primary });
            ui.close();
        }
        if current != DockSlot::Secondary
            && ui.button(crate::i18n::tr("dock.move_secondary", "Move to Secondary Side Bar").as_ref()).clicked()
        {
            actions.push(Action::MoveView { view: view_id.clone(), slot: DockSlot::Secondary });
            ui.close();
        }
        if current != DockSlot::Bottom
            && ui.button(crate::i18n::tr("dock.move_bottom", "Move to Bottom Panel").as_ref()).clicked()
        {
            actions.push(Action::MoveView { view: view_id.clone(), slot: DockSlot::Bottom });
            ui.close();
        }
        ui.separator();
        if ui.button(crate::i18n::tr("dock.reset_locations", "Reset Panel Locations").as_ref()).clicked() {
            actions.push(Action::ResetPanelLocations);
            ui.close();
        }
    });
}

fn view_header_title(view_id: &str) -> std::borrow::Cow<'static, str> {
    match view_id {
        "files" => crate::i18n::tr("side.explorer", "EXPLORER"),
        "search" => crate::i18n::tr("side.find_in_files", "FIND IN FILES"),
        "outline" => crate::i18n::tr("side.outline", "OUTLINE"),
        "source-control" => crate::i18n::tr("scm.title", "SOURCE CONTROL"),
        "extensions" => crate::i18n::tr("side.extensions", "EXTENSIONS"),
        "problems" => crate::i18n::tr("side.problems", "PROBLEMS"),
        "output" => crate::i18n::tr("side.output", "OUTPUT"),
        _ => crate::i18n::tr("side.explorer", "EXPLORER"),
    }
}

#[derive(Default)]
pub struct SideState {
    pub mode: SideMode,
    pub tree: FileTree,
    pub search: SearchPanel,
    pub ext: ExtPanelState,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    pub(crate) git: super::source_control::State,
    root_initialised: bool,
    open_editors_expanded: bool,
    pub caret_line: Option<usize>,
}

impl SideState {
    /// Adopts the remembered workspace folder the first time it is seen.
    pub fn init_root(&mut self, remembered: Option<&Path>) {
        if !self.root_initialised {
            self.root_initialised = true;
            if let Some(dir) = remembered.filter(|d| d.is_dir()) {
                self.tree.set_root(dir.to_owned());
            }
        }
    }

    pub fn show_search(&mut self) {
        self.mode = SideMode::Search;
        self.search.focus = true;
    }

    /// Renders any dockable view (`"files"`, `"search"`, `"outline"`, `"source-control"`, `"extensions"`,
    /// `"problems"`, `"output"`) inside Primary, Secondary, or Bottom dock.
    ///
    /// For `Primary` and `Secondary`, draws the compact header (title, view actions, and `dock_move_menu`) above a
    /// separator. For `Bottom`, renders the view body directly so the bottom panel's own tab bar owns the header.
    #[allow(clippy::too_many_arguments)]
    pub fn show_dock_view(
        &mut self,
        ui: &mut Ui,
        view_id: &str,
        slot: DockSlot,
        active_file: Option<&Path>,
        open_editors: &[OpenEditorRow],
        dirty_paths: &[PathBuf],
        settings: &app_io::Settings,
        outline: &[super::outline::OutlineRow],
        problems: &[super::problems::ProblemItem],
        ext_log: &mut super::ext_log::ExtLogState,
        actions: &mut Actions,
    ) {
        let p = crate::theme::palette(ui);
        let view_cow: Cow<'static, str> = ALL_DOCK_VIEWS
            .iter()
            .find(|(id, _)| *id == view_id)
            .map_or_else(|| Cow::Owned(view_id.to_owned()), |(id, _)| Cow::Borrowed(*id));
        ui.vertical(|ui| {
            if slot != DockSlot::Bottom {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    let title = view_header_title(view_id);
                    let title_resp = ui.add(
                        egui::Label::new(RichText::new(title.as_ref()).size(10.5).strong().color(p.dim))
                            .sense(egui::Sense::click_and_drag()),
                    );
                    super::dock_drop::start_drag(ui, &title_resp, view_cow.clone(), slot);
                    ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                        dock_move_menu(ui, view_cow.clone(), slot, actions);
                        if view_id == "extensions" {
                            #[cfg(feature = "plugins")]
                            super::extensions::show_header_actions(ui, &mut self.ext, settings, actions);
                        } else if view_id == "source-control" {
                            #[cfg(all(
                                any(target_os = "linux", target_os = "windows", target_os = "macos"),
                                feature = "plugins"
                            ))]
                            self.git.show_header_actions(ui);
                        }
                    });
                });
                ui.separator();
            }
            match view_id {
                "files" => self.show_mode(
                    SideMode::Files,
                    ui,
                    active_file,
                    open_editors,
                    dirty_paths,
                    settings,
                    outline,
                    actions,
                ),
                "search" => self.show_mode(
                    SideMode::Search,
                    ui,
                    active_file,
                    open_editors,
                    dirty_paths,
                    settings,
                    outline,
                    actions,
                ),
                "outline" => {
                    self.show_mode(
                        SideMode::Outline,
                        ui,
                        active_file,
                        open_editors,
                        dirty_paths,
                        settings,
                        outline,
                        actions,
                    );
                }
                "extensions" => {
                    self.show_mode(
                        SideMode::Extensions,
                        ui,
                        active_file,
                        open_editors,
                        dirty_paths,
                        settings,
                        outline,
                        actions,
                    );
                }
                "source-control" => {
                    self.show_mode(
                        SideMode::SourceControl,
                        ui,
                        active_file,
                        open_editors,
                        dirty_paths,
                        settings,
                        outline,
                        actions,
                    );
                }
                "problems" => super::problems::show(ui, problems, actions),
                "output" => {
                    if super::ext_log::show(ui, ext_log) && slot == DockSlot::Bottom {
                        actions.push(Action::Run(crate::commands::Command::ToggleBottomPanel));
                    }
                }
                _ => self.show_mode(
                    SideMode::Files,
                    ui,
                    active_file,
                    open_editors,
                    dirty_paths,
                    settings,
                    outline,
                    actions,
                ),
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_mode(
        &mut self,
        mode: SideMode,
        ui: &mut Ui,
        active_file: Option<&Path>,
        open_editors: &[OpenEditorRow],
        dirty_paths: &[PathBuf],
        settings: &app_io::Settings,
        outline: &[super::outline::OutlineRow],
        actions: &mut Actions,
    ) {
        match mode {
            SideMode::Files => {
                show_open_editors(ui, open_editors, &mut self.open_editors_expanded, actions);
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                {
                    self.tree.git = crate::ext::runtime()
                        .filter(|runtime| runtime.has_git_provider())
                        .and_then(|_| self.git.explorer_decorations());
                }
                self.tree.show(ui, active_file, actions);
            }
            SideMode::Search => {
                let root = self.tree.root.clone().or_else(|| active_file.and_then(Path::parent).map(Path::to_owned));
                self.search.show(ui, root.as_deref(), dirty_paths, actions);
                if let Some(text) = self.search.take_open_results() {
                    actions.push(Action::OpenScratchTab { text });
                }
            }
            SideMode::Outline => super::outline::show_with_caret(ui, outline, self.caret_line, actions),
            SideMode::Extensions => super::extensions::show(ui, &mut self.ext, settings, actions),
            SideMode::SourceControl => {
                #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
                self.git.show(ui, dirty_paths, actions);
            }
        }
    }
}

/// Renders Explorer's collapsible "OPEN EDITORS" header and bounded scrollable list of open document tabs.
fn show_open_editors(ui: &mut Ui, open_editors: &[OpenEditorRow], expanded: &mut bool, actions: &mut Actions) {
    if open_editors.is_empty() {
        return;
    }
    const HEADER_H: f32 = 22.0;
    const ROW_H: f32 = 22.0;
    const MAX_LIST_H: f32 = 140.0;

    let p = crate::theme::palette(ui);
    let avail_w = ui.available_width().max(1.0);
    let (header_rect, _) = ui.allocate_exact_size(vec2(avail_w, HEADER_H), Sense::hover());
    let header_resp = ui
        .interact(header_rect, ui.scope_id().with("open-editors-header"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if header_resp.hovered() {
        ui.painter().rect_filled(header_rect, CornerRadius::same(3), p.row);
    }
    if header_resp.clicked() {
        *expanded = !*expanded;
    }

    // Painted `>` / `v` chevron (no font glyph required).
    let chev_c = pos2(header_rect.left() + 8.0, header_rect.center().y);
    let chev_stroke = Stroke::new(1.3, if header_resp.hovered() { p.fg } else { p.dim });
    if *expanded {
        ui.painter().line_segment([chev_c + vec2(-3.0, -1.5), chev_c + vec2(0.0, 1.5)], chev_stroke);
        ui.painter().line_segment([chev_c + vec2(0.0, 1.5), chev_c + vec2(3.0, -1.5)], chev_stroke);
    } else {
        ui.painter().line_segment([chev_c + vec2(-1.5, -3.0), chev_c + vec2(1.5, 0.0)], chev_stroke);
        ui.painter().line_segment([chev_c + vec2(1.5, 0.0), chev_c + vec2(-1.5, 3.0)], chev_stroke);
    }

    // Count badge pill on the right.
    let count_galley = ui.painter().layout_no_wrap(open_editors.len().to_string(), FontId::monospace(10.0), p.dim);
    let badge_w = (count_galley.size().x + 10.0).max(18.0);
    let badge_h = 15.0;
    let badge_rect = Rect::from_center_size(
        pos2(header_rect.right() - badge_w * 0.5 - 4.0, header_rect.center().y),
        vec2(badge_w, badge_h),
    );
    let label_left = (header_rect.left() + 18.0).min(header_rect.right());
    let label_right = (badge_rect.left() - 6.0).max(label_left);
    let label_clip = Rect::from_min_max(pos2(label_left, header_rect.top()), pos2(label_right, header_rect.bottom()));
    ui.painter_at(label_clip).text(
        pos2(label_left, header_rect.center().y),
        Align2::LEFT_CENTER,
        "OPEN EDITORS",
        FontId::proportional(10.5),
        p.dim,
    );
    let badge_fill = if header_resp.hovered() { p.bg } else { p.row };
    let bp = ui.painter_at(header_rect);
    bp.rect_filled(badge_rect, CornerRadius::same(8), badge_fill);
    bp.rect_stroke(badge_rect, CornerRadius::same(8), Stroke::new(1.0, p.line), StrokeKind::Inside);
    bp.galley(badge_rect.center() - count_galley.size() * 0.5, count_galley, p.dim);

    if *expanded {
        ui.add_space(2.0);
        ScrollArea::vertical()
            .id_salt("explorer-open-editors")
            .max_height(MAX_LIST_H)
            .auto_shrink([false, true])
            .show_rows(ui, ROW_H, open_editors.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in &open_editors[range] {
                    let row_w = ui.available_width().max(1.0);
                    let (rect, _) = ui.allocate_exact_size(vec2(row_w, ROW_H), Sense::hover());
                    // Register row hit-test before close button so the close button wins clicks inside its rect.
                    let row_resp = ui
                        .interact(rect, ui.scope_id().with(("open-editor-row", row.index)), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    let row_hovered = ui.rect_contains_pointer(rect);
                    if row.active {
                        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row_active());
                        ui.painter().line_segment(
                            [pos2(rect.left() + 1.0, rect.top() + 3.0), pos2(rect.left() + 1.0, rect.bottom() - 3.0)],
                            Stroke::new(2.0, p.accent),
                        );
                    } else if row_hovered {
                        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
                    }

                    let close_rect =
                        Rect::from_center_size(pos2(rect.right() - 10.0, rect.center().y), vec2(16.0, 16.0));
                    super::file_icons::paint_for_path(
                        ui.painter(),
                        Rect::from_center_size(pos2(rect.left() + 14.0, rect.center().y), vec2(12.0, 12.0)),
                        std::path::Path::new(&row.title),
                        p,
                    );
                    let text_left = (rect.left() + 24.0).min(rect.right());
                    let text_right = (close_rect.left() - 4.0).max(text_left);
                    let text_clip = Rect::from_min_max(pos2(text_left, rect.top()), pos2(text_right, rect.bottom()));
                    let fg = if row.active || row_hovered { p.fg } else { p.dim };
                    ui.painter_at(text_clip).text(
                        pos2(text_left, rect.center().y),
                        Align2::LEFT_CENTER,
                        &row.title,
                        FontId::proportional(12.0),
                        fg,
                    );

                    let mut closed = false;
                    if row_hovered {
                        let cresp = ui
                            .interact(close_rect, ui.scope_id().with(("open-editor-close", row.index)), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Close");
                        if cresp.hovered() {
                            ui.painter().rect_filled(close_rect, CornerRadius::same(3), p.row_active());
                        }
                        let c = close_rect.center();
                        let stroke = Stroke::new(1.2, if cresp.hovered() { p.fg } else { p.dim });
                        ui.painter().line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], stroke);
                        ui.painter().line_segment([c + vec2(3.0, -3.0), c + vec2(-3.0, 3.0)], stroke);
                        if cresp.clicked() {
                            actions.push(Action::CloseTab(row.index));
                            closed = true;
                        }
                    } else if row.dirty {
                        ui.painter().circle_filled(close_rect.center(), 2.8, p.accent);
                    }

                    if !closed && row_resp.clicked() {
                        actions.push(Action::Activate(row.index));
                    }
                }
            });
    }
    ui.separator();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_mode_ids_round_trip() {
        for mode in
            [SideMode::Files, SideMode::Search, SideMode::Outline, SideMode::SourceControl, SideMode::Extensions]
        {
            assert_eq!(SideMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(SideMode::from_id("problems"), None);
        assert_eq!(SideMode::from_id("output"), None);
        assert_eq!(SideMode::from_id("unknown"), None);
    }
}
