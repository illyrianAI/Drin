//! Overlay edited cells on the original worksheet. Unseen rows, styles, names, formulas
//! and unrecognised XML stay in the original byte stream, including in truncated sheets.
use super::{parse_cell_coord, write_cell, xml, zip_io, Event, Sheet, Workbook, ZipReader, ZipWriter};
use std::{collections::HashSet, ops::Range};
mod append;
mod calculation;

const INVALID: &str = "Cannot safely patch this worksheet. The original file has been preserved.";
const LIMIT: &str = "The updated workbook exceeds the archive size limit.";

fn check_size(total: &mut usize, len: usize) -> Result<(), String> {
    *total = total.saturating_add(len);
    if len > zip_io::MAX_ENTRY_BYTES || *total > zip_io::MAX_TOTAL_DECOMPRESSED {
        return Err(LIMIT.into());
    }
    Ok(())
}

pub(super) fn write(
    wb: &Workbook,
    original: &[u8],
    mut emit: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = ZipReader::parse(original)?;
    // Malformed entries can reference overlapping compressed slices. Never
    // expand those aliases into an unbounded new archive on raw passthrough.
    if reader
        .entries()
        .iter()
        .try_fold(original.len(), |remaining, entry| remaining.checked_sub(entry.compressed.len()))
        .is_none()
    {
        return Err(INVALID.into());
    }
    let mut names = HashSet::new();
    if !reader.entry_names().all(|name| names.insert(name)) {
        return Err(INVALID.into());
    }
    let mut edited = std::collections::HashMap::new();
    let mut paths = HashSet::new();
    for sheet in wb.sheets.iter().filter(|sheet| sheet.from_archive) {
        if !paths.insert(&sheet.xml_path) {
            return Err(INVALID.into());
        }
        if !sheet.edits.is_empty() {
            if !names.contains(sheet.xml_path.as_str()) || !sheet.xml_path.starts_with("xl/worksheets/") {
                return Err(INVALID.into());
            }
            edited.insert(sheet.xml_path.as_str(), sheet);
        }
    }
    let mut extra = append::prepare(&mut reader, wb)?;
    if edited.is_empty() && extra.is_empty() {
        return emit(original);
    }

    let has_chain = reader.entry_names().any(|name| name == calculation::CHAIN);

    // Consume one modified worksheet at a time. Pass through compressed members directly.
    let mut writer = ZipWriter::new();
    let mut total = 0;
    for entry in reader.entries().to_vec() {
        let name = entry.name.as_str();
        if name == calculation::CHAIN {
            continue;
        }
        if let Some(sheet) = edited.get(name) {
            let raw = reader.read_entry(name)?.ok_or(INVALID)?;
            let patched = patch(std::str::from_utf8(&raw).map_err(|_| INVALID)?, sheet)?;
            check_size(&mut total, patched.len())?;
            writer.stream_deflated(name, patched.as_bytes(), &mut emit)?;
        } else if let Some(content) = calculation::update(&mut reader, name, has_chain, extra.remove(name))? {
            check_size(&mut total, content.len())?;
            writer.stream_deflated(name, content.as_bytes(), &mut emit)?;
        } else {
            if entry.compressed.len() > zip_io::MAX_ENTRY_BYTES {
                return Err(LIMIT.into());
            }
            check_size(&mut total, entry.uncompressed_size as usize)?;
            writer.stream_member(&entry, &mut emit)?;
        }
    }
    if reader.entries().len() - usize::from(has_chain) + extra.len() > zip_io::MAX_ENTRIES {
        return Err(LIMIT.into());
    }
    for (name, content) in extra {
        check_size(&mut total, content.len())?;
        writer.stream_deflated(&name, content.as_bytes(), &mut emit)?;
    }
    emit(&writer.finish())
}

// Token names borrow from the source. Locate the matching tag only, without ever
// searching for a user-controlled cell reference in text, comments or CDATA.
fn tag_span(text: &str, name: &str) -> Result<Range<usize>, String> {
    let at = (name.as_ptr() as usize).checked_sub(text.as_ptr() as usize).ok_or(INVALID)?;
    let start = text.get(..at).and_then(|s| s.rfind('<')).ok_or(INVALID)?;
    let end = xml::find_tag_close(text.get(at..).ok_or(INVALID)?).ok_or(INVALID)?;
    Ok(start..at + end + 1)
}

