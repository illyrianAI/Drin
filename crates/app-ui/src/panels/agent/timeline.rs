//! Conversation timeline, calm empty welcome view, unified Sign-In card (Google Account
//! subscription 1-click setup/OAuth + Gemini API Key), streaming Markdown replies, Thinking
//! blocks, Tool Call diff cards, Plan Approval, `/grill-me` Question cards, and Swarm Roster.

use super::{accent_button, ghost_button, pill_button, AgentPanelState, AgentUiAction};
use crate::theme;
use agent::{
    AgentConfig, BackendKind, ChatMessage, GoogleCliState, MessageRole, SubagentProgress, SubagentState,
    ToolCallRecord, ToolCallStatus, UserAnswer,
};
use egui::{pos2, vec2, CornerRadius, Frame, Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui};

pub fn show(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    config: &AgentConfig,
    p: theme::Palette,
    out: &mut Vec<AgentUiAction>,
) {
    let mut scroll = ScrollArea::vertical().id_salt("agent-timeline").auto_shrink(false);
    if state.scroll_to_bottom {
        scroll = scroll.stick_to_bottom(true);
        state.scroll_to_bottom = false;
    }

    scroll.show(ui, |ui| {
        ui.set_width(ui.available_width());

        // Collapsible Auth / Sign-in Card when explicitly opened via header "Sign in" button
        if state.show_auth_drawer {
            show_auth_card(ui, state, config, p, out);
            ui.add_space(8.0);
        }

        if state.thread.messages.is_empty() && !state.running {
            show_empty_welcome(ui, state, config, p, out);
            return;
        }

        // Render from the original allocation while mutating only presentation
        // state. An already measured, immutable row outside the clip only
        // contributes its height. The current tail remains live as it streams.
        let layout = (ui.available_width().to_bits(), ui.ctx().pixels_per_point().to_bits(), theme::font_atlas_key(ui));
        if state.row_layout != Some(layout) {
            state.row_layout = Some(layout);
            state.row_heights.clear();
        }
        let messages = std::mem::take(&mut state.thread.messages);
        state.row_heights.resize(messages.len(), 0.);
        for (idx, msg) in messages.iter().enumerate() {
            let top = ui.next_widget_position().y;
            let height = state.row_heights[idx];
            if idx + 1 < messages.len()
                && height > 0.
                && (top + height < ui.clip_rect().top() || top > ui.clip_rect().bottom())
            {
                ui.add_space(height);
                continue;
            }
            ui.push_id(("chat", idx, msg.id), |ui| show_message(ui, state, idx, msg, p, out));
            ui.add_space(8.);
            state.row_heights[idx] = ui.next_widget_position().y - top;
        }
        state.thread.messages = messages;

        if let Some(plan) = state.pending_plan.clone() {
            show_plan_card(ui, state, &plan, p, out);
            ui.add_space(6.0);
        }
        if state.pending_question.is_some() {
            show_question_card(ui, state, p, out);
            ui.add_space(6.0);
        }
        if let Some(app) = state.pending_approval.clone() {
            show_approval_card(ui, &app, p, out);
            ui.add_space(6.0);
        }

        if state.running && !state.status_line.is_empty() {
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, p.accent);
                ui.label(RichText::new(&state.status_line).size(11.5).color(p.dim));
            });
        }
        if let Some(err) = &state.last_error {
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.danger()))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.label(RichText::new(err).size(11.5).color(p.danger()));
                    if state.archive_available && ghost_button(ui, "Archive a private JSON copy", p.fg).clicked() {
                        out.push(AgentUiAction::ArchiveThread);
                    }
                });
        }
    });
}

