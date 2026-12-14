//! Audits Android/iOS `#[cfg(...)]` parity across `crates/app-shell` so shared mobile hooks
//! (lifecycle suspend/resume, clipboard fallback, zero-size surfaces, desktop chrome) never drift.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{fs, path::Path};

fn read_crate_file(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())).replace("\r\n", "\n")
}

#[test]
fn cargo_manifest_excludes_arboard_on_both_android_and_ios() {
    let manifest = read_crate_file("Cargo.toml");
    assert!(
        manifest
            .contains("[target.'cfg(not(any(target_os = \"android\", target_os = \"ios\")))'.dependencies]\narboard ="),
        "arboard must be excluded on both Android and iOS"
    );
    assert!(
        manifest.contains(
            "[target.'cfg(all(unix, not(any(target_os = \"macos\", target_os = \"ios\", target_os = \"android\"))))'.dependencies]\narboard ="
        ),
        "Linux wayland-data-control feature must exclude macOS, iOS, and Android"
    );
}

#[test]
fn host_and_window_lifecycle_hooks_match_run_loop_mobile_gates() {
    let lib = read_crate_file("src/lib.rs");
    assert!(
        lib.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n    fn on_suspend(&mut self)"),
        "Host::on_suspend must be enabled on both Android and iOS to match run.rs"
    );
    assert!(
        lib.contains("#[cfg(not(any(target_os = \"android\", target_os = \"ios\")))]\nmod icon;"),
        "desktop taskbar icon module should be excluded on both Android and iOS"
    );

    let window = read_crate_file("src/window.rs");
    assert!(
        window.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n    pub fn suspend_surface("),
        "OsWindow::suspend_surface must be enabled on both Android and iOS"
    );
    assert!(
        window.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n    pub fn resume_surface("),
        "OsWindow::resume_surface must be enabled on both Android and iOS"
    );

    let run = read_crate_file("src/run.rs");
    assert!(
        run.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n    fn resume_surfaces("),
        "Shell::resume_surfaces must be enabled on both Android and iOS"
    );
    assert!(
        run.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n    fn suspend_surfaces("),
        "Shell::suspend_surfaces must be enabled on both Android and iOS"
    );
    assert!(
        run.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n    fn suspended("),
        "ApplicationHandler::suspended must be enabled on both Android and iOS"
    );
    assert!(
        run.contains("#[cfg(not(any(target_os = \"android\", target_os = \"ios\")))]\n        let compacted ="),
        "desktop surface recreation gate must exclude both Android and iOS"
    );
}

#[test]
fn clipboard_has_no_android_only_arboard_gates_missing_ios() {
    let clipboard = read_crate_file("src/clipboard.rs");
    for (idx, line) in clipboard.lines().enumerate() {
        if line.contains("target_os = \"android\"") {
            assert!(line.contains("target_os = \"ios\""), "clipboard.rs:{} gates Android without iOS: {line}", idx + 1);
        }
    }
}

#[test]
fn frame_zero_size_surface_drop_and_spec_chrome_exclude_both_mobile_targets() {
    let frame = read_crate_file("src/frame.rs");
    assert!(
        frame.contains(
            "#[cfg(not(any(target_os = \"android\", target_os = \"ios\")))]\n        let dropped = if win.surface.take().is_some()"
        ),
        "zero-size surface drop in frame.rs must exclude both Android and iOS"
    );
    assert!(
        frame.contains("#[cfg(any(target_os = \"android\", target_os = \"ios\"))]\n        let dropped = false;"),
        "mobile zero-size surface fallback in frame.rs must cover both Android and iOS"
    );

    let spec = read_crate_file("src/spec.rs");
    for (idx, line) in spec.lines().enumerate() {
        if line.contains("target_os = \"android\"") {
            assert!(line.contains("target_os = \"ios\""), "spec.rs:{} gates Android without iOS: {line}", idx + 1);
        }
    }
}
