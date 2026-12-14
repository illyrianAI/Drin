//! Read-only review of repository remote endpoints with per-destination trust pills.

use crate::{
    actions::{Action, Actions, ExtAction},
    i18n::tr,
    theme,
};
use egui::{CornerRadius, FontId, Margin, RichText, Sense, Stroke, Ui};
use extensions::{
    internet::{Access, Destination, Transport},
    Runtime,
};
use git_companion::{Remote, RemoteDestination, RemoteEndpoint, RemoteTransport};

fn to_internet_destination(destination: &RemoteDestination) -> Option<Destination> {
    let transport = match destination.transport() {
        RemoteTransport::Https => Transport::Https,
        RemoteTransport::Ssh => Transport::Ssh,
    };
    Destination::new(transport, destination.host(), destination.port()).ok()
}

pub(super) struct Inventory {
    remotes: Vec<Remote>,
}

impl Inventory {
    pub(super) fn new(remotes: Vec<Remote>) -> Self {
        Self { remotes }
    }

    pub(super) fn show(&self, ui: &mut Ui, runtime: Option<&Runtime>, actions: &mut Actions) {
        let p = theme::palette(ui);
        ui.label(
            RichText::new(tr("scm.remotes_review", "Offline review of this repository’s Git configuration."))
                .small()
                .color(p.dim),
        );
        ui.add_space(6.0);
        if self.remotes.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(tr("scm.no_remotes", "No remotes configured.")).color(p.dim));
            });
            return;
        }
        egui::ScrollArea::vertical().id_salt("scm-remotes").auto_shrink(false).show(ui, |ui| {
            for remote in &self.remotes {
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(3))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(&remote.name).strong().size(12.5).color(p.fg));
                        ui.add_space(4.0);
                        endpoint(ui, tr("scm.remote_fetch", "Fetch"), remote.fetch.as_ref(), runtime, actions, p);
                        for push in 0..remote.push.len().max(1) {
                            endpoint(ui, tr("scm.remote_push", "Push"), remote.push.get(push), runtime, actions, p);
                        }
                    });
                ui.add_space(6.0);
            }
        });
    }
}

