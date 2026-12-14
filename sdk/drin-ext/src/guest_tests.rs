use super::*;
use crate::testing::{host, request, response};

#[derive(Default)]
struct Probe {
    wrap: i64,
}

impl Extension for Probe {
    fn activate(&mut self, settings: &Settings, cx: &mut Context) -> Result<(), Error> {
        self.wrap = settings.int("wrap").unwrap_or(0);
        cx.info("activated");
        if settings.bool("fail") == Some(true) {
            return Err(Error::new("bad settings"));
        }
        Ok(())
    }
    fn command(&mut self, id: &str, input: &str, _cx: &mut Context) -> CommandResult {
        match id {
            "upper" => CommandResult::Replace(input.to_uppercase()),
            "wrap" => CommandResult::Message(format!("wrap is {}", self.wrap)),
            "none" => CommandResult::Nothing,
            _ => CommandResult::Error(Error::at("nope", 2, 3)),
        }
    }
    fn validate(&mut self, _: &str, text: &str, _: &mut Context) -> Vec<Diagnostic> {
        text.lines()
            .enumerate()
            .filter(|(_, l)| l.contains("TODO"))
            .map(|(i, _)| Diagnostic::warning(i as u32 + 1, 1, "todo"))
            .collect()
    }
    fn complete(&mut self, _: &str, prefix: &str, _: &str, _: &mut Context) -> Vec<Completion> {
        ["print", "println", "process"].iter().filter(|w| w.starts_with(prefix)).map(|w| Completion::new(*w)).collect()
    }
    fn spell(&mut self, _: &str, words: &[&str], _: &mut Context) -> Vec<Misspelling> {
        words
            .iter()
            .filter(|w| **w == "teh")
            .map(|w| Misspelling { word: (*w).into(), suggestions: vec!["the".into()] })
            .collect()
    }
    fn status(&mut self, _: &str, text: &str, _: &mut Context) -> Option<String> {
        Some(format!("{} words {}", text.split_whitespace().count(), "x".repeat(100)))
    }
    fn outline(&mut self, _: &str, text: &str, _: &mut Context) -> Vec<OutlineItem> {
        text.lines()
            .enumerate()
            .filter(|(_, l)| l.starts_with('#'))
            .map(|(i, l)| OutlineItem { line: i as u32 + 1, level: 9, title: l.into() })
            .collect()
    }
    fn preview(&mut self, format: &str, text: &str, _: &mut Context) -> Result<Preview, Error> {
        Ok(match format {
            "md" => Preview::Markdown(text.into()),
            "tab" => Preview::Table { headers: vec!["a".into()], rows: vec![vec![text.into()]], truncated: false },
            _ => Preview::Tree(Json::object([("len", Json::from(text.len() as i64))])),
        })
    }
    fn view_render(&mut self, view: &str, text: &str, cx: &mut Context) -> Result<ViewModel, Error> {
        cx.report_progress(50, "scanning");
        if cx.is_cancelled() {
            return Err(Error::new("cancelled"));
        }
        Ok(match view {
            "list" => ViewModel::List(vec![ViewItem::new("i1", text).with_badge("ok").with_action("open")]),
            "tree" => {
                ViewModel::Tree(vec![ViewNode::new("n1", "Root").with_children(vec![ViewNode::new("n2", "Leaf")])])
            }
            "kv" => {
                ViewModel::KeyValue(vec![ViewKv::new("file", cx.document_meta().filename.as_deref().unwrap_or("none"))])
            }
            "md" => ViewModel::Markdown(format!("# {text}")),
            _ => ViewModel::Empty("nothing".into()),
        })
    }
    fn view_action(
        &mut self,
        _view: &str,
        action: &str,
        item: Option<&str>,
        _text: &str,
        _cx: &mut Context,
    ) -> CommandResult {
        CommandResult::Message(format!("{action}:{}", item.unwrap_or("-")))
    }
}

fn run(ext: &mut Probe, kind: u8, meta: &str, payload: &str) -> (bool, String, String) {
    let mut h = host();
    response(&handle(ext, &request(kind, meta, payload), &mut h.context())).unwrap()
}

