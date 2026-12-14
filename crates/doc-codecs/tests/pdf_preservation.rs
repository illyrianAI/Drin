//! Byte-level tests for incremental saves and private recovery records.
#![cfg(feature = "pdf")]

use doc_codecs::{
    pdf_doc::{decode_pdf_document, decode_pdf_document_limited, recovery, PdfOverlay, PdfPage},
    pdf_incremental::{incremental_update, save_pdf_preserving},
    pdf_parser::{dict_usize, dict_value_slice, parse, MAX_OBJECTS},
    pdf_writer,
};

fn note(x: f32, y: f32, text: &str) -> PdfOverlay {
    PdfOverlay::TextNote { x, y, text: text.to_owned(), font_size: 10., color: [0; 3] }
}

#[test]
fn pdf_text_lines_group_after_ordering_staggered_baselines() {
    let mut page = PdfPage::blank(600., 800.);
    // Pairwise 4.5 pt tolerance created a comparison cycle on these three runs.
    for i in 0..100 {
        let y = 4000. - i as f32 * 30.;
        page.overlays.extend([note(30., y, "right"), note(20., y - 3., "left"), note(10., y - 6., "next")]);
    }
    let lines = page.sorted_text_lines();
    assert_eq!(lines.len(), 200);
    assert_eq!(lines[0].1, "left right");
    assert_eq!(lines[1].1, "next");
}

#[test]
fn pdf_recovery_counts_stamp_once_and_returns_source_capacity() {
    let base = pdf_writer::encode("sample").unwrap();
    let mut doc = decode_pdf_document(&base).unwrap();
    doc.add_stamp_media("i".into(), "image/jpeg".into(), vec![0; 256 * 1024]).unwrap();
    let mut record = base.clone();
    record.extend(recovery::edits(&doc, base.len()).unwrap());
    let limit = base.len() + doc.memory_bytes();
    assert!(recovery::restore(&mut record, limit - 1).is_none());
    let restored = recovery::restore(&mut record, limit).unwrap();
    assert_eq!(restored.stamp_media, doc.stamp_media);
    assert_eq!(record, base);
    assert_eq!(record.capacity(), record.len());
}

#[test]
fn pdf_short_recovery_rejects_oversized_page_and_overlay_counts() {
    let base = pdf_writer::encode("sample").unwrap();
    let doc = decode_pdf_document(&base).unwrap();
    for offset in [4, 20] {
        let mut suffix = recovery::edits(&doc, base.len()).unwrap();
        suffix[offset..offset + 4].copy_from_slice(&(MAX_OBJECTS as u32).to_le_bytes());
        let mut record = base.clone();
        record.extend_from_slice(&suffix);
        assert!(recovery::restore(&mut record, usize::MAX).is_none());
        assert_eq!(&record[base.len()..], suffix.as_slice());
    }
}

fn contains(data: &[u8], part: &[u8]) -> bool {
    data.windows(part.len()).any(|w| w == part)
}

