//! Built-in binary document codecs (`drin.office` for DOCX/ODT/RTF, `drin.pdf` for PDF).
//!
//! Disabled by default until enabled in Settings / Extensions panel (`builtins::sync_registry`).
//! All parsing/encoding is pure Rust (`unsafe` forbidden), bomb-bounded, and GUI-free.

#[cfg(feature = "office")]
pub mod docx;
#[cfg(feature = "office")]
pub mod docx_rich;
#[cfg(feature = "pdf")]
mod jpx;
#[cfg(feature = "office")]
pub mod model;
#[cfg(feature = "office")]
pub mod odt;
#[cfg(feature = "office")]
pub mod odt_rich;
#[cfg(feature = "pdf")]
mod pdf_crypto;
#[cfg(feature = "pdf")]
pub mod pdf_doc;
#[cfg(feature = "pdf")]
pub mod pdf_extract;
#[cfg(feature = "pdf")]
pub mod pdf_incremental;
#[cfg(feature = "pdf")]
pub mod pdf_lazy;
#[cfg(feature = "pdf")]
pub mod pdf_parser;
#[cfg(feature = "pdf")]
pub mod pdf_writer;
#[cfg(feature = "office")]
pub mod pptx;
pub mod rich;
#[cfg(feature = "office")]
pub mod rtf;
#[cfg(feature = "office")]
pub mod rtf_rich;
#[cfg(feature = "office")]
pub mod xlsx;
#[cfg(feature = "office")]
pub mod xlsx_workbook;
#[cfg(feature = "office")]
pub mod xml;
#[cfg(feature = "office")]
pub mod zip_io;

use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

