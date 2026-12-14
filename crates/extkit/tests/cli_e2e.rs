//! End-to-end CLI tests driving the real `extkit` binary across every subcommand, exit code,
//! isolated install target, and all 6 data-only example extensions.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use plugin_host::testkit::{Reply, Script, KIND_COMMAND, KIND_DECODE, KIND_ENCODE, KIND_FORMAT, KIND_VALIDATE};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

const EXTKIT: &str = env!("CARGO_BIN_EXE_extkit");

fn run_extkit(args: &[&str]) -> Output {
    Command::new(EXTKIT).args(args).output().expect("extkit binary executes")
}

fn run_extkit_isolated(args: &[&str], env_root: &Path) -> Output {
    let appdata = env_root.join("appdata");
    let xdg = env_root.join("xdg");
    let home = env_root.join("home");
    let progdata = env_root.join("programdata");
    std::fs::create_dir_all(&appdata).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();
    std::fs::create_dir_all(home.join("Library").join("Application Support")).unwrap();
    std::fs::create_dir_all(&progdata).unwrap();
    Command::new(EXTKIT)
        .args(args)
        .env_remove("DRIN_DEV_CONFIG_HOME")
        .env("APPDATA", &appdata)
        .env("XDG_CONFIG_HOME", &xdg)
        .env("HOME", &home)
        .env("ProgramData", &progdata)
        .output()
        .expect("extkit binary executes")
}

fn isolated_extensions_root(env_root: &Path) -> PathBuf {
    if cfg!(windows) {
        env_root.join("appdata").join("drin").join("extensions")
    } else if cfg!(target_os = "macos") {
        env_root.join("home").join("Library").join("Application Support").join("drin").join("extensions")
    } else {
        env_root.join("xdg").join("drin").join("extensions")
    }
}

