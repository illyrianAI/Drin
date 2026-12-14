//! A wrapped viewport uses a document anchor and walks only the rows it needs.
//! The scrollbar navigates by character position, so edits and zoom changes need no document-wide layout index.

use super::{char_at_visual, visual_len, LargeViewState, Metrics, MAX_DRAWN_COLS};
use editor_core::{Buffer, LineCol};
use egui::{pos2, vec2, Id, Pos2, Rect, Sense, Ui};
use std::ops::Range;

pub(super) const SCROLLBAR: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Wrap {
    columns: usize,
    tab_width: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub line: usize,
    pub chars: Range<usize>,
    pub long: bool,
}

impl Wrap {
    pub fn new(rect: Rect, m: &Metrics) -> Self {
        let columns = ((rect.width() - m.gutter - SCROLLBAR - 4.0) / m.char_w).floor() as usize;
        Self { columns: columns.clamp(1, MAX_DRAWN_COLS), tab_width: m.tab_width }
    }

    pub fn tab_width(self) -> usize {
        self.tab_width.min(self.columns)
    }

    fn rows(self, buf: &Buffer, line: usize) -> LineRows {
        let len = buf.line_char_len(line);
        if len > MAX_DRAWN_COLS {
            return LineRows::Long { len, width: self.columns };
        }
        if len.saturating_mul(self.tab_width()) <= self.columns {
            return LineRows::Whole(len);
        }
        let text = buf.line_prefix(line, MAX_DRAWN_COLS);
        let mut boundaries = vec![0];
        let mut from = 0;
        let mut width = 0;
        let mut after_space = None;
        let mut width_at_space = 0;
        for (at, ch) in text.chars().enumerate() {
            let advance = if ch == '\t' { self.tab_width() } else { 1 };
            if width + advance > self.columns {
                let end = after_space.filter(|end| *end > from).unwrap_or(at);
                if end > from {
                    boundaries.push(end);
                    width = if end == at { 0 } else { width - width_at_space };
                    from = end;
                }
                after_space = None;
                if width + advance > self.columns && at > from {
                    boundaries.push(at);
                    from = at;
                    width = 0;
                }
            }
            width += advance;
            if ch.is_whitespace() {
                after_space = Some(at + 1);
                width_at_space = width;
            }
        }
        boundaries.push(len);
        LineRows::Short(boundaries)
    }

    pub fn at(self, buf: &Buffer, byte: usize) -> Row {
        let pos = buf.line_col(byte.min(buf.len()));
        let line = pos.line.saturating_sub(1);
        let rows = self.rows(buf, line);
        rows.get(line, rows.index(pos.col.saturating_sub(1)))
    }

    pub fn caret(self, buf: &Buffer, byte: usize, end: Option<usize>) -> Row {
        let row = self.at(buf, byte);
        if end == Some(byte) && row.chars.start > 0 && row.start(buf) == byte {
            self.shift(buf, &row, -1)
        } else {
            row
        }
    }

    pub fn shift(self, buf: &Buffer, row: &Row, mut count: isize) -> Row {
        let mut line = row.line;
        let mut rows = self.rows(buf, line);
        let mut index = rows.index(row.chars.start);
        loop {
            if count >= 0 {
                let remaining = rows.len().saturating_sub(1 + index);
                if count as usize <= remaining || line + 1 >= buf.len_lines() {
                    return rows.get(line, index + (count as usize).min(remaining));
                }
                count -= (remaining + 1) as isize;
                line += 1;
                rows = self.rows(buf, line);
                index = 0;
            } else {
                let remaining = count.unsigned_abs();
                if remaining <= index || line == 0 {
                    return rows.get(line, index.saturating_sub(remaining));
                }
                count += (index + 1) as isize;
                line -= 1;
                rows = self.rows(buf, line);
                index = rows.len().saturating_sub(1);
            }
        }
    }

    pub fn visible(self, buf: &Buffer, first: &Row, count: usize) -> Vec<Row> {
        let mut result = Vec::with_capacity(count);
        let mut line = first.line;
        let mut rows = self.rows(buf, line);
        let mut index = rows.index(first.chars.start);
        for _ in 0..count {
            result.push(rows.get(line, index));
            index += 1;
            if index == rows.len() {
                line += 1;
                if line == buf.len_lines() {
                    break;
                }
                rows = self.rows(buf, line);
                index = 0;
            }
        }
        result
    }

    pub fn column(self, buf: &Buffer, row: &Row, byte: usize) -> usize {
        let pos = buf.line_col(byte);
        let col = pos.col.saturating_sub(1);
        if row.long {
            col.saturating_sub(row.chars.start)
        } else {
            visual_len(&buf.line_char_slice(row.line, row.chars.start..col), self.tab_width())
        }
    }

    pub fn hit(self, buf: &Buffer, row: &Row, col: usize) -> (usize, Option<usize>) {
        let offset = if row.long {
            col.min(row.chars.len())
        } else {
            char_at_visual(&buf.line_char_slice(row.line, row.chars.clone()), col, self.tab_width())
        };
        let byte = buf.offset_of(LineCol { line: row.line + 1, col: row.chars.start + offset + 1 });
        let end = (offset == row.chars.len() && row.chars.end < buf.line_char_len(row.line)).then_some(byte);
        (byte, end)
    }

