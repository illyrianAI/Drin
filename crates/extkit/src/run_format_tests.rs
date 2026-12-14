//! Exercise format selection through the actual ABI, including CLI flags.
use super::*;
use plugin_host::testkit::{self, Reply, Script};

#[test]
fn contribution_ids_reach_the_guest_and_cli_selection_is_unambiguous() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("formats.dpx");
    let script = Script::new().reply(testkit::KIND_FORMAT, Reply::echo("")).extra(
        "(if (i32.eq (local.get $kind) (i32.const 3)) (then \
         (local.set $pptr (i32.add (local.get $ptr) (i32.const 8))) \
         (local.set $plen (local.get $mlen))))",
    );
    let mut manifest: Value = serde_json::from_str(&testkit::manifest("acme.formats", "1.0.0")).unwrap();
    let first = manifest["contributes"]["formats"][0]["id"].as_str().unwrap().to_owned();
    let save = |manifest: &Value| {
        std::fs::write(&pkg, package::build(&script.wasm(), manifest.to_string().as_bytes()).unwrap()).unwrap();
    };
    save(&manifest);
    let mut loaded = load(&pkg, &Map::new()).unwrap();
    let result = call(&mut loaded, Kind::Format, None, "input").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&result).unwrap()["format"], first);
    assert!(matches!(call(&mut loaded, Kind::Format, Some("acme.formats"), "input"), Err(Failure::Usage(_))));
    assert!(matches!(call(&mut loaded, Kind::Minify, Some(&first), "input"), Err(Failure::Usage(_))));
    let second = serde_json::json!({"id":"second", "name":"Second", "extensions":["second"], "format":true});
    manifest["contributes"]["formats"].as_array_mut().unwrap().push(second);
    save(&manifest);
    let mut loaded = load(&pkg, &Map::new()).unwrap();
    assert!(matches!(call(&mut loaded, Kind::Format, None, "input"), Err(Failure::Usage(_))));
    let result = call(&mut loaded, Kind::Format, Some("second"), "input").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&result).unwrap()["format"], "second");
    let input = dir.path().join("input.txt");
    std::fs::write(&input, "input").unwrap();
    for tail in [
        vec!["format", "second", input.to_str().unwrap()],
        vec!["format", input.to_str().unwrap(), "--format", "second"],
    ] {
        let mut args = vec![pkg.to_str().unwrap().to_owned()];
        args.extend(tail.into_iter().map(str::to_owned));
        assert!(run_command(args).is_ok());
    }
}
