use super::*;
use crate::runtime::tests::{install_script, package_of, runtime};
use crate::{log::LineKind, CommandResult};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};
use serde_json::json;

fn start(root: &Path, f: impl FnOnce(&mut StartOptions)) -> Runtime {
    let mut options = StartOptions { root: Some(root.to_owned()), ..StartOptions::default() };
    f(&mut options);
    Runtime::start(options)
}

#[test]
fn a_restart_registers_enabled_extensions_and_lists_disabled_ones() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    {
        let rt = runtime(dir.path());
        install_script(&rt, "acme.keep", "1.0.0", &Script::new());
        install_script(&rt, "acme.off", "1.0.0", &Script::new());
        rt.set_enabled("acme.off", false).unwrap();
        assert!(formats_core::registry::by_id("fmt-off").is_none());
    }
    let rt = runtime(dir.path());
    assert!(formats_core::registry::by_id("fmt-keep").is_some());
    let views = rt.views();
    let off = views.iter().find(|v| v.id == "acme.off").unwrap();
    assert!(!off.enabled && off.status.is_none());
    assert_eq!(rt.commands().len(), 1);
    rt.set_enabled("acme.off", true).unwrap();
    assert_eq!(rt.commands().len(), 2);
    assert!(rt.take_messages().is_empty());
}

