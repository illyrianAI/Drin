//! End-to-end QA tests covering large files, all extensions enabled vs. disabled, edit/search/replace/format/
//! save/conflict/reload/close lifecycles, bounded memory on huge single lines, and hostile inputs.

use crate::{
    actions::Action,
    builtins,
    commands::Command,
    shared::Shared,
    tab::{SaveOutcome, Tab},
    window::EditorWindow,
};
use app_io::Settings;
use app_shell::WindowSpec;

fn make_window() -> EditorWindow {
    EditorWindow::new(1, true, WindowSpec::new("qa", "qa", [1100.0, 750.0]))
}

fn all_builtins_enabled() -> Settings {
    let mut s = Settings::default();
    for b in builtins::ALL {
        s.set_builtin_enabled(b.id, true);
    }
    builtins::sync_registry(&s);
    s
}

macro_rules! with_sh {
    ($settings:expr, $sh:ident, $body:block) => {{
        let mut spawn = Vec::new();
        let mut $sh = Shared {
            settings: &mut $settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        $body
    }};
}

#[test]
fn qa_large_json_and_csv_lifecycle_all_extensions_enabled() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let json_path = dir.path().join("large.json");
    let csv_path = dir.path().join("large.csv");

    // ~1.5 MB JSON array and ~1.5 MB CSV table (both well above LARGE_FILE_BYTES = 48 KiB).
    let mut json = String::from("[");
    for i in 0..35_000 {
        if i > 0 {
            json.push(',');
        }
        json.push_str(&format!("{{\"id\":{i},\"tag\":\"alpha_item\"}}"));
    }
    json.push(']');
    std::fs::write(&json_path, &json).unwrap();

    let mut csv = String::from("id,name,score\n");
    for i in 0..45_000 {
        csv.push_str(&format!("{i},row_{i},{}.5\n", i % 100));
    }
    std::fs::write(&csv_path, &csv).unwrap();

    let mut settings = all_builtins_enabled();
    let mut w = make_window();

    with_sh!(settings, sh, {
        w.apply_all(vec![Action::OpenPath(json_path.clone()), Action::OpenPath(csv_path.clone())], &mut sh);
        assert_eq!(w.tabs.len(), 2);
        assert!(w.tabs[0].is_large() && w.tabs[1].is_large(), "both 1.5 MB files use rope editor");
        assert!(w.tabs[0].saved_snapshot.is_none() && w.tabs[1].saved_snapshot.is_none());
        assert_eq!(w.tabs[0].format.id(), "json");
        assert_eq!(w.tabs[1].format.id(), "csv");

        // Switch to large JSON tab: format -> undo -> redo -> minify -> search -> replace-all -> save.
        w.apply_all(vec![Action::Activate(0)], &mut sh);
        w.debug_run(Command::FormatDoc, &mut sh);
        assert!(w.tab().doc.buffer().len() > json.len(), "pretty-printed JSON grew");
        assert!(w.tab().is_dirty());

        w.debug_run(Command::Undo, &mut sh);
        assert_eq!(w.tab().doc.buffer().len(), json.len());
        w.debug_run(Command::Redo, &mut sh);
        w.debug_run(Command::MinifyDoc, &mut sh);
        assert_eq!(w.tab().doc.buffer().len(), json.len());

        // Search and replace-all across the large JSON rope.
        w.find.query.pattern = "alpha_item".into();
        w.find.replacement = "beta_item".into();
        w.apply_all(vec![Action::FindStep { forward: true }], &mut sh);
        let found = w.tab().pending_select.as_ref().is_some_and(|r| !r.is_empty())
            || !w.tab().caret.is_empty()
            || !w.tab().view.sel.range().is_empty();
        assert!(found, "find matched in large JSON");
        w.apply_all(vec![Action::ReplaceAll], &mut sh);
        assert!(w.tab().doc.buffer().slice_string(0..200).contains("beta_item"));

        // Save atomically and verify disk contents.
        assert_eq!(w.tab_mut().save(false), SaveOutcome::Saved);
        assert!(!w.tab().is_dirty());
        let on_disk = std::fs::read_to_string(&json_path).unwrap();
        assert!(on_disk.contains("beta_item") && !on_disk.contains("alpha_item"));

        // External modification conflict check + reload.
        std::fs::write(&json_path, "[{\"external\":true}]").unwrap();
        assert_eq!(w.tab_mut().save(false), SaveOutcome::Conflict);
        w.apply_all(vec![Action::ReloadActive], &mut sh);
        assert_eq!(w.tab().doc.to_text(), "[{\"external\":true}]");

        // Close both tabs and verify memtrim is requested on large tab close.
        let _ = memtrim::take_requested();
        w.apply_all(vec![Action::CloseTab(1), Action::CloseTab(0)], &mut sh);
        assert!(memtrim::take_requested(), "closing large tabs must request memtrim");
        assert_eq!(w.tabs.len(), 1);
        assert!(!w.tabs[0].is_dirty());
    });

    formats::registry::set_disabled([]);
}

