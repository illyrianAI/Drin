use super::*;
use crate::{install, CommandResult};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};
use std::time::Duration;

pub(crate) fn package_of(id: &str, version: &str, script: &Script) -> Vec<u8> {
    package::build(&script.wasm(), testkit::manifest(id, version).as_bytes()).unwrap()
}

pub(crate) fn runtime(root: &std::path::Path) -> Runtime {
    Runtime::start(StartOptions { root: Some(root.to_owned()), ..StartOptions::default() })
}

pub(crate) fn install_script(rt: &Runtime, id: &str, version: &str, script: &Script) -> String {
    let info = install::inspect_bytes(package_of(id, version, script), &[], &PolicyState::Absent).unwrap();
    rt.install(&info, false).unwrap()
}

fn handle(rt: &Runtime, ext: &str) -> u32 {
    rt.commands().iter().find(|c| c.extension == ext).unwrap().handle
}

#[test]
fn revocation_at_guest_return_discards_both_codec_outputs() {
    use plugin_host::{ExtensionSlot, Grants, Limits, MemoryServices, Plugin, PluginError};
    use std::sync::{OnceLock, Weak};
    struct Loader(Vec<u8>);
    impl plugin_host::Loader for Loader {
        fn load(&self) -> Result<Plugin, PluginError> {
            Plugin::load(
                &self.0,
                Limits::default(),
                Grants::read_write(),
                Box::new(MemoryServices::default()),
                "acme.codec",
                "Codec",
            )
        }
    }

    // The slot lets running calls finish. Revoke between guest return and publication,
    // without depending on thread timing.
    #[derive(Default)]
    struct RevokeOnReturn(OnceLock<Weak<ExtensionSlot>>);
    impl plugin_host::CallObserver for RevokeOnReturn {
        fn begin(&self) {}
        fn end(&self) {
            self.0.get().unwrap().upgrade().unwrap().revoke();
        }
    }
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let manifest = testkit::manifest("acme.codec", "1.0.0").replace(
        r#""commands":["#,
        r#""codecs":[{"id":"binpack","name":"BinPack","extensions":["bpk"],"decode":true,"encode":true}],"commands":["#,
    );
    let script = Script::new()
        .reply(testkit::KIND_DECODE, Reply::text(r#"{"lossy":false}"#, "# Decoded\n"))
        .reply(testkit::KIND_ENCODE, Reply::bytes("{}", vec![1, 2]));
    let bytes = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    let info = install::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap();
    rt.install(&info, false).unwrap();
    let handle = rt.codecs()[0].handle;
    for encode in [false, true] {
        let observer = Arc::new(RevokeOnReturn::default());
        let slot = ExtensionSlot::observed("acme.codec", Box::new(Loader(script.wasm())), observer.clone());
        observer.0.set(Arc::downgrade(&slot)).unwrap();
        rt.inner().entries.iter_mut().find(|e| e.id == "acme.codec").unwrap().slot = Some(slot.clone());
        let error = if encode {
            rt.encode_document(handle, None, "text", None).unwrap_err()
        } else {
            rt.decode_document(handle, None, b"data", None).unwrap_err()
        };
        assert!(error.contains("disabled or replaced"), "{error}");
        assert_eq!(slot.status().calls, 1);
        assert!(slot.status().failure.is_none());
    }
}

#[test]
fn installed_commands_run_and_are_traced() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    assert!(rt.commands().is_empty() && rt.views().is_empty() && rt.disabled_reason().is_none());
    assert!(rt.tick().is_none(), "nothing loaded, nothing to schedule");
    let msg = install_script(
        &rt,
        "acme.upper",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#)),
    );
    assert_eq!(msg, "Installed Test acme.upper 1.0.0");
    let commands = rt.commands();
    assert_eq!((commands.len(), commands[0].title.as_str(), commands[0].id.as_str()), (1, "Test Command", "cmd"));
    let generation = rt.generation();
    assert_eq!(rt.run_command(commands[0].handle, "abc"), CommandResult::Replace("ABC".into()));
    let log = rt.log("acme.upper");
    assert!(
        log.iter().any(|l| l.kind == LineKind::Call && l.text.starts_with("command cmd: 23 B in -> 31 B out")),
        "{log:?}"
    );
    let view = &rt.views()[0];
    assert_eq!((view.origin, view.enabled, view.signer.clone()), (Origin::Installed, true, None));
    let status = view.status.as_ref().unwrap();
    assert_eq!((status.loads, status.calls), (1, 1), "activation happens inside the load");
    assert_eq!(rt.tick(), Some(Duration::from_secs(60)), "a loaded instance is checked for idleness");
    assert_eq!(rt.generation(), generation, "a successful command changes nothing the panel caches");
    assert_eq!(rt.run_command(9999, "x"), CommandResult::Failed("this command is no longer available".into()));
    let stale = commands[0].handle;
    rt.set_enabled("acme.upper", false).unwrap();
    assert_eq!(rt.run_command(stale, "abc"), CommandResult::Failed("this command is no longer available".into()));
}

#[test]
fn messages_reports_and_failures_surface_with_the_extension_name() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(
        &rt,
        "acme.msg",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"hi"}"#)),
    );
    assert_eq!(rt.run_command(handle(&rt, "acme.msg"), "x"), CommandResult::Message("Test acme.msg: hi".into()));
    install_script(
        &rt,
        "acme.err",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::error(r#"{"message":"bad input"}"#)),
    );
    assert_eq!(rt.run_command(handle(&rt, "acme.err"), "x"), CommandResult::Failed("Test acme.err: bad input".into()));
    assert!(rt.views().iter().all(|v| v.status.as_ref().unwrap().failure.is_none()), "reported errors do not disable");
    install_script(
        &rt,
        "acme.trap",
        "1.0.0",
        &Script::new().extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (unreachable)))"),
    );
    let h = handle(&rt, "acme.trap");
    assert!(matches!(rt.run_command(h, "x"), CommandResult::Failed(m) if m.contains("trapped")));
    let failed = rt.views().into_iter().find(|v| v.id == "acme.trap").unwrap();
    assert!(failed.status.unwrap().failure.is_some());
    assert!(matches!(rt.run_command(h, "x"), CommandResult::Failed(m) if m.contains("disabled")));
    rt.reenable("acme.trap");
    assert!(rt.views().into_iter().find(|v| v.id == "acme.trap").unwrap().status.unwrap().failure.is_none());
    install_script(
        &rt,
        "acme.junk",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"explode"}"#)),
    );
    assert!(matches!(rt.run_command(handle(&rt, "acme.junk"), "x"), CommandResult::Failed(_)));
    let junk = rt.views().into_iter().find(|v| v.id == "acme.junk").unwrap();
    assert!(junk.status.unwrap().failure.is_some(), "a malformed response disables like a trap");
}

