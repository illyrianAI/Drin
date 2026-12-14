//! Non-destructive PDF Incremental Update saver (ISO 32000 §7.5.6).
//!
//! Appends only newly added or modified objects (overlays, sticky-note annotations, image stamps,
//! form field values, page rotations, and updated `/Pages` `/Kids` tree) along with a chained
//! `xref` and `/Prev` trailer onto the original PDF bytes, preserving 100% of original pages,
//! fonts, images, and vector streams untouched.

use super::{
    pdf_doc::{PdfDocument, PdfOverlay, PdfPage},
    pdf_parser::{self as parser, PdfObj},
};
use std::collections::{BTreeMap, HashMap};
mod dictionary;
mod xref;
use dictionary::{append_refs, merge_subdict_entries, reparent, replace_or_insert_key, replace_raw, value};
use xref::Changes;

/// Produce a full, preserving PDF for callers that require a contiguous buffer.
pub fn save_pdf_preserving(doc: &PdfDocument, original_pdf: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let orig = original_pdf.ok_or("Cannot save PDF without its original content.")?;
    let delta = incremental_update(doc, orig)?;
    let mut full = Vec::with_capacity(orig.len().saturating_add(delta.len()));
    full.extend_from_slice(orig);
    full.extend_from_slice(&delta);
    Ok(full)
}

