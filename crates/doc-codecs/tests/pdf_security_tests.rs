//! Security, bomb-guard, filter/predictor, encoding, and writer round-trip tests
//! for `pdf_parser`, `pdf_extract`, and `pdf_writer`.

#![cfg(feature = "pdf")]

use doc_codecs::{
    pdf_extract,
    pdf_parser::{self, PdfObj, MAX_STREAM_BYTES, MAX_TOTAL_STREAM_BYTES},
    pdf_writer,
};
use std::borrow::Cow;

fn ascii85_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(4) {
        if chunk.len() == 4 && chunk == [0, 0, 0, 0] {
            out.push(b'z');
            continue;
        }
        let mut buf = [0u8; 4];
        buf[..chunk.len()].copy_from_slice(chunk);
        let mut val = u32::from_be_bytes(buf);
        let mut digits = [0u8; 5];
        for d in digits.iter_mut().rev() {
            *d = (val % 85) as u8 + b'!';
            val /= 85;
        }
        out.extend_from_slice(&digits[..chunk.len() + 1]);
    }
    out.extend_from_slice(b"~>");
    out
}

fn paeth_ref(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (i32::from(a), i32::from(b), i32::from(c));
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn build_xref_pdf(objs: &[(u32, Vec<u8>)], root: u32, info: Option<u32>) -> Vec<u8> {
    let mut pdf = Vec::from(&b"%PDF-1.4\n"[..]);
    let mut offs = Vec::new();
    let mut max_id = 0u32;
    for (id, body) in objs {
        max_id = max_id.max(*id);
        offs.push((*id, pdf.len()));
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref_off = pdf.len();
    pdf.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
    for (id, off) in offs {
        pdf.extend_from_slice(format!("{id} 1\n{off:010} 00000 n \n").as_bytes());
    }
    let info_part = info.map_or(String::new(), |i| format!(" /Info {i} 0 R"));
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {} /Root {root} 0 R{info_part} >>\nstartxref\n{xref_off}\n%%EOF\n", max_id + 1)
            .as_bytes(),
    );
    pdf
}

fn stream_obj(dict_entries: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = format!("<< /Length {} {dict_entries} >>\nstream\n", payload.len()).into_bytes();
    out.extend_from_slice(payload);
    out.extend_from_slice(b"\nendstream");
    out
}

#[test]
fn ascii85_and_asciihex_filters_edge_cases_and_limits() {
    // ASCII85: 'z' shortcut + 1-, 2-, 3-, and 4-byte trailing partials.
    for sample in
        [&[0u8, 0, 0, 0][..], &[0, 0, 0, 0, 0x41], &[0x41, 0x42], &[0xFF, 0xFE, 0xFD], b"Hello, Drin PDF ASCII85!"]
    {
        let encoded = ascii85_encode(sample);
        let obj = PdfObj { dict: Cow::Borrowed(b"<< /Filter /ASCII85Decode >>"), stream: Some(Cow::Owned(encoded)) };
        let mut budget = 0;
        let decoded = pdf_parser::decompress_stream(&obj, &mut budget).unwrap();
        assert_eq!(decoded.as_ref(), sample, "ASCII85 mismatch for {sample:?}");
    }

    // ASCII85 invalid chars, mid-group 'z', full overflow (> u32::MAX), and partial overflow.
    for bad in [b"a{b~>" as &[u8], b"azb~>", b"uuuuu~>", b"s8W-\"~>", b"s8W-~>"] {
        let obj = PdfObj { dict: Cow::Borrowed(b"<< /Filter /A85 >>"), stream: Some(Cow::Borrowed(bad)) };
        let mut budget = 0;
        assert!(pdf_parser::decompress_stream(&obj, &mut budget).is_err(), "expected error for {bad:?}");
    }

    // ASCII85 size limit ('z' expands 1 byte -> 4 bytes; > MAX_STREAM_BYTES / 4 blows the 16 MiB cap).
    let z_bomb = vec![b'z'; MAX_STREAM_BYTES / 4 + 1];
    let obj = PdfObj { dict: Cow::Borrowed(b"<< /Filter /ASCII85Decode >>"), stream: Some(Cow::Owned(z_bomb)) };
    let mut budget = 0;
    assert!(pdf_parser::decompress_stream(&obj, &mut budget).unwrap_err().contains("size limit"));

    // ASCIIHex: valid with whitespace, odd nibble (padded with 0), invalid char, and raw size limit.
    let hex_ok = PdfObj { dict: Cow::Borrowed(b"<< /Filter /AHx >>"), stream: Some(Cow::Borrowed(b"41 42\n4>")) };
    let mut budget = 0;
    assert_eq!(pdf_parser::decompress_stream(&hex_ok, &mut budget).unwrap().as_ref(), &[0x41, 0x42, 0x40]);

    let hex_bad =
        PdfObj { dict: Cow::Borrowed(b"<< /Filter /ASCIIHexDecode >>"), stream: Some(Cow::Borrowed(b"41GG>")) };
    assert!(pdf_parser::decompress_stream(&hex_bad, &mut budget).is_err());

    let hex_huge = vec![b'A'; MAX_STREAM_BYTES + 1];
    let hex_ovf = PdfObj { dict: Cow::Borrowed(b"<< /Filter /ASCIIHexDecode >>"), stream: Some(Cow::Owned(hex_huge)) };
    assert!(pdf_parser::decompress_stream(&hex_ovf, &mut budget).unwrap_err().contains("size limit"));
}

#[test]
fn flate_decode_bomb_and_cumulative_stream_budget_are_rejected() {
    // Single FlateDecode bomb (> 16 MiB).
    let zeros_over_16m = vec![0u8; MAX_STREAM_BYTES + 4096];
    let bomb = miniz_oxide::deflate::compress_to_vec_zlib(&zeros_over_16m, 1);
    drop(zeros_over_16m);
    let bomb_pdf = build_xref_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec()),
            (4, stream_obj("/Filter /FlateDecode", &bomb)),
        ],
        1,
        None,
    );
    assert!(pdf_extract::decode(&bomb_pdf).unwrap_err().contains("FlateDecode"));

    // Cumulative MAX_TOTAL_STREAM_BYTES (> 32 MiB): 3 pages * 12 MiB = 36 MiB.
    let zeros_12m = vec![0u8; 12 * 1024 * 1024];
    let comp_12m = miniz_oxide::deflate::compress_to_vec_zlib(&zeros_12m, 1);
    drop(zeros_12m);
    let cum_pdf = build_xref_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".to_vec()),
            (4, b"<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>".to_vec()),
            (5, b"<< /Type /Page /Parent 2 0 R /Contents 8 0 R >>".to_vec()),
            (6, stream_obj("/Filter /FlateDecode", &comp_12m)),
            (7, stream_obj("/Filter /FlateDecode", &comp_12m)),
            (8, stream_obj("/Filter /FlateDecode", &comp_12m)),
        ],
        1,
        None,
    );
    assert!(pdf_extract::decode(&cum_pdf).unwrap_err().contains("budget"));
    assert_eq!(MAX_TOTAL_STREAM_BYTES, 32 * 1024 * 1024);
}

