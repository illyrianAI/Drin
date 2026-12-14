//! Per-tab table view state: sorting, filtering, column widths, stats, and inline cell editing.

use crate::i18n::tr;
use egui::{Context, Id};
use formats::{indexed_csv::IndexedCsv, Table};
use std::{cmp::Ordering, collections::HashSet};

const MIN_COL_W: f32 = 48.0;
const MAX_COL_W: f32 = 640.0;
const DEFAULT_COL_W: f32 = 130.0;

#[derive(Clone, Copy)]
pub enum TableData<'a> {
    Indexed(&'a IndexedCsv),
    Owned(&'a Table),
}

impl<'a> TableData<'a> {
    pub fn indexed(self) -> Option<&'a IndexedCsv> {
        match self {
            Self::Indexed(csv) => Some(csv),
            Self::Owned(_) => None,
        }
    }

    pub fn columns(self) -> usize {
        match self {
            Self::Indexed(csv) => csv.columns(),
            Self::Owned(t) => t.columns,
        }
    }

    pub fn total_rows(self) -> usize {
        match self {
            Self::Indexed(csv) => csv.row_count(),
            Self::Owned(t) => t.rows.len(),
        }
    }

    pub fn truncated(self) -> bool {
        match self {
            Self::Indexed(csv) => csv.truncated(),
            Self::Owned(t) => t.truncated,
        }
    }

    pub fn header(self, col: usize) -> &'a str {
        match self {
            Self::Indexed(csv) => csv.header(col),
            Self::Owned(t) => t.headers.get(col).map_or("", String::as_str),
        }
    }

    pub fn cell(self, row: usize, col: usize) -> &'a str {
        match self {
            Self::Indexed(csv) => csv.cell_text(row, col),
            Self::Owned(t) => t.rows.get(row).and_then(|r| r.get(col)).map_or("", String::as_str),
        }
    }
}

#[derive(Clone)]
pub(super) struct CellEdit {
    pub data_row: usize,
    pub col: usize,
    pub draft: String,
    pub focus_needed: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct StatsKey {
    revision: u64,
    selected_col: Option<usize>,
    row_cap: usize,
    filter_col: Option<usize>,
    filter_text: String,
}

#[derive(Clone, Default)]
pub(super) struct TableViewState {
    pub revision: u64,
    pub sort: Option<(usize, bool)>,
    pub filter_col: Option<usize>,
    pub filter_text: String,
    applied_revision: Option<u64>,
    applied_cap: usize,
    applied_sort: Option<(usize, bool)>,
    applied_filter_col: Option<usize>,
    applied_filter_text: String,
    /// When `None`, rows are shown in natural `0..row_cap` order without allocating an indirection vec.
    pub visible_rows: Option<Vec<u32>>,
    pub col_widths: Vec<f32>,
    col_offsets: Vec<f32>,
    pub selected_col: Option<usize>,
    stats_key: Option<StatsKey>,
    pub stats_text: String,
    pub editing: Option<CellEdit>,
    pub scroll_id: Option<Id>,
}

pub(super) fn state_id(uid: u64) -> Id {
    Id::unique(("preview-table-state", uid))
}

pub(super) fn forget(ctx: &Context, uid: u64) {
    ctx.data_mut(|data| {
        if let Some(state) = data.remove_temp::<TableViewState>(state_id(uid)) {
            if let Some(id) = state.scroll_id {
                data.remove::<egui::scroll_area::State>(id);
            }
        }
    });
}

pub(super) fn release_cached_in(data: &mut egui::util::IdTypeMap, uid: u64) -> usize {
    let key = egui::util::id_type_map::RawKey::new::<TableViewState>(state_id(uid));
    let Some(state) = data.get_temp_raw_mut(key).and_then(|v| v.downcast_mut::<TableViewState>()) else {
        return 0;
    };
    let freed = state.visible_rows.take().map_or(0, |rows| rows.capacity().saturating_mul(std::mem::size_of::<u32>()));
    state.applied_revision = None;
    state.stats_key = None;
    freed
}

impl TableViewState {
    pub fn prepare(&mut self, revision: u64, data: TableData<'_>, row_cap: usize) {
        if self.revision != revision {
            self.revision = revision;
            self.editing = None;
        }
        let cols = data.columns();
        if self.col_widths.len() != cols {
            self.col_widths = estimate_col_widths(data, cols);
            self.update_offsets();
        }
        if self.selected_col.is_some_and(|c| c >= cols) {
            self.selected_col = None;
        }
        if self.sort.is_some_and(|(c, _)| c >= cols) {
            self.sort = None;
        }
        if self.filter_col.is_some_and(|c| c >= cols) {
            self.filter_col = None;
        }

        let needs_rebuild = self.applied_revision != Some(revision)
            || self.applied_cap != row_cap
            || self.applied_sort != self.sort
            || self.applied_filter_col != self.filter_col
            || self.applied_filter_text != self.filter_text.trim();
        if needs_rebuild {
            self.applied_revision = Some(revision);
            self.applied_cap = row_cap;
            self.applied_sort = self.sort;
            self.applied_filter_col = self.filter_col;
            self.applied_filter_text = self.filter_text.trim().to_owned();
            self.rebuild_rows(data, row_cap);
        }

        let stats_key = StatsKey {
            revision,
            selected_col: self.selected_col,
            row_cap,
            filter_col: self.filter_col,
            filter_text: self.applied_filter_text.clone(),
        };
        if self.stats_key.as_ref() != Some(&stats_key) {
            self.stats_key = Some(stats_key);
            self.stats_text = self
                .selected_col
                .map(|col| compute_column_stats(data, row_cap, self.visible_rows.as_deref(), col))
                .unwrap_or_default();
        }
    }

