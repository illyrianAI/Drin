use super::*;
use plugin_host::testkit::{self, Reply, Script};

fn pkg(id: &str, version: &str) -> Vec<u8> {
    package::build(
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok("")).wasm(),
        testkit::manifest(id, version).as_bytes(),
    )
    .unwrap()
}

fn keypair(seed: u8) -> ed25519_compact::KeyPair {
    ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([seed; 32]))
}

fn signed(bytes: &[u8], seed: u8) -> Vec<u8> {
    let kp = keypair(seed);
    package::append_signature(bytes, &kp.pk, &kp.sk.sign(bytes, None))
}

fn info(bytes: Vec<u8>) -> PackageInfo {
    inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap()
}

#[test]
fn inspection_reports_everything_the_dialog_shows() {
    let i = info(pkg("acme.one", "1.0.0"));
    assert_eq!((i.manifest.id.as_str(), i.trust.clone(), i.imports.len()), ("acme.one", Trust::Unsigned, 0));
    assert_eq!(i.sha256.len(), 64);
    assert_eq!(sha256::hex(i.bytes()), i.sha256);
    assert!(i.size > 100);
    let bytes = signed(&pkg("acme.one", "1.0.0"), 1);
    let original = bytes.as_ptr();
    let s = info(bytes);
    assert_eq!(s.bytes().as_ptr(), original);
    assert_eq!(sha256::hex(s.bytes()), s.sha256);
    assert!(matches!(s.trust, Trust::Signed { trusted: false, .. }));
}

