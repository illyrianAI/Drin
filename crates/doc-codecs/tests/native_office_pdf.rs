//! End-to-end codec tests for native rich Office (DOCX/ODT/RTF), Excel Workbook (XLSX),
//! visual PDF display-list decoding, and ISO 32000 non-destructive PDF Incremental Updates.

#![cfg(any(feature = "pdf", feature = "office"))]
use doc_codecs::rich::{RichBlock, RichRun, RunStyle, TextAlign};
#[cfg(feature = "office")]
use doc_codecs::{docx_rich, odt_rich, rtf_rich, xlsx_workbook, zip_io};
#[cfg(feature = "pdf")]
use doc_codecs::{
    pdf_doc, pdf_incremental, pdf_writer,
    rich::{RichDoc, RichImage, RichTableCell},
};

/// Builds a real valid 2x2 RGBA PNG using pure-Rust uncompressed zlib + CRC32 (zero external deps).
fn tiny_png() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                let m = (c & 1).wrapping_neg();
                c = (c >> 1) ^ (0xEDB8_8320 & m);
            }
        }
        !c
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(tag);
        out.extend_from_slice(payload);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&2u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &ihdr);
    let raw = [
        0u8, 255, 0, 0, 255, 0, 255, 0, 255, // row 0
        0u8, 0, 0, 255, 255, 255, 255, 0, 255, // row 1
    ];
    let len = raw.len() as u16;
    let mut idat = vec![0x78, 0x01, 0x01];
    idat.extend_from_slice(&len.to_le_bytes());
    idat.extend_from_slice(&(!len).to_le_bytes());
    idat.extend_from_slice(&raw);
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());
    chunk(&mut png, b"IDAT", &idat);
    chunk(&mut png, b"IEND", &[]);
    png
}

/// Minimal valid 1x1 baseline SOF0 grayscale JPEG (parses cleanly in `zune-jpeg` & PDF viewers).
#[cfg(feature = "pdf")]
fn tiny_jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x48, 0x00, 0x48,
        0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09,
        0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F,
        0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29,
        0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF,
        0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0xFF, 0xC4,
        0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x7F, 0x00, 0xFF, 0xD9,
    ]
}