fn show_empty_welcome(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    config: &AgentConfig,
    p: theme::Palette,
    out: &mut Vec<AgentUiAction>,
) {
    ui.add_space(10.0);

    // Calm centered brand mark + title
    ui.vertical_centered(|ui| {
        let (emblem, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
        paint_sparkle(ui.painter(), emblem.center(), 9.0, Stroke::new(1.6, p.accent));
        ui.add_space(4.0);
        ui.label(RichText::new("Gemini Agent").strong().size(14.0).color(p.fg));
        ui.add_space(2.0);
        ui.label(
            RichText::new("Documents, summaries, writing, and multi-step workspace workflows.").size(11.5).color(p.dim),
        );
    });

    ui.add_space(12.0);

    // If not authenticated yet (and drawer isn't already open above), show calm inline sign-in card
    if !state.show_auth_drawer && !state.is_backend_ready(config.backend) {
        show_auth_card(ui, state, config, p, out);
        ui.add_space(12.0);
    }

    // Crisp full-width starter workflow rows (no clunky stacked buttons!)
    ui.label(RichText::new("WORKFLOWS").strong().size(10.0).color(p.faint));
    ui.add_space(4.0);
    for (title, slash, auto_send) in [
        ("Summarize active document", "/summarize", true),
        ("Plan & requirements interview", "/plan /grill-me ", false),
        ("Parallel multi-agent swarm", "/swarm ", false),
        ("Security audit (read-only)", "/security", true),
        ("Deep review with thinking", "/boost ", false),
    ] {
        if starter_row(ui, title, slash.trim(), p) {
            if auto_send {
                out.push(AgentUiAction::SendPrompt { text: slash.to_owned(), attachments: state.attachments.clone() });
            } else {
                state.composer = slash.to_owned();
                state.focus_composer = true;
            }
        }
        ui.add_space(4.0);
    }
}

/// Clean tabbed Sign-In Card for BOTH Google Account Subscription (OAuth via Gemini CLI) and API Key.
fn show_auth_card(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    config: &AgentConfig,
    p: theme::Palette,
    out: &mut Vec<AgentUiAction>,
) {
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.line_strong()))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Tab switcher: Google Account Subscription | Gemini API Key
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if pill_button(ui, "Google Account", config.backend == BackendKind::GeminiAcp, p).clicked()
                    && config.backend != BackendKind::GeminiAcp
                {
                    out.push(AgentUiAction::SetBackend(BackendKind::GeminiAcp));
                }
                if pill_button(ui, "Gemini API Key", config.backend == BackendKind::GeminiApi, p).clicked()
                    && config.backend != BackendKind::GeminiApi
                {
                    out.push(AgentUiAction::SetBackend(BackendKind::GeminiApi));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.show_auth_drawer && ghost_button(ui, "x", p.dim).clicked() {
                        state.show_auth_drawer = false;
                    }
                });
            });

            ui.add_space(8.0);

            match config.backend {
                BackendKind::GeminiAcp => {
                    let ready = state.cli_state.is_ready();
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 3.0, if ready { p.ok() } else { p.warn() });
                        ui.label(
                            RichText::new(state.cli_state.short_status())
                                .strong()
                                .size(11.5)
                                .color(if ready { p.fg } else { p.warn() }),
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Uses your Google AI Pro / Ultra / Code Assist account subscription via Google's official Gemini CLI OAuth sign-in.",
                        )
                        .size(11.0)
                        .color(p.dim),
                    );
                    ui.add_space(8.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                        match &state.cli_state {
                            GoogleCliState::SignedIn { .. } => {
                                if pill_button(ui, "Switch Account", false, p).clicked() {
                                    out.push(AgentUiAction::LaunchGoogleLogin);
                                }
                                if pill_button(ui, "Re-check", false, p).clicked() {
                                    out.push(AgentUiAction::RecheckAuth);
                                }
                            }
                            GoogleCliState::InstalledNeedsLogin { .. } => {
                                if accent_button(ui, "Sign in with Google", !state.running, p).clicked() {
                                    out.push(AgentUiAction::LaunchGoogleLogin);
                                }
                                if pill_button(ui, "Re-check", false, p).clicked() {
                                    out.push(AgentUiAction::RecheckAuth);
                                }
                            }
                            GoogleCliState::MissingCliCanInstall { .. } => {
                                if accent_button(ui, "Install Gemini CLI", !state.running, p).clicked() {
                                    out.push(AgentUiAction::InstallGoogleCli);
                                }
                                if pill_button(ui, "Re-check", false, p).clicked() {
                                    out.push(AgentUiAction::RecheckAuth);
                                }
                            }
                            GoogleCliState::MissingNodeCanBootstrap { manager } => {
                                let label = format!("1-Click Setup ({manager})");
                                if accent_button(ui, &label, !state.running, p).clicked() {
                                    out.push(AgentUiAction::InstallGoogleCli);
                                }
                                if pill_button(ui, "Re-check", false, p).clicked() {
                                    out.push(AgentUiAction::RecheckAuth);
                                }
                            }
                            GoogleCliState::MissingNodeManual => {
                                if pill_button(ui, "Copy install command", false, p).clicked() {
                                    out.push(AgentUiAction::CopyText("npm install -g @google/gemini-cli && gemini".into()));
                                }
                                if pill_button(ui, "Re-check", false, p).clicked() {
                                    out.push(AgentUiAction::RecheckAuth);
                                }
                            }
                        }
                    });

                    if let Some((ok, msg)) = &state.setup_notice {
                        ui.add_space(6.0);
                        ui.label(RichText::new(msg).size(11.0).color(if *ok { p.ok() } else { p.danger() }));
                    }

                    if !config.gemini_cli_path.is_empty() || state.show_auth_drawer {
                        ui.add_space(6.0);
                        let mut cli_path = config.gemini_cli_path.clone();
                        let resp = ui.add(
                            TextEdit::singleline(&mut cli_path)
                                .desired_width(ui.available_width())
                                .font(egui::FontId::proportional(11.0))
                                .hint_text(RichText::new("Optional custom path to gemini executable").size(11.0).color(p.faint)),
                        );
                        if resp.changed() {
                            out.push(AgentUiAction::SetCliPath(cli_path));
                        }
                    }
                }
                BackendKind::GeminiApi => {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(
                            r.center(),
                            3.0,
                            if state.api_key_configured { p.ok() } else { p.warn() },
                        );
                        ui.label(RichText::new(&state.api_key_status).strong().size(11.5).color(p.fg));
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Direct HTTPS streaming with full tool calling, thinking, and Google Search grounding. Stored privately on disk.",
                        )
                        .size(11.0)
                        .color(p.dim),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 108.0).max(90.0);
                        let resp = ui.add(
                            TextEdit::singleline(&mut state.api_key_draft)
                                .password(true)
                                .desired_width(w)
                                .font(egui::FontId::proportional(11.0))
                                .hint_text(RichText::new("Paste AIza... API key").size(11.0).color(p.faint)),
                        );
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (accent_button(ui, "Save", !state.api_key_draft.trim().is_empty(), p).clicked() || enter)
                            && !state.api_key_draft.trim().is_empty()
                        {
                            out.push(AgentUiAction::SaveApiKey(std::mem::take(&mut state.api_key_draft)));
                        }
                        if state.api_key_configured && pill_button(ui, "Clear", false, p).clicked() {
                            state.api_key_draft.clear();
                            out.push(AgentUiAction::SaveApiKey(String::new()));
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Get a key: aistudio.google.com/apikey").size(10.5).color(p.dim));
                        if ghost_button(ui, "Copy URL", p.accent_text).clicked() {
                            out.push(AgentUiAction::CopyText("https://aistudio.google.com/apikey".into()));
                        }
                    });
                }
            }
        });
}

