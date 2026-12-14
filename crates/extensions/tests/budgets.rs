//! Extension-system budgets (docs/extensions/roadmap.md, docs/PERF.md). Memory checks run every time; wall-clock
//! guards are `#[ignore]` with ≥ 10× margins (`cargo test --release -- --ignored`). This binary contains only
//! measured tests (perfkit's heap counters are process-wide).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use extensions::{CommandResult, PolicyState, Runtime, StartOptions};
use perfkit::{measure, serial};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};
use std::{path::Path, time::Instant};

const INSTALLED: usize = 32;

/// A module with `functions` extra functions, so validation and activation have real code to chew on.
fn script(functions: usize) -> Script {
    let mut extra = String::new();
    for i in 0..functions {
        extra.push_str(&format!(
            "(func $f{i} (param i32) (result i32) (i32.add (i32.mul (local.get 0) (i32.const {i})) (i32.const 7)))\n"
        ));
    }
    Script::new().reply(testkit::KIND_COMMAND, Reply::ok("")).import(&extra)
}

fn install_many(root: &Path, count: usize, script: &Script) {
    let rt = Runtime::start(StartOptions { root: Some(root.to_owned()), ..StartOptions::default() });
    for i in 0..count {
        let bytes =
            package::build(&script.wasm(), testkit::manifest(&format!("bench.e{i}"), "1.0.0").as_bytes()).unwrap();
        rt.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    }
}

fn start(root: &Path) -> Runtime {
    Runtime::start(StartOptions { root: Some(root.to_owned()), ..StartOptions::default() })
}

#[test]
fn installed_but_unused_extensions_cost_little_memory() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    install_many(dir.path(), INSTALLED, &script(10));
    let (rt, stats) = measure(|| start(dir.path()));
    let per_extension = stats.retained / INSTALLED;
    println!(
        "{INSTALLED} installed, none loaded: {} KiB retained, {} KiB each",
        stats.retained / 1024,
        per_extension / 1024
    );
    assert!(per_extension <= 50 * 1024, "{per_extension} bytes per inactive extension (budget 50 KiB)");
    assert!(rt.views().iter().all(|v| !v.status.as_ref().unwrap().loaded), "start-up loads nothing");
}

#[test]
fn unloading_an_idle_extension_returns_its_memory() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    install_many(dir.path(), 1, &script(2000));
    let rt = start(dir.path());
    let handle = rt.commands()[0].handle;
    let (_, load) = measure(|| assert_eq!(rt.run_command(handle, "x"), CommandResult::Nothing));
    assert_eq!(rt.unload_idle(std::time::Duration::ZERO), 1);
    // A full load-and-unload cycle must leave (almost) nothing behind.
    let (_, cycle) = measure(|| {
        assert_eq!(rt.run_command(handle, "x"), CommandResult::Nothing);
        assert_eq!(rt.unload_idle(std::time::Duration::ZERO), 1);
    });
    let (loaded, left) = (load.retained, cycle.retained);
    println!(
        "loaded instance: {} KiB (peak {} KiB); after unload: {} KiB",
        loaded / 1024,
        load.peak_extra / 1024,
        left / 1024
    );
    assert!(loaded > 64 * 1024, "the instance itself is measurable ({loaded} bytes)");
    assert!(left <= loaded / 10 + 16 * 1024, "unload kept {left} of {loaded} bytes");
    assert_eq!(rt.run_command(handle, "x"), CommandResult::Nothing, "reloads on demand");
}

