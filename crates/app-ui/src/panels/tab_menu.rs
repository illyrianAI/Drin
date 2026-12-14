use crate::{
    actions::{Action, Actions},
    commands::Command,
    i18n::tr,
    tab::Tab,
};
use egui::Ui;

#[cfg(test)]
#[path = "tab_menu_tests.rs"]
mod tests;

/// The right-click menu of a document tab. Tabs with unsaved changes are never closed by the "several" entries.
pub(super) fn show(
    ui: &mut Ui,
    index: usize,
    total: usize,
    active: usize,
    tab: &Tab,
    targets: &[(app_shell::WindowKey, String)],
    actions: &mut Actions,
) {
    if !cfg!(target_os = "android") && ui.button(tr("tabs.move_new_window", "Move to New Window")).clicked() {
        actions.push(Action::TransferTab { uid: tab.uid, target: None });
        ui.close();
    }
    if !targets.is_empty() {
        ui.menu_button(tr("tabs.move_window", "Move to Window"), |ui| {
            for (key, title) in targets {
                if ui.button(title).clicked() {
                    actions.push(Action::TransferTab { uid: tab.uid, target: Some(*key) });
                    ui.close();
                }
            }
        });
    }
    if !cfg!(target_os = "android") || !targets.is_empty() {
        ui.separator();
    }
    let pin_label = if tab.pinned { tr("tabs.unpin", "Unpin Tab") } else { tr("tabs.pin", "Pin Tab") };
    if ui.button(pin_label).clicked() {
        actions.push(Action::TogglePinTab(index));
        ui.close();
    }
    ui.separator();
    if ui.button(tr("tabs.close", "Close")).clicked() {
        actions.push(Action::CloseTab(index));
        ui.close();
    }
    let stay_tip = tr("tabs.unsaved_stay_tip", "Tabs with unsaved changes stay open");
    if ui
        .add_enabled(total > 1, egui::Button::new(tr("tabs.close_others", "Close Others")))
        .on_hover_text(stay_tip.as_ref())
        .clicked()
    {
        actions.push(Action::CloseOtherTabs(index));
        ui.close();
    }
    if ui
        .add_enabled(index + 1 < total, egui::Button::new(tr("tabs.close_right", "Close to the Right")))
        .on_hover_text(stay_tip)
        .clicked()
    {
        actions.push(Action::CloseTabsToTheRight(index));
        ui.close();
    }
    if ui
        .button(tr("tabs.close_saved", "Close Saved"))
        .on_hover_text(tr("tabs.close_saved_tip", "Close every tab without unsaved changes"))
        .clicked()
    {
        actions.push(Action::CloseSavedTabs);
        ui.close();
    }
    if ui.button(tr("tabs.close_all", "Close All Tabs")).clicked() {
        actions.push(Action::CloseAllTabs);
        ui.close();
    }
    if total > 1 {
        ui.separator();
        if ui.add_enabled(index > 0, egui::Button::new(tr("tabs.move_left", "Move Left"))).clicked() {
            actions.push(Action::MoveTab { index, delta: -1 });
            ui.close();
        }
        if ui.add_enabled(index + 1 < total, egui::Button::new(tr("tabs.move_right", "Move Right"))).clicked() {
            actions.push(Action::MoveTab { index, delta: 1 });
            ui.close();
        }
        let compare_label = if index == active {
            tr("tabs.compare_next", "Compare with Next Tab")
        } else {
            tr("tabs.compare_active", "Compare with Active Tab")
        };
        if ui.button(compare_label).clicked() {
            if index == active {
                actions.push(Action::Run(Command::CompareTab));
            } else {
                actions.push(Action::CompareTabWith(index));
            }
            ui.close();
        }
    }
    ui.separator();
    let path = tab.path();
    if ui.add_enabled(path.is_some(), egui::Button::new(tr("tabs.reveal_in_explorer", "Reveal in Explorer"))).clicked()
    {
        if let Some(p) = path {
            actions.push(Action::RevealInExplorer(p.to_owned()));
        }
        ui.close();
    }
    if ui.add_enabled(path.is_some(), egui::Button::new(tr("tabs.copy_path", "Copy Path"))).clicked() {
        if let Some(p) = path {
            ui.ctx().copy_text(p.display().to_string());
        }
        ui.close();
    }
    if ui.add_enabled(path.is_some(), egui::Button::new(tr("tabs.copy_relative_path", "Copy Relative Path"))).clicked()
    {
        if let Some(p) = path {
            actions.push(Action::CopyRelativePath(p.to_owned()));
        }
        ui.close();
    }
    #[cfg(feature = "plugins")]
    {
        let ext_items = crate::ext::context_menu(extensions::manifest::ContextMenuSlot::Tab);
        if !ext_items.is_empty() {
            ui.separator();
            for (handle, title, ext_name) in ext_items {
                if ui.button(&title).on_hover_text(ext_name).clicked() {
                    actions.push(Action::Run(Command::Extension(handle)));
                    ui.close();
                }
            }
        }
    }
}
