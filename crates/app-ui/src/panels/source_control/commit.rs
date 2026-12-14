//! Keep the message and commit action visible. Ask for identity only when needed.

use crate::{i18n::tr, theme};
use egui::{pos2, vec2, Button, CornerRadius, FontId, RichText, Sense, Stroke, TextEdit};
use git_companion::Operation;

#[derive(Default)]
pub(super) struct Output {
    pub operation: Option<Operation>,
    pub persist_identity: Option<(String, String)>,
    pub request_head_message: bool,
}

#[derive(Default)]
pub(super) struct Form {
    name: String,
    email: String,
    persisted_name: String,
    persisted_email: String,
    message: String,
    identity_open: bool,
    missing_identity_hint: bool,
    amend: bool,
}

impl Form {
    pub(super) fn load_identity(&mut self, settings: &app_io::Settings) {
        if let Some(name) = settings.builtin_setting("drin.git", "author_name").and_then(|v| v.as_str()) {
            if self.name.is_empty() && !name.trim().is_empty() {
                self.name = name.to_owned();
                self.persisted_name = self.name.clone();
            }
        }
        if let Some(email) = settings.builtin_setting("drin.git", "author_email").and_then(|v| v.as_str()) {
            if self.email.is_empty() && !email.trim().is_empty() {
                self.email = email.to_owned();
                self.persisted_email = self.email.clone();
            }
        }
    }

    pub(super) fn set_amend_message(&mut self, msg: &str) {
        if self.amend && self.message.trim().is_empty() && !msg.trim().is_empty() {
            self.message = msg.to_owned();
        }
    }

    pub(super) fn reset_message(&mut self) {
        self.message.clear();
        self.amend = false;
    }

    /// Resets per-repository commit state while preserving the user's author identity across folder switches.
    pub(super) fn reset_for_folder(&mut self) {
        self.message.clear();
        self.amend = false;
        self.missing_identity_hint = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        can_start: bool,
        has_staged: bool,
        has_unstaged: bool,
        has_conflicts: bool,
        merge: Option<&str>,
        has_head: bool,
        head_message: Option<&str>,
    ) -> Output {
        let p = theme::palette(ui);
        let width = ui.available_width();
        let placeholder = if cfg!(target_os = "macos") {
            tr("scm.message_mac", "Message (⌘+Enter to commit)")
        } else {
            tr("scm.message_hint", "Message (Ctrl+Enter to commit)")
        };
        let editor_response = egui::Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0, p.line_strong()))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(5, 4))
            .show(ui, |ui| {
                ui.add_sized(
                    [ui.available_width(), 48.0],
                    TextEdit::multiline(&mut self.message)
                        .hint_text(placeholder)
                        .char_limit(8192)
                        .frame(egui::Frame::NONE),
                )
            })
            .inner;

        let auto_stage = !has_staged && has_unstaged && !has_conflicts && merge.is_none() && !self.amend;
        let can_commit =
            can_start && !has_conflicts && (merge.is_some() || has_staged || auto_stage || (self.amend && has_head));
        let enabled = can_commit && !self.message.trim().is_empty();
        let disabled_reason = if !can_start {
            Some(tr("scm.disabled_busy", "Wait for the current Git operation to finish."))
        } else if has_conflicts {
            Some(tr("scm.disabled_conflicts", "Resolve merge conflicts before committing."))
        } else if !has_staged && !has_unstaged && merge.is_none() && !(self.amend && has_head) {
            Some(tr("scm.disabled_no_staged", "Stage changes before committing."))
        } else if self.message.trim().is_empty() {
            Some(tr("scm.disabled_empty_msg", "Enter a commit message."))
        } else {
            None
        };

        let shortcut = editor_response.has_focus()
            && enabled
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        let amend = merge.is_none() && self.amend;
        let label = if merge.is_some() {
            tr("scm.commit_merge", "Commit Merge")
        } else if auto_stage {
            std::borrow::Cow::Borrowed("Stage All & Commit")
        } else {
            tr("scm.commit_action", "Commit")
        };
        let button = if enabled {
            Button::new(RichText::new(label).strong().color(p.on_accent())).fill(p.accent).corner_radius(3)
        } else {
            Button::new(RichText::new(label).color(p.faint))
                .fill(p.row)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(3)
        };
        let mut commit_resp = ui.add_enabled(enabled, button.min_size(vec2(width, 25.0)));
        if let Some(reason) = disabled_reason {
            commit_resp = commit_resp.on_disabled_hover_text(reason);
        }
        let clicked = commit_resp.clicked() || shortcut;

        let missing = self.name.trim().is_empty() || self.email.trim().is_empty();
        let mut focus_missing_identity = false;
        if !missing {
            self.missing_identity_hint = false;
        } else if clicked {
            self.identity_open = true;
            self.missing_identity_hint = true;
            focus_missing_identity = true;
        }

        // Inline metadata row: Author chip + Amend checkbox on the left, first-line char counter on the right.
        let mut request_head_message = false;
        let first_line_len = self.message.lines().next().map_or(0, |line| line.chars().count());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
                if first_line_len > 0 {
                    let count_color = if first_line_len > 72 {
                        p.danger()
                    } else if first_line_len > 50 {
                        p.warn()
                    } else {
                        p.faint
                    };
                    ui.label(RichText::new(first_line_len.to_string()).monospace().size(11.0).color(count_color))
                        .on_hover_text(tr("scm.subject_len_tip", "First-line length (recommended <= 50, max 72)"));
                }
                ui.with_layout(crate::i18n::horizontal(egui::Align::Center), |ui| {
                    if author_chip(ui, &self.name, missing, p).clicked() {
                        self.identity_open = !self.identity_open;
                    }
                    if merge.is_none() && has_head {
                        let before = self.amend;
                        ui.checkbox(&mut self.amend, tr("scm.amend", "Amend"));
                        if !before && self.amend && self.message.trim().is_empty() {
                            if let Some(msg) = head_message.filter(|s| !s.is_empty()) {
                                self.message = msg.to_owned();
                            } else {
                                request_head_message = true;
                            }
                        }
                    } else {
                        self.amend = false;
                    }
                });
            });
        });

        let mut should_persist = false;
        if self.identity_open {
            if self.missing_identity_hint {
                ui.label(
                    RichText::new(tr("scm.identity_required", "Enter author name and email to commit."))
                        .small()
                        .color(p.warn()),
                );
            }
            let name_resp = ui.add_sized(
                [width, 22.0],
                TextEdit::singleline(&mut self.name).hint_text(tr("scm.author_name", "Author name")).char_limit(128),
            );
            let email_resp = ui.add_sized(
                [width, 22.0],
                TextEdit::singleline(&mut self.email).hint_text(tr("scm.author_email", "Author email")).char_limit(254),
            );
            if name_resp.lost_focus() || email_resp.lost_focus() {
                should_persist = true;
            }
            if focus_missing_identity {
                if self.name.trim().is_empty() {
                    name_resp.request_focus();
                } else {
                    email_resp.request_focus();
                }
            }
            if !self.name.trim().is_empty() && !self.email.trim().is_empty() {
                self.missing_identity_hint = false;
            }
        }
        let operation = if clicked && !missing {
            should_persist = true;
            let (name, email, message) = (self.name.clone(), self.email.clone(), self.message.clone());
            Some(match merge {
                Some(expected) => Operation::CommitMerge { name, email, message, expected: expected.to_owned() },
                None => Operation::Commit { name, email, message, amend, stage_all: auto_stage },
            })
        } else {
            None
        };
        let persist_identity =
            if should_persist && (self.name != self.persisted_name || self.email != self.persisted_email) {
                self.persisted_name = self.name.clone();
                self.persisted_email = self.email.clone();
                Some((self.name.clone(), self.email.clone()))
            } else {
                None
            };
        Output { operation, persist_identity, request_head_message }
    }
}

