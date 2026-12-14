//! IME integration for the large rope editor.

use super::{visual_len, Metrics, MAX_DRAWN_COLS};
use crate::tab::Tab;
use editor_core::Selection;
use egui::{Id, Pos2, Rect, Ui, Vec2};

pub(super) const MAX_IME_PREEDIT_BYTES: usize = 8 * 1024;

pub(super) fn delete_surrounding(tab: &mut Tab, before_chars: usize, after_chars: usize) -> bool {
    // Clone the rope handle (not its text) before mutating the document below.
    let source = tab.doc.buffer().clone();
    let sel = tab.view.sel;
    let selected = sel.range();
    let start_chars = source.byte_to_char(selected.start);
    let end_chars = source.byte_to_char(selected.end);
    let before = before_chars.min(start_chars);
    let after = after_chars.min(source.len_chars().saturating_sub(end_chars));
    let before_start = source.char_to_byte(start_chars.saturating_sub(before));
    let after_end = source.char_to_byte(end_chars.saturating_add(after));
    let removed = before_start.abs_diff(selected.start) + after_end.abs_diff(selected.end);
    if removed == 0 || !tab.allows_input(0, removed) {
        return false;
    }

    // Structural rope slices share all untouched chunks. This avoids rebuilding an entire
    // large document for a small composition edit while still recording one undo snapshot.
    let total = source.len();
    let mut after_buffer = source.slice_buffer(0..before_start);
    after_buffer.append_buffer(source.slice_buffer(selected.clone()));
    after_buffer.append_buffer(source.slice_buffer(after_end..total));
    tab.doc.replace_buffer(after_buffer, removed);

    let new_anchor = before_start + sel.anchor.saturating_sub(selected.start);
    let new_head = before_start + sel.head.saturating_sub(selected.start);
    tab.view.sel = Selection { anchor: new_anchor, head: new_head };
    tab.view.wrap_end = None;
    tab.touch();
    memtrim::after_work(removed);
    true
}

pub(super) fn truncate_preedit(text: &str) -> String {
    let mut end = 0;
    for (offset, ch) in text.char_indices() {
        let next = offset + ch.len_utf8();
        if next > MAX_IME_PREEDIT_BYTES {
            break;
        }
        end = next;
    }
    text.get(..end).unwrap_or_default().to_owned()
}

/// Tell the platform IME where the large editor's composition belongs. Preedit text remains owned by
/// the IME until a Commit event arrives; this output only enables candidate-window placement.
pub(super) fn set_output(ui: &Ui, id: Id, rect: Rect, m: &Metrics, tab: &Tab, wrapped: Option<Pos2>) {
    if !ui.memory(|mem| mem.owns_ime_events(id)) {
        return;
    }
    let at = wrapped.unwrap_or_else(|| {
        let buffer = tab.doc.buffer();
        let pos = buffer.line_col(tab.view.sel.head);
        // Avoid materializing a multi-megabyte prefix just to place the IME candidate window on a long line.
        let visual_column = if buffer.line_char_len(pos.line.saturating_sub(1)) > MAX_DRAWN_COLS {
            pos.col.saturating_sub(1)
        } else {
            visual_len(&buffer.line_prefix(pos.line.saturating_sub(1), pos.col.saturating_sub(1)), m.tab_width)
        };
        let x = rect.left() + m.gutter + (visual_column as f32 * m.char_w) - tab.view.offset.x;
        let y = rect.top() + ((pos.line.saturating_sub(1)) as f32 * m.row_h) - tab.view.offset.y;
        Pos2::new(x, y)
    });
    let cursor = Rect::from_min_size(at.max(rect.min), Vec2::new(2.0, m.row_h));
    let to_global = ui.ctx().layer_transform_to_global(ui.layer_id()).unwrap_or_default();
    ui.output_mut(|output| {
        output.ime = Some(egui::output::IMEOutput {
            purpose: egui::IMEPurpose::Normal,
            rect: to_global * rect,
            cursor_rect: to_global * cursor,
            should_interrupt_composition: false,
        });
    });
}