#[test]
fn formats_register_while_installed_and_disappear_on_uninstall() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(&rt, "acme.fmtreg", "1.0.0", &Script::new().reply(testkit::KIND_FORMAT, Reply::upper("")));
    let format = formats_core::registry::by_id("fmt-fmtreg").unwrap();
    assert!(format.is_sandboxed() && format.matches_extension("fmtfmtreg"));
    let handle_before = rt.commands()[0].handle;
    install_script(&rt, "acme.fmtreg", "1.1.0", &Script::new().reply(testkit::KIND_FORMAT, Reply::echo("")));
    assert!(!format.is_available(), "the old version's format was revoked by the update");
    assert_eq!(rt.commands()[0].handle, handle_before, "command handles survive updates");
    let updated = formats_core::registry::by_id("fmt-fmtreg").unwrap();
    assert!(updated.is_available());
    rt.uninstall("acme.fmtreg").unwrap();
    assert!(formats_core::registry::by_id("fmt-fmtreg").is_none() && !updated.is_available());
    assert!(rt.commands().is_empty());
    assert!(rt.log("acme.fmtreg").iter().any(|l| l.text == "stopped"), "the log outlives the registration");
}

#[test]
fn dropping_the_runtime_unregisters_everything() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(&rt, "acme.dropme", "1.0.0", &Script::new());
    let format = formats_core::registry::by_id("fmt-dropme").unwrap();
    drop(rt);
    assert!(formats_core::registry::by_id("fmt-dropme").is_none() && !format.is_available());
}

