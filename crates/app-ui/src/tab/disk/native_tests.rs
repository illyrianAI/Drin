use super::*;
use crate::doc_view::NativeDocState;
use doc_codecs::{
    pdf_doc::{decode_pdf_document, PdfOverlay},
    pdf_writer, NativeDocument,
};

fn note(tab: &mut Tab, id: usize) {
    let state = tab.native_doc.as_mut().unwrap();
    state.snapshot_undo();
    let NativeDocument::Pdf(pdf) = &mut state.doc else { panic!() };
    pdf.pages[0].overlays.push(PdfOverlay::TextNote {
        x: 72.,
        y: 100. + id as f32 * 24.,
        font_size: 12.,
        color: [0, 0, 0],
        text: format!("AuditMark{id}"),
    });
    state.mark_edited();
    tab.sync_native_revision();
}

fn verify(path: &Path, original: &[u8], count: usize) {
    let written = std::fs::read(path).unwrap();
    assert!(written.starts_with(original));
    let md = decode_pdf_document(&written).unwrap().to_markdown();
    assert_eq!(md.matches("AuditMark").count(), count, "{md}");
    for id in 1..=count {
        assert_eq!(md.matches(&format!("AuditMark{id}")).count(), 1);
    }
}

#[test]
fn pdf_repeated_saves_use_one_immutable_base_across_save_as_and_history() {
    let _serial = perfkit::serial();
    doc_codecs::set_enabled(false, true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.pdf");
    let dest = dir.path().join("copy.pdf");
    let mut base = pdf_writer::encode("Control").unwrap();
    // Pad after the xref table without changing any object offsets.
    let at = base.windows(9).rposition(|s| s == b"startxref").unwrap();
    base.splice(at..at, std::iter::repeat_n(b' ', 300 * 1024));
    std::fs::write(&path, &base).unwrap();
    assert!(Tab::open_limited(&path, 1, base.len()).is_err());
    let mut tab = Tab::open(&path, 1).unwrap();
    assert!(tab.admission_bytes() > base.len());
    for id in 1..=5 {
        note(&mut tab, id);
        let outcome = if id == 3 { tab.save_as(dest.clone()) } else { tab.save(false) };
        assert_eq!(outcome, SaveOutcome::Saved);
        verify(tab.path().unwrap(), &base, id);
    }
    verify(&path, &base, 2);
    tab.undo();
    assert_eq!(tab.save(false), SaveOutcome::Saved);
    verify(&dest, &base, 4);
    tab.redo();
    assert_eq!(tab.save(false), SaveOutcome::Saved);
    verify(&dest, &base, 5);
    tab.codec.as_mut().unwrap().original_bytes = None;
    note(&mut tab, 6);
    assert!(matches!(tab.save(false), SaveOutcome::Failed(_)));
    verify(&dest, &base, 5);
    doc_codecs::set_enabled(false, false);
}

#[test]
fn stale_pdf_save_keeps_later_edits_and_stale_conversion_keeps_the_source() {
    let _serial = perfkit::serial();
    doc_codecs::set_enabled(false, true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.pdf");
    let base = pdf_writer::encode("Control").unwrap();
    std::fs::write(&path, &base).unwrap();
    let mut tab = Tab::open(&path, 1).unwrap();
    note(&mut tab, 1);
    let req = tab.prepare_save(false).unwrap();
    note(&mut tab, 2);
    assert_eq!(tab.complete_save(req.write()), SaveOutcome::SavedOlderRevision);
    assert!(tab.is_dirty());
    verify(&path, &base, 1);
    let req = tab.prepare_save_as(dir.path().join("copy.md")).unwrap();
    note(&mut tab, 3);
    assert_eq!(tab.complete_save(req.write()), SaveOutcome::SavedOlderRevision);
    assert!(tab.is_dirty());
    assert_eq!(tab.path(), Some(path.as_path()));
    assert_eq!(tab.save(false), SaveOutcome::Saved);
    verify(&path, &base, 3);
    doc_codecs::set_enabled(false, false);
}

#[test]
fn forty_history_steps_share_media_and_failed_insert_preserves_redo() {
    let mut rich = doc_codecs::rich::RichDoc::from_markdown("Control");
    let size = 4 * 1024 * 1024;
    rich.add_media("img".into(), "image/png".into(), vec![0; size]).unwrap();
    let mut native = NativeDocState::new(NativeDocument::Office(rich));
    let start = native.memory_bytes();
    assert!(start >= size);
    for i in 1..=40 {
        native.snapshot_undo();
        let NativeDocument::Office(doc) = &mut native.doc else { panic!() };
        doc.title = Some(i.to_string());
        native.mark_edited();
    }
    assert!(native.memory_bytes() > start);
    assert!(native.memory_bytes() < size + 100 * 1024);
    for _ in 0..40 {
        assert!(native.undo());
    }
    assert!(!native.undo());
    let oversized = vec![0; doc_codecs::rich::MAX_SINGLE_MEDIA_BYTES + 1];
    assert!(native.insert_image_bytes(0, "bad.png", oversized, usize::MAX).is_err());
    assert!(!native.can_undo());
    for i in 1..=40 {
        assert!(native.redo());
        let NativeDocument::Office(doc) = &native.doc else { panic!() };
        assert_eq!(doc.title.as_ref().unwrap(), &i.to_string());
    }
    assert!(!native.can_redo());
}

#[test]
fn stale_same_format_copy_preserves_original_path_stamp_and_current_edits() {
    let _serial = perfkit::serial();
    doc_codecs::set_enabled(false, true);
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.pdf");
    let copy = dir.path().join("copy.pdf");
    let original = pdf_writer::encode("Control").unwrap();
    std::fs::write(&source, &original).unwrap();
    let mut tab = Tab::open(&source, 1).unwrap();
    let stamp = tab.stamp;
    note(&mut tab, 1);
    let request = tab.prepare_save_as(copy.clone()).unwrap();
    note(&mut tab, 2);
    assert_eq!(tab.complete_save(request.write()), SaveOutcome::SavedOlderRevision);
    assert_eq!(tab.path(), Some(source.as_path()));
    assert_eq!(tab.stamp, stamp);
    assert!(tab.is_dirty());
    assert_eq!(tab.save(false), SaveOutcome::Saved);
    verify(&source, &original, 2);
    verify(&copy, &original, 1);
    doc_codecs::set_enabled(false, false);
}

#[test]
fn native_keep_mine_marks_the_model_dirty_and_rejected_stamps_keep_history() {
    let _serial = perfkit::serial();
    doc_codecs::set_enabled(false, true);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.pdf");
    let original = pdf_writer::encode("Control").unwrap();
    std::fs::write(&path, &original).unwrap();
    let mut tab = Tab::open(&path, 1).unwrap();
    assert!(!tab.replace_byte_range(0..0, "hidden edit"));
    tab.replace_text("hidden edit");
    assert!(tab.doc.buffer().is_empty());
    let state = tab.native_doc.as_mut().unwrap();
    assert!(state.insert_image_bytes(0, "stamp.png", b"\x89PNG\r\n\x1a\n".to_vec(), usize::MAX).is_err());
    assert!(!state.can_undo());
    assert!(!tab.is_dirty());
    std::fs::write(&path, "changed").unwrap();
    assert_eq!(tab.check_external(), Some(ExternalChange::Modified));
    tab.keep_mine();
    assert!(tab.is_dirty());
    assert_eq!(tab.save(false), SaveOutcome::Saved);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    doc_codecs::set_enabled(false, false);
}

#[test]
fn conversion_checks_budget_before_write_and_again_before_adopting_result() {
    let _serial = perfkit::serial();
    doc_codecs::set_enabled(true, false);
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("copy.docx");
    let mut tab = Tab::untitled(1);
    tab.replace_text("Edited draft");
    let mut request = tab.prepare_save_as(target.clone()).unwrap();
    request.conversion_limit = 1;
    assert!(matches!(tab.complete_save(request.write()), SaveOutcome::Failed(_)));
    assert!(!target.exists());
    let done = tab.prepare_save_as(target.clone()).unwrap().write();
    assert!(target.exists());
    assert!(matches!(tab.complete_save_limited(done, 1), SaveOutcome::Failed(_)));
    assert!(tab.path().is_none());
    assert!(tab.is_dirty());
    assert_eq!(tab.text(), "Edited draft");
    doc_codecs::set_enabled(false, false);
}

#[test]
fn enabling_a_native_codec_does_not_reinterpret_an_open_text_tab_on_save() {
    let _serial = perfkit::serial();
    doc_codecs::set_enabled(false, false);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.pdf");
    std::fs::write(&path, "original").unwrap();
    let mut tab = Tab::open(&path, 1).unwrap();
    tab.replace_text("edited");
    doc_codecs::set_enabled(false, true);
    assert!(matches!(tab.save(false), SaveOutcome::Failed(_)));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "original");
    assert!(tab.is_dirty());
    doc_codecs::set_enabled(false, false);
}

#[test]
fn reload_replaces_saved_baseline_and_clamps_old_utf8_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.txt");
    std::fs::write(&path, "old").unwrap();
    let mut tab = Tab::open(&path, 1).unwrap();
    tab.caret = 1..2;
    std::fs::write(&path, "\u{1f600} new").unwrap();
    tab.reload().unwrap();
    assert_eq!(tab.saved_snapshot.as_ref().unwrap().to_string(), "\u{1f600} new");
    let current = tab.text();
    assert!(current.is_char_boundary(tab.caret.start));
    assert!(current.is_char_boundary(tab.caret.end));
}

#[test]
fn image_admission_counts_undo_and_preserves_the_old_model_on_refusal() {
    let doc = doc_codecs::NativeDocument::Office(doc_codecs::rich::RichDoc::from_markdown("keep me"));
    let mut state = crate::doc_view::NativeDocState::new(doc.clone());
    let image = b"BMdata".to_vec();
    let available = image.capacity();
    assert!(state.insert_image_bytes(0, "small.bmp", image, available).is_err());
    assert_eq!(state.doc, doc);
    assert!(!state.undo());
}