// Attribute keys borrow the original source. Anchor to the particular parsed key
// instead of searching for its decoded value in a GUID, comment or another attribute.
fn attribute_value(
    source: &str,
    tag: Range<usize>,
    attrs: &[(&str, String)],
    key: &str,
) -> Result<Option<Range<usize>>, String> {
    let mut matches = attrs.iter().filter(|(name, _)| *name == key);
    let Some(&(name, _)) = matches.next() else { return Ok(None) };
    let at = (name.as_ptr() as usize).checked_sub(source.as_ptr() as usize).ok_or(INVALID)?;
    if !tag.contains(&at) || matches.next().is_some() {
        return Err(INVALID.into());
    }
    let quoted = source
        .get(at + name.len()..tag.end)
        .ok_or(INVALID)?
        .trim_start()
        .strip_prefix('=')
        .ok_or(INVALID)?
        .trim_start();
    let quote = quoted.chars().next().filter(|&q| q == '\'' || q == '"').ok_or(INVALID)?;
    let start = tag.end - quoted.len() + 1;
    let len = quoted[1..].find(quote).ok_or(INVALID)?;
    Ok(Some(start..start + len))
}

struct Patch<'a> {
    source: &'a str,
    out: String,
    cursor: usize,
    sheet: &'a Sheet,
    pending: std::iter::Peekable<std::collections::btree_map::Iter<'a, usize, u128>>,
}

