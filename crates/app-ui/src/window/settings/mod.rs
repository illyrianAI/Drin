//! The Settings view (View -> Settings, Ctrl+,): sticky search/filter header, section rail,
//! miniature theme cards, scoped editor overrides, shortcuts table, and live-bound controls.

pub(super) mod editor;
mod rows;
pub(crate) mod shortcuts;
mod theme_cards;

pub(crate) use rows::toggle;

use crate::{
    actions::Actions,
    app::preferences::Status as SaveStatus,
    i18n::{self, tr},
    theme,
};
use app_io::Settings;
use egui::{pos2, vec2, Align2, CornerRadius, FontId, Key, Margin, RichText, Sense, Stroke, Ui};
use std::borrow::Cow;

/// Sections in the left navigation list, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Appearance,
    Editor,
    PreviewAndSidebar,
    Workspace,
    KeyboardShortcuts,
    Extensions,
    SafetyAndPrivacy,
    About,
}

impl Section {
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Editor,
        Self::PreviewAndSidebar,
        Self::Workspace,
        Self::KeyboardShortcuts,
        Self::Extensions,
        Self::SafetyAndPrivacy,
        Self::About,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Editor => "Editor",
            Self::PreviewAndSidebar => "Preview and sidebar",
            Self::Workspace => "Workspace",
            Self::KeyboardShortcuts => "Keyboard shortcuts",
            Self::Extensions => "Extensions",
            Self::SafetyAndPrivacy => "Safety and privacy",
            Self::About => "About",
        }
    }

    pub fn title(self) -> Cow<'static, str> {
        let key = match self {
            Self::Appearance => "settings.sec.appearance",
            Self::Editor => "settings.sec.editor",
            Self::PreviewAndSidebar => "settings.sec.preview",
            Self::Workspace => "settings.sec.workspace",
            Self::KeyboardShortcuts => "settings.sec.shortcuts",
            Self::Extensions => "settings.sec.extensions",
            Self::SafetyAndPrivacy => "settings.sec.safety",
            Self::About => "settings.sec.about",
        };
        tr(key, self.label())
    }

    pub fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[i.saturating_sub(1)]
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[(i + 1).min(Self::ALL.len() - 1)]
    }
}

/// Identifier of every setting row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionId {
    Theme,
    Language,
    UiZoom,
    FontSize,
    WordWrap,
    ShowWhitespace,
    TrimTrailingWhitespaceOnSave,
    InsertFinalNewline,
    FormatOnSave,
    StickyScroll,
    Indentation,
    TabWidth,
    CenteredLayout,
    Rulers,
    LineNumbers,
    SmartTyping,
    SpellCheck,
    DefaultViewMode,
    ShowSidebar,
    SidebarSide,
    ShowSecondarySidebar,
    ShowBottomPanel,
    ShowBreadcrumbs,
    ShowActivityBar,
    ShowStatusBar,
    ShowResourceUsage,
    WorkspaceFolder,
    RecentFiles,
    DeveloperMode,
    InstalledExtensions,
    Network,
    RecoveryJournal,
    SafeMode,
    About,
}

impl OptionId {
    const fn i18n_keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Theme => ("settings.opt.theme.title", "settings.opt.theme.help"),
            Self::Language => ("settings.opt.language.title", "settings.opt.language.help"),
            Self::UiZoom => ("settings.opt.ui_zoom.title", "settings.opt.ui_zoom.help"),
            Self::FontSize => ("settings.opt.font_size.title", "settings.opt.font_size.help"),
            Self::ShowWhitespace => ("settings.opt.show_whitespace.title", "settings.opt.show_whitespace.help"),
            Self::TrimTrailingWhitespaceOnSave => (
                "settings.opt.trim_trailing_whitespace_on_save.title",
                "settings.opt.trim_trailing_whitespace_on_save.help",
            ),
            Self::InsertFinalNewline => {
                ("settings.opt.insert_final_newline.title", "settings.opt.insert_final_newline.help")
            }
            Self::FormatOnSave => ("settings.opt.format_on_save.title", "settings.opt.format_on_save.help"),
            Self::StickyScroll => ("settings.opt.sticky_scroll.title", "settings.opt.sticky_scroll.help"),
            Self::Indentation => ("settings.opt.indentation.title", "settings.opt.indentation.help"),
            Self::TabWidth => ("settings.opt.tab_width.title", "settings.opt.tab_width.help"),
            Self::CenteredLayout => ("settings.opt.centered_layout.title", "settings.opt.centered_layout.help"),
            Self::Rulers => ("settings.opt.rulers.title", "settings.opt.rulers.help"),
            Self::WordWrap => ("settings.opt.word_wrap.title", "settings.opt.word_wrap.help"),
            Self::LineNumbers => ("settings.opt.line_numbers.title", "settings.opt.line_numbers.help"),
            Self::SmartTyping => ("settings.opt.smart_typing.title", "settings.opt.smart_typing.help"),
            Self::SpellCheck => ("settings.opt.spell_check.title", "settings.opt.spell_check.help"),
            Self::DefaultViewMode => ("settings.opt.default_view_mode.title", "settings.opt.default_view_mode.help"),
            Self::ShowSidebar => ("settings.opt.show_sidebar.title", "settings.opt.show_sidebar.help"),
            Self::SidebarSide => ("settings.opt.sidebar_side.title", "settings.opt.sidebar_side.help"),
            Self::ShowSecondarySidebar => {
                ("settings.opt.show_secondary_sidebar.title", "settings.opt.show_secondary_sidebar.help")
            }
            Self::ShowBottomPanel => ("settings.opt.show_bottom_panel.title", "settings.opt.show_bottom_panel.help"),
            Self::ShowBreadcrumbs => ("settings.opt.show_breadcrumbs.title", "settings.opt.show_breadcrumbs.help"),
            Self::ShowActivityBar => ("settings.opt.show_activity_bar.title", "settings.opt.show_activity_bar.help"),
            Self::ShowStatusBar => ("settings.opt.show_status_bar.title", "settings.opt.show_status_bar.help"),
            Self::ShowResourceUsage => {
                ("settings.opt.show_resource_usage.title", "settings.opt.show_resource_usage.help")
            }
            Self::WorkspaceFolder => ("settings.opt.workspace_folder.title", "settings.opt.workspace_folder.help"),
            Self::RecentFiles => ("settings.opt.recent_files.title", "settings.opt.recent_files.help"),
            Self::DeveloperMode => ("settings.opt.developer_mode.title", "settings.opt.developer_mode.help"),
            Self::InstalledExtensions => {
                ("settings.opt.installed_extensions.title", "settings.opt.installed_extensions.help")
            }
            Self::Network => ("settings.opt.network.title", "settings.opt.network.help"),
            Self::RecoveryJournal => ("settings.opt.recovery_journal.title", "settings.opt.recovery_journal.help"),
            Self::SafeMode => ("settings.opt.safe_mode.title", "settings.opt.safe_mode.help"),
            Self::About => ("settings.opt.about.title", "settings.opt.about.help"),
        }
    }

    fn editor(self) -> bool {
        matches!(
            self,
            Self::WordWrap
                | Self::LineNumbers
                | Self::SmartTyping
                | Self::SpellCheck
                | Self::ShowWhitespace
                | Self::TrimTrailingWhitespaceOnSave
                | Self::InsertFinalNewline
                | Self::FormatOnSave
                | Self::Indentation
                | Self::TabWidth
        )
    }
}

