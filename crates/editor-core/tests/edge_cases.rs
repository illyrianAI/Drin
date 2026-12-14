//! Edge-case integration tests for `editor-core`: encoding/streaming boundaries, hostile UTF-8/UTF-16,
//! Unicode combining/ZWJ/RTL text, document APIs, multi-cursor, diff limits, and search budgets.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use editor_core::{
    diff::{self, DiffError},
    editing::{self, Motion, Selection},
    lines::{self, CaseKind},
    multi_cursor,
    position::{byte_to_char, char_to_byte, LineCol},
    search::apply_preserve_case,
    words, Buffer, Document, LineEnding, SearchQuery, TextEncoding,
};
use std::{
    collections::HashSet,
    io::{self, Read},
};

struct ChunkReader<'a> {
    bytes: &'a [u8],
    chunk: usize,
}

impl Read for ChunkReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = out.len().min(self.chunk).min(self.bytes.len());
        out[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

fn read_all_modes(bytes: &[u8], chunk: usize) -> (Document, Document, Document) {
    let from_bytes = Document::from_bytes(bytes, None);
    let from_reader = Document::from_reader(&mut &bytes[..], None).unwrap();
    let from_chunked = Document::from_reader(&mut ChunkReader { bytes, chunk }, None).unwrap();
    (from_bytes, from_reader, from_chunked)
}

#[test]
fn zero_byte_bom_only_and_single_invalid_byte_roundtrip() {
    struct BomCase<'a> {
        raw: &'a [u8],
        enc: TextEncoding,
        text: &'a str,
        lossy: bool,
        written: &'a [u8],
    }
    let bom_cases = [
        BomCase { raw: b"", enc: TextEncoding::Utf8, text: "", lossy: false, written: b"" },
        BomCase { raw: b"\xEF\xBB\xBF", enc: TextEncoding::Utf8Bom, text: "", lossy: false, written: b"\xEF\xBB\xBF" },
        BomCase { raw: &[0xFF, 0xFE], enc: TextEncoding::Utf16Le, text: "", lossy: false, written: &[0xFF, 0xFE] },
        BomCase { raw: &[0xFE, 0xFF], enc: TextEncoding::Utf16Be, text: "", lossy: false, written: &[0xFE, 0xFF] },
        BomCase {
            raw: &[0xFF],
            enc: TextEncoding::Utf8,
            text: "\u{FFFD}",
            lossy: true,
            written: "\u{FFFD}".as_bytes(),
        },
    ];

    for BomCase { raw, enc, text, lossy, written } in bom_cases {
        let (a, b, c) = read_all_modes(raw, 1);
        for doc in [&a, &b, &c] {
            assert_eq!(doc.encoding, enc, "raw={raw:x?}");
            assert_eq!(doc.line_ending, LineEnding::PLATFORM, "raw={raw:x?}");
            assert_eq!(doc.lossy, lossy, "raw={raw:x?}");
            assert_eq!(doc.to_text(), text, "raw={raw:x?}");
            let mut out = Vec::new();
            doc.write_to(&mut out).unwrap();
            assert_eq!(out, written, "write_to raw={raw:x?}");
        }

        // Exact decoded byte budget succeeds; budget - 1 fails for non-empty decoded output.
        let exact = Document::from_reader_limited(&mut &raw[..], None, text.len()).unwrap();
        assert_eq!(exact.to_text(), text);
        if !text.is_empty() {
            let err = Document::from_reader_limited(&mut &raw[..], None, text.len() - 1).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
        }
    }
}