#[test]
fn every_kind_produces_the_documented_envelope() {
    let mut p = Probe::default();
    assert_eq!(run(&mut p, KIND_ACTIVATE, r#"{"settings":{"wrap":7}}"#, ""), (true, "{}".into(), String::new()));
    assert_eq!(
        run(&mut p, KIND_COMMAND, r#"{"id":"upper"}"#, "héllo"),
        (true, r#"{"action":"replace"}"#.into(), "HÉLLO".into())
    );
    assert_eq!(run(&mut p, KIND_COMMAND, r#"{"id":"wrap"}"#, "").1, r#"{"action":"message","message":"wrap is 7"}"#);
    assert_eq!(run(&mut p, KIND_COMMAND, r#"{"id":"none"}"#, "").1, r#"{"action":"none"}"#);
    assert_eq!(
        run(&mut p, KIND_COMMAND, r#"{"id":"x"}"#, ""),
        (false, r#"{"message":"nope","line":2,"col":3}"#.into(), String::new())
    );
    let (ok, meta, _) = run(&mut p, KIND_VALIDATE, r#"{"format":"t"}"#, "a\nTODO b");
    assert!(ok);
    assert_eq!(meta, r#"{"diagnostics":[{"severity":"warning","line":2,"col":1,"message":"todo"}]}"#);
    assert_eq!(
        run(&mut p, KIND_PREVIEW, r#"{"format":"md"}"#, "# h"),
        (true, r#"{"preview":"markdown"}"#.into(), "# h".into())
    );
    assert_eq!(run(&mut p, KIND_PREVIEW, r#"{"format":"tree"}"#, "abc").1, r#"{"preview":"tree","tree":{"len":3}}"#);
    assert_eq!(
        run(&mut p, KIND_PREVIEW, r#"{"format":"tab"}"#, "x").1,
        r#"{"preview":"table","headers":["a"],"rows":[["x"]],"truncated":false}"#
    );
    assert!(!run(&mut p, KIND_FORMAT, r#"{"format":"t"}"#, "x").0, "the default formatter reports an error");
    assert!(!run(&mut p, KIND_MINIFY, r#"{"format":"t"}"#, "x").0);
    assert!(!run(&mut p, 99, "{}", "").0);
    assert!(!run(&mut p, KIND_ACTIVATE, r#"{"settings":{"fail":true}}"#, "").0);
}

#[test]
fn malformed_requests_get_error_responses_not_panics() {
    let mut p = Probe::default();
    let mut h = host();
    for bad in [
        &b""[..],
        &[2, 2, 0, 0, 0, 0, 0, 0],
        &[2, 1, 0, 0, 9, 0, 0, 0, b'{'],
        &[2, 1, 0, 0, 0, 0, 0, 0, 0xff],
        &[2, 1, 0, 0, 1, 0, 0, 0, b'x'],
    ] {
        let (ok, meta, _) = response(&handle(&mut p, bad, &mut h.context())).unwrap();
        assert!(!ok && meta.contains("malformed"), "{bad:?}");
    }
    assert!(!run(&mut p, KIND_COMMAND, "", "x").0, "empty meta reads as {{}}: unknown command");
}

#[test]
fn exported_entry_points_round_trip_through_the_owned_buffers() {
    let req = request(KIND_COMMAND, r#"{"id":"upper"}"#, "abc");
    let ptr = alloc(req.len() as i32);
    // Natively we cannot write through the pointer like the host does, so check the guard instead: a mismatched
    // length is answered with an error, and the instance survives between calls.
    let packed = call::<Probe>(ptr, req.len() as i32 + 1);
    let len = (packed & 0xffff_ffff) as usize;
    assert!(len >= 8);
    GUEST.with(|g| {
        let g = g.borrow();
        let (ok, meta, _) = response(&g.output).unwrap();
        assert!(!ok && meta.contains("mismatch"));
        assert!(g.instance.is_some());
        assert!(g.output.capacity() > 0);
    });
    // The next alloc frees the previous output buffer and shrinks an oversized input buffer back down.
    GUEST.with(|g| {
        let mut g = g.borrow_mut();
        g.input = Vec::with_capacity(256 * 1024);
    });
    let _ = alloc(16);
    GUEST.with(|g| {
        let g = g.borrow();
        assert_eq!(g.output.capacity(), 0, "prior output released before next allocation");
        assert_eq!(g.input.len(), 16);
        assert!(g.input.capacity() <= 64 * 1024, "oversized input shrank: {}", g.input.capacity());
    });
}

#[test]
fn provider_calls_answer_within_the_host_limits() {
    let mut p = Probe::default();
    assert_eq!(
        run(&mut p, KIND_COMPLETE, r#"{"provider":"w","prefix":"pri"}"#, "  pri").1,
        r#"{"items":[{"label":"print"},{"label":"println"}]}"#
    );
    assert_eq!(
        run(&mut p, KIND_SPELL, r#"{"provider":"s"}"#, "teh\ncat\n").1,
        r#"{"misspelled":[{"word":"teh","suggestions":["the"]}]}"#
    );
    let (_, status, _) = run(&mut p, KIND_STATUS, r#"{"provider":"c"}"#, "a b c");
    assert!(status.starts_with(r#"{"text":"3 words"#) && status.len() <= 64 + 12, "trimmed to 64 characters: {status}");
    assert_eq!(
        run(&mut p, KIND_OUTLINE, r#"{"provider":"o"}"#, "x\n# T").1,
        r##"{"items":[{"line":2,"level":6,"title":"# T"}]}"##
    );
}

#[test]
fn views_doc_meta_and_host_progress_cancel_round_trip() {
    let mut p = Probe::default();
    let mut h = host();
    let (ok, meta, _) =
        response(&handle(&mut p, &request(KIND_VIEW_RENDER, r#"{"view":"list"}"#, "hi"), &mut h.context())).unwrap();
    assert!(ok);
    assert_eq!(meta, r#"{"view":"list","items":[{"id":"i1","label":"hi","badge":"ok","action":"open"}]}"#);
    assert_eq!(h.fake.progress, vec![(50, "scanning".into())]);

    let (ok, meta, _) = response(&handle(
        &mut p,
        &request(KIND_VIEW_RENDER, r#"{"view":"kv","filename":"notes.md","caret_line":3}"#, ""),
        &mut h.context(),
    ))
    .unwrap();
    assert!(ok);
    assert_eq!(meta, r#"{"view":"key-value","entries":[{"key":"file","value":"notes.md"}]}"#);

    let (ok, meta, payload) =
        response(&handle(&mut p, &request(KIND_VIEW_RENDER, r#"{"view":"md"}"#, "Hello"), &mut h.context())).unwrap();
    assert!(ok && meta == r#"{"view":"markdown"}"# && payload == "# Hello");

    let (ok, meta, _) = response(&handle(
        &mut p,
        &request(KIND_VIEW_ACTION, r#"{"view":"list","action":"open","item":"i1"}"#, ""),
        &mut h.context(),
    ))
    .unwrap();
    assert!(ok && meta == r#"{"action":"message","message":"open:i1"}"#);

    h.fake.cancelled = true;
    let (ok, meta, _) =
        response(&handle(&mut p, &request(KIND_VIEW_RENDER, r#"{"view":"list"}"#, "hi"), &mut h.context())).unwrap();
    assert!(!ok && meta.contains("cancelled"));
}

#[derive(Default)]
struct CodecAndStatusProbe;

impl Extension for CodecAndStatusProbe {
    fn decode(&mut self, codec: &str, bytes: &[u8], _cx: &mut Context) -> Result<DecodeResult, Error> {
        match codec {
            "bin" => Ok(DecodeResult {
                text: format!(
                    "# Decoded {} bytes (first=0x{:02x})\n",
                    bytes.len(),
                    bytes.first().copied().unwrap_or(0)
                ),
                lossy: true,
                warnings: (0..20).map(|i| format!("warn\x07-{i}")).collect(),
                title: Some("My\nTitle".into()),
            }),
            other => Err(Error::new(format!("unsupported codec {other}"))),
        }
    }

    fn encode(&mut self, codec: &str, text: &str, _cx: &mut Context) -> Result<Vec<u8>, Error> {
        match codec {
            "bin" => {
                let mut out = vec![0x00, 0xFF, 0xFE, 0x80];
                out.extend_from_slice(text.as_bytes());
                Ok(out)
            }
            other => Err(Error::new(format!("cannot encode {other}"))),
        }
    }

    fn status_rich(&mut self, provider: &str, text: &str, _cx: &mut Context) -> Option<Status> {
        match provider {
            "none" => None,
            "warn" => Some(
                Status::text(format!("warn\x07 {}", "w".repeat(80)))
                    .with_tooltip("click\nhere")
                    .with_tone(StatusTone::Warn)
                    .with_command("open-panel"),
            ),
            "error" => Some(Status::text(text).with_tone(StatusTone::Error)),
            "accent" => Some(Status::text(text).with_tone(StatusTone::Accent)),
            _ => Some(Status::text(text)),
        }
    }
}

fn raw_request(kind: u8, meta: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![kind, 1, 0, 0];
    out.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    out.extend_from_slice(meta.as_bytes());
    out.extend_from_slice(payload);
    out
}

fn raw_response(bytes: &[u8]) -> (bool, String, Vec<u8>) {
    let meta_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let meta = String::from_utf8(bytes[8..8 + meta_len].to_vec()).unwrap();
    let payload = bytes[8 + meta_len..].to_vec();
    (bytes[0] == 0, meta, payload)
}

#[test]
fn codec_decode_encode_and_rich_status_round_trip() {
    let mut ext = CodecAndStatusProbe;
    let mut h = host();

    // KIND_DECODE (11) accepts arbitrary non-UTF-8 binary input and returns UTF-8 Markdown + capped meta.
    let bin_in = [0xFFu8, 0x00, 0xFE, 0x80];
    let (ok, meta, payload) =
        response(&handle(&mut ext, &raw_request(KIND_DECODE, r#"{"codec":"bin"}"#, &bin_in), &mut h.context()))
            .unwrap();
    assert!(ok);
    assert_eq!(payload, "# Decoded 4 bytes (first=0xff)\n");
    let parsed = Json::parse(&meta).unwrap();
    assert_eq!(parsed.get("lossy").and_then(Json::as_bool), Some(true));
    assert_eq!(parsed.get("title").and_then(Json::as_str), Some("MyTitle"));
    let Some(Json::Array(warnings)) = parsed.get("warnings") else { panic!("warnings array expected") };
    assert_eq!(warnings.len(), 16, "SDK caps warnings at 16");
    assert_eq!(warnings[0].as_str(), Some("warn-0"));

    // KIND_DECODE error path.
    let (ok, meta, payload) =
        response(&handle(&mut ext, &raw_request(KIND_DECODE, r#"{"codec":"other"}"#, b"x"), &mut h.context())).unwrap();
    assert!(!ok && meta.contains("unsupported codec other") && payload.is_empty());

    // KIND_ENCODE (12) returns arbitrary non-UTF-8 binary output bytes.
    let (ok, meta, payload_bytes) =
        raw_response(&handle(&mut ext, &request(KIND_ENCODE, r#"{"codec":"bin"}"#, "# Hi"), &mut h.context()));
    assert!(ok && meta == "{}");
    assert_eq!(payload_bytes, [0x00, 0xFF, 0xFE, 0x80, b'#', b' ', b'H', b'i']);

    // KIND_ENCODE rejects non-UTF-8 input payload and propagates handler errors.
    let (ok, meta, _) = raw_response(&handle(
        &mut ext,
        &raw_request(KIND_ENCODE, r#"{"codec":"bin"}"#, &[0xFF, 0xFE]),
        &mut h.context(),
    ));
    assert!(!ok && meta.contains("not UTF-8"));
    let (ok, meta, _) =
        raw_response(&handle(&mut ext, &request(KIND_ENCODE, r#"{"codec":"xlsx"}"#, "a"), &mut h.context()));
    assert!(!ok && meta.contains("cannot encode xlsx"));

    // Extension::status_rich: None, Normal (tone omitted), Warn (+ tooltip, command, 64-char cap & control stripping),
    // Error, Accent.
    let (ok, meta, _) =
        response(&handle(&mut ext, &request(KIND_STATUS, r#"{"provider":"none"}"#, ""), &mut h.context())).unwrap();
    assert!(ok && meta == r#"{"text":""}"#);

    let (ok, meta, _) =
        response(&handle(&mut ext, &request(KIND_STATUS, r#"{"provider":"normal"}"#, "ok"), &mut h.context())).unwrap();
    assert!(ok && meta == r#"{"text":"ok"}"#);

    let (ok, meta, _) =
        response(&handle(&mut ext, &request(KIND_STATUS, r#"{"provider":"warn"}"#, ""), &mut h.context())).unwrap();
    assert!(ok);
    let w = Json::parse(&meta).unwrap();
    assert_eq!(w.get("text").and_then(Json::as_str).unwrap().chars().count(), 64);
    assert_eq!(w.get("tooltip").and_then(Json::as_str), Some("clickhere"));
    assert_eq!(w.get("tone").and_then(Json::as_str), Some("warn"));
    assert_eq!(w.get("command").and_then(Json::as_str), Some("open-panel"));

    let (ok, meta, _) =
        response(&handle(&mut ext, &request(KIND_STATUS, r#"{"provider":"error"}"#, "bad"), &mut h.context())).unwrap();
    assert!(ok && meta == r#"{"text":"bad","tone":"error"}"#);

    let (ok, meta, _) =
        response(&handle(&mut ext, &request(KIND_STATUS, r#"{"provider":"accent"}"#, "all"), &mut h.context()))
            .unwrap();
    assert!(ok && meta == r#"{"text":"all","tone":"accent"}"#);
}