/// Static metadata for one setting row, used for both rendering and search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionMeta {
    pub id: OptionId,
    pub section: Section,
    pub title: &'static str,
    pub help: &'static str,
}

impl OptionMeta {
    pub fn display_title(&self) -> Cow<'static, str> {
        tr(self.id.i18n_keys().0, self.title)
    }

    pub fn display_help(&self) -> Cow<'static, str> {
        tr(self.id.i18n_keys().1, self.help)
    }

    pub fn display_help_for(&self, ctx: &egui::Context) -> Cow<'static, str> {
        let base = self.display_help();
        match self.id {
            OptionId::UiZoom => {
                let s =
                    crate::keybindings::replace_shortcut_hint(ctx, &base, "Ctrl+=", crate::commands::Command::ZoomIn);
                let s = crate::keybindings::replace_shortcut_hint(ctx, &s, "Ctrl+-", crate::commands::Command::ZoomOut);
                Cow::Owned(crate::keybindings::replace_shortcut_hint(
                    ctx,
                    &s,
                    "Ctrl+0",
                    crate::commands::Command::ZoomReset,
                ))
            }
            OptionId::FontSize => Cow::Owned(crate::keybindings::replace_shortcut_hint(
                ctx,
                &base,
                "Ctrl+0",
                crate::commands::Command::ZoomReset,
            )),
            OptionId::ShowSidebar => Cow::Owned(crate::keybindings::replace_shortcut_hint(
                ctx,
                &base,
                "Ctrl+B",
                crate::commands::Command::ToggleSidebar,
            )),
            _ => base,
        }
    }
}