#[cfg(feature = "office")]
#[test]
fn docx_rich_round_trips_anchored_images_styles_tables_headers_and_skips_mc_fallback() {
    let png = tiny_png();
    let mut z = zip_io::ZipWriter::new();
    z.add_deflated(
        "[Content_Types].xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
</Types>"#,
    );
    z.add_deflated(
        "word/_rels/document.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/photo.png"/>
  <Relationship Id="rIdLink1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://drin.dev" TargetMode="External"/>
</Relationships>"#,
    );
    z.add_deflated(
        "word/document.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/><w:jc w:val="center"/></w:pPr>
      <w:r><w:t>Annual Report</w:t></w:r>
    </w:p>
    <w:p>
      <mc:AlternateContent>
        <mc:Choice Requires="wps"><w:r><w:t>PrimaryChoice</w:t></w:r></mc:Choice>
        <mc:Fallback><w:r><w:t>DuplicateFallback</w:t></w:r></mc:Fallback>
      </mc:AlternateContent>
    </w:p>
    <w:p>
      <w:r><w:drawing><wp:inline><wp:extent cx="1828800" cy="914400"/><wp:docPr id="1" name="Photo" descr="Hero banner"/><a:graphic><a:graphicData><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="rIdImg1"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>
    </w:p>
    <w:p>
      <w:hyperlink r:id="rIdLink1"><w:r><w:rPr><w:b/><w:u w:val="single"/></w:rPr><w:t>Visit Drin</w:t></w:r></w:hyperlink>
    </w:p>
    <w:tbl>
      <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>Summary</w:t></w:r></w:p></w:tc></w:tr>
      <w:tr><w:tc><w:p><w:r><w:t>Metric</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>99%</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
    <w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr>
  </w:body>
</w:document>"#,
    );
    z.add_stored("word/media/photo.png", &png);
    z.add_deflated(
        "word/header1.xml",
        br#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Confidential Header</w:t></w:r></w:p></w:hdr>"#,
    );
    z.add_deflated(
        "word/footer1.xml",
        br#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Page Footer</w:t></w:r></w:p></w:ftr>"#,
    );
    z.add_deflated(
        "word/footnotes.xml",
        br#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:id="1"><w:p><w:r><w:t>Footnote explanation</w:t></w:r></w:p></w:footnote></w:footnotes>"#,
    );
    let orig = z.finish();

    let mut rich = docx_rich::decode_rich(&orig).expect("decode rich docx");
    let plain = rich.to_plain_text();
    assert!(plain.contains("Annual Report"));
    assert!(plain.contains("PrimaryChoice"), "mc:Choice must be extracted");
    assert!(!plain.contains("DuplicateFallback"), "mc:Fallback must be skipped to prevent text duplication");
    assert_eq!(rich.media.len(), 1);
    assert_eq!(rich.media[0].bytes.as_slice(), png);
    assert!(
        rich.blocks.iter().any(|b| matches!(b, RichBlock::Image(_))),
        "embedded image must appear as RichBlock::Image"
    );
    assert!(rich.blocks.iter().any(|b| matches!(b, RichBlock::PageBreak)), "page break must be decoded");
    assert_eq!(rich.headers, vec!["Confidential Header"]);
    assert_eq!(rich.footers, vec!["Page Footer"]);
    assert_eq!(rich.footnotes, vec!["Footnote explanation"]);

    // Edit document and save preserving original container
    rich.blocks.push(RichBlock::Paragraph {
        align: TextAlign::Left,
        runs: vec![RichRun::plain("Added in Drin native Office editor.")],
    });
    let saved = docx_rich::encode_rich_preserving(&rich, Some(&orig)).expect("save preserving docx");

    // Verify ZIP entries, anchored <w:drawing>, <w:sectPr>, and round-trip decode
    let mut zr = zip_io::ZipReader::parse(&saved).expect("valid zip");
    let doc_xml = String::from_utf8(zr.read_entry("word/document.xml").unwrap().unwrap()).unwrap();
    assert!(doc_xml.contains("<w:drawing>"), "image must stay anchored in <w:drawing>, not orphaned");
    assert!(doc_xml.contains("<a:blip r:embed="), "blip relationship must be wired");
    assert!(doc_xml.contains("<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/></w:sectPr>"));
    assert!(doc_xml.contains("Added in Drin native Office editor."));

    let redecoded = docx_rich::decode_rich(&saved).expect("re-decode saved docx");
    assert_eq!(redecoded.media.len(), 1);
    assert_eq!(redecoded.media[0].bytes.as_slice(), png);
    assert!(redecoded.blocks.iter().any(|b| matches!(b, RichBlock::Image(_))));
    assert!(redecoded.to_plain_text().contains("Added in Drin native Office editor."));
}