fn assert_ok(out: &Output, ctx: &str) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{ctx} failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn full_cli_lifecycle_new_pack_check_keygen_sign_inspect_install_run_test_decode_encode() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. extkit new
    let scaffold_dir = root.join("scaffold");
    let out = run_extkit(&["new", scaffold_dir.to_str().unwrap(), "--id", "acme.demo"]);
    assert_ok(&out, "extkit new");
    assert!(scaffold_dir.join("Cargo.toml").is_file());
    assert!(scaffold_dir.join("extension.json").is_file());
    assert!(scaffold_dir.join("src/lib.rs").is_file());
    assert!(scaffold_dir.join("tests/cases/reverse.case").is_file());

    // 2. Build synthetic WASM module covering command, format, validate, decode, encode.
    let manifest = json!({
        "schema": 1,
        "id": "acme.cli",
        "version": "1.0.0",
        "name": "CLI Demo",
        "api": 1,
        "permissions": ["document:read", "document:replace"],
        "contributes": {
            "commands": [{"id": "shout", "title": "Shout"}],
            "formats": [{"id": "fmt-cli", "name": "CLI Format", "extensions": ["clif"], "format": true, "validate": true}],
            "codecs": [{"id": "bin", "name": "Bin Codec", "extensions": ["bcli"], "decode": true, "encode": true}],
            "settings": [{"id": "flag", "title": "Flag", "type": "bool", "default": false}]
        }
    });
    let binary_out = vec![0x00u8, 0xFF, 0xFE, 0x80, 0x44, 0x52, 0x49, 0x4E];
    let wasm = Script::new()
        .reply(KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#))
        .reply(KIND_FORMAT, Reply::upper(""))
        .reply(KIND_VALIDATE, Reply::ok(r#"{"diagnostics":[{"line":1,"col":2,"severity":"info","message":"ok"}]}"#))
        .reply(KIND_DECODE, Reply::text(r#"{"lossy":true,"warnings":["note"],"title":"Demo"}"#, "# Decoded\n"))
        .reply(KIND_ENCODE, Reply::bytes("{}", binary_out.clone()))
        .wasm();

    let manifest_path = root.join("extension.json");
    let wasm_path = root.join("module.wasm");
    let pkg_path = root.join("cli.dpx");
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    std::fs::write(&wasm_path, &wasm).unwrap();

    // 3. extkit pack
    let out = run_extkit(&[
        "pack",
        manifest_path.to_str().unwrap(),
        wasm_path.to_str().unwrap(),
        "-o",
        pkg_path.to_str().unwrap(),
    ]);
    assert_ok(&out, "extkit pack");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("packed acme.cli 1.0.0") && stdout.contains("sha256 "));
    assert!(pkg_path.is_file());

    // 4. extkit check (unsigned)
    let out = run_extkit(&["check", pkg_path.to_str().unwrap()]);
    assert_ok(&out, "extkit check unsigned");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("passed package validation") && stdout.contains("UNSIGNED"));
    assert!(stdout.contains("local policy and trust settings excluded"));

    // 5. extkit keygen + extkit sign + extkit inspect
    let key_base = root.join("publisher");
    let out = run_extkit(&["keygen", key_base.to_str().unwrap()]);
    assert_ok(&out, "extkit keygen");
    let secret_path = key_base.with_extension("secret");
    let public_path = key_base.with_extension("public");
    assert!(secret_path.is_file() && public_path.is_file());
    let pub_hex = std::fs::read_to_string(&public_path).unwrap();

    let out = run_extkit(&["sign", pkg_path.to_str().unwrap(), "--key", secret_path.to_str().unwrap()]);
    assert_ok(&out, "extkit sign");
    assert!(String::from_utf8_lossy(&out.stdout).contains("signed "));

    let out = run_extkit(&["inspect", pkg_path.to_str().unwrap()]);
    assert_ok(&out, "extkit inspect");
    let inspect_out = String::from_utf8_lossy(&out.stdout);
    assert!(inspect_out.contains("id          acme.cli"));
    assert!(inspect_out.contains(&format!("public key  {pub_hex}")));
    assert!(inspect_out.contains("command     Shout (shout)"));
    assert!(inspect_out.contains("format      CLI Format (fmt-cli)"));

    // 6. extkit install (enabled) & extkit install --disabled into isolated config dirs
    let iso_enabled = root.join("iso_enabled");
    let out = run_extkit_isolated(&["install", pkg_path.to_str().unwrap()], &iso_enabled);
    assert_ok(&out, "extkit install enabled");
    assert!(String::from_utf8_lossy(&out.stdout).contains("installed acme.cli 1.0.0 (enabled)"));
    let state_en: Value = serde_json::from_str(
        &std::fs::read_to_string(isolated_extensions_root(&iso_enabled).join("state.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(state_en["extensions"][0]["enabled"], json!(true));

    let iso_disabled = root.join("iso_disabled");
    let out = run_extkit_isolated(&["install", "--disabled", pkg_path.to_str().unwrap()], &iso_disabled);
    assert_ok(&out, "extkit install disabled");
    assert!(String::from_utf8_lossy(&out.stdout).contains("installed acme.cli 1.0.0 (disabled)"));
    let state_dis: Value = serde_json::from_str(
        &std::fs::read_to_string(isolated_extensions_root(&iso_disabled).join("state.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(state_dis["extensions"][0]["enabled"], json!(false));

    // 7. extkit run
    let input_txt = root.join("in.txt");
    std::fs::write(&input_txt, "hello drin").unwrap();
    let out = run_extkit(&[
        "run",
        pkg_path.to_str().unwrap(),
        "command",
        "shout",
        input_txt.to_str().unwrap(),
        "--set",
        "flag=true",
    ]);
    assert_ok(&out, "extkit run command");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "HELLO DRIN");

    // 8. extkit test
    let cases_dir = root.join("cases");
    std::fs::create_dir(&cases_dir).unwrap();
    std::fs::write(cases_dir.join("01_cmd.case"), "kind: command shout\n--- input\nabc\n--- expected\nABC\n").unwrap();
    std::fs::write(cases_dir.join("02_val.case"), "kind: validate\n--- input\nx\n--- expected\ninfo 1:2 ok\n").unwrap();
    let out = run_extkit(&["test", pkg_path.to_str().unwrap(), cases_dir.to_str().unwrap()]);
    assert_ok(&out, "extkit test");
    assert!(String::from_utf8_lossy(&out.stdout).contains("2 passed, 0 failed"));

    // 9. extkit decode (to file and to stdout) & extkit encode (raw binary output)
    let raw_in = root.join("sample.bcli");
    std::fs::write(&raw_in, [0x01u8, 0xFF, 0x00, 0x80]).unwrap();
    let dec_out = root.join("decoded.md");
    let out = run_extkit(&[
        "decode",
        pkg_path.to_str().unwrap(),
        "bin",
        raw_in.to_str().unwrap(),
        "-o",
        dec_out.to_str().unwrap(),
    ]);
    assert_ok(&out, "extkit decode -o");
    assert_eq!(std::fs::read_to_string(&dec_out).unwrap(), "# Decoded\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning: note"));

    let out_stdout = run_extkit(&["decode", pkg_path.to_str().unwrap(), "bin", raw_in.to_str().unwrap()]);
    assert_ok(&out_stdout, "extkit decode stdout");
    assert_eq!(String::from_utf8_lossy(&out_stdout.stdout), "# Decoded\n");

    let enc_out = root.join("encoded.bcli");
    let out = run_extkit(&[
        "encode",
        pkg_path.to_str().unwrap(),
        "bin",
        dec_out.to_str().unwrap(),
        "-o",
        enc_out.to_str().unwrap(),
    ]);
    assert_ok(&out, "extkit encode");
    assert_eq!(std::fs::read(&enc_out).unwrap(), binary_out);
}

#[test]
fn cli_exit_codes_0_1_2_64_and_locale_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // Exit 0: --help and locale-export.
    assert_eq!(run_extkit(&["--help"]).status.code(), Some(0));
    let exported = run_extkit(&["locale-export"]);
    assert_ok(&exported, "locale-export");
    let catalog: Value = serde_json::from_slice(&exported.stdout).unwrap();
    assert!(catalog.as_object().unwrap().len() > 100);

    // Exit 64 (Usage): unknown command, missing flag, invalid --id.
    assert_eq!(run_extkit(&["not-a-command"]).status.code(), Some(64));
    assert_eq!(run_extkit(&["pack", "a.json", "b.wasm"]).status.code(), Some(64));
    assert_eq!(run_extkit(&["new", root.join("bad").to_str().unwrap(), "--id", "Bad Id"]).status.code(), Some(64));

    // Exit 2 (Refused): corrupt .dpx check, invalid manifest pack, overwrite existing key, bad locale-check.
    let corrupt = root.join("corrupt.dpx");
    std::fs::write(&corrupt, b"not wasm").unwrap();
    assert_eq!(run_extkit(&["check", corrupt.to_str().unwrap()]).status.code(), Some(2));

    let bad_manifest = root.join("bad_locale.json");
    std::fs::write(
        &bad_manifest,
        json!({
            "schema": 1, "id": "acme.badloc", "version": "1.0.0", "name": "Bad Locale", "api": 1,
            "contributes": { "locales": [{
                "id": "xx", "name": "XX", "strings": {"definitely.unknown.key": "Oops"}
            }]}
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(run_extkit(&["locale-check", bad_manifest.to_str().unwrap()]).status.code(), Some(2));

    let key_base = root.join("dup");
    assert_eq!(run_extkit(&["keygen", key_base.to_str().unwrap()]).status.code(), Some(0));
    assert_eq!(run_extkit(&["keygen", key_base.to_str().unwrap()]).status.code(), Some(2));

    // Exit 1 (Reported): extension returns status 1 error on run/encode, or failing golden case on test.
    let manifest = json!({
        "schema": 1, "id": "acme.rep", "version": "1.0.0", "name": "Reported", "api": 1,
        "permissions": ["document:read", "document:replace"],
        "contributes": {
            "commands": [{"id": "fail", "title": "Fail"}],
            "codecs": [{"id": "c", "name": "C", "extensions": ["cc"], "encode": true}]
        }
    });
    let wasm = Script::new()
        .reply(KIND_COMMAND, Reply::error(r#"{"message":"bad syntax","line":3,"col":2}"#))
        .reply(KIND_ENCODE, Reply::error(r#"{"message":"read-only"}"#))
        .wasm();
    let m_path = root.join("rep.json");
    let w_path = root.join("rep.wasm");
    let p_path = root.join("rep.dpx");
    std::fs::write(&m_path, manifest.to_string()).unwrap();
    std::fs::write(&w_path, &wasm).unwrap();
    assert_ok(
        &run_extkit(&["pack", m_path.to_str().unwrap(), w_path.to_str().unwrap(), "-o", p_path.to_str().unwrap()]),
        "pack rep",
    );

    let in_file = root.join("x.txt");
    std::fs::write(&in_file, "x").unwrap();
    assert_eq!(
        run_extkit(&["run", p_path.to_str().unwrap(), "command", "fail", in_file.to_str().unwrap()]).status.code(),
        Some(1)
    );
    assert_eq!(
        run_extkit(&[
            "encode",
            p_path.to_str().unwrap(),
            "c",
            in_file.to_str().unwrap(),
            "-o",
            root.join("out.cc").to_str().unwrap(),
        ])
        .status
        .code(),
        Some(1)
    );

    let bad_cases = root.join("bad_cases");
    std::fs::create_dir(&bad_cases).unwrap();
    std::fs::write(bad_cases.join("fail.case"), "kind: command fail\n--- input\nx\n--- expected\nwrong\n").unwrap();
    assert_eq!(run_extkit(&["test", p_path.to_str().unwrap(), bad_cases.to_str().unwrap()]).status.code(), Some(1));
}

#[test]
fn all_six_data_only_example_extensions_pack_check_locale_and_highlight() {
    let examples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions");
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path();

    // 1. paper-theme
    let paper_dpx = out_dir.join("paper-theme.dpx");
    assert_ok(
        &run_extkit(&[
            "pack",
            examples.join("paper-theme/extension.json").to_str().unwrap(),
            "--data-only",
            "-o",
            paper_dpx.to_str().unwrap(),
        ]),
        "pack paper-theme",
    );
    assert_ok(&run_extkit(&["check", paper_dpx.to_str().unwrap()]), "check paper-theme");

    // 2. sql-language (+ highlight)
    let sql_dpx = out_dir.join("sql-language.dpx");
    assert_ok(
        &run_extkit(&[
            "pack",
            examples.join("sql-language/extension.json").to_str().unwrap(),
            "--data-only",
            "-o",
            sql_dpx.to_str().unwrap(),
        ]),
        "pack sql-language",
    );
    assert_ok(&run_extkit(&["check", sql_dpx.to_str().unwrap()]), "check sql-language");
    let hl = run_extkit(&[
        "highlight",
        sql_dpx.to_str().unwrap(),
        examples.join("sql-language/samples/report.sql").to_str().unwrap(),
    ]);
    assert_ok(&hl, "highlight sql-language");
    let hl_out = String::from_utf8_lossy(&hl.stdout);
    assert!(hl_out.contains("keyword") && hl_out.contains("comment"), "unexpected highlight output:\n{hl_out}");

    // 3-5. locale-ja, locale-zh-hans, locale-ar (locale-check + pack --data-only --locale-font + check)
    for (name, font_file) in [("locale-ja", "ui.otf"), ("locale-zh-hans", "ui.otf"), ("locale-ar", "ui.ttf")] {
        let ext_json = examples.join(name).join("extension.json");
        let font_path = examples.join(name).join(font_file);
        let dpx = out_dir.join(format!("{name}.dpx"));

        assert_ok(&run_extkit(&["locale-check", ext_json.to_str().unwrap()]), &format!("locale-check {name}"));
        assert_ok(
            &run_extkit(&[
                "pack",
                ext_json.to_str().unwrap(),
                "--data-only",
                "--locale-font",
                font_path.to_str().unwrap(),
                "-o",
                dpx.to_str().unwrap(),
            ]),
            &format!("pack {name}"),
        );
        assert_ok(&run_extkit(&["check", dpx.to_str().unwrap()]), &format!("check {name}"));
    }

    // 6. git
    let git_dpx = out_dir.join("git.dpx");
    assert_ok(
        &run_extkit(&[
            "pack",
            examples.join("git/extension.json").to_str().unwrap(),
            "--data-only",
            "-o",
            git_dpx.to_str().unwrap(),
        ]),
        "pack git",
    );
    assert_ok(&run_extkit(&["check", git_dpx.to_str().unwrap()]), "check git");
}