#[test]
fn safe_mode_and_policy_keep_extensions_off() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    {
        let rt = runtime(dir.path());
        install_script(&rt, "acme.safe", "1.0.0", &Script::new());
    }
    let safe = start(dir.path(), |o| o.safe_mode = true);
    assert!(safe.commands().is_empty() && safe.disabled_reason().unwrap().contains("Safe mode"));
    assert!(matches!(safe.inspect(dir.path()), Err(ExtError::Policy(_))));
    assert!(!safe.developer_mode_available());
    drop(safe);
    let denied = start(dir.path(), |o| o.policy = Some(crate::policy::parse(br#"{"extensions":"deny"}"#)));
    assert!(denied.commands().is_empty() && denied.disabled_reason().is_some());
    drop(denied);
    let broken = start(dir.path(), |o| o.policy = Some(PolicyState::Broken("bad".into())));
    assert!(broken.take_messages()[0].contains("unusable"));
    drop(broken);
    let blocked = start(dir.path(), |o| o.policy = Some(crate::policy::parse(br#"{"blocked":["acme.safe"]}"#)));
    assert!(blocked.commands().is_empty());
    assert!(blocked.take_messages()[0].contains("blocked"));
    assert!(blocked.views()[0].notes.iter().any(|n| n.contains("Blocked")));
}

#[test]
fn rollback_settings_and_storage_persist() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(
        &rt,
        "acme.roll",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"one"}"#)),
    );
    install_script(
        &rt,
        "acme.roll",
        "2.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"two"}"#)),
    );
    let h = rt.commands()[0].handle;
    assert_eq!(rt.run_command(h, ""), CommandResult::Message("Test acme.roll: two".into()));
    assert_eq!(rt.views()[0].previous_version.as_deref(), Some("1.0.0"));
    assert_eq!(rt.rollback("acme.roll").unwrap(), "1.0.0");
    assert_eq!(rt.run_command(h, ""), CommandResult::Message("Test acme.roll: one".into()));
    assert!(matches!(rt.set_setting("acme.roll", "nope", json!(1)), Err(ExtError::Conflict(_))));
    let storage = r#"(import "drin" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))"#;
    let script = Script::new()
        .import(storage)
        .data(8192, b"kv")
        .reply(testkit::KIND_COMMAND, Reply::ok(""))
        .extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (drop (call $set (i32.const 8192) (i32.const 1) (i32.const 8193) (i32.const 1)))))");
    let manifest =
        testkit::manifest("acme.store", "1.0.0").replacen("\"permissions\":[", "\"permissions\":[\"storage\",", 1);
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    let info = install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    rt.install(&info, false).unwrap();
    let h = rt.commands().iter().find(|c| c.extension == "acme.store").unwrap().handle;
    assert_eq!(rt.run_command(h, ""), CommandResult::Nothing);
    let stored = crate::storage::load(&crate::state::storage_path(dir.path(), "acme.store"));
    assert_eq!(stored.get("k"), Some("v"));
    rt.uninstall("acme.store").unwrap();
    assert!(!crate::state::storage_path(dir.path(), "acme.store").exists(), "uninstall removes storage");
}

#[test]
fn settings_are_validated_saved_and_shown() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let manifest = testkit::manifest("acme.set", "1.0.0").replacen(
        "\"contributes\":{",
        "\"contributes\":{\"settings\":[{\"id\":\"wrap\",\"title\":\"Wrap\",\"type\":\"int\",\"default\":76,\"min\":0,\"max\":100}],",
        1,
    );
    let bytes = package::build(&Script::new().wasm(), manifest.as_bytes()).unwrap();
    rt.install(&install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    assert_eq!(rt.views()[0].settings[0].1, json!(76));
    assert!(rt.set_setting("acme.set", "wrap", json!(500)).is_err());
    rt.set_setting("acme.set", "wrap", json!(40)).unwrap();
    assert_eq!(rt.views()[0].settings[0].1, json!(40));
    let (state, _) = State::load(dir.path());
    assert_eq!(state.get("acme.set").unwrap().settings["wrap"], json!(40));
}

#[test]
fn failed_state_persistence_preserves_runtime_and_disk_state() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let manifest = testkit::manifest("acme.persist", "1.0.0").replacen(
        "\"contributes\":{",
        "\"contributes\":{\"settings\":[{\"id\":\"mode\",\"title\":\"Mode\",\"type\":\"string\",\"default\":\"a\",\"max_len\":8}],",
        1,
    );
    let bytes = package::build(&Script::new().wasm(), manifest.as_bytes()).unwrap();
    rt.install(&install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    let update = testkit::manifest("acme.persist", "1.1.0").replacen(
        "\"contributes\":{",
        "\"contributes\":{\"settings\":[{\"id\":\"mode\",\"title\":\"Mode\",\"type\":\"string\",\"default\":\"a\",\"max_len\":8}],",
        1,
    );
    let bytes = package::build(&Script::new().wasm(), update.as_bytes()).unwrap();
    rt.install(&install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    let before = std::fs::read(dir.path().join(crate::state::STATE_FILE)).unwrap();
    let saved = dir.path().join("state.backup");
    std::fs::rename(dir.path().join(crate::state::STATE_FILE), &saved).unwrap();
    std::fs::create_dir(dir.path().join(crate::state::STATE_FILE)).unwrap();
    assert!(rt.set_enabled("acme.persist", false).is_err());
    assert!(rt.set_setting("acme.persist", "mode", json!("b")).is_err());
    assert!(rt.rollback("acme.persist").is_err());
    assert!(rt.uninstall("acme.persist").is_err());
    let view = rt.views().into_iter().find(|v| v.id == "acme.persist").unwrap();
    assert!(view.enabled, "failed writes do not mutate the live state");
    std::fs::remove_dir(dir.path().join(crate::state::STATE_FILE)).unwrap();
    std::fs::rename(&saved, dir.path().join(crate::state::STATE_FILE)).unwrap();
    assert_eq!(std::fs::read(dir.path().join(crate::state::STATE_FILE)).unwrap(), before);
    let (state, _) = State::load(dir.path());
    assert_eq!(state.get("acme.persist").unwrap().current.manifest.version, "1.1.0");
}

#[test]
fn concurrent_enable_and_setting_writes_are_serialized_and_restart_consistent() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let manifest = testkit::manifest("acme.concurrent", "1.0.0").replacen(
        "\"contributes\":{",
        "\"contributes\":{\"settings\":[{\"id\":\"mode\",\"title\":\"Mode\",\"type\":\"string\",\"default\":\"a\",\"max_len\":8}],",
        1,
    );
    let bytes = package::build(&Script::new().wasm(), manifest.as_bytes()).unwrap();
    rt.install(&install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let disable = {
        let rt = rt.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            rt.set_enabled("acme.concurrent", false)
        })
    };
    let setting = {
        let rt = rt.clone();
        std::thread::spawn(move || {
            barrier.wait();
            rt.set_setting("acme.concurrent", "mode", json!("b"))
        })
    };
    assert!(disable.join().unwrap().is_ok());
    assert!(setting.join().unwrap().is_ok());
    let (state, _) = State::load(dir.path());
    let installed = state.get("acme.concurrent").unwrap();
    assert!(!installed.enabled);
    assert_eq!(installed.settings["mode"], json!("b"));
    let restarted = runtime(dir.path());
    let view = restarted.views().into_iter().find(|v| v.id == "acme.concurrent").unwrap();
    assert!(!view.enabled);
    assert_eq!(view.settings[0].1, json!("b"));
}