static OFFICE_ENABLED: AtomicBool = AtomicBool::new(false);
static PDF_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecDecoded {
    pub text: String,
    pub lossy: bool,
    pub warnings: Vec<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinCodec {
    pub id: &'static str,
    pub builtin_id: &'static str,
    pub name: &'static str,
    pub extension_name: &'static str,
    pub text_format: &'static str,
    pub encode: bool,
}

// File type recognition must survive disabling a feature. A disabled codec
// must never turn a binary document into a raw-text save target.
const BUILTINS: &[BuiltinCodec] = &[
    BuiltinCodec {
        id: "docx",
        builtin_id: "drin.office",
        name: "Word Document",
        extension_name: "Office Documents",
        text_format: "markdown",
        encode: true,
    },
    BuiltinCodec {
        id: "odt",
        builtin_id: "drin.office",
        name: "OpenDocument Text",
        extension_name: "Office Documents",
        text_format: "markdown",
        encode: true,
    },
    BuiltinCodec {
        id: "rtf",
        builtin_id: "drin.office",
        name: "Rich Text Format",
        extension_name: "Office Documents",
        text_format: "markdown",
        encode: true,
    },
    BuiltinCodec {
        id: "xlsx",
        builtin_id: "drin.office",
        name: "Excel Workbook",
        extension_name: "Office Documents",
        text_format: "markdown",
        encode: false,
    },
    BuiltinCodec {
        id: "pptx",
        builtin_id: "drin.office",
        name: "PowerPoint Presentation",
        extension_name: "Office Documents",
        text_format: "markdown",
        encode: false,
    },
    BuiltinCodec {
        id: "pdf",
        builtin_id: "drin.pdf",
        name: "PDF Document",
        extension_name: "PDF Documents",
        text_format: "markdown",
        encode: true,
    },
];
fn builtin(ext: &str) -> Option<BuiltinCodec> {
    BUILTINS.iter().copied().find(|c| c.id.eq_ignore_ascii_case(ext))
}

/// Updates which built-in binary codecs are active (called by `app_ui::builtins::sync_registry`).
pub fn set_enabled(office: bool, pdf: bool) {
    OFFICE_ENABLED.store(office, Ordering::Relaxed);
    PDF_ENABLED.store(pdf, Ordering::Relaxed);
}

/// Returns the enabled built-in codec matching `path`'s file extension, if any.
pub fn enabled_for_path(path: &Path) -> Option<BuiltinCodec> {
    enabled_for_extension(path.extension()?.to_str()?)
}

/// Resolution is shared by disk open and crash recovery, which has no trusted path.
pub fn enabled_for_extension(ext: &str) -> Option<BuiltinCodec> {
    let codec = builtin(ext)?;
    let enabled = match codec.builtin_id {
        "drin.office" => cfg!(feature = "office") && OFFICE_ENABLED.load(Ordering::Relaxed),
        "drin.pdf" => cfg!(feature = "pdf") && PDF_ENABLED.load(Ordering::Relaxed),
        _ => false,
    };
    enabled.then_some(codec)
}

/// Unified native rich document payload decoded by `doc-codecs` (no Markdown flattening).
#[derive(Debug, Clone, PartialEq)]
pub enum NativeDocument {
    #[cfg(feature = "office")]
    Office(rich::RichDoc),
    #[cfg(feature = "office")]
    Workbook(xlsx_workbook::Workbook),
    #[cfg(feature = "office")]
    Presentation(pptx::Presentation),
    #[cfg(feature = "pdf")]
    Pdf(pdf_doc::PdfDocument),
}

#[cfg(any(feature = "office", feature = "pdf"))]
impl NativeDocument {
    pub fn memory_bytes(&self) -> usize {
        match self {
            #[cfg(feature = "office")]
            Self::Office(doc) => doc.memory_bytes(),
            #[cfg(feature = "office")]
            Self::Workbook(wb) => wb.memory_bytes(),
            #[cfg(feature = "office")]
            Self::Presentation(pres) => pres.memory_bytes(),
            #[cfg(feature = "pdf")]
            Self::Pdf(pdf) => pdf.memory_bytes(),
        }
    }

    pub fn to_markdown(&self) -> String {
        match self {
            #[cfg(feature = "office")]
            Self::Office(doc) => doc.to_markdown(),
            #[cfg(feature = "office")]
            Self::Workbook(wb) => wb.to_markdown(),
            #[cfg(feature = "office")]
            Self::Presentation(pres) => pres.to_markdown(),
            #[cfg(feature = "pdf")]
            Self::Pdf(pdf) => pdf.to_markdown(),
        }
    }

    /// Limit expanded text. Shared cells must be checked during expansion,
    /// since their combined output can dwarf the workbook itself.
    pub fn to_markdown_limited(&self, limit: usize, cancelled: &AtomicBool) -> Result<String, String> {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        #[cfg(feature = "office")]
        if let Self::Workbook(wb) = self {
            return wb.to_markdown_limited(limit, cancelled);
        }
        let text = self.to_markdown();
        if text.len() > limit {
            return Err("Document text exceeds the conversion size limit.".into());
        }
        Ok(text)
    }

    pub fn to_plain_text(&self) -> String {
        match self {
            #[cfg(feature = "office")]
            Self::Office(doc) => doc.to_plain_text(),
            #[cfg(feature = "office")]
            Self::Workbook(wb) => wb.sheet_to_csv(0),
            #[cfg(feature = "office")]
            Self::Presentation(pres) => pres.to_markdown(),
            #[cfg(feature = "pdf")]
            Self::Pdf(pdf) => pdf.to_plain_text(),
        }
    }

    pub fn warnings(&self) -> &[String] {
        match self {
            #[cfg(feature = "office")]
            Self::Office(doc) => &doc.warnings,
            #[cfg(feature = "office")]
            Self::Workbook(wb) => &wb.warnings,
            #[cfg(feature = "office")]
            Self::Presentation(pres) => &pres.warnings,
            #[cfg(feature = "pdf")]
            Self::Pdf(pdf) => &pdf.warnings,
        }
    }
}

/// Decodes a binary document directly into its format-native [`NativeDocument`] representation
/// (preserving embedded images, formatting, tables, spreadsheets, PDF visual display lists, etc.).
pub fn decode_native(codec_id: &str, bytes: &[u8]) -> Result<NativeDocument, String> {
    decode_native_limited(codec_id, bytes, usize::MAX)
}

/// Decode using the remaining model budget. Workbook and PDF decoders can
/// reject expansion while building the model. The caller charges the source.
pub fn decode_native_limited(codec_id: &str, bytes: &[u8], limit: usize) -> Result<NativeDocument, String> {
    let _ = (bytes, limit);
    match codec_id {
        #[cfg(feature = "office")]
        "docx" => docx_rich::decode_rich(bytes).map(NativeDocument::Office),
        #[cfg(feature = "office")]
        "odt" => odt_rich::decode_rich(bytes).map(NativeDocument::Office),
        #[cfg(feature = "office")]
        "rtf" => rtf_rich::decode_rich(bytes).map(NativeDocument::Office),
        #[cfg(feature = "office")]
        "xlsx" => xlsx_workbook::decode_workbook_limited(bytes, limit).map(NativeDocument::Workbook),
        #[cfg(feature = "office")]
        "pptx" => pptx::decode_presentation(bytes).map(NativeDocument::Presentation),
        #[cfg(feature = "pdf")]
        "pdf" => pdf_doc::decode_pdf_document_limited(bytes, limit).map(NativeDocument::Pdf),
        other => Err(format!("unknown native codec `{other}`")),
    }
}

/// Encodes a [`NativeDocument`] back to `target_codec_id`, preserving original archive/PDF bytes
/// when saving in the same native format (`original` supplied).
pub fn encode_native(target_codec_id: &str, doc: &NativeDocument, original: Option<&[u8]>) -> Result<Vec<u8>, String> {
    encode_native_limited(target_codec_id, doc, original, usize::MAX)
}

/// Bound intermediate Markdown during cross-format Save As. Native same-format
/// saves keep using the original container without flattening the model.
pub fn encode_native_limited(
    target_codec_id: &str,
    doc: &NativeDocument,
    original: Option<&[u8]>,
    text_limit: usize,
) -> Result<Vec<u8>, String> {
    let _ = (doc, original, text_limit);
    #[cfg(feature = "office")]
    let markdown = |other: &NativeDocument| {
        let text = other.to_markdown_limited(text_limit, &AtomicBool::new(false))?;
        model::check_conversion_budget(&text)?;
        Ok::<_, String>(text)
    };
    match (target_codec_id, doc) {
        #[cfg(feature = "office")]
        ("docx", NativeDocument::Office(rich)) => docx_rich::encode_rich_preserving(rich, original),
        #[cfg(feature = "office")]
        ("odt", NativeDocument::Office(rich)) => odt_rich::encode_rich_preserving(rich, original),
        #[cfg(feature = "office")]
        ("rtf", NativeDocument::Office(rich)) => rtf_rich::encode_rich(rich),
        #[cfg(all(feature = "office", feature = "pdf"))]
        ("pdf", NativeDocument::Office(rich)) => pdf_writer::encode_rich(rich),
        #[cfg(feature = "office")]
        ("xlsx", NativeDocument::Workbook(wb)) => xlsx_workbook::encode_workbook_preserving(wb, original),
        #[cfg(feature = "pdf")]
        ("pdf", NativeDocument::Pdf(pdf)) => pdf_incremental::save_pdf_preserving(pdf, original),
        // Cross-format conversions (e.g., PDF -> DOCX/ODT/RTF, Workbook -> DOCX/PDF):
        #[cfg(feature = "office")]
        ("docx", other) => docx_rich::encode_rich_fresh(&rich::RichDoc::from_markdown(&markdown(other)?)),
        #[cfg(feature = "office")]
        ("odt", other) => odt_rich::encode_rich_fresh(&rich::RichDoc::from_markdown(&markdown(other)?)),
        #[cfg(feature = "office")]
        ("rtf", other) => rtf_rich::encode_rich(&rich::RichDoc::from_markdown(&markdown(other)?)),
        #[cfg(all(feature = "office", feature = "pdf"))]
        ("pdf", other) => pdf_writer::encode(&markdown(other)?),
        (other, _) => Err(format!("unsupported native export target `{other}`")),
    }
}

/// Description for a disabled or unavailable binary format.
pub fn known_binary_extension(path: &Path) -> Option<String> {
    let codec = builtin(path.extension()?.to_str()?);
    codec.map(|c| format!("{} (.{})", c.name, c.id))
}

pub fn decode(codec_id: &str, bytes: &[u8]) -> Result<CodecDecoded, String> {
    let _ = bytes;
    match codec_id {
        #[cfg(feature = "office")]
        "docx" => docx::decode(bytes),
        #[cfg(feature = "office")]
        "odt" => odt::decode(bytes),
        #[cfg(feature = "office")]
        "rtf" => rtf::decode(bytes),
        #[cfg(feature = "office")]
        "xlsx" => xlsx::decode(bytes),
        #[cfg(feature = "office")]
        "pptx" => pptx::decode(bytes),
        #[cfg(feature = "pdf")]
        "pdf" => pdf_extract::decode(bytes),
        other => Err(format!("unknown built-in codec `{other}`")),
    }
}

pub fn encode(codec_id: &str, text: &str) -> Result<Vec<u8>, String> {
    encode_with_original(codec_id, text, None)
}

pub fn encode_with_original(codec_id: &str, text: &str, original: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let _ = (text, original);
    #[cfg(feature = "office")]
    if matches!(codec_id, "docx" | "odt" | "rtf" | "pdf") {
        model::check_conversion_budget(text)?;
    }
    match codec_id {
        #[cfg(feature = "office")]
        "docx" => docx::encode_preserving(text, original),
        #[cfg(feature = "office")]
        "odt" => odt::encode_preserving(text, original),
        #[cfg(feature = "office")]
        "rtf" => rtf::encode(text),
        #[cfg(feature = "pdf")]
        "pdf" => pdf_writer::encode(text),
        #[cfg(feature = "office")]
        "xlsx" => Err(String::from("Excel workbooks are read-only (use Save As to export as Markdown)")),
        #[cfg(feature = "office")]
        "pptx" => {
            Err(String::from("PowerPoint presentations are read-only (use Save As to export as Markdown or PDF)"))
        }
        other => Err(format!("unknown built-in codec `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "office")]
    #[test]
    fn markdown_conversion_limits_dense_input_and_unclosed_links_stay_literal() {
        assert!(model::check_conversion_budget(&"\n".repeat(1_000_000)).is_err());
        assert!(model::check_conversion_budget(&"*a*".repeat(500_000)).is_err());
        let unclosed = "[".repeat(64 * 1024);
        assert_eq!(model::parse_inlines(&unclosed), vec![model::Inline::Text(unclosed)]);
        assert!(model::check_conversion_budget("# Heading\n**Text**").is_ok());
    }

    #[cfg(not(all(feature = "office", feature = "pdf")))]
    #[test]
    fn disabled_features_retain_recognition_without_admitting_binary_as_text() {
        set_enabled(true, true);
        for (name, enabled) in
            [("docx", cfg!(feature = "office")), ("xlsx", cfg!(feature = "office")), ("pdf", cfg!(feature = "pdf"))]
        {
            let path = std::path::PathBuf::from(format!("report.{name}"));
            assert!(known_binary_extension(&path).is_some());
            assert_eq!(enabled_for_path(&path).is_some(), enabled);
        }
        set_enabled(false, false);
    }

    #[cfg(all(feature = "office", feature = "pdf"))]
    #[test]
    fn builtin_codecs_respect_enabled_flags_and_round_trip() {
        set_enabled(false, false);
        assert!(enabled_for_path(Path::new("report.docx")).is_none());
        assert!(enabled_for_path(Path::new("report.pdf")).is_none());
        assert!(enabled_for_extension("docx").is_none());
        assert_eq!(known_binary_extension(Path::new("report.DoCx")).as_deref(), Some("Word Document (.docx)"));
        assert!(known_binary_extension(Path::new("document.txt")).is_none());

        set_enabled(true, true);
        assert_eq!(enabled_for_path(Path::new("report.DOCX")).map(|c| c.id), Some("docx"));
        assert_eq!(enabled_for_path(Path::new("notes.odt")).map(|c| c.id), Some("odt"));
        assert_eq!(enabled_for_path(Path::new("memo.rtf")).map(|c| c.id), Some("rtf"));
        assert_eq!(enabled_for_path(Path::new("paper.pdf")).map(|c| c.id), Some("pdf"));

        let sample = "# Hello\n\nBuilt-in **codecs** work.\n";
        for id in ["docx", "odt", "rtf", "pdf"] {
            let bin = encode(id, sample).unwrap();
            let dec = decode(id, &bin).unwrap();
            assert!(!dec.lossy, "{id} should round-trip cleanly");
            assert!(dec.text.contains("Hello"), "{id}: {}", dec.text);
        }
        set_enabled(false, false);
    }

    #[cfg(feature = "office")]
    #[test]
    fn docx_emits_styles_numbering_tables_and_round_trips_ordered_lists_and_bold_italic() {
        let md = "# Title\n\nHello ***bold-italic*** and **bold**.\n\n1. First\n2. Second\n\n- Bullet A\n- Bullet B\n\n| H1 | H2 |\n| --- | --- |\n| a \\| b | c |\n";
        let bytes = docx::encode(md).unwrap();
        let mut zip = zip_io::ZipReader::parse(&bytes).unwrap();
        let styles = String::from_utf8(zip.read_entry("word/styles.xml").unwrap().unwrap()).unwrap();
        let numbering = String::from_utf8(zip.read_entry("word/numbering.xml").unwrap().unwrap()).unwrap();
        let doc_xml = String::from_utf8(zip.read_entry("word/document.xml").unwrap().unwrap()).unwrap();
        let ct = String::from_utf8(zip.read_entry("[Content_Types].xml").unwrap().unwrap()).unwrap();
        let rels = String::from_utf8(zip.read_entry("word/_rels/document.xml.rels").unwrap().unwrap()).unwrap();

        assert!(styles.contains("Heading1") && styles.contains("Quote") && styles.contains("Code"));
        assert!(numbering.contains(r#"w:numId="1""#) && numbering.contains(r#"w:numId="2""#));
        assert!(ct.contains("/word/styles.xml") && ct.contains("/word/numbering.xml"));
        assert!(rels.contains("styles.xml") && rels.contains("numbering.xml"));
        assert!(doc_xml.contains(r#"<w:numId w:val="2"/>"#), "ordered list should use numPr");
        assert!(!doc_xml.contains(">1. <"), "ordered list must not emit literal '1. '");
        assert!(
            doc_xml.contains("<w:tblBorders>") && doc_xml.contains("<w:tblGrid>") && doc_xml.contains("<w:tblHeader/>")
        );

        let dec = docx::decode(&bytes).unwrap();
        assert!(!dec.lossy);
        assert!(dec.text.contains("***bold-italic***"), "got: {}", dec.text);
        assert!(dec.text.contains("1. First\n2. Second"), "got: {}", dec.text);
        assert!(dec.text.contains("- Bullet A\n- Bullet B"), "got: {}", dec.text);
        assert!(dec.text.contains(r"| a \| b | c |"), "got: {}", dec.text);
    }

    #[cfg(feature = "office")]
    #[test]
    fn docx_decodes_localized_heading_styles_and_nested_tables_and_txbx() {
        let mut zip = zip_io::ZipWriter::new();
        zip.add_deflated(
            "word/styles.xml",
            br#"<w:styles><w:style w:type="paragraph" w:styleId="CustomH2"><w:name w:val="Custom Heading"/><w:pPr><w:outlineLvl w:val="1"/></w:pPr></w:style></w:styles>"#,
        );
        zip.add_deflated(
            "word/document.xml",
            br#"<w:document><w:body>
                <w:p><w:pPr><w:pStyle w:val="CustomH2"/></w:pPr><w:r><w:t>Localized Heading</w:t></w:r></w:p>
                <w:p><w:r><w:t>Outer </w:t></w:r><w:r><w:drawing><w:txbxContent><w:p><w:r><w:t>BoxText</w:t></w:r></w:p></w:txbxContent></w:drawing></w:r><w:r><w:t>After</w:t></w:r></w:p>
                <w:tbl>
                    <w:tr><w:tc><w:p><w:r><w:t>Col1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Col2</w:t></w:r></w:p></w:tc></w:tr>
                    <w:tr><w:tc><w:p><w:r><w:t>Val1</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:tc><w:tc><w:p><w:r><w:t>Val2</w:t></w:r></w:p></w:tc></w:tr>
                </w:tbl>
            </w:body></w:document>"#,
        );
        let dec = docx::decode(&zip.finish()).unwrap();
        assert!(dec.text.contains("## Localized Heading"), "got: {}", dec.text);
        assert!(dec.text.contains("Outer After"), "outer para must not be corrupted by txbxContent: {}", dec.text);
        assert!(dec.text.contains("BoxText"), "txbxContent text preserved: {}", dec.text);
        assert!(dec.text.contains("| Col1 | Col2 |"), "outer table intact: {}", dec.text);
        assert!(
            dec.text.contains("Val1 Inner") && dec.text.contains("Val2"),
            "nested table flattened cleanly: {}",
            dec.text
        );
    }

    #[cfg(feature = "office")]
    #[test]
    fn zip_reader_verifies_crc32_and_raises_max_entries() {
        assert_eq!(zip_io::MAX_ENTRIES, 4096);
        let mut w = zip_io::ZipWriter::new();
        w.add_stored("hello.txt", b"hello world");
        let mut data = w.finish();
        // Corrupt a byte in the stored payload ("hello world")
        let pos = data.windows(11).position(|win| win == b"hello world").unwrap();
        data[pos] ^= 0xFF;
        let mut reader = zip_io::ZipReader::parse(&data).unwrap();
        let err = reader.read_entry("hello.txt").unwrap_err();
        assert!(err.contains("CRC-32"), "expected CRC-32 error, got: {err}");
    }

    #[cfg(feature = "office")]
    #[test]
    fn odt_parses_automatic_styles_and_text_s_repeat_and_ordered_lists() {
        let mut zip = zip_io::ZipWriter::new();
        zip.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
        zip.add_deflated(
            "styles.xml",
            br#"<office:document-styles><office:styles>
                <style:style style:name="ParentBold" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
            </office:styles></office:document-styles>"#,
        );
        zip.add_deflated(
            "content.xml",
            br#"<office:document-content>
                <office:automatic-styles>
                    <style:style style:name="T1" style:family="text" style:parent-style-name="ParentBold"><style:text-properties fo:font-style="italic"/></style:style>
                    <style:style style:name="T2" style:family="text"><style:text-properties style:font-name="DejaVu Sans Mono"/></style:style>
                    <text:list-style style:name="L1"><text:list-level-style-number text:level="1" style:num-format="1"/></text:list-style>
                </office:automatic-styles>
                <office:body><office:text>
                    <text:p><text:span text:style-name="T1">Both</text:span><text:s text:c="3"/><text:span text:style-name="T2">mono</text:span></text:p>
                    <text:list text:style-name="L1">
                        <text:list-item><text:p>One</text:p></text:list-item>
                        <text:list-item><text:p>Two</text:p></text:list-item>
                    </text:list>
                </office:text></office:body>
            </office:document-content>"#,
        );
        let dec = odt::decode(&zip.finish()).unwrap();
        assert!(dec.text.contains("***Both***   `mono`"), "got: {}", dec.text);
        assert!(dec.text.contains("1. One\n2. Two"), "got: {}", dec.text);
    }

    #[cfg(feature = "office")]
    #[test]
    fn rtf_handles_cp1252_surrogate_pairs_and_tables() {
        // Surrogate pair round-trip (> U+FFFF)
        let md = "Emoji 🚀 and ***style***.\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let rtf_bytes = rtf::encode(md).unwrap();
        let dec = rtf::decode(&rtf_bytes).unwrap();
        assert!(dec.text.contains("🚀"), "surrogate pair must round-trip: {}", dec.text);
        assert!(dec.text.contains("***style***"), "bold-italic must round-trip: {}", dec.text);
        assert!(
            dec.text.contains("| A | B |") && dec.text.contains("| 1 | 2 |"),
            "RTF table must round-trip: {}",
            dec.text
        );

        // Full CP1252 0x80..=0x9F decoding
        let cp1252_rtf = br"{\rtf1\ansi \'80\'8a\'99\'9c\'9f\par}";
        let dec2 = rtf::decode(cp1252_rtf).unwrap();
        assert!(dec2.text.contains("€Š™œŸ"), "got: {}", dec2.text);
    }

    #[cfg(feature = "office")]
    #[test]
    fn markdown_ir_escapes_metachars_and_preserves_escaped_pipes_in_tables() {
        let doc = model::Doc {
            blocks: vec![
                model::Block::Paragraph(vec![model::Inline::Text("literal *star* and [bracket]".into())]),
                model::Block::Table {
                    headers: vec!["A|B".into(), "C".into()],
                    rows: vec![vec!["x|y".into(), "z".into()]],
                },
            ],
        };
        let md = model::doc_to_markdown(&doc);
        assert!(md.contains(r"| A\|B | C |"), "got: {md}");
        let reparsed = model::markdown_to_doc(&md);
        assert_eq!(reparsed, doc);
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_encrypt_check_is_trailer_only_and_respects_length_and_page_tree_order() {
        // Build a valid PDF where:
        // - Page 1 is obj 20 (contains literal "/Encrypt" and "endobj" inside compressed/uncompressed stream)
        // - Page 2 is obj 10 (lower object number than Page 1, to verify /Pages -> /Kids order!)
        let stream1 = b"BT /F1 12 Tf 50 700 Td (First /Encrypt endobj page) Tj ET";
        let stream2 = b"BT /F1 12 Tf 50 700 Td (Second page) Tj ET";
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offs = std::collections::BTreeMap::new();
        let mut add = |id: u32, body: &[u8]| {
            offs.insert(id, pdf.len());
            pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        };
        add(1, b"<< /Type /Catalog /Pages 2 0 R >>");
        add(2, b"<< /Type /Pages /Kids [20 0 R 10 0 R] /Count 2 >>");
        add(3, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>");
        add(10, b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /Contents 11 0 R >>");
        let mut s2 = format!("<< /Length {} >>\nstream\n", stream2.len()).into_bytes();
        s2.extend_from_slice(stream2);
        s2.extend_from_slice(b"\nendstream");
        add(11, &s2);
        add(20, b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /Contents 21 0 R >>");
        let mut s1 = format!("<< /Length {} >>\nstream\n", stream1.len()).into_bytes();
        s1.extend_from_slice(stream1);
        s1.extend_from_slice(b"\nendstream");
        add(21, &s1);

        let xref_off = pdf.len();
        pdf.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
        for (&id, &off) in &offs {
            pdf.extend_from_slice(format!("{id} 1\n{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 22 /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n").as_bytes(),
        );

        let dec = pdf_extract::decode(&pdf).unwrap();
        let p1 = dec.text.find("First /Encrypt endobj page").expect("page 1 missing");
        let p2 = dec.text.find("Second page").expect("page 2 missing");
        assert!(p1 < p2, "page tree order must put obj 20 before obj 10: {}", dec.text);

        // Now verify trailer /Encrypt IS rejected:
        let enc_pdf = b"%PDF-1.7\ntrailer << /Size 2 /Encrypt 2 0 R >>\n%%EOF\n";
        let err = pdf_extract::decode(enc_pdf).unwrap_err();
        assert!(err.contains("encrypted"), "got: {err}");
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_supports_xref_stream_objstm_png_predictor_filters_and_tounicode_cmap() {
        // Build a PDF 1.5 with:
        // - ObjStm (obj 4) holding Catalog (obj 1) and Pages (obj 2)
        // - Font (obj 3) with /ToUnicode CMap (obj 5) mapping <0001><0002><0003> -> "Hi!" and range <0010><0011> -> "AB"
        // - Page (obj 6) with Content stream (obj 7) encoded with [ /ASCII85Decode /FlateDecode ] and PNG Up predictor!
        // - XRef stream (obj 8) compressed with FlateDecode + PNG Up predictor!
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.5\n");
        let mut offs: Vec<(u32, usize)> = Vec::new();
        let push_obj = |pdf: &mut Vec<u8>, offs: &mut Vec<(u32, usize)>, id: u32, body: &[u8]| {
            offs.push((id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        };

        // Obj 3: Font with ToUnicode CMap
        push_obj(&mut pdf, &mut offs, 3, b"<< /Type /Font /Subtype /Type0 /ToUnicode 5 0 R >>");

        // Obj 4: ObjStm containing obj 1 (Catalog) and obj 2 (Pages)
        let obj1 = b"<< /Type /Catalog /Pages 2 0 R >>";
        let obj2 = b"<< /Type /Pages /Kids [6 0 R] /Count 1 >>";
        let hdr = format!("1 0 2 {} ", obj1.len());
        let mut stm_plain = hdr.as_bytes().to_vec();
        stm_plain.extend_from_slice(obj1);
        stm_plain.extend_from_slice(obj2);
        let stm_comp = miniz_oxide::deflate::compress_to_vec_zlib(&stm_plain, 6);
        let mut obj4 = format!(
            "<< /Type /ObjStm /N 2 /First {} /Length {} /Filter /FlateDecode >>\nstream\n",
            hdr.len(),
            stm_comp.len()
        )
        .into_bytes();
        obj4.extend_from_slice(&stm_comp);
        obj4.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offs, 4, &obj4);

        // Obj 5: ToUnicode CMap
        let cmap = b"beginbfchar\n<0001> <0048>\n<0002> <0069>\n<0003> <0021>\nendbfchar\nbeginbfrange\n<0010> <0011> <0041>\nendbfrange\n";
        let mut obj5 = format!("<< /Length {} >>\nstream\n", cmap.len()).into_bytes();
        obj5.extend_from_slice(cmap);
        obj5.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offs, 5, &obj5);

        // Obj 6: Page
        push_obj(
            &mut pdf,
            &mut offs,
            6,
            b"<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>",
        );

        // Obj 7: Content stream with ASCIIHexDecode -> FlateDecode filter array
        let content = b"BT /F1 12 Tf 50 700 Td <000100020003> Tj 25 0 Td <00100011> Tj ET";
        let c_flate = miniz_oxide::deflate::compress_to_vec_zlib(content, 6);
        let c_hex: String = c_flate.iter().map(|b| format!("{b:02X}")).collect();
        let c_hex_bytes = format!("{c_hex}>").into_bytes();
        let mut obj7 = format!("<< /Length {} /Filter [/ASCIIHexDecode /FlateDecode] >>\nstream\n", c_hex_bytes.len())
            .into_bytes();
        obj7.extend_from_slice(&c_hex_bytes);
        obj7.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offs, 7, &obj7);

        // Obj 8: XRef stream (W [1 2 1], Columns=4, PNG Up predictor = 12)
        let xref_off = pdf.len();
        let mut raw_rows: Vec<[u8; 4]> = vec![[0, 0, 0, 0]; 9];
        // obj 1 & 2 compressed inside obj 4
        raw_rows[1] = [2, 0, 4, 0];
        raw_rows[2] = [2, 0, 4, 1];
        for &(id, off) in &offs {
            let o = off as u16;
            raw_rows[id as usize] = [1, (o >> 8) as u8, (o & 0xFF) as u8, 0];
        }
        let xo = xref_off as u16;
        raw_rows[8] = [1, (xo >> 8) as u8, (xo & 0xFF) as u8, 0];

        // Apply PNG Up predictor (filter byte = 2)
        let mut predicted = Vec::new();
        let mut prev = [0u8; 4];
        for row in &raw_rows {
            predicted.push(2); // PNG Up
            for i in 0..4 {
                predicted.push(row[i].wrapping_sub(prev[i]));
            }
            prev = *row;
        }
        let xref_comp = miniz_oxide::deflate::compress_to_vec_zlib(&predicted, 6);
        let mut obj8 = format!(
            "<< /Type /XRef /Size 9 /Root 1 0 R /W [1 2 1] /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4 >> /Length {} >>\nstream\n",
            xref_comp.len()
        )
        .into_bytes();
        obj8.extend_from_slice(&xref_comp);
        obj8.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offs, 8, &obj8);

        pdf.extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());

        let dec = pdf_extract::decode(&pdf).unwrap();
        assert!(dec.text.contains("Hi! AB"), "ToUnicode + ObjStm + XRef + PNG predictor failed: {}", dec.text);
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_writer_strips_markdown_and_warns_on_non_winansi_chars() {
        let md = "# Heading\n\n*italic* and [Drin](https://example.com) and 日本語\n\n- bullet item\n\n> quoted text\n\n| K | V |\n| --- | --- |\n| 1 | 2 |\n";
        let (bytes, warnings) = pdf_writer::encode_with_warnings(md).unwrap();
        assert!(!warnings.is_empty(), "expected WinAnsi transliteration warning");
        assert!(warnings[0].contains("WinAnsi"), "got: {:?}", warnings);

        let dec = pdf_extract::decode(&bytes).unwrap();
        assert!(dec.lossy, "PDF with WinAnsi replacements should flag lossy");
        assert!(!dec.warnings.is_empty(), "decoded PDF should surface encode warning");
        assert!(dec.text.contains("italic and Drin (https://example.com)"), "got: {}", dec.text);
        assert!(dec.text.contains("• bullet item"), "got: {}", dec.text);
        assert!(dec.text.contains("quoted text"), "got: {}", dec.text);
        assert!(!dec.text.contains("*italic*") && !dec.text.contains("[Drin]("), "raw MD leaked: {}", dec.text);
    }

    #[cfg(feature = "office")]
    #[test]
    fn docx_encode_preserving_keeps_media_and_sectpr() {
        let mut zip = zip_io::ZipWriter::new();
        let fake_png = b"\x89PNG\r\n\x1a\nFAKE_IMAGE_PAYLOAD";
        let custom_styles = br#"<w:styles><w:style w:styleId="CustomCorporate"/></w:styles>"#;
        let header_xml = br#"<w:hdr><w:p><w:r><w:t>Confidential Header</w:t></w:r></w:p></w:hdr>"#;
        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><w:body><w:p><w:r><w:t>Original body</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rId7"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:bottom="1440"/></w:sectPr></w:body></w:document>"#;
        let rels_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#;

        zip.add_deflated("[Content_Types].xml", b"<Types/>");
        zip.add_deflated("word/document.xml", doc_xml);
        zip.add_deflated("word/styles.xml", custom_styles);
        zip.add_deflated("word/header1.xml", header_xml);
        zip.add_deflated("word/_rels/document.xml.rels", rels_xml);
        zip.add_stored("word/media/image1.png", fake_png);
        let original = zip.finish();

        let patched = encode_with_original(
            "docx",
            "# Updated Title\n\nEdited paragraph with [link](https://drin.dev).\n",
            Some(&original),
        )
        .unwrap();

        let mut out_zip = zip_io::ZipReader::parse(&patched).unwrap();
        assert_eq!(out_zip.read_entry("word/media/image1.png").unwrap().as_deref(), Some(fake_png.as_slice()));
        assert_eq!(out_zip.read_entry("word/styles.xml").unwrap().as_deref(), Some(custom_styles.as_slice()));
        assert_eq!(out_zip.read_entry("word/header1.xml").unwrap().as_deref(), Some(header_xml.as_slice()));

        let patched_doc = String::from_utf8(out_zip.read_entry("word/document.xml").unwrap().unwrap()).unwrap();
        assert!(patched_doc.contains("xmlns:wp="), "original namespaces preserved: {patched_doc}");
        assert!(
            patched_doc.contains(r#"<w:sectPr><w:headerReference w:type="default" r:id="rId7"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:bottom="1440"/></w:sectPr>"#),
            "trailing sectPr must be preserved: {patched_doc}"
        );
        assert!(patched_doc.contains("Updated Title"), "new heading written: {patched_doc}");
        assert!(!patched_doc.contains("Original body"), "old body replaced: {patched_doc}");

        let patched_rels =
            String::from_utf8(out_zip.read_entry("word/_rels/document.xml.rels").unwrap().unwrap()).unwrap();
        assert!(patched_rels.contains("header1.xml"), "existing header rel preserved: {patched_rels}");
        assert!(patched_rels.contains("https://drin.dev"), "new hyperlink rel added: {patched_rels}");

        let dec = decode("docx", &patched).unwrap();
        assert!(dec.text.contains("# Updated Title"), "got: {}", dec.text);
        assert!(dec.text.contains("[link](https://drin.dev)"), "got: {}", dec.text);
    }

    #[cfg(feature = "office")]
    #[test]
    fn odt_encode_preserving_keeps_pictures_and_automatic_styles() {
        let mut zip = zip_io::ZipWriter::new();
        let fake_img = b"\xFF\xD8\xFF\xE0FAKE_JPEG_DATA";
        let manifest =
            br#"<manifest:manifest><manifest:file-entry manifest:full-path="Pictures/photo.jpg"/></manifest:manifest>"#;
        let orig_content = br#"<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:custom="urn:example:custom"><office:automatic-styles><style:style style:name="CustomAuto1" style:family="paragraph"/></office:automatic-styles><office:body><office:text><text:p>Old ODT body</text:p></office:text></office:body></office:document-content>"#;

        zip.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
        zip.add_deflated("META-INF/manifest.xml", manifest);
        zip.add_stored("Pictures/photo.jpg", fake_img);
        zip.add_deflated("content.xml", orig_content);
        let original = zip.finish();

        let patched = encode_with_original("odt", "## Revised Section\n\nFresh content.\n", Some(&original)).unwrap();

        let mut out_zip = zip_io::ZipReader::parse(&patched).unwrap();
        let first_entry = out_zip.entries().first().unwrap();
        assert_eq!(first_entry.name, "mimetype");
        assert_eq!(first_entry.method, 0, "ODT mimetype must remain uncompressed first");
        assert_eq!(out_zip.read_entry("Pictures/photo.jpg").unwrap().as_deref(), Some(fake_img.as_slice()));
        assert_eq!(out_zip.read_entry("META-INF/manifest.xml").unwrap().as_deref(), Some(manifest.as_slice()));

        let patched_content = String::from_utf8(out_zip.read_entry("content.xml").unwrap().unwrap()).unwrap();
        assert!(patched_content.contains("CustomAuto1"), "automatic-styles preserved: {patched_content}");
        assert!(patched_content.contains("xmlns:custom="), "namespaces preserved: {patched_content}");
        assert!(patched_content.contains("Revised Section"), "new body written: {patched_content}");
        assert!(!patched_content.contains("Old ODT body"), "old body replaced: {patched_content}");

        let dec = decode("odt", &patched).unwrap();
        assert!(dec.text.contains("## Revised Section"), "got: {}", dec.text);
        assert!(dec.text.contains("Fresh content."), "got: {}", dec.text);
    }

    #[cfg(feature = "office")]
    #[test]
    fn xlsx_decode_reads_shared_strings_and_multiple_sheets() {
        let mut zip = zip_io::ZipWriter::new();
        zip.add_deflated(
            "xl/sharedStrings.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><sst count="4" uniqueCount="4">
                <si><t>Product</t></si>
                <si><t>Price</t></si>
                <si><r><t>Widget </t></r><r><t>Pro</t></r><rPh><t>ignored</t></rPh></si>
                <si><t>Region</t></si>
            </sst>"#,
        );
        zip.add_deflated(
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>
                <sheet name="Sales" sheetId="1" r:id="rId1"/>
                <sheet name="Summary" sheetId="2" r:id="rId2"/>
            </sheets></workbook>"#,
        );
        zip.add_deflated(
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships>
                <Relationship Id="rId1" Target="worksheets/sheet1.xml"/>
                <Relationship Id="rId2" Target="/xl/worksheets/sheet2.xml"/>
            </Relationships>"#,
        );
        zip.add_deflated(
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><worksheet><sheetData>
                <row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="s"><v>1</v></c></row>
                <row r="2"><c r="A2" t="s"><v>2</v></c><c r="C2"><v>49.99</v></c></row>
            </sheetData></worksheet>"#,
        );
        zip.add_deflated(
            "xl/worksheets/sheet2.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?><worksheet><sheetData>
                <row r="1"><c r="A1" t="s"><v>3</v></c><c r="B1" t="inlineStr"><is><t>Active</t></is></c></row>
                <row r="2"><c r="A2" t="inlineStr"><is><t>EMEA</t></is></c><c r="B2" t="b"><v>1</v></c></row>
            </sheetData></worksheet>"#,
        );

        let xlsx_bytes = zip.finish();
        set_enabled(true, false);
        let codec = enabled_for_path(Path::new("budget.XLSX")).expect("xlsx codec should be registered");
        assert_eq!(codec.id, "xlsx");
        assert!(!codec.encode, "xlsx codec must be read-only");
        set_enabled(false, false);

        let dec = decode("xlsx", &xlsx_bytes).unwrap();
        assert!(dec.lossy, "xlsx is a read-only lossy view");
        assert!(dec.text.contains("## Sales"), "missing Sales heading: {}", dec.text);
        assert!(dec.text.contains("| Product |  | Price |"), "sparse column B must stay aligned: {}", dec.text);
        assert!(dec.text.contains("| Widget Pro |  | 49.99 |"), "rich shared string + numeric cell: {}", dec.text);
        assert!(!dec.text.contains("ignored"), "phonetic rPh text must be skipped: {}", dec.text);
        assert!(dec.text.contains("## Summary"), "missing Summary heading: {}", dec.text);
        assert!(dec.text.contains("| Region | Active |"), "inlineStr header: {}", dec.text);
        assert!(dec.text.contains("| EMEA | TRUE |"), "inlineStr + bool cell: {}", dec.text);
        assert!(encode("xlsx", &dec.text).is_err(), "xlsx encoding must return read-only error");
    }
}
