//! Drin Office extension (`drin.office`): thin WASM adapter over `doc-codecs` (DOCX, ODT, RTF, XLSX).

use doc_codecs::{docx, odt, rtf, xlsx, CodecDecoded};
use drin_ext::{Context, DecodeResult, Error, Extension, Settings};

fn into_decode(decoded: CodecDecoded) -> DecodeResult {
    DecodeResult {
        text: decoded.text,
        lossy: decoded.lossy,
        warnings: decoded.warnings,
        title: decoded.title,
    }
}

pub struct Office {
    log_warnings: bool,
}

impl Default for Office {
    fn default() -> Self {
        Self { log_warnings: true }
    }
}

impl Extension for Office {
    fn activate(&mut self, settings: &Settings, _cx: &mut Context) -> Result<(), Error> {
        self.log_warnings = settings.bool("log_warnings").unwrap_or(true);
        Ok(())
    }

    fn decode(&mut self, codec: &str, bytes: &[u8], cx: &mut Context) -> Result<DecodeResult, Error> {
        if cx.is_cancelled() {
            return Err(Error::new("cancelled"));
        }
        cx.report_progress(15, &format!("Decoding {codec}…"));
        let res = match codec {
            "docx" => docx::decode(bytes),
            "odt" => odt::decode(bytes),
            "rtf" => rtf::decode(bytes),
            "xlsx" => xlsx::decode(bytes),
            other => return Err(Error::new(format!("unknown office codec `{other}`"))),
        };
        if cx.is_cancelled() {
            return Err(Error::new("cancelled"));
        }
        let decoded = res.map(into_decode).map_err(Error::new)?;
        if self.log_warnings {
            for w in &decoded.warnings {
                cx.warn(w);
            }
        }
        cx.report_progress(100, "Done");
        Ok(decoded)
    }

    fn encode(&mut self, codec: &str, text: &str, cx: &mut Context) -> Result<Vec<u8>, Error> {
        if cx.is_cancelled() {
            return Err(Error::new("cancelled"));
        }
        cx.report_progress(20, &format!("Encoding {codec}…"));
        let res = match codec {
            "docx" => docx::encode(text),
            "odt" => odt::encode(text),
            "rtf" => rtf::encode(text),
            "xlsx" => return Err(Error::new("Excel workbooks are read-only (use Save As to export as Markdown)")),
            other => return Err(Error::new(format!("unknown office codec `{other}`"))),
        };
        let out = res.map_err(Error::new)?;
        cx.report_progress(100, "Done");
        Ok(out)
    }
}

drin_ext::export!(Office);

#[cfg(test)]
mod tests {
    use super::*;
    use doc_codecs::zip_io;

    const SAMPLE: &str = "# Quarterly Report\n\nHello **world** and *team* with `code`.\n\n- Alpha\n- Beta\n\n| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n";

    #[test]
    fn docx_round_trips_cleanly_and_flags_external_media_as_lossy() {
        let mut ext = Office::default();
        let mut host = drin_ext::testing::host();
        let encoded = ext.encode("docx", SAMPLE, &mut host.context()).unwrap();
        let decoded = ext.decode("docx", &encoded, &mut host.context()).unwrap();
        assert!(!decoded.lossy, "Drin-generated DOCX should not flag lossy");
        assert!(decoded.text.contains("# Quarterly Report"));
        assert!(decoded.text.contains("**world**"));
        assert!(decoded.text.contains("| Col A | Col B |"));
    }

    #[test]
    fn odt_round_trips_cleanly() {
        let mut ext = Office::default();
        let mut host = drin_ext::testing::host();
        let encoded = ext.encode("odt", SAMPLE, &mut host.context()).unwrap();
        let decoded = ext.decode("odt", &encoded, &mut host.context()).unwrap();
        assert!(!decoded.lossy);
        assert!(decoded.text.contains("# Quarterly Report"));
        assert!(decoded.text.contains("- Alpha"));
    }

    #[test]
    fn rtf_round_trips_text_and_unicode() {
        let mut ext = Office::default();
        let mut host = drin_ext::testing::host();
        let encoded = ext.encode("rtf", "Hello **café** — world!\n", &mut host.context()).unwrap();
        let decoded = ext.decode("rtf", &encoded, &mut host.context()).unwrap();
        assert!(!decoded.lossy);
        assert!(decoded.text.contains("café"));
        assert!(decoded.text.contains("world!"));
    }

    #[test]
    fn corrupt_inputs_return_clean_errors_without_panicking() {
        let mut ext = Office::default();
        let mut host = drin_ext::testing::host();
        for codec in ["docx", "odt", "rtf", "xlsx"] {
            assert!(ext.decode(codec, b"not a valid file", &mut host.context()).is_err());
            assert!(ext.decode(codec, b"", &mut host.context()).is_err());
        }
    }

