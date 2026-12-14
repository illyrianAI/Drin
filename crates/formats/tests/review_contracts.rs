//! Cross-format failure contracts; semantic details remain covered by per-format tests.
use formats::registry;
use std::fmt;

const CASES: &[(&str, &str)] = &[
    ("json", "{\"a\":1,\"s\":\"é\"}"),
    ("ndjson", "{\"a\":1}\n[1,2]\n"),
    ("jsonc", "/* comment */ {\"a\":1,}\n"),
    ("csv", "name,value\né,1\n"),
    ("tsv", "name\tvalue\né\t1\n"),
    ("markdown", "# Heading\n\nText **bold**.\n"),
    ("html", "<div><p>text</p></div>"),
    ("toml", "name = \"é\"\n"),
    ("yaml", "name: é\n"),
    ("ini", "[section]\nname=value\n"),
    ("plain", "ordinary text\n"),
];

struct FailingSink;
impl fmt::Write for FailingSink {
    fn write_str(&mut self, _: &str) -> fmt::Result {
        Err(fmt::Error)
    }
}

#[test]
fn all_builtin_formatters_propagate_sink_failures_without_document_mutation() {
    let _serial = perfkit::serial();
    registry::set_disabled([]);
    assert_eq!(registry::all().len(), CASES.len());
    for &(id, source) in CASES {
        let format = registry::by_id(id).unwrap();
        assert!(format.validate(source).is_ok(), "valid fixture for {id}");
        assert!(format.format_to(source, &mut FailingSink).is_err(), "{id} swallowed a writer error");
        let buffer = editor_core::Buffer::from_text(source);
        assert!(format.format_buffer_to(&buffer, &mut FailingSink).is_err(), "{id} rope writer error");
        if format.can_minify() {
            assert!(format.minify_to(source, &mut FailingSink).is_err(), "{id} minify writer error");
            assert!(format.minify_buffer_to(&buffer, &mut FailingSink).is_err(), "{id} rope minify writer error");
        }
    }
}

#[test]
fn malformed_structured_input_leaves_document_and_history_unchanged() {
    let _serial = perfkit::serial();
    registry::set_disabled([]);
    for (id, malformed) in [
        ("json", "{\"a\":"),
        ("ndjson", "{\"good\":true}\n{\"bad\":}\n"),
        ("jsonc", "/* unterminated"),
        ("toml", "a = ["),
        ("yaml", "a: ["),
        ("ini", "[unterminated"),
    ] {
        let format = registry::by_id(id).unwrap();
        let mut doc = editor_core::Document::from_bytes(malformed.as_bytes(), None);
        let before = doc.buffer().clone();
        assert!(format.validate(malformed).is_err(), "{id} malformed fixture must be invalid");
        assert!(doc.replace_with(|out| format.format_buffer_to(&before, out)).is_err(), "{id} accepted invalid input");
        assert_eq!(doc.buffer().to_string(), malformed, "{id} changed text after failure");
        assert!(doc.undo().is_none(), "{id} created history after failure");
        assert!(!doc.is_dirty(), "{id} dirtied document after failure");
    }
}

#[test]
fn lenient_delimited_formats_still_reject_over_budget_records_atomically() {
    let _serial = perfkit::serial();
    registry::set_disabled([]);
    for (id, delimiter) in [("csv", ','), ("tsv", '\t')] {
        let format = registry::by_id(id).unwrap();
        // Open quotes are deliberately accepted by the spreadsheet-style reader.
        assert!(format.format("\"unterminated").is_ok());
        let source = format!("valid\n{}\n", delimiter.to_string().repeat(16_384));
        let mut doc = editor_core::Document::from_bytes(source.as_bytes(), None);
        let before = doc.buffer().clone();
        assert!(doc.replace_with(|out| format.format_buffer_to(&before, out)).is_err());
        assert_eq!(doc.buffer().to_string(), source);
        assert!(doc.undo().is_none());
        assert!(!doc.is_dirty());
    }
}