    pub fn display_len(&self, row_cap: usize) -> usize {
        self.visible_rows.as_ref().map_or(row_cap, Vec::len)
    }

    pub fn data_row_at(&self, display_idx: usize) -> usize {
        self.visible_rows.as_ref().and_then(|rows| rows.get(display_idx).map(|&r| r as usize)).unwrap_or(display_idx)
    }

    pub fn display_idx_of(&self, data_row: usize, row_cap: usize) -> Option<usize> {
        match &self.visible_rows {
            Some(rows) => rows.iter().position(|&r| r as usize == data_row),
            None => (data_row < row_cap).then_some(data_row),
        }
    }

    fn update_offsets(&mut self) {
        self.col_offsets.clear();
        self.col_offsets.push(0.);
        let mut x = 0.;
        for width in &self.col_widths {
            x += width;
            self.col_offsets.push(x);
        }
    }

    pub fn total_width(&self, num_col_w: f32) -> f32 {
        num_col_w + self.col_offsets.last().copied().unwrap_or_default()
    }

    pub fn col_offset(&self, col: usize) -> f32 {
        self.col_offsets.get(col).copied().unwrap_or_default()
    }

    /// Coordinates relative to the first data column. Include adjacent resize handles.
    pub fn visible_cols(&self, left: f32, right: f32) -> std::ops::Range<usize> {
        let first = self.col_offsets.partition_point(|&x| x <= left - 4.).saturating_sub(1);
        let end = self.col_offsets.partition_point(|&x| x < right + 4.).min(self.col_widths.len());
        first.min(end)..end
    }

    pub fn clamp_col_width(&mut self, col: usize, width: f32) {
        if let Some(w) = self.col_widths.get_mut(col) {
            *w = width.clamp(MIN_COL_W, MAX_COL_W);
            self.update_offsets();
        }
    }