#[test]
fn qa_all_extensions_disabled_gates_formats_and_commands_then_live_toggles() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let json_path = dir.path().join("cfg.json");
    let csv_path = dir.path().join("data.csv");
    std::fs::write(&json_path, "{\"b\":2,\"a\":1}").unwrap();
    std::fs::write(&csv_path, "k,v\n1,2\n").unwrap();

    let mut settings = Settings::default();
    builtins::sync_registry(&settings);
    let mut w = make_window();

    with_sh!(settings, sh, {
        w.apply_all(vec![Action::OpenPath(json_path.clone()), Action::OpenPath(csv_path.clone())], &mut sh);
        assert_eq!(w.tabs[0].format.id(), "plain", "JSON format disabled by default");
        assert_eq!(w.tabs[1].format.id(), "plain", "CSV format disabled by default");
        assert_eq!(builtins::suggest_for_path(&json_path, sh.settings).map(|b| b.id), Some("drin.json"));
        assert_eq!(builtins::suggest_for_path(&csv_path, sh.settings).map(|b| b.id), Some("drin.csv"));

        // Disabled built-in commands must be no-ops even when invoked directly (e.g. via shortcut).
        w.debug_run(Command::ToggleBookmark, &mut sh);
        assert!(w.tab().bookmarks.is_empty(), "bookmarks disabled -> no bookmark added");
        w.debug_run(Command::ToggleSplitEditor, &mut sh);
        assert!(!w.split_editor, "split-compare disabled -> split stays off");
        assert!(!crate::commands::ALL.iter().any(|i| i.label == "Reverse Lines"));

        // Live-enabling drin.json re-detects the already-open .json tab immediately.
        w.apply_all(vec![Action::SetBuiltinEnabled("drin.json".into(), true)], &mut sh);
        assert_eq!(w.tabs[0].format.id(), "json");
        w.apply_all(vec![Action::Activate(0)], &mut sh);
        w.debug_run(Command::FormatDoc, &mut sh);
        assert!(w.tab().doc.to_text().contains("\n  \"b\": 2"));

        // Live-disabling drin.json reverts the open .json tab back to plain and clears preview.
        w.apply_all(vec![Action::SetBuiltinEnabled("drin.json".into(), false)], &mut sh);
        assert_eq!(w.tabs[0].format.id(), "plain");

        // Enabling bookmarks & split-compare, using them, then disabling clears both cleanly.
        w.apply_all(
            vec![
                Action::SetBuiltinEnabled("drin.bookmarks".into(), true),
                Action::SetBuiltinEnabled("drin.split-compare".into(), true),
            ],
            &mut sh,
        );
        w.debug_run(Command::ToggleBookmark, &mut sh);
        w.debug_run(Command::ToggleSplitEditor, &mut sh);
        assert!(!w.tab().bookmarks.is_empty());
        assert!(w.split_editor);
        w.apply_all(
            vec![
                Action::SetBuiltinEnabled("drin.bookmarks".into(), false),
                Action::SetBuiltinEnabled("drin.split-compare".into(), false),
            ],
            &mut sh,
        );
        assert!(w.tab().bookmarks.is_empty(), "disabling bookmarks clears existing marks");
        assert!(!w.split_editor, "disabling split-compare closes split view");
    });

    formats::registry::set_disabled([]);
}