pub const ALL_OPTIONS: &[OptionMeta] = &[
    OptionMeta {
        id: OptionId::Theme,
        section: Section::Appearance,
        title: "Theme",
        help: "Extension themes appear here once installed.",
    },
    OptionMeta {
        id: OptionId::Language,
        section: Section::Appearance,
        title: "Language",
        help: "Display language for menus, settings and panels. Extension locale packs appear here.",
    },
    OptionMeta {
        id: OptionId::UiZoom,
        section: Section::Appearance,
        title: "Interface zoom",
        help: "Scale menus, panels, and settings (75% to 200%). Ctrl+= / Ctrl+- zoom; Ctrl+0 resets.",
    },
    OptionMeta {
        id: OptionId::FontSize,
        section: Section::Appearance,
        title: "Font size",
        help: "Editor text (8 to 40 px). Ctrl+Scroll in editor zooms; Ctrl+0 resets.",
    },
    OptionMeta {
        id: OptionId::WordWrap,
        section: Section::Editor,
        title: "Word wrap",
        help: "Wrap long lines to fit the editor.",
    },
    OptionMeta { id: OptionId::LineNumbers, section: Section::Editor, title: "Line numbers", help: "Show the gutter." },
    OptionMeta {
        id: OptionId::SmartTyping,
        section: Section::Editor,
        title: "Smart typing",
        help: "Auto-close brackets, step over a typed closer, indent on Enter, pair-aware Backspace.",
    },
    OptionMeta {
        id: OptionId::SpellCheck,
        section: Section::Editor,
        title: "Spell check",
        help: "Underline misspellings when an extension provides a dictionary.",
    },
    OptionMeta {
        id: OptionId::ShowWhitespace,
        section: Section::Editor,
        title: "Show whitespace",
        help: "Mark spaces and tabs in the editor.",
    },
    OptionMeta {
        id: OptionId::StickyScroll,
        section: Section::Editor,
        title: "Sticky scroll",
        help: "Pin enclosing headings and scope headers at the top of the editor while scrolling.",
    },
    OptionMeta {
        id: OptionId::TrimTrailingWhitespaceOnSave,
        section: Section::Editor,
        title: "Trim trailing whitespace on save",
        help: "Remove trailing spaces and tabs from every line when you save a file.",
    },
    OptionMeta {
        id: OptionId::InsertFinalNewline,
        section: Section::Editor,
        title: "Insert final newline on save",
        help: "Ensure non-empty files end with a trailing newline when you save.",
    },
    OptionMeta {
        id: OptionId::FormatOnSave,
        section: Section::Editor,
        title: "Format on save",
        help: "Run built-in document formatting on explicit save when the file parses cleanly.",
    },
    OptionMeta {
        id: OptionId::Indentation,
        section: Section::Editor,
        title: "Indentation",
        help: "Choose spaces or tabs when adding an indentation level.",
    },
    OptionMeta {
        id: OptionId::TabWidth,
        section: Section::Editor,
        title: "Tab width",
        help: "Columns per tab or space indentation level.",
    },
    OptionMeta {
        id: OptionId::CenteredLayout,
        section: Section::Editor,
        title: "Centered Editor Layout",
        help: "Center single-pane editors at a comfortable reading width on wide windows.",
    },
    OptionMeta {
        id: OptionId::Rulers,
        section: Section::Editor,
        title: "Column Rulers",
        help: "Draw subtle vertical guide lines at the chosen character columns.",
    },
    OptionMeta {
        id: OptionId::DefaultViewMode,
        section: Section::PreviewAndSidebar,
        title: "Default view mode",
        help: "Opening mode for previewable files when their format extension is enabled.",
    },
    OptionMeta {
        id: OptionId::ShowSidebar,
        section: Section::PreviewAndSidebar,
        title: "Show sidebar",
        help: "The explorer, search, outline and extensions views (Ctrl+B).",
    },
    OptionMeta {
        id: OptionId::SidebarSide,
        section: Section::PreviewAndSidebar,
        title: "Primary side bar position",
        help: "Place the primary side bar on the left or right; the secondary side bar sits opposite.",
    },
    OptionMeta {
        id: OptionId::ShowSecondarySidebar,
        section: Section::PreviewAndSidebar,
        title: "Show secondary side bar",
        help: "Show a second dockable side bar opposite the primary side bar.",
    },
    OptionMeta {
        id: OptionId::ShowBottomPanel,
        section: Section::PreviewAndSidebar,
        title: "Show bottom panel",
        help: "Show the bottom panel for Problems, Output, and docked views.",
    },
    OptionMeta {
        id: OptionId::ShowBreadcrumbs,
        section: Section::PreviewAndSidebar,
        title: "Show breadcrumbs",
        help: "Show clickable path and symbol breadcrumbs above the editor.",
    },
    OptionMeta {
        id: OptionId::ShowActivityBar,
        section: Section::PreviewAndSidebar,
        title: "Show activity bar",
        help: "Show the vertical icon rail beside the primary side bar.",
    },
    OptionMeta {
        id: OptionId::ShowStatusBar,
        section: Section::PreviewAndSidebar,
        title: "Show status bar",
        help: "Show the bottom status bar with cursor, encoding, and diagnostics.",
    },
    OptionMeta {
        id: OptionId::ShowResourceUsage,
        section: Section::PreviewAndSidebar,
        title: "Show RAM and CPU",
        help: "Sample resident memory and CPU every 5 s in the status bar. Turn off to avoid background wakes.",
    },
    OptionMeta {
        id: OptionId::WorkspaceFolder,
        section: Section::Workspace,
        title: "Workspace folder",
        help: "Root folder shown in the Explorer and searched by Find in Folder.",
    },
    OptionMeta {
        id: OptionId::RecentFiles,
        section: Section::Workspace,
        title: "Recent files",
        help: "Up to 15 files, newest first.",
    },
    OptionMeta {
        id: OptionId::DeveloperMode,
        section: Section::Extensions,
        title: "Developer mode",
        help: "Load unpacked packages that reload on change. Shown with a DEV badge.",
    },
    OptionMeta {
        id: OptionId::InstalledExtensions,
        section: Section::Extensions,
        title: "Installed extensions",
        help: "Manage installed .dpx packages in the Extensions sidebar.",
    },
    OptionMeta {
        id: OptionId::Network,
        section: Section::SafetyAndPrivacy,
        title: "Network",
        help: "Drin never opens a network connection and has no telemetry.",
    },
    OptionMeta {
        id: OptionId::RecoveryJournal,
        section: Section::SafetyAndPrivacy,
        title: "Recovery journal",
        help: "Drin periodically writes local recovery copies. Large documents may be skipped.",
    },
    OptionMeta {
        id: OptionId::SafeMode,
        section: Section::SafetyAndPrivacy,
        title: "Safe mode",
        help: "Start with drin --safe-mode to skip every extension.",
    },
    OptionMeta {
        id: OptionId::About,
        section: Section::About,
        title: "About Drin",
        help: "Settings are saved atomically to settings.json in your config folder.",
    },
];

/// Splits out `@modified` filter tokens from a search query.
fn parse_query(raw: &str) -> (String, bool) {
    let mut has_modified = false;
    let mut terms = Vec::new();
    for token in raw.split_whitespace() {
        if token.eq_ignore_ascii_case("@modified") {
            has_modified = true;
        } else {
            terms.push(token);
        }
    }
    (terms.join(" "), has_modified)
}

/// Returns every option whose title, help text, or section name matches `query` (case-insensitive).
pub fn visible_options(query: &str) -> Vec<&'static OptionMeta> {
    let (cleaned, _) = parse_query(query);
    let q = cleaned.trim().to_lowercase();
    if q.is_empty() {
        return ALL_OPTIONS.iter().collect();
    }
    ALL_OPTIONS
        .iter()
        .filter(|o| {
            o.title.to_lowercase().contains(&q)
                || o.help.to_lowercase().contains(&q)
                || o.section.label().to_lowercase().contains(&q)
                || o.display_title().to_lowercase().contains(&q)
                || o.display_help().to_lowercase().contains(&q)
                || o.section.title().to_lowercase().contains(&q)
        })
        .collect()
}

/// UI state for the Settings page (selected section and live search query).
#[derive(Default)]
pub struct SettingsState {
    pub section: Section,
    pub query: String,
    pub focus_search: bool,
    pub shortcuts: shortcuts::ShortcutEditor,
    pub scope: app_io::editor_settings::EditorScope,
    pub modified_only: bool,
    override_error: bool,
    pub save_status: SaveStatus,
    pub journal_unavailable: bool,
}

impl SettingsState {
    /// Selects the Keyboard Shortcuts section and filters Settings to `cmd`.
    pub fn focus_shortcut(&mut self, cmd: crate::commands::Command) {
        self.section = Section::KeyboardShortcuts;
        self.modified_only = false;
        self.override_error = false;
        self.shortcuts.cancel();
        self.query = crate::commands::ALL
            .iter()
            .find(|info| info.command == cmd)
            .map(|info| crate::i18n::command_label(cmd, info.label).into_owned())
            .unwrap_or_default();
        self.focus_search = true;
    }
}