#[test]
fn mixed_line_endings_lone_cr_and_block_boundary_splits() {
    const BLOCK: usize = 64 * 1024;

    // Mixed CRLF/LF/CR and lone \r at EOF.
    for (raw, expected_text, expected_le) in [
        (&b"a\r\nb\nc\rd\r"[..], "a\nb\nc\rd\r", LineEnding::CrLf),
        (&b"a\nb\r\nc\r"[..], "a\nb\nc\r", LineEnding::Lf),
        (&b"only\rlone\rcr\r"[..], "only\rlone\rcr\r", LineEnding::PLATFORM),
        (&b"\r"[..], "\r", LineEnding::PLATFORM),
    ] {
        let (a, b, c) = read_all_modes(raw, 1);
        for doc in [&a, &b, &c] {
            assert_eq!(doc.to_text(), expected_text);
            assert_eq!(doc.line_ending, expected_le);
            assert!(!doc.lossy);
        }
    }

    // \r\n split right across the 64 KiB streaming BLOCK boundary (byte 65535 = '\r', 65536 = '\n').
    let mut split_crlf = vec![b'a'; BLOCK - 1];
    split_crlf.extend_from_slice(b"\r\ntail\r");
    let (a, b, c) = read_all_modes(&split_crlf, BLOCK);
    for doc in [&a, &b, &c] {
        assert_eq!(doc.line_ending, LineEnding::CrLf);
        assert_eq!(doc.to_text().len(), BLOCK - 1 + 1 + 5);
        assert!(doc.to_text().ends_with("a\ntail\r"));
        assert!(!doc.lossy);
    }

    // Lone \r at the 64 KiB boundary followed by a normal character must stay '\r'.
    let mut split_lone_cr = vec![b'a'; BLOCK - 1];
    split_lone_cr.extend_from_slice(b"\rx\n");
    let (a, b, c) = read_all_modes(&split_lone_cr, BLOCK);
    for doc in [&a, &b, &c] {
        assert_eq!(doc.line_ending, LineEnding::Lf);
        assert!(doc.to_text().ends_with("a\rx\n"));
    }

    // 2-, 3-, and 4-byte UTF-8 characters split across the 64 KiB BLOCK boundary (with and without BOM).
    for (ch, prefix_bom) in [("é", false), ("日", false), ("😀", false), ("😀", true)] {
        let bom: &[u8] = if prefix_bom { b"\xEF\xBB\xBF" } else { b"" };
        for lead in 1..ch.len() {
            let mut raw = Vec::with_capacity(BLOCK + 16);
            raw.extend_from_slice(bom);
            raw.resize(BLOCK - lead, b'x');
            raw.extend_from_slice(ch.as_bytes());
            raw.extend_from_slice(b"end\n");
            let (a, b, c) = read_all_modes(&raw, BLOCK);
            assert_eq!(b.to_text(), a.to_text());
            assert_eq!(c.to_text(), a.to_text());
            assert!(!b.lossy && !c.lossy, "split {ch} lead={lead} bom={prefix_bom} must not be lossy");
            assert!(b.to_text().ends_with(&format!("{ch}end\n")));
        }
    }

    // UTF-16 surrogate pair split across the 64 KiB BLOCK boundary (LE and BE, even and odd chunk cuts).
    for enc in [TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
        // BOM (2 bytes) + 32766 ASCII units (65532 bytes) puts the high surrogate at bytes 65534..65536
        // and the low surrogate at bytes 65536..65538.
        let mut text = "a".repeat((BLOCK - 4) / 2);
        text.push_str("😀\r\nend");
        let raw = enc.encode(&text);
        let (a, b, c) = read_all_modes(&raw, BLOCK);
        let odd = Document::from_reader(&mut ChunkReader { bytes: &raw, chunk: BLOCK - 1 }, None).unwrap();
        for doc in [&b, &c, &odd] {
            assert_eq!(doc.encoding, enc);
            assert_eq!(doc.line_ending, LineEnding::CrLf);
            assert!(!doc.lossy, "{enc:?} split surrogate pair must not be lossy");
            assert_eq!(doc.to_text(), a.to_text());
        }
    }
}

#[test]
fn crlf_write_str_handles_utf16_and_lines_over_4096_bytes() {
    let long_a = "x".repeat(4095);
    let long_b = "y".repeat(4096);
    let long_c = "z".repeat(5000);
    let text = format!("short\n{long_a}\n{long_b}\n{long_c}\n\n😀日{long_c}");

    for enc in [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
        let mut out = Vec::new();
        enc.write_bom(&mut out).unwrap();
        LineEnding::CrLf.write_str(&mut out, enc, &text).unwrap();

        let expected = enc.encode(&text.replace('\n', "\r\n"));
        assert_eq!(out, expected, "CrLf.write_str mismatch for {enc:?}");
    }

    // Also test a >4096-byte single line with no trailing newline in UTF-8.
    let single = "q".repeat(6000);
    let mut out = Vec::new();
    LineEnding::CrLf.write_str(&mut out, TextEncoding::Utf8, &single).unwrap();
    assert_eq!(out, single.as_bytes());
}

