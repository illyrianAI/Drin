use super::*;

#[test]
fn tsv_uses_the_same_bounded_table_engine_with_tab_delimiters() {
    let input = "name\tvalue\nhello,world\t\"two\twords\"\n";
    let Preview::IndexedCsv(csv) = Tsv.preview(input).unwrap() else { panic!() };
    let table = csv.to_table();
    assert_eq!(table.headers, ["name", "value"]);
    assert_eq!(table.rows[0], ["hello,world", "two\twords"]);
    assert_eq!(Tsv.format(input).unwrap(), input);
    assert_eq!(crate::registry::by_extension("tsv").unwrap().id(), "tsv");
}

#[test]
fn table_and_format() {
    let Preview::IndexedCsv(csv) = Csv.preview("a,b\n1,\"x,y\"\n").unwrap() else { panic!() };
    let t = csv.to_table();
    assert_eq!(t.headers, ["a", "b"]);
    assert_eq!(t.rows[0][1], "x,y");
    assert!(!t.truncated);
    assert_eq!(t.columns, 2);
    assert_eq!(Csv.format("a,b\r\n1,\"x\"\r\n").unwrap(), "a,b\n1,x\n");
}

#[test]
fn quoting_is_normalised_and_unicode_survives() {
    assert_eq!(Csv.format("a,\"b c\",\"d,e\",\"q\"\"uote\",é日\n").unwrap(), "a,b c,\"d,e\",\"q\"\"uote\",é日\n");
    assert_eq!(Csv.format("").unwrap(), "");
    assert_eq!(Csv.format("a\n\nb\n").unwrap(), "a\nb\n", "blank lines are skipped by the csv reader");
}

#[test]
fn ragged_rows_are_kept_as_they_are() {
    assert_eq!(Csv.format("a,b,c\n1\n1,2,3,4\n").unwrap(), "a,b,c\n1\n1,2,3,4\n");
}

#[test]
fn formatting_is_idempotent_and_streams_in_large_pieces() {
    let src: String = (0..20_000).map(|i| format!("{i},\"n {i}\",\"x,{i}\"\r\n")).collect();
    let once = Csv.format(&src).unwrap();
    assert_eq!(Csv.format(&once).unwrap(), once);
    struct Writes(usize);
    impl Write for Writes {
        fn write_str(&mut self, _: &str) -> std::fmt::Result {
            self.0 += 1;
            Ok(())
        }
    }
    let mut sink = Writes(0);
    Csv.format_to(&src, &mut sink).unwrap();
    assert!(sink.0 < 200, "{} writes", sink.0);
}

#[test]
fn preview_stops_at_the_row_cap() {
    let src: String = (0..PREVIEW_ROWS + 10).map(|i| format!("{i},x\n")).collect();
    let Preview::IndexedCsv(t) = Csv.preview(&src).unwrap() else { panic!() };
    assert_eq!(t.row_count(), PREVIEW_ROWS);
    assert!(t.truncated());
}

#[test]
fn a_wide_table_preview_keeps_a_bounded_number_of_complete_rows() {
    let row = (0..100).map(|i| i.to_string()).collect::<Vec<_>>().join(",") + "\n";
    let src = row.repeat(PREVIEW_CELLS / 100 + 10);
    let Preview::IndexedCsv(csv) = Csv.preview(&src).unwrap() else { panic!() };
    let table = csv.to_table();
    assert!(table.truncated);
    assert_eq!(table.rows.len(), PREVIEW_CELLS / 100 - 1);
    assert_eq!(table.columns, 100);
    assert!(table.rows.iter().all(|row| row.len() == 100));
    assert_eq!(Csv.format(&src).unwrap(), src, "preview budget never changes saved content");
}

/// Reference behaviour: the widely used `csv` crate, kept as a dev-dependency for this comparison only.
fn reference_records(text: &str) -> Vec<Vec<String>> {
    let mut reader = csv::ReaderBuilder::new().has_headers(false).flexible(true).from_reader(text.as_bytes());
    reader.records().map(|r| r.unwrap().iter().map(str::to_owned).collect()).collect()
}

