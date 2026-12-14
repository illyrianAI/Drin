//! Zero-trust repository policy, enforced as tests: no network stack, no unexpected `unsafe`, no process spawning.
#![allow(clippy::unwrap_used, clippy::expect_used)] // test code

use std::{
    fs,
    path::{Path, PathBuf},
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "target" && n != "tests") {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// Test-only source files kept next to the code (`tests.rs`, `*_tests.rs`); each must be declared under
/// `#[cfg(test)]`, which `test_files_are_only_compiled_for_tests` proves.
fn is_test_file(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n == "tests.rs" || n.ends_with("_tests.rs"))
}

fn all_sources() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root().join("crates")).unwrap().flatten() {
        rust_files(&entry.path().join("src"), &mut out);
    }
    out
}

/// Product source files (each crate's `src`, never `tests/`, `target/` or test-only files).
fn product_sources() -> Vec<PathBuf> {
    all_sources().into_iter().filter(|p| !is_test_file(p)).collect()
}

/// Net `{` minus `}` on a line, ignoring string/char literals and `//` comments.
fn brace_delta(line: &str) -> i32 {
    let (mut delta, mut in_str, mut escaped) = (0i32, false, false);
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_str = false,
                _ => {}
            }
        } else if c == '"' {
            in_str = true;
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            break;
        } else if c == '\'' && chars.get(i + 2) == Some(&'\'') {
            i += 2; // 'x' char literal (covers '{' and '}')
        } else if c == '{' {
            delta += 1;
        } else if c == '}' {
            delta -= 1;
        }
        i += 1;
    }
    delta
}