#[test]
fn qa_huge_single_line_ctrl_d_stays_bounded_and_utf8_safe() {
    let _serial = perfkit::serial();
    let unit = "αβγ_target_123 ";
    let huge = unit.repeat(120_000); // ~2.2 MB single line with multibyte UTF-8
    let mut settings = Settings::default();
    let mut w = make_window();
    w.tabs[0].replace_text(&huge);
    assert!(w.tabs[0].is_large());

    // Place caret at a mid-character UTF-8 byte offset inside the word!
    w.tabs[0].caret = 1..1;
    with_sh!(settings, sh, {
        let ((), stats) = perfkit::measure(|| {
            w.debug_run(Command::SelectNextOccurrence, &mut sh);
        });
        assert!(stats.peak_extra < 64 * 1024, "Ctrl+D on 2.2 MB single line allocated {} B", stats.peak_extra);
        let sel = w.tabs[0].pending_select.clone().expect("word selected");
        assert_eq!(w.tabs[0].doc.buffer().slice_string(sel), "αβγ_target_123");
    });
}

#[test]
fn qa_dirty_close_prompts_and_closing_tabs_exits_split_editor() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let p1 = dir.path().join("a.txt");
    let p2 = dir.path().join("b.txt");
    std::fs::write(&p1, "first").unwrap();
    std::fs::write(&p2, "second").unwrap();

    let mut settings = all_builtins_enabled();
    let mut w = make_window();
    with_sh!(settings, sh, {
        w.apply_all(vec![Action::OpenPath(p1.clone()), Action::OpenPath(p2.clone())], &mut sh);
        w.debug_run(Command::ToggleSplitEditor, &mut sh);
        assert!(w.split_editor);

        // Dirty tab cannot be silently closed; it raises a prompt.
        w.tabs[1].replace_text("modified");
        w.apply_all(vec![Action::CloseTab(1)], &mut sh);
        assert!(w.has_prompt(), "closing dirty tab must prompt instead of losing text");
        assert_eq!(w.tabs.len(), 2);

        // Saving clears dirty; closing then succeeds and turns off split_editor when < 2 tabs remain.
        assert_eq!(w.tabs[1].save(false), SaveOutcome::Saved);
        w.apply_all(vec![Action::CloseTab(1)], &mut sh);
        assert_eq!(w.tabs.len(), 1);
        assert!(!w.split_editor, "split_editor turns off automatically when only 1 tab remains");
    });

    formats::registry::set_disabled([]);
}

#[test]
fn qa_hostile_files_malformed_formats_and_bad_regex_never_panic() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let mut settings = all_builtins_enabled();
    let mut w = make_window();

    let cases: &[(&str, &[u8])] = &[
        ("bad.json", b"{\"unclosed\": [1, 2, \xFF\xFE\0"),
        ("bad.csv", b"\"unclosed quote,col2\n\0\xFF,b"),
        ("bad.toml", b"[broken\nkey = ===\n"),
        ("bad.yaml", b"a: [1, 2\n  b: : :"),
        ("bad.html", b"<div><script>alert(1)</script><unclosed"),
        ("bad.ini", b"[sec\n=value\n\0"),
        ("bad.md", b"# <script>xss</script>\n```\nunclosed code"),
    ];

    with_sh!(settings, sh, {
        for (name, bytes) in cases {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            let tab = Tab::open(&p, 1).unwrap();
            w.tabs = vec![tab];
            w.active = 0;
            w.debug_run(Command::FormatDoc, &mut sh);
            w.debug_run(Command::MinifyDoc, &mut sh);
            let _ = w.tab_mut().preview();
            w.debug_run(Command::ExportHtml, &mut sh);
            w.find.query.pattern = "[unclosed(".into();
            w.find.query.use_regex = true;
            w.apply_all(vec![Action::FindStep { forward: true }, Action::ReplaceAll], &mut sh);
        }
    });

    formats::registry::set_disabled([]);
}