    fn rebuild_rows(&mut self, data: TableData<'_>, row_cap: usize) {
        let needle_lower = self.applied_filter_text.to_lowercase();
        if self.sort.is_none() && needle_lower.is_empty() {
            self.visible_rows = None;
            return;
        }
        let cols = data.columns();
        let mut rows: Vec<u32> = if needle_lower.is_empty() {
            (0..row_cap).filter_map(|r| u32::try_from(r).ok()).collect()
        } else {
            (0..row_cap)
                .filter(|&r| match self.filter_col {
                    Some(c) => contains_icase(data.cell(r, c), &needle_lower),
                    None => (0..cols).any(|c| contains_icase(data.cell(r, c), &needle_lower)),
                })
                .filter_map(|r| u32::try_from(r).ok())
                .collect()
        };
        if let Some((col, asc)) = self.sort {
            rows.sort_by(|&a, &b| {
                let ord = compare_cells(data.cell(a as usize, col), data.cell(b as usize, col));
                if asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }
        self.visible_rows = Some(rows);
    }
}

fn estimate_col_widths(data: TableData<'_>, cols: usize) -> Vec<f32> {
    let sample = data.total_rows().min(32);
    (0..cols)
        .map(|c| {
            let mut chars = data.header(c).chars().count();
            for r in 0..sample {
                chars = chars.max(data.cell(r, c).chars().count());
            }
            ((chars as f32) * 7.5 + 24.0).clamp(76.0, 260.0).max(DEFAULT_COL_W.min(110.0))
        })
        .collect()
}

pub(super) fn contains_icase(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        return n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle_lower)
}

pub(super) fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    matches!(t.as_bytes().first(), Some(b'0'..=b'9' | b'-' | b'+' | b'.'))
        .then(|| t.parse::<f64>().ok().filter(|n| n.is_finite()))
        .flatten()
}

pub(super) fn compare_cells(a: &str, b: &str) -> Ordering {
    match (parse_number(a), parse_number(b)) {
        (Some(na), Some(nb)) => na.total_cmp(&nb),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) if a.is_ascii() && b.is_ascii() => cmp_ascii_icase(a.as_bytes(), b.as_bytes()),
        (None, None) => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

fn cmp_ascii_icase(a: &[u8], b: &[u8]) -> Ordering {
    for (&x, &y) in a.iter().zip(b.iter()) {
        match x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    a.len().cmp(&b.len())
}

fn compute_column_stats(data: TableData<'_>, row_cap: usize, visible: Option<&[u32]>, col: usize) -> String {
    let header = data.header(col);
    let label = if header.is_empty() {
        tr("preview.table.col_num_lower", "col {n}").replace("{n}", &(col + 1).to_string())
    } else {
        header.to_owned()
    };
    let mut non_empty = 0usize;
    let mut num_count = 0usize;
    let mut sum = 0.0f64;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut unique = HashSet::new();
    let mut unique_capped = false;

    let count = visible.map_or(row_cap, <[u32]>::len);
    for idx in 0..count {
        let r = visible.and_then(|v| v.get(idx).copied()).map_or(idx, |v| v as usize);
        let val = data.cell(r, col).trim();
        if val.is_empty() {
            continue;
        }
        non_empty += 1;
        if let Some(n) = parse_number(val) {
            num_count += 1;
            sum += n;
            min = min.min(n);
            max = max.max(n);
        }
        if !unique_capped {
            if unique.len() >= 10_000 {
                unique_capped = true;
            } else {
                unique.insert(val);
            }
        }
    }

    if non_empty == 0 {
        return tr("preview.table.stats_empty", "{col}: empty").replace("{col}", &label);
    }
    if num_count == non_empty {
        let avg = sum / num_count as f64;
        tr("preview.table.stats_numeric", "{col}: sum {sum} · avg {avg} · min {min} · max {max}")
            .replace("{col}", &label)
            .replace("{sum}", &format!("{sum:.2}"))
            .replace("{avg}", &format!("{avg:.2}"))
            .replace("{min}", &min.to_string())
            .replace("{max}", &max.to_string())
    } else if unique_capped {
        tr("preview.table.stats_text_capped", "{col}: {count} non-empty · 10k+ unique")
            .replace("{col}", &label)
            .replace("{count}", &non_empty.to_string())
    } else {
        tr("preview.table.stats_text", "{col}: {count} non-empty · {unique} unique")
            .replace("{col}", &label)
            .replace("{count}", &non_empty.to_string())
            .replace("{unique}", &unique.len().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_clip_tracks_resized_columns_including_grab_handles() {
        let mut st = TableViewState { col_widths: vec![100.; 1000], ..Default::default() };
        st.update_offsets();
        assert_eq!(st.visible_cols(-40., 96.), 0..1);
        assert_eq!(st.visible_cols(101., 199.), 0..3);
        assert_eq!(st.visible_cols(10_010., 10_190.), 100..102);
        st.clamp_col_width(0, 200.);
        assert_eq!(st.visible_cols(10_010., 10_190.), 99..101);
        assert_eq!(st.col_offset(99), 10_000.);
        assert_eq!(st.total_width(44.), 100_144.);
        assert!(st.visible_cols(110_000., 112_000.).is_empty());
    }

    #[test]
    fn compare_cells_is_strict_total_order_on_mixed_numeric_and_text() {
        let mut cells: Vec<&str> =
            ["10", "10a", "2", "100", "2b", "-5", "abc", "0", "1a", "10", "2"].into_iter().cycle().take(66).collect();
        cells.sort_by(|a, b| compare_cells(a, b));
        for w in cells.windows(2) {
            assert!(compare_cells(w[0], w[1]) != Ordering::Greater, "out of order: {} vs {}", w[0], w[1]);
        }
        assert_eq!(compare_cells("2", "10"), Ordering::Less);
        assert_eq!(compare_cells("10", "10a"), Ordering::Less);
        assert_eq!(compare_cells("2", "10a"), Ordering::Less);
    }
}