#[test]
fn invalid_utf8_reversed_utf16_surrogates_and_nul_bytes_roundtrip() {
    // Overlong UTF-8 sequences, UTF-8-encoded surrogates (\xED\xA0\x80 .. \xED\xBF\xBF), and > U+10FFFF.
    let hostile_utf8: &[&[u8]] = &[
        b"a\xC0\x80b",         // overlong NUL
        b"a\xC1\xAFb",         // overlong '/'
        b"a\xE0\x80\xAFb",     // 3-byte overlong '/'
        b"a\xF0\x80\x80\xAFb", // 4-byte overlong '/'
        b"a\xED\xA0\x80b",     // UTF-8 encoded high surrogate U+D800
        b"a\xED\xBF\xBFb",     // UTF-8 encoded low surrogate U+DFFF
        b"a\xF4\x90\x80\x80b", // code point > U+10FFFF
    ];
    for &raw in hostile_utf8 {
        let (a, b, c) = read_all_modes(raw, 2);
        assert!(a.lossy && b.lossy && c.lossy, "expected lossy for {raw:x?}");
        assert_eq!(b.to_text(), a.to_text(), "reader mismatch for {raw:x?}");
        assert_eq!(c.to_text(), a.to_text(), "chunked mismatch for {raw:x?}");
        assert!(a.to_text().starts_with('a') && a.to_text().ends_with('b'));
        assert!(a.to_text().contains('\u{FFFD}'));
    }

    // Reversed UTF-16 surrogates (low 0xDC00 followed by high 0xD800) + stray low before valid pair.
    let reversed_le = [0xFF, 0xFE, 0x00, 0xDC, 0x00, 0xD8];
    let reversed_be = [0xFE, 0xFF, 0xDC, 0x00, 0xD8, 0x00];
    for raw in [&reversed_le[..], &reversed_be[..]] {
        let (a, b, c) = read_all_modes(raw, 1);
        for doc in [&a, &b, &c] {
            assert!(doc.lossy);
            assert_eq!(doc.to_text(), "\u{FFFD}\u{FFFD}");
        }
    }
    let stray_then_emoji_le = [0xFF, 0xFE, 0x00, 0xDC, 0x3D, 0xD8, 0x00, 0xDE];
    let (a, b, c) = read_all_modes(&stray_then_emoji_le, 3);
    for doc in [&a, &b, &c] {
        assert!(doc.lossy);
        assert_eq!(doc.to_text(), "\u{FFFD}😀");
    }

    // Embedded NUL bytes round-trip losslessly across UTF-8, UTF-8 BOM, UTF-16LE, and UTF-16BE.
    let nul_text = "alpha\0beta\ngamma\0\0delta";
    for enc in [TextEncoding::Utf8, TextEncoding::Utf8Bom, TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
        let encoded = enc.encode(nul_text);
        let (a, b, c) = read_all_modes(&encoded, 7);
        for doc in [&a, &b, &c] {
            assert!(!doc.lossy, "{enc:?}");
            assert_eq!(doc.encoding, enc);
            assert_eq!(doc.to_text(), nul_text);
            let mut out = Vec::new();
            doc.write_to(&mut out).unwrap();
            assert_eq!(out, encoded, "{enc:?} NUL write_to round-trip");
        }
    }
}

