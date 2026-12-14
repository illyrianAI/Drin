//! Built-in Drin Pro Gemini Agent Panel (`drin.agent`) and floating `Ctrl+K` inline prompt.
//!
//! Uses `egui::Panel::top` (single-row header) + `egui::Panel::bottom` (pinned todo strip &
//! unified composer card) + central scrollable timeline so the composer is never clipped at any
//! window size or zoom level. Strictly uses the 9-slot `theme::Palette` and bundled fonts only.

pub mod composer;
pub mod header;
pub(crate) mod history;
pub mod inline_prompt;
pub mod timeline;
pub mod todo_strip;

use crate::{preview::ParsedMarkdown, theme};
use agent::{
    curated_gemini_models, generate_thread_id, now_unix_secs, AgentConfig, ApprovalMode, BackendKind,
    ContextAttachment, GoogleCliState, ModelInfo, PlanProposal, RolePreset, SlashCommandDef, Thread, ThreadMeta,
    UserAnswer, UserQuestion,
};
use app_io::Settings;
use egui::{vec2, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct PendingApproval {
    pub tool_name: String,
    pub summary: String,
    pub diff: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PendingQuestionState {
    pub question: UserQuestion,
    pub selected: Vec<bool>,
    pub custom_text: String,
}

impl PendingQuestionState {
    pub fn new(question: UserQuestion) -> Self {
        let mut selected = vec![false; question.options.len()];
        if let Some(idx) = question.recommended_index {
            if let Some(slot) = selected.get_mut(idx) {
                *slot = true;
            }
        }
        Self { question, selected, custom_text: String::new() }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveTabHint {
    pub tab_id: u64,
    pub revision: u64,
    pub title: String,
    pub path: Option<std::path::PathBuf>,
    pub char_count: usize,
    pub selection: Option<std::ops::Range<usize>>,
}

/// All user actions emitted by the Agent Panel or floating `Ctrl+K` Inline Prompt.
#[derive(Debug, Clone)]
pub enum AgentUiAction {
    AttachSelection(ActiveTabHint),
    SendPrompt { text: String, attachments: Vec<ContextAttachment> },
    CancelRun,
    ArchiveThread,
    NewThread,
    SwitchThread(String),
    DeleteThread(String),
    CompactThread,
    SetBackend(BackendKind),
    SetModel(String),
    RefreshModels,
    SetApproval(ApprovalMode),
    SetRole(RolePreset),
    ToggleThinking(bool),
    ToggleSearch(bool),
    SaveApiKey(String),
    SetCliPath(String),
    InstallGoogleCli,
    LaunchGoogleLogin,
    RecheckAuth,
    ApproveTool,
    RejectTool,
    ApprovePlan,
    RevisePlan(String),
    CancelPlan,
    AnswerQuestion(UserAnswer),
    RevertTurn(u64),
    InsertIntoEditor(String),
    CopyText(String),
    OpenFileAtLine { path: String, line: usize },
    InlineSubmit(String),
    InlineKeep,
    InlineUndo,
    InlineClose,
}

/// Per-window UI state for the docked Agent Panel and floating inline prompt.
pub struct AgentPanelState {
    pub loaded: bool,
    pub thread: Thread,
    pub thread_list: Vec<ThreadMeta>,
    pub models: Vec<ModelInfo>,
    pub custom_commands: Vec<SlashCommandDef>,
    pub(crate) discovery: Option<history::Job<history::Discovery>>,
    pub workspace_files_cache: Vec<String>,
    pub workspace_cache_root: Option<std::path::PathBuf>,
    pub composer: String,
    pub attachments: Vec<ContextAttachment>,
    pub slash_selected: usize,
    pub at_selected: usize,
    pub running: bool,
    pub status_line: String,
    pub last_error: Option<String>,
    pub archive_available: bool,
    pub setup_notice: Option<(bool, String)>,
    pub pending_approval: Option<PendingApproval>,
    pub pending_plan: Option<PlanProposal>,
    pub pending_question: Option<PendingQuestionState>,
    pub plan_revise_text: String,
    pub show_auth_drawer: bool,
    pub api_key_configured: bool,
    pub api_key_draft: String,
    pub api_key_status: String,
    pub cli_state: GoogleCliState,
    pub model_draft: String,
    pub show_todos: bool,
    pub expanded_thoughts: HashSet<u64>,
    pub expanded_tools: HashSet<String>,
    pub expanded_subagents: HashSet<String>,
    pub live_checkpoints: HashSet<u64>,
    pub markdown_cache: HashMap<usize, CachedReply>,
    row_layout: Option<(u32, u32, u64)>,
    row_heights: Vec<f32>,
    pub focus_composer: bool,
    pub scroll_to_bottom: bool,
    pub inline: inline_prompt::InlinePromptState,
}

impl Default for AgentPanelState {
    fn default() -> Self {
        Self {
            loaded: false,
            thread: Thread::new(generate_thread_id(), now_unix_secs()),
            thread_list: Vec::new(),
            models: curated_gemini_models(),
            custom_commands: Vec::new(),
            discovery: None,
            workspace_files_cache: Vec::new(),
            workspace_cache_root: None,
            composer: String::new(),
            attachments: Vec::new(),
            slash_selected: 0,
            at_selected: 0,
            running: false,
            status_line: String::new(),
            last_error: None,
            archive_available: false,
            setup_notice: None,
            pending_approval: None,
            pending_plan: None,
            pending_question: None,
            plan_revise_text: String::new(),
            show_auth_drawer: false,
            api_key_configured: false,
            api_key_draft: String::new(),
            api_key_status: "Not configured".into(),
            cli_state: GoogleCliState::MissingNodeManual,
            model_draft: String::new(),
            show_todos: true,
            expanded_thoughts: HashSet::new(),
            expanded_tools: HashSet::new(),
            expanded_subagents: HashSet::new(),
            live_checkpoints: HashSet::new(),
            markdown_cache: HashMap::new(),
            row_layout: None,
            row_heights: Vec::new(),
            focus_composer: false,
            scroll_to_bottom: false,
            inline: inline_prompt::InlinePromptState::default(),
        }
    }
}

impl CachedReply {
    fn new(key: (u64, usize), text: &str) -> Self {
        Self {
            key,
            parsed: ParsedMarkdown::parse((key.0, key.1 as u64), text),
            refs: timeline::extract_file_line_refs(text),
        }
    }
}

pub struct CachedReply {
    key: (u64, usize),
    parsed: ParsedMarkdown,
    refs: Vec<(String, usize)>,
}

impl AgentPanelState {
    pub fn clear_timeline(&mut self) {
        self.markdown_cache.clear();
        self.row_heights.clear();
        self.row_layout = None;
    }

    /// Drops cached Markdown layouts and file index when the panel is hidden so idle RSS stays minimal.
    pub fn clear_caches_if_hidden(&mut self) {
        if !self.markdown_cache.is_empty() || !self.row_heights.is_empty() {
            self.clear_timeline();
            self.row_heights.shrink_to_fit();
            self.markdown_cache.shrink_to_fit();
            memtrim::after_work(128 * 1024);
        }
        if self.discovery.take().is_some() || self.workspace_cache_root.is_some() {
            self.workspace_files_cache.clear();
            self.workspace_files_cache.shrink_to_fit();
            self.workspace_cache_root = None;
        }
    }

    pub fn is_backend_ready(&self, backend: BackendKind) -> bool {
        match backend {
            BackendKind::GeminiApi => self.api_key_configured,
            BackendKind::GeminiAcp => self.cli_state.is_ready(),
        }
    }

    pub fn config_from_settings(settings: &Settings) -> AgentConfig {
        let str_opt = |k: &str, def: &str| {
            settings.builtin_setting("drin.agent", k).and_then(|v| v.as_str()).unwrap_or(def).to_owned()
        };
        let bool_opt =
            |k: &str, def: bool| settings.builtin_setting("drin.agent", k).and_then(|v| v.as_bool()).unwrap_or(def);
        let int_opt = |k: &str, def: usize| {
            settings
                .builtin_setting("drin.agent", k)
                .and_then(|v| v.as_i64())
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(def)
        };
        let raw_model = str_opt("model", "gemini-4-hydrogen");
        let model = match raw_model.trim() {
            "" | "gemini-2.5-flash" | "gemini-2.5-pro" | "gemini-2.5-flash-lite" | "gemini-4-argon" => {
                "gemini-4-hydrogen".to_owned()
            }
            other => other.to_owned(),
        };
        AgentConfig {
            backend: BackendKind::from_setting(&str_opt("backend", "gemini-api")),
            model,
            approval: ApprovalMode::from_setting(&str_opt("approval_mode", "ask")),
            role: RolePreset::from_setting(&str_opt("role_preset", "assistant")),
            thinking: bool_opt("thinking", false),
            search_grounding: bool_opt("search_grounding", false),
            custom_instructions: str_opt("custom_instructions", ""),
            gemini_cli_path: str_opt("gemini_cli_path", ""),
            max_steps: int_opt("max_steps", 20).clamp(1, 50),
            workspace_root: settings.workspace_root.clone(),
        }
    }
}

/// Compact 11px bordered pill button matching Drin Pro density.
pub(crate) fn pill_button(ui: &mut Ui, label: &str, active: bool, p: theme::Palette) -> egui::Response {
    let fill = if active { p.row } else { p.surface };
    let border = if active { p.accent } else { p.line };
    let fg = if active { p.accent_text } else { p.fg };
    ui.add(
        egui::Button::new(RichText::new(label).size(11.0).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(4))
            .min_size(vec2(0.0, 22.0)),
    )
}

/// Compact 11.5px primary accent action button.
pub(crate) fn accent_button(ui: &mut Ui, label: &str, enabled: bool, p: theme::Palette) -> egui::Response {
    let fill = if enabled { p.accent } else { p.row };
    let fg = if enabled { p.on_accent() } else { p.faint };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).strong().size(11.5).color(fg))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(4))
            .min_size(vec2(0.0, 24.0)),
    )
}

