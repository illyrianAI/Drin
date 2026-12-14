//! The install dialog: everything a user needs to decide, shown before anything is written.

use super::{ext_jobs::Consent, EditorWindow};
use crate::{i18n::tr, theme};
use egui::{Context, RichText};
use extensions::{InstallAction, Trust};

fn permission_text(permission: &str) -> &'static str {
    match permission {
        "document:read" => "document:read: reads the open document or selection when invoked",
        "document:replace" => "document:replace: can replace text in the open document (as one undo step)",
        "storage" => "storage: keeps up to 1 MiB of its own data between sessions",
        extensions::internet::PERMISSION => "internet access requires approval for each destination",
        _ => "unknown permission",
    }
}

/// The dialog's lines, separate from drawing so they can be tested.
pub(super) fn summary(c: &Consent) -> Vec<String> {
    let m = &c.info.manifest;
    let mut lines = vec![
        match &c.action {
            InstallAction::New => format!("{} {} (new)", m.name, m.version),
            InstallAction::Update { from } => format!("{} {} (update from {from})", m.name, m.version),
            InstallAction::Reinstall => format!("{} {} (already installed)", m.name, m.version),
        },
        format!("Id: {}  ·  Publisher: {}", m.id, m.publisher()),
        c.info.trust.describe(),
    ];
    if !m.description.is_empty() {
        lines.push(m.description.clone());
    }
    if m.permissions.is_empty() {
        lines.push("Permissions: none (it only sees the text you run it on)".into());
    }
    lines.extend(m.permissions.iter().map(|p| {
        let new = if c.added_permissions.contains(p) { "+ " } else { "" };
        format!("Permission: {new}{}", permission_text(p))
    }));
    lines.extend(m.contributes.commands.iter().map(|cmd| match &cmd.key {
        Some(key) => format!("Command: {} ({key})", cmd.title),
        None => format!("Command: {}", cmd.title),
    }));
    lines.extend(m.contributes.formats.iter().map(|f| {
        let exts = if f.extensions.is_empty() { String::new() } else { format!(" for .{}", f.extensions.join(", .")) };
        format!("Format: {}{exts}", f.name)
    }));
    if m.contributes.source_control.is_some() {
        lines.push("Source Control: Git".into());
    }
    lines.push(format!("Size: {} KiB  ·  memory limit {} MiB", c.info.size.div_ceil(1024), m.limits.memory_mib));
    lines.push(format!("SHA-256: {}", c.info.sha256));
    lines
}

impl EditorWindow {
    /// Draws the install dialog when a package is waiting for a decision.
    pub(super) fn show_ext_consent(&mut self, ctx: &Context) {
        let Some(consent) = &mut self.ext.consent else { return };
        let mut decision = None;
        let requests_internet = consent.action != InstallAction::Reinstall
            && consent.info.manifest.has_permission(extensions::internet::PERMISSION);
        let may_allow = requests_internet && crate::ext::runtime().is_some_and(|r| r.internet_consent_available());
        let unsigned = consent.info.trust == Trust::Unsigned;
        let unknown_key = matches!(consent.info.trust, Trust::Signed { trusted: false, .. });
        let heading = match consent.action {
            InstallAction::Update { .. } => tr("ext.update_title", "Update extension?"),
            _ => tr("ext.install_title", "Install extension?"),
        };
        let response = egui::Modal::new(egui::Id::unique("drin-ext-consent")).show(ctx, |ui| {
            let p = theme::palette(ui);
            ui.set_width((ctx.content_rect().width() - 32.0).clamp(300.0, 520.0));
            if crate::panels::modal::title_bar(ui, &heading) {
                decision = Some(false);
            }
            let tone = match consent.info.trust {
                Trust::Signed { trusted: true, .. } => p.ok(),
                _ => p.warn(),
            };
            let max_body_h = (ctx.content_rect().height() - 240.0).clamp(140.0, 360.0);
            egui::ScrollArea::vertical().id_salt("ext-consent-summary").max_height(max_body_h).show(ui, |ui| {
                for (i, line) in summary(consent).iter().enumerate() {
                    if i == 2 {
                        // The trust line gets its own tinted box: green for trusted, amber when unsigned/unknown key.
                        egui::Frame::new()
                            .fill(tone.gamma_multiply(0.14))
                            .stroke(egui::Stroke::new(1.0, tone.gamma_multiply(0.4)))
                            .corner_radius(3)
                            .inner_margin(egui::Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(line).strong().color(tone));
                                if unsigned {
                                    ui.label(
                                        RichText::new(
                                            "This package is not signed. Install it only if you trust where it came from. It will be pinned by its hash.",
                                        )
                                        .small()
                                        .color(p.dim),
                                    );
                                } else if unknown_key {
                                    ui.label(
                                        RichText::new("The signature is valid, but this key is not on your trusted list.")
                                            .small()
                                            .color(p.dim),
                                    );
                                }
                            });
                        continue;
                    }
                    let text = RichText::new(line);
                    let text = match i {
                        _ if line.starts_with("Permission: + ") => text.strong().color(p.warn()),
                        0 => text.strong().size(16.0),
                        1 => text.monospace().small().color(p.faint),
                        _ if line.starts_with("SHA-256") => text.monospace().size(11.0).color(p.dim),
                        _ => text,
                    };
                    ui.label(text);
                }
            });
            ui.add_space(6.0);
            if unknown_key {
                ui.checkbox(&mut consent.trust_signer, "Trust this publisher's key for future packages");
            }
            if may_allow {
                ui.horizontal(|ui| {
                    ui.label("Internet access");
                    ui.radio_value(&mut consent.internet, Some(true), "Allow");
                    ui.radio_value(&mut consent.internet, Some(false), "Deny");
                });
                ui.label(RichText::new("Deny keeps offline features available.").small().color(p.dim));
            } else if requests_internet {
                ui.label("Internet access is disabled by administrator policy.");
            }
            ui.label(RichText::new("Extension code runs in a sandbox.").small().color(p.dim));
            crate::panels::modal::footer(ui, &tr("app.esc_cancels", "Esc cancels"), |ui| {
                use crate::panels::modal::{plain, primary};
                let label = match consent.action {
                    InstallAction::Reinstall => tr("find.close", "Close"),
                    InstallAction::Update { .. } => tr("ext.update", "Update"),
                    InstallAction::New => tr("ext.install", "Install"),
                };
                let confirm_clicked = ui
                    .add_enabled_ui(!may_allow || consent.internet.is_some(), |ui| {
                        if unsigned && consent.action != InstallAction::Reinstall {
                            ui.add(
                                egui::Button::new(RichText::new(label.as_ref()).strong().color(p.warn()))
                                    .stroke(egui::Stroke::new(1.0, p.warn())),
                            )
                            .clicked()
                        } else {
                            primary(ui, &label)
                        }
                    })
                    .inner;
                if confirm_clicked {
                    decision = Some(consent.action != InstallAction::Reinstall);
                }
                if consent.action != InstallAction::Reinstall && plain(ui, &tr("status.cancel", "Cancel")) {
                    decision = Some(false);
                }
            });
        });
        if response.should_close() {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                if let Some(consent) = self.ext.consent.take() {
                    self.confirm_install(consent);
                }
            }
            Some(false) => self.ext.consent = None,
            None => {}
        }
    }
}