fn starter_row(ui: &mut Ui, title: &str, badge: &str, p: theme::Palette) -> bool {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let fill = if resp.hovered() { p.row } else { p.bg };
    let border = if resp.hovered() { p.line_strong() } else { p.line };
    ui.painter().rect(rect, CornerRadius::same(4), fill, Stroke::new(1.0, border), egui::StrokeKind::Inside);

    let left_g = ui.painter().layout_no_wrap(title.to_owned(), egui::FontId::proportional(11.5), p.fg);
    ui.painter().galley(pos2(rect.left() + 8.0, rect.center().y - left_g.size().y * 0.5), left_g, p.fg);

    let right_g = ui.painter().layout_no_wrap(badge.to_owned(), egui::FontId::monospace(10.5), p.dim);
    let rx = (rect.right() - right_g.size().x - 8.0).max(rect.center().x);
    ui.painter().galley(pos2(rx, rect.center().y - right_g.size().y * 0.5), right_g, p.dim);

    resp.clicked()
}

fn paint_sparkle(g: &egui::Painter, c: egui::Pos2, r: f32, s: Stroke) {
    let k = r * 0.28;
    let pts = vec![
        pos2(c.x, c.y - r),
        pos2(c.x + k, c.y - k),
        pos2(c.x + r, c.y),
        pos2(c.x + k, c.y + k),
        pos2(c.x, c.y + r),
        pos2(c.x - k, c.y + k),
        pos2(c.x - r, c.y),
        pos2(c.x - k, c.y - k),
        pos2(c.x, c.y - r),
    ];
    g.line(pts, s);
}

