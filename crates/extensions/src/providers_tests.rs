use super::*;
use crate::{policy::PolicyState, StartOptions};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};

const MANIFEST: &str = r#"{"schema":1,"id":"acme.prov","version":"1.0.0","name":"Prov","api":1,"permissions":["document:read"],"contributes":{"providers":[
 {"id":"words","kind":"completion","title":"Words","extensions":["md"]},
 {"id":"dict","kind":"spelling","title":"Dict"},
 {"id":"count","kind":"status","title":"Count"},
 {"id":"toc","kind":"outline","title":"TOC"}]}}"#;

fn runtime(script: &Script) -> (tempfile::TempDir, Runtime) {
    let dir = tempfile::tempdir().unwrap();
    let rt = Runtime::start(StartOptions { root: Some(dir.path().to_owned()), ..StartOptions::default() });
    let bytes = package::build(&script.wasm(), MANIFEST.as_bytes()).unwrap();
    rt.install(&crate::inspect_bytes(bytes, &[], &PolicyState::Absent).unwrap(), false).unwrap();
    (dir, rt)
}

fn handle(rt: &Runtime, id: &str) -> u32 {
    rt.providers().iter().find(|p| p.id == id).unwrap().handle
}

fn script() -> Script {
    Script::new()
        .reply(testkit::KIND_COMPLETE, Reply::ok(r#"{"items":[{"label":"println","detail":"macro"}]}"#))
        .reply(testkit::KIND_SPELL, Reply::ok(r#"{"misspelled":[{"word":"teh","suggestions":["the"]}]}"#))
        .reply(testkit::KIND_STATUS, Reply::ok(r#"{"text":"3 words"}"#))
        .reply(testkit::KIND_OUTLINE, Reply::ok(r#"{"items":[{"line":2,"level":1,"title":"Intro"}]}"#))
}

#[test]
fn every_provider_kind_answers_and_is_traced() {
    let _serial = perfkit::serial();
    let (_dir, rt) = runtime(&script());
    assert_eq!(rt.providers().len(), 4);
    assert!(
        rt.providers()[0].applies_to(Some("MD"))
            && !rt.providers()[0].applies_to(Some("rs"))
            && rt.providers()[1].applies_to(None)
    );
    let ProviderAnswer::Completions(c) = rt.call_provider(handle(&rt, "words"), "pri", "  pri").unwrap() else {
        panic!()
    };
    assert_eq!((c[0].label.as_str(), c[0].detail.as_deref()), ("println", Some("macro")));
    let ProviderAnswer::Spelling(s) = rt.call_provider(handle(&rt, "dict"), "", "teh\ncat").unwrap() else { panic!() };
    assert_eq!(s[0].suggestions, ["the"]);
    assert_eq!(
        rt.call_provider(handle(&rt, "count"), "", "a b c").unwrap(),
        ProviderAnswer::Status(Some(plugin_host::abi::StatusResponse {
            text: "3 words".into(),
            tooltip: None,
            tone: plugin_host::abi::StatusTone::Normal,
            command: None,
        }))
    );
    let ProviderAnswer::Outline(o) = rt.call_provider(handle(&rt, "toc"), "", "x\n# Intro").unwrap() else { panic!() };
    assert_eq!((o[0].line, o[0].title.as_str()), (2, "Intro"));
    assert!(rt.log("acme.prov").iter().any(|l| l.text.starts_with("complete words:")));
    assert!(rt.call_provider(424_242, "", "").unwrap_err().contains("no longer available"));
}

#[test]
fn malformed_answers_disable_but_reported_errors_do_not() {
    let _serial = perfkit::serial();
    let (_dir, rt) = runtime(&script().reply(testkit::KIND_STATUS, Reply::error(r#"{"message":"no data"}"#)));
    assert!(rt.call_provider(handle(&rt, "count"), "", "x").unwrap_err().contains("no data"));
    assert!(rt.views()[0].status.as_ref().unwrap().failure.is_none());
    let (_dir, rt) =
        runtime(&script().reply(testkit::KIND_OUTLINE, Reply::ok(r#"{"items":[{"line":0,"title":"x"}]}"#)));
    assert!(rt.call_provider(handle(&rt, "toc"), "", "x").is_err());
    assert!(rt.views()[0].status.as_ref().unwrap().failure.is_some(), "a malformed answer disables like a trap");
}

#[test]
fn the_rolling_budget_refuses_without_disabling_and_recovers() {
    let _serial = perfkit::serial();
    let (_dir, rt) = runtime(&script());
    let h = handle(&rt, "count");
    let budget = rt.inner().entries[0].budget.clone().unwrap();
    lock(&budget).used = BUDGET_FUEL;
    let err = rt.call_provider(h, "", "x").unwrap_err();
    assert!(err.contains("over its CPU budget"), "{err}");
    assert!(rt.views()[0].status.as_ref().is_none_or(|s| s.failure.is_none()));
    lock(&budget).start = Instant::now() - BUDGET_WINDOW;
    assert!(rt.call_provider(h, "", "x").is_ok(), "a new window starts with a clean budget");
    assert!(lock(&budget).used < BUDGET_FUEL);
}

#[test]
fn concurrent_provider_calls_cannot_admit_past_the_shared_budget() {
    let _serial = perfkit::serial();
    let script = script().extra(concat!(
        "(local.set $i (i32.const 0)) (block $done (loop $budget\n",
        "(br_if $done (i32.ge_u (local.get $i) (i32.const 100000))) ",
        "(local.set $i (i32.add (local.get $i) (i32.const 1))) (br $budget)))",
    ));
    let (_dir, rt) = runtime(&script);
    let h = handle(&rt, "count");
    let budget = rt.inner().entries[0].budget.clone().unwrap();
    lock(&budget).used = BUDGET_FUEL - 1_000;
    let mut workers = Vec::new();
    for _ in 0..8 {
        let worker_rt = rt.clone();
        workers.push(std::thread::spawn(move || worker_rt.call_provider(h, "", "x")));
    }
    let results: Vec<_> = workers.into_iter().map(|worker| worker.join().unwrap()).collect();
    let successes = results.iter().filter(|result| result.is_ok()).count();
    let refusals = results
        .iter()
        .filter(|result| result.as_ref().is_err_and(|error| error.contains("over its CPU budget")))
        .count();
    assert_eq!(successes, 1, "exactly one call may pass the shared budget: {results:?}");
    assert_eq!(refusals, 7, "all later calls must be refused by the shared budget: {results:?}");
    assert!(lock(&budget).used > BUDGET_FUEL);
}

#[test]
fn handles_survive_re_registration_and_vanish_on_uninstall() {
    let _serial = perfkit::serial();
    let (_dir, rt) = runtime(&script());
    let before = handle(&rt, "toc");
    rt.set_enabled("acme.prov", false).unwrap();
    assert!(rt.providers().is_empty());
    assert!(rt.call_provider(before, "", "x").unwrap_err().contains("no longer available"));
    rt.set_enabled("acme.prov", true).unwrap();
    assert!(handle(&rt, "toc") > before, "re-enabled providers get fresh handles");
    rt.uninstall("acme.prov").unwrap();
    assert!(rt.providers().is_empty());
}
