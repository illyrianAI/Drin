//! Security, bomb-guard, and edge-case tests for `doc-codecs`:
//! top-level dispatch, `zip_io`, `xml`, `docx`, `odt`, `rtf`, and `xlsx`.

#![cfg(feature = "office")]

use doc_codecs::{
    docx, odt, rtf, xlsx,
    xml::{self, Event},
    zip_io::{self, ZipReader, ZipWriter, MAX_ENTRIES, MAX_ENTRY_BYTES, MAX_TOTAL_DECOMPRESSED},
};

#[test]
fn top_level_unknown_codec_id_returns_error() {
    assert!(doc_codecs::decode("unknown", b"").unwrap_err().contains("unknown built-in codec"));
    assert!(doc_codecs::encode("unknown", "hello").unwrap_err().contains("unknown built-in codec"));
    assert!(doc_codecs::encode_with_original("unknown", "hello", Some(b"orig"))
        .unwrap_err()
        .contains("unknown built-in codec"));
}

#[test]
fn zip_io_corrupt_headers_methods_and_truncations_are_rejected() {
    // 0-byte, <22-byte, missing EOCD.
    for bad in [&[][..], b"PK\x05\x06short", &[0u8; 64]] {
        assert!(ZipReader::parse(bad).err().unwrap().contains("EOCD"));
    }

    let mut w = ZipWriter::new();
    w.add_stored("a.txt", b"hello");
    let valid = w.finish();

    // Truncated archive.
    assert!(ZipReader::parse(&valid[..valid.len() - 5]).is_err());

    // Corrupt local header signature (PK\x03\x04 -> PK\x03\x00).
    let mut bad_local = valid.clone();
    bad_local[3] = 0x00;
    assert!(ZipReader::parse(&bad_local).err().unwrap().contains("local header"));

    // Corrupt central directory signature (PK\x01\x02).
    let cd_pos = valid.windows(4).position(|win| win == b"PK\x01\x02").unwrap();
    let mut bad_cd_sig = valid.clone();
    bad_cd_sig[cd_pos + 3] = 0xFF;
    assert!(ZipReader::parse(&bad_cd_sig).err().unwrap().contains("central directory"));

    // Corrupt central directory offset past EOF in EOCD.
    let eocd_pos = valid.windows(4).rposition(|win| win == b"PK\x05\x06").unwrap();
    let mut bad_cd_off = valid.clone();
    bad_cd_off[eocd_pos + 16..eocd_pos + 20].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    assert!(ZipReader::parse(&bad_cd_off).err().unwrap().contains("central directory"));

    // Corrupt local header offset to u32::MAX (tests overflow guard on 32-bit / WASM too).
    let mut bad_local_off = valid.clone();
    bad_local_off[cd_pos + 42..cd_pos + 46].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(ZipReader::parse(&bad_local_off).err().unwrap().contains("local header"));

    // Unsupported compression method (99) and corrupt deflate payload.
    let mut bad_entries = ZipWriter::new();
    bad_entries.add_raw("m99.txt", 99, 0, 4, b"1234");
    bad_entries.add_raw("baddeflate.txt", 8, 0, 10, &[0xFF, 0xFF, 0xFF, 0xFF]);
    let raw = bad_entries.finish();
    let mut reader = ZipReader::parse(&raw).unwrap();
    assert!(reader.read_entry("m99.txt").unwrap_err().contains("unsupported ZIP compression method 99"));
    assert!(reader.read_entry("baddeflate.txt").unwrap_err().contains("inflate"));
}