#[test]
fn concurrent_independent_installs_all_commit_and_restart() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let infos: Vec<_> = (0..4)
        .map(|i| {
            let id = format!("acme.concurrent{i}");
            let bytes = package::build(&Script::new().wasm(), testkit::manifest(&id, "1.0.0").as_bytes()).unwrap();
            install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap()
        })
        .collect();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(infos.len()));
    let workers: Vec<_> = infos
        .into_iter()
        .map(|info| {
            let rt = rt.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                rt.install(&info, false)
            })
        })
        .collect();
    for worker in workers {
        assert!(worker.join().unwrap().is_ok());
    }
    let (state, _) = State::load(dir.path());
    assert_eq!(state.extensions.len(), 4);
    let restarted = runtime(dir.path());
    assert_eq!(restarted.views().iter().filter(|view| view.enabled).count(), 4);
}

#[test]
fn development_packages_need_developer_mode_and_reload_on_change() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dev.dpx");
    let one = Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"v1"}"#));
    std::fs::write(&path, package_of("me.dev", "0.1.0", &one)).unwrap();
    let rt = runtime(dir.path());
    assert!(matches!(rt.load_dev(&path), Err(ExtError::Policy(m)) if m.contains("Developer mode")));
    rt.set_developer_mode(true);
    assert_eq!(rt.load_dev(&path).unwrap(), "me.dev");
    assert_eq!(rt.views()[0].origin, Origin::Development);
    assert_eq!(rt.tick(), Some(std::time::Duration::from_secs(1)), "development packages are polled");
    let h = rt.commands()[0].handle;
    assert_eq!(rt.run_command(h, ""), CommandResult::Message("Test me.dev: v1".into()));
    let two = Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"v2 longer"}"#));
    std::fs::write(&path, package_of("me.dev", "0.1.1", &two)).unwrap();
    rt.inner().last_dev_poll = None;
    rt.poll_dev();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rt.inner().dev_reloading {
        assert!(std::time::Instant::now() < deadline, "reload did not finish");
        std::thread::yield_now();
    }
    assert!(rt.take_messages()[0].starts_with("Reloaded me.dev"));
    assert_eq!(rt.run_command(rt.commands()[0].handle, ""), CommandResult::Message("Test me.dev: v2 longer".into()));
    assert!(rt
        .log("me.dev")
        .iter()
        .any(|l| l.kind == LineKind::Host && l.text.starts_with("development package loaded")));
    assert_eq!(rt.reload_dev(), ["me.dev"]);
    std::fs::write(&path, b"invalid").unwrap();
    for attempt in 0..2 {
        rt.inner().last_dev_poll = None;
        rt.poll_dev();
        while rt.inner().dev_reloading {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(rt.take_messages().len(), usize::from(attempt == 0));
    }
    assert!(!rt.commands().is_empty());
    rt.set_developer_mode(false);
    assert!(rt.log("me.dev").is_empty());
    assert!(rt.commands().is_empty() && rt.catalog().is_empty());
    assert!(rt.tick().is_none());
    assert!(matches!(rt.run_command(h, ""), CommandResult::Failed(_)));
    let denied = start(dir.path(), |o| {
        o.developer_mode = true;
        o.policy = Some(crate::policy::parse(br#"{"developer_mode":"deny"}"#));
        o.dev_paths = vec![path.clone()];
    });
    assert!(denied.commands().is_empty() && denied.take_messages()[0].contains("not allowed"));
}

#[test]
fn inspect_checks_against_current_state() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(&rt, "acme.insp", "2.0.0", &Script::new());
    let older = dir.path().join("old.dpx");
    std::fs::write(&older, package_of("acme.insp", "1.0.0", &Script::new())).unwrap();
    assert!(matches!(rt.inspect(&older), Err(ExtError::NotNewer { .. })));
    let newer = dir.path().join("new.dpx");
    std::fs::write(&newer, package_of("acme.insp", "3.0.0", &Script::new())).unwrap();
    let info = rt.inspect(&newer).unwrap();
    assert_eq!(rt.plan(&info).unwrap(), InstallAction::Update { from: "2.0.0".into() });
    let no_root = Runtime::start(StartOptions::default());
    assert!(matches!(no_root.install(&info, false), Err(ExtError::Io(_))));
}

#[test]
fn administrator_provisioned_extensions_load_read_only_and_win_over_installed_copies() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let managed = dir.path().join("managed");
    std::fs::create_dir(&managed).unwrap();
    let script = Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"sys"}"#));
    std::fs::write(managed.join("a.dpx"), package_of("acme.sys", "1.0.0", &script)).unwrap();
    std::fs::write(managed.join("b.dpx"), package_of("acme.sys", "2.0.0", &script)).unwrap();
    std::fs::write(managed.join("bad.dpx"), b"not a package").unwrap();
    std::fs::write(managed.join("ignored.txt"), b"x").unwrap();
    {
        // A user-installed copy of the same extension exists too.
        let rt = runtime(dir.path());
        install_script(&rt, "acme.sys", "0.5.0", &Script::new());
    }
    let rt = start(dir.path(), |o| o.system_dir = Some(managed.clone()));
    let views = rt.views();
    let sys = views.iter().find(|v| v.id == "acme.sys").unwrap();
    assert_eq!((sys.origin, sys.version.as_str()), (Origin::System, "1.0.0"));
    assert_eq!(views.iter().filter(|v| v.id == "acme.sys").count(), 1, "one entry, the managed one");
    let messages = rt.take_messages().join("\n");
    assert!(
        messages.contains("provisioned twice")
            && messages.contains("bad.dpx")
            && messages.contains("installed copy is ignored"),
        "{messages}"
    );
    let h = rt.commands()[0].handle;
    assert_eq!(rt.run_command(h, ""), CommandResult::Message("Test acme.sys: sys".into()));
    // The policy still applies to managed packages.
    let blocked = start(dir.path(), |o| {
        o.system_dir = Some(managed.clone());
        o.policy = Some(crate::policy::parse(br#"{"blocked":["acme.sys"]}"#));
    });
    assert!(blocked.commands().is_empty());
    assert!(blocked.take_messages().iter().any(|m| m.contains("blocked")));
    assert!(matches!(rt.uninstall("acme.sys"), Err(ExtError::Policy(_))));
    assert!(matches!(rt.set_enabled("acme.sys", false), Err(ExtError::Policy(_))));
    assert!(matches!(rt.set_enabled("acme.sys", true), Err(ExtError::Policy(_))));
    let update = install::inspect_bytes(package_of("acme.sys", "3.0.0", &script), &[], &PolicyState::Absent).unwrap();
    assert!(matches!(rt.install(&update, false), Err(ExtError::Policy(_))));
    assert_eq!(rt.view("acme.sys").unwrap().origin, Origin::System);
    assert_eq!(rt.run_command(h, ""), CommandResult::Message("Test acme.sys: sys".into()));
    assert!(managed.join("a.dpx").exists());
}

#[test]
fn an_extension_running_when_the_process_died_is_turned_off_at_the_next_start() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    {
        let rt = runtime(dir.path());
        install_script(&rt, "acme.crash", "1.0.0", &Script::new().reply(testkit::KIND_COMMAND, Reply::ok("")));
        install_script(&rt, "acme.fine", "1.0.0", &Script::new());
        let h = rt.commands().iter().find(|c| c.extension == "acme.crash").unwrap().handle;
        assert_eq!(rt.run_command(h, "x"), CommandResult::Nothing);
        assert!(
            std::fs::read_to_string(dir.path().join("inflight.json")).unwrap_or_default().is_empty(),
            "a normal call leaves no marker behind"
        );
    }
    assert!(!dir.path().join("inflight.json").exists(), "dropping an idle runtime removes the empty marker");
    // Simulate the process dying in the middle of acme.crash (and a stranger id that is not installed).
    std::fs::write(dir.path().join("inflight.json"), r#"["acme.crash","acme.ghost"]"#).unwrap();
    let rt = runtime(dir.path());
    let views = rt.views();
    assert!(!views.iter().find(|v| v.id == "acme.crash").unwrap().enabled);
    assert!(views.iter().find(|v| v.id == "acme.fine").unwrap().enabled, "others are untouched");
    let messages = rt.take_messages().join("\n");
    assert!(
        messages.contains("closed unexpectedly while Test acme.crash was running") && messages.contains("acme.ghost"),
        "{messages}"
    );
    assert!(!dir.path().join("inflight.json").exists());
    assert!(rt.commands().iter().all(|c| c.extension != "acme.crash"), "it is not registered");
    rt.set_enabled("acme.crash", true).unwrap();
    assert!(rt.commands().iter().any(|c| c.extension == "acme.crash"), "the user can enable it again");
}

#[test]
fn installed_permissions_are_those_of_the_installed_version() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    assert_eq!(rt.installed_permissions("acme.none"), None);
    install_script(&rt, "acme.none", "1.0.0", &Script::new());
    assert_eq!(rt.installed_permissions("acme.none"), Some(vec!["document:read".into(), "document:replace".into()]));
}