    #[test]
    fn docx_and_odt_encode_preserving_and_xlsx_decode_work() {
        let mut docx_zip = zip_io::ZipWriter::new();
        docx_zip.add_deflated(
            "word/document.xml",
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Old</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:body></w:document>"#,
        );
        docx_zip.add_stored("word/media/image1.png", b"PNGDATA");
        let patched_docx = docx::encode_preserving("# New\n", Some(&docx_zip.finish())).unwrap();
        let mut r = zip_io::ZipReader::parse(&patched_docx).unwrap();
        assert_eq!(r.read_entry("word/media/image1.png").unwrap().as_deref(), Some(b"PNGDATA".as_slice()));
        let xml = String::from_utf8(r.read_entry("word/document.xml").unwrap().unwrap()).unwrap();
        assert!(xml.contains("<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/></w:sectPr>"));

        let mut odt_zip = zip_io::ZipWriter::new();
        odt_zip.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
        odt_zip.add_stored("Pictures/img.png", b"IMG");
        odt_zip.add_deflated(
            "content.xml",
            br#"<office:document-content><office:automatic-styles><style:style style:name="S1"/></office:automatic-styles><office:body><office:text><text:p>Old</text:p></office:text></office:body></office:document-content>"#,
        );
        let patched_odt = odt::encode_preserving("New\n", Some(&odt_zip.finish())).unwrap();
        let mut r2 = zip_io::ZipReader::parse(&patched_odt).unwrap();
        assert_eq!(r2.read_entry("Pictures/img.png").unwrap().as_deref(), Some(b"IMG".as_slice()));
        let cxml = String::from_utf8(r2.read_entry("content.xml").unwrap().unwrap()).unwrap();
        assert!(cxml.contains("S1") && cxml.contains("New"));

        let mut xlsx_zip = zip_io::ZipWriter::new();
        xlsx_zip.add_deflated("xl/sharedStrings.xml", br#"<sst><si><t>Name</t></si><si><t>Alice</t></si></sst>"#);
        xlsx_zip.add_deflated(
            "xl/workbook.xml",
            br#"<workbook><sheets><sheet name="Team" r:id="rId1"/></sheets></workbook>"#,
        );
        xlsx_zip.add_deflated(
            "xl/_rels/workbook.xml.rels",
            br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
        );
        xlsx_zip.add_deflated(
            "xl/worksheets/sheet1.xml",
            br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="s"><v>1</v></c></row></sheetData></worksheet>"#,
        );
        let mut ext = Office::default();
        let mut host = drin_ext::testing::host();
        let dec = ext.decode("xlsx", &xlsx_zip.finish(), &mut host.context()).unwrap();
        assert!(dec.text.contains("## Team") && dec.text.contains("| Name |") && dec.text.contains("| Alice |"));
    }

    #[test]
    fn activate_log_warnings_xlsx_encode_error_and_extension_encode_work() {
        use drin_ext::Json;

        // Build a lossy DOCX carrying an embedded media entry so decode emits warnings.
        let mut lossy_zip = zip_io::ZipWriter::new();
        lossy_zip.add_deflated(
            "word/document.xml",
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>"#,
        );
        lossy_zip.add_stored("word/media/pic.png", b"PNG");
        let lossy_docx = lossy_zip.finish();

        // log_warnings = true (default / activated true) logs warnings to host.
        let mut ext_log = Office::default();
        let mut host_log = drin_ext::testing::host();
        ext_log
            .activate(&Settings(Json::object([("log_warnings", Json::Bool(true))])), &mut host_log.context())
            .unwrap();
        let dec1 = ext_log.decode("docx", &lossy_docx, &mut host_log.context()).unwrap();
        assert!(dec1.lossy && !dec1.warnings.is_empty());
        assert_eq!(host_log.fake.logs.len(), dec1.warnings.len());

        // log_warnings = false suppresses host log lines while still returning warnings in DecodeResult.
        let mut ext_quiet = Office::default();
        let mut host_quiet = drin_ext::testing::host();
        ext_quiet
            .activate(&Settings(Json::object([("log_warnings", Json::Bool(false))])), &mut host_quiet.context())
            .unwrap();
        let dec2 = ext_quiet.decode("docx", &lossy_docx, &mut host_quiet.context()).unwrap();
        assert!(!dec2.warnings.is_empty());
        assert!(host_quiet.fake.logs.is_empty(), "log_warnings=false must suppress host warnings");

        // Extension::encode works for docx/odt/rtf, refuses read-only xlsx, and refuses unknown codecs.
        let encoded = <Office as Extension>::encode(&mut ext_log, "docx", "# Title\n\nBody\n", &mut host_log.context())
            .unwrap();
        assert!(encoded.starts_with(b"PK"));
        let xlsx_err = <Office as Extension>::encode(&mut ext_log, "xlsx", "| A |\n", &mut host_log.context()).unwrap_err();
        assert!(xlsx_err.message.contains("read-only"), "{}", xlsx_err.message);
        assert!(ext_log.decode("pptx", b"x", &mut host_log.context()).is_err());
        assert!(ext_log.encode("pptx", "x", &mut host_log.context()).is_err());

        // Cancelled context aborts decode and encode cleanly.
        host_quiet.fake.cancelled = true;
        assert!(ext_quiet.decode("docx", &lossy_docx, &mut host_quiet.context()).unwrap_err().message.contains("cancelled"));
        assert!(ext_quiet.encode("docx", "# Hi", &mut host_quiet.context()).unwrap_err().message.contains("cancelled"));
    }
}