fn show_message(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    idx: usize,
    msg: &ChatMessage,
    p: theme::Palette,
    out: &mut Vec<AgentUiAction>,
) {
    match msg.role {
        MessageRole::User => {
            Frame::new()
                .fill(p.row)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(9, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(60.0));
                    if !msg.attachments.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for att in &msg.attachments {
                                Frame::new()
                                    .fill(p.bg)
                                    .stroke(Stroke::new(1.0, p.line))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(att.chip_label()).size(10.0).color(p.accent_text));
                                    });
                            }
                        });
                        ui.add_space(4.0);
                    }
                    ui.label(RichText::new(&msg.text).size(12.0).color(p.fg));
                });
        }
        MessageRole::SystemSummary => {
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.label(RichText::new("Compacted Context Summary").strong().size(11.0).color(p.dim));
                    ui.add_space(2.0);
                    ui.label(RichText::new(&msg.text).size(11.0).color(p.dim));
                });
        }
        MessageRole::Assistant => {
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(9, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(60.0));

                    if !msg.thought.is_empty() {
                        let open = state.expanded_thoughts.contains(&msg.id);
                        let label = if open {
                            format!("Hide thinking ({} chars)", msg.thought.len())
                        } else {
                            format!("Thinking ({} chars)", msg.thought.len())
                        };
                        if ghost_button(ui, &label, p.dim).clicked() {
                            if open {
                                state.expanded_thoughts.remove(&msg.id);
                            } else {
                                state.expanded_thoughts.insert(msg.id);
                            }
                        }
                        if open {
                            Frame::new()
                                .fill(p.surface)
                                .stroke(Stroke::new(1.0, p.line))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(6, 4))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&msg.thought).size(11.0).color(p.dim));
                                });
                            ui.add_space(4.0);
                        }
                    }

                    if !msg.subagents.is_empty() {
                        show_subagent_roster(ui, state, &msg.subagents, p);
                        ui.add_space(4.0);
                    }

                    for tc in &msg.tool_calls {
                        show_tool_card(ui, state, tc, p);
                        ui.add_space(3.0);
                    }

                    if !msg.text.is_empty() {
                        let refs = render_markdown_cached(ui, state, idx, msg.id, &msg.text);
                        if !refs.is_empty() {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Jump:").size(10.5).color(p.dim));
                                for (path, line) in refs {
                                    if pill_button(ui, &format!("{path}:{line}"), false, p).clicked() {
                                        out.push(AgentUiAction::OpenFileAtLine { path: path.clone(), line: *line });
                                    }
                                }
                            });
                        }
                    }

                    if !msg.sources.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Sources:").size(10.5).color(p.dim));
                            for s in &msg.sources {
                                Frame::new()
                                    .fill(p.surface)
                                    .stroke(Stroke::new(1.0, p.line))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(&s.title).size(10.0).color(p.accent_text))
                                            .on_hover_text(&s.uri);
                                    });
                            }
                        });
                    }

                    if !msg.text.is_empty() || msg.checkpoint_id.is_some() || msg.usage.is_some() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if !msg.text.is_empty() {
                                if ghost_button(ui, "Copy", p.dim).clicked() {
                                    out.push(AgentUiAction::CopyText(msg.text.clone()));
                                }
                                if ghost_button(ui, "Insert", p.dim)
                                    .on_hover_text("Insert response at editor caret")
                                    .clicked()
                                {
                                    out.push(AgentUiAction::InsertIntoEditor(msg.text.clone()));
                                }
                            }
                            if let Some(ckpt_id) = msg.checkpoint_id {
                                if msg.reverted {
                                    ui.label(RichText::new("Reverted").size(10.5).color(p.dim));
                                } else if state.live_checkpoints.contains(&ckpt_id)
                                    && ghost_button(ui, "Revert Turn", p.warn()).clicked()
                                {
                                    out.push(AgentUiAction::RevertTurn(ckpt_id));
                                }
                            }
                            if let Some(u) = msg.usage {
                                if u.total() > 0 {
                                    ui.label(
                                        RichText::new(format!("{} in / {} out", u.prompt_tokens, u.output_tokens))
                                            .monospace()
                                            .size(10.0)
                                            .color(p.faint),
                                    );
                                }
                            }
                        });
                    }
                });
        }
    }
}

