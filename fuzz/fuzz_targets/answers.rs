#![no_main]
//! An extension's response meta and payload through every ABI v1 decoder.
use libfuzzer_sys::fuzz_target;
use plugin_host::abi::{self, BinaryResponse, Response};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let ok = data[0] % 2 == 0;
    let body = &data[1..];
    // Split on the first NUL byte when present so fuzz inputs exercise both meta and non-empty payloads.
    let (meta_bytes, raw_payload) = match body.iter().position(|&b| b == 0) {
        Some(pos) => (&body[..pos], &body[pos + 1..]),
        None => (body, body),
    };
    let Ok(meta) = abi::parse_meta(meta_bytes) else { return };
    let payload = String::from_utf8_lossy(raw_payload).into_owned();
    let r = Response { ok, meta: meta.clone(), payload };
    let _ = abi::reported(r.clone());
    let _ = abi::reported_binary(BinaryResponse { ok, meta, payload: raw_payload.to_vec() });
    let _ = abi::decode_command(r.clone());
    let _ = abi::decode_preview(r.clone());
    let _ = abi::decode_diagnostics(&r);
    let _ = abi::decode_completions(&r);
    let _ = abi::decode_spelling(&r);
    let _ = abi::decode_status(&r);
    let _ = abi::decode_status_rich(&r);
    let _ = abi::decode_outline(&r);
    let _ = abi::decode_codec_decode(r.clone());
    let _ = abi::decode_view_model(r);
});
