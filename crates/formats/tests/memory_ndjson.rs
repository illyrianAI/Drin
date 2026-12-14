#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use editor_core::Document;
use formats::registry;
use perfkit::{measure, serial, MB};
use std::fmt::Write;

#[derive(Default)]
struct Sink(usize);
impl Write for Sink {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

fn input(bytes: usize) -> String {
    let mut out = String::with_capacity(bytes);
    while out.len() < bytes {
        out.push_str("{\"id\":12345,\"name\":\"Drin\",\"ok\":true}\n");
    }
    out
}

#[test]
fn ndjson_buffer_format_does_not_copy_the_whole_document() {
    let _serial = serial();
    let text = input(8 * MB);
    let format = registry::by_id("ndjson").unwrap();
    let doc = Document::from_bytes(text.as_bytes(), None);
    let mut sink = Sink::default();
    let (_, stats) = measure(|| format.format_buffer_to(doc.buffer(), &mut sink).unwrap());
    assert!(sink.0 > text.len() / 2);
    assert!(stats.peak_extra < text.len() / 2, "whole-document copy: {} bytes", stats.peak_extra);
}

#[test]
fn one_huge_record_is_streamed_without_record_sized_copy() {
    let _serial = serial();
    let text = format!("{{\"blob\":\"{}\"}}\n", "x".repeat(8 * MB));
    let format = registry::by_id("ndjson").unwrap();
    let doc = Document::from_bytes(text.as_bytes(), None);
    let mut sink = Sink::default();
    let (_, stats) = measure(|| format.format_buffer_to(doc.buffer(), &mut sink).unwrap());
    assert_eq!(sink.0, text.len());
    assert!(stats.peak_extra < text.len() / 2, "record-sized copy: {} bytes", stats.peak_extra);
}

#[test]
fn malformed_later_record_is_reported_without_mutating_the_document() {
    let format = registry::by_id("ndjson").unwrap();
    let mut doc = Document::from_bytes(b"{\"ok\":true}\n{\"bad\":}\n", None);
    let before = doc.buffer().clone();
    let result = doc.replace_with(|out| format.format_buffer_to(&before, out));
    assert!(result.is_err());
    assert_eq!(doc.buffer(), &before);
}

/// Explicitly reproduces the previous trait default versus its rope override in the same binary.
/// Run without competing workloads: cargo test --release -p formats --test memory_ndjson paired -- --ignored --nocapture.
#[test]
#[ignore = "resource measurement campaign; run on a quiet host"]
fn paired_resource_measurements() {
    let _serial = serial();
    let format = registry::by_id("ndjson").unwrap();
    for bytes in [MB, 10 * MB, 50 * MB] {
        let text = input(bytes);
        let doc = Document::from_bytes(text.as_bytes(), None);
        for run in 0..5 {
            for legacy in if run % 2 == 0 { [true, false] } else { [false, true] } {
                let mut sink = Sink::default();
                let (_, stats) = measure(|| {
                    if legacy {
                        format.format_to(&doc.buffer().to_string(), &mut sink).unwrap();
                    } else {
                        format.format_buffer_to(doc.buffer(), &mut sink).unwrap();
                    }
                });
                assert_eq!(sink.0, text.len());
                println!(
                    "input_bytes={} run={run} legacy={legacy} peak_extra={} retained={} ms={:.6}",
                    text.len(),
                    stats.peak_extra,
                    stats.retained,
                    stats.ms()
                );
            }
        }
    }
}
