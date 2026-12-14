//! Effective app shortcuts. The same table drives input dispatch and shortcut labels.

mod stroke;

use crate::commands::{self, Command};
use app_io::Settings;
use egui::{Context, Event, ImeEvent, Key};
use std::{collections::BTreeMap, sync::Arc};
pub(crate) use stroke::{Sequence, Stroke};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Command(Command),
    Tab(usize),
    RecentTab,
}

#[derive(Clone)]
pub(crate) struct Row {
    pub id: String,
    pub command: Target,
    pub title: String,
}

impl Row {
    pub fn title(&self) -> std::borrow::Cow<'_, str> {
        match self.command {
            Target::Command(command) => commands::ALL
                .iter()
                .find(|entry| entry.command == command)
                .map(|entry| crate::i18n::command_label(command, entry.label))
                .unwrap_or_else(|| std::borrow::Cow::Borrowed(&self.title)),
            _ => std::borrow::Cow::Borrowed(&self.title),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Binding {
    pub row: usize,
    pub keys: Sequence,
    pub source: Source,
    physical: bool,
}

#[derive(Clone)]
pub(crate) enum Source {
    Default,
    Extension(String),
    User,
}

impl Source {
    pub fn label(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Default => crate::i18n::tr("shortcuts.default", "Default"),
            Self::User => crate::i18n::tr("shortcuts.user", "User"),
            Self::Extension(name) => std::borrow::Cow::Borrowed(name),
        }
    }
}

#[derive(Default)]
pub(crate) struct Table {
    pub rows: Vec<Row>,
    pub bindings: Vec<Binding>,
}

impl Table {
    fn build(settings: &Settings) -> Self {
        let mut table = Self::default();
        for entry in commands::ALL {
            if !crate::builtins::command_enabled(entry.command, settings) {
                continue;
            }
            let row = table.add_row(commands::id(entry.command), Target::Command(entry.command), entry.label.into());
            let zoom = matches!(entry.command, Command::ZoomIn | Command::ZoomOut | Command::ZoomReset);
            if let Some(default) = entry.shortcut {
                table.add(
                    row,
                    Sequence(Stroke::new(default.logical_key, default.modifiers), None),
                    Source::Default,
                    zoom,
                );
                if entry.command == Command::ZoomIn {
                    table.add(row, Sequence(Stroke::new(Key::Plus, default.modifiers), None), Source::Default, true);
                }
                if zoom {
                    let shifted = egui::Modifiers { shift: true, ..default.modifiers };
                    table.add(row, Sequence(Stroke::new(default.logical_key, shifted), None), Source::Default, true);
                    if entry.command == Command::ZoomIn {
                        table.add(row, Sequence(Stroke::new(Key::Plus, shifted), None), Source::Default, true);
                    }
                }
            }
        }
        let row = table.add_row("recent-tab".into(), Target::RecentTab, "Switch to most recent tab".into());
        table.add(row, Sequence(Stroke::new(Key::Tab, egui::Modifiers::CTRL), None), Source::Default, false);
        for (index, key) in
            [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9]
                .into_iter()
                .enumerate()
        {
            let (id, title) = if index == 8 {
                ("last-tab".into(), "Go to last tab".into())
            } else {
                (format!("tab-{}", index + 1), format!("Go to tab {}", index + 1))
            };
            let row = table.add_row(id, Target::Tab(index), title);
            table.add(row, Sequence(Stroke::new(key, egui::Modifiers::COMMAND), None), Source::Default, false);
        }
        for entry in crate::ext::table().iter() {
            let row =
                table.add_row(entry.id.clone(), Target::Command(Command::Extension(entry.handle)), entry.label.clone());
            if let Some(key) = entry.shortcut {
                table.add(
                    row,
                    Sequence(Stroke::new(key.logical_key, key.modifiers), None),
                    Source::Extension(entry.extension.clone()),
                    false,
                );
            }
        }
        for entry in crate::ext::keymap().iter() {
            if let (Some(key), Some(command)) = (entry.shortcut, entry.command) {
                if let Some(row) = table.rows.iter().position(|row| row.command == Target::Command(command)) {
                    table.add(
                        row,
                        Sequence(Stroke::new(key.logical_key, key.modifiers), None),
                        Source::Extension(entry.extension_name.clone()),
                        false,
                    );
                }
            }
        }
        table.bindings.retain(|binding| {
            settings
                .shortcuts
                .get(&table.rows[binding.row].id)
                .is_none_or(|keys| !keys.is_empty() && keys.iter().all(|key| Sequence::parse(key).is_none()))
        });
        for (row, entry) in table.rows.iter().enumerate() {
            if let Some(keys) = settings.shortcuts.get(&entry.id) {
                for keys in keys.iter().filter_map(|text| Sequence::parse(text)) {
                    table
                        .bindings
                        .retain(|binding| !keys.conflicts(binding.keys) || matches!(binding.source, Source::User));
                    if !table.bindings.iter().any(|binding| keys.conflicts(binding.keys)) {
                        table.bindings.push(Binding { row, keys, source: Source::User, physical: false });
                    }
                }
            }
        }
        table
    }