/// Product code of a source text: every `#[cfg(test)]` item (a module, fn or `use`) is removed, but the code
/// *after* a test module is kept, so nothing hides behind the first `#[cfg(test)]`.
fn strip_test_code(text: &str) -> String {
    let mut out = String::new();
    let (mut skipping, mut depth, mut opened) = (false, 0i32, false);
    for line in text.lines() {
        if !skipping && line.trim_start().starts_with("#[cfg(test)]") {
            skipping = true;
            depth = 0;
            opened = false;
            let rest = line.trim_start().trim_start_matches("#[cfg(test)]").trim();
            if rest.is_empty() {
                continue;
            }
            // Attribute and item share a line: fall through to count its braces.
            depth += brace_delta(rest);
            opened = rest.contains('{');
            if (opened && depth <= 0) || (!opened && rest.ends_with(';')) {
                skipping = false;
            }
            continue;
        }
        if skipping {
            depth += brace_delta(line);
            opened |= line.contains('{');
            if (opened && depth <= 0) || (!opened && line.trim_end().ends_with(';')) {
                skipping = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Product code of a file (test-only items removed).
fn product_part(path: &Path) -> String {
    strip_test_code(&fs::read_to_string(path).unwrap())
}

fn lock_packages() -> Vec<String> {
    let lock = fs::read_to_string(root().join("Cargo.lock")).expect("Cargo.lock is committed");
    lock.lines().filter_map(|l| l.strip_prefix("name = \"")).map(|l| l.trim_end_matches('"').to_owned()).collect()
}

#[test]
fn no_network_or_tls_crates_are_in_the_dependency_tree() {
    // Only the isolated desktop `crates/agent` crate may depend on `ureq` + `rustls` for the built-in
    // Gemini Agent extension. All other network/TLS/telemetry crates stay globally banned, and every
    // other workspace crate stays strictly network-free.
    const BANNED: &[&str] = &[
        "reqwest",
        "hyper",
        "curl",
        "isahc",
        "surf",
        "attohttpc",
        "openssl",
        "native-tls",
        "tokio-native-tls",
        "h2",
        "tungstenite",
        "websocket",
        "http-body",
        "sentry",
        "opentelemetry",
        "mio-uds",
        "tonic",
        // Launch URLs / browsers, i.e. spawn a process (egui-winit `links` must stay off).
        "webbrowser",
        "ehttp",
        "open",
    ];
    let found: Vec<_> = lock_packages().into_iter().filter(|p| BANNED.contains(&p.as_str())).collect();
    assert!(found.is_empty(), "network crates found in Cargo.lock: {found:?}");

    for entry in fs::read_dir(root().join("crates")).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "agent" {
            continue;
        }
        let manifest = fs::read_to_string(entry.path().join("Cargo.toml")).unwrap();
        for restricted in ["ureq", "rustls"] {
            assert!(
                !manifest.contains(restricted),
                "crate `{name}` must not depend on `{restricted}` (restricted strictly to `crates/agent`)"
            );
        }
    }
}

#[test]
fn product_code_never_opens_sockets_or_spawns_processes() {
    let forbidden = [
        "std::net",
        "TcpStream",
        "UdpSocket",
        "TcpListener",
        "std::os::unix::net",
        "UnixStream",
        "UnixListener",
        "UnixDatagram",
        "Command::new",
        "std::process::Command",
    ];
    for path in product_sources() {
        let text = product_part(&path);
        let git_launcher = path == root().join("crates/git-companion/src/process.rs");
        let pty_launcher = path == root().join("crates/terminal/src/pty/unix_ffi.rs");
        let acp_launcher = path == root().join("crates/agent/src/backend/gemini_acp.rs");
        let agent_shell = path == root().join("crates/agent/src/tools/shell.rs");
        for needle in forbidden {
            let allowed = (git_launcher || pty_launcher || acp_launcher || agent_shell) && needle == "Command::new";
            assert!(allowed || !text.contains(needle), "{} uses `{needle}`", path.display());
        }
        if git_launcher {
            assert_eq!(text.matches("Command::new").count(), 1, "Git launcher process boundary");
        }
        if pty_launcher {
            assert_eq!(text.matches("Command::new").count(), 1, "Unix PTY launcher process boundary");
        }
        if acp_launcher {
            assert_eq!(text.matches("Command::new").count(), 1, "Gemini ACP launcher process boundary");
        }
        if agent_shell {
            assert_eq!(text.matches("Command::new").count(), 1, "Agent shell tool process boundary");
        }
    }
}

#[test]
fn unsafe_code_and_attributes_are_confined_to_reviewed_native_boundaries() {
    let android_launcher = root().join("crates/app-android/src/lib.rs");
    for path in product_sources() {
        let in_memtrim = path.components().any(|c| c.as_os_str() == "memtrim");
        let text = product_part(&path);
        let uses_unsafe = text.lines().any(|l| {
            let t = l.trim_start();
            !t.starts_with("//")
                && !t.starts_with("#![")
                && (t.contains("unsafe {")
                    || t.contains("unsafe fn")
                    || t.contains("unsafe impl")
                    || t.contains("unsafe extern"))
        });
        let native_ffi =
            ["wayland/ffi.rs", "windows_ffi.rs"].iter().any(|p| path == root().join("crates/native-dnd/src").join(p))
                || ["pty/windows_ffi.rs", "pty/unix_ffi.rs"]
                    .iter()
                    .any(|p| path == root().join("crates/terminal/src").join(p));
        let android_export = path == android_launcher;
        assert!(
            !text.contains("allow(unsafe_code") || in_memtrim || native_ffi || android_export,
            "unsafe lint bypass in {}",
            path.display()
        );
        assert!(!uses_unsafe || in_memtrim || native_ffi, "unexpected `unsafe` in {}", path.display());
        let unsafe_attributes = text.lines().filter(|line| line.trim_start().starts_with("#[unsafe(")).count();
        assert_eq!(
            unsafe_attributes,
            usize::from(android_export),
            "unexpected unsafe attributes in {}",
            path.display()
        );
        if android_export {
            assert!(text.contains("#[unsafe(no_mangle)]\nfn android_main(activity: app_ui::AndroidApp)"));
            assert_eq!(text.matches("allow(unsafe_code").count(), 1);
        }
    }
    // The Android launcher and drag bridge deny unsafe with explicitly reviewed exceptions.
    for entry in fs::read_dir(root().join("crates")).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let manifest = fs::read_to_string(entry.path().join("Cargo.toml")).unwrap();
        if name == "native-dnd" || name == "app-android" || name == "terminal" {
            assert!(manifest.contains("unsafe_code = \"deny\""));
            continue;
        }
        if name == "memtrim" {
            continue;
        }
        assert!(
            manifest.contains("workspace = true") || manifest.contains("unsafe_code = \"forbid\""),
            "crate `{name}` does not forbid unsafe (inherit the workspace lints)"
        );
    }
    let root_manifest = fs::read_to_string(root().join("Cargo.toml")).unwrap();
    assert!(root_manifest.contains("unsafe_code = \"forbid\""));
}

#[test]
fn memtrim_has_exactly_one_unsafe_block() {
    let src = fs::read_to_string(root().join("crates/memtrim/src/lib.rs")).unwrap();
    assert_eq!(src.matches("unsafe {").count(), 1, "memtrim's unsafe budget is a single FFI call");
}

#[test]
fn the_lockfile_is_committed_and_dependencies_come_from_crates_io_only() {
    let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
    assert!(!lock.contains("source = \"git+"), "git dependencies are not allowed");
    for line in lock.lines().filter(|l| l.starts_with("source = ")) {
        assert_eq!(line, "source = \"registry+https://github.com/rust-lang/crates.io-index\"", "unexpected source");
    }
}

fn external_lock_packages() -> usize {
    let lock = fs::read_to_string(root().join("Cargo.lock")).expect("Cargo.lock is committed");
    lock.split("[[package]]").skip(1).filter(|block| block.lines().any(|l| l.starts_with("source = "))).count()
}

#[test]
fn the_dependency_count_does_not_creep_up_unnoticed() {
    let external = external_lock_packages();
    // Includes the optional Agent, test tools and all platform dependencies.
    assert!(external < 300, "{external} external crates.io packages in Cargo.lock; review new dependencies first");
    let n = lock_packages().len();
    assert!(n < 325, "{n} total packages in Cargo.lock; review new dependencies before raising this budget");
}

#[test]
fn ordinary_desktop_builds_exclude_the_locked_agent() {
    for name in ["app", "app-ui"] {
        let manifest = fs::read_to_string(root().join("crates").join(name).join("Cargo.toml")).unwrap();
        let default = manifest.lines().find(|line| line.starts_with("default = ")).unwrap();
        assert_eq!(default, r#"default = ["plugins"]"#, "review the default features of {name}");
    }
}

#[test]
fn retired_dependencies_are_not_reintroduced() {
    // Each was replaced on purpose: deprecated/unsafe (serde_yaml, unsafe-libyaml), a whole HTML5 stack for a pretty
    // printer (scraper, html5ever, ego-tree), replaced by small tested in-house code (encoding_rs, dirs, constify),
    // bundled/heavy UI crates replaced with in-house code or leaner engines (epaint_default_fonts, egui_extras,
    // egui_commonmark, smithay-clipboard), or an allocator experiment that lost (mimalloc).
    const RETIRED: &[&str] = &[
        "serde_yaml",
        "unsafe-libyaml",
        "scraper",
        "html5ever",
        "ego-tree",
        "encoding_rs",
        "dirs",
        "constify",
        "mimalloc",
        "epaint_default_fonts",
        "egui_extras",
        "egui_commonmark",
        "egui_commonmark_backend",
        "smithay-clipboard",
    ];
    let found: Vec<_> = lock_packages().into_iter().filter(|p| RETIRED.contains(&p.as_str())).collect();
    assert!(found.is_empty(), "retired crates are back in Cargo.lock: {found:?}");
}

#[test]
fn the_scanner_keeps_code_after_a_test_module_and_drops_the_module() {
    let text =
        "fn a() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let s = \"}\"; }\n}\nfn after() { Command::new(\"x\"); }\n";
    let kept = strip_test_code(text);
    assert!(kept.contains("fn a()"));
    assert!(kept.contains("Command::new"), "code after the test module must still be scanned");
    assert!(!kept.contains("fn t()"));
    let single = strip_test_code("#[cfg(test)]\nuse x::y;\nfn z() {}\n");
    assert!(single.contains("fn z()") && !single.contains("use x::y"));
}

#[test]
fn brace_counting_ignores_strings_chars_and_comments() {
    assert_eq!(brace_delta("fn f() {"), 1);
    assert_eq!(brace_delta("let s = \"{{\"; // }"), 0);
    assert_eq!(brace_delta("let c = '{';"), 0);
    assert_eq!(brace_delta("}"), -1);
}

#[test]
fn rfd_is_not_a_dependency() {
    // All platforms use Drin's unified non-blocking in-house dialog; rfd is not linked anywhere.
    let manifest = fs::read_to_string(root().join("crates/app-ui/Cargo.toml")).unwrap();
    let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
    assert!(!manifest.contains("rfd"), "rfd must not be present in crates/app-ui/Cargo.toml");
    assert!(!lock.contains("name = \"rfd\""), "rfd must not remain in Cargo.lock");
}

#[test]
fn the_extension_sdk_confines_unsafe_to_its_wasm_host_imports() {
    // Extension code runs inside the sandbox, never in Drin, but the SDK still keeps its `unsafe` (calling the three
    // `drin.*` imports) in one wasm32-only module so every extension's audit surface is one small file.
    let dir = root().join("sdk/drin-ext/src");
    let lib = fs::read_to_string(dir.join("lib.rs")).unwrap().replace("\r\n", "\n");
    assert!(lib.contains("#[cfg(target_arch = \"wasm32\")]\nmod ffi;"), "ffi must be compiled for wasm32 only");
    let mut sources = Vec::new();
    rust_files(&dir, &mut sources);
    for path in sources {
        if path == dir.join("ffi.rs") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for needle in ["unsafe {", "unsafe fn", "unsafe impl", "unsafe extern", "allow(unsafe_code)", "extern \"C\" {"]
        {
            assert!(!text.contains(needle), "{} uses `{needle}` outside ffi.rs", path.display());
        }
        let unsafe_attrs = text.lines().filter(|l| l.trim_start().starts_with("#[unsafe(")).count();
        if path == dir.join("lib.rs") {
            assert_eq!(unsafe_attrs, 3, "expected exactly 3 #[unsafe(no_mangle)] exports in sdk/drin-ext/src/lib.rs");
            assert_eq!(text.matches("#[unsafe(no_mangle)]").count(), 3);
        } else {
            assert_eq!(unsafe_attrs, 0, "{} uses #[unsafe(...)] outside lib.rs", path.display());
        }
    }
    let manifest = fs::read_to_string(root().join("sdk/drin-ext/Cargo.toml")).unwrap();
    assert!(manifest.contains("unsafe_code = \"deny\""));
    let mut in_deps = false;
    let mut found_deps_section = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_deps = trimmed == "[dependencies]";
            if in_deps {
                found_deps_section = true;
            }
            continue;
        }
        if in_deps && !trimmed.is_empty() && !trimmed.starts_with('#') {
            panic!("the SDK must have no dependencies, found: {trimmed}");
        }
    }
    assert!(found_deps_section, "sdk/drin-ext/Cargo.toml must have a [dependencies] section");
}

#[test]
fn product_code_writes_files_only_through_app_io() {
    // One audited path for every write (temp file, fsync, stamp recheck, atomic rename, owner-only where private).
    // The measurement tools are not shipped and write benchmark fixtures into temporary directories.
    const EXEMPT: &[&str] = &["app-io", "opsbench", "rssbench", "perfkit"];
    for path in product_sources() {
        if path.components().any(|c| EXEMPT.iter().any(|e| c.as_os_str() == *e)) {
            continue;
        }
        let text = product_part(&path);
        for needle in [
            "fs::write(",
            "File::create(",
            "File::create_new(",
            "File::options(",
            "OpenOptions::new(",
            "fs::copy(",
            "fs::hard_link(",
        ] {
            assert!(!text.contains(needle), "{} writes with `{needle}`; use app_io::files", path.display());
        }
    }
}

#[test]
fn test_files_are_only_compiled_for_tests() {
    // The scans above skip `tests.rs` / `*_tests.rs`; that is only sound if nothing else can include them.
    let sources = all_sources();
    let declarations: Vec<String> =
        sources.iter().map(|p| fs::read_to_string(p).unwrap().replace("\r\n", "\n")).collect();
    for file in sources.iter().filter(|p| is_test_file(p)) {
        let name = file.file_name().and_then(|n| n.to_str()).unwrap();
        let declared = if name == "tests.rs" {
            let parent = file.parent().unwrap();
            let owner = [parent.with_extension("rs"), parent.join("mod.rs")];
            owner.iter().any(|o| {
                fs::read_to_string(o).is_ok_and(|t| t.replace("\r\n", "\n").contains("#[cfg(test)]\nmod tests;"))
            })
        } else {
            let by_path = format!("#[cfg(test)]\n#[path = \"{name}\"]");
            let by_name = format!("#[cfg(test)]\nmod {};", name.trim_end_matches(".rs"));
            declarations.iter().any(|d| d.contains(&by_path) || d.contains(&by_name))
        };
        assert!(declared, "{} must be declared right after #[cfg(test)]", file.display());
    }
}

/// The software bill of materials: every package in `Cargo.lock` (so build and test tools too), one per line.
fn sbom_text() -> String {
    let lock = fs::read_to_string(root().join("Cargo.lock")).unwrap();
    let mut rows = Vec::new();
    for block in lock.split("[[package]]").skip(1) {
        let field = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{key} = \"")).map(|v| v.trim_end_matches('"').to_owned()))
        };
        let (Some(name), Some(version)) = (field("name"), field("version")) else { continue };
        let origin = if field("source").is_some() { "crates.io" } else { "workspace" };
        let checksum = field("checksum").unwrap_or_else(|| "-".into());
        rows.push(format!("{name} {version} {origin} {checksum}"));
    }
    rows.sort();
    format!(
        "# Drin software bill of materials: every package in Cargo.lock ({} entries, build and test tools included).\n\
         # Format: name version origin sha256-of-the-crate-archive. Regenerate with:\n\
         #   DRIN_UPDATE_SBOM=1 cargo test -p policy sbom\n{}\n",
        rows.len(),
        rows.join("\n")
    )
}

