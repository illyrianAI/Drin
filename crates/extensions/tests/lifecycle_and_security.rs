//! Signed extension lifecycle E2E, on-disk tamper detection, `locale_font` validation,
//! invalid declarative packs (`check_theme` / `check_locale`), and fuzz regression seeds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use ed25519_compact::{KeyPair, Seed};
use extensions::{
    declarative::{
        self, LocaleDecl, LocaleDirection, ThemeDecl, MAX_LOCALES, MAX_LOCALE_STRINGS, MAX_LOCALE_VALUE_BYTES,
        MAX_THEMES,
    },
    inspect_bytes,
    locale_font::LocaleFont,
    policy::{self, PolicyState, MAX_POLICY_BYTES},
    state::{package_path, storage_path},
    CommandResult, ExtError, Manifest, Runtime, StartOptions, Trust,
};
use plugin_host::{
    abi::{DocumentMeta, ViewItem, ViewModel},
    package,
    testkit::{Reply, Script, KIND_COMMAND, KIND_DECODE, KIND_ENCODE, KIND_VIEW_ACTION, KIND_VIEW_RENDER},
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

fn keypair(seed: u8) -> KeyPair {
    KeyPair::from_seed(Seed::new([seed; 32]))
}

fn sign_dpx(unsigned: &[u8], kp: &KeyPair) -> Vec<u8> {
    let sig = kp.sk.sign(unsigned, None);
    let mut pk = [0u8; 32];
    pk.copy_from_slice(kp.pk.as_ref());
    package::append_signature(unsigned, &pk, &sig)
}

fn runtime_at(root: PathBuf) -> Runtime {
    Runtime::start(StartOptions { root: Some(root), ..StartOptions::default() })
}

fn valid_theme(id: &str) -> ThemeDecl {
    let colors = [
        ("bg", "#fdf6e3"),
        ("surface", "#ffffff"),
        ("row", "#eee8d5"),
        ("line", "#e0dccc"),
        ("fg", "#2a2a2a"),
        ("dim", "#5c6166"),
        ("faint", "#666b70"),
        ("accent", "#2aa198"),
        ("accent_text", "#00655e"),
    ];
    ThemeDecl {
        id: id.into(),
        name: format!("Theme {id}"),
        dark: false,
        colors: colors.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
        syntax: BTreeMap::new(),
    }
}

fn valid_locale(id: &str) -> LocaleDecl {
    LocaleDecl {
        id: id.into(),
        language_tag: Some("en-US".into()),
        direction: LocaleDirection::Ltr,
        font: None,
        name: format!("Locale {id}"),
        strings: Arc::new(BTreeMap::from([("menu.file".into(), "File".into())])),
    }
}

// ---------------------------------------------------------------------------
// 1. Full signed lifecycle E2E
// ---------------------------------------------------------------------------

#[test]
fn signed_lifecycle_inspect_trust_execute_heavy_codec_unload_and_uninstall() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("extensions");
    let kp = keypair(42);
    let expected_key = extensions::trust::hex(kp.pk.as_ref());

    // Build a full-featured extension: command (uses storage), format, codec (decode grows memory > 16 MiB
    // to exercise HEAVY_CODEC_UNLOAD_BYTES, encode returns non-UTF-8 binary), view, and setting.
    let manifest = json!({
        "schema": 1,
        "id": "acme.fullcycle",
        "version": "1.0.0",
        "name": "Full Cycle",
        "api": 1,
        "permissions": ["document:read", "document:replace", "storage"],
        "contributes": {
            "commands": [{"id": "shout", "title": "Shout"}],
            "formats": [{"id": "fmt-fullcycle", "name": "FullCycleFmt", "extensions": ["fcyc"], "format": true}],
            "codecs": [{"id": "binpack", "name": "BinPack", "extensions": ["bpk"], "decode": true, "encode": true}],
            "views": [{"id": "panel", "title": "Panel"}],
            "settings": [{"id": "mode", "title": "Mode", "type": "enum", "values": ["a", "b"], "default": "a"}]
        },
        "limits": {"memory_mib": 32}
    });

    let encoded_binary = vec![0x00, 0xFF, 0xFE, 0x80, 0x50, 0x4B, 0x03, 0x04];
    let script = Script::new()
        .import(r#"(import "drin" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))"#)
        .data(8192, b"ranok")
        .reply(KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        .reply(KIND_DECODE, Reply::text(r#"{"lossy":true,"warnings":["heavy"],"title":"Doc"}"#, "# Decoded\n"))
        .reply(KIND_ENCODE, Reply::bytes("{}", encoded_binary.clone()))
        .reply(KIND_VIEW_RENDER, Reply::ok(r#"{"view":"list","items":[{"id":"t1","label":"Item 1","action":"do"}]}"#))
        .reply(KIND_VIEW_ACTION, Reply::upper(r#"{"action":"replace"}"#))
        .extra(
            r#"
            (if (i32.eq (local.get $kind) (i32.const 2)) (then
                (drop (call $set (i32.const 8192) (i32.const 3) (i32.const 8195) (i32.const 2)))
            ))
            ;; On Decode (kind 11), grow linear memory past HEAVY_CODEC_UNLOAD_BYTES (16 MiB = 256 pages).
            (if (i32.eq (local.get $kind) (i32.const 11)) (then
                (if (i32.lt_u (memory.size) (i32.const 260)) (then
                    (drop (memory.grow (i32.sub (i32.const 260) (memory.size))))
                ))
            ))"#,
        );

    let unsigned = package::build(&script.wasm(), manifest.to_string().as_bytes()).unwrap();
    let signed = sign_dpx(&unsigned, &kp);
    let pkg_file = dir.path().join("fullcycle.dpx");
    std::fs::write(&pkg_file, &signed).unwrap();

    let rt = runtime_at(root.clone());

    // Step 1: inspect before trusting key -> Signed { trusted: false }.
    let info = rt.inspect(&pkg_file).unwrap();
    assert_eq!(info.trust, Trust::Signed { key: expected_key.clone(), trusted: false });

    // Step 2: install -> trust_publisher_key -> re-inspect reports trusted: true.
    rt.install(&info, false).unwrap();
    assert!(!rt.view("acme.fullcycle").unwrap().trusted);
    rt.trust_publisher_key("acme.fullcycle").unwrap();
    assert!(rt.view("acme.fullcycle").unwrap().trusted);
    let re_inspected = rt.inspect(&pkg_file).unwrap();
    assert_eq!(re_inspected.trust, Trust::Signed { key: expected_key.clone(), trusted: true });

    // Persist a setting and verify format/view/codec registrations are live.
    rt.set_setting("acme.fullcycle", "mode", json!("b")).unwrap();
    assert!(formats_core::registry::by_id("fmt-fullcycle").is_some());
    assert_eq!(rt.codecs().len(), 1);
    assert_eq!(rt.contributed_views().len(), 1);
    let cmd_handle = rt.commands().iter().find(|c| c.extension == "acme.fullcycle").unwrap().handle;
    let codec_handle = rt.codecs()[0].handle;
    let view_handle = rt.contributed_views()[0].handle;

    // Step 3: execute on a worker thread (never UI thread).
    let rt_worker = rt.clone();
    let expected_bin = encoded_binary.clone();
    std::thread::spawn(move || {
        let doc = DocumentMeta { filename: Some("sample.fcyc".into()), caret_line: Some(1), ..DocumentMeta::default() };
        let res = rt_worker.run_command_chunks_with_doc(cmd_handle, 5, ["he", "llo"], Some(&doc), None);
        assert_eq!(res, CommandResult::Replace("HELLO".into()));

        // Render view & invoke view action.
        let vm = rt_worker.render_view(view_handle, "body", Some(&doc), None).unwrap();
        assert_eq!(
            vm,
            ViewModel::List(vec![ViewItem {
                id: "t1".into(),
                label: "Item 1".into(),
                detail: None,
                badge: None,
                action: Some("do".into()),
            }])
        );
        let act = rt_worker.invoke_view_action(view_handle, "do", Some("t1"), "abc", Some(&doc), None);
        assert_eq!(act, CommandResult::Replace("ABC".into()));

        // Encode arbitrary binary payload.
        let encoded = rt_worker.encode_document(codec_handle, Some("out.bpk"), "# Hi", None).unwrap();
        assert_eq!(encoded, expected_bin);
        assert!(rt_worker.view("acme.fullcycle").unwrap().status.unwrap().loaded);

        // Decode grows linear memory > 16 MiB -> HEAVY_CODEC_UNLOAD_BYTES immediately unloads the slot!
        let decoded = rt_worker.decode_document(codec_handle, Some("in.bpk"), b"\x00\xff", None).unwrap();
        assert_eq!(decoded.text, "# Decoded\n");
        assert!(decoded.lossy);
        assert_eq!(decoded.warnings, vec!["heavy"]);
        assert_eq!(decoded.title.as_deref(), Some("Doc"));
        let st = rt_worker.view("acme.fullcycle").unwrap().status.unwrap();
        assert!(!st.loaded, "heavy codec (> 16 MiB) must be unloaded after decode");
        assert!(st.peak_memory > 16 * 1024 * 1024, "peak_memory={}", st.peak_memory);
    })
    .join()
    .unwrap();

    // Confirm package and storage files exist on disk before uninstall.
    let installed_pkg = package_path(&root, "acme.fullcycle", &info.sha256);
    let installed_storage = storage_path(&root, "acme.fullcycle");
    assert!(installed_pkg.is_file());
    assert!(installed_storage.is_file());

    // Step 4: uninstall cleans up disk, storage, settings, formats, commands, codecs, and views.
    rt.uninstall("acme.fullcycle").unwrap();
    assert!(!installed_pkg.exists(), "installed .dpx must be deleted");
    assert!(!root.join("packages").join("acme.fullcycle").exists(), "extension package dir must be removed");
    assert!(!installed_storage.exists(), "extension storage file must be deleted");
    assert!(rt.view("acme.fullcycle").is_none());
    assert!(formats_core::registry::by_id("fmt-fullcycle").is_none(), "format must be unregistered");
    assert!(rt.commands().iter().all(|c| c.extension != "acme.fullcycle"));
    assert!(rt.codecs().is_empty());
    assert!(rt.contributed_views().is_empty());
}

#[test]
fn runtime_enforces_permission_denial_and_fuel_exhaustion() {
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime_at(dir.path().join("ext"));

    // 1. View extension with only document:read trying to return "replace" from view_action is refused.
    let ro_manifest = json!({
        "schema": 1,
        "id": "acme.roview",
        "version": "1.0.0",
        "name": "RO View",
        "api": 1,
        "permissions": ["document:read"],
        "contributes": {"views": [{"id": "v", "title": "V"}]}
    });
    let ro_script = Script::new().reply(KIND_VIEW_ACTION, Reply::upper(r#"{"action":"replace"}"#));
    let ro_bytes = package::build(&ro_script.wasm(), ro_manifest.to_string().as_bytes()).unwrap();
    let ro_path = dir.path().join("ro.dpx");
    std::fs::write(&ro_path, &ro_bytes).unwrap();
    let ro_info = rt.inspect(&ro_path).unwrap();
    rt.install(&ro_info, false).unwrap();
    let view_handle = rt.contributed_views()[0].handle;

    let res = rt.invoke_view_action(view_handle, "mutate", None, "abc", None, None);
    assert!(matches!(res, CommandResult::Failed(ref m) if m.contains("document:replace")), "{res:?}");
    assert!(rt.has_failure());

    // 2. Fuel exhaustion via bulk memory.fill loop (burns 200M fuel in milliseconds even in debug builds)
    //    deterministically trips `out of fuel` before the 5s wall timeout and disables the slot until reenable().
    let spin_manifest = json!({
        "schema": 1,
        "id": "acme.spin",
        "version": "1.0.0",
        "name": "Spinner",
        "api": 1,
        "permissions": ["document:read"],
        "contributes": {"commands": [{"id": "loop", "title": "Loop"}]}
    });
    let spin_script = Script::new()
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#))
        .extra(
            "(if (i32.eq (local.get $kind) (i32.const 2)) (then (loop $l (memory.fill (i32.const 16384) (i32.const 0) (i32.const 32768)) (br $l))))",
        );
    let spin_bytes = package::build(&spin_script.wasm(), spin_manifest.to_string().as_bytes()).unwrap();
    let spin_path = dir.path().join("spin.dpx");
    std::fs::write(&spin_path, &spin_bytes).unwrap();
    let spin_info = rt.inspect(&spin_path).unwrap();
    rt.install(&spin_info, false).unwrap();
    let spin_handle = rt.commands().iter().find(|c| c.extension == "acme.spin").unwrap().handle;

    let spin_res = rt.run_command(spin_handle, "x");
    assert!(matches!(spin_res, CommandResult::Failed(ref m) if m.contains("out of fuel")), "{spin_res:?}");
    assert!(rt.view("acme.spin").unwrap().status.unwrap().failure.is_some());
    rt.reenable("acme.spin");
    assert!(rt.view("acme.spin").unwrap().status.unwrap().failure.is_none());
}

// ---------------------------------------------------------------------------
// 2. On-disk tamper detection at runtime
// ---------------------------------------------------------------------------

#[test]
fn on_disk_tampering_after_install_refuses_execution_and_disables() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("extensions");
    let rt = runtime_at(root.clone());

    let manifest = json!({
        "schema": 1,
        "id": "acme.tamper",
        "version": "1.0.0",
        "name": "Tamper Check",
        "api": 1,
        "permissions": ["document:read", "document:replace"],
        "contributes": {"commands": [{"id": "go", "title": "Go"}]}
    });
    let script = Script::new().reply(KIND_COMMAND, Reply::text(r#"{"action":"replace"}"#, "EXECUTED"));
    let pkg_bytes = package::build(&script.wasm(), manifest.to_string().as_bytes()).unwrap();
    let src_path = dir.path().join("tamper.dpx");
    std::fs::write(&src_path, &pkg_bytes).unwrap();

    let info = rt.inspect(&src_path).unwrap();
    rt.install(&info, false).unwrap();
    let handle = rt.commands().iter().find(|c| c.extension == "acme.tamper").unwrap().handle;

    // Tamper a byte inside the installed .dpx file on disk before first execution.
    let installed = package_path(&root, "acme.tamper", &info.sha256);
    let mut on_disk = std::fs::read(&installed).unwrap();
    let target = on_disk.windows(6).position(|w| w == b"Tamper").unwrap();
    on_disk[target] = b'X';
    std::fs::write(&installed, &on_disk).unwrap();

    let outcome = rt.run_command(handle, "input");
    assert!(
        matches!(outcome, CommandResult::Failed(ref m) if m.contains("changed on disk")),
        "expected SHA-256 tamper refusal, got: {outcome:?}"
    );
    assert!(rt.has_failure());
    assert!(rt.view("acme.tamper").unwrap().status.unwrap().failure.is_some());
}

// ---------------------------------------------------------------------------
// 3. locale_font validation & LocaleFont::load tests
// ---------------------------------------------------------------------------

#[test]
fn locale_font_validation_and_loader_cover_all_rejection_and_approval_paths() {
    let locale_manifest = |locales: Value, extra_contribs: Option<(&str, Value)>, perms: Value| -> Vec<u8> {
        let mut contribs = json!({ "locales": locales });
        if let Some((k, v)) = extra_contribs {
            contribs[k] = v;
        }
        json!({
            "schema": 1,
            "id": "acme.lfont",
            "version": "1.0.0",
            "name": "Locale Font Test",
            "api": 1,
            "permissions": perms,
            "contributes": contribs
        })
        .to_string()
        .into_bytes()
    };

    // Real approved Arabic font bytes shipped in examples/extensions/locale-ar/ui.ttf.
    let ar_font_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/locale-ar/ui.ttf");
    let ar_font_bytes = std::fs::read(&ar_font_path).expect("example locale-ar/ui.ttf exists");

    // 1. Valid approved font on data-only locale pack passes inspect_bytes AND LocaleFont::load.
    let ar_manifest = locale_manifest(
        json!([{
            "id": "ar",
            "language_tag": "ar",
            "direction": "rtl",
            "font": "noto-sans-arabic",
            "name": "Arabic",
            "strings": {"menu.file": "ملف"}
        }]),
        None,
        json!([]),
    );
    let valid_pkg = package::build_with_font(&package::EMPTY_MODULE, &ar_manifest, Some(&ar_font_bytes)).unwrap();
    assert!(inspect_bytes(valid_pkg.clone(), &[], &PolicyState::Absent).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let valid_path = dir.path().join("ar.dpx");
    std::fs::write(&valid_path, &valid_pkg).unwrap();
    assert_eq!(LocaleFont::NotoSansArabic.load(&valid_path).unwrap(), ar_font_bytes);
    // Loading with the wrong LocaleFont variant rejects digest mismatch.
    assert!(matches!(LocaleFont::NotoSansJp.load(&valid_path), Err(ExtError::Manifest(_))));

    // 2. Missing drin.locale-font when manifest declares font -> rejected.
    let missing_font_pkg = package::build(&package::EMPTY_MODULE, &ar_manifest).unwrap();
    assert!(matches!(inspect_bytes(missing_font_pkg.clone(), &[], &PolicyState::Absent), Err(ExtError::Manifest(_))));
    let missing_font_path = dir.path().join("nofont.dpx");
    std::fs::write(&missing_font_path, &missing_font_pkg).unwrap();
    assert!(matches!(LocaleFont::NotoSansArabic.load(&missing_font_path), Err(ExtError::Manifest(_))));

    // 3. Unexpected drin.locale-font when manifest omits font -> rejected.
    let no_font_manifest =
        locale_manifest(json!([{"id": "fr", "name": "French", "strings": {"menu.file": "Fichier"}}]), None, json!([]));
    let unexpected_font =
        package::build_with_font(&package::EMPTY_MODULE, &no_font_manifest, Some(&ar_font_bytes)).unwrap();
    assert!(matches!(inspect_bytes(unexpected_font, &[], &PolicyState::Absent), Err(ExtError::Manifest(_))));

    // 4. Font attached to code-bearing extension -> rejected even with valid font digest!
    let code_manifest = locale_manifest(
        json!([{"id": "ar", "font": "noto-sans-arabic", "name": "Arabic", "strings": {"menu.file": "ملف"}}]),
        Some(("commands", json!([{"id": "go", "title": "Go"}]))),
        json!(["document:read"]),
    );
    let code_pkg = package::build_with_font(&Script::new().wasm(), &code_manifest, Some(&ar_font_bytes)).unwrap();
    assert!(matches!(inspect_bytes(code_pkg, &[], &PolicyState::Absent), Err(ExtError::Manifest(_))));

    // 5. Two locales requesting conflicting fonts -> rejected.
    let conflict_manifest = locale_manifest(
        json!([
            {"id": "ar", "font": "noto-sans-arabic", "name": "Arabic", "strings": {"menu.file": "ملف"}},
            {"id": "ja", "font": "noto-sans-jp", "name": "Japanese", "strings": {"menu.file": "ファイル"}}
        ]),
        None,
        json!([]),
    );
    let conflict_pkg =
        package::build_with_font(&package::EMPTY_MODULE, &conflict_manifest, Some(&ar_font_bytes)).unwrap();
    assert!(matches!(inspect_bytes(conflict_pkg, &[], &PolicyState::Absent), Err(ExtError::Manifest(_))));

    // 6. Wrong SHA-256 digest -> rejected by both inspect_bytes and LocaleFont::load.
    let wrong_digest_pkg =
        package::build_with_font(&package::EMPTY_MODULE, &ar_manifest, Some(b"not-the-font")).unwrap();
    assert!(matches!(inspect_bytes(wrong_digest_pkg.clone(), &[], &PolicyState::Absent), Err(ExtError::Manifest(_))));
    let wrong_path = dir.path().join("wrong.dpx");
    std::fs::write(&wrong_path, &wrong_digest_pkg).unwrap();
    assert!(matches!(LocaleFont::NotoSansArabic.load(&wrong_path), Err(ExtError::Manifest(_))));

    // 7. LocaleFont::load on missing and corrupt files.
    assert!(matches!(LocaleFont::NotoSansSc.load(&dir.path().join("does-not-exist.dpx")), Err(ExtError::Io(_))));
    let corrupt_path = dir.path().join("corrupt.dpx");
    std::fs::write(&corrupt_path, b"not a wasm module").unwrap();
    assert!(matches!(LocaleFont::NotoSansSc.load(&corrupt_path), Err(ExtError::Package(_))));
}

// ---------------------------------------------------------------------------
// 4. Invalid declarative packs (themes & locales)
// ---------------------------------------------------------------------------

#[test]
fn invalid_themes_hex_contrast_caps_duplicates_and_names_are_rejected() {
    // Invalid hex formats.
    for bad_hex in ["#fff", "#zzzzzz", "123456", "#1234567", ""] {
        let mut t = valid_theme("t");
        t.colors.insert("accent".into(), bad_hex.into());
        assert!(declarative::check_theme(&t).is_err(), "expected hex rejection for {bad_hex:?}");
    }

    // dim contrast < 3.0 against bg (#fdf6e3).
    let mut low_dim = valid_theme("low-dim");
    low_dim.colors.insert("dim".into(), "#ece5d2".into());
    assert!(declarative::check_theme(&low_dim).unwrap_err().contains("dim"));

    // accent_text contrast < 3.0 against bg (#fdf6e3).
    let mut low_accent = valid_theme("low-accent");
    low_accent.colors.insert("accent_text".into(), "#e8dfc8".into());
    assert!(declarative::check_theme(&low_accent).unwrap_err().contains("accent_text"));

    // Invalid theme names: empty, control char, leading space, trailing space, bidi override.
    for bad_name in ["", "Bad\x07Name", "Bad\nName", " Leading", "Trailing ", "Spoof\u{202E}Theme"] {
        let mut t = valid_theme("bad-name");
        t.name = bad_name.into();
        assert!(declarative::check_theme(&t).is_err(), "expected name rejection for {bad_name:?}");
    }

    // > MAX_THEMES in a manifest rejected.
    let too_many: Vec<ThemeDecl> = (0..=MAX_THEMES).map(|i| valid_theme(&format!("t{i}"))).collect();
    let over_manifest = json!({
        "schema": 1, "id": "acme.themes", "version": "1.0.0", "name": "Themes", "api": 1,
        "contributes": { "themes": too_many }
    });
    assert!(Manifest::parse(over_manifest.to_string().as_bytes()).is_err());

    // Duplicate theme IDs rejected.
    let dup_manifest = json!({
        "schema": 1, "id": "acme.duptheme", "version": "1.0.0", "name": "Dup", "api": 1,
        "contributes": { "themes": [valid_theme("same"), valid_theme("same")] }
    });
    assert!(Manifest::parse(dup_manifest.to_string().as_bytes()).unwrap_err().to_string().contains("twice"));
}

#[test]
fn invalid_locales_tags_bounds_control_chars_direction_duplicates_and_caps() {
    // Invalid language_tag values.
    let long_tag = format!("en-{}", "a".repeat(62));
    for bad_tag in ["12", "e1-US", "e", "en-123456789", "en-u$", "en-", "-en", "en--US", &long_tag] {
        let mut l = valid_locale("l");
        l.language_tag = Some(bad_tag.into());
        assert!(declarative::check_locale(&l).is_err(), "expected language_tag rejection for {bad_tag:?}");
    }

    // Exact MAX_LOCALE_STRINGS accepted; MAX_LOCALE_STRINGS + 1 rejected.
    let mut at_max = valid_locale("max");
    at_max.strings = Arc::new((0..MAX_LOCALE_STRINGS).map(|i| (format!("k.{i}"), "v".into())).collect());
    assert!(declarative::check_locale(&at_max).is_ok());

    let mut over_max = valid_locale("over");
    over_max.strings = Arc::new((0..=MAX_LOCALE_STRINGS).map(|i| (format!("k.{i}"), "v".into())).collect());
    assert!(declarative::check_locale(&over_max).is_err());

    // Value length exact MAX_LOCALE_VALUE_BYTES accepted; +1 rejected.
    let mut ok_val = valid_locale("okval");
    ok_val.strings = Arc::new(BTreeMap::from([("k".into(), "x".repeat(MAX_LOCALE_VALUE_BYTES))]));
    assert!(declarative::check_locale(&ok_val).is_ok());

    let mut big_val = valid_locale("bigval");
    big_val.strings = Arc::new(BTreeMap::from([("k".into(), "x".repeat(MAX_LOCALE_VALUE_BYTES + 1))]));
    assert!(declarative::check_locale(&big_val).is_err());

    // Control characters inside translated values rejected.
    for ctrl in ["hi\x00there", "bell\x07", "line\nbreak", "tab\there"] {
        let mut l = valid_locale("ctrl");
        l.strings = Arc::new(BTreeMap::from([("k".into(), ctrl.into())]));
        assert!(declarative::check_locale(&l).is_err(), "expected control rejection for {ctrl:?}");
    }

    // Invalid direction JSON rejected by Manifest::parse.
    for bad_dir in ["up", "RTL", "auto", ""] {
        let m = json!({
            "schema": 1, "id": "acme.loc", "version": "1.0.0", "name": "Loc", "api": 1,
            "contributes": { "locales": [{
                "id": "x", "name": "X", "direction": bad_dir, "strings": {"a": "b"}
            }]}
        });
        assert!(Manifest::parse(m.to_string().as_bytes()).is_err(), "expected direction rejection for {bad_dir:?}");
    }

    // Duplicate locale IDs rejected.
    let dup = json!({
        "schema": 1, "id": "acme.duploc", "version": "1.0.0", "name": "DupLoc", "api": 1,
        "contributes": { "locales": [valid_locale("es"), valid_locale("es")] }
    });
    assert!(Manifest::parse(dup.to_string().as_bytes()).unwrap_err().to_string().contains("twice"));

    // > MAX_LOCALES rejected.
    let too_many: Vec<LocaleDecl> = (0..=MAX_LOCALES).map(|i| valid_locale(&format!("l{i}"))).collect();
    let over = json!({
        "schema": 1, "id": "acme.manyloc", "version": "1.0.0", "name": "ManyLoc", "api": 1,
        "contributes": { "locales": too_many }
    });
    assert!(Manifest::parse(over.to_string().as_bytes()).is_err());
}

// ---------------------------------------------------------------------------
// 5. Fuzz regression seeds (from fuzz/fuzz_targets/manifest.rs & package.rs)
// ---------------------------------------------------------------------------

#[test]
fn fuzz_regression_manifest_policy_and_masquerading_data_only_package() {
    // 1. Deep JSON nesting does not overflow the stack in Manifest::parse or policy::parse.
    let deep = format!("{}{}", "[".repeat(5_000), "]".repeat(5_000));
    assert!(Manifest::parse(deep.as_bytes()).is_err());
    assert!(matches!(policy::parse(deep.as_bytes()), PolicyState::Broken(_)));

    // 2. UTF-8 BOM prefix before otherwise valid manifest or policy JSON is rejected.
    let valid_manifest_str = r#"{"schema":1,"id":"a.b","version":"1.0.0","name":"Valid","api":1}"#;
    let mut bom_manifest = vec![0xEF, 0xBB, 0xBF];
    bom_manifest.extend_from_slice(valid_manifest_str.as_bytes());
    assert!(Manifest::parse(&bom_manifest).is_err());

    let mut bom_policy = vec![0xEF, 0xBB, 0xBF];
    bom_policy.extend_from_slice(br#"{"extensions":"allow"}"#);
    assert!(matches!(policy::parse(&bom_policy), PolicyState::Broken(_)));

    // 3. NUL and Unicode bidi-override/isolate characters in name and description are rejected.
    for hostile in ["Bad\0Name", "Safe\u{202E}gpj.exe", "Iso\u{2066}late"] {
        let m_name = json!({"schema": 1, "id": "a.b", "version": "1.0.0", "name": hostile, "api": 1});
        assert!(Manifest::parse(m_name.to_string().as_bytes()).is_err(), "name {hostile:?} must fail");
        let m_desc = json!({
            "schema": 1, "id": "a.b", "version": "1.0.0", "name": "Ok", "description": hostile, "api": 1
        });
        assert!(Manifest::parse(m_desc.to_string().as_bytes()).is_err(), "description {hostile:?} must fail");
    }

    // 4. Huge integers (u64::MAX, -1) rejected cleanly.
    for raw in [
        format!(r#"{{"schema":{},"id":"a.b","version":"1.0.0","name":"N","api":1}}"#, u64::MAX),
        r#"{"schema":-1,"id":"a.b","version":"1.0.0","name":"N","api":1}"#.into(),
        format!(r#"{{"schema":1,"id":"a.b","version":"1.0.0","name":"N","api":{}}}"#, u64::MAX),
        r#"{"schema":1,"id":"a.b","version":"1.0.0","name":"N","api":1,"limits":{"memory_mib":-1}}"#.into(),
        format!(
            r#"{{"schema":1,"id":"a.b","version":"1.0.0","name":"N","api":1,"limits":{{"memory_mib":{}}}}}"#,
            u64::MAX
        ),
    ] {
        assert!(Manifest::parse(raw.as_bytes()).is_err(), "{raw}");
    }

    // 5. policy::parse directly refuses valid JSON exceeding MAX_POLICY_BYTES.
    let padded_policy = format!("{{{} \"extensions\":\"allow\"}}", " ".repeat(MAX_POLICY_BYTES as usize + 1));
    assert!(padded_policy.len() as u64 > MAX_POLICY_BYTES);
    assert!(matches!(policy::parse(padded_policy.as_bytes()), PolicyState::Broken(_)));

    // 6. Data-only manifest paired with empty WASM Type section [1, 1, 0] masquerading as declarative.
    let mut fake_empty_wasm = package::EMPTY_MODULE.to_vec();
    fake_empty_wasm.extend_from_slice(&[1, 1, 0]); // Type section (id=1), size=1, count=0
    let theme_manifest = json!({
        "schema": 1,
        "id": "acme.sneaky",
        "version": "1.0.0",
        "name": "Sneaky Theme",
        "api": 1,
        "contributes": { "themes": [valid_theme("sneak")] }
    });
    let sneaky_pkg = package::build(&fake_empty_wasm, theme_manifest.to_string().as_bytes()).unwrap();
    let err = inspect_bytes(sneaky_pkg, &[], &PolicyState::Absent).unwrap_err();
    assert!(matches!(err, ExtError::Manifest(ref m) if m.contains("data-only")), "{err}");
}