#[test]
fn unicode_combining_zwj_and_rtl_across_core_modules() {
    let text = "cafe\u{0301} 👨‍👩‍👧‍👦\nمرحبا שלום\nstraße İstanbul\n";
    let buf = Buffer::from_text(text);

    // Buffer & position round-trips including mid-codepoint clamping.
    assert_eq!(buf.len(), text.len());
    assert_eq!(buf.len_chars(), text.chars().count());
    assert_eq!(buf.word_count(), 6);
    for (ch_idx, (byte_idx, _)) in text.char_indices().enumerate() {
        assert!(buf.is_char_boundary(byte_idx));
        assert_eq!(buf.byte_to_char(byte_idx), ch_idx);
        assert_eq!(buf.char_to_byte(ch_idx), byte_idx);
        assert_eq!(byte_to_char(text, byte_idx), ch_idx);
        assert_eq!(char_to_byte(text, ch_idx), byte_idx);
        let lc = LineCol::from_offset(text, byte_idx);
        assert_eq!(lc, buf.line_col(byte_idx));
        assert_eq!(lc.to_offset(text), byte_idx);
        assert_eq!(buf.offset_of(lc), byte_idx);
    }
    // Mid-UTF-8 byte offsets inside ZWJ emoji and Arabic letters never panic and clamp to boundaries.
    for probe in 0..=text.len() + 4 {
        let clamped = buf.clamp_range(probe..probe + 3);
        assert!(buf.is_char_boundary(clamped.start) && buf.is_char_boundary(clamped.end));
        let _ = LineCol::from_offset(text, probe);
    }

    // Editing motions walk cleanly forward and back across combining, ZWJ, and RTL scalars.
    let mut pos = 0;
    let mut steps = 0;
    while pos < buf.len() {
        let next = editing::move_head(&buf, pos, Motion::Right, &mut None);
        assert!(next > pos && buf.is_char_boundary(next));
        pos = next;
        steps += 1;
    }
    assert_eq!(steps, buf.len_chars());
    while pos > 0 {
        let prev = editing::move_head(&buf, pos, Motion::Left, &mut None);
        assert!(prev < pos && buf.is_char_boundary(prev));
        pos = prev;
    }
    let mut word_pos = 0;
    while word_pos < buf.len() {
        let next = editing::move_head(&buf, word_pos, Motion::WordRight, &mut None);
        assert!(next > word_pos && buf.is_char_boundary(next));
        word_pos = next;
    }
    while word_pos > 0 {
        let prev = editing::move_head(&buf, word_pos, Motion::WordLeft, &mut None);
        assert!(prev < word_pos && buf.is_char_boundary(prev));
        word_pos = prev;
    }

    // Lines operations on RTL, emoji, and case-expanding Unicode (`ß` -> `SS`, `İ` -> `i\u{0307}`).
    let rtl_start = text.find("مرحبا").unwrap();
    let dup = lines::duplicate(&buf, &Selection::caret(rtl_start)).unwrap();
    assert_eq!(dup.text, "مرحبا שלום\n");
    let moved = lines::move_lines(&buf, &Selection::caret(rtl_start), true).unwrap();
    assert!(moved.text.starts_with("مرحبا שלום\ncafe\u{0301} 👨‍👩‍👧‍👦\n"));

    let beta_start = text.find("straße").unwrap();
    let upper = lines::transform_case(
        &buf,
        &Selection { anchor: beta_start, head: beta_start + "straße".len() },
        CaseKind::Upper,
    )
    .unwrap();
    assert_eq!(upper.text, "STRASSE");
    assert_eq!(upper.select.len(), "STRASSE".len());

    let ist_start = text.find("İstanbul").unwrap();
    let lower = lines::transform_case(
        &buf,
        &Selection { anchor: ist_start, head: ist_start + "İstanbul".len() },
        CaseKind::Lower,
    )
    .unwrap();
    assert_eq!(lower.text, "i\u{0307}stanbul");
    assert_eq!(lower.select.len(), lower.text.len());

    // Words module extracts RTL words cleanly and skips combining/emoji noise.
    let found_words: Vec<&str> = words::words(text)
        .into_iter()
        .map(|(r, w)| {
            assert_eq!(&text[r], w);
            w
        })
        .collect();
    assert!(found_words.contains(&"مرحبا"));
    assert!(found_words.contains(&"שלום"));
    assert!(found_words.contains(&"straße"));
    assert!(found_words.contains(&"İstanbul"));
    let bad: HashSet<&str> = ["مرحبا", "שלום"].into();
    assert_eq!(words::occurrences(text, &bad).len(), 2);

    // Search across combining marks, ZWJ emoji, and RTL text on both &str and Buffer.
    for needle in ["e\u{0301}", "👨‍👩‍👧‍👦", "مرحبا", "שלום"] {
        let searcher = SearchQuery { pattern: needle.into(), ..Default::default() }.searcher().unwrap();
        let str_hits = searcher.find_all(text);
        let buf_hits = searcher.find_all(&buf);
        assert_eq!(str_hits.len(), 1, "needle={needle}");
        assert_eq!(buf_hits, str_hits);
        assert_eq!(&text[str_hits[0].clone()], needle);
    }

    // apply_preserve_case including `ß`, `İ`, caseless RTL scripts, and emoji.
    assert_eq!(apply_preserve_case("ALLCAPS", "straße"), "STRASSE");
    assert_eq!(apply_preserve_case("straße", "FOO"), "foo");
    assert_eq!(apply_preserve_case("Straße", "straße"), "Straße");
    assert_eq!(apply_preserve_case("Straße", "ßabc"), "SSabc");
    assert_eq!(apply_preserve_case("lower", "İSTANBUL"), "i\u{0307}stanbul");
    assert_eq!(apply_preserve_case("İ", "hello"), "HELLO");
    assert_eq!(apply_preserve_case("İzmir", "ankara"), "Ankara");
    assert_eq!(apply_preserve_case("مرحبا", "MixCase"), "MixCase");
    assert_eq!(apply_preserve_case("שלום", "MixCase"), "MixCase");
    assert_eq!(apply_preserve_case("👨‍👩‍👧‍👦", "MixCase"), "MixCase");
    assert_eq!(apply_preserve_case("Hello", ""), "");
}

