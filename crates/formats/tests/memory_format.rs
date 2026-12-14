//! Memory budgets for format / minify / validate / preview. This binary must contain only measured tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::Document;
use formats::registry;
use perfkit::{data, measure, serial, MB};
use std::fmt::Write;

const SIZE: usize = 8 * MB;

/// Counts what is written without keeping it.
#[derive(Default)]
struct NullSink(usize);

impl Write for NullSink {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0 += s.len();
        Ok(())
    }
}

/// CSV with every field quoted, so formatting (which drops needless quotes) really changes the text.
fn quoted_csv(bytes: usize) -> String {
    let mut s = String::with_capacity(bytes + 100);
    let mut i = 0;
    while s.len() < bytes {
        s.push_str(&format!("\"{i}\",\"name{i}\",\"City, {}\",\"{}\"\n", i % 50, i % 1000));
        i += 1;
    }
    s
}

fn format(id: &str) -> registry::FormatHandle {
    registry::by_id(id).unwrap()
}

#[test]
fn streaming_formats_write_into_a_sink_with_almost_no_memory() {
    let _serial = serial();
    for (id, text) in [("json", data::json(SIZE)), ("csv", data::csv(SIZE)), ("plain", data::text(SIZE))] {
        let f = format(id);
        let mut sink = NullSink::default();
        let ((), stats) = measure(|| f.format_to(&text, &mut sink).unwrap());
        assert!(stats.peak_extra < 512 * 1024, "{id} format_to peaked at {} bytes", stats.peak_extra);
        assert!(sink.0 > SIZE / 2);
    }
    let text = data::json(SIZE);
    let mut sink = NullSink::default();
    let ((), stats) = measure(|| format("json").minify_to(&text, &mut sink).unwrap());
    assert!(stats.peak_extra < 512 * 1024, "json minify_to peaked at {} bytes", stats.peak_extra);

    let plain_buf = editor_core::Buffer::from_text(&data::text(SIZE));
    let mut sink = NullSink::default();
    let ((), stats) = measure(|| format("plain").format_buffer_to(&plain_buf, &mut sink).unwrap());
    assert!(stats.peak_extra < 64 * 1024, "plain format_buffer_to peaked at {} bytes", stats.peak_extra);
    assert!(sink.0 > SIZE / 2);
}

#[test]
fn formatting_into_the_document_costs_about_one_copy_of_the_output() {
    let _serial = serial();
    for (id, text) in [("json", data::json(SIZE)), ("csv", quoted_csv(SIZE))] {
        let f = format(id);
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        let (changed, stats) = measure(|| doc.replace_with(|sink| f.format_to(&text, sink)).unwrap());
        assert!(changed, "{id}");
        let out_len = doc.buffer().len();
        let ratio = stats.peak_extra as f64 / out_len as f64;
        assert!(ratio < 1.4, "{id}: peak {ratio:.2}× the formatted output (was 8–20× before)");
    }
}

#[test]
fn minifying_into_the_document_costs_about_one_copy_of_the_output() {
    let _serial = serial();
    let text = data::json(SIZE);
    let mut doc = Document::from_bytes(text.as_bytes(), None);
    let (_, stats) = measure(|| doc.replace_with(|sink| format("json").minify_to(&text, sink)).unwrap());
    let ratio = stats.peak_extra as f64 / doc.buffer().len() as f64;
    assert!(ratio < 1.4, "json minify peak {ratio:.2}× the output");
}

#[test]
fn undoing_and_redoing_a_format_copies_nothing() {
    let _serial = serial();
    let text = data::json(SIZE);
    let mut doc = Document::from_bytes(text.as_bytes(), None);
    doc.replace_with(|sink| format("json").format_to(&text, sink)).unwrap();
    let (_, undo) = measure(|| doc.undo());
    let (_, redo) = measure(|| doc.redo());
    assert!(undo.peak_extra < 64 * 1024 && redo.peak_extra < 64 * 1024, "{} / {}", undo.peak_extra, redo.peak_extra);
}

#[test]
fn a_failed_format_allocates_nothing_lasting() {
    let _serial = serial();
    let mut text = data::json(SIZE);
    text.push_str("{ broken");
    let mut doc = Document::from_bytes(text.as_bytes(), None);
    let (err, stats) = measure(|| doc.replace_with(|sink| format("json").format_to(&text, sink)));
    assert!(err.is_err());
    assert!(stats.retained < 64 * 1024, "retained {} bytes after an error", stats.retained);
    assert!(stats.peak_extra < 512 * 1024, "validation runs before any output is built: {}", stats.peak_extra);
    assert_eq!(doc.buffer().len(), text.len());
}

#[test]
fn csv_preview_memory_is_bounded_by_the_row_cap_not_the_file_size() {
    let _serial = serial();
    let text = data::csv(20 * MB);
    let (preview, stats) = measure(|| format("csv").preview(&text).unwrap());
    let formats::Preview::IndexedCsv(t) = preview else { panic!() };
    assert!(t.truncated() && t.row_count() == formats::csv_format::PREVIEW_ROWS);
    assert!(stats.peak_extra < 8 * MB, "csv preview peaked at {} bytes for a 20 MB file", stats.peak_extra);
    assert!(stats.retained < 6 * MB, "csv preview retained {} bytes for a 20 MB file", stats.retained);

    // Owned Cow source with 100% quoted cells truncates in place without duplicating the 4 MiB prefix or slab.
    let prefix = quoted_csv(formats::csv_format::PREVIEW_PREFIX_BYTES);
    let (indexed, owned_stats) =
        measure(|| formats::indexed_csv::build_cow(std::borrow::Cow::Owned(prefix), b',').unwrap());
    assert!(indexed.row_count() > 0);
    assert!(
        owned_stats.peak_extra < 5 * MB,
        "owned quoted csv preview peaked at {} bytes for a 4 MiB prefix",
        owned_stats.peak_extra
    );
}

#[test]
fn tree_building_validation_stays_within_its_measured_ratio() {
    let _serial = serial();
    // Ratios measured with opsbench (toml ≈ 37×; yaml ≈ 3× since its checker builds no values); the format limits keep
    // the worst case near 200 MB.
    for (id, text, max_ratio) in [("toml", data::toml(MB), 45.0), ("yaml", data::yaml(MB), 8.0)] {
        let f = format(id);
        let ((), stats) = measure(|| f.validate(&text).unwrap());
        let ratio = stats.peak_extra as f64 / text.len() as f64;
        assert!(ratio < max_ratio, "{id} validate peaked at {ratio:.1}×");
        let limit = f.limits().max_format_bytes as f64;
        assert!(limit * max_ratio < 400.0 * MB as f64, "{id}: limit × ratio = {:.0} MB", limit * max_ratio / MB as f64);
    }
}

#[test]
fn dom_formats_stay_bounded_by_limit_times_ratio() {
    let _serial = serial();
    // html ≈ 11× (compact arena tree), markdown ≈ 38× at the format stage.
    for (id, text, max_ratio) in [("html", data::html(MB), 16.0), ("markdown", data::markdown(MB), 45.0)] {
        let f = format(id);
        let (out, stats) = measure(|| f.format(&text).unwrap());
        assert!(!out.is_empty());
        let ratio = stats.peak_extra as f64 / text.len() as f64;
        assert!(ratio < max_ratio, "{id} format peaked at {ratio:.1}×");
        assert!(f.limits().max_format_bytes as f64 * max_ratio < 200.0 * MB as f64, "{id}: worst case too high");
    }
}