#[test]
fn zip_io_deflate_bomb_header_cap_cumulative_budget_and_patch_caps() {
    // 1. Header uncompressed_size > MAX_ENTRY_BYTES.
    let mut hdr_cap = ZipWriter::new();
    hdr_cap.add_raw("huge.bin", 0, 0, (MAX_ENTRY_BYTES + 1) as u32, b"");
    let hdr_bytes = hdr_cap.finish();
    assert!(ZipReader::parse(&hdr_bytes).unwrap().read_entry("huge.bin").unwrap_err().contains("limit"));

    // 2. Real ZIP deflate bomb: tiny compressed stream (~17 KiB) inflating > 16 MiB while header lies (= 100).
    let zeros_over_16m = vec![0u8; MAX_ENTRY_BYTES + 4096];
    let bomb_comp = miniz_oxide::deflate::compress_to_vec(&zeros_over_16m, 6);
    drop(zeros_over_16m);
    assert!(bomb_comp.len() < 64 * 1024, "compressed bomb size: {}", bomb_comp.len());
    let mut bomb_zip = ZipWriter::new();
    bomb_zip.add_raw("bomb.xml", 8, 0, 100, &bomb_comp);
    let bomb_bytes = bomb_zip.finish();
    assert!(ZipReader::parse(&bomb_bytes).unwrap().read_entry("bomb.xml").unwrap_err().contains("inflate"));

    // 3. Cumulative MAX_TOTAL_DECOMPRESSED (> 32 MiB) across 3 valid 12 MiB entries.
    let chunk_len = 12 * 1024 * 1024usize;
    let chunk = vec![0u8; chunk_len];
    let mut one = ZipWriter::new();
    one.add_deflated("seed", &chunk);
    drop(chunk);
    let seed_zip = one.finish();
    let seed_reader = ZipReader::parse(&seed_zip).unwrap();
    let seed_entry = &seed_reader.entries()[0];
    let (crc, comp) = (seed_entry.crc32, seed_entry.compressed.to_vec());

    let mut multi = ZipWriter::new();
    for name in ["e1", "e2", "e3"] {
        multi.add_raw(name, 8, crc, chunk_len as u32, &comp);
    }
    let multi_bytes = multi.finish();
    let mut reader = ZipReader::parse(&multi_bytes).unwrap();
    assert_eq!(reader.read_entry("e1").unwrap().unwrap().len(), chunk_len);
    assert_eq!(reader.read_entry("e2").unwrap().unwrap().len(), chunk_len);
    assert!(reader.read_entry("e3").unwrap_err().contains("decompressed byte budget"));

    // 4. patch_entries caps: cumulative > 32 MiB, oversized update, preserved > 16 MiB, and MAX_ENTRIES.
    assert!(zip_io::patch_entries(&multi_bytes, &[("extra", b"x")]).unwrap_err().contains("decompressed byte budget"));
    assert!(zip_io::patch_entries(&hdr_bytes, &[("other", b"x")]).unwrap_err().contains("limit"));

    let mut small = ZipWriter::new();
    small.add_stored("a", b"1");
    let small_bytes = small.finish();
    let too_big = vec![b'x'; MAX_ENTRY_BYTES + 1];
    assert!(zip_io::patch_entries(&small_bytes, &[("a", &too_big)]).unwrap_err().contains("limit"));
    assert!(zip_io::patch_entries(&small_bytes, &[("new", &too_big)]).unwrap_err().contains("limit"));
    drop(too_big);

    let mut full = ZipWriter::new();
    for i in 0..MAX_ENTRIES {
        full.add_stored(&format!("f{i}"), b"");
    }
    let full_bytes = full.finish();
    assert!(zip_io::patch_entries(&full_bytes, &[("overflow", b"x")]).unwrap_err().contains("maximum entry count"));
    assert_eq!(MAX_TOTAL_DECOMPRESSED, 32 * 1024 * 1024);
}