#[test]
#[ignore = "timing guard: cargo test --release -- --ignored"]
fn start_activation_and_call_overhead_stay_within_budget() {
    let dir = tempfile::tempdir().unwrap();
    install_many(dir.path(), INSTALLED, &script(2000));
    let t = Instant::now();
    let rt = start(dir.path());
    let startup = t.elapsed();
    let handle = rt.commands()[0].handle;
    let t = Instant::now();
    assert_eq!(rt.run_command(handle, "x"), CommandResult::Nothing);
    let activation = t.elapsed();
    let calls = 1000;
    let t = Instant::now();
    for _ in 0..calls {
        assert_eq!(rt.run_command(handle, "x"), CommandResult::Nothing);
    }
    let per_call = t.elapsed() / calls;
    let size = package::build(&script(2000).wasm(), b"{}").unwrap().len();
    println!("start with {INSTALLED} installed: {startup:?}; first use of a {} KiB module: {activation:?}; call: {per_call:?}", size / 1024);
    assert!(startup.as_millis() <= 50, "start-up {startup:?} (budget 5 ms, guard 50 ms)");
    assert!(activation.as_millis() <= 500, "activation {activation:?} (budget 50 ms, guard 500 ms)");
    assert!(per_call.as_micros() <= 10_000, "call {per_call:?} (budget 1 ms, guard 10 ms)");
}

#[test]
#[ignore = "timing guard: cargo test --release -- --ignored"]
fn provider_calls_are_cheap_enough_to_run_while_typing_pauses() {
    let manifest = r#"{"schema":1,"id":"bench.prov","version":"1.0.0","name":"P","api":1,"permissions":["document:read"],"contributes":{"providers":[
        {"id":"count","kind":"status","title":"C"},{"id":"words","kind":"completion","title":"W"}]}}"#;
    let s = script(10)
        .reply(testkit::KIND_STATUS, Reply::ok(r#"{"text":"9 words"}"#))
        .reply(testkit::KIND_COMPLETE, Reply::ok(r#"{"items":[{"label":"print"}]}"#));
    let dir = tempfile::tempdir().unwrap();
    let rt = start(dir.path());
    let bytes = package::build(&s.wasm(), manifest.as_bytes()).unwrap();
    rt.install(&extensions::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    let handle = |id: &str| rt.providers().iter().find(|p| p.id == id).unwrap().handle;
    let doc = "word ".repeat(50_000); // 250 KB: the most a status or outline provider is sent
    let (status, complete) = (handle("count"), handle("words"));
    rt.call_provider(status, "", &doc).unwrap(); // warm
    let t = Instant::now();
    for _ in 0..50 {
        rt.call_provider(status, "", &doc).unwrap();
    }
    let status_call = t.elapsed() / 50;
    let t = Instant::now();
    for _ in 0..1000 {
        rt.call_provider(complete, "pri", "  pri").unwrap();
    }
    let complete_call = t.elapsed() / 1000;
    println!("status over 250 KB: {status_call:?}; completion: {complete_call:?}");
    assert!(status_call.as_millis() <= 100, "status {status_call:?} (guard 100 ms)");
    assert!(complete_call.as_micros() <= 5_000, "completion {complete_call:?} (guard 5 ms)");
}

#[test]
fn a_soak_of_calls_and_unload_cycles_does_not_grow_memory() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    install_many(dir.path(), 1, &script(200));
    let rt = start(dir.path());
    let handle = rt.commands()[0].handle;
    for _ in 0..50 {
        // warm up: allocator pools, caches
        assert_eq!(rt.run_command(handle, "x"), CommandResult::Nothing);
    }
    rt.unload_idle(std::time::Duration::ZERO);
    let (_, soak) = measure(|| {
        for i in 0..10_000 {
            assert_eq!(rt.run_command(handle, "payload"), CommandResult::Nothing);
            if i % 50 == 49 {
                assert_eq!(rt.unload_idle(std::time::Duration::ZERO), 1);
            }
        }
    });
    println!("10 000 calls, 200 unload cycles: {} KiB retained", soak.retained / 1024);
    assert!(soak.retained <= 256 * 1024, "{} bytes kept after 10 000 calls and 200 reloads", soak.retained);
    let status = rt.views()[0].status.clone().unwrap();
    assert!(status.failure.is_none() && status.loads >= 200);
}
