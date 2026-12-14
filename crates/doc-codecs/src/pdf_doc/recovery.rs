//! Private journal representation. Keep edits editable across crashes, including
//! text that the export font cannot render. The journal authenticates neither
//! documents nor paths, so decode only references to pages of the embedded base.
use super::{decode_pdf_document_limited, parser, PdfDocument, PdfOverlay, PdfPage};
use std::collections::HashMap;

const MAX_PATCH: usize = 30 * 1024 * 1024;
const MAX_SOURCE: usize = 32 * 1024 * 1024;
const MAGIC: &[u8] = b"DPE1";

struct Patch(Vec<u8>);
impl Patch {
    fn num(&mut self, n: usize) -> Option<()> {
        self.0.extend_from_slice(&u32::try_from(n).ok()?.to_le_bytes());
        (self.0.len() <= MAX_PATCH).then_some(())
    }
    fn bytes(&mut self, data: &[u8]) -> Option<()> {
        self.num(data.len())?;
        if data.len() > MAX_PATCH - self.0.len() {
            return None;
        }
        self.0.extend_from_slice(data);
        Some(())
    }
    fn coords(&mut self, values: &[f32]) -> Option<()> {
        for n in values {
            if !n.is_finite() {
                return None;
            }
            self.0.extend_from_slice(&n.to_le_bytes());
        }
        Some(())
    }
}

/// Write this suffix immediately after the untouched source in the same atomic record.
pub fn edits(doc: &PdfDocument, source_len: usize) -> Option<Vec<u8>> {
    if source_len == 0 || source_len > MAX_SOURCE || doc.pages.is_empty() || doc.pages.len() > parser::MAX_OBJECTS {
        return None;
    }
    let mut out = Patch(Vec::new());
    out.num(doc.stamp_media.len())?;
    for asset in &doc.stamp_media {
        out.bytes(asset.id.as_bytes())?;
        out.bytes(asset.mime.as_bytes())?;
        out.bytes(&asset.bytes)?;
    }
    out.num(doc.pages.len())?;
    let mut left = parser::MAX_OBJECTS;
    for page in &doc.pages {
        if page.orig_obj_id == Some(0) {
            return None;
        }
        out.num(page.orig_obj_id.unwrap_or(0) as usize)?;
        if page.orig_obj_id.is_none() {
            out.coords(&page.media_box)?;
        }
        out.num(page.rotation.rem_euclid(360) as usize)?;
        out.num(page.form_fields.len())?;
        for field in &page.form_fields {
            out.bytes(field.value.as_bytes())?;
            out.0.push(u8::from(field.checked));
        }
        left = left.checked_sub(page.overlays.len())?;
        out.num(page.overlays.len())?;
        for ov in &page.overlays {
            match ov {
                PdfOverlay::TextNote { x, y, font_size, color, text } => {
                    out.0.push(0);
                    out.coords(&[*x, *y, *font_size])?;
                    out.0.extend_from_slice(color);
                    out.bytes(text.as_bytes())?;
                }
                PdfOverlay::Highlight { rect, color } => {
                    out.0.push(1);
                    out.coords(rect)?;
                    out.0.extend_from_slice(color);
                }
                PdfOverlay::StickyNote { x, y, title, text } => {
                    out.0.push(2);
                    out.coords(&[*x, *y])?;
                    out.bytes(title.as_bytes())?;
                    out.bytes(text.as_bytes())?;
                }
                PdfOverlay::ImageStamp { rect, media_id } => {
                    out.0.push(3);
                    out.coords(rect)?;
                    out.bytes(media_id.as_bytes())?;
                }
            }
        }
    }
    out.num(source_len)?;
    out.0.extend_from_slice(MAGIC);
    Some(out.0)
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*bytes)
    }
    fn num(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.take()?) as usize)
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.num()?;
        self.0.split_off(..n)
    }
    fn text(&mut self, left: &mut usize) -> Option<String> {
        let bytes = self.bytes()?;
        *left = left.checked_sub(bytes.len())?;
        Some(std::str::from_utf8(bytes).ok()?.to_owned())
    }
    fn coords<const N: usize>(&mut self) -> Option<[f32; N]> {
        let mut arr = [0.; N];
        for x in &mut arr {
            *x = f32::from_le_bytes(self.take()?);
            if !x.is_finite() {
                return None;
            }
        }
        Some(arr)
    }
    fn overlay(&mut self, left: &mut usize) -> Option<PdfOverlay> {
        Some(match self.take::<1>()?[0] {
            0 => {
                let [x, y, font_size] = self.coords()?;
                PdfOverlay::TextNote { x, y, font_size, color: self.take()?, text: self.text(left)? }
            }
            1 => PdfOverlay::Highlight { rect: self.coords()?, color: self.take()? },
            2 => {
                let [x, y] = self.coords()?;
                PdfOverlay::StickyNote { x, y, title: self.text(left)?, text: self.text(left)? }
            }
            3 => PdfOverlay::ImageStamp { rect: self.coords()?, media_id: self.text(left)? },
            _ => return None,
        })
    }
}

