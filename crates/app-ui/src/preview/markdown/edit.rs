//! Inline single-block Markdown editor shown inside the Preview pane.

use crate::{highlight, i18n::tr, keybindings::Stroke as KeyStroke, theme};
use egui::{
    text::{CCursor, CCursorRange},
    CornerRadius, Frame, Key, Margin, Modifiers, Stroke, TextEdit, Ui,
};
use std::ops::Range;

pub(super) struct BlockEdit {
    pub entry_index: usize,
    pub range: Range<usize>,
    pub draft: String,
    pub focus_needed: bool,
    pub toolbar_clicked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EditAction {
    None,
    Commit,
    Cancel,
    JumpToSource,
}

pub(super) fn show_block_editor(ui: &mut Ui, edit: &mut BlockEdit) -> EditAction {
    let p = theme::palette(ui);
    let mut action = EditAction::None;
    let id = ui.scope_id().with(("md-block-edit", edit.entry_index));

    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.accent))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let bold_tip = format!(
                    "{} ({})",
                    tr("markdown.edit.bold_tip", "Bold"),
                    KeyStroke::new(Key::B, Modifiers::COMMAND)
                );
                let italic_tip = format!(
                    "{} ({})",
                    tr("markdown.edit.italic_tip", "Italic"),
                    KeyStroke::new(Key::I, Modifiers::COMMAND)
                );
                let code_tip = format!(
                    "{} ({})",
                    tr("markdown.edit.code_tip", "Inline code"),
                    KeyStroke::new(Key::K, Modifiers::COMMAND)
                );
                let link_tip = tr("markdown.edit.link_tip", "Markdown link").into_owned();
                for (label, tip, before, after) in [
                    (tr("markdown.edit.bold_btn", "B"), bold_tip, "**", "**"),
                    (tr("markdown.edit.italic_btn", "I"), italic_tip, "*", "*"),
                    (tr("markdown.edit.code_btn", "Code"), code_tip, "`", "`"),
                    (tr("markdown.edit.link_btn", "Link"), link_tip, "[", "](url)"),
                ] {
                    if ui.small_button(label.as_ref()).on_hover_text(tip).clicked() {
                        edit.toolbar_clicked = true;
                        wrap_selection(ui.ctx(), id, &mut edit.draft, before, after);
                    }
                }
                if ui
                    .small_button(tr("markdown.edit.heading_btn", "H").as_ref())
                    .on_hover_text(tr("markdown.edit.heading_tip", "Toggle heading").as_ref())
                    .clicked()
                {
                    edit.toolbar_clicked = true;
                    toggle_heading(&mut edit.draft);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let apply_tip = format!(
                        "{} ({})",
                        tr("markdown.edit.apply_tip", "Apply edit"),
                        KeyStroke::new(Key::Enter, Modifiers::COMMAND)
                    );
                    if ui.small_button(tr("markdown.edit.apply", "Apply").as_ref()).on_hover_text(apply_tip).clicked() {
                        edit.toolbar_clicked = true;
                        action = EditAction::Commit;
                    }
                    let cancel_tip = format!("{} (Esc)", tr("markdown.edit.cancel_tip", "Discard block edit"));
                    if ui
                        .small_button(tr("markdown.edit.cancel", "Cancel").as_ref())
                        .on_hover_text(cancel_tip)
                        .clicked()
                    {
                        edit.toolbar_clicked = true;
                        action = EditAction::Cancel;
                    }
                    if ui
                        .small_button(tr("markdown.edit.source", "Source").as_ref())
                        .on_hover_text(tr("markdown.edit.source_tip", "Jump to raw editor").as_ref())
                        .clicked()
                    {
                        edit.toolbar_clicked = true;
                        action = EditAction::JumpToSource;
                    }
                });
            });
            ui.add_space(4.0);

            if ui.memory(|m| m.has_focus(id)) {
                if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
                    wrap_selection(ui.ctx(), id, &mut edit.draft, "**", "**");
                } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::I)) {
                    wrap_selection(ui.ctx(), id, &mut edit.draft, "*", "*");
                } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
                    wrap_selection(ui.ctx(), id, &mut edit.draft, "`", "`");
                } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                    action = EditAction::Commit;
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    action = EditAction::Cancel;
                }
            }

            let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                let mut job = highlight::layout_job(ui.style(), text.as_str(), "markdown", true, &[]);
                job.wrap.max_width = wrap_width;
                ui.fonts_mut(|f| f.layout_job(job))
            };

            let resp = ui.add(
                TextEdit::multiline(&mut edit.draft)
                    .id(id)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2)
                    .frame(Frame::NONE)
                    .layouter(&mut layouter),
            );
            let toolbar_clicked = std::mem::take(&mut edit.toolbar_clicked);
            if std::mem::take(&mut edit.focus_needed) || (toolbar_clicked && action == EditAction::None) {
                resp.request_focus();
            }
            if action == EditAction::None && resp.lost_focus() && !toolbar_clicked {
                action = EditAction::Commit;
            }
        });

    if action != EditAction::None {
        edit.toolbar_clicked = false;
    }
    action
}