    pub fn scroll(self, ui: &mut Ui, rect: Rect, id: Id, doc: (&Buffer, u64), view: &mut LargeViewState, m: &Metrics) {
        let (buf, revision) = doc;
        let top = self.at(buf, view.wrap_top.unwrap_or_default());
        let full_rows = (rect.height() / m.row_h).floor().max(1.0) as usize;
        let key = (self, revision, full_rows);
        let limit = if let Some((_, row)) = view.wrap_limit.as_ref().filter(|(cached, _)| *cached == key) {
            row.clone()
        } else {
            let row = self.shift(buf, &self.at(buf, buf.len()), 1 - full_rows as isize);
            view.wrap_limit = Some((key, row.clone()));
            row
        };
        if ui.rect_contains_pointer(rect) {
            let delta = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
            view.wrap_delta -= delta;
        }
        let rows = (view.wrap_delta / m.row_h).trunc();
        view.wrap_delta %= m.row_h;
        let viewport_steps = (rect.height() / m.row_h).ceil().max(1.0) as isize;
        let steps = (rows as isize).clamp(-viewport_steps * 4, viewport_steps * 4);
        let mut top = self.shift(buf, &top, steps);
        if top.pos() > limit.pos() {
            top = limit.clone();
        }
        let maximum = buf.byte_to_char(limit.start(buf));
        if maximum > 0 {
            let track = Rect::from_min_max(pos2(rect.right() - SCROLLBAR, rect.top()), rect.max);
            let response = ui.interact(track, id.with("wrap-scrollbar"), Sense::click_and_drag());
            let height = 24.0_f32.min(track.height());
            let travel = (track.height() - height).max(1.0);
            if response.dragged() || response.clicked() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    let fraction = ((pointer.y - track.top() - height * 0.5) / travel).clamp(0.0, 1.0);
                    top = self.at(buf, buf.char_to_byte((f64::from(fraction) * maximum as f64).round() as usize));
                }
            }
            let progress = buf.byte_to_char(top.start(buf)) as f64 / maximum as f64;
            let thumb = Rect::from_min_size(
                pos2(track.left() + 2.0, track.top() + travel * progress as f32),
                vec2(SCROLLBAR - 4.0, height),
            );
            let palette = crate::theme::palette(ui);
            ui.painter().rect_filled(
                thumb,
                2.0,
                if response.hovered() || response.dragged() { palette.dim } else { palette.line_strong() },
            );
        }
        view.wrap_top = Some(top.start(buf));
    }

    pub fn location(
        self,
        buf: &Buffer,
        view: &LargeViewState,
        rect: Rect,
        m: &Metrics,
        pos: Pos2,
    ) -> (usize, Option<usize>) {
        let row = ((pos.y - rect.top()) / m.row_h).floor() as isize;
        let max_rows = (rect.height() / m.row_h).ceil().max(1.0) as isize;
        let top = self.at(buf, view.wrap_top.unwrap_or_default());
        let row = self.shift(buf, &top, row.clamp(-1, max_rows));
        let column = ((pos.x - rect.left() - m.gutter) / m.char_w).round().max(0.0) as usize;
        self.hit(buf, &row, column)
    }
}

impl Row {
    pub fn start(&self, buf: &Buffer) -> usize {
        buf.offset_of(LineCol { line: self.line + 1, col: self.chars.start + 1 })
    }

    pub fn pos(&self) -> (usize, usize) {
        (self.line, self.chars.start)
    }
}

enum LineRows {
    Whole(usize),
    Short(Vec<usize>),
    Long { len: usize, width: usize },
}

impl LineRows {
    fn len(&self) -> usize {
        match self {
            Self::Whole(_) => 1,
            Self::Short(bounds) => bounds.len() - 1,
            Self::Long { len, width } => len.div_ceil(*width),
        }
    }

    fn index(&self, column: usize) -> usize {
        match self {
            Self::Whole(_) => 0,
            Self::Short(bounds) => {
                bounds.partition_point(|bound| *bound <= column).saturating_sub(1).min(self.len() - 1)
            }
            Self::Long { width, .. } => (column / width).min(self.len() - 1),
        }
    }

    fn get(&self, line: usize, index: usize) -> Row {
        match self {
            Self::Whole(len) => Row { line, chars: 0..*len, long: false },
            Self::Short(bounds) => Row { line, chars: bounds[index]..bounds[index + 1], long: false },
            Self::Long { width, len } => {
                let start = index * width;
                Row { line, chars: start..(start + width).min(*len), long: true }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_at_whitespace_without_losing_characters_or_empty_lines() {
        let buffer = Buffer::from_text("ab cd efgh\n\n\t猫\n");
        let wrap = Wrap { columns: 5, tab_width: 4 };
        let rows = wrap.visible(&buffer, &wrap.at(&buffer, 0), 20);
        let content: Vec<_> = rows.iter().map(|row| buffer.line_char_slice(row.line, row.chars.clone())).collect();
        assert_eq!(content, ["ab ", "cd ", "efgh", "", "\t猫", ""]);
        assert_eq!(wrap.shift(&buffer, &rows[0], 2), rows[2]);
        assert_eq!(wrap.shift(&buffer, &rows[5], -4), rows[1]);
        let (end, affinity) = wrap.hit(&buffer, &rows[0], usize::MAX);
        assert_eq!(wrap.at(&buffer, end), rows[1]);
        assert_eq!(wrap.caret(&buffer, end, affinity), rows[0]);
    }

    #[test]
    fn giant_single_line_supports_random_row_access_at_constant_heap_cost() {
        let _serial = perfkit::serial();
        let wrap = Wrap { columns: 89, tab_width: 4 };
        let buffer = Buffer::from_text(&"é".repeat(4 * 1024 * 1024));
        let ((first, last), heap) = perfkit::measure(|| {
            let first = wrap.at(&buffer, 0);
            let last = wrap.shift(&buffer, &first, isize::MAX);
            (first, last)
        });
        assert!(heap.peak_extra < 64 * 1024, "{heap:?}");
        assert_eq!(first.chars, 0..89);
        assert_eq!(last.chars.end, buffer.len_chars());
        assert_eq!(wrap.at(&buffer, last.start(&buffer)), last);
    }
}