/// Returns the live model and trims the record back to its exact original PDF
/// so repeated saves and undo always use the same original object offsets.
/// The limit covers the retained source and model together.
pub fn restore(record: &mut Vec<u8>, limit: usize) -> Option<PdfDocument> {
    let (body, len) =
        record.strip_suffix(MAGIC)?.split_last_chunk::<4>().map(|(a, b)| (a, u32::from_le_bytes(*b) as usize))?;
    let (base, patch) = body.split_at_checked(len)?;
    if len > MAX_SOURCE || patch.len() > MAX_PATCH {
        return None;
    }
    let mut r = Reader(patch);
    let limit = limit.checked_sub(len)?;
    let mut doc = decode_pdf_document_limited(base, limit).ok()?;
    let mut left = limit.checked_sub(doc.memory_bytes())?;
    let media = r.num()?;
    if media > super::MAX_MEDIA_ASSETS || media > r.0.len() / 12 {
        return None;
    }
    left = left.checked_sub(media * size_of::<super::MediaAsset>())?;
    for _ in 0..media {
        let id = r.text(&mut left)?;
        let mime = r.text(&mut left)?;
        let bytes = r.bytes()?;
        if bytes.len() > super::MAX_SINGLE_MEDIA_BYTES {
            return None;
        }
        left = left.checked_sub(bytes.len())?;
        doc.add_stamp_media(id, mime, bytes.to_vec()).ok()?;
    }
    let count = r.num()?;
    // Four u32s (object, rotation, field and annotation counts) per page.
    if count == 0 || count > parser::MAX_OBJECTS || count > r.0.len() / 16 {
        return None;
    }
    left = left.checked_add(doc.pages.capacity() * size_of::<PdfPage>())?.checked_sub(count * size_of::<PdfPage>())?;
    let mut originals = HashMap::new();
    for page in std::mem::take(&mut doc.pages) {
        // Empty page trees decode with one synthetic blank page. A blank
        // page is reconstructed from the patch rather than by object ID.
        let Some(id) = page.orig_obj_id else { continue };
        if originals.insert(id, page).is_some() {
            return None;
        }
    }
    let mut remaining = parser::MAX_OBJECTS;
    doc.pages.try_reserve_exact(count).ok()?;
    for _ in 0..count {
        let id = r.num()? as u32;
        let mut page = if id == 0 {
            let [x, y, w, h] = r.coords()?;
            if x != 0. || y != 0. || w <= 0. || h <= 0. || w > 1e6 || h > 1e6 {
                return None;
            }
            PdfPage::blank(w, h)
        } else {
            originals.remove(&id)?
        };
        page.rotation = i32::try_from(r.num()?).ok()?;
        if !(0..360).contains(&page.rotation) || r.num()? != page.form_fields.len() {
            return None;
        }
        for field in &mut page.form_fields {
            left = left.checked_add(field.value.capacity())?;
            field.value = r.text(&mut left)?;
            field.checked = match r.take::<1>()?[0] {
                0 => false,
                1 => true,
                _ => return None,
            };
        }
        let annotations = r.num()?;
        remaining = remaining.checked_sub(annotations)?;
        left = left.checked_sub(annotations * size_of::<PdfOverlay>())?;
        // The smallest tag is a sticky note with empty title and text.
        if annotations > r.0.len() / 17 {
            return None;
        }
        page.overlays.try_reserve_exact(annotations).ok()?;
        for _ in 0..annotations {
            page.overlays.push(r.overlay(&mut left)?);
        }
        doc.pages.push(page);
    }
    if !r.0.is_empty() || doc.memory_bytes() > limit {
        return None;
    }
    doc.pages_modified = true;
    record.truncate(len);
    record.shrink_to_fit();
    Some(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_page_tree_restores_the_editable_blank_page() {
        let mut bytes = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\ntrailer << /Root 1 0 R >>\n%%EOF".to_vec();
        let mut doc = super::super::decode_pdf_document(&bytes).unwrap();
        assert_eq!(doc.pages[0].orig_obj_id, None);
        doc.pages[0].rotation = 90;
        bytes.extend(edits(&doc, bytes.len()).unwrap());
        let restored = restore(&mut bytes, 4 << 20).unwrap();
        assert_eq!(restored.pages.len(), 1);
        assert_eq!(restored.pages[0].rotation, 90);
        doc.pages[0].orig_obj_id = Some(0);
        assert!(edits(&doc, bytes.len()).is_none());
    }

    #[test]
    fn editable_recovery_keeps_unicode_page_order_and_stamps_separate_from_the_base() {
        let base = crate::pdf_writer::encode("Original").unwrap();
        let mut d = super::super::decode_pdf_document(&base).unwrap();
        d.pages[0].overlays.push(PdfOverlay::TextNote {
            x: 70.,
            y: 140.,
            font_size: 14.,
            color: [0, 1, 2],
            text: "Tiranë · 東京".into(),
        });
        d.pages[0].rotation = 90;
        d.pages.insert(0, PdfPage::blank(400., 600.));
        d.pages[0].overlays.push(PdfOverlay::StickyNote { x: 1., y: 2., title: "Edit".into(), text: "Çfarë".into() });
        d.add_stamp_media("id".into(), "image/png".into(), vec![42; 32]).unwrap();
        d.pages[0].overlays.push(PdfOverlay::ImageStamp { rect: [0., 0., 10., 10.], media_id: "id".into() });
        let patch = edits(&d, base.len()).unwrap();
        let mut record = base.clone();
        record.extend_from_slice(&patch);
        assert!(restore(&mut record, 1).is_none());
        let mut truncated = record.clone();
        truncated.remove(base.len() + 5);
        assert!(restore(&mut truncated, usize::MAX).is_none());
        let restored = restore(&mut record, 1024 * 1024).unwrap();
        assert_eq!(restored.pages, d.pages);
        assert_eq!(restored.stamp_media, d.stamp_media);
        assert_eq!(record, base);
        assert!(crate::pdf_incremental::incremental_update(&restored, &base).is_err());
    }
}
