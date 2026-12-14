//! Exercise the same workbook decode / mutate / preserve path used by native Save.
#![cfg(feature = "office")]
use doc_codecs::{
    xlsx,
    xlsx_workbook::{
        decode_workbook, decode_workbook_limited, encode_workbook_fresh, encode_workbook_preserving, Sheet, Workbook,
    },
    zip_io::{ZipReader, ZipWriter},
};
use std::sync::Arc;

const FIRST: &str = "xl/worksheets/sheet1.xml";
const SECOND: &str = "xl/worksheets/sheet2.xml";
const UNTOUCHED: &str = r#"<worksheet><sheetData><row r="2" hidden="1" ht="27" customHeight="1"><c r="B2"><v>77</v></c></row><row r="3"><c r="C3" s="4"/></row></sheetData></worksheet>"#;

fn fixture(first: &str, shared: &str) -> Vec<u8> {
    let mut z = ZipWriter::new();
    z.add_deflated(
        "xl/workbook.xml",
        br#"<workbook><sheets><sheet name="Edited"/><sheet name="Other"/></sheets></workbook>"#,
    );
    z.add_deflated(FIRST, first.as_bytes());
    z.add_deflated(SECOND, UNTOUCHED.as_bytes());
    z.add_deflated("xl/sharedStrings.xml", shared.as_bytes());
    z.finish()
}

fn member(bytes: &[u8], name: &str) -> Option<String> {
    String::from_utf8(ZipReader::parse(bytes).ok()?.read_entry(name).ok()??).ok()
}

#[test]
fn xlsx_retains_unseen_rows_columns_and_unedited_styled_cells() {
    let original = r#"<worksheet><sheetData><!-- <row r="1"> --><row r="1" ht="23"><c r="A1" s="1"><v>2</v></c><c r="B1" s="2"/><c r="C1"><f t="shared" si="2">A1*2</f><v>4</v></c><c r="DY1"><v>81</v></c></row><row r="5001" hidden="1"><c r="A5001"><v>987654321</v></c></row></sheetData></worksheet>"#;
    let input = fixture(original, "");
    let mut wb = decode_workbook(&input).unwrap();
    assert!(wb.sheets[0].truncated);
    let undo = wb.clone();
    wb.sheets[0].set_cell(0, 0, "3");
    let saved = encode_workbook_preserving(&wb, Some(&input)).unwrap();
    assert_eq!(member(&saved, FIRST).unwrap(), original.replacen("<v>2</v>", "<v>3</v>", 1));
    assert_eq!(member(&saved, SECOND).unwrap(), UNTOUCHED);
    assert_eq!(encode_workbook_preserving(&undo, Some(&input)).unwrap(), input);
    assert!(encode_workbook_preserving(&wb, None).is_err());
    assert!(encode_workbook_preserving(&wb, Some(b"invalid")).is_err());
    wb.sheets[0].set_cell(0, 2, "new value");
    assert!(encode_workbook_preserving(&wb, Some(&input)).is_err());
}

