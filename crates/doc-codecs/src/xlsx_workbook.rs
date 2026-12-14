//! Rich OOXML Excel (`.xlsx`) workbook decoder & XML-preserving encoder with `styles.xml`
//! date/percent/currency formatting, formulas, merged cells, and embedded media extraction.

use super::{
    rich::{guess_mime, MediaAsset, MAX_MEDIA_ASSETS, MAX_SINGLE_MEDIA_BYTES, MAX_TOTAL_MEDIA_BYTES},
    xml::{self, Event},
    zip_io::{self, ZipReader, ZipWriter},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, OnceLock},
};
mod budget;
mod markdown;
mod preserve;
use budget::Budget;

pub const MAX_SHEETS: usize = 64;
pub const MAX_ROWS: usize = 5_000;
pub const MAX_COLS: usize = 128;
const MAX_SHARED_STRINGS: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellKind {
    #[default]
    Empty,
    Text,
    Number,
    Bool,
    Date,
    Formula,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellAlign {
    #[default]
    Auto,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// Underlying stored value (raw number/string/boolean).
    pub raw: Arc<String>,
    /// Human-formatted display text (e.g., formatted Excel date, percentage, currency).
    pub display: Arc<String>,
    /// Formula expression without leading `=` (when present in `<f>`).
    pub formula: Option<Arc<str>>,
    pub kind: CellKind,
    pub style_idx: Option<usize>,
    pub bold: bool,
    pub align: CellAlign,
}

impl Default for Cell {
    fn default() -> Self {
        static EMPTY: OnceLock<Arc<String>> = OnceLock::new();
        let s = EMPTY.get_or_init(Arc::default);
        Self {
            raw: s.clone(),
            display: s.clone(),
            formula: None,
            kind: CellKind::Empty,
            style_idx: None,
            bold: false,
            align: CellAlign::Auto,
        }
    }
}

impl Cell {
    pub fn from_user_input(input: &str) -> Self {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        if let Some(expr) = trimmed.strip_prefix('=').filter(|expr| !expr.is_empty()) {
            return Self {
                raw: Self::default().raw,
                display: Arc::new(trimmed.to_owned()),
                formula: Some(expr.into()),
                kind: CellKind::Formula,
                style_idx: None,
                bold: false,
                align: CellAlign::Auto,
            };
        }
        if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
            let b = if trimmed.eq_ignore_ascii_case("true") { "TRUE" } else { "FALSE" };
            return Self {
                raw: Arc::new(if b == "TRUE" { "1".into() } else { "0".into() }),
                display: Arc::new(b.into()),
                formula: None,
                kind: CellKind::Bool,
                style_idx: None,
                bold: false,
                align: CellAlign::Auto,
            };
        }
        let (text, kind) = if trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
            (trimmed, CellKind::Number)
        } else {
            (input, CellKind::Text)
        };
        let raw = Arc::new(text.to_owned());
        Self { display: raw.clone(), raw, kind, formula: None, style_idx: None, bold: false, align: CellAlign::Auto }
    }

    pub fn edit_text(&self) -> String {
        if let Some(f) = &self.formula {
            format!("={f}")
        } else if !self.display.is_empty() {
            self.display.as_ref().clone()
        } else {
            self.raw.as_ref().clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRange {
    pub r1: usize,
    pub c1: usize,
    pub r2: usize,
    pub c2: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheet {
    pub name: String,
    pub xml_path: String,
    pub rows: Vec<Arc<Vec<Cell>>>,
    pub col_count: usize,
    pub col_widths: Vec<u16>,
    pub merges: Vec<MergeRange>,
    pub truncated: bool,
    // Keys are rows, masks identify edited columns. Each undo snapshot carries just its own edits.
    edits: BTreeMap<usize, u128>,
    from_archive: bool,
}

impl Sheet {
    pub fn empty(name: impl Into<String>, xml_path: impl Into<String>) -> Self {
        let empty = Arc::new(Vec::new());
        Self {
            name: name.into(),
            xml_path: xml_path.into(),
            rows: vec![empty; 12],
            col_count: 6,
            col_widths: Vec::new(),
            merges: Vec::new(),
            truncated: false,
            edits: BTreeMap::new(),
            from_archive: false,
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        self.rows.get(row).and_then(|r| r.get(col))
    }

    pub fn set_cell(&mut self, row: usize, col: usize, input: &str) {
        if row >= MAX_ROWS || col >= MAX_COLS {
            return;
        }
        if self.rows.len() <= row {
            self.rows.resize_with(row + 1, Arc::default);
        }
        let (style_idx, bold, align) = self
            .rows
            .get(row)
            .and_then(|r| r.get(col))
            .map_or((None, false, CellAlign::Auto), |c| (c.style_idx, c.bold, c.align));
        let mut cell = Cell::from_user_input(input);
        if let Some(expr) = cell.formula.as_deref() {
            if let Some(val) = self.eval_formula(expr) {
                let s = format_eval_number(val);
                cell.raw = Arc::new(s.clone());
                cell.display = Arc::new(s);
            }
        }
        cell.style_idx = style_idx;
        cell.bold = bold;
        cell.align = align;
        let cells = Arc::make_mut(&mut self.rows[row]);
        if cells.len() <= col {
            cells.resize_with(col + 1, Cell::default);
        }
        cells[col] = cell;
        *self.edits.entry(row).or_default() |= 1u128 << col;
        self.col_count = self.col_count.max(col + 1);
    }

    fn cell_number(&self, row: usize, col: usize) -> Option<f64> {
        let c = self.cell(row, col)?;
        c.raw
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .or_else(|| c.display.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
    }

    /// Lightweight pure-Rust evaluator for common spreadsheet formulas (`SUM`, `AVERAGE`, `MIN`,
    /// `MAX`, `COUNT`, and simple cell/constant arithmetic).
    fn eval_formula(&self, expr: &str) -> Option<f64> {
        let s = expr.trim();
        let upper = s.to_ascii_uppercase();
        for func in ["SUM(", "AVERAGE(", "AVG(", "MIN(", "MAX(", "COUNT("] {
            if let Some(inner) = upper.strip_prefix(func).and_then(|rest| rest.strip_suffix(')')) {
                let mut vals = Vec::new();
                for part in inner.split(',') {
                    let p = part.trim();
                    if let Some(r) = parse_cell_range(p) {
                        let r2 = r.r2.min(self.rows.len().saturating_sub(1));
                        let c2 = r.c2.min(MAX_COLS - 1);
                        for rr in r.r1..=r2 {
                            for cc in r.c1..=c2 {
                                if let Some(v) = self.cell_number(rr, cc) {
                                    vals.push(v);
                                }
                            }
                        }
                    } else if let Some((rr, cc)) = parse_cell_coord(p) {
                        if let Some(v) = self.cell_number(rr, cc) {
                            vals.push(v);
                        }
                    } else if let Ok(v) = p.parse::<f64>() {
                        if v.is_finite() {
                            vals.push(v);
                        }
                    }
                }
                return match func {
                    "SUM(" => Some(vals.iter().sum()),
                    "COUNT(" => Some(vals.len() as f64),
                    "AVERAGE(" | "AVG(" => (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64),
                    "MIN(" => vals.into_iter().reduce(f64::min),
                    "MAX(" => vals.into_iter().reduce(f64::max),
                    _ => None,
                };
            }
        }
        // Simple binary arithmetic: `A1+B1`, `A1*2`, `C2-C1`, `D1/100`
        for op in ['+', '-', '*', '/'] {
            if let Some(pos) = s.rfind(op).filter(|&p| p > 0) {
                let lhs = self.eval_atom(s[..pos].trim())?;
                let rhs = self.eval_atom(s[pos + 1..].trim())?;
                let res = match op {
                    '+' => lhs + rhs,
                    '-' => lhs - rhs,
                    '*' => lhs * rhs,
                    '/' if rhs.abs() > 1e-12 => lhs / rhs,
                    _ => return None,
                };
                return res.is_finite().then_some(res);
            }
        }
        self.eval_atom(s)
    }

    fn eval_atom(&self, token: &str) -> Option<f64> {
        let t = token.trim().trim_start_matches('$');
        if let Ok(v) = t.parse::<f64>() {
            return v.is_finite().then_some(v);
        }
        let cleaned: String = t.chars().filter(|&c| c != '$').collect();
        let (r, c) = parse_cell_coord(&cleaned)?;
        self.cell_number(r, c)
    }

    pub fn add_row(&mut self) {
        if self.rows.len() < MAX_ROWS {
            self.rows.push(Arc::default());
        }
    }

    pub fn add_col(&mut self) {
        if self.col_count < MAX_COLS {
            self.col_count += 1;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Workbook {
    pub sheets: Vec<Sheet>,
    pub media: Vec<MediaAsset>,
    pub warnings: Vec<String>,
    pub date_1904: bool,
}

impl Workbook {
    pub fn memory_bytes(&self) -> usize {
        self.memory_bytes_with(&mut Default::default())
    }

    pub fn sheet_to_csv(&self, idx: usize) -> String {
        let Some(sheet) = self.sheets.get(idx) else { return String::new() };
        let mut out = String::new();
        for (r_idx, row) in sheet.rows.iter().enumerate() {
            if r_idx > 0 {
                out.push('\n');
            }
            let cols = sheet.col_count.max(row.len());
            for c in 0..cols {
                if c > 0 {
                    out.push(',');
                }
                let val = row.get(c).map_or("", |cell| cell.display.as_str());
                if val.contains([',', '"', '\n', '\r']) {
                    out.push('"');
                    out.push_str(&val.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(val);
                }
            }
        }
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumStyleKind {
    General,
    Fixed { decimals: u8, thousands: bool },
    Scientific(u8),
    Date,
    DateTime,
    Time,
    Percent(u8),
    Currency { sym: char, decimals: u8, thousands: bool },
}

#[derive(Clone, Copy)]
struct XfStyle {
    num: NumStyleKind,
    bold: bool,
    align: CellAlign,
}

struct StyleTable {
    xfs: Vec<XfStyle>,
}

impl StyleTable {
    fn kind_for(&self, style_idx: Option<usize>) -> NumStyleKind {
        style_idx.and_then(|i| self.xfs.get(i)).map_or(NumStyleKind::General, |x| x.num)
    }

    fn bold_for(&self, style_idx: Option<usize>) -> bool {
        style_idx.and_then(|i| self.xfs.get(i)).is_some_and(|x| x.bold)
    }

    fn align_for(&self, style_idx: Option<usize>) -> CellAlign {
        style_idx.and_then(|i| self.xfs.get(i)).map_or(CellAlign::Auto, |x| x.align)
    }
}

pub fn decode_workbook(bytes: &[u8]) -> Result<Workbook, String> {
    decode_workbook_limited(bytes, usize::MAX)
}

/// Decode within the available share of the application's document budget.
pub fn decode_workbook_limited(bytes: &[u8], limit: usize) -> Result<Workbook, String> {
    let mut zip = ZipReader::parse(bytes)?;
    let mut budget = Budget::limited(limit);

    let shared_strings = match zip.read_entry("xl/sharedStrings.xml")? {
        Some(b) => {
            parse_shared_strings(std::str::from_utf8(&b).map_err(|_| "Invalid workbook shared strings")?, &mut budget)?
        }
        None => Vec::new(),
    };
    let rels = match zip.read_entry("xl/_rels/workbook.xml.rels")? {
        Some(b) => parse_workbook_rels(std::str::from_utf8(&b).unwrap_or("")),
        None => HashMap::new(),
    };
    let styles = match zip.read_entry("xl/styles.xml")? {
        Some(b) => parse_styles(std::str::from_utf8(&b).unwrap_or("")),
        None => StyleTable { xfs: Vec::new() },
    };

    let wb_bytes = zip
        .read_entry("xl/workbook.xml")?
        .ok_or_else(|| String::from("not a valid XLSX file (missing xl/workbook.xml)"))?;
    let wb_xml = std::str::from_utf8(&wb_bytes).map_err(|_| String::from("xl/workbook.xml is not valid UTF-8"))?;

    let (sheets_meta, date_1904, sheets_truncated) = parse_workbook_meta(wb_xml);
    budget.reserve(sheets_meta.len() * std::mem::size_of::<Sheet>())?;
    let mut sheets = Vec::with_capacity(sheets_meta.len());
    let mut any_truncated = sheets_truncated;

    for (idx, (sheet_name, rel_id)) in sheets_meta.into_iter().enumerate() {
        // A single relationship target can be referenced by many sheet records.
        // Zip member names are encoded with a 16-bit length.
        let target = if let Some(target) = rel_id.as_deref().and_then(|id| rels.get(id)) {
            if target.len() > u16::MAX as usize {
                return Err("Invalid worksheet path.".into());
            }
            target.clone()
        } else {
            format!("xl/worksheets/sheet{}.xml", idx + 1)
        };
        budget.reserve(sheet_name.len() + target.len())?;
        budget.projection(sheet_name.len())?;

        let Some(sheet_bytes) = zip.read_entry(&target)? else {
            sheets.push(Sheet {
                name: sheet_name,
                xml_path: target,
                rows: Vec::new(),
                col_count: 0,
                col_widths: Vec::new(),
                merges: Vec::new(),
                truncated: true,
                edits: BTreeMap::new(),
                from_archive: true,
            });
            any_truncated = true;
            continue;
        };
        let sheet_xml =
            std::str::from_utf8(&sheet_bytes).map_err(|_| format!("worksheet `{target}` is not valid UTF-8"))?;
        let sheet = parse_worksheet(&sheet_name, &target, sheet_xml, &shared_strings, &styles, date_1904, &mut budget)?;
        any_truncated |= sheet.truncated;
        sheets.push(sheet);
    }

    // Load embedded images from `xl/media/*` safely within budget.
    let media_names: Vec<String> =
        zip.entry_names().filter(|n| n.starts_with("xl/media/")).map(str::to_owned).collect();
    let mut media = Vec::new();
    let mut total_media = 0usize;
    for name in media_names {
        if media.len() >= MAX_MEDIA_ASSETS {
            break;
        }
        if let Ok(Some(data)) = zip.read_media_entry(&name, MAX_SINGLE_MEDIA_BYTES) {
            if data.len() <= MAX_SINGLE_MEDIA_BYTES && total_media.saturating_add(data.len()) <= MAX_TOTAL_MEDIA_BYTES {
                let mime = guess_mime(&name, &data);
                if mime.starts_with("image/") {
                    budget.reserve(data.capacity())?;
                    total_media += data.len();
                    media.push(MediaAsset { id: name, mime, bytes: data.into() });
                }
            }
        }
    }

    let mut warnings = Vec::new();
    if any_truncated {
        warnings.push(format!(
            "Workbook truncated to safety limits ({MAX_SHEETS} sheets, {MAX_ROWS} rows, {MAX_COLS} cols)"
        ));
    }
    let book = Workbook { sheets, media, warnings, date_1904 };
    if limit < budget::MAX_MODEL && book.memory_bytes() > limit {
        return Err("Not enough memory budget to open this workbook.".into());
    }
    Ok(book)
}

fn parse_styles(xml_str: &str) -> StyleTable {
    let mut custom_fmts: HashMap<u32, NumStyleKind> = HashMap::new();
    let mut font_bolds: Vec<bool> = Vec::new();
    let mut xfs: Vec<XfStyle> = Vec::new();
    let mut in_fonts = false;
    let mut in_font = false;
    let mut cur_font_bold = false;
    let mut in_cell_xfs = false;

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "numFmt" => {
                    if let (Some(id), Some(code)) = (
                        xml::attr(&attrs, "numFmtId").and_then(|v| v.parse::<u32>().ok()),
                        xml::attr(&attrs, "formatCode"),
                    ) {
                        custom_fmts.insert(id, classify_format_code(code));
                    }
                }
                "fonts" if !empty => in_fonts = true,
                "font" if in_fonts => {
                    if empty {
                        font_bolds.push(false);
                    } else {
                        in_font = true;
                        cur_font_bold = false;
                    }
                }
                "b" if in_font => {
                    cur_font_bold = xml::attr(&attrs, "val") != Some("0") && xml::attr(&attrs, "val") != Some("false");
                }
                "cellXfs" if !empty => in_cell_xfs = true,
                "xf" if in_cell_xfs => {
                    let num_fmt_id = xml::attr(&attrs, "numFmtId").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
                    let font_id = xml::attr(&attrs, "fontId").and_then(|v| v.parse::<usize>().ok());
                    let bold = font_id.and_then(|i| font_bolds.get(i).copied()).unwrap_or(false);
                    let num = custom_fmts.get(&num_fmt_id).copied().unwrap_or_else(|| builtin_num_fmt(num_fmt_id));
                    xfs.push(XfStyle { num, bold, align: CellAlign::Auto });
                }
                "alignment" if in_cell_xfs => {
                    if let (Some(xf), Some(h)) = (xfs.last_mut(), xml::attr(&attrs, "horizontal")) {
                        xf.align = match h {
                            "left" => CellAlign::Left,
                            "center" | "centerContinuous" => CellAlign::Center,
                            "right" => CellAlign::Right,
                            _ => CellAlign::Auto,
                        };
                    }
                }
                _ => {}
            },
            Event::End(name) => match name {
                "fonts" => in_fonts = false,
                "font" if in_font => {
                    in_font = false;
                    font_bolds.push(cur_font_bold);
                }
                "cellXfs" => in_cell_xfs = false,
                _ => {}
            },
            _ => {}
        }
    }
    StyleTable { xfs }
}

fn builtin_num_fmt(id: u32) -> NumStyleKind {
    match id {
        1 => NumStyleKind::Fixed { decimals: 0, thousands: false },
        2 => NumStyleKind::Fixed { decimals: 2, thousands: false },
        3 | 37 | 38 => NumStyleKind::Fixed { decimals: 0, thousands: true },
        4 | 39 | 40 => NumStyleKind::Fixed { decimals: 2, thousands: true },
        5..=8 | 44 => NumStyleKind::Currency { sym: '$', decimals: 2, thousands: true },
        9 => NumStyleKind::Percent(0),
        10 => NumStyleKind::Percent(2),
        11 => NumStyleKind::Scientific(2),
        14..=17 => NumStyleKind::Date,
        18..=21 | 45..=47 => NumStyleKind::Time,
        22 => NumStyleKind::DateTime,
        _ => NumStyleKind::General,
    }
}

fn classify_format_code(code: &str) -> NumStyleKind {
    let first_section = code.split(';').next().unwrap_or(code);
    let lower = first_section.to_ascii_lowercase();
    // Strip quoted literals and bracketed tags like [Red] or [$-409]
    let mut cleaned = String::with_capacity(lower.len());
    let mut in_quote = false;
    let mut in_bracket = false;
    for ch in lower.chars() {
        match ch {
            '"' => in_quote = !in_quote,
            '[' if !in_quote => in_bracket = true,
            ']' if !in_quote => in_bracket = false,
            _ if !in_quote && !in_bracket => cleaned.push(ch),
            _ => {}
        }
    }
    let decimals =
        cleaned.split('.').nth(1).map_or(0, |d| d.bytes().take_while(|&b| b == b'0' || b == b'#').count()).min(4) as u8;
    let thousands = cleaned.contains("#,##") || cleaned.contains("0,0");

    if cleaned.contains('%') {
        return NumStyleKind::Percent(decimals);
    }
    if cleaned.contains("e+") || cleaned.contains("e-") {
        return NumStyleKind::Scientific(decimals);
    }
    let has_date = cleaned.contains("yy") || cleaned.contains("dd") || (cleaned.contains('m') && cleaned.contains('/'));
    let has_time =
        cleaned.contains("hh") || cleaned.contains("h:") || cleaned.contains(":mm") || cleaned.contains("ss");
    if has_date && has_time {
        return NumStyleKind::DateTime;
    }
    if has_date {
        return NumStyleKind::Date;
    }
    if has_time {
        return NumStyleKind::Time;
    }
    for sym in ['$', '€', '£', '¥'] {
        if first_section.contains(sym) {
            return NumStyleKind::Currency {
                sym,
                decimals: if cleaned.contains('.') { decimals } else { 2 },
                thousands,
            };
        }
    }
    if thousands || cleaned.contains("0.0") || cleaned == "0" {
        return NumStyleKind::Fixed { decimals, thousands };
    }
    NumStyleKind::General
}

fn format_with_thousands(val: f64, decimals: u8, thousands: bool) -> String {
    let neg = val < 0.0;
    let abs = val.abs();
    let raw = match decimals {
        0 => format!("{abs:.0}"),
        1 => format!("{abs:.1}"),
        2 => format!("{abs:.2}"),
        3 => format!("{abs:.3}"),
        _ => format!("{abs:.4}"),
    };
    if !thousands {
        return if neg { format!("-{raw}") } else { raw };
    }
    let (int_part, frac_part) = raw.split_once('.').map_or((raw.as_str(), None), |(i, f)| (i, Some(f)));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3 + 6);
    if neg {
        grouped.push('-');
    }
    for (idx, ch) in int_part.chars().enumerate() {
        let rem = int_part.len() - idx;
        if idx > 0 && rem % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if let Some(f) = frac_part {
        grouped.push('.');
        grouped.push_str(f);
    }
    grouped
}

fn format_eval_number(val: f64) -> String {
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        format!("{}", val.round() as i64)
    } else {
        let s = format!("{val:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn format_excel_number(raw: &str, kind: NumStyleKind, date_1904: bool) -> (String, CellKind) {
    let Ok(val) = raw.trim().parse::<f64>() else {
        return (raw.to_owned(), CellKind::Number);
    };
    match kind {
        NumStyleKind::General => (raw.to_owned(), CellKind::Number),
        NumStyleKind::Fixed { decimals, thousands } => {
            (format_with_thousands(val, decimals, thousands), CellKind::Number)
        }
        NumStyleKind::Scientific(dec) => {
            let formatted = match dec {
                0 => format!("{val:.0E}"),
                1 => format!("{val:.1E}"),
                _ => format!("{val:.2E}"),
            };
            (formatted, CellKind::Number)
        }
        NumStyleKind::Percent(dec) => {
            let pct = val * 100.0;
            let formatted = match dec {
                0 => format!("{pct:.0}%"),
                1 => format!("{pct:.1}%"),
                2 => format!("{pct:.2}%"),
                3 => format!("{pct:.3}%"),
                _ => format!("{pct:.4}%"),
            };
            (formatted, CellKind::Number)
        }
        NumStyleKind::Currency { sym, decimals, thousands } => {
            let num = format_with_thousands(val.abs(), decimals, thousands);
            let out = if val < 0.0 { format!("-{sym}{num}") } else { format!("{sym}{num}") };
            (out, CellKind::Number)
        }
        NumStyleKind::Date => (format_excel_serial_date(val, date_1904, false), CellKind::Date),
        NumStyleKind::DateTime => (format_excel_serial_date(val, date_1904, true), CellKind::Date),
        NumStyleKind::Time => (format_excel_time(val), CellKind::Date),
    }
}

fn format_excel_serial_date(serial: f64, date_1904: bool, with_time: bool) -> String {
    if !serial.is_finite() || serial < 0.0 || serial > 2_958_465.0 {
        return format!("{serial}");
    }
    let mut days = serial.floor() as i64;
    let frac = serial - serial.floor();
    // Convert Excel serial to days since 1970-01-01 (Unix epoch):
    // 1900 system: Excel serial 1 = 1900-01-01, serial 60 = bogus 1900-02-29, serial 25569 = 1970-01-01.
    // 1904 system: serial 0 = 1904-01-01, serial 24107 = 1970-01-01.
    let epoch_days = if date_1904 {
        days - 24_107
    } else {
        if days >= 60 {
            days -= 1; // Excel 1900 leap-year bug adjustment
        }
        days - 25_568
    };
    let (y, m, d) = civil_from_days(epoch_days);
    if with_time || frac > 1e-6 {
        format!("{y:04}-{m:02}-{d:02} {}", format_excel_time(frac))
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

fn format_excel_time(serial: f64) -> String {
    let frac = (serial - serial.floor()).clamp(0.0, 0.999_999);
    let total_secs = (frac * 86_400.0).round() as u32;
    let h = (total_secs / 3600) % 24;
    let m = (total_secs % 3600) / 60;
    format!("{h:02}:{m:02}")
}

/// Howard Hinnant's branchless Gregorian calendar conversion from days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn parse_shared_strings(xml_str: &str, budget: &mut Budget) -> Result<Vec<Arc<String>>, String> {
    let mut out = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut in_rph = false;
    let mut cur = String::new();

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, empty, .. } => match name {
                "si" if out.len() >= MAX_SHARED_STRINGS => {
                    return Err("Workbook shared string table exceeds the safe size.".into())
                }
                "si" if !empty => {
                    in_si = true;
                    cur.clear();
                }
                "si" if empty => {
                    let len = out.len() + 1;
                    budget.grow(&mut out, len)?;
                    out.push(Cell::default().raw);
                }
                "rPh" if in_si && !empty => in_rph = true,
                "t" if in_si && !in_rph && !empty => in_t = true,
                _ => {}
            },
            Event::Text(t) if in_si && in_t && !in_rph => cur.push_str(&t),
            Event::End(name) => match name {
                "t" => in_t = false,
                "rPh" => in_rph = false,
                "si" if in_si => {
                    in_si = false;
                    in_t = false;
                    in_rph = false;
                    let len = out.len() + 1;
                    budget.grow(&mut out, len)?;
                    budget
                        .reserve(cur.capacity() + std::mem::size_of::<String>() + 2 * std::mem::size_of::<usize>())?;
                    out.push(Arc::new(std::mem::take(&mut cur)));
                }
                _ => {}
            },
            _ => {}
        }
    }
    Ok(out)
}

fn parse_workbook_rels(xml_str: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for ev in xml::tokenize(xml_str) {
        if let Event::Start { name: "Relationship", attrs, .. } = ev {
            if let (Some(id), Some(target)) = (xml::attr(&attrs, "Id"), xml::attr(&attrs, "Target")) {
                map.insert(id.to_owned(), normalize_xl_target(target));
            }
        }
    }
    map
}

fn normalize_xl_target(target: &str) -> String {
    let cleaned = target.trim().trim_start_matches("./");
    if let Some(abs) = cleaned.strip_prefix('/') {
        abs.to_owned()
    } else if cleaned.starts_with("xl/") {
        cleaned.to_owned()
    } else {
        format!("xl/{cleaned}")
    }
}

fn parse_workbook_meta(xml_str: &str) -> (Vec<(String, Option<String>)>, bool, bool) {
    let mut sheets = Vec::new();
    let mut date_1904 = false;
    let mut truncated = false;
    for ev in xml::tokenize(xml_str) {
        if let Event::Start { name, attrs, .. } = ev {
            if name == "workbookPr" {
                date_1904 = matches!(xml::attr(&attrs, "date1904"), Some("1" | "true" | "TRUE"));
            } else if name == "sheet" {
                if let Some(name_attr) = xml::attr(&attrs, "name") {
                    if sheets.len() >= MAX_SHEETS {
                        truncated = true;
                        break;
                    }
                    let rel_id = xml::attr(&attrs, "r:id").or_else(|| xml::attr(&attrs, "id")).map(str::to_owned);
                    sheets.push((name_attr.to_owned(), rel_id));
                }
            }
        }
    }
    (sheets, date_1904, truncated)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RawCellType {
    Number,
    SharedString,
    InlineString,
    Bool,
    FormulaStr,
    Error,
    IsoDate,
}

fn parse_worksheet(
    name: &str,
    xml_path: &str,
    xml_str: &str,
    shared_strings: &[Arc<String>],
    styles: &StyleTable,
    date_1904: bool,
    budget: &mut Budget,
) -> Result<Sheet, String> {
    let mut rows: Vec<Arc<Vec<Cell>>> = Vec::new();
    let mut merges: Vec<MergeRange> = Vec::new();
    let mut col_widths: Vec<u16> = Vec::new();
    let mut col_count = 0usize;
    let mut truncated = false;

    let mut in_sheet_data = false;
    let mut in_row = false;
    let mut current_row_idx: usize = 0;
    let mut next_row = 0;
    let mut current_row: Vec<Cell> = Vec::new();
    let mut next_col: usize = 0;

    let mut in_cell = false;
    let mut cell_col: usize = 0;
    let mut cell_type = RawCellType::Number;
    let mut cell_style: Option<usize> = None;
    let mut in_v = false;
    let mut in_f = false;
    let mut in_is = false;
    let mut in_t = false;
    let mut cell_val = String::new();
    let mut cell_formula = String::new();

    for ev in xml::tokenize(xml_str) {
        match ev {
            Event::Start { name, attrs, empty } => match name {
                "col" => {
                    if let (Some(min_c), Some(max_c), Some(w)) = (
                        xml::attr(&attrs, "min").and_then(|v| v.parse::<usize>().ok()),
                        xml::attr(&attrs, "max").and_then(|v| v.parse::<usize>().ok()),
                        xml::attr(&attrs, "width").and_then(|v| v.parse::<f32>().ok()),
                    ) {
                        if min_c >= 1 && max_c >= min_c {
                            let px = (w * 7.5 + 12.0).clamp(56.0, 360.0) as u16;
                            let end = max_c.min(MAX_COLS);
                            if col_widths.len() < end {
                                col_widths.resize(end, 0);
                            }
                            for item in &mut col_widths[(min_c - 1).min(end)..end] {
                                *item = px;
                            }
                        }
                    }
                }
                "sheetData" if !empty => in_sheet_data = true,
                "mergeCell" => {
                    if let Some(r) = xml::attr(&attrs, "ref").and_then(parse_cell_range) {
                        let len = merges.len() + 1;
                        budget.grow(&mut merges, len)?;
                        merges.push(r);
                    }
                }
                "row" if in_sheet_data => {
                    let row_num = xml::attr(&attrs, "r")
                        .and_then(|v| v.parse::<usize>().ok())
                        .and_then(|n| n.checked_sub(1))
                        .unwrap_or(next_row);
                    next_row = row_num.saturating_add(1);
                    if empty {
                        continue;
                    }
                    if row_num >= MAX_ROWS {
                        truncated = true;
                        continue;
                    }
                    in_row = true;
                    current_row_idx = row_num;
                    current_row.clear();
                    next_col = 0;
                }
                "c" if in_row => {
                    let col = xml::attr(&attrs, "r").and_then(parse_col_index).unwrap_or(next_col);
                    next_col = col.saturating_add(1);
                    if col >= MAX_COLS {
                        truncated = true;
                    }
                    if empty && col < MAX_COLS {
                        if let Some(style) = xml::attr(&attrs, "s").and_then(|v| v.parse::<usize>().ok()) {
                            if current_row.len() <= col {
                                budget.grow(&mut current_row, col + 1)?;
                                current_row.resize_with(col + 1, Cell::default);
                            }
                            current_row[col].style_idx = Some(style);
                            col_count = col_count.max(col + 1);
                        }
                    }
                    if !empty {
                        in_cell = true;
                        cell_col = col;
                        cell_style = xml::attr(&attrs, "s").and_then(|v| v.parse::<usize>().ok());
                        cell_type = match xml::attr(&attrs, "t") {
                            Some("s") => RawCellType::SharedString,
                            Some("inlineStr") => RawCellType::InlineString,
                            Some("b") => RawCellType::Bool,
                            Some("str") => RawCellType::FormulaStr,
                            Some("e") => RawCellType::Error,
                            Some("d") => RawCellType::IsoDate,
                            _ => RawCellType::Number,
                        };
                        in_v = false;
                        in_f = false;
                        in_is = false;
                        in_t = false;
                        cell_val.clear();
                        cell_formula.clear();
                    }
                }
                "v" if in_cell && !empty => in_v = true,
                "f" if in_cell && !empty => in_f = true,
                "is" if in_cell && !empty => in_is = true,
                "t" if in_cell && in_is && !empty => in_t = true,
                _ => {}
            },
            Event::Text(t) if in_cell => {
                if in_f {
                    cell_formula.push_str(&t);
                } else if (in_v && cell_type != RawCellType::InlineString)
                    || (in_is && in_t && cell_type == RawCellType::InlineString)
                {
                    cell_val.push_str(&t);
                }
            }
            Event::End(name) => match name {
                "sheetData" => in_sheet_data = false,
                "v" => in_v = false,
                "f" => in_f = false,
                "t" => in_t = false,
                "is" => {
                    in_is = false;
                    in_t = false;
                }
                "c" if in_cell => {
                    in_cell = false;
                    in_v = false;
                    in_f = false;
                    in_is = false;
                    in_t = false;
                    if cell_col < MAX_COLS {
                        let formula = (!cell_formula.trim().is_empty()).then(|| std::mem::take(&mut cell_formula));
                        let (raw, display, kind) = match cell_type {
                            RawCellType::SharedString => {
                                let s = cell_val
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|idx| shared_strings.get(idx))
                                    .cloned()
                                    .unwrap_or_else(|| Cell::default().raw);
                                (s.clone(), s, CellKind::Text)
                            }
                            RawCellType::Bool => {
                                let d = match cell_val.trim() {
                                    "1" | "true" | "TRUE" => String::from("TRUE"),
                                    "0" | "false" | "FALSE" => String::from("FALSE"),
                                    other => other.to_owned(),
                                };
                                (Arc::new(std::mem::take(&mut cell_val)), Arc::new(d), CellKind::Bool)
                            }
                            RawCellType::InlineString | RawCellType::FormulaStr => {
                                let s = Arc::new(std::mem::take(&mut cell_val));
                                (s.clone(), s, if formula.is_some() { CellKind::Formula } else { CellKind::Text })
                            }
                            RawCellType::Error => {
                                let s = Arc::new(std::mem::take(&mut cell_val));
                                (s.clone(), s, CellKind::Error)
                            }
                            RawCellType::IsoDate => {
                                let s = Arc::new(std::mem::take(&mut cell_val));
                                (s.clone(), s, CellKind::Date)
                            }
                            RawCellType::Number => {
                                let raw_num = std::mem::take(&mut cell_val);
                                let num_kind = styles.kind_for(cell_style);
                                let (disp, ck) = if raw_num.is_empty() {
                                    if let Some(f) = &formula {
                                        (format!("={f}"), CellKind::Formula)
                                    } else {
                                        (String::new(), CellKind::Empty)
                                    }
                                } else {
                                    format_excel_number(&raw_num, num_kind, date_1904)
                                };
                                let raw_num = Arc::new(raw_num);
                                let disp = if *raw_num == disp { raw_num.clone() } else { Arc::new(disp) };
                                (
                                    raw_num,
                                    disp,
                                    if formula.is_some() && ck == CellKind::Number { CellKind::Formula } else { ck },
                                )
                            }
                        };
                        if !display.is_empty() || formula.is_some() || cell_style.is_some() {
                            if current_row.len() <= cell_col {
                                budget.grow(&mut current_row, cell_col + 1)?;
                                current_row.resize_with(cell_col + 1, Cell::default);
                            }
                            let cell = Cell {
                                raw,
                                display,
                                formula: formula.map(Arc::from),
                                kind,
                                style_idx: cell_style,
                                bold: styles.bold_for(cell_style),
                                align: styles.align_for(cell_style),
                            };
                            budget.cell(&cell, cell_type == RawCellType::SharedString)?;
                            current_row[cell_col] = cell;
                            col_count = col_count.max(cell_col + 1);
                        }
                    }
                    cell_val.clear();
                    cell_formula.clear();
                }
                "row" if in_row => {
                    in_row = false;
                    if !current_row.is_empty() {
                        if rows.len() <= current_row_idx {
                            budget.grow(&mut rows, current_row_idx + 1)?;
                            rows.resize(current_row_idx + 1, Arc::default());
                        }
                        budget.reserve(std::mem::size_of::<Vec<Cell>>() + 2 * std::mem::size_of::<usize>())?;
                        rows[current_row_idx] = Arc::new(std::mem::take(&mut current_row));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    budget.projection(rows.len().saturating_mul(2 * col_count + 1))?;
    Ok(Sheet {
        name: name.to_owned(),
        xml_path: xml_path.to_owned(),
        rows,
        col_count,
        col_widths,
        merges,
        truncated,
        edits: BTreeMap::new(),
        from_archive: true,
    })
}

/// Streams the preserved package to a private temporary file or a bounded in-memory
/// checkpoint. A later member can fail validation, so publish only on success.
pub fn write_workbook_preserving(
    wb: &Workbook,
    original: &[u8],
    out: &mut dyn std::io::Write,
    mut remaining: usize,
) -> Result<(), String> {
    preserve::write(wb, original, |bytes| {
        remaining = remaining.checked_sub(bytes.len()).ok_or("Workbook output exceeds its byte limit")?;
        out.write_all(bytes).map_err(|e| e.to_string())
    })
}

/// Apply edits to the immutable original package. A partial model must never replace the archive.
pub fn encode_workbook_preserving(wb: &Workbook, original_xlsx: Option<&[u8]>) -> Result<Vec<u8>, String> {
    if let Some(original) = original_xlsx {
        let mut out = Vec::new();
        write_workbook_preserving(wb, original, &mut out, zip_io::MAX_TOTAL_DECOMPRESSED)?;
        Ok(out)
    } else if wb.sheets.iter().any(|s| s.from_archive) {
        Err("Cannot preserve this workbook without the original. Restore the original and retry.".into())
    } else {
        encode_workbook_fresh(wb)
    }
}

pub fn encode_workbook_fresh(wb: &Workbook) -> Result<Vec<u8>, String> {
    let sheets =
        if wb.sheets.is_empty() { vec![Sheet::empty("Sheet1", "xl/worksheets/sheet1.xml")] } else { wb.sheets.clone() };

    let mut ct = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
    );
    let mut wb_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    let mut wb_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );

    let mut zip = ZipWriter::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        let n = idx + 1;
        let path = format!("xl/worksheets/sheet{n}.xml");
        ct.push_str(&format!(
            r#"<Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
        wb_xml.push_str(&format!(r#"<sheet name="{}" sheetId="{n}" r:id="rId{n}"/>"#, xml::escape(&sheet.name)));
        wb_rels.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
        let ws = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{}</worksheet>"#,
            build_sheet_data_xml(sheet)
        );
        zip.add_deflated(&path, ws.as_bytes());
    }
    ct.push_str("</Types>");
    wb_xml.push_str("</sheets></workbook>");
    wb_rels.push_str("</Relationships>");

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border/></borders><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellXfs></styleSheet>"#;

    zip.add_deflated("[Content_Types].xml", ct.as_bytes());
    zip.add_deflated("_rels/.rels", root_rels.as_bytes());
    zip.add_deflated("xl/workbook.xml", wb_xml.as_bytes());
    zip.add_deflated("xl/_rels/workbook.xml.rels", wb_rels.as_bytes());
    zip.add_deflated("xl/styles.xml", styles_xml.as_bytes());
    Ok(zip.finish())
}

fn build_sheet_data_xml(sheet: &Sheet) -> String {
    let mut out = String::from("<sheetData>");
    for (r_idx, row) in sheet.rows.iter().enumerate() {
        let has_any = row.iter().any(|c| !c.raw.is_empty() || !c.display.is_empty() || c.formula.is_some());
        if !has_any {
            continue;
        }
        let r_num = r_idx + 1;
        out.push_str(&format!(r#"<row r="{r_num}">"#));
        for (c_idx, cell) in row.iter().enumerate() {
            if cell.raw.is_empty() && cell.display.is_empty() && cell.formula.is_none() {
                continue;
            }
            write_cell(&mut out, r_num, c_idx, cell);
        }
        out.push_str("</row>");
    }
    out.push_str("</sheetData>");
    out
}

fn write_cell(out: &mut String, r_num: usize, c_idx: usize, cell: &Cell) {
    let col_ref = format!("{}{r_num}", col_index_to_letters(c_idx));
    let s_attr = cell.style_idx.map(|s| format!(r#" s="{s}""#)).unwrap_or_default();
    if let Some(formula) = cell.formula.as_deref().filter(|f| !f.trim().is_empty()) {
        out.push_str(&format!(r#"<c r="{col_ref}"{s_attr}><f>{}</f>"#, xml::escape(formula)));
        if cell.raw.parse::<f64>().is_ok_and(f64::is_finite) {
            out.push_str(&format!("<v>{}</v>", xml::escape(&cell.raw)));
        }
        out.push_str("</c>");
    } else {
        match cell.kind {
            CellKind::Number | CellKind::Date => {
                let num_val = if !cell.raw.is_empty() { &cell.raw } else { &cell.display };
                if num_val.parse::<f64>().is_ok_and(f64::is_finite) {
                    out.push_str(&format!(r#"<c r="{col_ref}"{s_attr}><v>{}</v></c>"#, xml::escape(num_val)));
                } else {
                    out.push_str(&format!(
                        r#"<c r="{col_ref}"{s_attr} t="inlineStr"><is><t>{}</t></is></c>"#,
                        xml::escape(&cell.display)
                    ));
                }
            }
            CellKind::Bool => {
                let b = if cell.display.eq_ignore_ascii_case("true") || cell.raw.as_str() == "1" { "1" } else { "0" };
                out.push_str(&format!(r#"<c r="{col_ref}"{s_attr} t="b"><v>{b}</v></c>"#));
            }
            CellKind::Error => {
                out.push_str(&format!(r#"<c r="{col_ref}"{s_attr} t="e"><v>{}</v></c>"#, xml::escape(&cell.display)));
            }
            CellKind::Empty => out.push_str(&format!(r#"<c r="{col_ref}"{s_attr}/>"#)),
            CellKind::Text | CellKind::Formula => {
                out.push_str(&format!(
                    r#"<c r="{col_ref}"{s_attr} t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                    xml::escape(&cell.display)
                ));
            }
        }
    }
}
pub fn col_index_to_letters(mut idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (idx % 26) as u8) as char);
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

fn parse_col_index(cell_ref: &str) -> Option<usize> {
    let mut col: usize = 0;
    let mut saw_letter = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            saw_letter = true;
            let val = (b.to_ascii_uppercase() - b'A') as usize + 1;
            col = col.checked_mul(26)?.checked_add(val)?;
        } else {
            break;
        }
    }
    saw_letter.then(|| col - 1)
}

fn parse_cell_coord(cell_ref: &str) -> Option<(usize, usize)> {
    let col = parse_col_index(cell_ref)?;
    let digits = cell_ref.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let row = digits.parse::<usize>().ok()?.checked_sub(1)?;
    Some((row, col))
}

fn parse_cell_range(range_ref: &str) -> Option<MergeRange> {
    let (a, b) = range_ref.split_once(':')?;
    let (r1, c1) = parse_cell_coord(a.trim())?;
    let (r2, c2) = parse_cell_coord(b.trim())?;
    Some(MergeRange { r1: r1.min(r2), c1: c1.min(c2), r2: r1.max(r2), c2: c1.max(c2) })
}

#[cfg(test)]
mod enhanced_tests {
    use super::*;

    #[test]
    fn formats_thousands_currency_scientific_and_evaluates_formulas() {
        assert_eq!(format_excel_number("12345.6", builtin_num_fmt(4), false).0, "12,345.60");
        assert_eq!(format_excel_number("-9876.5", builtin_num_fmt(5), false).0, "-$9,876.50");
        assert_eq!(format_excel_number("1250", builtin_num_fmt(37), false).0, "1,250");
        assert_eq!(format_excel_number("1500", builtin_num_fmt(11), false).0, "1.50E3");

        let mut s = Sheet::empty("Calc", "xl/worksheets/sheet1.xml");
        s.set_cell(0, 0, "10");
        s.set_cell(1, 0, "20");
        s.set_cell(2, 0, "30");
        s.set_cell(3, 0, "=SUM(A1:A3)");
        s.set_cell(4, 0, "=AVERAGE(A1:A3)");
        s.set_cell(5, 0, "=A4*2");
        assert_eq!(s.cell(3, 0).unwrap().display.as_str(), "60");
        assert_eq!(s.cell(4, 0).unwrap().display.as_str(), "20");
        assert_eq!(s.cell(5, 0).unwrap().display.as_str(), "120");
    }
}