#[test]
fn disabled_ext_for_file_ext_matches_only_disabled_unblocked_extensions() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(&rt, "acme.suggest", "1.0.0", &Script::new());
    assert!(rt.disabled_ext_for_file_ext("fmtsuggest").is_none(), "enabled extension should not be suggested");
    rt.set_enabled("acme.suggest", false).unwrap();
    assert_eq!(
        rt.disabled_ext_for_file_ext("FMTSUGGEST"),
        Some(("acme.suggest".into(), "Test acme.suggest".into())),
        "disabled extension matches case-insensitively"
    );
    assert!(rt.disabled_ext_for_file_ext("other").is_none());
    rt.uninstall("acme.suggest").unwrap();
    assert!(rt.disabled_ext_for_file_ext("fmtsuggest").is_none());
}

#[test]
fn idle_unload_changes_views_without_invalidating_results_or_reloading() {
    let _serial = perfkit::serial();
    let directory = tempfile::tempdir().unwrap();
    let rt = runtime(directory.path());
    let initial = rt.result_generation();
    install_script(
        &rt,
        "acme.idle-result",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#)),
    );
    assert_ne!(rt.result_generation(), initial);
    let command = handle(&rt, "acme.idle-result");
    assert_eq!(rt.run_command(command, "text"), CommandResult::Nothing);
    let view_generation = rt.generation();
    let result_generation = rt.result_generation();
    assert_eq!(rt.unload_idle(Duration::ZERO), 1);
    assert_ne!(rt.generation(), view_generation);
    assert_eq!(rt.result_generation(), result_generation);
    assert!(rt.tick().is_none(), "an unloaded unchanged extension must stay idle");
    rt.set_enabled("acme.idle-result", false).unwrap();
    assert_ne!(rt.result_generation(), result_generation);
}

#[test]
fn log_version_and_log_tail_track_appends_and_clears() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let v0 = rt.log_version();
    install_script(
        &rt,
        "acme.logs",
        "1.0.0",
        &Script::new().reply(testkit::KIND_COMMAND, Reply::ok(r#"{"action":"none"}"#)),
    );
    let h = handle(&rt, "acme.logs");
    assert_eq!(rt.run_command(h, "a"), CommandResult::Nothing);
    let v1 = rt.log_version();
    assert!(v1 > v0);
    assert_eq!(rt.run_command(h, "b"), CommandResult::Nothing);
    let v2 = rt.log_version();
    assert!(v2 > v1);
    let all = rt.log("acme.logs");
    let mut visited = vec![];
    rt.visit_log("acme.logs", |line| visited.push(line.clone()));
    assert_eq!(visited, all);
    assert!(all.len() >= 2);
    assert_eq!(rt.log_tail("acme.logs", 2), all[all.len() - 2..]);
    assert!(rt.log_tail("acme.logs", 0).is_empty());
    rt.clear_log(Some("acme.logs"));
    let v3 = rt.log_version();
    assert!(v3 > v2);
    assert!(rt.log_tail("acme.logs", 10).is_empty());
    rt.clear_log(None);
    assert!(rt.log_version() > v3);
}

#[test]
fn fast_status_name_view_and_provider_queries_match_full_views() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    assert!(!rt.has_failure());
    assert!(!rt.has_provider(crate::manifest::ProviderKind::Spelling));
    assert!(rt.view("acme.missing").is_none());
    assert!(rt.display_name("acme.missing").is_none());

    install_script(
        &rt,
        "acme.trap2",
        "1.0.0",
        &Script::new().extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (unreachable)))"),
    );
    assert_eq!(rt.display_name("acme.trap2").as_deref(), Some("Test acme.trap2"));
    assert_eq!(rt.view("acme.trap2").unwrap().name, "Test acme.trap2");
    assert!(!rt.has_failure());

    let h = handle(&rt, "acme.trap2");
    assert!(matches!(rt.run_command(h, "x"), CommandResult::Failed(_)));
    assert!(rt.has_failure());
    rt.reenable("acme.trap2");
    assert!(!rt.has_failure());

    rt.set_enabled("acme.trap2", false).unwrap();
    assert_eq!(rt.display_name("acme.trap2").as_deref(), Some("Test acme.trap2"));
    assert!(!rt.view("acme.trap2").unwrap().enabled);
}