fn show_tool_card(ui: &mut Ui, state: &mut AgentPanelState, tc: &ToolCallRecord, p: theme::Palette) {
    let (badge, badge_col) = match tc.status {
        ToolCallStatus::PendingApproval => ("APPROVE", p.warn()),
        ToolCallStatus::Running => ("RUN", p.accent_text),
        ToolCallStatus::Completed => ("OK", p.ok()),
        ToolCallStatus::Rejected => ("DENY", p.warn()),
        ToolCallStatus::Failed => ("ERR", p.danger()),
    };
    let expanded = state.expanded_tools.contains(&tc.id);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(badge).monospace().size(9.5).color(badge_col));
                if ghost_button(ui, &tc.summary, p.fg).clicked() {
                    if expanded {
                        state.expanded_tools.remove(&tc.id);
                    } else {
                        state.expanded_tools.insert(tc.id.clone());
                    }
                }
            });
            if expanded {
                if let Some(diff) = &tc.diff {
                    show_diff_lines(ui, diff, p);
                } else if !tc.output.is_empty() {
                    ui.label(RichText::new(&tc.output).monospace().size(10.5).color(p.dim));
                }
            }
        });
}

fn show_subagent_roster(ui: &mut Ui, state: &mut AgentPanelState, list: &[SubagentProgress], p: theme::Palette) {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.accent))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 5))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("Swarm Roster ({} workers)", list.len())).strong().size(11.0).color(p.fg));
            ui.add_space(3.0);
            for w in list {
                let (dot_col, state_lbl) = match w.state {
                    SubagentState::Queued => (p.faint, "queued"),
                    SubagentState::Running => (p.accent, "running"),
                    SubagentState::Done => (p.ok(), "done"),
                    SubagentState::Failed => (p.danger(), "failed"),
                    SubagentState::Cancelled => (p.warn(), "cancelled"),
                };
                let open = state.expanded_subagents.contains(&w.id);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 12.0), Sense::hover());
                    ui.painter().circle_filled(pos2(r.center().x, r.center().y), 3.0, dot_col);
                    if ghost_button(ui, &format!("{} [{}] - {}", w.name, w.role, state_lbl), p.fg).clicked() {
                        if open {
                            state.expanded_subagents.remove(&w.id);
                        } else {
                            state.expanded_subagents.insert(w.id.clone());
                        }
                    }
                });
                if !w.summary.is_empty() && !open {
                    ui.label(RichText::new(&w.summary).size(10.5).color(p.dim));
                }
                if open && !w.output.is_empty() {
                    ui.label(RichText::new(&w.output).size(10.5).color(p.dim));
                }
            }
        });
}

fn show_plan_card(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    plan: &agent::PlanProposal,
    p: theme::Palette,
    out: &mut Vec<AgentUiAction>,
) {
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.5, p.accent))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("Plan Approval: {}", plan.title)).strong().size(12.5).color(p.fg));
            if !plan.summary.is_empty() {
                ui.add_space(2.0);
                ui.label(RichText::new(&plan.summary).size(11.5).color(p.dim));
            }
            ui.add_space(4.0);
            for (i, step) in plan.steps.iter().enumerate() {
                ui.label(RichText::new(format!("{}. {step}", i + 1)).size(11.5).color(p.fg));
            }
            if !plan.files.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Files: {}", plan.files.join(", "))).monospace().size(10.5).color(p.dim),
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if accent_button(ui, "Approve & Execute", true, p).clicked() {
                    out.push(AgentUiAction::ApprovePlan);
                }
                if pill_button(ui, "Cancel", false, p).clicked() {
                    out.push(AgentUiAction::CancelPlan);
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 62.0).max(80.0);
                ui.add(
                    TextEdit::singleline(&mut state.plan_revise_text)
                        .desired_width(w)
                        .font(egui::FontId::proportional(11.5))
                        .hint_text("Request revisions..."),
                );
                if pill_button(ui, "Revise", false, p).clicked() && !state.plan_revise_text.trim().is_empty() {
                    let fb = std::mem::take(&mut state.plan_revise_text);
                    out.push(AgentUiAction::RevisePlan(fb));
                }
            });
        });
}

