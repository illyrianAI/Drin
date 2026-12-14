use super::*;
use serde_json::json;

fn response(ok: bool, meta: Value, payload: &str) -> Response {
    let Value::Object(meta) = meta else { panic!("meta must be an object") };
    Response { ok, meta, payload: payload.into() }
}

#[test]
fn pack_and_unpack_roundtrip_including_extremes() {
    for (p, l) in [(0, 0), (16, 20), (u32::MAX, u32::MAX), (1, u32::MAX), (u32::MAX, 0)] {
        assert_eq!(unpack(pack(p, l)), (p, l));
    }
    assert_eq!(VERSION, 1);
}

#[test]
fn headers_round_trip_and_reject_malformed_responses() {
    let h = request_header(Kind::Command, 0x0102_0304);
    assert_eq!(h, [2, 1, 0, 0, 4, 3, 2, 1]);
    let ok = [0, 0, 0, 0, 3, 0, 0, 0];
    assert_eq!(parse_response_header(&ok, 11).unwrap(), (true, 3));
    assert_eq!(parse_response_header(&[1, 0, 0, 0, 0, 0, 0, 0], 8).unwrap(), (false, 0));
    assert!(parse_response_header(&ok, 10).is_err(), "meta longer than the output");
    assert!(parse_response_header(&[2, 0, 0, 0, 0, 0, 0, 0], 8).is_err(), "unknown status");
    assert!(parse_response_header(&[0, 1, 0, 0, 0, 0, 0, 0], 8).is_err(), "reserved bytes");
    assert!(parse_response_header(&[0, 0, 0, 0, 255, 255, 255, 255], usize::MAX).is_ok());
}

#[test]
fn every_kind_has_bounded_limits_and_a_label() {
    for kind in [
        Kind::Activate,
        Kind::Command,
        Kind::Format,
        Kind::Minify,
        Kind::Validate,
        Kind::Preview,
        Kind::Complete,
        Kind::Spell,
        Kind::Status,
        Kind::Outline,
        Kind::ViewRender,
        Kind::ViewAction,
    ] {
        let l = kind.limits();
        assert!(
            l.max_input <= 4 * MB
                && l.max_output <= 32 * MB
                && l.max_meta_bytes <= MAX_META_BYTES_DEFAULT
                && l.fuel <= 200_000_000
                && !l.wall_timeout.is_zero(),
            "{kind:?}"
        );
        assert!(!kind.label().is_empty());
    }
    assert!(Kind::Validate.limits().fuel < Kind::Format.limits().fuel);
}