#[test]
fn document_apis_multi_cursor_and_diff_edge_cases() {
    // edit_normalizing: plain, small CRLF, and large >256 KiB streaming CRLF paste.
    let mut doc = Document::from_bytes(b"start end", None);
    assert_eq!(doc.edit_normalizing(5..5, " mid"), 4);
    assert_eq!(doc.to_text(), "start mid end");
    assert_eq!(doc.edit_normalizing(0..0, "a\r\nb\r\n"), 4);
    assert_eq!(doc.to_text(), "a\nb\nstart mid end");
    let big_crlf = "line\r\n".repeat(50_000); // 300 KiB raw -> 250 KiB normalized (> 256 KiB SPLICE_LIMIT)
    let inserted = doc.edit_normalizing(0..0, &big_crlf);
    assert_eq!(inserted, 50_000 * 5);
    assert!(!doc.to_text().contains('\r'));
    assert!(doc.undo().is_some());
    assert_eq!(doc.to_text(), "a\nb\nstart mid end");

    // edit_batch: empty, unsorted, overlapping.
    let mut bdoc = Document::from_bytes(b"0123456789ab", None);
    assert!(bdoc.edit_batch(&[]).is_empty());
    assert!(!bdoc.is_dirty());
    // Unsorted + overlapping: (2..6, "X") overlaps (4..8, "Y") which is dropped; (0..1, "A") and (10..12, "Z") apply.
    let carets = bdoc.edit_batch(&[(10..12, "Z"), (4..8, "Y"), (2..6, "X"), (0..1, "A")]);
    assert_eq!(bdoc.to_text(), "A1X6789Z");
    assert_eq!(carets, vec![Selection::caret(1), Selection::caret(3), Selection::caret(8)]);
    assert!(bdoc.undo().is_some());
    assert_eq!(bdoc.to_text(), "0123456789ab");
    assert!(!bdoc.is_dirty());

    // snapshot_for_write, footprint_bytes, clear_history.
    let mut sdoc = Document::from_bytes(b"hello world", Some("note.txt".into()));
    sdoc.encoding = TextEncoding::Utf8Bom;
    sdoc.line_ending = LineEnding::CrLf;
    assert_eq!(sdoc.footprint_bytes(), sdoc.buffer().len());
    sdoc.replace_range(6..11, "rustaceans");
    assert!(sdoc.footprint_bytes() > sdoc.buffer().len());
    let snap = sdoc.snapshot_for_write();
    assert_eq!(snap.to_text(), "hello rustaceans");
    assert_eq!(snap.path, sdoc.path);
    assert_eq!(snap.encoding, TextEncoding::Utf8Bom);
    assert_eq!(snap.line_ending, LineEnding::CrLf);
    assert!(!snap.is_dirty());
    assert_eq!(snap.footprint_bytes(), snap.buffer().len());
    sdoc.replace_range(0..5, "hi");
    assert_eq!(snap.to_text(), "hello rustaceans", "snapshot is isolated from later edits");
    let freed = sdoc.clear_history();
    assert!(freed > 0);
    assert_eq!(sdoc.footprint_bytes(), sdoc.buffer().len());
    assert!(sdoc.is_dirty(), "clear_history preserves dirty status");
    assert!(sdoc.undo().is_none());

    // replace_with: no-op returns Ok(false) without dirtying, error rolls back cleanly.
    let mut rdoc = Document::from_bytes(b"original", None);
    let unchanged = rdoc.replace_with(|w| w.write_str("original")).unwrap();
    assert!(!unchanged);
    assert!(!rdoc.is_dirty());
    let failed: Result<bool, &str> = rdoc.replace_with(|w| {
        let _ = w.write_str("partial");
        Err("boom")
    });
    assert_eq!(failed, Err("boom"));
    assert_eq!(rdoc.to_text(), "original");
    assert!(!rdoc.is_dirty());
    let changed = rdoc.replace_with(|w| w.write_str("updated")).unwrap();
    assert!(changed && rdoc.is_dirty() && rdoc.to_text() == "updated");
    assert!(rdoc.undo().is_some() && rdoc.to_text() == "original" && !rdoc.is_dirty());

    // multi_cursor::move_all (extend, non-extend, and convergence merging).
    let mbuf = Buffer::from_text("aa bb\ncc dd\n");
    let mut sels = vec![Selection::caret(0), Selection::caret(6)];
    multi_cursor::move_all(&mbuf, &mut sels, Motion::WordRight, true);
    assert_eq!(sels, vec![Selection { anchor: 0, head: 2 }, Selection { anchor: 6, head: 8 }]);
    multi_cursor::move_all(&mbuf, &mut sels, Motion::LineEnd, false);
    assert_eq!(sels, vec![Selection::caret(5), Selection::caret(11)]);
    multi_cursor::move_all(&mbuf, &mut sels, Motion::DocStart, false);
    assert_eq!(sels, vec![Selection::caret(0)], "converged cursors merge into one");

    // diff: TooLong, Budget, and no-trailing-newline unified output.
    let too_many_lines = Buffer::from_text(&"\n".repeat(diff::MAX_LINES + 1));
    let empty_buf = Buffer::new();
    assert_eq!(diff::diff(&too_many_lines, &empty_buf), Err(DiffError::TooLong));

    let half_plus = Buffer::from_text(&"a".repeat(diff::MAX_DIFF_BYTES / 2 + 1));
    assert_eq!(diff::diff(&half_plus, &half_plus), Err(DiffError::Budget));

    let u1 = diff::unified(&Buffer::from_text("a\nb"), &Buffer::from_text("a\nc"), 1).unwrap();
    assert_eq!(u1.matches("\\ No newline at end of file\n").count(), 2);
    let u2 = diff::unified(&Buffer::from_text("a\nb"), &Buffer::from_text("a\nb\n"), 1).unwrap();
    assert!(u2.contains("-b\n\\ No newline at end of file\n+b\n"));
}