#[test]
fn dev_packages_enforce_policy_source_control_and_lazy_load_revalidation() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dev.dpx");
    let script = Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#));
    std::fs::write(&path, package_of("me.blocked", "0.1.0", &script)).unwrap();

    // Blocked by id or hash under policy even with developer_mode allowed.
    let blocked = start(dir.path(), |o| {
        o.developer_mode = true;
        o.policy = Some(crate::policy::parse(br#"{"blocked":["me.blocked"]}"#));
    });
    assert!(matches!(blocked.load_dev(&path), Err(ExtError::Policy(_))));

    // require_signature blocks unsigned dev packages.
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([9; 32]));
    let key_hex = crate::trust::hex(kp.pk.as_ref());
    let sig_policy = format!(r#"{{"require_signature":true,"trusted_keys":["{key_hex}"]}}"#);
    let strict = start(dir.path(), |o| {
        o.developer_mode = true;
        o.policy = Some(crate::policy::parse(sig_policy.as_bytes()));
    });
    assert!(matches!(strict.load_dev(&path), Err(ExtError::Policy(_))));

    // Forged source_control declaration in dev mode is refused.
    let forged_sc = r#"{"schema":1,"id":"me.git","version":"0.1.0","name":"Fake Git","api":1,"contributes":{"source_control":{"version":1,"backend":"git"}}}"#;
    std::fs::write(&path, package::build(&package::EMPTY_MODULE, forged_sc.as_bytes()).unwrap()).unwrap();
    let open_rt = start(dir.path(), |o| o.developer_mode = true);
    assert!(matches!(open_rt.load_dev(&path), Err(ExtError::Policy(_))));

    // Lazy-load TOCTOU: swapping a valid dev package with forbidden-import wasm (same manifest) fails on load.
    let ok_manifest = testkit::manifest("me.toctou", "0.1.0");
    let valid_bytes = package::build(&script.wasm(), ok_manifest.as_bytes()).unwrap();
    std::fs::write(&path, &valid_bytes).unwrap();
    assert_eq!(open_rt.load_dev(&path).unwrap(), "me.toctou");
    let forbidden =
        Script::new().import(r#"(import "drin" "storage_get" (func (param i32 i32 i32 i32) (result i32)))"#);
    std::fs::write(&path, package::build(&forbidden.wasm(), ok_manifest.as_bytes()).unwrap()).unwrap();
    let handle = open_rt.commands()[0].handle;
    assert!(matches!(open_rt.run_command(handle, "x"), CommandResult::Failed(m) if m.contains("changed on disk")));
    assert!(open_rt.load_dev(&path).unwrap_err().to_string().contains("storage permission"));

    // Removing the approved signature while retaining the exact manifest must also fail.
    let signed = package::append_signature(&valid_bytes, &kp.pk, &kp.sk.sign(&valid_bytes, None));
    std::fs::write(&path, signed).unwrap();
    strict.load_dev(&path).unwrap();
    std::fs::write(&path, &valid_bytes).unwrap();
    let handle = strict.commands()[0].handle;
    assert!(matches!(strict.run_command(handle,"x"), CommandResult::Failed(m) if m.contains("changed on disk")));
}

#[test]
fn set_enabled_and_rollback_enforce_admin_policy_and_system_views_show_signer() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([3; 32]));
    let key_hex = crate::trust::hex(kp.pk.as_ref());

    let v1_bytes = package_of("acme.pol", "1.0.0", &Script::new());
    let v1_hash = plugin_host::sha256::hex(&v1_bytes);
    let v2_unsigned = package_of("acme.pol", "2.0.0", &Script::new());
    let s1_unsigned = package_of("acme.sig", "1.0.0", &Script::new());
    let s1_signed = package::append_signature(&s1_unsigned, &kp.pk, &kp.sk.sign(&s1_unsigned, None));
    let managed = dir.path().join("managed");
    std::fs::create_dir(&managed).unwrap();
    let sys_unsigned = package_of("acme.sys", "1.0.0", &Script::new());
    let sys_signed = package::append_signature(&sys_unsigned, &kp.pk, &kp.sk.sign(&sys_unsigned, None));
    std::fs::write(managed.join("sys.dpx"), &sys_signed).unwrap();

    {
        let rt = runtime(dir.path());
        rt.install(&install::inspect_bytes(v1_bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
        rt.install(&install::inspect_bytes(v2_unsigned, &[], &PolicyState::Absent).unwrap(), false).unwrap();
        rt.set_enabled("acme.pol", false).unwrap();
        rt.install(&install::inspect_bytes(s1_signed, &[], &PolicyState::Absent).unwrap(), false).unwrap();
        rt.set_enabled("acme.sig", false).unwrap();
    }

    // Policy blocks acme.pol v1 by hash and blocks acme.pol overall on enable; trusts kp for system ext.
    let policy_json = format!(r#"{{"blocked":["{v1_hash}"],"trusted_keys":["{key_hex}"]}}"#);
    let rt = start(dir.path(), |o| {
        o.policy = Some(crate::policy::parse(policy_json.as_bytes()));
        o.system_dir = Some(managed.clone());
    });
    assert!(matches!(rt.rollback("acme.pol"), Err(ExtError::Policy(_))));
    let sys_view = rt.views().into_iter().find(|v| v.id == "acme.sys").unwrap();
    assert_eq!(sys_view.signer, Some(crate::trust::fingerprint(&key_hex)));
    assert!(sys_view.trusted);

    let blocked_id = start(dir.path(), |o| {
        o.policy = Some(crate::policy::parse(br#"{"blocked":["acme.pol"]}"#));
    });
    assert!(matches!(blocked_id.set_enabled("acme.pol", true), Err(ExtError::Policy(_))));

    // require_signature blocks enabling both unsigned and untrusted-key extensions.
    let require_sig = start(dir.path(), |o| {
        o.policy = Some(crate::policy::parse(br#"{"require_signature":true}"#));
    });
    assert!(matches!(require_sig.set_enabled("acme.pol", true), Err(ExtError::Policy(_))));
    assert!(matches!(require_sig.set_enabled("acme.sig", true), Err(ExtError::Policy(_))));
}

#[test]
fn rollback_in_safe_mode_never_activates_extensions() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    {
        let rt = runtime(dir.path());
        install_script(&rt, "acme.safe", "1.0.0", &Script::new());
        install_script(&rt, "acme.safe", "2.0.0", &Script::new());
    }
    let safe = start(dir.path(), |o| o.safe_mode = true);
    assert_eq!(safe.rollback("acme.safe").unwrap(), "1.0.0");
    assert!(safe.commands().is_empty());
    assert!(!safe.catalog()[0].enabled);
}

#[test]
fn clean_startup_does_not_write_state_file() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let state_file = dir.path().join(crate::state::STATE_FILE);
    assert!(!state_file.exists());
    let _rt = runtime(dir.path());
    assert!(!state_file.exists(), "clean startup must not write state.json when nothing recovered");
}

#[test]
fn trust_and_revoke_publisher_key_persist_and_respect_policy() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([7; 32]));
    let key_hex = crate::trust::hex(kp.pk.as_ref());
    let raw = package_of("acme.key", "1.0.0", &Script::new());
    let signed = package::append_signature(&raw, &kp.pk, &kp.sk.sign(&raw, None));

    {
        let rt = runtime(dir.path());
        rt.install(&install::inspect_bytes(signed, &[], &PolicyState::Absent).unwrap(), false).unwrap();
        let v = rt.view("acme.key").unwrap();
        assert!(!v.trusted && !v.policy_trusted && v.signer.is_some());

        rt.trust_publisher_key("acme.key").unwrap();
        assert!(rt.view("acme.key").unwrap().trusted);
    }

    {
        let rt = runtime(dir.path());
        assert!(rt.view("acme.key").unwrap().trusted);
        rt.revoke_publisher_key("acme.key").unwrap();
        assert!(!rt.view("acme.key").unwrap().trusted);
    }

    let policy_json = format!(r#"{{"trusted_keys":["{key_hex}"]}}"#);
    let policy_rt = start(dir.path(), |o| o.policy = Some(crate::policy::parse(policy_json.as_bytes())));
    let v = policy_rt.view("acme.key").unwrap();
    assert!(v.trusted && v.policy_trusted);
    assert!(matches!(policy_rt.revoke_publisher_key("acme.key"), Err(ExtError::Policy(_))));
}
