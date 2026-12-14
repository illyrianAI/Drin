//! `extkit new`: a ready-to-build Rust extension with a manifest, a command, unit tests and a golden test.

use crate::Failure;
use extensions::manifest::Manifest;
use std::path::{Path, PathBuf};

/// Where the SDK lives in this repository (used when `--sdk` is not given).
const DEFAULT_SDK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../sdk/drin-ext");

fn crate_name(id: &str) -> String {
    id.replace(['.', '-'], "_")
}

pub fn files(id: &str, sdk: &Path) -> Vec<(&'static str, String)> {
    let name = id.split('.').nth(1).unwrap_or("extension");
    let sdk = sdk.display().to_string().replace('\\', "/");
    let krate = crate_name(id);
    vec![
        ("Cargo.toml", format!(
            "[package]\nname = \"{krate}\"\nversion = \"0.1.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n[dependencies]\nruntime-placeholder\n\n[profile.release]\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\npanic = \"abort\"\nstrip = true\n"
        ).replace("runtime-placeholder", &format!("drin-ext = {{ path = \"{sdk}\" }}"))),
        ("extension.json", format!(
            "{{\n  \"schema\": 1,\n  \"id\": \"{id}\",\n  \"version\": \"0.1.0\",\n  \"name\": \"{name}\",\n  \"api\": 1,\n  \"permissions\": [\"document:read\", \"document:replace\"],\n  \"contributes\": {{\n    \"commands\": [{{ \"id\": \"reverse\", \"title\": \"{name}: Reverse Selection\", \"menu\": \"edit\" }}]\n  }}\n}}\n"
        )),
        ("src/lib.rs", "use drin_ext::{CommandResult, Context, Error, Extension};\n\n#[derive(Default)]\npub struct Ext;\n\nimpl Extension for Ext {\n    fn command(&mut self, id: &str, input: &str, cx: &mut Context) -> CommandResult {\n        match id {\n            \"reverse\" => {\n                drin_ext::log!(cx, \"reversing {} bytes\", input.len());\n                CommandResult::Replace(input.chars().rev().collect())\n            }\n            other => CommandResult::Error(Error::new(format!(\"unknown command `{other}`\"))),\n        }\n    }\n}\n\nruntime_export\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn reverses() {\n        let mut host = drin_ext::testing::host();\n        let result = Ext.command(\"reverse\", \"abc\", &mut host.context());\n        assert_eq!(result, CommandResult::Replace(\"cba\".into()));\n        assert_eq!(host.fake.logs.len(), 1);\n    }\n}\n".replace("runtime_export", "drin_ext::export!(Ext);")),
        ("tests/cases/reverse.case", "kind: command reverse\n--- input\nhello\n--- expected\nolleh\n".into()),
        (".gitignore", "/target\n*.dpx\n*.secret\n".into()),
        ("README.md", format!(
            "# {name}\n\n```bash\ncargo test\ncargo build --release --target wasm32-unknown-unknown\nextkit pack extension.json target/wasm32-unknown-unknown/release/{krate}.wasm -o {name}.dpx\nextkit test {name}.dpx tests/cases\ndrin --extension-dev {name}.dpx   # with Developer mode on\n```\n\nSee docs/extensions/getting-started.md in the Drin repository.\n"
        )),
    ]
}

pub fn new(dir: &Path, id: &str, sdk: Option<PathBuf>) -> Result<(), Failure> {
    let manifest = format!(r#"{{"schema":1,"id":"{id}","version":"0.1.0","name":"x","api":1}}"#);
    Manifest::parse(manifest.as_bytes()).map_err(|e| Failure::Usage(format!("--id: {e}")))?;
    if dir.exists() {
        return Err(Failure::Refused(format!("{} already exists", dir.display())));
    }
    let sdk = sdk.unwrap_or_else(|| PathBuf::from(DEFAULT_SDK));
    let sdk = std::fs::canonicalize(&sdk).unwrap_or(sdk);
    for (path, content) in files(id, &sdk) {
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Failure::Refused(format!("{}: {e}", parent.display())))?;
        }
        app_io::files::write_atomic(&target, content.as_bytes())?;
    }
    println!("created {} for {id}", dir.display());
    println!("next: cd {} && cargo test && cargo build --release --target wasm32-unknown-unknown", dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaffolds_a_valid_project_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("rev");
        assert!(new(&target, "me.rev", Some(dir.path().to_owned())).is_ok());
        let manifest = std::fs::read(target.join("extension.json")).unwrap();
        assert_eq!(Manifest::parse(&manifest).unwrap().id, "me.rev");
        let cargo = std::fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("name = \"me_rev\"") && cargo.contains("drin-ext = { path = "));
        assert!(std::fs::read_to_string(target.join("src/lib.rs")).unwrap().contains("drin_ext::export!(Ext);"));
        assert!(target.join("tests/cases/reverse.case").exists());
        assert!(matches!(new(&target, "me.rev", None), Err(Failure::Refused(_))));
        assert!(matches!(new(&dir.path().join("x"), "Bad Id", None), Err(Failure::Usage(_))));
    }
}