#[cfg(feature = "office")]
#[test]
fn odt_rich_round_trips_anchored_images_repeated_cells_and_injects_auto_styles() {
    let png = tiny_png();
    let mut z = zip_io::ZipWriter::new();
    z.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
    z.add_deflated(
        "META-INF/manifest.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
  <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
  <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#,
    );
    z.add_stored("Pictures/logo.png", &png);
    z.add_deflated(
        "content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:xlink="http://www.w3.org/1999/xlink"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0">
  <office:automatic-styles><style:style style:name="OrigS1" style:family="text"/></office:automatic-styles>
  <office:body><office:text>
    <text:h text:outline-level="1">ODT Title</text:h>
    <text:p><draw:frame svg:width="2in"><draw:image xlink:href="Pictures/logo.png"/></draw:frame></text:p>
    <table:table><table:table-row><table:table-cell table:number-columns-repeated="3"><text:p>Rep</text:p></table:table-cell></table:table-row></table:table>
  </office:text></office:body>
</office:document-content>"#,
    );
    let orig = z.finish();

    let mut rich = odt_rich::decode_rich(&orig).expect("decode odt rich");
    assert_eq!(rich.media.len(), 1);
    assert!(rich.blocks.iter().any(|b| matches!(b, RichBlock::Image(_))));
    let table_cols = rich
        .blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Table { rows } => Some(rows[0].len()),
            _ => None,
        })
        .unwrap_or(0);
    assert_eq!(table_cols, 3, "table:number-columns-repeated=3 must expand to 3 cells");

    rich.blocks.push(RichBlock::Paragraph {
        align: TextAlign::Left,
        runs: vec![RichRun::styled("Bold Note", RunStyle { bold: true, ..Default::default() })],
    });
    let saved = odt_rich::encode_rich_preserving(&rich, Some(&orig)).expect("save odt preserving");
    let mut zr = zip_io::ZipReader::parse(&saved).unwrap();
    let content_xml = String::from_utf8(zr.read_entry("content.xml").unwrap().unwrap()).unwrap();
    assert!(content_xml.contains("OrigS1"), "original automatic-styles preserved");
    assert!(content_xml.contains("DrinBold"), "Drin automatic styles injected");
    assert!(content_xml.contains("<draw:frame") && content_xml.contains("<draw:image"));

    let redecoded = odt_rich::decode_rich(&saved).expect("re-decode odt");
    assert_eq!(redecoded.media.len(), 1);
    assert_eq!(redecoded.media[0].bytes.as_slice(), png);
    assert!(redecoded.to_plain_text().contains("Bold Note"));
}

#[cfg(feature = "office")]
#[test]
fn rtf_rich_round_trips_headings_links_and_embedded_pngblip() {
    let png = tiny_png();
    let hex: String = png.iter().map(|b| format!("{b:02x}")).collect();
    let rtf_src = format!(
        r#"{{\rtf1\ansi\deff0 {{\fs36 Big Title\par}} {{\field{{\*\fldinst HYPERLINK "https://drin.dev"}}{{\fldrslt Drin Home}}}}\par {{\pict\pngblip\picw2\pich2 {hex}}}\par \page Second page\par}}"#
    );
    let rich = rtf_rich::decode_rich(rtf_src.as_bytes()).expect("decode rtf rich");
    assert!(rich.blocks.iter().any(|b| matches!(b, RichBlock::Heading { .. })));
    assert!(rich.blocks.iter().any(|b| matches!(b, RichBlock::Image(_))));
    assert!(rich.blocks.iter().any(|b| matches!(b, RichBlock::PageBreak)));
    assert_eq!(rich.media.len(), 1);
    assert_eq!(rich.media[0].bytes.as_slice(), png);

    let encoded = rtf_rich::encode_rich(&rich).expect("encode rtf rich");
    let redecoded = rtf_rich::decode_rich(&encoded).expect("re-decode rtf rich");
    assert_eq!(redecoded.media.len(), 1);
    assert_eq!(redecoded.media[0].bytes.as_slice(), png);
    assert!(redecoded.to_plain_text().contains("Big Title"));
    assert!(redecoded.to_plain_text().contains("Second page"));
}