/// Bytes to stream after the immutable original in the checked temporary file.
/// Never append to the live user file. Object offsets are absolute in the result.
pub fn incremental_update(doc: &PdfDocument, orig: &[u8]) -> Result<Vec<u8>, String> {
    let mut updated_objs = Changes::default();
    let parsed = parser::parse_with_xref(orig, &mut updated_objs.source)?;
    if parsed.root_ref != doc.root_ref
        || parsed.startxref_offset != doc.startxref_offset
        || parsed.max_obj_num != doc.max_obj_num
        || doc.pages.iter().filter_map(|p| p.orig_obj_id).any(|pid| !parsed.objects.contains_key(&pid))
    {
        return Err("The original PDF no longer matches this document.".to_owned());
    }

    let has_overlays = doc.pages.iter().any(|p| !p.overlays.is_empty());
    let has_forms = doc.pages.iter().any(|p| !p.form_fields.is_empty());
    if !doc.pages_modified && !has_overlays && !has_forms {
        return Ok(Vec::new());
    }
    if parsed.encrypted {
        return Err("Cannot save edits into an encrypted PDF. Export a copy instead.".to_owned());
    }

    let Some(root_ref) = parsed.root_ref else {
        return Err("Cannot preserve this PDF structure. Keep the original and export a copy.".to_owned());
    };
    let Some(pages_root_id) = parsed.objects.get(&root_ref).and_then(|c| parser::dict_ref(&c.dict, b"/Pages")) else {
        return Err("Cannot preserve this PDF structure. Keep the original and export a copy.".to_owned());
    };
    let Some(prev_xref) = parsed.startxref_offset else {
        return Err("Cannot preserve this PDF structure. Keep the original and export a copy.".to_owned());
    };

    let mut out = Vec::new();
    if !orig.ends_with(b"\n") {
        out.push(b'\n');
    }

    let declared =
        updated_objs.source.size.ok_or("Missing or invalid PDF cross-reference data. The original is unchanged.")?;
    let mut next_id = declared.max(parsed.max_obj_num.checked_add(1).ok_or("PDF object ID limit exceeded")?);
    let first_new_id = next_id;
    let parent_ref = updated_objs.source.reference(pages_root_id);

    // Allocate shared Helvetica font object if any text overlay exists.
    let needs_font = doc.pages.iter().any(|p| p.overlays.iter().any(|ov| matches!(ov, PdfOverlay::TextNote { .. })));
    let font_id = if needs_font {
        let id = next_id;
        next_id = next_id.checked_add(1).ok_or("PDF object ID limit exceeded")?;
        emit_obj(
            &mut out,
            &mut updated_objs,
            id,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        );
        Some(id)
    } else {
        None
    };

    // Embed JPEG image stamps as Image XObjects using /DCTDecode.
    let mut stamp_xobjs: HashMap<String, (u32, String)> = HashMap::new();
    for asset in &doc.stamp_media {
        if asset.mime == "image/jpeg" {
            if let Some((w, h)) = super::pdf_writer::probe_jpeg_dims(&asset.bytes) {
                let id = next_id;
                next_id = next_id.checked_add(1).ok_or("PDF object ID limit exceeded")?;
                let xname = format!("DrinIm{id}");
                let mut body = format!(
                    "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                    asset.bytes.len()
                )
                .into_bytes();
                body.extend_from_slice(&asset.bytes);
                body.extend_from_slice(b"\nendstream");
                emit_obj(&mut out, &mut updated_objs, id, &body);
                stamp_xobjs.insert(asset.id.clone(), (id, xname));
            }
        }
    }

    // Track final page object IDs in the new order.
    let mut final_page_ids: Vec<u32> = Vec::with_capacity(doc.pages.len());
    let orig_order = &parsed.page_order;
    let page_tree_changed = doc.pages.len() != orig_order.len()
        || doc.pages.iter().zip(orig_order).any(|(page, &pid)| page.orig_obj_id != Some(pid));

    for page in &doc.pages {
        if out.len() > 32 * 1024 * 1024 {
            return Err("PDF update exceeds the size limit.".into());
        }
        for edit in &page.overlays {
            match edit {
                PdfOverlay::TextNote{text,..} if text.chars().any(|c| !c.is_ascii_graphic() && c!=' ' && super::pdf_writer::char_to_winansi(c).is_none()) =>
                    return Err("A text overlay cannot be displayed by the PDF font. Keep it as a sticky note to preserve all characters.".into()),
                PdfOverlay::ImageStamp{media_id,..} if !stamp_xobjs.contains_key(media_id) =>
                    return Err("This image stamp cannot be embedded. The original PDF is unchanged.".into()),
                _=>{}
            }
        }
        // Emit annotations on both original pages and inserted pages.
        let mut new_annot_ids = Vec::new();
        for ov in &page.overlays {
            if let PdfOverlay::StickyNote { x, y, title, text } = ov {
                let aid = next_id;
                next_id = next_id.checked_add(1).ok_or("PDF object ID limit exceeded")?;
                let esc_title = text_string(title);
                let esc_text = text_string(text);
                let body = format!(
                        "<< /Type /Annot /Subtype /Text /Rect [{:.1} {:.1} {:.1} {:.1}] /T {esc_title} /Contents {esc_text} /Name /Comment /C [1.0 0.85 0.2] >>",
                        x,
                        y,
                        x + 20.0,
                        y + 20.0
                    );
                emit_obj(&mut out, &mut updated_objs, aid, body.as_bytes());
                new_annot_ids.push(aid);
            }
        }

        if let Some(orig_pid) = page.orig_obj_id {
            final_page_ids.push(orig_pid);
            let orig_obj = parsed.objects.get(&orig_pid);
            let orig_rot =
                orig_obj.map_or(0, |o| super::pdf_doc::find_inherited_rotate(&o.dict, &parsed.objects)).rem_euclid(360);
            let rot_changed = page.rotation.rem_euclid(360) != orig_rot;

            let overlay_stream = build_overlay_stream(page, &stamp_xobjs, font_id);
            let overlay_stream_id = if !overlay_stream.is_empty() {
                let sid = next_id;
                next_id = next_id.checked_add(1).ok_or("PDF object ID limit exceeded")?;
                let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&overlay_stream, 6);
                let mut body =
                    format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", compressed.len()).into_bytes();
                body.extend_from_slice(&compressed);
                body.extend_from_slice(b"\nendstream");
                emit_obj(&mut out, &mut updated_objs, sid, &body);
                Some(sid)
            } else {
                None
            };

            // Update modified form fields on this page.
            for field in &page.form_fields {
                if let Some(fid) = field.obj_id {
                    if let Some(fobj) = parsed.objects.get(&fid) {
                        let Some(patched) = patch_form_field_dict(&fobj.dict, &parsed.objects, field)? else {
                            continue;
                        };
                        emit_obj(&mut out, &mut updated_objs, fid, &patched);
                    }
                }
            }

            if rot_changed || overlay_stream_id.is_some() || !new_annot_ids.is_empty() {
                if let Some(orig_page_obj) = orig_obj {
                    let patched_page = patch_page_dict(
                        orig_page_obj,
                        &parsed.objects,
                        pages_root_id,
                        page.rotation.rem_euclid(360),
                        overlay_stream_id,
                        font_id,
                        &stamp_xobjs,
                        &new_annot_ids,
                        page_tree_changed,
                        &updated_objs.source,
                    )?;
                    emit_obj(&mut out, &mut updated_objs, orig_pid, &patched_page);
                }
            }
        } else {
            // Brand-new blank page inserted by the user.
            let pid = next_id;
            next_id = next_id.checked_add(1).ok_or("PDF object ID limit exceeded")?;
            let overlay_stream = build_overlay_stream(page, &stamp_xobjs, font_id);
            let content_part = if !overlay_stream.is_empty() {
                let sid = next_id;
                next_id = next_id.checked_add(1).ok_or("PDF object ID limit exceeded")?;
                let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&overlay_stream, 6);
                let mut sbody =
                    format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", compressed.len()).into_bytes();
                sbody.extend_from_slice(&compressed);
                sbody.extend_from_slice(b"\nendstream");
                emit_obj(&mut out, &mut updated_objs, sid, &sbody);
                format!("/Contents {sid} 0 R ")
            } else {
                String::new()
            };
            let res_part = build_extra_resources_dict(font_id, &stamp_xobjs);
            let annotations = if new_annot_ids.is_empty() {
                String::new()
            } else {
                let refs = new_annot_ids.iter().map(|id| format!("{id} 0 R")).collect::<Vec<_>>();
                format!("/Annots [{}] ", refs.join(" "))
            };
            let [x0, y0, x1, y1] = page.media_box;
            let page_dict = format!(
                "<< /Type /Page /Parent {parent_ref} /MediaBox [{x0:.1} {y0:.1} {x1:.1} {y1:.1}] /Rotate {} /Resources {res_part} {annotations}{content_part}>>",
                page.rotation.rem_euclid(360)
            );
            emit_obj(&mut out, &mut updated_objs, pid, page_dict.as_bytes());
            final_page_ids.push(pid);
        }
    }

    if page_tree_changed {
        // Ensure every surviving page points its `/Parent` at `pages_root_id` if nested trees were flattened.
        for &pid in &final_page_ids {
            if !updated_objs.offsets.contains_key(&pid) {
                if let Some(pobj) = parsed.objects.get(&pid) {
                    if parser::dict_ref(&pobj.dict, b"/Parent") != Some(pages_root_id) {
                        let patched = reparent(&pobj.dict, &parsed.objects, pages_root_id, &updated_objs.source)?;
                        if out.len().saturating_add(patched.len()) > 32 * 1024 * 1024 {
                            return Err("PDF update exceeds the size limit.".into());
                        }
                        emit_obj(&mut out, &mut updated_objs, pid, &patched);
                    }
                }
            }
        }
        let kids: Vec<String> = final_page_ids.iter().map(|&id| updated_objs.source.reference(id)).collect();
        let root = parsed.objects.get(&pages_root_id).ok_or("Missing PDF page tree.")?;
        let tree = replace_or_insert_key(&root.dict, b"/Kids", &format!("[{}]", kids.join(" ")))?;
        let tree = replace_or_insert_key(&tree, b"/Count", &final_page_ids.len().to_string())?;
        emit_obj(&mut out, &mut updated_objs, pages_root_id, &tree);
    }

    if updated_objs.offsets.is_empty() {
        return Ok(Vec::new());
    }

    let added = (next_id - first_new_id) as usize;
    if updated_objs.source.entries.saturating_add(added).saturating_add(usize::from(updated_objs.source.stream))
        > parser::MAX_OBJECTS
    {
        return Err("PDF update exceeds the object limit.".into());
    }
    updated_objs.finish(&mut out, orig.len(), next_id, root_ref, parsed.info_ref, prev_xref)?;
    Ok(out)
}