fn endpoint(
    ui: &mut Ui,
    role: std::borrow::Cow<'static, str>,
    endpoint: Option<&RemoteEndpoint>,
    runtime: Option<&Runtime>,
    actions: &mut Actions,
    p: theme::Palette,
) {
    let Some(destination) =
        endpoint.and_then(|endpoint| endpoint.destination.as_ref()).and_then(to_internet_destination)
    else {
        let state = if endpoint.is_some() {
            tr("scm.unsupported_address", "Unsupported remote address")
        } else {
            tr("scm.none", "None")
        };
        ui.add(egui::Label::new(RichText::new(format!("{role}: {state}")).small().color(p.dim)).truncate());
        return;
    };
    let address = destination.to_string();
    let access = runtime.map_or(Access::Denied, |runtime| runtime.git_destination_access(&destination));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::Center), |ui| {
            let (pill_text, tint, clickable, next_allow, tip) = match access {
                Access::Allowed => {
                    (tr("scm.trust_allowed", "Allowed"), p.ok(), true, false, tr("scm.revoke_destination", "Revoke"))
                }
                Access::Ask => (tr("scm.trust_ask", "Ask"), p.warn(), true, true, tr("scm.internet_allow", "Allow")),
                Access::Denied => (
                    tr("scm.trust_denied", "Denied"),
                    p.faint,
                    false,
                    false,
                    tr("scm.trust_denied_tip", "Internet access is disabled for Git."),
                ),
            };
            let galley = ui.painter().layout_no_wrap(pill_text.as_ref().to_owned(), FontId::proportional(10.5), tint);
            let pill_size = egui::vec2(galley.size().x + 10.0, 18.0);
            let (rect, resp) =
                ui.allocate_exact_size(pill_size, if clickable { Sense::click() } else { Sense::hover() });
            let fill = if clickable && resp.hovered() { tint.gamma_multiply(0.24) } else { tint.gamma_multiply(0.12) };
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(3), fill);
            painter.rect_stroke(
                rect,
                CornerRadius::same(3),
                Stroke::new(1.0, tint.gamma_multiply(0.65)),
                egui::StrokeKind::Inside,
            );
            painter.galley(rect.center() - galley.size() * 0.5, galley, tint);
            if resp.on_hover_text(format!("{tip}\n{address}")).clicked() && clickable {
                actions.push(Action::Ext(ExtAction::SetGitDestinationAccess(destination.clone(), next_allow)));
            }

            ui.with_layout(crate::i18n::horizontal(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(RichText::new(format!("{role}: {address}")).monospace().size(11.0).color(p.dim))
                        .truncate(),
                )
                .on_hover_text(&address);
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{epaint::Shape, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use extensions::internet::{Destination, Transport};

    #[test]
    fn inventory_keeps_all_push_rows_and_explicitly_shows_absent_addresses() {
        let inventory = Inventory::new(vec![
            Remote { name: "offline".into(), fetch: None, push: vec![] },
            Remote {
                name: "multiple".into(),
                fetch: None,
                push: vec![RemoteEndpoint { destination: None }, RemoteEndpoint { destination: None }],
            },
        ]);
        let context = egui::Context::default();
        let mut output = context.run_ui(egui::RawInput::default(), |ui| inventory.show(ui, None, &mut vec![]));
        output.textures_delta.clear();
        let count =
            |label: &str| output.shapes.iter().filter(|shape| button_center(&shape.shape, label).is_some()).count();
        let push = tr("scm.remote_push", "Push");
        let none = tr("scm.none", "None");
        let unsupported = tr("scm.unsupported_address", "Unsupported remote address");
        assert_eq!(count(&format!("{push}: {none}")), 1);
        assert_eq!(count(&format!("{push}: {unsupported}")), 2);
    }

    fn button_center(shape: &Shape, label: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(text) if text.galley.text() == label => Some(text.pos + text.galley.size() * 0.5),
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| button_center(shape, label)),
            _ => None,
        }
    }

    #[test]
    fn approval_and_revocation_use_the_exact_endpoint_on_the_clicked_row() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let runtime = Runtime::start(extensions::StartOptions {
            root: Some(dir.path().to_owned()),
            builtin_git: true,
            ..Default::default()
        });
        runtime.decide_git_internet(true).unwrap();
        let host = "git.example.invalid";
        let fetch = Destination::new(Transport::Https, host, 443).unwrap();
        let push = Destination::new(Transport::Ssh, host, 2222).unwrap();
        let fetch_remote = RemoteDestination::new(RemoteTransport::Https, host, 443).unwrap();
        let push_remote = RemoteDestination::new(RemoteTransport::Ssh, host, 2222).unwrap();
        let inventory = Inventory::new(vec![Remote {
            name: "origin".into(),
            fetch: Some(RemoteEndpoint { destination: Some(fetch_remote) }),
            push: vec![RemoteEndpoint { destination: Some(push_remote) }],
        }]);

        let context = Context::default();
        let mut time = 0.0;
        let mut frame = |label: &str, click: Option<Pos2>| {
            time += 0.25;
            let events = click.map_or_else(Vec::new, |pos| {
                let press = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                vec![Event::PointerMoved(pos), press(true), press(false)]
            });
            let mut actions = Vec::new();
            let mut output = context.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 360.0))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        inventory.show(ui, Some(&runtime), &mut actions);
                    });
                },
            );
            output.textures_delta.clear();
            let last_button = output.shapes.iter().rev().find_map(|shape| button_center(&shape.shape, label));
            (actions, last_button)
        };
        let (_, button) = frame(&tr("scm.trust_ask", "Ask"), None);
        let (actions, _) = frame("", Some(button.unwrap()));
        let [Action::Ext(ExtAction::SetGitDestinationAccess(destination, true))] = actions.as_slice() else {
            panic!("expected one destination approval");
        };
        assert_eq!(destination, &push);
        runtime.set_git_destination_access(destination.clone(), true).unwrap();
        assert_eq!(runtime.git_destination_access(&fetch), Access::Ask);

        let (_, button) = frame(&tr("scm.trust_allowed", "Allowed"), None);
        let (actions, _) = frame("", Some(button.unwrap()));
        let [Action::Ext(ExtAction::SetGitDestinationAccess(destination, false))] = actions.as_slice() else {
            panic!("expected one destination revocation");
        };
        assert_eq!(destination, &push);
    }
}