#[test]
fn meta_parsing_accepts_empty_and_objects_only_and_blocks_bombs_upfront() {
    assert!(parse_meta(b"").unwrap().is_empty());
    assert_eq!(parse_meta(br#"{"a":1}"#).unwrap()["a"], 1);
    for bad in [&b"[1]"[..], b"nope", b"\"s\"", b"{"] {
        assert!(parse_meta(bad).is_err());
    }
    assert_eq!(
        parse_meta_bounded(br#"{"action":"replace"}"#, 8),
        Err(PluginError::BadOutput("response meta exceeds size limit"))
    );
    let too_deep = format!("{{\"a\":{}}}", "[".repeat(MAX_META_JSON_DEPTH) + &"]".repeat(MAX_META_JSON_DEPTH));
    assert_eq!(
        parse_meta_bounded(too_deep.as_bytes(), MAX_META_BYTES_DEFAULT),
        Err(PluginError::BadOutput("response meta exceeds structure limit"))
    );
    // Brackets inside a string literal do not trip the depth pre-scanner.
    let string_brackets = format!("{{\"s\":\"{}\"}}", "[".repeat(MAX_META_JSON_DEPTH + 10));
    assert!(parse_meta(string_brackets.as_bytes()).is_ok());
}

#[test]
fn reported_errors_are_split_off_with_positions() {
    let r = reported(response(false, json!({"message":"bad\u{7}", "line": 3, "col": 4}), "")).unwrap();
    let e = r.unwrap_err();
    assert_eq!((e.message.as_str(), e.line, e.col), ("bad", Some(3), Some(4)));
    assert_eq!(e.to_diagnostic().pos.unwrap().line, 3);
    let plain = reported(response(false, json!({}), "")).unwrap().unwrap_err();
    assert!(plain.to_diagnostic().pos.is_none() && !plain.message.is_empty());
    assert!(reported(response(false, json!({"line": 0}), "")).is_err());
    assert!(reported(response(false, json!({"message": "x".repeat(MAX_MESSAGE + 1)}), "")).is_err());
    assert!(reported(response(true, json!({}), "")).unwrap().is_ok());
}

#[test]
fn command_outcomes_decode() {
    let d = |m| decode_command(response(true, m, "new"));
    assert_eq!(d(json!({"action":"replace"})).unwrap(), CommandOutcome::Replace("new".into()));
    assert_eq!(d(json!({"action":"message","message":"hi"})).unwrap(), CommandOutcome::Message("hi".into()));
    assert_eq!(d(json!({"action":"none"})).unwrap(), CommandOutcome::Nothing);
    assert_eq!(d(json!({})).unwrap(), CommandOutcome::Nothing);
    assert!(d(json!({"action":"format-disk"})).is_err());
}

#[test]
fn diagnostics_decode_with_defaults_and_caps() {
    let r = response(
        true,
        json!({"diagnostics":[{"line":2,"col":5,"severity":"warning","message":"w"},{"message":"e"},{"severity":"info"}]}),
        "",
    );
    let found = decode_diagnostics(&r).unwrap();
    assert_eq!(found[0], Finding { severity: Severity::Warning, line: 2, col: 5, message: "w".into() });
    assert_eq!((found[1].severity, found[1].line, found[1].col), (Severity::Error, 1, 1));
    assert_eq!(found[2].severity, Severity::Info);
    assert!(decode_diagnostics(&response(true, json!({}), "")).unwrap().is_empty());
    let too_many = vec![json!({}); MAX_DIAGNOSTICS + 1];
    assert!(decode_diagnostics(&response(true, json!({ "diagnostics": too_many }), "")).is_err());
    for bad in [json!({"diagnostics": 1}), json!({"diagnostics":[1]}), json!({"diagnostics":[{"severity":"fatal"}]})] {
        assert!(decode_diagnostics(&response(true, bad, "")).is_err());
    }
}

#[test]
fn previews_decode_and_hostile_shapes_are_refused() {
    let p = |m| decode_preview(response(true, m, "# md"));
    assert_eq!(p(json!({})).unwrap(), Preview::None);
    assert_eq!(p(json!({"preview":"markdown"})).unwrap(), Preview::Markdown("# md".into()));
    assert_eq!(p(json!({"preview":"tree","tree":{"a":[1,2]}})).unwrap(), Preview::Tree(json!({"a":[1,2]})));
    let Preview::Table(t) = p(json!({"preview":"table","headers":["a"],"rows":[["1","2"]],"truncated":true})).unwrap()
    else {
        panic!("table expected")
    };
    assert_eq!((t.columns, t.truncated, t.rows.len()), (2, true, 1));
    let mut deep = json!(0);
    for _ in 0..=MAX_TREE_DEPTH {
        deep = json!([deep]);
    }
    assert!(p(json!({"preview":"tree","tree": deep})).is_err());
    let wide = vec![json!(0); MAX_TREE_NODES];
    assert!(p(json!({"preview":"tree","tree": wide})).is_err());
    assert!(p(json!({"preview":"table","rows":[[1]]})).is_err());
    assert!(p(json!({"preview":"table","rows":"x"})).is_err());
    assert!(p(json!({"preview":"table","headers": vec!["h"; MAX_TABLE_COLUMNS + 1]})).is_err());
    assert!(p(json!({"preview":"video"})).is_err());
}

#[test]
fn request_metas_are_json_objects() {
    assert_eq!(command_meta("enc\"ode"), r#"{"id":"enc\"ode"}"#);
    assert_eq!(format_meta("ini"), r#"{"format":"ini"}"#);
    assert_eq!(codec_meta("docx", Some("report.docx")), r#"{"codec":"docx","filename":"report.docx"}"#);
    assert_eq!(codec_meta("pdf", None), r#"{"codec":"pdf"}"#);
    let mut settings = Map::new();
    settings.insert("wrap".into(), json!(76));
    assert_eq!(activate_meta(&settings), r#"{"settings":{"wrap":76}}"#);
}

#[test]
fn codec_kinds_have_bounded_limits_and_decode_outcomes() {
    for kind in [Kind::Decode, Kind::Encode] {
        let l = kind.limits();
        assert!(l.max_input <= 32 * MB && l.max_output <= 32 * MB && l.fuel <= 500_000_000);
        assert!(!kind.label().is_empty());
    }
    let ok = decode_codec_decode(response(
        true,
        json!({"lossy": true, "warnings": ["2 images\u{7} omitted"], "title": "Report"}),
        "# Report\n",
    ))
    .unwrap();
    assert_eq!(ok.text, "# Report\n");
    assert!(ok.lossy);
    assert_eq!(ok.warnings, vec!["2 images omitted"]);
    assert_eq!(ok.title.as_deref(), Some("Report"));

    assert!(decode_codec_decode(response(true, json!({"lossy": "yes"}), "")).is_err());
    let too_many = vec![json!("w"); MAX_CODEC_WARNINGS + 1];
    assert!(decode_codec_decode(response(true, json!({"warnings": too_many}), "")).is_err());
    let bin_err = BinaryResponse {
        ok: false,
        meta: serde_json::from_value(json!({"message": "encrypted"})).unwrap(),
        payload: vec![],
    };
    assert_eq!(reported_binary(bin_err).unwrap().unwrap_err().message, "encrypted");
}
