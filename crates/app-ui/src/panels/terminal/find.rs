//! Compact Find-in-Terminal bar (`Ctrl+F` when a terminal pane is focused).

use crate::theme;
use egui::{CornerRadius, Frame, Key, Margin, RichText, Stroke, TextEdit, Ui};
use terminal::{vt::search::SearchIndex, Grid, SearchMatch};

#[derive(Clone, Copy)]
enum Navigation {
    Previous,
    Next,
}

#[derive(Default)]
pub struct TerminalFindState {
    pub open: bool,
    pub query: String,
    pub case_sensitive: bool,
    pub focus_input: bool,
    pub matches: Vec<SearchMatch>,
    pub current: usize,
    last_key: (u64, u64, String, bool),
    index: Option<SearchIndex>,
    navigation: Option<Navigation>,
}

impl TerminalFindState {
    pub fn open_and_focus(&mut self) {
        self.open = true;
        self.focus_input = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.matches = Vec::new();
        self.last_key = Default::default();
        self.index = None;
        self.navigation = None;
        self.focus_input = false;
        self.current = 0;
    }

    /// Search and navigate against the same post-input grid used to paint the pane.
    pub fn refresh(&mut self, pane_id: u64, generation: u64, grid: &Grid) -> Option<usize> {
        self.update_matches(pane_id, generation, grid);
        match self.navigation.take()? {
            Navigation::Previous => self.prev(),
            Navigation::Next => self.next(),
        }
        .map(|hit| hit.abs_row)
    }

    fn update_matches(&mut self, pane_id: u64, generation: u64, grid: &Grid) {
        if !self.open {
            return;
        }
        let same_query =
            self.last_key.0 == pane_id && self.last_key.2 == self.query && self.last_key.3 == self.case_sensitive;
        if !same_query || self.index.is_none() {
            self.index = Some(SearchIndex::new(&self.query, self.case_sensitive));
            self.last_key = (pane_id, generation, self.query.clone(), self.case_sensitive);
            self.current = 0;
        } else if self.last_key.1 == generation {
            return;
        } else {
            self.last_key.1 = generation;
        }
        if let Some(index) = &mut self.index {
            index.refresh(grid, &mut self.matches);
        }
        self.current = self.current.min(self.matches.len().saturating_sub(1));
    }

    fn next(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            return None;
        }
        self.current = (self.current + 1) % self.matches.len();
        self.matches.get(self.current).copied()
    }

    fn prev(&mut self) -> Option<SearchMatch> {
        if self.matches.is_empty() {
            return None;
        }
        self.current = if self.current == 0 { self.matches.len() - 1 } else { self.current - 1 };
        self.matches.get(self.current).copied()
    }
}

/// Reserve the counter until the active pane has processed input, including Clear.
pub(super) fn show(ui: &mut Ui, find: &mut TerminalFindState) -> Option<egui::Rect> {
    if !find.open {
        return None;
    }
    let p = theme::palette(ui);
    let mut counter = None;
    find.navigation = None;

    Frame::new()
        .fill(p.raised())
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let edit = ui.add(
                    TextEdit::singleline(&mut find.query)
                        .desired_width(180.0)
                        .hint_text("Find in terminal…")
                        .font(egui::FontId::monospace(12.0)),
                );
                if find.focus_input {
                    edit.request_focus();
                    find.focus_input = false;
                }
                if edit.has_focus() || edit.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        find.close();
                    } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                        edit.request_focus();
                        find.navigation =
                            Some(if ui.input(|i| i.modifiers.shift) { Navigation::Previous } else { Navigation::Next });
                    }
                }
                let size = egui::vec2(78., ui.spacing().interact_size.y);
                counter = Some(ui.allocate_exact_size(size, egui::Sense::hover()).0);
                if ui.selectable_label(find.case_sensitive, RichText::new("Aa").size(11.0)).clicked() {
                    find.case_sensitive = !find.case_sensitive;
                }
                if ui.small_button("↑").on_hover_text("Previous match").clicked() {
                    find.navigation = Some(Navigation::Previous);
                }
                if ui.small_button("↓").on_hover_text("Next match").clicked() {
                    find.navigation = Some(Navigation::Next);
                }
                if ui.small_button("×").on_hover_text("Close").clicked() {
                    find.close();
                }
            });
        });

    counter
}

pub(super) fn paint_counter(ui: &Ui, rect: egui::Rect, find: &TerminalFindState) {
    if !find.open || find.query.is_empty() {
        return;
    }
    let text = if find.matches.is_empty() {
        "No results".to_owned()
    } else {
        format!("{} of {}", find.current + 1, find.matches.len())
    };
    ui.painter_at(rect).text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(11.),
        theme::palette(ui).dim,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopen_same_query_without_new_output_repopulates_hits() {
        let mut grid = Grid::new(32, 2, 16);
        terminal::vt::parser::Parser::new().advance(b"abc ABC", &mut grid);
        let mut find = TerminalFindState { query: "abc".into(), ..Default::default() };
        for _ in 0..2 {
            find.open_and_focus();
            assert_eq!(find.refresh(1, 23, &grid), None);
            assert_eq!(find.matches.len(), 2);
            find.close();
            assert!(find.matches.is_empty());
        }
    }

    #[test]
    fn navigation_uses_current_query_case_and_cleared_grid() {
        let mut grid = Grid::new(32, 3, 16);
        terminal::vt::parser::Parser::new().advance(b"abc\r\nABC\r\nnew", &mut grid);
        let mut find = TerminalFindState { open: true, query: "abc".into(), ..Default::default() };
        assert_eq!(find.refresh(1, 1, &grid), None);
        assert_eq!(find.matches.len(), 2);
        find.navigation = Some(Navigation::Next);
        assert_eq!(find.refresh(1, 1, &grid), Some(1));
        find.case_sensitive = true;
        find.navigation = Some(Navigation::Previous);
        assert_eq!(find.refresh(1, 1, &grid), Some(0));
        assert_eq!(find.matches.len(), 1);
        find.query = "new".into();
        find.navigation = Some(Navigation::Next);
        assert_eq!(find.refresh(1, 1, &grid), Some(2));
        grid.clear_all();
        find.navigation = Some(Navigation::Next);
        assert_eq!(find.refresh(1, 2, &grid), None);
        assert!(find.matches.is_empty());
    }

    #[test]
    fn counter_paints_from_the_post_input_snapshot_in_the_same_frame() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        theme::apply(&ctx, &app_io::Settings::default());
        let mut grid = Grid::new(32, 2, 16);
        terminal::vt::parser::Parser::new().advance(b"abc ABC", &mut grid);
        let mut find = TerminalFindState { open: true, query: "abc".into(), ..Default::default() };
        for (step, expected) in ["1 of 2", "1 of 1", "No results"].into_iter().enumerate() {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = show(ui, &mut find).unwrap();
                if step == 1 {
                    find.case_sensitive = true;
                } else if step == 2 {
                    grid.clear_all();
                }
                assert_eq!(find.refresh(1, step as u64, &grid), None);
                paint_counter(ui, rect, &find);
            });
            assert!(
                out.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, egui::epaint::Shape::Text(t) if t.galley.text() == expected)
                }),
                "missing {expected}"
            );
            out.textures_delta.clear();
        }
    }
}