#[test]
fn png_predictors_0_1_3_4_and_tiff_predictor_2_reconstruct_exact_bytes() {
    let rows: [[u8; 6]; 4] =
        [[10, 20, 35, 250, 5, 100], [15, 25, 30, 240, 20, 90], [200, 10, 255, 0, 128, 64], [12, 34, 56, 78, 90, 112]];
    let expected: Vec<u8> = rows.iter().flat_map(|r| r.iter().copied()).collect();

    // Test PNG filters 0 (None), 1 (Sub), 3 (Average), 4 (Paeth) individually and mixed with bpp=2 (Colors=2).
    let bpp = 2usize;
    for filter in [0u8, 1, 3, 4] {
        let mut encoded = Vec::new();
        let mut prev = [0u8; 6];
        for row in &rows {
            encoded.push(filter);
            for i in 0..6 {
                let left = if i >= bpp { row[i - bpp] } else { 0 };
                let up = prev[i];
                let up_left = if i >= bpp { prev[i - bpp] } else { 0 };
                let pred = match filter {
                    0 => 0,
                    1 => left,
                    3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                    4 => paeth_ref(left, up, up_left),
                    _ => unreachable!(),
                };
                encoded.push(row[i].wrapping_sub(pred));
            }
            prev = *row;
        }
        let comp = miniz_oxide::deflate::compress_to_vec_zlib(&encoded, 6);
        let obj = PdfObj {
            dict: Cow::Borrowed(
                b"<< /Filter /FlateDecode /DecodeParms << /Predictor 15 /Columns 3 /Colors 2 /BitsPerComponent 8 >> >>",
            ),
            stream: Some(Cow::Owned(comp)),
        };
        let mut budget = 0;
        let out = pdf_parser::decompress_stream(&obj, &mut budget).unwrap();
        assert_eq!(out.as_ref(), expected.as_slice(), "PNG filter {filter} failed");
    }

    // TIFF Predictor 2 (horizontal differencing, Colors=3, Columns=2 => 6 bytes/row).
    let mut tiff_encoded = Vec::new();
    for row in &rows {
        for i in 0..6 {
            let left = if i >= 3 { row[i - 3] } else { 0 };
            tiff_encoded.push(row[i].wrapping_sub(left));
        }
    }
    let tiff_comp = miniz_oxide::deflate::compress_to_vec_zlib(&tiff_encoded, 6);
    let tiff_obj = PdfObj {
        dict: Cow::Borrowed(
            b"<< /Filter /FlateDecode /DecodeParms << /Predictor 2 /Columns 2 /Colors 3 /BitsPerComponent 8 >> >>",
        ),
        stream: Some(Cow::Owned(tiff_comp)),
    };
    let mut budget = 0;
    let tiff_out = pdf_parser::decompress_stream(&tiff_obj, &mut budget).unwrap();
    assert_eq!(tiff_out.as_ref(), expected.as_slice(), "TIFF Predictor 2 failed");
}