#[test]
fn inspection_refuses_bad_packages_before_asking() {
    assert!(matches!(inspect_bytes(b"MZ".to_vec(), &[], &PolicyState::Absent), Err(ExtError::Package(_))));
    let bad_manifest = package::build(&Script::new().wasm(), b"{}").unwrap();
    assert!(matches!(inspect_bytes(bad_manifest, &[], &PolicyState::Absent), Err(ExtError::Manifest(_))));
    let forbidden =
        Script::new().import(r#"(import "drin" "storage_get" (func (param i32 i32 i32 i32) (result i32)))"#);
    let bytes = package::build(&forbidden.wasm(), testkit::manifest("acme.x", "1.0.0").as_bytes()).unwrap();
    let err = inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap_err();
    assert!(err.to_string().contains("storage permission"), "{err}");
    let mut tampered = signed(&pkg("acme.one", "1.0.0"), 1);
    let n = tampered.len();
    tampered[n - 1] ^= 1; // the signature itself
    assert!(matches!(inspect_bytes(tampered, &[], &PolicyState::Absent), Err(ExtError::Signature(_))));
}

#[test]
fn policy_blocks_requires_signatures_or_disables() {
    let key = trust::hex(keypair(1).pk.as_ref());
    let strict = crate::policy::parse(
        format!(r#"{{"require_signature":true,"trusted_keys":["{key}"],"blocked":["acme.bad"]}}"#).as_bytes(),
    );
    assert!(matches!(inspect_bytes(pkg("acme.one", "1.0.0"), &[], &strict), Err(ExtError::Policy(_))), "unsigned");
    assert!(
        matches!(inspect_bytes(signed(&pkg("acme.one", "1.0.0"), 2), &[], &strict), Err(ExtError::Policy(_))),
        "foreign key"
    );
    let ok = inspect_bytes(signed(&pkg("acme.one", "1.0.0"), 1), &[], &strict).unwrap();
    assert_eq!(ok.trust, Trust::Signed { key, trusted: true });
    assert!(matches!(inspect_bytes(signed(&pkg("acme.bad", "1.0.0"), 1), &[], &strict), Err(ExtError::Policy(_))));
    let off = crate::policy::parse(br#"{"extensions":"deny"}"#);
    assert!(matches!(inspect_bytes(pkg("acme.one", "1.0.0"), &[], &off), Err(ExtError::Policy(_))));
    let broken = PolicyState::Broken("x".into());
    assert!(inspect_bytes(pkg("acme.one", "1.0.0"), &[], &broken).is_err());
}

#[test]
fn install_update_rollback_uninstall_lifecycle() {
    let root = tempfile::tempdir().unwrap();
    let mut state = State::default();
    let v1 = info(pkg("acme.one", "1.0.0"));
    assert_eq!(install(root.path(), &mut state, &v1, false).unwrap(), InstallAction::New);
    let file = package_path(root.path(), "acme.one", &v1.sha256);
    assert!(file.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        for dir in [root.path().to_owned(), root.path().join("packages"), file.parent().unwrap().to_owned()] {
            assert_eq!(mode(&dir), 0o700, "{}", dir.display());
        }
    }
    assert_eq!(install(root.path(), &mut state, &v1, false).unwrap(), InstallAction::Reinstall);
    let v2 = info(pkg("acme.one", "1.1.0"));
    assert_eq!(install(root.path(), &mut state, &v2, false).unwrap(), InstallAction::Update { from: "1.0.0".into() });
    let v3 = info(pkg("acme.one", "2.0.0"));
    install(root.path(), &mut state, &v3, false).unwrap();
    assert!(!package_path(root.path(), "acme.one", &v1.sha256).exists(), "only current and previous are kept");
    assert!(package_path(root.path(), "acme.one", &v2.sha256).exists());
    assert_eq!(rollback(root.path(), &mut state, "acme.one").unwrap(), "1.1.0");
    assert_eq!(state.get("acme.one").unwrap().current.sha256, v2.sha256);
    set_enabled(root.path(), &mut state, "acme.one", false).unwrap();
    let (on_disk, _) = State::load(root.path());
    assert_eq!(on_disk, state, "every change is committed");
    assert!(!on_disk.get("acme.one").unwrap().enabled);
    uninstall(root.path(), &mut state, "acme.one").unwrap();
    assert!(state.extensions.is_empty() && !root.path().join("packages").join("acme.one").exists());
    assert!(matches!(uninstall(root.path(), &mut state, "acme.one"), Err(ExtError::NotInstalled(_))));
    assert!(
        rollback(root.path(), &mut state, "acme.one").is_err()
            && set_enabled(root.path(), &mut state, "x.y", true).is_err()
    );
}

#[test]
fn downgrades_key_changes_conflicts_and_the_cap_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut state = State::default();
    let signed_v1 = info(signed(&pkg("acme.one", "1.0.0"), 1));
    install(root.path(), &mut state, &signed_v1, true).unwrap();
    assert_eq!(state.trusted_keys, [trust::hex(keypair(1).pk.as_ref())]);
    let older = info(signed(&pkg("acme.one", "0.9.0"), 1));
    assert!(matches!(plan(&state, &older), Err(ExtError::NotNewer { .. })));
    assert_eq!(plan(&state, &info(pkg("acme.one", "2.0.0"))), Err(ExtError::KeyChanged), "unsigned update");
    assert_eq!(plan(&state, &info(signed(&pkg("acme.one", "2.0.0"), 2))), Err(ExtError::KeyChanged));
    assert!(plan(&state, &info(signed(&pkg("acme.one", "2.0.0"), 1))).is_ok());
    // Another extension claiming the same format id.
    let clash = testkit::manifest("acme.one", "1.0.0").replace("\"acme.one\"", "\"other.one\"");
    let bytes = package::build(&Script::new().wasm(), clash.as_bytes()).unwrap();
    assert!(matches!(plan(&state, &info(bytes)), Err(ExtError::Conflict(_))));
    let json = r#"{"schema":1,"id":"acme.json","version":"1.0.0","name":"J","api":1,"permissions":["document:read"],"contributes":{"formats":[{"id":"json","name":"JSON"}]}}"#;
    let builtin = package::build(&Script::new().wasm(), json.as_bytes()).unwrap();
    assert!(matches!(plan(&state, &info(builtin)), Err(ExtError::Conflict(_))), "built-in ids are reserved");
    let mut full = State::default();
    for i in 0..MAX_INSTALLED {
        let mut e = state.extensions[0].clone();
        let m = std::sync::Arc::make_mut(&mut e.current.manifest);
        m.id = format!("acme.e{i}");
        m.contributes.formats.clear();
        full.extensions.push(e);
    }
    assert!(matches!(plan(&full, &info(pkg("acme.new", "1.0.0"))), Err(ExtError::Limit(_))));
}

#[test]
fn inspecting_files_refuses_non_regular_and_oversized_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.dpx");
    std::fs::write(&path, pkg("acme.one", "1.0.0")).unwrap();
    assert!(inspect_file(&path, &[], &PolicyState::Absent).is_ok());
    assert!(inspect_file(dir.path(), &[], &PolicyState::Absent).is_err());
    std::fs::write(&path, vec![0u8; package::MAX_PACKAGE_BYTES + 1]).unwrap();
    assert!(inspect_file(&path, &[], &PolicyState::Absent).is_err());
}

#[test]
fn rollback_refuses_format_id_conflict_with_another_extension() {
    let root = tempfile::tempdir().unwrap();
    let mut state = State::default();
    let v1 = info(pkg("acme.one", "1.0.0"));
    install(root.path(), &mut state, &v1, false).unwrap();
    let v2_manifest = r#"{"schema":1,"id":"acme.one","version":"2.0.0","name":"Test acme.one","api":1,"permissions":["document:read"],"contributes":{"commands":[{"id":"cmd","title":"Test Command"}]}}"#;
    let v2 = info(package::build(&Script::new().wasm(), v2_manifest.as_bytes()).unwrap());
    install(root.path(), &mut state, &v2, false).unwrap();
    let other_manifest = testkit::manifest("acme.one", "1.0.0").replace("\"acme.one\"", "\"acme.other\"");
    let other = info(package::build(&Script::new().wasm(), other_manifest.as_bytes()).unwrap());
    install(root.path(), &mut state, &other, false).unwrap();
    assert!(matches!(rollback(root.path(), &mut state, "acme.one"), Err(ExtError::Conflict(_))));
    assert_eq!(state.get("acme.one").unwrap().current.manifest.version, "2.0.0");
}