#[test]
#[allow(clippy::reversed_empty_ranges)]
fn search_budgets_prev_window_growth_scoped_replace_and_large_preserve_case() {
    // MAX_QUERY_BYTES (> 64 KiB) rejection.
    let huge_query = SearchQuery { pattern: "a".repeat(64 * 1024 + 1), ..Default::default() };
    assert!(huge_query.searcher().is_err());

    // MAX_REPLACEMENT_BYTES (> 16 MiB) rejection across all replace entry points.
    let huge_rep = "x".repeat(16 * 1024 * 1024 + 1);
    let lit = SearchQuery { pattern: "needle".into(), ..Default::default() }.searcher().unwrap();
    let mut doc = Document::from_bytes(b"needle here", None);
    assert!(lit.replacement_at("needle here", 0..6, &huge_rep).is_err());
    assert!(lit.replace_all_str("needle here", &huge_rep).is_err());
    assert!(lit.replace_all_in(&mut doc, &huge_rep).is_err());
    assert!(lit.replace_all_in_scope_limited(&mut doc, 0..6, &huge_rep, usize::MAX, usize::MAX).is_err());
    assert_eq!(doc.to_text(), "needle here");
    assert!(!doc.is_dirty());

    // Capture-expansion bomb ($1$1$1...) budget enforcement.
    let re_searcher = SearchQuery { pattern: "(a+)".into(), use_regex: true, ..Default::default() }.searcher().unwrap();
    let hundred_k = "a".repeat(100_000);
    let bomb = "$1".repeat(200); // 20 MiB expanded > 16 MiB MAX_REPLACEMENT_BYTES
    assert!(re_searcher.replacement_at(hundred_k.as_str(), 0..hundred_k.len(), &bomb).is_err());
    assert!(re_searcher.replace_all_str(&hundred_k, &bomb).is_err());
    let mut bomb_doc = Document::from_bytes(hundred_k.as_bytes(), None);
    assert!(re_searcher.replace_all_in(&mut bomb_doc, &bomb).is_err());
    assert!(!bomb_doc.is_dirty());
    // Tight caller max_replacement_bytes budget on smaller capture expansion.
    let mut small_bomb_doc = Document::from_bytes(&"a".repeat(200).into_bytes(), None);
    assert!(re_searcher.replace_all_in_limited(&mut small_bomb_doc, &"$1".repeat(10), usize::MAX, 1024).is_err());
    assert!(!small_bomb_doc.is_dirty());

    // find_prev / find_prev_in_range growing past the 64 KiB PREV_WINDOW (both window_slack and line_safe paths).
    let filler = "0123456789abcdef\n".repeat(12_000); // ~204 KiB (> 64 KiB and > 128 KiB)
    let hay_text = format!("head needle anna étoile\n{filler}tail");
    let hay_buf = Buffer::from_text(&hay_text);
    for pat in ["needle", "anna", "étoile"] {
        let s = SearchQuery { pattern: pat.into(), case_sensitive: true, ..Default::default() }.searcher().unwrap();
        let expected_start = hay_text.find(pat).unwrap();
        let expected = expected_start..expected_start + pat.len();
        assert_eq!(s.find_prev(hay_text.as_str(), hay_text.len()), Some(expected.clone()), "str find_prev {pat}");
        assert_eq!(s.find_prev(&hay_buf, hay_buf.len()), Some(expected.clone()), "buf find_prev {pat}");
        assert_eq!(
            s.find_prev_in_range(&hay_buf, 0..hay_buf.len(), hay_buf.len()),
            Some(expected.clone()),
            "buf find_prev_in_range {pat}"
        );
        // Scope starting after the early match must not return it.
        assert_eq!(s.find_prev_in_range(&hay_buf, 40..hay_buf.len(), hay_buf.len()), None, "floor {pat}");
    }

    // replace_all_in_scope_limited: empty, reversed, clamped/mid-UTF8 scope.
    let mut sc_doc = Document::from_bytes("é foo foo é".as_bytes(), None);
    let foo = SearchQuery { pattern: "foo".into(), ..Default::default() }.searcher().unwrap();
    assert_eq!(foo.replace_all_in_scope_limited(&mut sc_doc, 4..4, "X", usize::MAX, usize::MAX).unwrap(), (0, 4..4));
    assert!(!sc_doc.is_dirty());
    // Reversed range 7..2 covers the first "foo" (bytes 3..6) only.
    let (count, new_sc) = foo.replace_all_in_scope_limited(&mut sc_doc, 7..2, "BAR", usize::MAX, usize::MAX).unwrap();
    assert_eq!((count, new_sc), (1, 2..7));
    assert_eq!(sc_doc.to_text(), "é BAR foo é");
    // Mid-UTF-8 start (1 floors to 0) and past-EOF end clamps to len.
    let (count2, new_sc2) =
        foo.replace_all_in_scope_limited(&mut sc_doc, 1..9999, "BAZ!", usize::MAX, usize::MAX).unwrap();
    assert_eq!((count2, new_sc2), (1, 0..sc_doc.buffer().len()));
    assert_eq!(sc_doc.to_text(), "é BAR BAZ! é");

    // preserve_case on >4 MiB buffer exercises non-parallel streaming path accurately.
    let pad = "x".repeat(240);
    let unit = format!("Foo FOO foo fOo {pad}\n");
    let reps = 17_500; // 257 * 17_500 ≈ 4.50 MiB > 4 MiB PARALLEL_MIN_BYTES, 70_000 matches > 128 STREAM_SWITCH
    let mut big_doc = Document::from_bytes(unit.repeat(reps).as_bytes(), None);
    let pc = SearchQuery { pattern: "foo".into(), ..Default::default() }.searcher().unwrap().with_preserve_case(true);
    let replaced = pc.replace_all_in(&mut big_doc, "bAr").unwrap();
    assert_eq!(replaced, reps * 4);
    assert_eq!(big_doc.buffer().line_text(0), format!("Bar BAR bar bAr {pad}"));
    assert_eq!(big_doc.buffer().line_text(reps - 1), format!("Bar BAR bar bAr {pad}"));
    assert_eq!(big_doc.buffer().len(), reps * unit.len());
    assert!(big_doc.undo().is_some());
    assert_eq!(big_doc.buffer().line_text(0), format!("Foo FOO foo fOo {pad}"));
    assert!(!big_doc.is_dirty());
}