#[test]
fn pdf_malformed_headers_bad_xref_w_cycles_encrypted_xref_indirect_length_contents_array_and_fallback() {
    // 0-byte, non-PDF, %PDF- past byte 1024.
    assert!(pdf_extract::decode(&[]).unwrap_err().contains("%PDF-"));
    assert!(pdf_extract::decode(b"not a pdf").unwrap_err().contains("%PDF-"));
    let mut late_hdr = vec![b' '; 1025];
    late_hdr.extend_from_slice(b"%PDF-1.4\n%%EOF\n");
    assert!(pdf_extract::decode(&late_hdr).unwrap_err().contains("%PDF-"));

    // Truncated xref / stream / dict never panic.
    for trunc in [
        b"%PDF-1.4\nxref\n0 5\n00000" as &[u8],
        b"%PDF-1.4\n1 0 obj\n<< /Length 10 >>\nstream\nabc",
        b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Broken (unclosed",
    ] {
        let _ = pdf_extract::decode(trunc);
    }

    // Bad XRef /W widths (missing /W, len != 3, width > 8, sum == 0).
    for bad_w in ["", "/W [1 2]", "/W [9 1 1]", "/W [0 0 0]"] {
        let mut pdf = Vec::from(&b"%PDF-1.5\n"[..]);
        let off = pdf.len();
        pdf.extend_from_slice(
            format!("1 0 obj\n<< /Type /XRef /Size 2 {bad_w} /Length 0 >>\nstream\n\nendstream\nendobj\n").as_bytes(),
        );
        pdf.extend_from_slice(format!("startxref\n{off}\n%%EOF\n").as_bytes());
        assert!(pdf_extract::decode(&pdf).is_err(), "bad XRef `{bad_w}` must error");
    }

    // Encrypted /XRef stream rejected both via startxref and fallback scan.
    let mut enc_xref = Vec::from(&b"%PDF-1.5\n"[..]);
    let off = enc_xref.len();
    enc_xref.extend_from_slice(
        b"1 0 obj\n<< /Type /XRef /Size 2 /W [1 2 1] /Encrypt 2 0 R /Length 0 >>\nstream\n\nendstream\nendobj\n",
    );
    let mut enc_fallback = enc_xref.clone();
    enc_fallback.extend_from_slice(b"%%EOF\n");
    enc_xref.extend_from_slice(format!("startxref\n{off}\n%%EOF\n").as_bytes());
    assert!(pdf_extract::decode(&enc_xref).unwrap_err().contains("encrypted"));
    assert!(pdf_extract::decode(&enc_fallback).unwrap_err().contains("encrypted"));

    // Cyclic 2-node /Prev xref chain (x2 -> /Prev x1 -> /Prev x2) terminates cleanly and decodes page.
    let mut cyc = Vec::from(&b"%PDF-1.4\n"[..]);
    let o1 = cyc.len();
    cyc.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    let o2 = cyc.len();
    cyc.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    let o3 = cyc.len();
    cyc.extend_from_slice(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>\nendobj\n");
    let o4 = cyc.len();
    cyc.extend_from_slice(b"4 0 obj\n<< /Length 26 >>\nstream\nBT (Cycle ok) Tj ET       \nendstream\nendobj\n");
    let x1 = cyc.len();
    let x1_hdr = format!(
        "xref\n1 4\n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \n{o4:010} 00000 n \ntrailer\n<< /Size 5 /Root 1 0 R /Prev "
    );
    let x2 = x1 + x1_hdr.len() + 10 + " >>\n".len();
    cyc.extend_from_slice(x1_hdr.as_bytes());
    cyc.extend_from_slice(format!("{x2:010} >>\n").as_bytes());
    assert_eq!(cyc.len(), x2);
    cyc.extend_from_slice(
        format!(
            "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 5 /Root 1 0 R /Prev {x1} >>\nstartxref\n{x2}\n%%EOF\n"
        )
        .as_bytes(),
    );
    assert!(pdf_extract::decode(&cyc).unwrap().text.contains("Cycle ok"));

    // Cyclic /Pages -> /Kids tree & >64-deep /Pages chain terminate without stack overflow.
    let cyclic_pages = build_xref_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Pages /Kids [2 0 R 4 0 R] /Count 1 >>".to_vec()),
            (4, b"<< /Type /Page /Parent 3 0 R /Contents 5 0 R >>".to_vec()),
            (5, stream_obj("", b"BT (Tree cycle ok) Tj ET")),
        ],
        1,
        None,
    );
    assert!(pdf_extract::decode(&cyclic_pages).unwrap().text.contains("Tree cycle ok"));

    let mut deep_objs = vec![(1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec())];
    for id in 2u32..72 {
        deep_objs.push((id, format!("<< /Type /Pages /Kids [{} 0 R] /Count 1 >>", id + 1).into_bytes()));
    }
    deep_objs.push((72, b"<< /Type /Page /Parent 71 0 R /Contents 73 0 R >>".to_vec()));
    deep_objs.push((73, stream_obj("", b"BT (Deep leaf) Tj ET")));
    let deep_pdf = build_xref_pdf(&deep_objs, 1, None);
    // Depth > 64 stops tree walk cleanly and falls back to object-sorted /Type /Page collection!
    assert!(pdf_extract::decode(&deep_pdf).unwrap().text.contains("Deep leaf"));

    // Indirect /Length N 0 R (with literal `endstream` inside payload!) + /Contents array (direct & indirect).
    let inner_payload = b"BT (Part1 endstream inside) Tj ET";
    let mut obj4_indirect_len = b"<< /Length 5 0 R >>\nstream\n".to_vec();
    obj4_indirect_len.extend_from_slice(inner_payload);
    obj4_indirect_len.extend_from_slice(b"\nendstream");
    let array_pdf = build_xref_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R 8 0 R] /Count 2 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents [4 0 R 6 0 R] >>".to_vec()),
            (4, obj4_indirect_len),
            (5, format!("{}", inner_payload.len()).into_bytes()),
            (6, stream_obj("", b"BT (Part2) Tj ET")),
            (7, b"[6 0 R]".to_vec()),
            (8, b"<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>".to_vec()),
        ],
        1,
        None,
    );
    let dec_arr = pdf_extract::decode(&array_pdf).unwrap();
    assert!(dec_arr.text.contains("Part1 endstream inside"), "indirect /Length failed: {}", dec_arr.text);
    assert!(dec_arr.text.contains("Part2"), "contents array failed: {}", dec_arr.text);

    // Fallback BT scan without /Pages or /Catalog.
    let no_pages =
        b"%PDF-1.4\n1 0 obj\n<< /Length 26 >>\nstream\nBT (Fallback BT scan) Tj ET\nendstream\nendobj\n%%EOF\n";
    assert!(pdf_extract::decode(no_pages).unwrap().text.contains("Fallback BT scan"));
}