/// Compact 11px ghost icon/text button for calm headers.
pub(crate) fn ghost_button(ui: &mut Ui, label: &str, fg: egui::Color32) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(label).size(11.5).color(fg)).frame(false).min_size(vec2(20.0, 22.0)))
}

/// Crisp Drin Pro menu row (`11.5px` label + optional `10.5px` subtitle) inside dropdown popups.
pub(crate) fn menu_row(ui: &mut Ui, selected: bool, title: &str, subtitle: Option<&str>, p: theme::Palette) -> bool {
    let fg = if selected { p.accent_text } else { p.fg };
    let mut text = RichText::new(title).size(11.5).color(fg);
    if selected {
        text = text.strong();
    }
    let resp = ui.add(
        egui::Button::new(text)
            .fill(if selected { p.row } else { egui::Color32::TRANSPARENT })
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(3))
            .min_size(vec2(ui.available_width().max(150.0), 22.0)),
    );
    if let Some(sub) = subtitle {
        if !sub.is_empty() {
            ui.label(RichText::new(sub).size(10.0).color(p.dim));
        }
    }
    resp.clicked()
}

/// Renders the docked Agent Panel using top header + bottom pinned composer + flexible center timeline.
pub fn show(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    settings: &Settings,
    active_tab: Option<&ActiveTabHint>,
    slot: app_io::settings::DockSlot,
    window_actions: &mut crate::actions::Actions,
    out: &mut Vec<AgentUiAction>,
) {
    let p = theme::palette(ui);
    let config = AgentPanelState::config_from_settings(settings);
    if state.model_draft.is_empty() {
        state.model_draft.clone_from(&config.model);
    }

    // Tighten local widget padding inside the Agent panel so controls feel crisp and dense.
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(7.0, 2.0);
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);

        // 1. Calm single-row top bar
        egui::Panel::top("drin-agent-top")
            .frame(Frame::new().fill(p.surface).inner_margin(Margin { left: 0, right: 0, top: 0, bottom: 4 }))
            .show(ui, |ui| {
                header::show(ui, state, &config, slot, window_actions, out);
            });

        // 2. Bottom-pinned Todo strip + Autocomplete + Unified Composer Card (NEVER clipped!)
        egui::Panel::bottom("drin-agent-bottom")
            .frame(Frame::new().fill(p.surface).inner_margin(Margin { left: 0, right: 0, top: 6, bottom: 0 }))
            .show(ui, |ui| {
                if !state.thread.todos.is_empty() {
                    todo_strip::show(ui, state, p);
                    ui.add_space(6.0);
                }
                composer::show(ui, state, &config, active_tab, p, out);
            });

        // 3. Central scrollable timeline (takes 100% of remaining vertical space cleanly)
        egui::CentralPanel::default().frame(Frame::new().fill(p.surface).inner_margin(Margin::symmetric(0, 4))).show(
            ui,
            |ui| {
                timeline::show(ui, state, &config, p, out);
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_agent_panel_and_inline_prompt_cleanly_in_dark_and_light() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let settings = Settings::default();
        let mut state = AgentPanelState {
            cli_state: GoogleCliState::MissingNodeCanBootstrap { manager: "winget".into() },
            ..AgentPanelState::default()
        };
        state.thread.todos.push(agent::TodoItem {
            id: "1".into(),
            title: "Inspect workspace".into(),
            status: agent::TodoStatus::InProgress,
            owner: Some("planner".into()),
        });

        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(380.0, 680.0));
        let active_hint = ActiveTabHint {
            tab_id: 1,
            revision: 2,
            title: "README.md".into(),
            path: None,
            char_count: 420,
            selection: None,
        };
        for dark in [true, false] {
            let mut s = settings.clone();
            s.dark_mode = dark;
            s.set_builtin_setting("drin.agent", "backend", "gemini-acp".into());
            crate::theme::apply(&ctx, &s);
            let mut win_actions = crate::actions::Actions::default();
            let mut out = Vec::new();
            for _ in 0..2 {
                let input = egui::RawInput { screen_rect: Some(rect), ..egui::RawInput::default() };
                let mut raw = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default()
                        .frame(Frame::new().fill(crate::theme::palette(ui).surface).inner_margin(Margin::same(8)))
                        .show(ui, |ui| {
                            show(
                                ui,
                                &mut state,
                                &s,
                                Some(&active_hint),
                                app_io::settings::DockSlot::Secondary,
                                &mut win_actions,
                                &mut out,
                            );
                        });
                });
                raw.textures_delta.clear();
            }

            #[cfg(feature = "dev-tools")]
            if let Some(dir) = std::env::var_os("DRIN_TEST_PNG") {
                let shot_ctx = egui::Context::default();
                crate::theme::apply(&shot_ctx, &s);
                let mut renderer = softrender::EguiSoftwareRender::new(softrender::ColorFieldOrder::Rgba);
                let (w, h) = (rect.width() as usize, rect.height() as usize);
                let mut pixels = vec![[0u8; 4]; w * h];
                for step in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(rect),
                        focused: true,
                        time: Some(step as f64 * 0.25),
                        ..egui::RawInput::default()
                    };
                    let mut out_f = shot_ctx.run_ui(input, |ui| {
                        egui::CentralPanel::default()
                            .frame(Frame::new().fill(crate::theme::palette(ui).surface).inner_margin(Margin::same(8)))
                            .show(ui, |ui| {
                                show(
                                    ui,
                                    &mut state,
                                    &s,
                                    Some(&active_hint),
                                    app_io::settings::DockSlot::Secondary,
                                    &mut win_actions,
                                    &mut out,
                                );
                            });
                    });
                    let prims = shot_ctx.tessellate(std::mem::take(&mut out_f.shapes), out_f.pixels_per_point);
                    let mut buffer = softrender::BufferMutRef::new(&mut pixels, w, h);
                    renderer.render(&mut buffer, &prims, &out_f.textures_delta, out_f.pixels_per_point);
                    out_f.textures_delta.clear();
                }
                let out_dir = std::path::PathBuf::from(dir);
                let _ = std::fs::create_dir_all(&out_dir);
                let file = out_dir.join(if dark { "agent-dark.png" } else { "agent-light.png" });
                let mut f = std::fs::File::create(file).unwrap();
                let mut enc = png::Encoder::new(&mut f, w as u32, h as u32);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                let data: Vec<u8> = pixels.iter().flatten().copied().collect();
                enc.write_header().unwrap().write_image_data(&data).unwrap();
            }
        }
        state.inline.open = true;
        state.inline.prompt = "Make concise".into();
        let mut out = Vec::new();
        let mut raw = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            inline_prompt::show(ui.ctx(), &mut state.inline, rect, &mut out);
        });
        raw.textures_delta.clear();
        state.clear_caches_if_hidden();
        assert!(state.markdown_cache.is_empty());
    }
}