fn emit_obj(out: &mut Vec<u8>, updated_objs: &mut Changes, id: u32, body: &[u8]) {
    updated_objs.offsets.insert(id, out.len());
    let generation = updated_objs.source.generation(id);
    out.extend_from_slice(format!("{id} {generation} obj\n").as_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(b"\nendobj\n");
}

fn build_overlay_stream(page: &PdfPage, stamp_xobjs: &HashMap<String, (u32, String)>, font_id: Option<u32>) -> Vec<u8> {
    let fid = font_id.unwrap_or_default();
    let mut s = String::new();
    for ov in &page.overlays {
        match ov {
            PdfOverlay::Highlight { rect, color } => {
                let [x0, y0, x1, y1] = *rect;
                let w = (x1 - x0).abs();
                let h = (y1 - y0).abs();
                let (r, g, b) = (f32::from(color[0]) / 255.0, f32::from(color[1]) / 255.0, f32::from(color[2]) / 255.0);
                s.push_str(&format!("q\n{r:.3} {g:.3} {b:.3} RG\n1.5 w\n{x0:.1} {y0:.1} {w:.1} {h:.1} re S\nQ\n"));
            }
            PdfOverlay::TextNote { x, y, font_size, color, text } => {
                let (r, g, b) = (f32::from(color[0]) / 255.0, f32::from(color[1]) / 255.0, f32::from(color[2]) / 255.0);
                let escaped = pdf_escape(text);
                s.push_str(&format!(
                    "q\nBT\n{r:.3} {g:.3} {b:.3} rg\n/DrinF{fid} {:.1} Tf\n1 0 0 1 {:.1} {:.1} Tm\n({escaped}) Tj\nET\nQ\n",
                    font_size.clamp(6.0, 72.0),
                    x,
                    y
                ));
            }
            PdfOverlay::ImageStamp { rect, media_id } => {
                if let Some((_, xname)) = stamp_xobjs.get(media_id) {
                    let [x0, y0, x1, y1] = *rect;
                    let w = (x1 - x0).abs().max(8.0);
                    let h = (y1 - y0).abs().max(8.0);
                    s.push_str(&format!("q\n{w:.1} 0 0 {h:.1} {x0:.1} {y0:.1} cm\n/{xname} Do\nQ\n"));
                }
            }
            PdfOverlay::StickyNote { .. } => {}
        }
    }
    s.into_bytes()
}

fn build_extra_resources_dict(font_id: Option<u32>, stamp_xobjs: &HashMap<String, (u32, String)>) -> String {
    let mut parts = Vec::new();
    if let Some(fid) = font_id {
        parts.push(format!("/Font << /DrinF{fid} {fid} 0 R >>"));
    }
    if !stamp_xobjs.is_empty() {
        let mut xentries = String::new();
        for (id, xname) in stamp_xobjs.values() {
            xentries.push_str(&format!("/{xname} {id} 0 R "));
        }
        parts.push(format!("/XObject << {xentries}>>"));
    }
    format!("<< {} >>", parts.join(" "))
}

#[allow(clippy::too_many_arguments)]
fn patch_page_dict(
    orig_page: &PdfObj<'_>,
    objects: &HashMap<u32, PdfObj<'_>>,
    pages_root_id: u32,
    rotation: i32,
    overlay_stream_id: Option<u32>,
    font_id: Option<u32>,
    stamp_xobjs: &HashMap<String, (u32, String)>,
    new_annot_ids: &[u32],
    move_page: bool,
    xref: &parser::UpdateXref,
) -> Result<Vec<u8>, String> {
    let mut dict =
        if move_page { reparent(&orig_page.dict, objects, pages_root_id, xref)? } else { orig_page.dict.to_vec() };
    dict = replace_or_insert_key(&dict, b"/Rotate", &rotation.to_string())?;

    if let Some(sid) = overlay_stream_id {
        dict = append_refs(&dict, objects, b"/Contents", &[sid])?;
        if font_id.is_some() || !stamp_xobjs.is_empty() {
            let resources = super::pdf_extract::find_page_resources(&orig_page.dict, objects);
            if resources.is_none() && parser::dict_has_key(&orig_page.dict, b"/Resources") {
                return Err("Missing PDF page resources. The original is unchanged.".into());
            }
            let mut res_bytes = resources.unwrap_or(b"<< >>").to_vec();
            if let Some(fid) = font_id {
                res_bytes = merge_subdict_entries(&res_bytes, objects, b"/Font", &[format!("/DrinF{fid} {fid} 0 R")])?;
            }
            if !stamp_xobjs.is_empty() {
                let entries: Vec<String> = stamp_xobjs.values().map(|(id, n)| format!("/{n} {id} 0 R")).collect();
                res_bytes = merge_subdict_entries(&res_bytes, objects, b"/XObject", &entries)?;
            }
            dict = replace_raw(&dict, b"/Resources", &res_bytes)?;
        }
    }
    if !new_annot_ids.is_empty() {
        dict = append_refs(&dict, objects, b"/Annots", new_annot_ids)?;
    }
    Ok(dict)
}

fn resolve_subdict<'a>(dict: &'a [u8], key: &[u8], objects: &'a HashMap<u32, PdfObj<'_>>) -> Option<&'a [u8]> {
    if let Some(id) = parser::dict_ref(dict, key) {
        return objects.get(&id).map(|o| &*o.dict);
    }
    parser::dict_value_slice(dict, key).filter(|v| v.starts_with(b"<<"))
}