fn author_chip(ui: &mut egui::Ui, name: &str, missing: bool, p: theme::Palette) -> egui::Response {
    let label = if missing {
        tr("scm.author_unset", "Author").into_owned()
    } else {
        let trimmed = name.trim();
        let short = match trimmed.char_indices().nth(18) {
            Some((cut, _)) => format!("Author: {}…", &trimmed[..cut]),
            None => format!("Author: {trimmed}"),
        };
        short
    };
    let fg = if missing { p.warn() } else { p.dim };
    let galley = ui.painter().layout_no_wrap(label, FontId::proportional(11.0), fg);
    let dot_w = if missing { 9.0 } else { 0.0 };
    let size = vec2(galley.size().x + 10.0 + dot_w, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let fill = if resp.hovered() { p.row } else { p.surface };
    let stroke_color = if missing { p.warn().gamma_multiply(0.6) } else { p.line };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), fill);
    painter.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, stroke_color), egui::StrokeKind::Inside);
    let mut text_x = rect.left() + 5.0;
    if missing {
        painter.circle_filled(pos2(text_x + 2.5, rect.center().y), 2.5, p.warn());
        text_x += dot_w;
    }
    painter.galley(pos2(text_x, rect.center().y - galley.size().y * 0.5), galley, fg);
    resp.on_hover_text(tr("scm.commit_identity", "Commit identity"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_persisted_author_identity_from_builtin_settings() {
        let mut settings = app_io::Settings::default();
        settings.set_builtin_setting("drin.git", "author_name", serde_json::Value::String("Ada Lovelace".into()));
        settings.set_builtin_setting("drin.git", "author_email", serde_json::Value::String("ada@example.com".into()));
        let mut form = Form::default();
        form.load_identity(&settings);
        assert_eq!(form.name, "Ada Lovelace");
        assert_eq!(form.email, "ada@example.com");
    }

    #[test]
    fn set_amend_message_populates_multiline_body_only_when_empty() {
        let mut form = Form { amend: true, ..Form::default() };
        form.set_amend_message("Subject\n\nBody line 1\nBody line 2");
        assert_eq!(form.message, "Subject\n\nBody line 1\nBody line 2");

        // Does not clobber user-typed message.
        form.set_amend_message("Other");
        assert_eq!(form.message, "Subject\n\nBody line 1\nBody line 2");
    }
}
