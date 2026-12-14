//! Behaviour of the WASM ABI v1 sandbox against hostile WebAssembly modules: memory bombs, infinite start/call
//! loops, table growth caps, forbidden imports, text-format rejection, and meta-bomb rejection.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

#[path = "../src/testkit.rs"]
#[allow(dead_code)]
mod testkit;

use plugin_host::{
    abi::{self, Kind},
    Grants, Limits, MemoryServices, Plugin, PluginError,
};
use testkit::{Reply, Script, KIND_COMMAND};

fn small_limits() -> Limits {
    Limits { fuel: 1_000_000, memory_bytes: 4 * 65536, max_input: 4096, max_output: 4096, ..Limits::default() }
}

fn load_small(wasm: &[u8]) -> Result<Plugin, PluginError> {
    Plugin::load(wasm, small_limits(), Grants::read_write(), Box::new(MemoryServices::default()), "e.vil", "Evil")
}

#[test]
fn a_module_with_unknown_import_is_refused() {
    let src = r#"(module
      (import "env" "read_file" (func (param i32) (result i32)))
      (memory (export "memory") 1)
      (func (export "rp_abi") (result i32) (i32.const 1))
      (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "rp_call") (param i32 i32) (result i64) (i64.const 0)))"#;
    let err = load_small(&wat::parse_str(src).unwrap()).err().unwrap();
    assert_eq!(err, PluginError::ForbiddenImport("env.read_file".into()));
}

#[test]
fn an_infinite_loop_is_stopped_by_fuel_and_disables_the_extension() {
    let script = Script::new()
        .reply(KIND_COMMAND, Reply::ok(""))
        .extra("(if (i32.eq (local.get $kind) (i32.const 2)) (then (loop $l (br $l))))");
    let mut p = load_small(&script.wasm()).unwrap();
    let start = std::time::Instant::now();
    assert!(matches!(p.request(Kind::Command, &abi::command_meta("cmd"), "x"), Err(PluginError::Trap(_))));
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    assert!(p.is_disabled());
    assert_eq!(p.request(Kind::Command, &abi::command_meta("cmd"), "x"), Err(PluginError::Disabled));
}

#[test]
fn a_memory_bomb_cannot_grow_past_the_limit() {
    let script = Script::new()
        .reply(KIND_COMMAND, Reply::ok(r#"{"action":"message","message":"refused"}"#))
        .extra("(if (i32.ne (memory.grow (i32.const 1000)) (i32.const -1)) (then (unreachable)))");
    let mut p = load_small(&script.wasm()).unwrap();
    let r = p.request(Kind::Command, &abi::command_meta("cmd"), "x").unwrap();
    assert_eq!(abi::decode_command(r).unwrap(), abi::CommandOutcome::Message("refused".into()));
}

#[test]
fn a_start_function_that_loops_forever_cannot_hang_loading() {
    let src = r#"(module
      (memory (export "memory") 1)
      (func $s (loop $l (br $l)))
      (start $s)
      (func (export "rp_abi") (result i32) (i32.const 1))
      (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "rp_call") (param i32 i32) (result i64) (i64.const 0)))"#;
    assert!(matches!(load_small(&wat::parse_str(src).unwrap()), Err(PluginError::Trap(_))));
}

#[test]
fn only_compiled_binaries_are_accepted_never_the_text_format() {
    for text in [&b"(module)"[..], b"(module (memory (export \"memory\") 1))"] {
        assert!(matches!(load_small(text), Err(PluginError::Invalid(_))));
    }
}

#[test]
fn tables_are_capped_when_declared_and_when_grown() {
    let declared = wat::parse_str(
        r#"(module
          (memory (export "memory") 1)
          (table 20000 funcref)
          (func (export "rp_abi") (result i32) (i32.const 1))
          (func (export "rp_alloc") (param i32) (result i32) (i32.const 1024))
          (func (export "rp_call") (param i32 i32) (result i64) (i64.const 0)))"#,
    )
    .unwrap();
    assert!(load_small(&declared).is_err(), "declared table above limit is refused");

    let grown = wat::parse_str(
        r#"(module
          (memory (export "memory") 2)
          (table $t 1 funcref)
          (data (i32.const 0) "\00\00\00\00\02\00\00\00{}")
          (func (export "rp_abi") (result i32) (i32.const 1))
          (func (export "rp_alloc") (param i32) (result i32) (i32.const 65536))
          (func (export "rp_call") (param i32 i32) (result i64)
            (if (i32.ne (table.grow $t (ref.null func) (i32.const 100000)) (i32.const -1))
              (then (unreachable)))
            (i64.const 10)))"#,
    )
    .unwrap();
    let mut p =
        Plugin::load(&grown, Limits::default(), Grants::read_write(), Box::new(MemoryServices::default()), "t.t", "T")
            .unwrap();
    assert!(p.request(Kind::Command, &abi::command_meta("cmd"), "x").is_ok());
}