#[test]
fn catalog_tracks_activation_unload_and_disabled_uninstall_without_serving_stale_grants() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let id = "acme.catalog";
    install_script(&rt, id, "1.0.0", &Script::new().reply(testkit::KIND_COMMAND, Reply::ok("")));
    let first = rt.catalog();
    assert!(Arc::ptr_eq(&first, &rt.catalog()));
    assert!(first[0].commands.is_empty() && first[0].internet.is_none());
    assert!(!rt.view(id).unwrap().commands.is_empty());
    assert!(!first[0].status.as_ref().unwrap().loaded);
    let cancel = std::sync::atomic::AtomicBool::new(true);
    assert!(matches!(rt.run_command_chunks(handle(&rt, id), 3, ["abc"], Some(&cancel)), CommandResult::Message(_)));
    assert_eq!(rt.view(id).unwrap().status.unwrap().loads, 0);
    assert_eq!(rt.run_command(handle(&rt, id), "abc"), CommandResult::Nothing);
    let loaded = rt.catalog();
    assert!(loaded[0].status.as_ref().unwrap().loaded);
    assert!(Arc::ptr_eq(&loaded, &rt.catalog()));
    assert_eq!(rt.tick(), Some(Duration::from_secs(60)));
    let deadline = rt.inner().next_idle_check;
    assert!(rt.tick().unwrap() <= Duration::from_secs(60));
    assert_eq!(rt.inner().next_idle_check, deadline);
    assert_eq!(rt.unload_all_idle(), 1);
    assert_eq!(rt.tick(), None);
    assert!(!rt.catalog()[0].status.as_ref().unwrap().loaded);
    rt.set_enabled(id, false).unwrap();
    assert!(!rt.catalog()[0].enabled);
    rt.uninstall(id).unwrap();
    assert!(rt.log(id).iter().any(|line| line.text == "stopped"));
    assert!(rt.catalog().is_empty());
}

#[test]
fn pressure_eviction_releases_all_idle_guests_and_budget_observations() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    let bytes = || {
        rt.views()
            .into_iter()
            .filter_map(|v| v.status)
            .filter(|s| s.loaded)
            .filter_map(|s| s.last)
            .map(|s| s.memory_bytes)
            .sum::<usize>()
    };
    for (index, id) in ["acme.a", "acme.b"].into_iter().enumerate() {
        install_script(&rt, id, "1.0.0", &Script::new().reply(testkit::KIND_COMMAND, Reply::ok("")));
        assert_eq!(rt.run_command(handle(&rt, id), "a"), CommandResult::Nothing);
        assert!(bytes() >= (index + 1) * 65536);
    }
    assert!(rt.tick().is_some());
    assert_eq!(rt.unload_all_idle(), 2);
    assert_eq!(bytes(), 0);
    assert!(rt.tick().is_none());
}

#[test]
fn uninstall_churn_keeps_disabled_logs_and_bounds_old_diagnostics() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let rt = runtime(dir.path());
    install_script(&rt, "acme.kept", "1.0.0", &Script::new());
    rt.set_enabled("acme.kept", false).unwrap();
    for i in 0..18 {
        let id = format!("acme.removed{i}");
        install_script(&rt, &id, "1.0.0", &Script::new());
        rt.uninstall(&id).unwrap();
    }
    assert!(!rt.log("acme.kept").is_empty());
    assert!(rt.log("acme.removed0").is_empty());
    assert!(rt.log("acme.removed17").iter().any(|line| line.text == "stopped"));
    assert_eq!(rt.inner().parked_logs.len(), 17);
}
