//! Drin PDF extension (`drin.pdf`): thin WASM adapter over `doc-codecs` (PDF).

use doc_codecs::{pdf_extract, pdf_writer};
use drin_ext::{Context, DecodeResult, Error, Extension, Settings};

#[derive(Default)]
pub struct Pdf {
    include_title_heading: bool,
}

impl Extension for Pdf {
    fn activate(&mut self, settings: &Settings, _cx: &mut Context) -> Result<(), Error> {
        self.include_title_heading = settings.bool("include_title_heading").unwrap_or(false);
        Ok(())
    }

    fn decode(&mut self, codec: &str, bytes: &[u8], cx: &mut Context) -> Result<DecodeResult, Error> {
        if cx.is_cancelled() {
            return Err(Error::new("cancelled"));
        }
        cx.report_progress(15, "Extracting PDF text…");
        match codec {
            "pdf" => {
                let d = pdf_extract::decode(bytes).map_err(Error::new)?;
                if cx.is_cancelled() {
                    return Err(Error::new("cancelled"));
                }
                let mut text = d.text;
                if self.include_title_heading {
                    if let Some(title) = d.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                        if !text.trim_start().starts_with('#') {
                            text = format!("# {title}\n\n{text}");
                        }
                    }
                }
                cx.report_progress(100, "Done");
                Ok(DecodeResult { text, lossy: d.lossy, warnings: d.warnings, title: d.title })
            }
            other => Err(Error::new(format!("unknown pdf codec `{other}`"))),
        }
    }

    fn encode(&mut self, codec: &str, text: &str, cx: &mut Context) -> Result<Vec<u8>, Error> {
        if cx.is_cancelled() {
            return Err(Error::new("cancelled"));
        }
        cx.report_progress(20, "Building PDF…");
        match codec {
            "pdf" => {
                let (bytes, warnings) = pdf_writer::encode_with_warnings(text).map_err(Error::new)?;
                for w in &warnings {
                    cx.warn(w);
                }
                cx.report_progress(100, "Done");
                Ok(bytes)
            }
            other => Err(Error::new(format!("unknown pdf codec `{other}`"))),
        }
    }
}

drin_ext::export!(Pdf);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_round_trips_headings_paragraphs_and_pages() {
        let mut ext = Pdf::default();
        let mut host = drin_ext::testing::host();
        let src = "# Release Notes\n\nDrin runs CPU-only.\n\n---\n\n## Page Two\n\nSecond page text.\n";
        let bytes = ext.encode("pdf", src, &mut host.context()).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4"));
        let decoded = ext.decode("pdf", &bytes, &mut host.context()).unwrap();
        assert!(!decoded.lossy, "Drin-generated PDF should not flag lossy");
        assert!(decoded.text.contains("# Release Notes"));
        assert!(decoded.text.contains("Drin runs CPU-only."));
        assert!(decoded.text.contains("## Page Two"));
        assert!(decoded.text.contains("Second page text."));
    }

    #[test]
    fn encrypted_and_corrupt_pdfs_return_honest_errors() {
        let mut ext = Pdf::default();
        let mut host = drin_ext::testing::host();
        let err = ext
            .decode("pdf", b"%PDF-1.7\ntrailer << /Size 2 /Encrypt 2 0 R >>\n%%EOF\n", &mut host.context())
            .unwrap_err();
        assert!(err.message.contains("encrypted"));
        assert!(ext.decode("pdf", b"not a pdf", &mut host.context()).is_err());
    }

    #[test]
    fn activate_include_title_heading_unknown_codec_and_cancel_work() {
        use drin_ext::Json;

        // Encode a plain body PDF (no heading) and inject an Info dict with /Title to test include_title_heading.
        // First verify a minimal hand-crafted PDF with /Title and plain body text "Body paragraph.".
        let pdf_with_title = b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R >> endobj\n\
4 0 obj << /Length 31 >> stream\nBT (Body paragraph.) Tj ET\nendstream endobj\n\
5 0 obj << /Title (Annual Summary) >> endobj\n\
trailer << /Root 1 0 R /Info 5 0 R >>\n%%EOF\n";

        let mut ext_off = Pdf::default();
        let mut host = drin_ext::testing::host();
        ext_off
            .activate(&Settings(Json::object([("include_title_heading", Json::Bool(false))])), &mut host.context())
            .unwrap();
        let dec_off = ext_off.decode("pdf", pdf_with_title, &mut host.context()).unwrap();
        assert_eq!(dec_off.title.as_deref(), Some("Annual Summary"));
        assert!(!dec_off.text.starts_with("# Annual Summary"));

        let mut ext_on = Pdf::default();
        ext_on
            .activate(&Settings(Json::object([("include_title_heading", Json::Bool(true))])), &mut host.context())
            .unwrap();
        let dec_on = ext_on.decode("pdf", pdf_with_title, &mut host.context()).unwrap();
        assert!(dec_on.text.starts_with("# Annual Summary\n\n"), "got: {:?}", dec_on.text);
        assert!(dec_on.text.contains("Body paragraph."));

        // Unknown codec & cancellation paths.
        assert!(ext_on.decode("djvu", pdf_with_title, &mut host.context()).is_err());
        assert!(ext_on.encode("djvu", "hi", &mut host.context()).is_err());
        host.fake.cancelled = true;
        assert!(ext_on.decode("pdf", pdf_with_title, &mut host.context()).unwrap_err().message.contains("cancelled"));
        assert!(ext_on.encode("pdf", "hi", &mut host.context()).unwrap_err().message.contains("cancelled"));
    }
}