impl Patch<'_> {
    fn copy_to(&mut self, end: usize) -> Result<(), String> {
        self.out.push_str(self.source.get(self.cursor..end).ok_or(INVALID)?);
        self.cursor = end;
        if self.out.len() > zip_io::MAX_ENTRY_BYTES {
            return Err(LIMIT.into());
        }
        Ok(())
    }

    fn extend_dimension(&mut self, value: Range<usize>, reference: &str) -> Result<(), String> {
        let (first, last) = reference.split_once(':').unwrap_or((reference, reference));
        let (Some((mut top, mut left)), Some((mut bottom, mut right))) =
            (parse_cell_coord(first), parse_cell_coord(last))
        else {
            return Err(INVALID.into());
        };
        let mut changed = false;
        for (&row, &mask) in &self.sheet.edits {
            let low = mask.trailing_zeros() as usize;
            let high = 127usize.saturating_sub(mask.leading_zeros() as usize);
            if row < top || row > bottom || low < left || high > right {
                changed = true;
                top = top.min(row);
                bottom = bottom.max(row);
                left = left.min(low);
                right = right.max(high);
            }
        }
        if changed {
            self.copy_to(value.start)?;
            self.out.push_str(&format!(
                "{}{}:{}{}",
                super::col_index_to_letters(left),
                top + 1,
                super::col_index_to_letters(right),
                bottom + 1
            ));
            self.cursor = value.end;
        }
        Ok(())
    }

    fn open_empty(&mut self, span: Range<usize>) -> Result<(), String> {
        let tag = self.source.get(span.clone()).ok_or(INVALID)?;
        let opening = tag.strip_suffix("/>").ok_or(INVALID)?;
        self.copy_to(span.start + opening.len())?;
        self.out.push('>');
        self.cursor = span.end;
        Ok(())
    }

    fn emit_cells(&mut self, pos: usize, row: usize, mask: &mut u128, before: usize) -> Result<(), String> {
        while *mask != 0 {
            let col = mask.trailing_zeros() as usize;
            if col >= before {
                break;
            }
            self.copy_to(pos)?;
            write_cell(&mut self.out, row + 1, col, self.sheet.cell(row, col).ok_or(INVALID)?);
            *mask &= *mask - 1;
        }
        Ok(())
    }

    fn emit_rows(&mut self, pos: usize, before: usize) -> Result<(), String> {
        while let Some((&row, &columns)) = self.pending.next_if(|(&r, _)| r < before) {
            self.copy_to(pos)?;
            self.out.push_str(&format!(r#"<row r="{}">"#, row + 1));
            let mut mask = columns;
            self.emit_cells(pos, row, &mut mask, usize::MAX)?;
            self.out.push_str("</row>");
        }
        Ok(())
    }
}

fn patch(source: &str, sheet: &Sheet) -> Result<String, String> {
    let mut p = Patch {
        source,
        out: String::with_capacity(source.len()),
        cursor: 0,
        sheet,
        pending: sheet.edits.iter().peekable(),
    };
    let mut inside = false;
    let mut complete = false;
    let mut current = None;
    let mut replacing = false;
    let mut next_row = 0;
    let mut next_col = 0;
    let mut mask = 0u128;
    for event in xml::tokenize(source) {
        match event {
            Event::Start { name: name @ "dimension", attrs, .. } if !inside && !complete => {
                if let Some(reference) = xml::attr(&attrs, "ref") {
                    let value = attribute_value(source, tag_span(source, name)?, &attrs, "ref")?.ok_or(INVALID)?;
                    p.extend_dimension(value, reference)?;
                }
            }
            Event::Start { name: name @ "sheetData", empty, .. } => {
                if inside || complete {
                    return Err(INVALID.into());
                }
                if empty {
                    let span = tag_span(source, name)?;
                    p.open_empty(span)?;
                    p.emit_rows(p.cursor, usize::MAX)?;
                    p.out.push_str("</sheetData>");
                    complete = true;
                } else {
                    inside = true;
                }
            }
            Event::Start { name: name @ "row", attrs, empty } if inside => {
                if current.is_some() {
                    return Err(INVALID.into());
                }
                let row = match xml::attr(&attrs, "r") {
                    Some(n) => n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).ok_or(INVALID)?,
                    None => next_row,
                };
                if row < next_row {
                    return Err(INVALID.into());
                }
                next_row = row.saturating_add(1);
                next_col = 0;
                let span = tag_span(source, name)?;
                p.emit_rows(span.start, row)?;
                mask = p.pending.next_if(|(&r, _)| r == row).map_or(0, |(_, m)| *m);
                if !empty {
                    current = Some(row);
                } else if mask != 0 {
                    p.open_empty(span)?;
                    p.emit_cells(p.cursor, row, &mut mask, usize::MAX)?;
                    p.out.push_str("</row>");
                }
            }
            Event::Start { name: name @ "c", attrs, empty } if current.is_some() => {
                if replacing {
                    return Err(INVALID.into());
                }
                let row = current.ok_or(INVALID)?;
                let col = match xml::attr(&attrs, "r") {
                    Some(r) => parse_cell_coord(r).filter(|(i, _)| *i == row).ok_or(INVALID)?.1,
                    None => next_col,
                };
                if col < next_col {
                    return Err(INVALID.into());
                }
                next_col = col.saturating_add(1);
                if mask == 0 {
                    continue;
                }
                let span = tag_span(source, name)?;
                p.emit_cells(span.start, row, &mut mask, col)?;
                if mask.trailing_zeros() as usize == col && mask != 0 {
                    p.emit_cells(span.start, row, &mut mask, next_col)?;
                    if empty {
                        p.cursor = span.end;
                    } else {
                        replacing = true;
                    }
                }
            }
            Event::Start { name: "f", attrs, .. } if replacing => {
                if matches!(xml::attr(&attrs, "t"), Some("shared" | "array" | "dataTable")) {
                    return Err(
                        "Editing part of a shared or array formula is unsupported. The original file is unchanged."
                            .into(),
                    );
                }
            }
            Event::End(name @ "c") if replacing => {
                p.cursor = tag_span(source, name)?.end;
                replacing = false;
            }
            Event::End(name @ "row") if inside => {
                if replacing {
                    return Err(INVALID.into());
                }
                let row = current.take().ok_or(INVALID)?;
                if mask != 0 {
                    p.emit_cells(tag_span(source, name)?.start, row, &mut mask, usize::MAX)?;
                }
            }
            Event::End(name @ "sheetData") if inside => {
                if current.is_some() {
                    return Err(INVALID.into());
                }
                p.emit_rows(tag_span(source, name)?.start, usize::MAX)?;
                inside = false;
                complete = true;
            }
            _ => {}
        }
    }
    if !complete || p.pending.next().is_some() {
        return Err(INVALID.into());
    }
    p.copy_to(source.len())?;
    Ok(p.out)
}
