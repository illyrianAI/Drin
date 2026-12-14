//! History is immutable but ring eviction changes row numbers. Remember only
//! mutable screen rows (at most 200) so a copy can never read replacement text.
use terminal::Grid;

type Point = (usize, usize);

pub(super) struct Selection {
    start: Point,
    end: Point,
    origin: u64,
    size: (usize, usize),
    alternate: bool,
    screen_stamps: Vec<u64>,
}

impl Selection {
    pub(super) fn new(grid: &Grid, start: Point, end: Point) -> Option<Self> {
        let first = start.0.min(end.0).max(grid.scrollback_len());
        let last = start.0.max(end.0);
        if last >= grid.total_rows() {
            return None;
        }
        let screen_stamps = (first..=last).map(|i| grid.abs_row(i).map(|r| r.dirty_gen)).collect::<Option<_>>()?;
        Some(Self {
            start,
            end,
            origin: grid.history_origin(),
            size: (grid.cols(), grid.rows()),
            alternate: grid.modes.alt_screen,
            screen_stamps,
        })
    }

    pub(super) fn resolve(&self, grid: &Grid) -> Option<(Point, Point)> {
        if self.size != (grid.cols(), grid.rows()) || self.alternate != grid.modes.alt_screen {
            return None;
        }
        let dropped = usize::try_from(grid.history_origin().wrapping_sub(self.origin)).ok()?;
        let start = (self.start.0.checked_sub(dropped)?, self.start.1);
        let end = (self.end.0.checked_sub(dropped)?, self.end.1);
        let last = start.0.max(end.0);
        if last >= grid.total_rows() {
            return None;
        }
        for (i, &stamp) in self.screen_stamps.iter().rev().enumerate() {
            if grid.abs_row(last.checked_sub(i)?)?.dirty_gen != stamp {
                return None;
            }
        }
        Some((start, end))
    }

    pub(super) fn text(&self, grid: &Grid) -> Option<String> {
        let (start, end) = self.resolve(grid)?;
        Some(grid.extract_text(start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use terminal::vt::parser::Parser;

    #[test]
    fn selected_rows_follow_the_ring_until_an_endpoint_leaves_it() {
        let mut grid = Grid::new(16, 2, 2);
        let mut parser = Parser::new();
        parser.advance(b"zero\r\none\r\ntwo\r\nthree", &mut grid);
        let reversed = Selection::new(&grid, (2, 2), (1, 0)).unwrap();
        parser.advance(b"\r\nfour", &mut grid);
        assert_eq!(reversed.resolve(&grid), Some(((1, 2), (0, 0))));
        assert_eq!(reversed.text(&grid).as_deref(), Some("one\ntwo"));
        grid.set_scrollback_limit(1);
        assert!(reversed.text(&grid).is_none());
    }

    #[test]
    fn deliberate_blank_selection_still_suppresses_interrupt_until_invalidated() {
        let mut grid = Grid::new(16, 2, 0);
        let selected = Selection::new(&grid, (0, 0), (0, 1)).unwrap();
        assert_eq!(selected.text(&grid).as_deref(), Some(""));
        grid.clear_all();
        assert_eq!(selected.text(&grid), None);
    }

    #[test]
    fn reset_clear_resize_alternate_screen_and_overwrite_invalidate_the_selection() {
        for change in ["\x1bc", "\x1b[3J", "\x1b[?1049h", "\x1b[2;1HX", "resize"] {
            let mut grid = Grid::new(16, 3, 2);
            let mut parser = Parser::new();
            parser.advance(b"one\r\ntwo\r\nthree", &mut grid);
            let selected = Selection::new(&grid, (0, 0), (2, 4)).unwrap();
            assert_eq!(selected.text(&grid).as_deref(), Some("one\ntwo\nthree"));
            if change == "resize" {
                grid.resize(12, 2);
            } else {
                parser.advance(change.as_bytes(), &mut grid);
            }
            assert!(selected.resolve(&grid).is_none(), "{change:?}");
        }
    }
}
