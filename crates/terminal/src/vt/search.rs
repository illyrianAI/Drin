//! Substring search across terminal scrollback + active viewport.
use super::{
    cell::{AttrFlags, Row},
    grid::Grid,
};

/// One search hit in absolute buffer coordinates (`0` = oldest scrollback row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    pub abs_row: usize,
    pub col_start: usize,
    pub col_end: usize,
}

const MAX_MATCHES: usize = 2_000;

struct Query {
    needle: String,
    sensitive: bool,
    line: String,
    columns: Vec<usize>,
}

impl Query {
    fn new(needle: &str, sensitive: bool) -> Self {
        let needle = if sensitive { needle.to_owned() } else { needle.to_lowercase() };
        Self { needle, sensitive, line: String::new(), columns: Vec::new() }
    }

    fn append(&mut self, row: &Row, abs_row: usize, out: &mut Vec<SearchMatch>) {
        let simple = row.write_text(&mut self.line);
        if !self.sensitive {
            if simple {
                self.line.make_ascii_lowercase();
            } else {
                self.line = self.line.to_lowercase();
            }
        }
        self.columns.clear();
        for (at, matched) in self.line.match_indices(&self.needle) {
            let end = at + matched.len();
            let (col_start, col_end) = if simple {
                (at, end)
            } else {
                // Build a byte-to-cell map only for matching non-ASCII rows. A wide
                // character occupies two cells, while lowercase expansion (e.g. İ)
                // maps several code points to one cell. Keep whole-string case rules.
                if self.columns.is_empty() {
                    for (col, cell) in row.cells.iter().enumerate() {
                        if cell.flags.contains(AttrFlags::WIDE_CONT) {
                            continue;
                        }
                        let bytes = if self.sensitive {
                            cell.ch.len_utf8()
                        } else {
                            cell.ch.to_lowercase().map(char::len_utf8).sum()
                        };
                        self.columns.extend(std::iter::repeat_n(col, bytes));
                    }
                }
                let start = self.columns[at];
                let last = self.columns[end - 1];
                let wide = row.cells.get(last + 1).is_some_and(|c| c.flags.contains(AttrFlags::WIDE_CONT));
                (start, last + 1 + usize::from(wide))
            };
            out.push(SearchMatch { abs_row, col_start, col_end });
            if out.len() == MAX_MATCHES {
                break;
            }
        }
    }
}

/// Finds all matches of `needle` in `grid` (bounded to `MAX_MATCHES`).
pub fn find_matches(grid: &Grid, needle: &str, case_sensitive: bool) -> Vec<SearchMatch> {
    let mut matches = Vec::new();
    if !needle.is_empty() {
        let mut query = Query::new(needle, case_sensitive);
        for abs_row in 0..grid.total_rows() {
            if let Some(row) = grid.abs_row(abs_row) {
                query.append(row, abs_row, &mut matches);
            }
            if matches.len() == MAX_MATCHES {
                break;
            }
        }
    }
    matches
}

/// Incremental Find for one pane and query. Drop on pane or query changes.
/// Only newly appended history and changed screen lines need scanning.
pub struct SearchIndex {
    query: Query,
    origin: u64,
    scanned: usize,
    history: Vec<SearchMatch>,
    screen: Vec<(u64, Vec<SearchMatch>)>,
}

impl SearchIndex {
    pub fn new(needle: &str, case_sensitive: bool) -> Self {
        Self {
            query: Query::new(needle, case_sensitive),
            origin: 0,
            scanned: 0,
            history: Vec::new(),
            screen: Vec::new(),
        }
    }