// Generations on both catalog and page, free IDs up to 41. Trap lookups
// that confuse names in comments, arrays, and values with dictionary keys.
fn fixture(stream: bool) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![];
    for obj in [
        b"1 2 obj\n<< /Type /Catalog /Pages 2 0 R >>".as_slice(),
        b"2 0 obj\n<< /Type /Pages /Rotate 270 /Count 1 /Kids [3 3 R] >>",
        b"3 3 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] % /Rotate 180\n /Meta [/Rotate /Contents] /Name /Rotate /Ro#74ate 0 /Annots [4 0 R] /Resources << /Font << /Old\x80 5 0 R >> >> >>",
        b"4 0 obj\n<< /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /FT /Btn /Ff 32768 /V /Custom /AS /Custom >>",
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ] {
        offsets.push(bytes.len());
        bytes.extend_from_slice(obj);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let pos = bytes.len();
    let generations = [2u16, 0, 3, 0, 0, 0];
    if stream {
        offsets.push(pos);
        let mut rows = Vec::new();
        for (off, generation) in offsets.into_iter().zip(generations) {
            rows.push(1);
            rows.extend_from_slice(&(off as u32).to_be_bytes());
            rows.extend_from_slice(&generation.to_be_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "6 0 obj\n<< /Type /XRef /Size 42 /Root 1 2 R /W [1 4 2] /Index [1 6] /Length {} >>\nstream\n",
                rows.len()
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(&rows);
        bytes.extend_from_slice(b"\nendstream\nendobj\n");
    } else {
        bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        for (off, generation) in offsets.into_iter().zip(generations) {
            bytes.extend_from_slice(format!("{off:010} {generation:05} n \n").as_bytes());
        }
        bytes.extend_from_slice(b"trailer\n<< /Size 42 /Root 1 2 R >>\n");
    }
    bytes.extend_from_slice(format!("startxref\n{pos}\n%%EOF\n").as_bytes());
    bytes
}

#[test]
fn pdf_updates_preserve_xref_kind_generation_widgets_and_raw_resources() {
    for stream in [false, true] {
        let orig = fixture(stream);
        let mut doc = decode_pdf_document(&orig).unwrap();
        assert!(doc.pages[0].form_fields[0].checked);
        assert!(incremental_update(&doc, &orig).unwrap().is_empty());
        doc.pages[0].overlays.push(note(20., 400., "First"));
        doc.pages[0].rotation = 90;
        let out = save_pdf_preserving(&doc, Some(&orig)).unwrap();
        let update = &out[orig.len()..];
        assert!(contains(update, b"/Root 1 2 R"));
        assert!(contains(update, b"3 3 obj"));
        assert!(!contains(update, b"\n4 0 obj"));
        assert!(contains(update, b"/Old\x80 5 0 R"));
        assert!(contains(update, b"42 0 obj"));
        assert!(contains(update, b"% /Rotate 180\n /Meta [/Rotate /Contents] /Name /Rotate /Ro#74ate 90"));
        assert_eq!(contains(update, b"/Type /XRef"), stream);
        if !stream {
            assert!(contains(update, b" 00003 n "));
        }
        let mut reopened = decode_pdf_document(&out).unwrap();
        assert_eq!(reopened.pages[0].rotation, 90);
        reopened.pages[0].overlays.push(note(20., 300., "Second"));
        let again = save_pdf_preserving(&reopened, Some(&out)).unwrap();
        let parsed = parse(&again).unwrap();
        let page = &parsed.objects[&3].dict;
        assert_eq!(dict_usize(page, b"/Rotate"), Some(90));
        assert!(dict_value_slice(page, b"/Contents").unwrap().starts_with(b"["));
        assert_eq!(page.windows(8).filter(|s| *s == b"/DrinF42").count(), 1);
        assert_eq!(page.windows(6).filter(|s| *s == b"/DrinF").count(), 2);
        let text = decode_pdf_document(&again).unwrap().to_plain_text();
        assert!(text.contains("First") && text.contains("Second"), "{text}");
    }
}

#[test]
fn pdf_unsupported_button_edit_is_rejected_without_guessing_on_state() {
    let orig = fixture(false);
    let mut doc = decode_pdf_document(&orig).unwrap();
    doc.pages[0].form_fields[0].checked = false;
    assert!(incremental_update(&doc, &orig).is_err());
}

#[test]
fn pdf_title_and_single_page_image_must_fit_remaining_budget() {
    let mut pdf=b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /Resources << /XObject << /I 4 0 R >> >> /Contents 5 0 R >>\nendobj\n4 0 obj\n<< /Subtype /Image /Width 512 /Height 512 /ColorSpace /DeviceGray /Length 262144 >>\nstream\n".to_vec();
    pdf.extend(vec![128; 512 * 512]);
    pdf.extend_from_slice(
        b"\nendstream\nendobj\n5 0 obj\n<< /Length 5 >>\nstream\n/I Do\nendstream\nendobj\n6 0 obj\n<< /Title (",
    );
    pdf.extend(vec![b'A'; 8192]);
    pdf.extend_from_slice(b") >>\nendobj\ntrailer << /Root 1 0 R /Info 6 0 R >>\n%%EOF");
    let doc = decode_pdf_document(&pdf).unwrap();
    assert_eq!(doc.images.len(), 1);
    assert_eq!(doc.title.as_ref().unwrap().len(), 8192);
    assert!(decode_pdf_document_limited(&pdf, 64 * 1024).is_err());
    assert!(decode_pdf_document_limited(&pdf, doc.memory_bytes() - 1).is_err());
    assert!(decode_pdf_document_limited(&pdf, doc.memory_bytes()).is_ok());
}

#[test]
fn malformed_dictionary_delimiters_do_not_stall_scanning() {
    assert!(dict_value_slice(b"<< /X ) > {} /Y 2 >>", b"/Missing").is_none());
}

#[test]
fn rotating_inherited_270_degrees_back_to_zero_persists() {
    let mut orig = fixture(false);
    let key = b"/Ro#74ate";
    let pos = orig.windows(key.len()).position(|w| w == key).unwrap();
    orig[pos + 1] = b'X';
    let mut doc = decode_pdf_document(&orig).unwrap();
    assert_eq!(doc.pages[0].rotation, 270);
    doc.pages[0].rotation = 0;
    doc.pages_modified = true;
    let out = save_pdf_preserving(&doc, Some(&orig)).unwrap();
    assert_eq!(decode_pdf_document(&out).unwrap().pages[0].rotation, 0);
}

#[test]
fn newer_compressed_object_takes_precedence_across_xref_types() {
    for stream in [false, true] {
        let mut orig = fixture(stream);
        let prev = parse(&orig).unwrap().startxref_offset.unwrap();
        let objstm = orig.len();
        let content = b"4 0 << /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /FT /Btn /V /Off /AS /Off >>";
        orig.extend_from_slice(
            format!("42 0 obj\n<< /Type /ObjStm /N 1 /First 4 /Length {} >>\nstream\n", content.len()).as_bytes(),
        );
        orig.extend_from_slice(content);
        orig.extend_from_slice(b"\nendstream\nendobj\n");
        let start = orig.len();
        orig.extend_from_slice(format!("43 0 obj\n<< /Type /XRef /Size 44 /Prev {prev} /Root 1 2 R /W [1 4 2] /Index [4 1 42 2] /Length 21 >>\nstream\n").as_bytes());
        for (kind, off) in [(2, 42), (1, objstm), (1, start)] {
            orig.push(kind);
            orig.extend_from_slice(&(off as u32).to_be_bytes());
            orig.extend_from_slice(&[0, 0]);
        }
        orig.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{start}\n%%EOF\n").as_bytes());
        let mut doc = decode_pdf_document(&orig).unwrap();
        assert!(!doc.pages[0].form_fields[0].checked);
        doc.pages[0].overlays.push(note(20., 400., "Updated"));
        let out = save_pdf_preserving(&doc, Some(&orig)).unwrap();
        assert!(!decode_pdf_document(&out).unwrap().pages[0].form_fields[0].checked);
    }
}

#[test]
fn pdf_stream_updates_keep_more_than_512_object_entries() {
    let base = fixture(true);
    let mut doc = decode_pdf_document(&base).unwrap();
    for n in 0..520 {
        doc.pages[0].overlays.push(PdfOverlay::StickyNote {
            x: 1.,
            y: 1.,
            title: "sticky".into(),
            text: n.to_string(),
        });
    }
    let out = save_pdf_preserving(&doc, Some(&base)).unwrap();
    let parsed = parse(&out).unwrap();
    assert!(parsed.objects.contains_key(&(42 + 519)));
    assert!(parsed.objects.contains_key(&(42 + 520)));
}

#[test]
fn dict_value_slice_stops_at_closing_dict_and_blocks_sibling_yes_leak() {
    assert!(dict_value_slice(b"<< /CustomOn 10 0 R /Off 11 0 R >> /D << /Yes 12 0 R >> >>", b"/Yes").is_none());

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![];
    for obj in [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>".as_slice(),
        b"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Annots [4 0 R] >>",
        b"4 0 obj\n<< /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /FT /Btn /T (cb) /V /Off /AS /Off /AP << /N << /CustomOn 5 0 R /Off 6 0 R >> /D << /Yes 7 0 R >> >> >>",
        b"5 0 obj\n<< /Length 0 >>\nstream\n\nendstream",
        b"6 0 obj\n<< /Length 0 >>\nstream\n\nendstream",
        b"7 0 obj\n<< /Length 0 >>\nstream\n\nendstream",
    ] {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(b"xref\n0 8\n0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes());

    let mut doc = decode_pdf_document(&pdf).unwrap();
    doc.pages[0].form_fields[0].checked = true;
    assert!(save_pdf_preserving(&doc, Some(&pdf)).is_err());
}

#[test]
fn indirect_ap_and_n_yes_checkbox_saves_cleanly() {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = vec![];
    for obj in [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>".as_slice(),
        b"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Annots [4 0 R] >>",
        b"4 0 obj\n<< /Type /Annot /Subtype /Widget /Rect [0 0 10 10] /FT /Btn /T (cb) /V /Off /AS /Off /AP 5 0 R >>",
        b"5 0 obj\n<< /N 6 0 R >>",
        b"6 0 obj\n<< /Yes 7 0 R /Off 8 0 R >>",
        b"7 0 obj\n<< /Length 0 >>\nstream\n\nendstream",
        b"8 0 obj\n<< /Length 0 >>\nstream\n\nendstream",
    ] {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(b"xref\n0 9\n0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n").as_bytes());

    let mut doc = decode_pdf_document(&pdf).unwrap();
    assert!(!doc.pages[0].form_fields[0].checked);
    doc.pages[0].form_fields[0].checked = true;
    let out = save_pdf_preserving(&doc, Some(&pdf)).unwrap();
    assert!(decode_pdf_document(&out).unwrap().pages[0].form_fields[0].checked);
}
