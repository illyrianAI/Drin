//! Unified Drin Pro Composer Card pinned cleanly to the bottom of the Agent Panel.
//!
//! Includes `/` slash-command autocomplete and `@file` autocomplete directly above the box,
//! compact context chips (`+ Tab`, `+ Selection`, `@file`), borderless multi-line prompt input,
//! and an integrated bottom control bar (Backend, Model, Approval Mode, Role/Thinking/Search, Send/Stop).

use super::{accent_button, ghost_button, menu_row, pill_button, ActiveTabHint, AgentPanelState, AgentUiAction};
use crate::theme::Palette;
use agent::{
    builtin_commands, filter_commands, AgentConfig, ApprovalMode, BackendKind, ContextAttachment, RolePreset,
    SlashCommandDef,
};
use egui::{vec2, CornerRadius, FontId, Frame, Key, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};

pub fn show(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    config: &AgentConfig,
    active_tab: Option<&ActiveTabHint>,
    p: Palette,
    out: &mut Vec<AgentUiAction>,
) {
    // 1. Slash (`/`) or File (`@`) autocomplete popup rendered cleanly ABOVE the composer box
    let slash_query = active_slash_token(&state.composer);
    let at_query = if slash_query.is_none() { active_at_token(&state.composer) } else { None };
    let mut popup_consumed_enter = false;

    if let Some((token_start, query)) = slash_query {
        let mut all = builtin_commands();
        all.extend(state.custom_commands.iter().cloned());
        let matches = filter_commands(&all, &query);
        if !matches.is_empty() {
            state.slash_selected = state.slash_selected.min(matches.len() - 1);
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                state.slash_selected = (state.slash_selected + 1) % matches.len();
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                state.slash_selected = state.slash_selected.checked_sub(1).unwrap_or(matches.len() - 1);
            }
            let accept_key = ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, Key::Tab) || i.consume_key(egui::Modifiers::NONE, Key::Enter)
            });
            let mut chosen: Option<SlashCommandDef> = accept_key.then(|| matches[state.slash_selected].clone());
            if chosen.is_some() {
                popup_consumed_enter = true;
            }
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.line_strong()))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    ScrollArea::vertical().id_salt("agent-slash-popup").max_height(148.0).show(ui, |ui| {
                        for (idx, cmd) in matches.iter().take(12).enumerate() {
                            let label = format!("/{}  [{}]  {}", cmd.name, cmd.category.label(), cmd.description);
                            if menu_row(ui, idx == state.slash_selected, &label, None, p) {
                                chosen = Some(cmd.clone());
                            }
                        }
                    });
                });
            ui.add_space(4.0);
            if let Some(cmd) = chosen {
                let prefix = &state.composer[..token_start];
                state.composer = format!("{prefix}/{} ", cmd.name);
                state.slash_selected = 0;
                state.focus_composer = true;
            }
        }
    } else if let Some((token_start, query)) = at_query {
        let q = query.to_ascii_lowercase();
        let matches: Vec<&String> = state
            .workspace_files_cache
            .iter()
            .filter(|f| q.is_empty() || f.to_ascii_lowercase().contains(&q))
            .take(10)
            .collect();
        if !matches.is_empty() {
            state.at_selected = state.at_selected.min(matches.len() - 1);
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                state.at_selected = (state.at_selected + 1) % matches.len();
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                state.at_selected = state.at_selected.checked_sub(1).unwrap_or(matches.len() - 1);
            }
            let accept_key = ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, Key::Tab) || i.consume_key(egui::Modifiers::NONE, Key::Enter)
            });
            let mut chosen: Option<String> = accept_key.then(|| matches[state.at_selected].clone());
            if chosen.is_some() {
                popup_consumed_enter = true;
            }
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.line_strong()))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    ScrollArea::vertical().id_salt("agent-at-popup").max_height(132.0).show(ui, |ui| {
                        for (idx, rel) in matches.iter().enumerate() {
                            if menu_row(ui, idx == state.at_selected, rel, None, p) {
                                chosen = Some((*rel).clone());
                            }
                        }
                    });
                });
            ui.add_space(4.0);
            if let Some(rel) = chosen {
                state.composer.truncate(token_start);
                if !state
                    .attachments
                    .iter()
                    .any(|a| matches!(a, ContextAttachment::WorkspaceFile { rel_path } if rel_path == &rel))
                {
                    state.attachments.push(ContextAttachment::WorkspaceFile { rel_path: rel });
                }
                state.at_selected = 0;
                state.focus_composer = true;
            }
        }
    }

    // 2. Unified Composer Box (Context strip + borderless prompt + integrated toolbar)
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.line_strong()))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Compact context chips row
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
                let mut remove_idx = None;
                for (i, att) in state.attachments.iter().enumerate() {
                    Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(CornerRadius::same(3))
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                ui.label(RichText::new(att.chip_label()).size(10.5).color(p.accent_text));
                                if ghost_button(ui, "x", p.dim).clicked() {
                                    remove_idx = Some(i);
                                }
                            });
                        });
                }
                if let Some(idx) = remove_idx {
                    state.attachments.remove(idx);
                }

                if let Some(tab) = active_tab {
                    let has_doc =
                        state.attachments.iter().any(|a| matches!(a, ContextAttachment::ActiveDocument { .. }));
                    if !has_doc && pill_button(ui, "+ Tab", false, p).on_hover_text("Attach active document").clicked()
                    {
                        state.attachments.push(ContextAttachment::ActiveDocument {
                            tab_id: tab.tab_id,
                            revision: tab.revision,
                            title: tab.title.clone(),
                            path: tab.path.clone(),
                            char_count: tab.char_count,
                        });
                    }
                    if tab.selection.is_some() {
                        let has_sel =
                            state.attachments.iter().any(|a| matches!(a, ContextAttachment::Selection { .. }));
                        if !has_sel
                            && pill_button(ui, "+ Selection", false, p).on_hover_text("Attach selection").clicked()
                        {
                            out.push(AgentUiAction::AttachSelection(tab.clone()));
                        }
                    }
                }
            });

            ui.add_space(4.0);

            // Clean borderless multi-line input
            let enter_send = !popup_consumed_enter
                && ui.input(|i| {
                    i.key_pressed(Key::Enter) && !i.modifiers.shift && !i.modifiers.ctrl && !i.modifiers.alt
                });
            let resp = ScrollArea::vertical()
                .id_salt("agent-composer-scroll")
                .max_height(88.0)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut state.composer)
                            .frame(Frame::NONE)
                            .desired_rows(2)
                            .desired_width(ui.available_width())
                            .font(FontId::proportional(12.0))
                            .hint_text(RichText::new("Ask Gemini...  / workflows  @ files").size(12.0).color(p.faint)),
                    )
                })
                .inner;

            if state.focus_composer {
                resp.request_focus();
                state.focus_composer = false;
            }
            let trigger_send = resp.has_focus() && enter_send && !state.running;
            if trigger_send && state.composer.ends_with('\n') {
                state.composer.pop();
            }

            ui.add_space(6.0);

            // Integrated compact bottom control bar (Backend · Model · Mode · Options · Send)
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                // Backend toggle pill (Google Account CLI vs API Key)
                let backend_lbl = match config.backend {
                    BackendKind::GeminiAcp => "Google",
                    BackendKind::GeminiApi => "API",
                };
                if pill_button(ui, backend_lbl, false, p)
                    .on_hover_text("Switch between Google Account (Gemini CLI) and Gemini API Key")
                    .clicked()
                {
                    let next = match config.backend {
                        BackendKind::GeminiApi => BackendKind::GeminiAcp,
                        BackendKind::GeminiAcp => BackendKind::GeminiApi,
                    };
                    out.push(AgentUiAction::SetBackend(next));
                }

                // Model selector menu (Gemini 4 & 3.8 + live API refresh + custom ID)
                let short_model = config.model.strip_prefix("gemini-").unwrap_or(&config.model);
                ui.menu_button(RichText::new(format!("{short_model} v")).size(11.0).color(p.fg), |ui| {
                    ui.set_min_width(230.0);
                    for m in &state.models {
                        let sel = m.id == config.model;
                        if menu_row(ui, sel, &m.display_name, Some(&m.id), p) && !sel {
                            state.model_draft = m.id.clone();
                            out.push(AgentUiAction::SetModel(m.id.clone()));
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.label(RichText::new("Custom model ID:").size(10.5).color(p.dim));
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            TextEdit::singleline(&mut state.model_draft)
                                .desired_width(150.0)
                                .font(FontId::proportional(11.5)),
                        );
                        if (pill_button(ui, "Use", false, p).clicked()
                            || (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))))
                            && !state.model_draft.trim().is_empty()
                        {
                            out.push(AgentUiAction::SetModel(state.model_draft.trim().to_owned()));
                            ui.close();
                        }
                    });
                    if config.backend == BackendKind::GeminiApi {
                        ui.add_space(4.0);
                        if menu_row(ui, false, "Refresh live models from Gemini API", None, p) {
                            out.push(AgentUiAction::RefreshModels);
                            ui.close();
                        }
                    }
                });

                // Approval mode menu
                let mode_col = match config.approval {
                    ApprovalMode::Yolo => p.warn(),
                    ApprovalMode::AutoEdit => p.accent_text,
                    ApprovalMode::Ask => p.dim,
                };
                ui.menu_button(
                    RichText::new(format!("{} v", config.approval.label())).size(11.0).color(mode_col),
                    |ui| {
                        ui.set_min_width(195.0);
                        for (mode, desc) in [
                            (ApprovalMode::Ask, "Ask before file edits & shell commands"),
                            (ApprovalMode::AutoEdit, "Auto-approve edits; ask before delete/shell"),
                            (ApprovalMode::Yolo, "Auto-approve all tool calls"),
                        ] {
                            if menu_row(ui, config.approval == mode, mode.label(), Some(desc), p)
                                && config.approval != mode
                            {
                                out.push(AgentUiAction::SetApproval(mode));
                                ui.close();
                            }
                        }
                    },
                );

                // Role + Thinking + Search options menu
                let opts_active = config.thinking || config.search_grounding || config.role != RolePreset::Assistant;
                ui.menu_button(
                    RichText::new("Tune v").size(11.0).color(if opts_active { p.accent_text } else { p.dim }),
                    |ui| {
                        ui.set_min_width(185.0);
                        ui.label(RichText::new("Role preset").size(10.5).color(p.dim));
                        for r in RolePreset::ALL {
                            if menu_row(ui, config.role == r, r.label(), None, p) && config.role != r {
                                out.push(AgentUiAction::SetRole(r));
                                ui.close();
                            }
                        }
                        if config.backend == BackendKind::GeminiApi {
                            ui.separator();
                            let mut think = config.thinking;
                            if ui.checkbox(&mut think, RichText::new("Thinking mode").size(11.5)).changed() {
                                out.push(AgentUiAction::ToggleThinking(think));
                            }
                            let mut search = config.search_grounding;
                            if ui.checkbox(&mut search, RichText::new("Google Search").size(11.5)).changed() {
                                out.push(AgentUiAction::ToggleSearch(search));
                            }
                        }
                    },
                );

                // Right-aligned Send / Stop primary button
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.running {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Stop").strong().size(11.5).color(p.on_accent()))
                                    .fill(p.danger())
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(vec2(52.0, 24.0)),
                            )
                            .clicked()
                        {
                            out.push(AgentUiAction::CancelRun);
                        }
                    } else {
                        let can_send = !state.composer.trim().is_empty();
                        let clicked = accent_button(ui, "Send", can_send, p).clicked();
                        if (clicked || trigger_send) && can_send {
                            let text = std::mem::take(&mut state.composer);
                            let atts = std::mem::take(&mut state.attachments);
                            out.push(AgentUiAction::SendPrompt { text, attachments: atts });
                        }
                    }
                });
            });
        });
}

fn active_slash_token(input: &str) -> Option<(usize, String)> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') || input.ends_with(char::is_whitespace) {
        return None;
    }
    let last_ws = input.rsplit_once(char::is_whitespace).map_or(0, |(_, tail)| input.len() - tail.len());
    let token = &input[last_ws..];
    let rest = token.strip_prefix('/')?;
    let before = input[..last_ws].trim();
    if !before.is_empty() && !before.split_whitespace().all(|w| w.starts_with('/')) {
        return None;
    }
    Some((last_ws, rest.to_owned()))
}

fn active_at_token(input: &str) -> Option<(usize, String)> {
    if input.ends_with(char::is_whitespace) {
        return None;
    }
    let last_ws = input.rsplit_once(char::is_whitespace).map_or(0, |(_, tail)| input.len() - tail.len());
    let token = &input[last_ws..];
    let rest = token.strip_prefix('@')?;
    Some((last_ws, rest.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_start_skips_entire_unicode_space() {
        assert_eq!(active_slash_token("/plan\u{3000}/fix"), Some((8, "fix".into())));
        assert_eq!(active_at_token("hi\u{a0}@foo"), Some((4, "foo".into())));
    }
}
