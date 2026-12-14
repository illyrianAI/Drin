//! Floating `Ctrl+K` Inline Edit prompt overlay anchored over the active editor.
//!
//! Styled cleanly after Drin Pro's floating Find bar: flat fills, 1 px border, 3 px radius,
//! one popup shadow, zoom-aware width, quick action chips, and Keep / Undo review bar.

use super::AgentUiAction;
use crate::{panels::modal, theme};
use egui::{pos2, vec2, Area, Context, Frame, Key, Margin, Order, Rect, RichText, Stroke, TextEdit};

#[derive(Default)]
pub struct InlinePromptState {
    pub open: bool,
    pub prompt: String,
    pub running: bool,
    pub status: String,
    pub error: Option<String>,
    /// Set once an inline edit has been applied to the active tab as one undo step.
    pub applied_summary: Option<String>,
    pub has_selection: bool,
    pub focus_input: bool,
}

impl InlinePromptState {
    pub fn open_for(&mut self, has_selection: bool, initial_prompt: Option<&str>) {
        self.open = true;
        self.has_selection = has_selection;
        self.error = None;
        self.applied_summary = None;
        self.status.clear();
        if let Some(p) = initial_prompt {
            self.prompt = p.to_owned();
        }
        self.focus_input = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.running = false;
        self.status.clear();
        self.error = None;
        self.applied_summary = None;
        self.focus_input = false;
    }
}

pub fn show(ctx: &Context, state: &mut InlinePromptState, editor_rect: Rect, out: &mut Vec<AgentUiAction>) {
    if !state.open {
        return;
    }
    let zoom = ctx.pixels_per_point().max(1.0);
    let width = (480.0_f32.min(editor_rect.width() - 32.0)).max(260.0);
    let anchor = pos2(editor_rect.center().x - width * 0.5, editor_rect.top() + (14.0 / zoom).max(10.0));

    Area::new(egui::Id::unique("drin-agent-inline-prompt")).order(Order::Foreground).fixed_pos(anchor).show(
        ctx,
        |ui| {
            let p = theme::palette(ui);
            let shadow = ui.style().visuals.popup_shadow;
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line_strong()))
                .corner_radius(3)
                .shadow(shadow)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(width);

                    ui.horizontal(|ui| {
                        let title = if state.has_selection {
                            "Agent Inline Edit (Selection)"
                        } else {
                            "Agent Inline Insert (At Caret)"
                        };
                        ui.label(RichText::new(title).strong().size(11.5).color(p.fg));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Esc").on_hover_text("Close inline prompt").clicked() {
                                out.push(AgentUiAction::InlineClose);
                            }
                        });
                    });

                    ui.add_space(4.0);

                    if let Some(summary) = &state.applied_summary {
                        ui.label(RichText::new(summary).size(11.5).color(p.ok()));
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if modal::primary(ui, "Keep (Enter)") || ui.input(|i| i.key_pressed(Key::Enter)) {
                                out.push(AgentUiAction::InlineKeep);
                            }
                            if modal::plain(ui, "Undo (Esc)") || ui.input(|i| i.key_pressed(Key::Escape)) {
                                out.push(AgentUiAction::InlineUndo);
                            }
                        });
                        return;
                    }

                    ui.horizontal(|ui| {
                        let input_w = (width - 78.0).max(140.0);
                        let resp = ui.add_enabled(
                            !state.running,
                            TextEdit::singleline(&mut state.prompt)
                                .desired_width(input_w)
                                .hint_text("Describe the edit or text to generate..."),
                        );
                        if state.focus_input {
                            resp.request_focus();
                            state.focus_input = false;
                        }
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if state.running {
                            if modal::destructive(ui, "Stop") {
                                out.push(AgentUiAction::CancelRun);
                            }
                        } else if (modal::primary(ui, "Run") || enter) && !state.prompt.trim().is_empty() {
                            out.push(AgentUiAction::InlineSubmit(state.prompt.trim().to_owned()));
                        }
                    });

                    if !state.running {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
                            for (lbl, instruction) in [
                                ("Rewrite", "Rewrite clearly and naturally, preserving meaning."),
                                ("Concise", "Make this more concise without losing key information."),
                                ("Fix", "Fix grammar, spelling, or code issues cleanly."),
                                ("Expand", "Expand with helpful detail and structure."),
                            ] {
                                if ui.small_button(lbl).clicked() {
                                    state.prompt = instruction.to_owned();
                                    out.push(AgentUiAction::InlineSubmit(instruction.to_owned()));
                                }
                            }
                        });
                    } else if !state.status.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&state.status).size(11.0).color(p.dim));
                    }

                    if let Some(err) = &state.error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(err).size(11.0).color(p.danger()));
                    }

                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        if state.running {
                            out.push(AgentUiAction::CancelRun);
                        } else {
                            out.push(AgentUiAction::InlineClose);
                        }
                    }
                });
        },
    );
}
