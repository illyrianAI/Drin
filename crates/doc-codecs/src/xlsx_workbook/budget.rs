//! Decoding has a second expansion stage after ZIP inflation. Sparse cells, formatting,
//! and especially repeated shared strings can dwarf the bytes in worksheet XML.
use super::{Cell, MergeRange, Sheet, Workbook};
use std::{collections::HashSet, mem::size_of, sync::Arc};

pub(super) const MAX_MODEL: usize = 96 * 1024 * 1024;
const MAX_EXPORT: usize = 64 * 1024 * 1024;
const ARC_HEADER: usize = 2 * size_of::<usize>();
const ERROR: &str = "Workbook exceeds the safe decoded size. Split it into smaller sheets.";

pub(super) struct Budget {
    model: usize,
    export: usize,
}

impl Budget {
    pub(super) fn limited(limit: usize) -> Self {
        Self { model: limit.min(MAX_MODEL), export: MAX_EXPORT }
    }
    pub(super) fn reserve(&mut self, bytes: usize) -> Result<(), String> {
        self.model = self.model.checked_sub(bytes).ok_or(ERROR)?;
        Ok(())
    }

    pub(super) fn projection(&mut self, bytes: usize) -> Result<(), String> {
        // Markdown and CSV can escape a character once. Validate before any conversion.
        self.export = self.export.checked_sub(bytes.saturating_mul(2)).ok_or(ERROR)?;
        Ok(())
    }

    pub(super) fn cell(&mut self, cell: &Cell, shared: bool) -> Result<(), String> {
        if !shared {
            self.reserve(text_bytes(&cell.raw))?;
            if !Arc::ptr_eq(&cell.display, &cell.raw) {
                self.reserve(text_bytes(&cell.display))?;
            }
        }
        if let Some(f) = &cell.formula {
            self.reserve(f.len() + ARC_HEADER)?;
        }
        self.projection(cell.display.len())
    }

    pub(super) fn grow<T>(&mut self, items: &mut Vec<T>, count: usize) -> Result<(), String> {
        if count > items.capacity() {
            let capacity = count.max(items.capacity().saturating_mul(2)).max(1);
            self.reserve((capacity - items.capacity()).saturating_mul(size_of::<T>()))?;
            items.try_reserve_exact(capacity - items.len()).map_err(|_| ERROR)?;
        }
        Ok(())
    }
}

fn text_bytes(text: &String) -> usize {
    text.capacity() + size_of::<String>() + ARC_HEADER
}

fn unique<T: ?Sized>(seen: &mut HashSet<usize>, data: &Arc<T>) -> bool {
    seen.insert(Arc::as_ptr(data) as *const () as usize)
}

impl Workbook {
    /// Count shared strings, media and unchanged rows only once across this model and its undo history.
    pub fn memory_bytes_with(&self, seen: &mut HashSet<usize>) -> usize {
        let mut bytes = self.sheets.capacity() * size_of::<Sheet>()
            + self.media.capacity() * size_of::<super::MediaAsset>()
            + self.warnings.capacity() * size_of::<String>()
            + self.warnings.iter().map(String::capacity).sum::<usize>();
        for m in &self.media {
            bytes += m.id.capacity() + m.mime.capacity();
            if unique(seen, &m.bytes) {
                bytes += ARC_HEADER + size_of::<Vec<u8>>() + m.bytes.capacity();
            }
        }
        for s in &self.sheets {
            bytes += s.name.capacity()
                + s.xml_path.capacity()
                + s.merges.capacity() * size_of::<MergeRange>()
                + s.rows.capacity() * size_of::<Arc<Vec<Cell>>>()
                + s.edits.len() * size_of::<(usize, u128)>() * 2;
            for row in &s.rows {
                if !unique(seen, row) {
                    continue;
                }
                bytes += ARC_HEADER + size_of::<Vec<Cell>>() + row.capacity() * size_of::<Cell>();
                for cell in row.iter() {
                    if unique(seen, &cell.raw) {
                        bytes += text_bytes(&cell.raw);
                    }
                    if !Arc::ptr_eq(&cell.display, &cell.raw) && unique(seen, &cell.display) {
                        bytes += text_bytes(&cell.display);
                    }
                    if let Some(f) = cell.formula.as_ref().filter(|f| unique(seen, f)) {
                        bytes += ARC_HEADER + f.len();
                    }
                }
            }
        }
        bytes
    }
}