#[test]
fn the_sbom_matches_the_lockfile() {
    let path = root().join("docs/SBOM.txt");
    let wanted = sbom_text();
    if std::env::var_os("DRIN_UPDATE_SBOM").is_some() {
        fs::write(&path, &wanted).unwrap();
    }
    let current = fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert_eq!(current, wanted, "docs/SBOM.txt is stale: run `DRIN_UPDATE_SBOM=1 cargo test -p policy sbom`");
    assert!(wanted.lines().filter(|l| !l.starts_with('#')).all(|l| l.split(' ').count() == 4));
}

#[test]
fn linux_window_backends_have_matching_software_surface_backends() {
    let manifest = fs::read_to_string(root().join("crates/app-shell/Cargo.toml")).unwrap();
    let windows = manifest.lines().find(|line| line.starts_with("winit = ")).unwrap();
    let surfaces = manifest.lines().find(|line| line.starts_with("softbuffer = ")).unwrap();
    for backend in ["x11", "wayland"] {
        let feature = format!("\"{backend}\"");
        assert!(windows.contains(&feature), "missing window backend {backend}");
        assert!(
            surfaces.contains(&feature),
            "{backend} windows need their software surface backend, not just a loader"
        );
    }
}

#[test]
fn native_drag_ffi_has_a_fixed_reviewed_unsafe_budget() {
    for relative in ["wayland/ffi.rs", "windows_ffi.rs"] {
        let source = fs::read_to_string(root().join("crates/native-dnd/src").join(relative)).unwrap();
        assert_eq!(source.matches("unsafe {").count(), 3, "review changes to the native FFI boundary: {relative}");
        assert!(source.contains("#![allow(unsafe_code)]"));
        assert_eq!(source.matches("// SAFETY:").count(), if relative == "windows_ffi.rs" { 2 } else { 3 });
    }
}

#[test]
fn native_pty_ffi_has_a_fixed_reviewed_unsafe_budget() {
    for (relative, expected_blocks, expected_safety) in [("pty/windows_ffi.rs", 11, 12), ("pty/unix_ffi.rs", 3, 3)] {
        let source = fs::read_to_string(root().join("crates/terminal/src").join(relative)).unwrap();
        assert_eq!(
            source.matches("unsafe {").count(),
            expected_blocks,
            "review changes to the native PTY FFI boundary: {relative}"
        );
        assert!(source.contains("#![allow(unsafe_code)]"));
        assert_eq!(source.matches("// SAFETY:").count(), expected_safety);
    }
}