fn patch_form_field_dict(
    dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    field: &super::pdf_doc::PdfFormField,
) -> Result<Option<Vec<u8>>, String> {
    if field.is_checkbox {
        let old = value(dict, b"/V")?.unwrap_or(b"/Off");
        if field.checked == (old != b"/Off") {
            return Ok(None);
        }
        // A custom on-state, grouped widget, radio or pushbutton cannot be
        // represented by the simple checkbox editor. Never invent its value.
        let flags = parser::dict_usize(dict, b"/Ff").unwrap_or(0);
        if flags & ((1 << 15) | (1 << 16)) != 0
            || parser::dict_has_key(dict, b"/Parent")
            || (old != b"/Off" && old != b"/Yes")
            || (field.checked
                && parser::dict_has_key(dict, b"/AP")
                && !resolve_subdict(dict, b"/AP", objects)
                    .and_then(|ap| resolve_subdict(ap, b"/N", objects))
                    .is_some_and(|n| parser::dict_has_key(n, b"/Yes")))
        {
            return Err("Cannot safely change this PDF button. The original is unchanged.".into());
        }
        let v = if field.checked { "/Yes" } else { "/Off" };
        let d1 = replace_or_insert_key(dict, b"/V", v)?;
        replace_or_insert_key(&d1, b"/AS", v).map(Some)
    } else {
        if super::pdf_doc::extract_dict_string(dict, b"/V").unwrap_or_default() == field.value {
            return Ok(None);
        }
        replace_or_insert_key(dict, b"/V", &text_string(&field.value)).map(Some)
    }
}

// PDF text strings (as distinct from glyph codes in a content stream) can
// represent the full Unicode range via UTF-16BE and a byte order mark.
fn text_string(s: &str) -> String {
    if s.bytes().all(|b| (32..=126).contains(&b)) {
        return format!("({})", pdf_escape(s));
    }
    let mut out = String::from("<FEFF");
    for unit in s.encode_utf16() {
        use std::fmt::Write;
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if (c as u32) >= 0x20 && (c as u32) <= 0x7E => out.push(c),
            _ => {
                if let Some(code) = super::pdf_writer::char_to_winansi(ch) {
                    use std::fmt::Write;
                    let _ = write!(out, "\\{code:03o}");
                }
            }
        }
    }
    out
}

/// Only the JPEG stream supported by the PDF writer can be embedded as a stamp.
pub fn supports_stamp(data: &[u8]) -> bool {
    super::pdf_writer::probe_jpeg_dims(data).is_some()
}