    fn add_row(&mut self, id: String, command: Target, title: String) -> usize {
        let index = self.rows.len();
        self.rows.push(Row { id, command, title });
        index
    }

    fn add(&mut self, row: usize, keys: Sequence, source: Source, physical: bool) {
        if !self.bindings.iter().any(|binding| binding.keys.conflicts(keys)) {
            self.bindings.push(Binding { row, keys, source, physical });
        }
    }

    pub fn bindings_for(&self, row: usize) -> impl Iterator<Item = &Binding> {
        self.bindings.iter().filter(move |entry| entry.row == row)
    }
}

#[derive(Default)]
pub(crate) struct State {
    table: Arc<Table>,
    generation: Option<(u64, u64)>,
    overrides: BTreeMap<String, Vec<String>>,
    enabled: Vec<String>,
    disabled: Vec<String>,
    pending: Option<(Stroke, f64)>,
    composing: bool,
    focus: Option<egui::Id>,
    right_alt: bool,
}

impl State {
    pub fn sync(&mut self, ctx: &Context, settings: &Settings) {
        let generation = crate::ext::runtime_key();
        if self.generation != Some(generation)
            || self.overrides != settings.shortcuts
            || self.enabled != settings.enabled_builtins
            || self.disabled != settings.disabled_builtins
        {
            self.table = Arc::new(Table::build(settings));
            self.generation = Some(generation);
            self.overrides.clone_from(&settings.shortcuts);
            self.enabled.clone_from(&settings.enabled_builtins);
            self.disabled.clone_from(&settings.disabled_builtins);
            self.pending = None;
        }
        ctx.data_mut(|data| data.insert_temp(egui::Id::unique("drin-keybindings"), self.table.clone()));
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub fn dispatch(
        &mut self,
        ctx: &Context,
        blocked: bool,
        editor_focused: bool,
        document_active: bool,
        run: &mut Vec<Target>,
    ) {
        let keyboard_claimed = ctx.egui_wants_keyboard_input();
        let focus = ctx.memory(|memory| memory.focused());
        if focus != self.focus {
            self.focus = focus;
            self.cancel();
        }
        ctx.input_mut(|input| {
            let ime_event = input.events.iter().fold(false, |seen, event| match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    self.composing = !text.is_empty();
                    true
                }
                Event::Ime(ImeEvent::Commit(_)) => {
                    self.composing = false;
                    true
                }
                Event::Ime(_) => true,
                _ => seen,
            });
            if !input.focused {
                self.composing = false;
                self.right_alt = false;
            }
            if blocked || !input.focused || ime_event || self.composing {
                self.right_alt = input.focused && input.keys_down.contains(&Key::AltRight);
                self.cancel();
                return;
            }
            if self.pending.is_some_and(|(_, deadline)| deadline <= input.time) {
                self.cancel();
            }
            if input.events.iter().any(|event| matches!(event, Event::PointerButton { pressed: true, .. })) {
                self.cancel();
            }
            let text_input = input.events.iter().any(|event| matches!(event, Event::Text(_)));
            let time = input.time;
            input.events.retain(|event| {
                let Event::Key { key, physical_key, pressed, modifiers, repeat } = *event else { return true };
                if key == Key::AltRight || physical_key == Some(Key::AltRight) {
                    self.right_alt = pressed;
                }
                if !pressed
                    || stroke::modifier_key(key)
                    || (self.right_alt && modifiers.ctrl && modifiers.alt)
                    || (text_input && modifiers.alt && !modifiers.mac_cmd)
                {
                    return true;
                }
                let stroke = Stroke::new(key, modifiers);
                if let Some((first, _)) = self.pending {
                    if repeat {
                        return false;
                    }
                    self.cancel();
                    if key == Key::Escape {
                        return false;
                    }
                    if let Some(binding) =
                        self.table.bindings.iter().find(|binding| binding.keys == Sequence(first, Some(stroke)))
                    {
                        let target = self.table.rows[binding.row].command;
                        if allowed(target, editor_focused, document_active, keyboard_claimed) {
                            run.push(target);
                            return false;
                        }
                    }
                }
                let available = |binding: &&Binding| {
                    allowed(self.table.rows[binding.row].command, editor_focused, document_active, keyboard_claimed)
                };
                let binding =
                    self.table.bindings.iter().filter(available).find(|binding| binding.keys.0 == stroke).or_else(
                        || {
                            let physical = Stroke::new(physical_key?, modifiers);
                            self.table
                                .bindings
                                .iter()
                                .filter(available)
                                .find(|binding| binding.physical && binding.keys.0 == physical)
                        },
                    );
                let Some(binding) = binding else { return true };
                if binding.keys.1.is_some() {
                    if !repeat {
                        self.pending = Some((stroke, time + 1.0));
                    }
                } else {
                    run.push(self.table.rows[binding.row].command);
                }
                false
            });
        });
        if self.pending.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }
}