#[test]
fn xml_billion_laughs_cdata_comments_numeric_refs_quoted_gt_and_truncation() {
    // Billion Laughs entity expansion bomb: entities are NEVER recursively expanded.
    let bomb = concat!(
        r#"<?xml version="1.0"?>"#,
        "<!DOCTYPE lolz [",
        r#"<!ENTITY lol "lol">"#,
        r#"<!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">"#,
        r#"<!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">"#,
        "]><root>&lol3;</root>"
    );
    let events: Vec<_> = xml::tokenize(bomb).collect();
    assert!(events.contains(&Event::Start { name: "root", attrs: vec![], empty: false }));
    assert!(events.contains(&Event::Text("&lol3;".into())));
    assert!(events.contains(&Event::End("root")));

    // Valid and unterminated CDATA & comments.
    let cdata_events: Vec<_> = xml::tokenize("<!-- skip --><p><![CDATA[<raw>&amp;]]></p>").collect();
    assert_eq!(
        cdata_events,
        vec![
            Event::Start { name: "p", attrs: vec![], empty: false },
            Event::Text("<raw>&amp;".into()),
            Event::End("p"),
        ]
    );
    assert_eq!(
        xml::tokenize("<p><![CDATA[unclosed").collect::<Vec<_>>(),
        vec![Event::Start { name: "p", attrs: vec![], empty: false }]
    );
    assert_eq!(xml::tokenize("<!-- unclosed").count(), 0);

    // Numeric refs: decimal, hex supplementary, invalid surrogate, and overflows.
    assert_eq!(xml::unescape("&#65;&#x1F600;&#xD800;&#99999999999999999;&#x110000;"), "A😀");

    // `>` inside quoted attribute values must not close the tag early.
    let gt_events: Vec<_> = xml::tokenize(r#"<tag a="1>2" b='3>4'>ok</tag>"#).collect();
    assert_eq!(
        gt_events,
        vec![
            Event::Start { name: "tag", attrs: vec![("a", "1>2".into()), ("b", "3>4".into())], empty: false },
            Event::Text("ok".into()),
            Event::End("tag"),
        ]
    );

    // Truncated tags terminate cleanly without panicking.
    for trunc in ["<", "<tag", "<tag a=\"unclosed", "</", "</tag", "<?pi", "<!"] {
        let _ = xml::tokenize(trunc).count();
    }
}

#[test]
fn docx_invalid_cyclic_styles_deep_nesting_features_warnings_and_preserving() {
    // 0-byte, non-ZIP, missing word/document.xml, non-UTF-8 word/document.xml.
    assert!(docx::decode(&[]).is_err());
    assert!(docx::decode(b"not a zip").is_err());
    let mut no_doc = ZipWriter::new();
    no_doc.add_stored("other.xml", b"<x/>");
    assert!(docx::decode(&no_doc.finish()).unwrap_err().contains("word/document.xml"));
    let mut bad_utf8 = ZipWriter::new();
    bad_utf8.add_stored("word/document.xml", &[0xFF, 0xFE, 0x80]);
    assert!(docx::decode(&bad_utf8.finish()).unwrap_err().contains("UTF-8"));

    // Cyclic w:basedOn, deep w:tbl/w:p (>32), w:br, w:tab, code, quote, empty-text link, lossy warnings.
    let mut z = ZipWriter::new();
    z.add_deflated(
        "word/styles.xml",
        br#"<w:styles>
            <w:style w:type="paragraph" w:styleId="CycA"><w:basedOn w:val="CycB"/></w:style>
            <w:style w:type="paragraph" w:styleId="CycB"><w:basedOn w:val="CycA"/></w:style>
            <w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/></w:style>
            <w:style w:type="paragraph" w:styleId="Code"><w:name w:val="Code"/></w:style>
        </w:styles>"#,
    );
    z.add_deflated(
        "word/_rels/document.xml.rels",
        br#"<Relationships><Relationship Id="rId5" Target="https://example.org"/></Relationships>"#,
    );
    z.add_stored("word/media/img.png", b"PNG");
    z.add_deflated("word/comments.xml", b"<w:comments/>");
    z.add_deflated("word/header1.xml", b"<w:hdr/>");

    let deep_tbl = format!("{}{}", "<w:tbl><w:tr><w:tc>".repeat(40), "</w:tc></w:tr></w:tbl>".repeat(40));
    let deep_p = format!("{}<w:r><w:t>deep</w:t></w:r>{}", "<w:p>".repeat(40), "</w:p>".repeat(40));
    let doc_xml = format!(
        concat!(
            r#"<w:document><w:body>"#,
            r#"<w:p><w:pPr><w:pStyle w:val="CycA"/></w:pPr><w:r><w:t>A</w:t><w:br/><w:tab/><w:t>B</w:t></w:r></w:p>"#,
            r#"<w:p><w:pPr><w:pStyle w:val="Code"/></w:pPr><w:r><w:t>let x = 1;</w:t></w:r></w:p>"#,
            r#"<w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr><w:r><w:t>wise</w:t></w:r></w:p>"#,
            r#"<w:p><w:hyperlink r:id="rId5"><w:r><w:t></w:t></w:r></w:hyperlink></w:p>"#,
            r#"<w:p><w:r><w:drawing/></w:r></w:p>"#,
            "{deep_tbl}{deep_p}",
            r#"</w:body></w:document>"#
        ),
        deep_tbl = deep_tbl,
        deep_p = deep_p
    );
    z.add_deflated("word/document.xml", doc_xml.as_bytes());
    let dec = docx::decode(&z.finish()).unwrap();
    assert!(dec.lossy);
    assert!(dec.warnings.iter().any(|w| w.contains("image")));
    assert!(dec.warnings.iter().any(|w| w.contains("comments")));
    assert!(dec.warnings.iter().any(|w| w.contains("headers/footers")));
    assert!(dec.text.contains("A\n\tB"), "w:br and w:tab: {}", dec.text);
    assert!(dec.text.contains("```\nlet x = 1;\n```"), "code block: {}", dec.text);
    assert!(dec.text.contains("> wise"), "quote: {}", dec.text);
    assert!(dec.text.contains("[https://example.org](https://example.org)"), "empty-text link: {}", dec.text);

    // encode_preserving fallback on corrupt original & self-closing <w:sectPr/>.
    let fallback = docx::encode_preserving("# Fallback\n", Some(b"not a zip")).unwrap();
    assert!(docx::decode(&fallback).unwrap().text.contains("# Fallback"));

    let mut self_close = ZipWriter::new();
    self_close.add_deflated(
        "word/document.xml",
        br#"<?xml version="1.0"?><w:document xmlns:w="urn:w"><w:body><w:p><w:r><w:t>old</w:t></w:r></w:p><w:sectPr w:rsidR="001"/></w:body></w:document>"#,
    );
    let patched = docx::encode_preserving("Fresh\n", Some(&self_close.finish())).unwrap();
    let mut pz = ZipReader::parse(&patched).unwrap();
    let pxml = String::from_utf8(pz.read_entry("word/document.xml").unwrap().unwrap()).unwrap();
    assert!(pxml.contains(r#"<w:sectPr w:rsidR="001"/>"#), "self-closing sectPr lost: {pxml}");
    assert!(pxml.contains("Fresh") && !pxml.contains("old"));
}

#[test]
fn odt_invalid_cyclic_styles_clamped_spaces_elements_warnings_and_preserving() {
    assert!(odt::decode(&[]).is_err());
    assert!(odt::decode(b"not a zip").is_err());
    let mut no_content = ZipWriter::new();
    no_content.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
    assert!(odt::decode(&no_content.finish()).unwrap_err().contains("content.xml"));
    let mut bad_utf8 = ZipWriter::new();
    bad_utf8.add_stored("content.xml", &[0xFF, 0x80]);
    assert!(odt::decode(&bad_utf8.finish()).unwrap_err().contains("UTF-8"));

    let mut z = ZipWriter::new();
    z.add_stored("Pictures/img.png", b"IMG");
    z.add_deflated(
        "content.xml",
        br#"<office:document-content>
            <office:automatic-styles>
                <style:style style:name="S1" style:parent-style-name="S2"><style:text-properties fo:font-weight="bold"/></style:style>
                <style:style style:name="S2" style:parent-style-name="S1"/>
            </office:automatic-styles>
            <office:body><office:text>
                <text:p><text:span text:style-name="S1">X</text:span><text:s text:c="99999999"/>Y</text:p>
                <text:p>a<text:tab/>b<text:line-break/>c <text:a xlink:href="https://drin.dev">Drin</text:a> <text:a xlink:href="https://empty.dev"></text:a></text:p>
            </office:text></office:body>
        </office:document-content>"#,
    );
    let dec = odt::decode(&z.finish()).unwrap();
    assert!(dec.lossy);
    assert!(dec.warnings.iter().any(|w| w.contains("image")));
    assert!(dec.text.contains(&format!("**X**{}Y", " ".repeat(256))), "text:s must clamp to 256: {}", dec.text);
    assert!(
        dec.text.contains("a\tb  \nc [Drin](https://drin.dev) [https://empty.dev](https://empty.dev)"),
        "{}",
        dec.text
    );

    // encode_preserving with self-closing <office:text/> and corrupt original fallback.
    let mut empty_text = ZipWriter::new();
    empty_text.add_stored("mimetype", b"application/vnd.oasis.opendocument.text");
    empty_text.add_deflated("content.xml", br#"<office:document-content xmlns:x="urn:x"><office:body><office:text/></office:body></office:document-content>"#);
    let patched = odt::encode_preserving("# New\n", Some(&empty_text.finish())).unwrap();
    let mut pz = ZipReader::parse(&patched).unwrap();
    let pxml = String::from_utf8(pz.read_entry("content.xml").unwrap().unwrap()).unwrap();
    assert!(pxml.contains("xmlns:x=") && pxml.contains("<office:text>") && pxml.contains("</office:text>"));
    assert!(odt::decode(&patched).unwrap().text.contains("# New"));

    let fallback = odt::encode_preserving("Fallback ODT\n", Some(b"corrupt")).unwrap();
    assert!(odt::decode(&fallback).unwrap().text.contains("Fallback ODT"));
}

#[test]
fn rtf_security_edges_surrogates_uc_skip_media_invalid_utf8_and_round_trip() {
    // 0-byte and non-RTF rejected.
    assert!(rtf::decode(&[]).is_err());
    assert!(rtf::decode(b"plain text").is_err());

    // Deep `{` (>128), unmatched `}`, unclosed `{`, truncated `\` and `\'`, multi-byte UTF-8 after escapes.
    let deep = format!("{{\"\\rtf1\" {}{}}}", "{".repeat(200), "}");
    let _ = rtf::decode(deep.as_bytes());
    let deep_valid = format!(r"{{\rtf1 {}hi{}}}", "{".repeat(200), "}".repeat(200));
    assert!(rtf::decode(deep_valid.as_bytes()).unwrap().text.contains("hi"));

    for hostile in [
        br"{\rtf1 a}}} b}" as &[u8],
        br"{\rtf1 {unclosed",
        br"{\rtf1 trail\",
        br"{\rtf1 hex\'",
        br"{\rtf1 hex\'4",
        "{\\rtf1 \\'aé}".as_bytes(),
        "{\\rtf1 \\u65é}".as_bytes(),
        "{\\rtf1 \\é}".as_bytes(),
    ] {
        assert!(rtf::decode(hostile).is_ok(), "must not fail or panic on {hostile:?}");
    }

    // Lone high surrogate (0xD83D = -10179) and lone low surrogate (0xDE60 = -8608) -> U+FFFD.
    let lone_hi = rtf::decode(br"{\rtf1 \u-10179?x}").unwrap();
    assert!(lone_hi.text.contains("\u{FFFD}x"), "got: {:?}", lone_hi.text);
    let lone_lo = rtf::decode(br"{\rtf1 \u-8608?y}").unwrap();
    assert!(lone_lo.text.contains("\u{FFFD}y"), "got: {:?}", lone_lo.text);

    // \uc clamping: \uc999 clamps to 16 fallback chars; \uc-5 clamps to 0.
    let uc_big = format!(r"{{\rtf1 \uc999 \u65 {}KEEP}}", "z".repeat(16));
    assert!(rtf::decode(uc_big.as_bytes()).unwrap().text.contains("AKEEP"));
    let uc_neg = rtf::decode(br"{\rtf1 \uc-5 \u65 X}").unwrap();
    assert!(uc_neg.text.contains("AX"));

    // Skipped destinations + \pict lossy warning.
    let skipped = br"{\rtf1 {\fonttbl Arial;}{\stylesheet Normal;}{\header Hdr}{\*\custom Secret}{\pict 00AA}Visible}";
    let dec_skip = rtf::decode(skipped).unwrap();
    assert!(dec_skip.lossy);
    assert!(dec_skip.warnings.iter().any(|w| w.contains("picture")));
    assert_eq!(dec_skip.text.trim(), "Visible");

    // Invalid UTF-8 bytes decoded safely via Latin-1 fallback.
    let raw_latin1 = [b'{', b'\\', b'r', b't', b'f', b'1', b' ', 0xE9, 0xFF, b'}'];
    let dec_l1 = rtf::decode(&raw_latin1).unwrap();
    assert!(dec_l1.text.contains('é'));

    // Full Markdown -> RTF -> Markdown round-trip across constructs.
    let full_md = concat!(
        "# Heading\n\n",
        "Plain **bold** *italic* ***both*** `code` [Drin](https://drin.dev) \\{braces\\}\n\n",
        "- bullet one\n- bullet two\n\n",
        "1. first\n2. second\n\n",
        "> quoted\n\n",
        "```rust\nlet x = 1;\n```\n\n",
        "| K | V |\n| --- | --- |\n| a | b |\n\n",
        "---\n"
    );
    let encoded = rtf::encode(full_md).unwrap();
    let round = rtf::decode(&encoded).unwrap();
    assert!(!round.lossy);
    for needle in [
        "Heading",
        "**bold**",
        "*italic*",
        "***both***",
        "Drin (https://drin.dev)",
        "bullet one",
        "let x = 1;",
        "| K | V |",
    ] {
        assert!(round.text.contains(needle), "missing {needle:?} in:\n{}", round.text);
    }
}

#[test]
fn xlsx_invalid_empty_caps_cell_types_empty_si_and_overflow_col_ref() {
    assert!(xlsx::decode(&[]).is_err());
    assert!(xlsx::decode(b"not zip").is_err());
    let mut no_wb = ZipWriter::new();
    no_wb.add_stored("a.xml", b"<a/>");
    assert!(xlsx::decode(&no_wb.finish()).unwrap_err().contains("xl/workbook.xml"));
    let mut bad_utf8 = ZipWriter::new();
    bad_utf8.add_stored("xl/workbook.xml", &[0xFF, 0x80]);
    assert!(xlsx::decode(&bad_utf8.finish()).unwrap_err().contains("UTF-8"));

    // Empty sheet, empty <si/>, OOB shared string, t="b"/"str"/"e", overflow col refs, and MAX_COLS cap.
    let mut z = ZipWriter::new();
    z.add_deflated("xl/sharedStrings.xml", b"<sst><si/><si><t>Second</t></si></sst>");
    z.add_deflated(
        "xl/workbook.xml",
        br#"<workbook><sheets><sheet name="Empty" r:id="r1"/><sheet name="Types" r:id="r2"/></sheets></workbook>"#,
    );
    z.add_deflated(
        "xl/_rels/workbook.xml.rels",
        br#"<Relationships>
            <Relationship Id="r1" Target="worksheets/s1.xml"/>
            <Relationship Id="r2" Target="worksheets/s2.xml"/>
        </Relationships>"#,
    );
    z.add_deflated("xl/worksheets/s1.xml", b"<worksheet><sheetData/></worksheet>");
    z.add_deflated(
        "xl/worksheets/s2.xml",
        br#"<worksheet><sheetData>
            <row r="1">
                <c r="A1" t="s"><v>1</v></c>
                <c r="B1" t="s"><v>9999</v></c>
                <c r="C1" t="b"><v>0</v></c>
                <c r="D1" t="str"><v>formula_val</v></c>
                <c r="E1" t="e"><v>#DIV/0!</v></c>
                <c r="EA1"><v>past_max_cols</v></c>
                <c r="ZZZZZZZZZZZ1"><v>huge_col</v></c>
                <c r="ZZZZZZZZZZZZZZZZ1"><v>overflow_col</v></c>
            </row>
        </sheetData></worksheet>"#,
    );
    let dec = xlsx::decode(&z.finish()).unwrap();
    assert!(dec.text.contains("*(empty sheet)*"), "{}", dec.text);
    assert!(dec.text.contains("| Second |  | FALSE | formula_val | #DIV/0! |"), "{}", dec.text);
    assert!(!dec.text.contains("past_max_cols"), "col >= MAX_COLS must be truncated");
    assert!(dec.warnings.iter().any(|w| w.contains("truncated")), "{:?}", dec.warnings);

    // MAX_SHEETS cap (65 sheets -> truncated to 64 + warning).
    let mut z_sheets = ZipWriter::new();
    let mut wb = String::from("<workbook><sheets>");
    for i in 1..=(xlsx::MAX_SHEETS + 1) {
        wb.push_str(&format!(r#"<sheet name="S{i}"/>"#));
    }
    wb.push_str("</sheets></workbook>");
    z_sheets.add_deflated("xl/workbook.xml", wb.as_bytes());
    let dec_s = xlsx::decode(&z_sheets.finish()).unwrap();
    assert!(dec_s.text.contains("## S64") && !dec_s.text.contains("## S65"));
    assert!(dec_s.warnings.iter().any(|w| w.contains("truncated")));

    // MAX_ROWS cap (5005 rows -> truncated to 5000 + warning).
    let mut z_rows = ZipWriter::new();
    z_rows.add_deflated("xl/workbook.xml", br#"<workbook><sheets><sheet name="Big"/></sheets></workbook>"#);
    let mut sheet = String::from("<worksheet><sheetData>");
    for r in 1..=(xlsx::MAX_ROWS + 5) {
        sheet.push_str(&format!(r#"<row r="{r}"><c r="A{r}"><v>{r}</v></c></row>"#));
    }
    sheet.push_str("</sheetData></worksheet>");
    z_rows.add_deflated("xl/worksheets/sheet1.xml", sheet.as_bytes());
    let dec_r = xlsx::decode(&z_rows.finish()).unwrap();
    assert!(dec_r.warnings.iter().any(|w| w.contains("truncated")));
    assert!(dec_r.text.contains("| 5000 |") && !dec_r.text.contains("| 5001 |"));
}
