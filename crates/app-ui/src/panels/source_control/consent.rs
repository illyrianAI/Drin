//! First-open internet consent for the built-in Git provider.

use crate::{i18n::tr, theme};
use extensions::Runtime;
use std::sync::mpsc;

#[derive(Default)]
pub(super) struct Prompt {
    pending: Option<mpsc::Receiver<Result<(), String>>>,
    error: Option<String>,
}

impl Prompt {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, runtime: Runtime) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(result) => {
                    self.error = result.err();
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.error =
                        Some(tr("scm.internet_save_failed", "Could not save your internet preference.").into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(can_allow) = runtime.git_first_internet_prompt() else { return };
        let palette = theme::palette(ui);
        let mut choice = None;
        egui::Frame::new()
            .fill(palette.surface)
            .stroke(egui::Stroke::new(1.0, palette.line))
            .corner_radius(3)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong(tr("scm.internet_question", "Allow Drin Git to access the internet?"));
                ui.label(tr(
                    "scm.internet_explanation",
                    "Local Git works either way. Each remote host will need its own approval.",
                ));
                ui.horizontal_wrapped(|ui| {
                    let ready = self.pending.is_none();
                    if ui
                        .add_enabled(ready && can_allow, egui::Button::new(tr("scm.internet_allow", "Allow")))
                        .clicked()
                    {
                        choice = Some(true);
                    }
                    if ui.add_enabled(ready, egui::Button::new(tr("scm.internet_deny", "Deny"))).clicked() {
                        choice = Some(false);
                    }
                });
                if !can_allow {
                    ui.label(tr("scm.internet_unavailable", "Internet access is unavailable."));
                }
                if let Some(error) = &self.error {
                    ui.colored_label(palette.danger(), error);
                }
            });
        ui.add_space(6.0);
        if let Some(allowed) = choice {
            let (send, receive) = mpsc::sync_channel(1);
            let ctx = ui.ctx().clone();
            match std::thread::Builder::new().name("drin-git-consent".into()).spawn(move || {
                let _ = send.send(runtime.decide_git_internet(allowed).map_err(|error| error.to_string()));
                ctx.request_repaint();
            }) {
                Ok(_) => {
                    self.pending = Some(receive);
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }
}