fn reference_format(text: &str) -> String {
    let mut reader = csv::ReaderBuilder::new().has_headers(false).flexible(true).from_reader(text.as_bytes());
    let mut writer =
        csv::WriterBuilder::new().flexible(true).terminator(csv::Terminator::Any(b'\n')).from_writer(Vec::new());
    for record in reader.records() {
        writer.write_record(&record.unwrap()).unwrap();
    }
    String::from_utf8(writer.into_inner().unwrap()).unwrap()
}

fn ours(text: &str) -> Vec<Vec<String>> {
    let (mut reader, mut rec, mut out) = (Reader::new(text), Record::default(), Vec::new());
    while reader.read_record(&mut rec).unwrap() {
        out.push(rec.iter().map(str::to_owned).collect());
    }
    out
}

#[test]
fn matches_the_csv_crate_on_thousands_of_random_hostile_inputs() {
    let alphabet: Vec<char> = "ab c,,\"\"\n\r\n\té日1".chars().collect();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for case in 0..6000 {
        let len = (next() % 40) as usize;
        let text: String = (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
        assert_eq!(ours(&text), reference_records(&text), "case {case}: records of {text:?}");
        assert_eq!(Csv.format(&text).unwrap(), reference_format(&text), "case {case}: format of {text:?}");
    }
}

#[test]
fn matches_the_csv_crate_on_realistic_files() {
    let src: String =
        (0..3000).map(|i| format!("{i},\"name, {i}\",\"say \"\"hi\"\"\",\"multi\nline\",é{i}\r\n")).collect();
    assert_eq!(ours(&src), reference_records(&src));
    assert_eq!(Csv.format(&src).unwrap(), reference_format(&src));
}

#[test]
fn chunk_streaming_matches_string_streaming_across_boundaries() {
    let src = "a,b\r\n1,\"hello\r\n\"\"world\"\"\",é日\r\n2,\"tail,x\"\r\n";
    let expected = Csv.format(src).unwrap();
    let buf = editor_core::Buffer::from_text(src);
    let mut via_buf = String::new();
    Csv.format_buffer_to(&buf, &mut via_buf).unwrap();
    assert_eq!(via_buf, expected);

    // Split at every 1- and 5-char boundary (splitting inside \r\n, "", and UTF-8 sequences).
    for step in [1usize, 5] {
        let chars: Vec<char> = src.chars().collect();
        let pieces: Vec<String> = chars.chunks(step).map(|c| c.iter().collect()).collect();
        let mut streamed = String::new();
        super::format_delimited(pieces.iter().map(String::as_str), &mut streamed, b',').unwrap();
        assert_eq!(streamed, expected, "step={step}");
    }
}

#[test]
fn nothing_is_invalid_and_hostile_input_never_panics() {
    for src in ["\"", "\"\"\"", ",,,,", "\r\r\r", "a,\"b", "\u{0}\u{0}", "\"a\"\"", "a\"b\"c"] {
        assert!(Csv.validate(src).is_ok());
        let _ = Csv.format(src).unwrap();
        let _ = Csv.preview(src).unwrap();
    }
}

#[test]
fn identity_and_limits() {
    assert_eq!((Csv.id(), Csv.name()), ("csv", "CSV"));
    assert_eq!(Csv.extensions().as_ref(), ["csv"]);
    assert_eq!(Csv.limits().max_format_bytes, FormatLimits::UNLIMITED);
    assert_eq!(Csv.preview_prefix_bytes(), Some(PREVIEW_PREFIX_BYTES));
}

#[test]
fn preview_of_an_empty_document_is_an_empty_table_and_ragged_columns_are_counted() {
    let Preview::IndexedCsv(t) = Csv.preview("").unwrap() else { panic!() };
    assert_eq!((t.header_count(), t.row_count(), t.columns(), t.truncated()), (0, 0, 0, false));
    let Preview::IndexedCsv(t) = Csv.preview("a\n1,2,3\n").unwrap() else { panic!() };
    assert_eq!((t.columns(), t.header_count()), (3, 1));
}