fn show_question_card(ui: &mut Ui, state: &mut AgentPanelState, p: theme::Palette, out: &mut Vec<AgentUiAction>) {
    let Some(pq) = state.pending_question.as_mut() else { return };
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.5, p.accent))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.label(RichText::new("Agent Question").strong().size(11.5).color(p.accent_text));
            ui.add_space(2.0);
            ui.label(RichText::new(&pq.question.question).size(12.0).color(p.fg));
            ui.add_space(5.0);

            for (idx, opt) in pq.question.options.iter().enumerate() {
                let checked = pq.selected.get(idx).copied().unwrap_or(false);
                let rec = pq.question.recommended_index == Some(idx);
                let label = if rec { format!("{opt}  [Recommended]") } else { opt.clone() };
                let resp = ui.add(
                    egui::Button::new(RichText::new(label).size(11.5).color(if checked {
                        p.on_accent()
                    } else {
                        p.fg
                    }))
                    .fill(if checked { p.accent } else { p.surface })
                    .stroke(Stroke::new(1.0, if checked { p.accent } else { p.line }))
                    .corner_radius(CornerRadius::same(4))
                    .min_size(vec2(ui.available_width(), 24.0)),
                );
                if resp.clicked() {
                    if pq.question.allow_multiple {
                        if let Some(s) = pq.selected.get_mut(idx) {
                            *s = !*s;
                        }
                    } else {
                        for (j, s) in pq.selected.iter_mut().enumerate() {
                            *s = j == idx;
                        }
                    }
                }
                ui.add_space(3.0);
            }

            ui.add_space(3.0);
            ui.add(
                TextEdit::singleline(&mut pq.custom_text)
                    .desired_width(ui.available_width())
                    .font(egui::FontId::proportional(11.5))
                    .hint_text("Optional custom note or alternative..."),
            );
            ui.add_space(5.0);
            if accent_button(ui, "Send Answer", true, p).clicked() {
                let selected: Vec<String> = pq
                    .question
                    .options
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| pq.selected.get(*i).copied().unwrap_or(false))
                    .map(|(_, o)| o.clone())
                    .collect();
                let custom_text = pq.custom_text.clone();
                out.push(AgentUiAction::AnswerQuestion(UserAnswer { selected, custom_text }));
            }
        });
}

fn show_approval_card(ui: &mut Ui, app: &super::PendingApproval, p: theme::Palette, out: &mut Vec<AgentUiAction>) {
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.5, p.warn()))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.label(RichText::new(format!("Approve Tool: {}", app.tool_name)).strong().size(12.0).color(p.warn()));
            ui.label(RichText::new(&app.summary).size(11.5).color(p.fg));
            if let Some(diff) = &app.diff {
                ui.add_space(4.0);
                show_diff_lines(ui, diff, p);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if accent_button(ui, "Approve", true, p).clicked() {
                    out.push(AgentUiAction::ApproveTool);
                }
                if pill_button(ui, "Reject", false, p).clicked() {
                    out.push(AgentUiAction::RejectTool);
                }
            });
        });
}

fn show_diff_lines(ui: &mut Ui, diff: &str, p: theme::Palette) {
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            for line in diff.lines().take(40) {
                let col = if line.starts_with('+') && !line.starts_with("+++") {
                    p.ok()
                } else if line.starts_with('-') && !line.starts_with("---") {
                    p.danger()
                } else if line.starts_with("@@") {
                    p.accent_text
                } else {
                    p.dim
                };
                ui.label(RichText::new(line).monospace().size(10.5).color(col));
            }
        });
}

// Within a thread replies are append-only. Include the row so a damaged
// history with duplicate message IDs cannot alias another reply's layout.
fn render_markdown_cached<'a>(
    ui: &mut Ui,
    state: &'a mut AgentPanelState,
    idx: usize,
    msg_id: u64,
    text: &str,
) -> &'a [(String, usize)] {
    let key = (msg_id, text.len());
    let reply = state.markdown_cache.entry(idx).or_insert_with(|| super::CachedReply::new(key, text));
    if reply.key != key {
        *reply = super::CachedReply::new(key, text);
    }
    reply.parsed.show_inline(ui, text);
    &reply.refs
}

/// Extracts unique `path:line` tokens (e.g. `src/main.rs:42`) for one-click editor jump links.
pub fn extract_file_line_refs(text: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|c: char| matches!(c, '`' | '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\''));
        let Some((path, rest)) = token.rsplit_once(':') else { continue };
        let line_part = rest.split(':').next().unwrap_or("");
        let Ok(line) = line_part.parse::<usize>() else { continue };
        if line == 0 || path.is_empty() || path.contains("://") || !path.contains('.') {
            continue;
        }
        let clean = path.to_owned();
        if !out.iter().any(|(p, l)| p == &clean && *l == line) {
            out.push((clean, line));
            if out.len() == 6 {
                break;
            }
        }
    }
    out
}