fn allowed(target: Target, editor_focused: bool, document_active: bool, keyboard_claimed: bool) -> bool {
    use Command as C;
    let edits_text = matches!(target,Target::Command(cmd) if cmd.requires_source_text() || matches!(cmd,C::Undo|C::Redo|C::ClearUndo));
    !edits_text || (document_active && (editor_focused || !keyboard_claimed))
}

pub(crate) fn table(ctx: &Context) -> Option<Arc<Table>> {
    ctx.data(|data| data.get_temp::<Arc<Table>>(egui::Id::unique("drin-keybindings")))
}

// egui's macOS formatter probes fonts, which do not exist before the first frame.
fn default_label(key: egui::KeyboardShortcut) -> String {
    Stroke::new(key.logical_key, key.modifiers).to_string()
}

pub(crate) fn label(ctx: &Context, command: Command, default: Option<egui::KeyboardShortcut>) -> Option<String> {
    let Some(table) = table(ctx) else { return default.map(default_label) };
    let row = table.rows.iter().position(|row| row.command == Target::Command(command))?;
    table.bindings.iter().find(|binding| binding.row == row).map(|binding| binding.keys.to_string())
}

pub(crate) fn command_label(ctx: &Context, command: Command) -> Option<String> {
    label(ctx, command, crate::commands::shortcut(command))
}

pub(crate) fn command_label_opt(ctx: Option<&Context>, command: Command) -> Option<String> {
    if let Some(ctx) = ctx {
        return command_label(ctx, command);
    }
    crate::commands::shortcut(command).map(default_label)
}

pub(crate) fn with_shortcut(ctx: &Context, text: &str, command: Command) -> String {
    match command_label(ctx, command) {
        Some(sc) => format!("{text} ({sc})"),
        None => text.to_owned(),
    }
}

pub(crate) fn with_shortcut_opt(ctx: Option<&Context>, text: &str, command: Command) -> String {
    match command_label_opt(ctx, command) {
        Some(sc) => format!("{text} ({sc})"),
        None => text.to_owned(),
    }
}

pub(crate) fn replace_shortcut_hint(ctx: &Context, text: &str, default_text: &str, command: Command) -> String {
    match command_label(ctx, command) {
        Some(sc) => text.replace(default_text, &sc),
        None => text.replace(&format!(" ({default_text})"), "").replace(default_text, ""),
    }
}

#[cfg(test)]
mod tests;