/// Draws the Settings view with a sticky full-width search/filter header above the sidebar/body split,
/// collapsing the sidebar to a section dropdown on narrow viewports (`< 560 px`).
pub fn show_page(
    ui: &mut Ui,
    state: &mut SettingsState,
    s: &mut Settings,
    actions: &mut Actions,
    doc: &editor::DocumentScope,
) {
    let p = theme::palette(ui);
    if !ui.ctx().egui_wants_keyboard_input() && state.query.trim().is_empty() {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
            let prev = state.section.prev();
            if prev != state.section {
                state.section = prev;
                state.override_error = false;
            }
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
            let next = state.section.next();
            if next != state.section {
                state.section = next;
                state.override_error = false;
            }
        }
    }

    let (text_query, has_modified_tag) = parse_query(&state.query);
    let searching = !text_query.is_empty() || has_modified_tag;
    let effective_modified_only = state.modified_only || has_modified_tag;
    let matches = if searching { visible_options(&text_query) } else { Vec::new() };
    let result_count = if searching {
        let opt_count = matches
            .iter()
            .filter(|meta| !effective_modified_only || option_modified(s, doc, state.scope, meta.id))
            .count();
        let sc_count = state.shortcuts.match_count(ui.ctx(), s, &text_query, effective_modified_only);
        Some(opt_count + sc_count)
    } else {
        None
    };

    let total_modified = total_modified_count(s, doc, state.scope);
    let resettable =
        if searching { total_modified } else { section_modified_count(state.section, s, doc, state.scope) };
    let show_scope =
        (!searching && state.section == Section::Editor) || (searching && matches.iter().any(|o| o.id.editor()));

    let full = ui.available_rect_before_wrap();
    let narrow = full.width() < 560.0;

    ui.scope_builder(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::top_down(i18n::leading())), |ui| {
        // 1. Sticky full-width top header bar.
        egui::Frame::new().fill(p.surface).inner_margin(Margin::symmetric(if narrow { 12 } else { 16 }, 10)).show(
            ui,
            |ui| {
                ui.set_width(ui.available_width().max(0.0));
                if narrow {
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), 28.0),
                        i18n::horizontal(egui::Align::Center),
                        |ui| draw_search_box(ui, state, result_count),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let mut picked = false;
                        egui::ComboBox::from_id_salt("settings-section-select")
                            .selected_text(state.section.title())
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                for sec in Section::ALL {
                                    if ui.selectable_label(state.section == sec, sec.title()).clicked() {
                                        if state.section != sec {
                                            state.override_error = false;
                                        }
                                        state.section = sec;
                                        picked = true;
                                    }
                                }
                            });
                        if picked {
                            state.query.clear();
                        }
                        draw_header_controls(
                            ui,
                            state,
                            s,
                            actions,
                            doc,
                            searching,
                            has_modified_tag,
                            total_modified,
                            resettable,
                        );
                    });
                } else {
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), 32.0),
                        i18n::opposite_horizontal(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            draw_save_status(ui, state.save_status);
                            if resettable > 0
                                && rows::ghost_button(ui, &tr("settings.reset_all", "Reset all")).clicked()
                            {
                                reset_current(state, s, actions, doc, searching);
                            }
                            if modified_pill(ui, effective_modified_only, total_modified).clicked() {
                                toggle_modified_filter(state, has_modified_tag);
                            }
                            ui.allocate_ui_with_layout(
                                vec2(ui.available_width(), 28.0),
                                i18n::horizontal(egui::Align::Center),
                                |ui| {
                                    draw_search_box(ui, state, result_count);
                                },
                            );
                        },
                    );
                }
            },
        );

        let header_bottom = ui.cursor().top();
        ui.painter().line_segment(
            [pos2(full.left(), header_bottom), pos2(full.right(), header_bottom)],
            Stroke::new(1.0, p.line),
        );
        ui.add_space(1.0);

        let below = ui.available_rect_before_wrap();
        if narrow {
            let inner = below.shrink2(vec2(12.0, 10.0));
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(i18n::leading())),
                |ui| {
                    draw_sticky_subbar(ui, state, s, doc, show_scope);
                    draw_body_pane(
                        ui,
                        state,
                        s,
                        actions,
                        doc,
                        searching,
                        &text_query,
                        effective_modified_only,
                        &matches,
                    );
                },
            );
            return;
        }

        // 2. Wide mode: left nav rail + right body split.
        let nav_w = 216.0_f32.min(below.width() * 0.32);
        let rtl = i18n::is_rtl();
        let (nav_rect, body_rect, divider) = if rtl {
            let divider = below.right() - nav_w;
            (
                egui::Rect::from_min_max(pos2(divider, below.top()), below.max),
                egui::Rect::from_min_max(below.min, pos2(divider - 1.0, below.bottom())),
                divider,
            )
        } else {
            let divider = below.left() + nav_w;
            (
                egui::Rect::from_min_max(below.min, pos2(divider, below.bottom())),
                egui::Rect::from_min_max(pos2(divider + 1.0, below.top()), below.max),
                divider,
            )
        };

        ui.painter().rect_filled(nav_rect, CornerRadius::ZERO, p.surface);
        ui.painter()
            .line_segment([pos2(divider, below.top()), pos2(divider, below.bottom())], Stroke::new(1.0, p.line));

        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(nav_rect.shrink2(vec2(10.0, 12.0)))
                .layout(egui::Layout::top_down(i18n::leading())),
            |ui| {
                ui.spacing_mut().scroll.floating = false;
                egui::ScrollArea::vertical().id_salt("settings-nav").auto_shrink([false, false]).show(ui, |ui| {
                    for sec in Section::ALL {
                        let selected = !searching && state.section == sec;
                        let has_mod = section_modified_count(sec, s, doc, state.scope) > 0;
                        if nav_button(ui, sec, selected, has_mod).clicked() {
                            if state.section != sec {
                                state.override_error = false;
                            }
                            state.section = sec;
                            state.query.clear();
                        }
                    }
                });
            },
        );

        let mut body_inner = body_rect.shrink2(vec2(24.0, 14.0));
        let content_w = body_inner.width().clamp(0.0, 800.0);
        if rtl {
            body_inner.min.x = body_inner.right() - content_w;
        } else {
            body_inner.max.x = body_inner.left() + content_w;
        }
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(body_inner).layout(egui::Layout::top_down(i18n::leading())),
            |ui| {
                draw_sticky_subbar(ui, state, s, doc, show_scope);
                draw_body_pane(ui, state, s, actions, doc, searching, &text_query, effective_modified_only, &matches);
            },
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_header_controls(
    ui: &mut Ui,
    state: &mut SettingsState,
    s: &mut Settings,
    actions: &mut Actions,
    doc: &editor::DocumentScope,
    searching: bool,
    has_modified_tag: bool,
    total_modified: usize,
    resettable: usize,
) {
    let effective = state.modified_only || has_modified_tag;
    if modified_pill(ui, effective, total_modified).clicked() {
        toggle_modified_filter(state, has_modified_tag);
    }
    if resettable > 0 && rows::ghost_button(ui, &tr("settings.reset_all", "Reset all")).clicked() {
        reset_current(state, s, actions, doc, searching);
    }
    draw_save_status(ui, state.save_status);
}