#[test]
fn pdf_encodings_differences_inherited_resources_cmap_array_tj_warnings_and_literal_bytes() {
    // parse_literal_bytes: octal escapes, nested parens, line continuation, standard escapes.
    let (lit, consumed) = pdf_parser::parse_literal_bytes(b"(a(b(c))d\\101\\050\\7\\\n\\n\\r\\t\\b\\f\\\\\\(\\))rest");
    assert_eq!(consumed, b"(a(b(c))d\\101\\050\\7\\\n\\n\\r\\t\\b\\f\\\\\\(\\))".len());
    assert_eq!(lit, b"a(b(c))dA(\x07\n\r\t\x08\x0C\\()");

    // Build a PDF exercising:
    // - UTF-16BE /Title with emoji ("Hi🚀")
    // - Inherited /Resources on /Pages (Page has no /Resources)
    // - /F1: MacRomanEncoding
    // - /F2: /Differences [1 /fi /fl /Euro /uni03A9]
    // - /F3: ToUnicode CMap with bfrange array form [<0041> <00660069> <03A9>]
    // - TJ kerning array + /Subtype /Image object
    let cmap = b"beginbfrange\n<0001> <0003> [<0041> <00660069> <03A9>]\nendbfrange\n";
    let mut content = Vec::new();
    content.extend_from_slice(b"BT /F1 12 Tf 50 700 Td (");
    content.extend_from_slice(&[0x80, 0x8E, 0xDB, 0xD0, 0xD1]); // Ä é € – — in MacRoman
    content.extend_from_slice(b") Tj 0 -20 Td /F2 12 Tf (");
    content.extend_from_slice(&[1, 2, 3, 4]); // fi fl € Ω via /Differences
    content.extend_from_slice(b") Tj 0 -20 Td /F3 12 Tf <000100020003> Tj ");
    content.extend_from_slice(b"0 -20 Td /F1 12 Tf [(Hello) -250 (World) -20 (!) 50 (end)] TJ ET");

    let mut info = b"<< /Title (".to_vec();
    info.extend_from_slice(&[0xFE, 0xFF, 0x00, b'H', 0x00, b'i', 0xD8, 0x3D, 0xDE, 0x80]);
    info.extend_from_slice(b") >>");

    let pdf = build_xref_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources << /Font << /F1 4 0 R /F2 5 0 R /F3 6 0 R >> >> >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 8 0 R >>".to_vec()),
            (4, b"<< /Type /Font /Subtype /Type1 /Encoding /MacRomanEncoding >>".to_vec()),
            (5, b"<< /Type /Font /Subtype /Type1 /Encoding << /BaseEncoding /WinAnsiEncoding /Differences [1 /fi /fl /Euro /uni03A9] >> >>".to_vec()),
            (6, b"<< /Type /Font /Subtype /Type0 /ToUnicode 7 0 R >>".to_vec()),
            (7, stream_obj("", cmap)),
            (8, stream_obj("", &content)),
            (9, info),
            (10, b"<< /Type /XObject /Subtype /Image /Width 1 /Height 1 >>".to_vec()),
        ],
        1,
        Some(9),
    );

    let dec = pdf_extract::decode(&pdf).unwrap();
    assert_eq!(dec.title.as_deref(), Some("Hi🚀"));
    assert!(dec.text.contains("Äé€–—"), "MacRoman failed: {}", dec.text);
    assert!(dec.text.contains("fifl€Ω"), "Differences failed: {}", dec.text);
    assert!(dec.text.contains("AfiΩ"), "CMap bfrange array failed: {}", dec.text);
    assert!(dec.text.contains("Hello World!end"), "TJ kerning failed: {}", dec.text);
    assert!(dec.warnings.iter().any(|w| w.contains("embedded images")), "{:?}", dec.warnings);

    // Scanned / empty PDF surfaces no-extractable-text warning.
    let scanned = build_xref_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
            (3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec()),
            (4, stream_obj("", b"q 100 0 0 100 0 0 cm /Im1 Do Q")),
            (5, b"<< /Type /XObject /Subtype /Image /Width 10 /Height 10 >>".to_vec()),
        ],
        1,
        None,
    );
    let dec_scan = pdf_extract::decode(&scanned).unwrap();
    assert!(dec_scan.text.is_empty());
    assert!(dec_scan.warnings.iter().any(|w| w.contains("no extractable text")));
    assert!(dec_scan.warnings.iter().any(|w| w.contains("embedded images")));
}