    pub fn refresh(&mut self, grid: &Grid, out: &mut Vec<SearchMatch>) {
        out.clear();
        if self.query.needle.is_empty() {
            return;
        }
        let sb = grid.scrollback_len();
        let evicted = usize::try_from(grid.history_origin.wrapping_sub(self.origin)).unwrap_or(usize::MAX);
        self.origin = grid.history_origin;
        if self.scanned.saturating_sub(evicted) > sb || grid.modes.alt_screen {
            self.history.clear();
            self.scanned = 0;
        } else if evicted != 0 {
            self.scanned = self.scanned.saturating_sub(evicted);
            self.history.retain_mut(|hit| {
                if hit.abs_row < evicted {
                    return false;
                }
                hit.abs_row -= evicted;
                true
            });
        }
        while self.scanned < sb {
            let Some(row) = grid.abs_row(self.scanned) else { break };
            let before = self.history.len();
            self.query.append(row, self.scanned, &mut self.history);
            if self.history.len() == MAX_MATCHES {
                // A partially consumed row must be scanned again after earlier matches
                // fall off the ring. Do not mark the remaining hits as accounted for.
                out.extend_from_slice(&self.history);
                self.history.truncate(before);
                return;
            }
            self.scanned += 1;
        }
        out.extend_from_slice(&self.history);
        self.screen.resize_with(grid.rows(), Default::default);
        for (r, (stamp, hits)) in self.screen.iter_mut().enumerate() {
            let Some(row) = grid.abs_row(sb + r) else { break };
            if *stamp != row.dirty_gen {
                *stamp = row.dirty_gen;
                hits.clear();
                self.query.append(row, r, hits);
            }
            out.extend(hits.iter().take(MAX_MATCHES - out.len()).map(|hit| SearchMatch { abs_row: sb + r, ..*hit }));
            if out.len() == MAX_MATCHES {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vt::parser::Parser;

    #[test]
    fn highlights_use_display_columns_after_wide_cells_and_expanding_lowercase() {
        let mut grid = Grid::new(24, 2, 4);
        Parser::new().advance("界İαX界X".as_bytes(), &mut grid);
        for (needle, sensitive, columns) in [
            ("界", true, vec![(0, 2), (5, 7)]),
            ("i", false, vec![(2, 3)]),
            ("İ", false, vec![(2, 3)]),
            ("α", true, vec![(3, 4)]),
            ("x", false, vec![(4, 5), (7, 8)]),
        ] {
            let mut matches = Vec::new();
            SearchIndex::new(needle, sensitive).refresh(&grid, &mut matches);
            assert_eq!(matches.iter().map(|m| (m.col_start, m.col_end)).collect::<Vec<_>>(), columns);
        }
    }

    #[test]
    fn incremental_matches_full_after_eviction_resize_alt_screen_and_reset() {
        let mut grid = Grid::new(15, 3, 4);
        let mut parser = Parser::new();
        let mut index = SearchIndex::new("a", false);
        let mut matches = Vec::new();
        for input in [
            "A\r\n",
            "ab界\r\n",
            "x\r\n",
            "a\r\n",
            "A\r\n",
            "a\r\n",
            "x\r\n",
            "A\r\n",
            "\x1b[?1049hA",
            "\x1b[?1049l",
            "\x1b[2J",
            "\x1b[3J",
            "a",
            "\x1bc",
            "AbA",
        ] {
            parser.advance(input.as_bytes(), &mut grid);
            index.refresh(&grid, &mut matches);
            assert_eq!(matches, find_matches(&grid, "a", false), "{input:?}");
        }
        grid.resize(6, 2);
        index.refresh(&grid, &mut matches);
        assert_eq!(matches, find_matches(&grid, "a", false));
    }

    #[test]
    fn evicting_capped_history_refills_partial_rows() {
        let mut grid = Grid::new(500, 1, 6);
        let mut parser = Parser::new();
        let mut index = SearchIndex::new("a", true);
        let mut matches = Vec::new();
        let full = format!("{}\r\n", "a".repeat(440));
        for input in std::iter::repeat_n(full.as_str(), 7).chain(std::iter::repeat_n("b\r\n", 6)) {
            parser.advance(input.as_bytes(), &mut grid);
            index.refresh(&grid, &mut matches);
            assert_eq!(matches, find_matches(&grid, "a", true));
        }
    }
}