fn toggle_modified_filter(state: &mut SettingsState, has_modified_tag: bool) {
    if has_modified_tag {
        let (cleaned, _) = parse_query(&state.query);
        state.query = cleaned;
        state.modified_only = false;
    } else {
        state.modified_only = !state.modified_only;
    }
}

fn modified_pill(ui: &mut Ui, active: bool, count: usize) -> egui::Response {
    let p = theme::palette(ui);
    let text = format!("{} ({count})", tr("settings.modified", "Modified"));
    let font = FontId::proportional(11.5);
    let galley = ui.painter().layout_no_wrap(text.clone(), font.clone(), p.fg);
    let size = vec2(galley.size().x + 16.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let (fill, border, fg) = if active {
        (p.row_active(), p.accent, p.accent_text)
    } else if resp.hovered() {
        (p.row, p.line_strong(), p.fg)
    } else {
        (p.bg, p.line, p.dim)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(3), fill);
    ui.painter().rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, border), egui::StrokeKind::Inside);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, &text, font, fg);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, active, &text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn draw_save_status(ui: &mut Ui, status: SaveStatus) {
    let p = theme::palette(ui);
    match status {
        SaveStatus::Ready => {}
        SaveStatus::Pending => {
            ui.label(RichText::new(tr("settings.saving_short", "Saving…")).small().color(p.faint));
        }
        SaveStatus::Saved => {
            ui.label(RichText::new(tr("settings.saved_short", "Saved")).small().color(p.ok()));
        }
        SaveStatus::Failed => {
            let full = status.label();
            egui::Frame::new()
                .fill(p.danger().gamma_multiply(0.14))
                .stroke(Stroke::new(1.0, p.danger()))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(7, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(tr("settings.save_failed_short", "Save failed")).small().color(p.danger()))
                        .on_hover_text(full.as_ref());
                });
        }
        SaveStatus::Unsupported => {
            let full = status.label();
            egui::Frame::new()
                .fill(p.warn().gamma_multiply(0.14))
                .stroke(Stroke::new(1.0, p.warn()))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(7, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(tr("settings.unsupported_short", "Newer version")).small().color(p.warn()))
                        .on_hover_text(full.as_ref());
                });
        }
    }
}

fn draw_search_box(ui: &mut Ui, state: &mut SettingsState, result_count: Option<usize>) {
    let p = theme::palette(ui);
    let search_id = ui.make_persistent_id("settings-search-input");
    let focused = ui.memory(|m| m.has_focus(search_id));
    let border = if focused { p.accent } else { p.line_strong() };
    egui::Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(0.0));
            ui.with_layout(i18n::horizontal(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Leading painted magnifier.
                let (ir, _) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::hover());
                let ic = ir.center();
                let is = Stroke::new(1.2, if focused { p.accent } else { p.faint });
                ui.painter().circle_stroke(ic + vec2(-1.0, -1.0), 3.5, is);
                ui.painter().line_segment([ic + vec2(1.5, 1.5), ic + vec2(4.2, 4.2)], is);

                // Trailing count + clear × button laid out on the opposite side first so TextEdit fills remaining width.
                ui.with_layout(i18n::opposite_horizontal(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if !state.query.is_empty() {
                        let (cr, cresp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                        if cresp.hovered() {
                            ui.painter().rect_filled(cr, CornerRadius::same(3), p.row_active());
                        }
                        let cc = cr.center();
                        let cs = Stroke::new(1.2, if cresp.hovered() { p.fg } else { p.dim });
                        ui.painter().line_segment([cc + vec2(-3.0, -3.0), cc + vec2(3.0, 3.0)], cs);
                        ui.painter().line_segment([cc + vec2(3.0, -3.0), cc + vec2(-3.0, 3.0)], cs);
                        if cresp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(tr("settings.clear_search", "Clear search"))
                            .clicked()
                        {
                            state.query.clear();
                        }
                    }
                    if let Some(n) = result_count {
                        let noun = if n == 1 {
                            tr("settings.result_one", "setting")
                        } else {
                            tr("settings.result_many", "settings")
                        };
                        ui.label(RichText::new(format!("{n} {noun}")).small().color(p.faint));
                    }
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.query)
                            .id(search_id)
                            .frame(egui::Frame::NONE)
                            .align(Align2([i18n::leading(), egui::Align::Center]))
                            .hint_text(tr("settings.search_placeholder", "Search settings & shortcuts (@modified…)"))
                            .desired_width(f32::INFINITY),
                    );
                    if std::mem::take(&mut state.focus_search) {
                        resp.request_focus();
                    }
                    if (resp.has_focus() || resp.lost_focus())
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
                    {
                        if !state.query.is_empty() {
                            state.query.clear();
                            resp.request_focus();
                        } else {
                            resp.surrender_focus();
                        }
                    }
                });
            });
        });
}