#[test]
fn xlsx_patch_inserts_rows_cells_and_handles_self_closing_tags() {
    for data in [
        r#"<sheetData/>"#,
        r#"<sheetData><row r="1" ht="29"/><row r="4"><c r="A4" s="3"/><c r="D4"><v>1</v></c></row></sheetData>"#,
    ] {
        let original = fixture(&format!(r#"<worksheet><dimension ref="A1"/>{data}</worksheet>"#), "");
        let mut wb = decode_workbook(&original).unwrap();
        for (r, c, value) in [(0, 1, "<&"), (1, 1, "hello"), (3, 0, "123"), (3, 1, "=B2"), (3, 5, "TRUE")] {
            wb.sheets[0].set_cell(r, c, value);
        }
        let out = encode_workbook_preserving(&wb, Some(&original)).unwrap();
        assert!(member(&out, FIRST).unwrap().contains(r#"<dimension ref="A1:F4"/>"#));
        let round = decode_workbook(&out).unwrap();
        let s = &round.sheets[0];
        assert_eq!(s.cell(0, 1).unwrap().edit_text(), "<&");
        assert_eq!(s.cell(1, 1).unwrap().edit_text(), "hello");
        assert_eq!(s.cell(3, 0).unwrap().edit_text(), "123");
        assert_eq!(s.cell(3, 1).unwrap().edit_text(), "=B2");
        assert_eq!(s.cell(3, 5).unwrap().edit_text(), "TRUE");
        if data.contains("ht=") {
            assert_eq!(s.cell(3, 0).unwrap().style_idx, Some(3));
            assert_eq!(s.cell(3, 3).unwrap().edit_text(), "1");
            assert!(member(&out, FIRST).unwrap().contains("ht=\"29\""));
        }
    }
}

#[test]
fn xlsx_references_share_text_and_undo_copies_only_changed_rows() {
    let mut worksheet = String::from("<worksheet><sheetData>");
    for r in 1..=1024 {
        worksheet.push_str(&format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#));
    }
    worksheet.push_str("</sheetData></worksheet>");
    let shared = format!("<sst><si><t>{}</t></si></sst>", "A".repeat(8192));
    let original = fixture(&worksheet, &shared);
    assert!(decode_workbook_limited(&original, 16384).is_err());
    let mut book = decode_workbook(&original).unwrap();
    let row1 = &book.sheets[0].rows[0];
    assert!(Arc::ptr_eq(&row1[0].raw, &book.sheets[0].rows[1000][0].display));
    assert!(book.memory_bytes() < 512 * 1024);
    let snapshot = book.clone();
    book.sheets[0].set_cell(100, 0, "edit");
    assert!(Arc::ptr_eq(&book.sheets[0].rows[0], &snapshot.sheets[0].rows[0]));
    assert_eq!(snapshot.sheets[0].cell(100, 0).unwrap().raw.len(), 8192);
    let mut seen = Default::default();
    snapshot.memory_bytes_with(&mut seen);
    assert!(book.memory_bytes_with(&mut seen) < 16384);
    let oversize = fixture(&worksheet, &format!("<sst><si><t>{}</t></si></sst>", "B".repeat(65536)));
    assert!(decode_workbook(&oversize).is_err());
    assert!(xlsx::decode(&oversize).is_err());
}

#[test]
fn xlsx_appending_a_worksheet_preserves_existing_parts() {
    let mut book = Workbook::default();
    book.sheets.push(Sheet::empty("Budget", FIRST));
    book.sheets[0].set_cell(0, 0, "original");
    let original = encode_workbook_fresh(&book).unwrap();
    let mut book = decode_workbook(&original).unwrap();
    book.sheets.push(Sheet::empty("Other", SECOND));
    book.sheets[1].set_cell(0, 0, "new");
    let out = encode_workbook_preserving(&book, Some(&original)).unwrap();
    assert_eq!(member(&out, FIRST).unwrap(), member(&original, FIRST).unwrap());
    let reloaded = decode_workbook(&out).unwrap();
    assert_eq!(reloaded.sheets.len(), 2);
    assert_eq!(reloaded.sheets[1].cell(0, 0).unwrap().edit_text(), "new");
}

#[test]
fn streamed_workbook_respects_the_exact_output_limit_and_io_failures() {
    let input = fixture(r#"<worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#, "");
    let mut wb = decode_workbook(&input).unwrap();
    wb.sheets[0].set_cell(0, 0, "42");
    let expected = encode_workbook_preserving(&wb, Some(&input)).unwrap();
    let mut output = Vec::new();
    use doc_codecs::xlsx_workbook::write_workbook_preserving;
    write_workbook_preserving(&wb, &input, &mut output, expected.len()).unwrap();
    assert_eq!(output, expected);
    assert_eq!(member(&output, SECOND).unwrap(), UNTOUCHED);
    assert!(write_workbook_preserving(&wb, &input, &mut Vec::new(), expected.len() - 1).is_err());
    let mut short = [0u8; 42];
    assert!(write_workbook_preserving(&wb, &input, &mut short.as_mut_slice(), expected.len()).is_err());
}

#[test]
fn xlsx_dimension_edits_only_the_parsed_ref_value() {
    for attr in [r#"ref="A1""#, "ref  =  'A1'", "ref = 'A&#49;'"] {
        let prefix = r#"<worksheet><dimension xmlns:A1="urn:custom" xr:uid="{7A14B2C3-1234-4567-89AB-CDEF01234567}" note="ref='A1' >" "#;
        let input = fixture(&format!("{prefix}{attr}/><sheetData /></worksheet>"), "");
        let mut wb = decode_workbook(&input).unwrap();
        wb.sheets[0].set_cell(3, 5, "3");
        let output = encode_workbook_preserving(&wb, Some(&input)).unwrap();
        let expected = attr.replace("A1", "A1:F4").replace("A&#49;", "A1:F4");
        assert!(member(&output, FIRST).unwrap().starts_with(&format!("{prefix}{expected}/>")));
        assert_eq!(decode_workbook(&output).unwrap().sheets[0].cell(3, 5).unwrap().edit_text(), "3");
    }
}

#[test]
fn xlsx_does_not_patch_ambiguous_or_malformed_opening_tags() {
    for body in [r#"<dimension ref="A1" ref="A1"/><sheetData/>"#, "<sheetData/ >", "<sheetData><row/ ></sheetData>"] {
        let input = fixture(&format!("<worksheet>{body}</worksheet>"), "");
        let mut wb = decode_workbook(&input).unwrap();
        wb.sheets[0].set_cell(0, 1, "B");
        assert!(encode_workbook_preserving(&wb, Some(&input)).is_err());
    }
}

#[test]
fn xlsx_formula_edits_expire_the_chain_and_preserve_other_metadata() {
    const META: &str = "xl/workbook.xml";
    const RELS: &str = "xl/_rels/workbook.xml.rels";
    const TYPES: &str = "[Content_Types].xml";
    let mut z = ZipWriter::new();
    let workbook = r#"<workbook><sheets><sheet name="Original" sheetId="1" r:id="r1"/></sheets><calcPr calcMode='manual' fullCalcOnLoad = '0' calcId='42'/><extLst><calcPr fullCalcOnLoad="0"/></extLst></workbook>"#;
    z.add_deflated(META, workbook.as_bytes());
    z.add_deflated(RELS, br#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/><Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/calcChain" Target='calcChain.xml'></Relationship><Relationship Id="r3" Target="other.xml"/></Relationships>"#);
    z.add_deflated(TYPES, br#"<Types><Override PartName='/xl/calcChain.xml' ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.calcChain+xml"/><Override PartName='/xl/styles.xml'/></Types>"#);
    z.add_deflated("xl/calcChain.xml", br#"<calcChain><c r="A1" i="1"/></calcChain>"#);
    z.add_deflated(
        FIRST,
        br#"<worksheet><sheetData><row r="1"><c r="A1"><f>1+1</f><v>2</v></c></row></sheetData></worksheet>"#,
    );
    let input = z.finish();
    let mut book = decode_workbook(&input).unwrap();
    assert_eq!(encode_workbook_preserving(&book, Some(&input)).unwrap(), input);
    book.sheets[0].set_cell(0, 0, "42");
    let output = encode_workbook_preserving(&book, Some(&input)).unwrap();
    assert_eq!(member(&output, META).unwrap(), workbook.replace("'0'", "'1'"));
    assert_eq!(
        member(&output, RELS).unwrap(),
        r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/><Relationship Id="r3" Target="other.xml"/></Relationships>"#
    );
    assert_eq!(member(&output, TYPES).unwrap(), "<Types><Override PartName='/xl/styles.xml'/></Types>");
    assert!(!ZipReader::parse(&output).unwrap().entry_names().any(|n| n == "xl/calcChain.xml"));
    assert_eq!(decode_workbook(&output).unwrap().sheets[0].cell(0, 0).unwrap().edit_text(), "42");
    book.sheets.push(Sheet::empty("Appended", SECOND));
    let with_sheet = encode_workbook_preserving(&book, Some(&input)).unwrap();
    for part in [RELS, TYPES] {
        let xml = member(&with_sheet, part).unwrap();
        assert!(!xml.contains("calcChain"));
        assert!(xml.contains("drinSheet2"));
    }
    assert_eq!(decode_workbook(&with_sheet).unwrap().sheets.len(), 2);
}

#[test]
fn xlsx_recalculation_without_a_chain_respects_element_order() {
    for calc in ["", "<calcPr calcId='1'/>"] {
        let mut z = ZipWriter::new();
        let head = "<workbook><sheets><sheet name='Sheet'/></sheets><definedNames/>";
        z.add_stored("xl/workbook.xml", format!("{head}{calc}<extLst/></workbook>").as_bytes());
        z.add_stored(FIRST, b"<worksheet><sheetData/></worksheet>");
        let input = z.finish();
        let mut book = decode_workbook(&input).unwrap();
        book.sheets[0].set_cell(0, 0, "4");
        let output = encode_workbook_preserving(&book, Some(&input)).unwrap();
        let xml = member(&output, "xl/workbook.xml").unwrap();
        let suffix = if calc.is_empty() { "" } else { " calcId='1'" };
        assert_eq!(xml, format!(r#"{head}<calcPr fullCalcOnLoad="1"{suffix}/><extLst/></workbook>"#));
    }
}

#[test]
fn xlsx_text_resembling_non_finite_numbers_or_empty_formulas_survives_save() {
    let mut book = Workbook::default();
    let mut sheet = Sheet::empty("Sheet", FIRST);
    let literal = ["NaN", "inf", "Infinity", "-inf", "1e9999", "=", "=   "];
    for (i, value) in literal.iter().enumerate() {
        sheet.set_cell(0, i, value);
    }
    book.sheets.push(sheet);
    let saved = encode_workbook_fresh(&book).unwrap();
    let xml = member(&saved, FIRST).unwrap();
    assert!(!xml.contains("<f>") && !xml.contains("<v>"));
    let round = decode_workbook(&saved).unwrap();
    for (i, value) in literal.iter().enumerate() {
        assert_eq!(round.sheets[0].cell(0, i).unwrap().edit_text(), *value);
    }
}

#[test]
fn xlsx_markdown_enforces_expanded_size_and_cancellation() {
    use std::sync::atomic::AtomicBool;
    let source = fixture(
        r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row><row r="2"><c r="A2" t="s"><v>0</v></c></row></sheetData></worksheet>"#,
        "<sst><si><t>a|b</t></si></sst>",
    );
    let book = decode_workbook(&source).unwrap();
    let expected = book.to_markdown();
    assert!(expected.starts_with("## Edited\n\n| a\\|b |\n| --- |\n| a\\|b |"));
    let active = AtomicBool::new(false);
    assert_eq!(book.to_markdown_limited(expected.len(), &active).unwrap(), expected);
    assert!(book.to_markdown_limited(expected.len() - 1, &active).is_err());
    assert!(book.to_markdown_limited(usize::MAX, &AtomicBool::new(true)).is_err());
}

#[test]
fn zip_member_names_must_round_trip_losslessly() {
    let mut zip = ZipWriter::new();
    zip.add_stored(&"a".repeat(22_000), b"x");
    let mut data = zip.finish();
    let offset = data.windows(4).position(|w| w == b"PK\x01\x02").unwrap() + 46;
    data[offset..offset + 22_000].fill(0xff);
    data[30..30 + 22_000].fill(0xff);
    assert!(ZipReader::parse(&data).is_err());
    let mut zip = ZipWriter::new();
    zip.add_stored("b", b"x");
    let mut data = zip.finish();
    assert!(doc_codecs::zip_io::patch_entry(&data, &"x".repeat(65536), b"x").is_err());
    data[30] = b'a';
    assert!(ZipReader::parse(&data).is_err());
}

#[test]
fn xlsx_refuses_to_leave_unsupported_calculation_references() {
    for (chain, reference) in [
        ("xl/custom.xml", r#"<Relationship Type="example/calcChain" Target="custom.xml"/>"#),
        ("xl/calcChain.xml", r#"<r:Relationship xmlns:r="urn:other" Target="calcChain.xml"/>"#),
    ] {
        let mut z = ZipWriter::new();
        z.add_stored("xl/workbook.xml", br#"<workbook><sheets><sheet name="Source"/></sheets></workbook>"#);
        z.add_stored("xl/_rels/workbook.xml.rels", format!("<Relationships>{reference}</Relationships>").as_bytes());
        z.add_stored(chain, b"<calcChain/>");
        z.add_stored(FIRST, b"<worksheet><sheetData/></worksheet>");
        let input = z.finish();
        let mut wb = decode_workbook(&input).unwrap();
        wb.sheets[0].set_cell(0, 0, "2");
        assert!(encode_workbook_preserving(&wb, Some(&input)).is_err());
    }
}

#[test]
fn xlsx_calcchain_with_default_xml_content_type_saves_cleanly() {
    let mut z = ZipWriter::new();
    z.add_stored(
        "[Content_Types].xml",
        br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#,
    );
    z.add_stored(
        "xl/workbook.xml",
        br#"<workbook><sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
    );
    z.add_stored(
        "xl/_rels/workbook.xml.rels",
        br#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/calcChain" Target="calcChain.xml"/></Relationships>"#,
    );
    z.add_stored("xl/calcChain.xml", b"<calcChain/>");
    z.add_stored(FIRST, br#"<worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#);
    let input = z.finish();
    let mut wb = decode_workbook(&input).unwrap();
    wb.sheets[0].set_cell(0, 0, "2");
    let out = encode_workbook_preserving(&wb, Some(&input)).unwrap();
    let mut reader = ZipReader::parse(&out).unwrap();
    assert!(!reader.entry_names().any(|n| n == "xl/calcChain.xml"));
    let wb_xml = String::from_utf8(reader.read_entry("xl/workbook.xml").unwrap().unwrap()).unwrap();
    assert!(wb_xml.contains(r#"fullCalcOnLoad="1""#));
}
