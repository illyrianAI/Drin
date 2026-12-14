//! Memory budgets for loading and saving. This binary must contain only measured tests (process-wide counters).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::{Document, TextEncoding};
use perfkit::{data, measure, serial, MB};

const SIZE: usize = 8 * MB;

fn budget(label: &str, peak_extra: usize, max_ratio: f64) {
    let ratio = peak_extra as f64 / SIZE as f64;
    assert!(ratio <= max_ratio, "{label}: peak extra {ratio:.2}× the file size (budget {max_ratio}×)");
}

#[test]
fn open_holds_about_one_copy_of_the_file() {
    let _serial = serial();
    let bytes = data::text(SIZE).into_bytes();
    let (doc, stats) = measure(|| Document::from_bytes(&bytes, None));
    budget("open", stats.peak_extra, 1.3);
    assert_eq!(doc.buffer().len(), bytes.len());
}

#[test]
fn open_crlf_file_builds_the_rope_without_an_intermediate_copy() {
    let _serial = serial();
    let bytes = data::text(SIZE).replace('\n', "\r\n").into_bytes();
    let (doc, stats) = measure(|| Document::from_bytes(&bytes, None));
    budget("open crlf", stats.peak_extra, 1.3);
    assert!(!doc.buffer().to_string().contains('\r'));
}

#[test]
fn save_streams_with_only_a_small_buffer() {
    let _serial = serial();
    let doc = Document::from_bytes(data::text(SIZE).as_bytes(), None);
    for (encoding, label) in [(TextEncoding::Utf8, "utf8"), (TextEncoding::Utf16Le, "utf16")] {
        let mut doc = doc.clone();
        doc.encoding = encoding;
        let (written, stats) = measure(|| {
            let mut sink = CountingSink(0);
            doc.write_to(&mut sink).unwrap();
            sink.0
        });
        assert!(stats.peak_extra < 256 * 1024, "save {label}: {} bytes extra", stats.peak_extra);
        assert!(written >= SIZE);
    }
}

struct CountingSink(usize);

impl std::io::Write for CountingSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