fn wrap_selection(ctx: &egui::Context, id: egui::Id, draft: &mut String, before: &str, after: &str) {
    let range = TextEdit::load_state(ctx, id).and_then(|s| s.cursor.char_range());
    let (start_char, end_char) = match range {
        Some(r) => {
            let a = usize::from(r.primary.index);
            let b = usize::from(r.secondary.index);
            (a.min(b), a.max(b))
        }
        None => {
            let n = draft.chars().count();
            (n, n)
        }
    };
    let start_byte = char_to_byte(draft, start_char);
    let end_byte = char_to_byte(draft, end_char);
    let inner = draft.get(start_byte..end_byte).unwrap_or("").to_owned();
    let replacement = format!("{before}{inner}{after}");
    draft.replace_range(start_byte..end_byte, &replacement);

    let new_start = start_char + before.chars().count();
    let new_end = new_start + inner.chars().count();
    if let Some(mut state) = TextEdit::load_state(ctx, id) {
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(new_start), CCursor::new(new_end))));
        state.store(ctx, id);
    }
}

/// Computes the byte length of any leading blockquote (`> `) or list (`- `, `* `, `+ `, `1. `, `1) `, optional task
/// checkbox) prefix so heading markers are placed inside the block content instead of breaking its syntax.
fn block_prefix_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    loop {
        let start = i;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'>' {
            i += 1;
            if i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && matches!(bytes[i], b'-' | b'*' | b'+') && matches!(bytes[i + 1], b' ' | b'\t') {
            i += 2;
            if s[i..].starts_with("[ ] ") || s[i..].starts_with("[x] ") || s[i..].starts_with("[X] ") {
                i += 4;
            }
            continue;
        }
        let digit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i > digit_start
            && i + 1 < bytes.len()
            && matches!(bytes[i], b'.' | b')')
            && matches!(bytes[i + 1], b' ' | b'\t')
        {
            i += 2;
            continue;
        }
        return start;
    }
}

pub(super) fn toggle_heading(draft: &mut String) {
    let lead = draft.trim_start();
    if lead.starts_with("```") || lead.starts_with("~~~") {
        return;
    }
    let prefix_len = block_prefix_len(draft);
    let rest = &draft[prefix_len..];
    let trimmed = rest.trim_start_matches('#');
    let hashes = rest.len() - trimmed.len();
    if hashes > 0 && trimmed.starts_with(' ') {
        if hashes >= 3 {
            let after_spaces = trimmed.trim_start_matches(' ');
            let remove_len = rest.len() - after_spaces.len();
            draft.drain(prefix_len..prefix_len + remove_len);
        } else {
            draft.insert(prefix_len, '#');
        }
    } else {
        draft.insert_str(prefix_len, "# ");
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}