#[cfg(feature = "office")]
#[test]
fn xlsx_workbook_decodes_dates_formulas_merges_media_and_saves_preserving() {
    let png = tiny_png();
    let mut z = zip_io::ZipWriter::new();
    z.add_deflated(
        "xl/styles.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1"><numFmt numFmtId="164" formatCode="$#,##0.00"/></numFmts>
  <cellXfs count="3">
    <xf numFmtId="0"/>
    <xf numFmtId="14"/>
    <xf numFmtId="164"/>
  </cellXfs>
</styleSheet>"#,
    );
    z.add_deflated(
        "xl/sharedStrings.xml",
        br#"<sst><si><t>Date</t></si><si><t>Revenue</t></si><si><t>Total</t></si></sst>"#,
    );
    z.add_deflated(
        "xl/workbook.xml",
        br#"<workbook><workbookPr date1904="0"/><sheets><sheet name="Q1" r:id="rId1"/></sheets></workbook>"#,
    );
    z.add_deflated(
        "xl/_rels/workbook.xml.rels",
        br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
    );
    z.add_deflated(
        "xl/worksheets/sheet1.xml",
        br#"<worksheet>
  <sheetData>
    <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
    <row r="2"><c r="A2" s="1"><v>45292</v></c><c r="B2" s="2"><v>1250.5</v></c></row>
    <row r="3"><c r="A3" t="s"><v>2</v></c><c r="B3"><f>SUM(B2:B2)</f><v>1250.5</v></c></row>
  </sheetData>
  <mergeCells count="1"><mergeCell ref="A4:B4"/></mergeCells>
</worksheet>"#,
    );
    z.add_stored("xl/media/chart1.png", &png);
    let orig = z.finish();

    let mut wb = xlsx_workbook::decode_workbook(&orig).expect("decode workbook");
    assert_eq!(wb.sheets.len(), 1);
    assert_eq!(wb.media.len(), 1);
    assert_eq!(wb.media[0].bytes.as_slice(), png);
    let s = &wb.sheets[0];
    assert_eq!(
        s.cell(1, 0).map(|c| c.display.as_str()),
        Some("2024-01-01"),
        "Excel serial 45292 must format as 2024-01-01"
    );
    assert_eq!(s.cell(1, 1).map(|c| c.display.as_str()), Some("$1,250.50"));
    assert_eq!(s.cell(2, 1).and_then(|c| c.formula.as_deref()), Some("SUM(B2:B2)"));
    assert_eq!(s.merges.len(), 1);

    // Edit cell B2 and add a new row, then save preserving styles & media!
    wb.sheets[0].set_cell(1, 1, "2000");
    wb.sheets[0].add_row();
    wb.sheets[0].set_cell(3, 0, "Updated");
    let saved = xlsx_workbook::encode_workbook_preserving(&wb, Some(&orig)).expect("save workbook");

    let mut zr = zip_io::ZipReader::parse(&saved).unwrap();
    assert_eq!(zr.read_entry("xl/media/chart1.png").unwrap().as_deref(), Some(png.as_slice()));
    assert!(zr.read_entry("xl/styles.xml").unwrap().is_some());

    let redecoded = xlsx_workbook::decode_workbook(&saved).expect("re-decode saved workbook");
    assert_eq!(redecoded.sheets[0].cell(1, 1).map(|c| c.display.as_str()), Some("$2,000.00"));
    assert_eq!(redecoded.sheets[0].cell(2, 1).and_then(|c| c.formula.as_deref()), Some("SUM(B2:B2)"));
    assert_eq!(redecoded.sheets[0].cell(3, 0).map(|c| c.display.as_str()), Some("Updated"));
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_doc_decodes_images_vectors_forms_links_outlines_and_incremental_save_preserves_original_bytes() {
    let jpeg = tiny_jpeg();
    // Build a real PDF containing:
    // - 1 JPEG image XObject (/Im1)
    // - 1 Form XObject (/Fm1) with vector rect + text
    // - 1 Clickable URI link annotation + 1 AcroForm text field
    // - 1 Outline bookmark
    let mut pdf = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");

    let add_obj = |buf: &mut Vec<u8>, offs: &mut Vec<usize>, num: usize, body: &[u8]| {
        offs.resize(num + 1, 0);
        offs[num] = buf.len();
        buf.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        buf.extend_from_slice(body);
        buf.extend_from_slice(b"\nendobj\n");
    };

    // 1: Catalog
    add_obj(&mut pdf, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R /Outlines 8 0 R >>");
    // 2: Pages
    add_obj(&mut pdf, &mut offsets, 2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    // 3: Page 1
    add_obj(
        &mut pdf,
        &mut offsets,
        3,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> /XObject << /Im1 5 0 R /Fm1 6 0 R >> >> /Contents 7 0 R /Annots [10 0 R 11 0 R] >>",
    );
    // 4: Font
    add_obj(&mut pdf, &mut offsets, 4, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    // 5: JPEG Image XObject
    let mut im_obj = format!(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpeg.len()
    )
    .into_bytes();
    im_obj.extend_from_slice(&jpeg);
    im_obj.extend_from_slice(b"\nendstream");
    add_obj(&mut pdf, &mut offsets, 5, &im_obj);
    // 6: Form XObject with vector rect and text
    let form_stream = b"0.9 0.9 0.9 rg 0 0 200 40 re f 0 0 0 rg BT /F1 12 Tf 10 15 Td (Inside Form XObject) Tj ET";
    let mut fm_obj = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 200 40] /Resources << /Font << /F1 4 0 R >> >> /Length {} >>\nstream\n",
        form_stream.len()
    )
    .into_bytes();
    fm_obj.extend_from_slice(form_stream);
    fm_obj.extend_from_slice(b"\nendstream");
    add_obj(&mut pdf, &mut offsets, 6, &fm_obj);
    // 7: Page Content stream placing /Im1, /Fm1, and native text
    let content = b"q 100 0 0 80 50 600 cm /Im1 Do Q\nq 1 0 0 1 50 500 cm /Fm1 Do Q\nBT /F1 16 Tf 50 720 Td (Original PDF Heading) Tj ET\n";
    let mut ct_obj = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    ct_obj.extend_from_slice(content);
    ct_obj.extend_from_slice(b"\nendstream");
    add_obj(&mut pdf, &mut offsets, 7, &ct_obj);
    // 8 & 9: Outlines
    add_obj(&mut pdf, &mut offsets, 8, b"<< /Type /Outlines /First 9 0 R /Last 9 0 R /Count 1 >>");
    add_obj(&mut pdf, &mut offsets, 9, b"<< /Title (Chapter One) /Parent 8 0 R /Dest [3 0 R /Fit] >>");
    // 10: Link annotation
    add_obj(
        &mut pdf,
        &mut offsets,
        10,
        b"<< /Type /Annot /Subtype /Link /Rect [50 450 200 470] /A << /S /URI /URI (https://drin.dev) >> >>",
    );
    // 11: AcroForm Widget text field
    add_obj(
        &mut pdf,
        &mut offsets,
        11,
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (Reviewer) /V (Alice) /Rect [50 400 220 424] >>",
    );

    let xref_off = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_off}\n%%EOF\n", offsets.len()).as_bytes(),
    );

    // 1. Decode into PdfDocument and verify every element!
    let mut doc = pdf_doc::decode_pdf_document(&pdf).expect("decode pdf document");
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.images.len(), 1, "embedded JPEG XObject must be decoded");
    assert!(doc.pages[0].ops.iter().any(|op| matches!(op, pdf_doc::PdfDrawOp::Image { .. })));
    assert!(doc.pages[0].ops.iter().any(|op| matches!(op, pdf_doc::PdfDrawOp::Rect { .. })));
    let texts: Vec<&str> = doc.pages[0]
        .ops
        .iter()
        .filter_map(|op| match op {
            pdf_doc::PdfDrawOp::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t.contains("Original PDF Heading")), "texts: {texts:?}");
    assert!(texts.iter().any(|t| t.contains("Inside Form XObject")), "Form XObject must be expanded: {texts:?}");
    assert_eq!(doc.pages[0].links.len(), 1);
    assert_eq!(doc.pages[0].links[0].uri.as_deref(), Some("https://drin.dev"));
    assert_eq!(doc.pages[0].form_fields.len(), 1);
    assert_eq!(doc.pages[0].form_fields[0].value, "Alice");
    assert_eq!(doc.outlines.len(), 1);
    assert_eq!(doc.outlines[0].title, "Chapter One");

    // 2. Apply non-destructive edits & save via PDF Incremental Update!
    doc.pages[0].overlays.push(pdf_doc::PdfOverlay::TextNote {
        x: 60.0,
        y: 350.0,
        font_size: 12.0,
        color: [20, 40, 120],
        text: "Reviewed OK".into(),
    });
    doc.pages[0]
        .overlays
        .push(pdf_doc::PdfOverlay::Highlight { rect: [50.0, 710.0, 220.0, 735.0], color: [255, 235, 80] });
    doc.pages[0].overlays.push(pdf_doc::PdfOverlay::StickyNote {
        x: 300.0,
        y: 700.0,
        title: "Drin".into(),
        text: "Looks good".into(),
    });
    doc.add_stamp_media("stamp-1".into(), "image/jpeg".into(), jpeg.clone()).unwrap();
    doc.pages[0]
        .overlays
        .push(pdf_doc::PdfOverlay::ImageStamp { rect: [320.0, 500.0, 420.0, 580.0], media_id: "stamp-1".into() });
    doc.pages[0].form_fields[0].value = "Bob".into();
    doc.pages[0].rotation = 90;
    let mut inserted = pdf_doc::PdfPage::blank(612.0, 792.0);
    inserted.overlays.push(pdf_doc::PdfOverlay::StickyNote {
        x: 72.,
        y: 300.,
        title: "Review".into(),
        text: "InsertedPageNote".into(),
    });
    doc.pages.push(inserted);
    doc.pages_modified = true;

    let saved = pdf_incremental::save_pdf_preserving(&doc, Some(&pdf)).expect("incremental save");
    // Original PDF bytes MUST remain an unmodified verbatim prefix!
    assert!(saved.len() > pdf.len());
    assert!(saved.windows(b"InsertedPageNote".len()).any(|w| w == b"InsertedPageNote"));
    assert_eq!(&saved[..pdf.len()], pdf.as_slice(), "incremental PDF save must never destroy original PDF bytes");

    // Re-decode the incrementally saved PDF!
    let redecoded = pdf_doc::decode_pdf_document(&saved).expect("re-decode incremental pdf");
    assert_eq!(redecoded.pages.len(), 2, "added blank page must persist");
    assert_eq!(redecoded.pages[0].rotation, 90, "page rotation must persist");
    assert!(redecoded.images.len() >= 2, "original JPEG + added JPEG stamp must both exist");
    let redecoded_md = redecoded.to_markdown();
    assert!(redecoded_md.contains("Original PDF Heading"));
    assert!(redecoded_md.contains("Reviewed OK"), "overlay text must persist in PDF content stream: {redecoded_md}");
    assert_eq!(
        redecoded.pages[0].form_fields.first().map(|f| f.value.as_str()),
        Some("Bob"),
        "edited AcroForm field must persist"
    );
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_writer_encode_rich_embeds_jpegs_tables_links_and_page_breaks() {
    let jpeg = tiny_jpeg();
    let mut rich = RichDoc::default();
    rich.add_media("img-1".into(), "image/jpeg".into(), jpeg).unwrap();
    rich.blocks.push(RichBlock::Heading {
        level: 1,
        align: TextAlign::Center,
        runs: vec![RichRun::plain("Rich Export Title")],
    });
    rich.blocks.push(RichBlock::Paragraph {
        align: TextAlign::Left,
        runs: vec![
            RichRun::styled("Bold ", RunStyle { bold: true, ..Default::default() }),
            RichRun { text: "Drin Link".into(), style: RunStyle::default(), link: Some("https://drin.dev".into()) },
        ],
    });
    rich.blocks.push(RichBlock::Table {
        rows: vec![
            vec![RichTableCell::text("Item", true), RichTableCell::text("Score", true)],
            vec![RichTableCell::text("PDF", false), RichTableCell::text("100", false)],
        ],
    });
    rich.blocks.push(RichBlock::Image(RichImage {
        media_id: "img-1".into(),
        alt: "Sample".into(),
        width_pt: Some(120),
        height_pt: Some(80),
        align: TextAlign::Center,
    }));
    rich.blocks.push(RichBlock::PageBreak);
    rich.blocks.push(RichBlock::Paragraph { align: TextAlign::Left, runs: vec![RichRun::plain("Page Two Body")] });

    let bytes = pdf_writer::encode_rich(&rich).expect("encode rich pdf");
    assert!(bytes.starts_with(b"%PDF-1.4"));
    let decoded = pdf_doc::decode_pdf_document(&bytes).expect("decode rich pdf");
    assert_eq!(decoded.pages.len(), 2);
    assert_eq!(decoded.images.len(), 1, "embedded JPEG must be written into PDF");
    assert_eq!(decoded.pages[0].links.len(), 1, "clickable link annotation must be written into PDF");
    assert_eq!(decoded.pages[0].links[0].uri.as_deref(), Some("https://drin.dev"));
    assert!(decoded.pages[0].ops.iter().any(|op| matches!(op, pdf_doc::PdfDrawOp::Rect { .. })));
    assert!(decoded.to_markdown().contains("Rich Export Title"));
    assert!(decoded.to_markdown().contains("Page Two Body"));
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_update_stream_uses_original_offsets_and_requires_matching_base() {
    let original = pdf_writer::encode("Control").unwrap();
    assert!(pdf_doc::decode_pdf_document_limited(&original, 1).is_err());
    let mut doc = pdf_doc::decode_pdf_document(&original).unwrap();
    doc.pages[0].overlays.push(pdf_doc::PdfOverlay::TextNote {
        x: 32.,
        y: 50.,
        font_size: 12.,
        color: [16, 24, 48],
        text: "OneNote".into(),
    });
    let delta = pdf_incremental::incremental_update(&doc, &original).unwrap();
    let saved = pdf_incremental::save_pdf_preserving(&doc, Some(&original)).unwrap();
    assert_eq!(&saved[..original.len()], &original);
    assert_eq!(&saved[original.len()..], &delta);
    assert_eq!(pdf_doc::decode_pdf_document(&saved).unwrap().to_markdown().matches("OneNote").count(), 1);
    assert!(pdf_incremental::save_pdf_preserving(&doc, None).is_err());
    assert!(pdf_incremental::incremental_update(&doc, b"corrupt").is_err());
    assert!(pdf_incremental::incremental_update(&doc, &saved).is_err());
}

#[cfg(all(feature = "pdf", feature = "office"))]
#[test]
fn pdf_and_office_snapshots_share_immutable_content_only() {
    let mut office = RichDoc::default();
    office.blocks.push(RichBlock::Rule);
    office.blocks.push(RichBlock::PageBreak);
    office.add_media("asset".into(), "image/png".into(), vec![1; 1024]).unwrap();
    let saved = office.clone();
    assert!(std::sync::Arc::ptr_eq(&saved.media[0].bytes, &office.media[0].bytes));
    assert!(std::ptr::eq(&saved.blocks[0], &office.blocks[0]));
    *office.blocks.get_mut(0).unwrap() = RichBlock::PageBreak;
    assert_eq!(saved.blocks[0], RichBlock::Rule);
    assert!(std::ptr::eq(&saved.blocks[1], &office.blocks[1]));
    office.blocks.insert(1, RichBlock::Rule);
    office.blocks.swap(0, 1);
    office.blocks.remove(2);
    assert_eq!(office.blocks.len(), 2);
    assert_eq!(office.blocks.get(0), Some(&RichBlock::Rule));
    assert!(!office.blocks.is_empty());
    let mut seen = std::collections::HashSet::new();
    assert_eq!(saved.memory_bytes(), saved.memory_bytes_with(&mut seen));
    assert!(office.memory_bytes_with(&mut seen) < 1024);
    let orig = pdf_writer::encode("Shared").unwrap();
    let mut pdf = pdf_doc::decode_pdf_document(&orig).unwrap();
    let snapshot = pdf.clone();
    pdf.pages[0].rotation = 90;
    assert_eq!(snapshot.pages[0].rotation, 0);
    assert!(std::sync::Arc::ptr_eq(&snapshot.pages[0].ops, &pdf.pages[0].ops));
    let mut seen = std::collections::HashSet::new();
    assert_eq!(snapshot.memory_bytes(), snapshot.memory_bytes_with(&mut seen));
    assert!(pdf.memory_bytes_with(&mut seen) < pdf.memory_bytes());
}

#[cfg(feature = "pdf")]
#[test]
fn native_input_checks_do_not_slice_malformed_utf8_or_promise_unsupported_stamps() {
    use doc_codecs::rich::parse_hex_color;
    assert_eq!(parse_hex_color("#f€00"), None);
    assert_eq!(parse_hex_color("+10000"), None);
    assert_eq!(parse_hex_color(" #Ff00ac "), Some([255, 0, 172]));
    assert!(pdf_incremental::supports_stamp(&tiny_jpeg()));
    assert!(!pdf_incremental::supports_stamp(&tiny_png()));
    assert!(!pdf_incremental::supports_stamp(b"bad"));
    let base = pdf_writer::encode("sample").unwrap();
    assert!(doc_codecs::decode_native_limited("pdf", &base, 1).is_err());
    assert!(doc_codecs::decode_native_limited("pdf", &base, 1024 * 1024).is_ok());
}

#[cfg(feature = "office")]
#[test]
fn docx_and_odt_delete_then_reinsert_image_never_collides_with_old_media() {
    use doc_codecs::{
        docx_rich, odt_rich,
        rich::{RichBlock, RichDoc, RichImage, TextAlign},
    };

    let make_img = |id: &str, alt: &str| {
        RichBlock::Image(RichImage {
            media_id: id.into(),
            alt: alt.into(),
            width_pt: Some(100),
            height_pt: Some(100),
            align: TextAlign::Left,
        })
    };
    let img_a = b"\x89PNG\r\n\x1a\nIMAGE_A_PAYLOAD".to_vec();
    let img_b = b"\x89PNG\r\n\x1a\nIMAGE_B_COMPLETELY_DIFFERENT".to_vec();

    // DOCX
    let base_docx = docx_rich::encode_rich_fresh(&RichDoc::from_markdown("Hello")).unwrap();
    let mut doc1 = docx_rich::decode_rich(&base_docx).unwrap();
    doc1.add_media("img_a".into(), "image/png".into(), img_a.clone()).unwrap();
    doc1.blocks.insert(0, make_img("img_a", "imgA"));
    let saved_a = docx_rich::encode_rich_preserving(&doc1, Some(&base_docx)).unwrap();

    let mut doc2 = docx_rich::decode_rich(&saved_a).unwrap();
    let idx = doc2.blocks.iter().position(|b| matches!(b, RichBlock::Image(_))).unwrap();
    doc2.blocks.remove(idx);
    let deleted_a = docx_rich::encode_rich_preserving(&doc2, Some(&saved_a)).unwrap();

    let mut doc3 = docx_rich::decode_rich(&deleted_a).unwrap();
    assert!(doc3.media.is_empty());
    doc3.add_media("img_b".into(), "image/png".into(), img_b.clone()).unwrap();
    doc3.blocks.insert(0, make_img("img_b", "imgB"));
    let saved_b = docx_rich::encode_rich_preserving(&doc3, Some(&deleted_a)).unwrap();
    let reopened = docx_rich::decode_rich(&saved_b).unwrap();
    assert_eq!(reopened.media.len(), 1);
    assert_eq!(*reopened.media[0].bytes, img_b);

    // ODT
    let base_odt = odt_rich::encode_rich_fresh(&RichDoc::from_markdown("Hello")).unwrap();
    let mut odt1 = odt_rich::decode_rich(&base_odt).unwrap();
    odt1.add_media("img_a".into(), "image/png".into(), img_a).unwrap();
    odt1.blocks.insert(0, make_img("img_a", "imgA"));
    let odt_saved_a = odt_rich::encode_rich_preserving(&odt1, Some(&base_odt)).unwrap();

    let mut odt2 = odt_rich::decode_rich(&odt_saved_a).unwrap();
    let idx = odt2.blocks.iter().position(|b| matches!(b, RichBlock::Image(_))).unwrap();
    odt2.blocks.remove(idx);
    let odt_deleted_a = odt_rich::encode_rich_preserving(&odt2, Some(&odt_saved_a)).unwrap();

    let mut odt3 = odt_rich::decode_rich(&odt_deleted_a).unwrap();
    assert!(odt3.media.is_empty());
    odt3.add_media("img_b".into(), "image/png".into(), img_b.clone()).unwrap();
    odt3.blocks.insert(0, make_img("img_b", "imgB"));
    let odt_saved_b = odt_rich::encode_rich_preserving(&odt3, Some(&odt_deleted_a)).unwrap();
    let reopened_odt = odt_rich::decode_rich(&odt_saved_b).unwrap();
    assert_eq!(reopened_odt.media.len(), 1);
    assert_eq!(*reopened_odt.media[0].bytes, img_b);
}
