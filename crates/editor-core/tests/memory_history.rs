//! Memory budgets for bulk edits and their undo/redo. This binary must contain only measured tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::{lines, Buffer, Document, Selection};
use perfkit::{data, measure, serial, MB};

const SIZE: usize = 8 * MB;

#[test]
fn line_commands_do_not_materialize_a_giant_line_before_checking_limits() {
    let _serial = serial();
    let buf = Buffer::from_text(&format!("\t  {}", "x".repeat(SIZE - 3)));
    let sel = Selection::caret(SIZE / 2);
    let ((), stats) = measure(|| {
        assert_eq!(lines::insert_line_below(&buf, &sel).unwrap().text, "\n\t  ");
        assert_eq!(lines::insert_line_above(&buf, &sel).unwrap().text, "\t  \n");
        assert!(lines::transform_case(&buf, &sel, lines::CaseKind::Upper).is_none());
    });
    assert!(stats.peak_extra < 64 * 1024, "line commands allocated {} bytes", stats.peak_extra);

    let spaces = Buffer::from_text(&" ".repeat(lines::MAX_INPUT_BYTES));
    let (result, stats) = measure(|| lines::insert_line_above(&spaces, &sel));
    assert!(result.is_none(), "indentation plus newline exceeds the input cap");
    assert!(stats.peak_extra < 64 * 1024, "oversized indentation allocated {} bytes", stats.peak_extra);
}

#[test]
fn trimming_needs_only_the_output_buffer() {
    let _serial = serial();
    let many = "alpha  \nbeta\t\n".repeat(49_152);
    let (out, stats) = measure(|| lines::trim_trailing(&many));
    assert_eq!(out, "alpha\nbeta\n".repeat(49_152));
    assert!(stats.peak_extra <= many.len() + 4096, "trimming allocated {} bytes", stats.peak_extra);
}

#[test]
fn bulk_replace_keeps_one_new_copy_and_undo_redo_copy_nothing() {
    let _serial = serial();
    let text = data::text(SIZE);
    let mut doc = Document::from_bytes(text.as_bytes(), None);
    let changed = text.replace("fox", "cat"); // every line differs: a whole-document change

    let ((), apply) = measure(|| doc.replace_all_text(&changed));
    assert!(apply.peak_extra < SIZE * 3 / 2, "apply: {} bytes", apply.peak_extra);

    let (_, undo) = measure(|| doc.undo());
    let (_, redo) = measure(|| doc.redo());
    assert!(undo.peak_extra < 64 * 1024, "undo copied {} bytes", undo.peak_extra);
    assert!(redo.peak_extra < 64 * 1024, "redo copied {} bytes", redo.peak_extra);
    assert_eq!(doc.buffer().len(), changed.len());
}

#[test]
fn many_bulk_operations_do_not_grow_history_without_bound() {
    let _serial = serial();
    let mut doc = Document::from_bytes(data::text(MB).as_bytes(), None);
    let mut text = doc.to_text();
    let (_, stats) = measure(|| {
        for i in 0..40 {
            text = if i % 2 == 0 { text.replace("fox", "cat") } else { text.replace("cat", "fox") };
            doc.replace_all_text(&text);
        }
    });
    // Each step builds one new rope plus one temporary string; the snapshot cap (8) bounds what is retained.
    assert!(stats.retained < 12 * MB, "history retained {} bytes after 40 bulk edits of a 1 MB file", stats.retained);
    assert!(doc.history.len() <= 8 + 1);
}

#[test]
fn typing_in_a_big_document_allocates_a_constant_amount() {
    let _serial = serial();
    let mut doc = Document::from_bytes(data::text(SIZE).as_bytes(), None);
    let mid = doc.buffer().len() / 2;
    let ((), stats) = measure(|| {
        for i in 0..500 {
            doc.edit(mid + i..mid + i, "x", true);
        }
    });
    assert!(stats.peak_extra < 256 * 1024, "500 keystrokes allocated {} bytes at peak", stats.peak_extra);
    assert!(Buffer::len(doc.buffer()) > SIZE);
}

#[test]
fn deleting_or_replacing_a_huge_range_does_not_keep_a_copy_of_it_in_history() {
    let _serial = serial();
    let mut doc = Document::from_bytes(data::text(SIZE).as_bytes(), None);
    let len = doc.buffer().len();
    // Select-all + delete: what a user does with Ctrl+A, Delete.
    let ((), del) = measure(|| doc.edit(0..len, "", false));
    assert!(doc.buffer().is_empty());
    assert!(
        del.retained < 1024 * 1024,
        "select-all delete retains {} bytes (the removed text was copied)",
        del.retained
    );
    assert_eq!(doc.history.retained_bytes(), len, "undo pins the old text even though the delete allocates no copy");
    // And undo brings everything back without copying it again.
    let (_, undo) = measure(|| doc.undo());
    assert_eq!(doc.buffer().len(), len);
    assert!(undo.peak_extra < 1024 * 1024);
    // Pasting a huge text over a selection is equally cheap in history.
    let big = "x".repeat(SIZE);
    let mid = len / 2;
    let ((), paste) = measure(|| doc.edit(mid..mid + 10, &big, false));
    assert!(doc.history.retained_bytes() <= big.len() + 1024 * 1024, "paste charged {}", doc.history.retained_bytes());
    assert!(paste.peak_extra < big.len() * 2, "paste peaked at {}", paste.peak_extra);
}