fn draw_sticky_subbar(
    ui: &mut Ui,
    state: &mut SettingsState,
    s: &Settings,
    doc: &editor::DocumentScope,
    show_scope: bool,
) {
    let p = theme::palette(ui);
    if state.override_error {
        ui.label(
            RichText::new(tr(
                "settings.override_limit",
                "Override limit reached. Reset an existing override and try again.",
            ))
            .color(p.danger()),
        );
        ui.add_space(6.0);
    }
    if show_scope {
        editor::scope_bar(ui, &mut state.scope, s, doc);
        ui.add_space(10.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_body_pane(
    ui: &mut Ui,
    state: &mut SettingsState,
    s: &mut Settings,
    actions: &mut Actions,
    doc: &editor::DocumentScope,
    searching: bool,
    text_query: &str,
    effective_modified_only: bool,
    matches: &[&'static OptionMeta],
) {
    if !searching && state.section == Section::KeyboardShortcuts {
        if !state.shortcuts.show(ui, s, "", effective_modified_only) {
            draw_empty_state(
                ui,
                state,
                &tr("settings.no_modified", "No modified settings in this section."),
                false,
                effective_modified_only,
            );
        }
        return;
    }

    ui.spacing_mut().scroll.floating = false;
    egui::ScrollArea::vertical().id_salt("settings-body").auto_shrink([false, false]).show(ui, |ui| {
        if !searching {
            let items: Vec<_> = ALL_OPTIONS.iter().filter(|o| o.section == state.section).collect();
            if !draw_section(ui, &state.section.title(), &items, s, actions, state, doc, effective_modified_only) {
                draw_empty_state(
                    ui,
                    state,
                    &tr("settings.no_modified", "No modified settings in this section."),
                    false,
                    effective_modified_only,
                );
            }
        } else {
            let mut shown_any = false;
            let mut jump_to_shortcuts = false;
            for sec in Section::ALL {
                if sec == Section::KeyboardShortcuts {
                    if state.shortcuts.show_search_matches(ui, s, text_query, effective_modified_only, || {
                        jump_to_shortcuts = true;
                    }) {
                        shown_any = true;
                        ui.add_space(12.0);
                    }
                } else {
                    let group: Vec<_> = matches.iter().copied().filter(|o| o.section == sec).collect();
                    if !group.is_empty()
                        && draw_section(ui, &sec.title(), &group, s, actions, state, doc, effective_modified_only)
                    {
                        shown_any = true;
                        ui.add_space(12.0);
                    }
                }
            }
            if jump_to_shortcuts {
                state.section = Section::KeyboardShortcuts;
                state.query.clear();
                state.override_error = false;
            }
            if !shown_any {
                let msg = if effective_modified_only {
                    tr("settings.no_modified_match", "No modified settings match")
                } else {
                    tr("settings.no_match", "No settings match")
                };
                draw_empty_state(ui, state, &msg, !state.query.is_empty(), effective_modified_only);
            }
        }
    });
}

fn draw_empty_state(ui: &mut Ui, state: &mut SettingsState, message: &str, can_clear_search: bool, can_show_all: bool) {
    let p = theme::palette(ui);
    ui.add_space(24.0);
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(20, 20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(0.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(message).color(p.dim));
                if can_clear_search || can_show_all {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if can_clear_search && ui.button(tr("settings.clear_search", "Clear search")).clicked() {
                            state.query.clear();
                        }
                        if can_show_all && ui.button(tr("settings.show_all", "Show all settings")).clicked() {
                            let (cleaned, _) = parse_query(&state.query);
                            state.query = cleaned;
                            state.modified_only = false;
                        }
                    });
                }
            });
        });
}