#[test]
fn pdf_writer_empty_multipage_breaks_code_wrapping_and_winansi_escapes_round_trip() {
    // Empty Markdown produces valid 1-page PDF.
    let empty_pdf = pdf_writer::encode("").unwrap();
    assert_eq!(pdf_parser::parse(&empty_pdf).unwrap().page_order.len(), 1);
    let empty_dec = pdf_extract::decode(&empty_pdf).unwrap();
    assert!(empty_dec.text.is_empty());

    // Multi-page overflow (80 lines overflows A4 height into >= 2 pages).
    let many_lines: String = (1..=80).map(|i| format!("Line number {i}\n")).collect();
    let multi_pdf = pdf_writer::encode(&many_lines).unwrap();
    assert!(pdf_parser::parse(&multi_pdf).unwrap().page_order.len() >= 2);
    let multi_dec = pdf_extract::decode(&multi_pdf).unwrap();
    assert!(multi_dec.text.contains("Line number 1") && multi_dec.text.contains("Line number 80"));
    assert!(multi_dec.text.contains("\n\n---\n\n"));

    // Explicit `---` page break + code fence + long-line wrapping + WinAnsi 0x80..0xFF + escaped `()\`.
    let long_sentence = "wrapping ".repeat(30);
    let md = format!(
        concat!(
            "WinAnsi: € … — – “quoted” • ™ café naïve über ÿ\n\n",
            "Escaped: (parens) and \\\\ slash\n\n",
            "```rust\nlet x = (1 + 2);\n```\n\n",
            "{long}\n\n",
            "---\n\n",
            "Page two content\n"
        ),
        long = long_sentence.trim()
    );
    let (bytes, warnings) = pdf_writer::encode_with_warnings(&md).unwrap();
    assert!(warnings.is_empty(), "all WinAnsi chars must encode cleanly: {warnings:?}");
    let parsed = pdf_parser::parse(&bytes).unwrap();
    assert_eq!(parsed.page_order.len(), 2);

    let dec = pdf_extract::decode(&bytes).unwrap();
    assert!(!dec.lossy, "clean WinAnsi PDF should not be lossy: {:?}", dec.warnings);
    assert!(dec.text.contains("€ … — – “quoted” • ™ café naïve über ÿ"), "WinAnsi round-trip: {}", dec.text);
    assert!(dec.text.contains("(parens) and \\ slash"), "escaped ()\\ round-trip: {}", dec.text);
    assert!(dec.text.contains("let x = (1 + 2);"), "code fence round-trip: {}", dec.text);
    assert!(dec.text.contains("\n\n---\n\nPage two content"), "page break round-trip: {}", dec.text);
    assert_eq!(dec.text.matches("wrapping").count(), 30, "wrapped words must all survive");
}
