//! Calm single-row Drin Pro top header for the Agent Panel.
//!
//! Model, backend, approval mode, and role controls live cleanly inside the bottom Composer bar
//! so the top bar stays uncluttered: Thread switcher on the left; New, Compact, Auth badge, and
//! Dock menu on the right.

use super::{ghost_button, menu_row, AgentPanelState, AgentUiAction};
use crate::{
    actions::{Action, Actions},
    theme,
};
use agent::{AgentConfig, BackendKind};
use app_io::settings::DockSlot;
use egui::{vec2, CornerRadius, RichText, Stroke, Ui};

pub fn show(
    ui: &mut Ui,
    state: &mut AgentPanelState,
    config: &AgentConfig,
    slot: DockSlot,
    window_actions: &mut Actions,
    out: &mut Vec<AgentUiAction>,
) {
    let p = theme::palette(ui);

    ui.horizontal(|ui| {
        ui.set_height(26.0);
        ui.spacing_mut().item_spacing.x = 4.0;

        // Left: Thread selector menu button (clean 12px title, no oversized ComboBox)
        let title = truncate_title(&state.thread.title, 22);
        ui.menu_button(RichText::new(format!("{title}  v")).strong().size(12.0).color(p.fg), |ui| {
            ui.set_min_width(190.0);
            if menu_row(ui, false, "+ New thread", None, p) {
                out.push(AgentUiAction::NewThread);
                ui.close();
            }
            if !state.thread_list.is_empty() {
                ui.separator();
                for meta in &state.thread_list {
                    let active = meta.id == state.thread.id;
                    ui.horizontal(|ui| {
                        let label = format!("{} ({})", truncate_title(&meta.title, 24), meta.message_count);
                        if menu_row(ui, active, &label, None, p) && !active {
                            out.push(AgentUiAction::SwitchThread(meta.id.clone()));
                            ui.close();
                        }
                        if !active && ghost_button(ui, "x", p.faint).on_hover_text("Delete thread").clicked() {
                            out.push(AgentUiAction::DeleteThread(meta.id.clone()));
                        }
                    });
                }
            }
        });

        // Right: New, Compact, Auth status pill, Dock `...` menu
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            ui.menu_button(RichText::new("...").size(12.0).color(p.dim), |ui| {
                ui.set_min_width(175.0);
                for (target, label) in [
                    (DockSlot::Primary, "Move to Primary Side Bar"),
                    (DockSlot::Secondary, "Move to Secondary Side Bar"),
                    (DockSlot::Bottom, "Move to Bottom Panel"),
                ] {
                    if target != slot && menu_row(ui, false, label, None, p) {
                        window_actions
                            .push(Action::MoveView { view: std::borrow::Cow::Borrowed("agent"), slot: target });
                        ui.close();
                    }
                }
                ui.separator();
                if menu_row(ui, false, "Hide Agent Panel", None, p) {
                    window_actions.push(Action::Run(crate::commands::Command::ToggleAgent));
                    ui.close();
                }
            });

            // Auth status pill with painted dot
            let ready = state.is_backend_ready(config.backend);
            let dot_color = if ready { p.ok() } else { p.warn() };
            let auth_text = match (config.backend, ready) {
                (BackendKind::GeminiAcp, true) => "Google",
                (BackendKind::GeminiApi, true) => "API Key",
                (_, false) => "Sign in",
            };
            let btn_resp = ui
                .add(
                    egui::Button::new(RichText::new(format!("   {auth_text}")).size(11.0).color(if ready {
                        p.fg
                    } else {
                        p.warn()
                    }))
                    .fill(if state.show_auth_drawer { p.row } else { p.bg })
                    .stroke(Stroke::new(1.0, if state.show_auth_drawer { p.accent } else { p.line }))
                    .corner_radius(CornerRadius::same(4))
                    .min_size(vec2(0.0, 22.0)),
                )
                .on_hover_text("Google Account subscription & Gemini API Key settings");
            let dot_pos = egui::pos2(btn_resp.rect.left() + 9.0, btn_resp.rect.center().y);
            ui.painter().circle_filled(dot_pos, 3.0, dot_color);
            if btn_resp.clicked() {
                state.show_auth_drawer = !state.show_auth_drawer;
            }

            if !state.running
                && state.thread.messages.len() > 4
                && ghost_button(ui, "Compact", p.dim).on_hover_text("Summarize older turns to save context").clicked()
            {
                out.push(AgentUiAction::CompactThread);
            }

            if ghost_button(ui, "+", p.fg).on_hover_text("New thread").clicked() {
                out.push(AgentUiAction::NewThread);
            }
        });
    });
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let prefix: String = s.chars().take(max_chars.saturating_sub(3)).collect();
    format!("{prefix}...")
}