fn nav_button(ui: &mut Ui, sec: Section, selected: bool, has_modified: bool) -> egui::Response {
    let p = theme::palette(ui);
    let label = sec.title();
    let label = label.as_ref();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let rtl = i18n::is_rtl();
    let (leading, trailing, inward, alignment) = if rtl {
        (rect.right(), rect.left(), -1.0, Align2::RIGHT_CENTER)
    } else {
        (rect.left(), rect.right(), 1.0, Align2::LEFT_CENTER)
    };
    if selected {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row_active());
        ui.painter().line_segment(
            [pos2(leading + inward, rect.top() + 2.0), pos2(leading + inward, rect.bottom() - 2.0)],
            Stroke::new(2.0, p.accent),
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(3), p.row);
    }
    let color = if selected { p.fg } else { p.dim };
    let c = pos2(leading + 14.0 * inward, rect.center().y);
    let s = Stroke::new(1.2, color);
    match sec {
        Section::Appearance => {
            ui.painter().circle_stroke(c, 4.5, s);
        }
        Section::Editor => {
            ui.painter().rect_stroke(
                egui::Rect::from_center_size(c, vec2(8.0, 10.0)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
            ui.painter().line_segment([c + vec2(-2.0, -2.0), c + vec2(2.0, -2.0)], Stroke::new(1.0, color));
            ui.painter().line_segment([c + vec2(-2.0, 0.5), c + vec2(1.5, 0.5)], Stroke::new(1.0, color));
        }
        Section::KeyboardShortcuts => {
            // Distinct keyboard/keycap icon.
            ui.painter().rect_stroke(
                egui::Rect::from_center_size(c, vec2(11.0, 8.0)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            for dx in [-3.0, 0.0, 3.0] {
                ui.painter().circle_filled(c + vec2(dx, -1.3), 0.75, color);
            }
            ui.painter().line_segment([c + vec2(-2.5, 1.5), c + vec2(2.5, 1.5)], Stroke::new(1.1, color));
        }
        Section::PreviewAndSidebar => {
            ui.painter().rect_stroke(
                egui::Rect::from_center_size(c, vec2(10.0, 8.0)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
            ui.painter().line_segment([c + vec2(0.0, -4.0), c + vec2(0.0, 4.0)], s);
        }
        Section::Workspace => {
            ui.painter().rect_stroke(
                egui::Rect::from_center_size(c + vec2(0.0, 1.0), vec2(10.0, 7.0)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
        }
        Section::Extensions => {
            ui.painter().rect_stroke(egui::Rect::from_center_size(c, vec2(9.0, 9.0)), 1.0, s, egui::StrokeKind::Inside);
            ui.painter().circle_filled(c, 1.5, color);
        }
        Section::SafetyAndPrivacy => {
            ui.painter().line_segment([c + vec2(-4.0, -3.0), c + vec2(0.0, -5.0)], s);
            ui.painter().line_segment([c + vec2(0.0, -5.0), c + vec2(4.0, -3.0)], s);
            ui.painter().line_segment([c + vec2(4.0, -3.0), c + vec2(0.0, 5.0)], s);
            ui.painter().line_segment([c + vec2(0.0, 5.0), c + vec2(-4.0, -3.0)], s);
        }
        Section::About => {
            ui.painter().circle_stroke(c, 4.5, s);
            ui.painter().circle_filled(c + vec2(0.0, -1.8), 0.9, color);
            ui.painter().line_segment([c + vec2(0.0, 0.2), c + vec2(0.0, 2.5)], s);
        }
    }
    let text_clip = if rtl {
        egui::Rect::from_min_max(pos2(trailing + 16.0, rect.top()), pos2(leading - 24.0, rect.bottom()))
    } else {
        egui::Rect::from_min_max(pos2(leading + 24.0, rect.top()), pos2(trailing - 16.0, rect.bottom()))
    };
    ui.painter_at(text_clip).text(
        pos2(leading + 26.0 * inward, rect.center().y),
        alignment,
        label,
        FontId::proportional(12.5),
        color,
    );
    if has_modified {
        ui.painter().circle_filled(pos2(trailing - 9.0 * inward, rect.center().y), 2.0, p.accent);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[allow(clippy::too_many_arguments)]
fn draw_section(
    ui: &mut Ui,
    title: &str,
    items: &[&OptionMeta],
    s: &mut Settings,
    actions: &mut Actions,
    state: &mut SettingsState,
    doc: &editor::DocumentScope,
    modified_only: bool,
) -> bool {
    let items: Vec<_> =
        items.iter().filter(|meta| !modified_only || option_modified(s, doc, state.scope, meta.id)).collect();
    if items.is_empty() {
        return false;
    }
    let p = theme::palette(ui);
    ui.label(RichText::new(title.to_uppercase()).size(10.5).strong().color(p.dim));
    ui.add_space(4.0);
    egui::Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(4, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(0.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, meta) in items.iter().enumerate() {
                if i > 0 {
                    let y = ui.cursor().top();
                    let r = ui.available_rect_before_wrap();
                    ui.painter().line_segment(
                        [pos2(r.left() + 8.0, y), pos2(r.right() - 8.0, y)],
                        Stroke::new(1.0, p.line.gamma_multiply(0.65)),
                    );
                    ui.add_space(1.0);
                }
                if meta.id.editor() {
                    if let Some(applied) = editor::show(ui, s, doc, state.scope, meta) {
                        state.override_error = !applied;
                    }
                } else {
                    let modified = is_modified(s, meta.id);
                    if rows::draw_option(ui, meta, s, actions, modified, state.journal_unavailable) {
                        reset(s, meta.id, actions);
                    }
                }
            }
        });
    true
}

fn option_modified(
    s: &Settings,
    doc: &editor::DocumentScope,
    scope: app_io::editor_settings::EditorScope,
    id: OptionId,
) -> bool {
    if id.editor() {
        editor::modified(s, doc, scope, id)
    } else {
        is_modified(s, id)
    }
}

fn section_modified_count(
    sec: Section,
    s: &Settings,
    doc: &editor::DocumentScope,
    scope: app_io::editor_settings::EditorScope,
) -> usize {
    match sec {
        Section::KeyboardShortcuts => s.shortcuts.len(),
        Section::Editor => {
            let global = ALL_OPTIONS
                .iter()
                .filter(|o| o.section == Section::Editor && !o.id.editor() && is_modified(s, o.id))
                .count();
            editor::modified_count(s, doc, scope) + global
        }
        other => ALL_OPTIONS.iter().filter(|o| o.section == other && is_modified(s, o.id)).count(),
    }
}

fn total_modified_count(
    s: &Settings,
    doc: &editor::DocumentScope,
    scope: app_io::editor_settings::EditorScope,
) -> usize {
    Section::ALL.iter().map(|&sec| section_modified_count(sec, s, doc, scope)).sum()
}

fn reset_current(
    state: &mut SettingsState,
    s: &mut Settings,
    actions: &mut Actions,
    doc: &editor::DocumentScope,
    all_sections: bool,
) {
    let sections: &[Section] = if all_sections { &Section::ALL } else { std::slice::from_ref(&state.section) };
    for &sec in sections {
        match sec {
            Section::KeyboardShortcuts => {
                s.shortcuts.clear();
            }
            Section::Editor => {
                state.override_error = !editor::reset_scope(s, doc, state.scope);
                for meta in ALL_OPTIONS.iter().filter(|o| o.section == Section::Editor && !o.id.editor()) {
                    if is_modified(s, meta.id) {
                        reset(s, meta.id, actions);
                    }
                }
            }
            other => {
                for meta in ALL_OPTIONS.iter().filter(|o| o.section == other) {
                    if is_modified(s, meta.id) {
                        reset(s, meta.id, actions);
                    }
                }
            }
        }
    }
}

fn is_modified(s: &Settings, id: OptionId) -> bool {
    let defaults = Settings::default();
    match id {
        OptionId::Theme => s.theme.is_some() || s.dark_mode != defaults.dark_mode,
        OptionId::Language => s.language != defaults.language,
        OptionId::UiZoom => (s.ui_zoom - defaults.ui_zoom).abs() > 0.001,
        OptionId::FontSize => s.font_size != defaults.font_size,
        OptionId::CenteredLayout => s.centered_layout != defaults.centered_layout,
        OptionId::StickyScroll => s.sticky_scroll != defaults.sticky_scroll,
        OptionId::Rulers => s.rulers != defaults.rulers,
        OptionId::DefaultViewMode => s.default_view_mode != defaults.default_view_mode,
        OptionId::ShowSidebar => s.show_sidebar != defaults.show_sidebar,
        OptionId::SidebarSide => s.sidebar_side != defaults.sidebar_side,
        OptionId::ShowSecondarySidebar => s.show_secondary_sidebar != defaults.show_secondary_sidebar,
        OptionId::ShowBottomPanel => s.show_bottom_panel != defaults.show_bottom_panel,
        OptionId::ShowBreadcrumbs => s.show_breadcrumbs != defaults.show_breadcrumbs,
        OptionId::ShowActivityBar => s.show_activity_bar != defaults.show_activity_bar,
        OptionId::ShowStatusBar => s.show_status_bar != defaults.show_status_bar,
        OptionId::ShowResourceUsage => s.show_resource_usage != defaults.show_resource_usage,
        OptionId::DeveloperMode => s.developer_mode != defaults.developer_mode,
        _ => false,
    }
}

fn reset(s: &mut Settings, id: OptionId, actions: &mut Actions) {
    use crate::actions::{Action, ExtAction};
    let defaults = Settings::default();
    match id {
        OptionId::Theme => actions.push(Action::SetTheme(None, defaults.dark_mode)),
        OptionId::Language => actions.push(Action::SetLanguage(defaults.language)),
        OptionId::UiZoom => s.ui_zoom = defaults.ui_zoom,
        OptionId::FontSize => s.font_size = defaults.font_size,
        OptionId::CenteredLayout => s.centered_layout = defaults.centered_layout,
        OptionId::StickyScroll => s.sticky_scroll = defaults.sticky_scroll,
        OptionId::Rulers => s.rulers = defaults.rulers,
        OptionId::DefaultViewMode => s.default_view_mode = defaults.default_view_mode,
        OptionId::ShowSidebar => s.show_sidebar = defaults.show_sidebar,
        OptionId::SidebarSide => s.sidebar_side = defaults.sidebar_side,
        OptionId::ShowSecondarySidebar => s.show_secondary_sidebar = defaults.show_secondary_sidebar,
        OptionId::ShowBottomPanel => s.show_bottom_panel = defaults.show_bottom_panel,
        OptionId::ShowBreadcrumbs => s.show_breadcrumbs = defaults.show_breadcrumbs,
        OptionId::ShowActivityBar => s.show_activity_bar = defaults.show_activity_bar,
        OptionId::ShowStatusBar => s.show_status_bar = defaults.show_status_bar,
        OptionId::ShowResourceUsage => s.show_resource_usage = defaults.show_resource_usage,
        OptionId::DeveloperMode => actions.push(Action::Ext(ExtAction::SetDeveloperMode(defaults.developer_mode))),
        _ => {}
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod layout_and_rulers_tests {
    use super::*;
    use app_io::editor_settings::EditorScope;
    use egui::{epaint::Shape, Context, Pos2, RawInput, Rect};

    fn collect_texts(shape: &Shape, out: &mut Vec<String>) {
        match shape {
            Shape::Text(t) => out.push(t.galley.text().to_owned()),
            Shape::Vec(v) => v.iter().for_each(|s| collect_texts(s, out)),
            _ => {}
        }
    }

    fn render(ctx: &Context, state: &mut SettingsState, s: &mut Settings, actions: &mut Actions) -> Vec<String> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 900.0))),
            focused: true,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show_page(ui, state, s, actions, &editor::DocumentScope::default()));
        out.textures_delta.clear();
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| collect_texts(&s.shape, &mut found));
        found
    }

    #[test]
    fn rulers_and_centered_layout_search_modified_and_reset() {
        let rulers = visible_options("rulers");
        assert!(rulers.iter().any(|o| o.id == OptionId::Rulers && o.section == Section::Editor));
        let centered = visible_options("centered");
        assert!(centered.iter().any(|o| o.id == OptionId::CenteredLayout && o.section == Section::Editor));

        let doc = editor::DocumentScope::default();
        let mut settings = Settings::default();
        assert!(!is_modified(&settings, OptionId::CenteredLayout));
        assert!(!is_modified(&settings, OptionId::Rulers));
        assert_eq!(section_modified_count(Section::Editor, &settings, &doc, EditorScope::User), 0);

        let ctx = Context::default();
        let mut actions = Actions::new();
        let mut state = SettingsState { section: Section::Editor, ..SettingsState::default() };
        let editor_texts = render(&ctx, &mut state, &mut settings, &mut actions);
        for needle in ["Centered Editor Layout", "Column Rulers", "Off", "80", "100", "80, 120"] {
            assert!(editor_texts.iter().any(|t| t == needle), "missing {needle:?} in Editor: {editor_texts:?}");
        }

        settings.centered_layout = true;
        settings.rulers = vec![80, 120];
        assert!(is_modified(&settings, OptionId::CenteredLayout));
        assert!(is_modified(&settings, OptionId::Rulers));
        assert!(option_modified(&settings, &doc, EditorScope::User, OptionId::CenteredLayout));
        assert!(option_modified(&settings, &doc, EditorScope::User, OptionId::Rulers));
        assert_eq!(section_modified_count(Section::Editor, &settings, &doc, EditorScope::User), 2);

        state.query = "@modified".into();
        let modified_texts = render(&ctx, &mut state, &mut settings, &mut actions);
        assert!(
            modified_texts.iter().any(|t| t == "Centered Editor Layout"),
            "expected Centered Editor Layout in @modified: {modified_texts:?}"
        );
        assert!(
            modified_texts.iter().any(|t| t == "Column Rulers"),
            "expected Column Rulers in @modified: {modified_texts:?}"
        );
        assert!(!modified_texts.iter().any(|t| t == "Word wrap"));

        reset_current(&mut state, &mut settings, &mut actions, &doc, false);
        assert!(!settings.centered_layout);
        assert!(settings.rulers.is_empty());
        assert_eq!(section_modified_count(Section::Editor, &settings, &doc, EditorScope::User), 0);
    }
}
