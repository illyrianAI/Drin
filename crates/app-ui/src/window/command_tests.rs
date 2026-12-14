//! Every command and action, applied to real windows: invariants hold and each option changes only what it names.

use super::EditorWindow;
use crate::{
    actions::Action,
    commands::{self, Command, Menu},
    shared::Shared,
    tab::Tab,
};
use app_io::Settings;
use std::collections::HashSet;

fn window(tabs: usize) -> EditorWindow {
    formats::registry::set_disabled([]);
    let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
    for i in 1..tabs {
        w.tabs.push(Tab::untitled(i as u32 + 1));
    }
    w
}

macro_rules! with_shared {
    ($w:ident, $settings:ident, $spawn:ident, $sh:ident, $body:block) => {{
        let mut $spawn = Vec::new();
        let mut $sh = Shared {
            settings: &mut $settings,
            spawn: &mut $spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        $body
    }};
}

/// Exhaustive on purpose: adding a `Command` without updating this (and the table) fails to compile.
fn index(c: Command) -> usize {
    use Command::*;
    match c {
        NewTab => 0,
        NewWindow => 1,
        Open => 2,
        OpenReadOnly => 47,
        Save => 3,
        SaveAs => 4,
        SaveAll => 5,
        ReloadFile => 6,
        CloseTab => 7,
        NextTab => 8,
        PrevTab => 9,
        Undo => 10,
        Redo => 11,
        Find => 12,
        Replace => 13,
        FindNext => 14,
        FindPrev => 15,
        GotoLine => 16,
        GotoBracket => 48,
        SortJsonKeys => 49,
        FormatDoc => 17,
        MinifyDoc => 18,
        TogglePreview => 19,
        ToggleWrap => 20,
        ToggleLineNumbers => 21,
        ToggleTheme => 22,
        ZoomIn => 23,
        ZoomOut => 24,
        ZoomReset => 25,
        Palette => 26,
        OpenFolder => 27,
        ToggleSidebar => 28,
        FindInFiles => 29,
        ToggleFocus => 30,
        ClearUndo => 31,
        ToggleSmartTyping => 44,
        CompareDisk => 45,
        CompareTab => 46,
        DuplicateLine => 32,
        MoveLineUp => 33,
        MoveLineDown => 34,
        DeleteLine => 35,
        JoinLines => 36,
        ToggleComment => 37,
        Indent => 38,
        Unindent => 39,
        InstallExtension => 50,
        ShowExtensions => 51,
        ShowExtensionLog => 52,
        LoadDevExtension => 53,
        ReloadDevExtensions => 54,
        InsertSnippet => 55,
        Complete => 56,
        SpellSuggest => 57,
        ToggleSpellCheck => 58,
        Settings => 59,
        MoveTabLeft => 60,
        MoveTabRight => 61,
        QuickOpen => 62,
        ReopenClosedTab => 63,
        TogglePinTab => 64,
        ToggleWhitespace => 69,
        ToggleBookmark => 70,
        NextBookmark => 71,
        PrevBookmark => 72,
        ExportHtml => 73,
        ToggleSplitEditor => 74,
        SelectNextOccurrence => 75,
        GitShowChanges => 76,
        GitRefresh => 77,
        GitStageFile => 78,
        GitUnstageFile => 79,
        GitBlameLine => 80,
        GitNextHunk => 81,
        GitPrevHunk => 82,
        CloseFolder => 83,
        CloseWindow => 84,
        Quit => 85,
        Cut => 86,
        Copy => 87,
        Paste => 88,
        SelectAll => 89,
        ShowExplorer => 90,
        ShowOutline => 91,
        ToggleSecondarySidebar => 92,
        ToggleBottomPanel => 93,
        ToggleSidebarSide => 94,
        ToggleBreadcrumbs => 95,
        ToggleActivityBar => 96,
        ToggleStatusBar => 97,
        ShowProblems => 98,
        ResetWorkbenchLayout => 99,
        GoBack => 100,
        GoForward => 101,
        GoToSymbol => 102,
        ToggleTerminal => 103,
        NewTerminal => 104,
        SplitTerminal => 105,
        KillTerminal => 106,
        ClearTerminal => 107,
        NextTerminal => 108,
        PrevTerminal => 109,
        FocusTerminal => 110,
        ToggleBottomPanelMaximize => 111,
        ExpandSelection => 112,
        ShrinkSelection => 113,
        ToggleCenteredLayout => 114,
        ToggleFold => 115,
        FoldAll => 116,
        UnfoldAll => 117,
        InsertLineBelow => 118,
        InsertLineAbove => 119,
        ToggleAgent => 120,
        AgentInlineEdit => 121,
        AgentNewThread => 122,
        AgentSummarize => 123,
        AgentRewriteSelection => 124,
        AgentExplainSelection => 125,
        AgentDraft => 126,
        ExportPdf => 127,
        ExportDocx => 128,
        ExportMarkdown => 129,
        ConvertToMarkdownTab => 130,
        // Contributed at runtime, never in the static table.
        Extension(_) => usize::MAX,
        Snippet(_) => usize::MAX - 1,
    }
}

#[test]
fn the_command_table_lists_every_command_and_the_menus_partition_it() {
    let listed: HashSet<usize> = commands::ALL.iter().map(|i| index(i.command)).collect();
    assert_eq!(listed.len(), commands::ALL.len(), "no duplicates");
    assert_eq!(listed.len(), 123, "every command variant is in the table");
    assert!(!listed.contains(&usize::MAX) && !listed.contains(&(usize::MAX - 1)), "extension commands are dynamic");
    let in_menus: usize = Menu::ALL.iter().map(|m| commands::in_menu(*m).count()).sum();
    assert_eq!(in_menus, commands::ALL.len(), "each command is in exactly one menu");
    assert!(commands::ALL.iter().all(|i| !i.label.is_empty()));
    assert!(Menu::ALL.iter().all(|m| !m.label().is_empty()));
}

#[test]
fn every_command_keeps_the_window_consistent_with_one_and_three_tabs() {
    for tabs in [1, 3] {
        for info in commands::ALL {
            let mut w = window(tabs);
            let mut settings = Settings::default();
            with_shared!(w, settings, spawn, sh, {
                w.run(info.command, &mut sh);
            });
            assert!(!w.tabs.is_empty(), "{:?} left no tab", info.command);
            assert!(w.active < w.tabs.len(), "{:?} left a dangling active index", info.command);
        }
    }
}

#[test]
fn matching_bracket_navigation_moves_only_the_caret() {
    let mut w = window(1);
    w.tab_mut().replace_text("{a}");
    w.tab_mut().doc.mark_saved();
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.run(Command::GotoBracket, &mut sh);
    });
    assert_eq!(w.tab().pending_select, Some(2..2));
    assert!(!w.tab().is_dirty());
    assert_eq!(w.tab().text(), "{a}");
}

#[test]
fn view_toggles_flip_only_their_own_setting() {
    let before = Settings::default();
    type Read = fn(&Settings) -> bool;
    let cases: [(Command, Read); 4] = [
        (Command::ToggleWrap, |s| s.word_wrap),
        (Command::ToggleLineNumbers, |s| s.line_numbers),
        (Command::ToggleTheme, |s| s.dark_mode),
        (Command::ToggleSidebar, |s| s.show_sidebar),
    ];
    for (cmd, read) in cases {
        let mut w = window(1);
        let mut settings = before.clone();
        with_shared!(w, settings, spawn, sh, {
            w.run(cmd, &mut sh);
        });
        assert_ne!(read(&settings), read(&before), "{cmd:?} flips its setting");
        let flipped = [
            settings.word_wrap != before.word_wrap,
            settings.line_numbers != before.line_numbers,
            settings.dark_mode != before.dark_mode,
            settings.show_sidebar != before.show_sidebar,
        ];
        assert_eq!(flipped.iter().filter(|f| **f).count(), 1, "{cmd:?} touched more than one setting");
        let mut again = settings.clone();
        with_shared!(w, again, spawn2, sh2, {
            w.run(cmd, &mut sh2);
        });
        assert_eq!(again, before, "{cmd:?} twice is a no-op");
    }
}

#[test]
fn toggle_preview_cycles_active_tab_view_mode_without_touching_settings() {
    use app_io::editor_settings::ViewMode;
    formats::registry::set_disabled([]);
    let mut w = window(1);
    w.tab_mut().format = formats::registry::by_id("json").unwrap();
    w.tab_mut().replace_text("{\"a\": 1}");
    let before = Settings::default();
    let mut settings = before.clone();
    assert_eq!(w.tab().view_mode, ViewMode::Edit);
    with_shared!(w, settings, spawn, sh, {
        w.run(Command::TogglePreview, &mut sh);
        assert_eq!(w.tab().view_mode, ViewMode::Split);
        w.run(Command::TogglePreview, &mut sh);
        assert_eq!(w.tab().view_mode, ViewMode::Preview);
        w.run(Command::TogglePreview, &mut sh);
        assert_eq!(w.tab().view_mode, ViewMode::Edit);
    });
    assert_eq!(settings, before);
}

#[test]
fn zoom_steps_clamps_and_resets() {
    let mut w = window(1);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.run(Command::ZoomIn, &mut sh);
        assert!((sh.settings.ui_zoom - 1.1).abs() < 0.001);
        for _ in 0..200 {
            w.run(Command::ZoomIn, &mut sh);
        }
        assert!((sh.settings.ui_zoom - app_io::settings::MAX_UI_ZOOM).abs() < 0.001);
        for _ in 0..200 {
            w.run(Command::ZoomOut, &mut sh);
        }
        assert!((sh.settings.ui_zoom - app_io::settings::MIN_UI_ZOOM).abs() < 0.001);
        sh.settings.font_size = app_io::settings::MIN_FONT_SIZE;
        w.run(Command::ZoomReset, &mut sh);
        assert!((sh.settings.ui_zoom - app_io::settings::DEFAULT_UI_ZOOM).abs() < 0.001);
        assert!((sh.settings.font_size - app_io::settings::DEFAULT_FONT_SIZE).abs() < 0.001);
    });
}

#[test]
fn new_tab_new_window_and_tab_cycling() {
    let mut w = window(1);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.run(Command::NewTab, &mut sh);
        assert_eq!((w.tabs.len(), w.active), (1, 0), "Welcome reuses its empty document");
        w.run(Command::NewTab, &mut sh);
        w.run(Command::NewTab, &mut sh);
        assert_eq!((w.tabs.len(), w.active), (3, 2));
        w.run(Command::NextTab, &mut sh);
        assert_eq!(w.active, 0, "next wraps around");
        w.run(Command::PrevTab, &mut sh);
        assert_eq!(w.active, 2, "previous wraps around");
        w.run(Command::NewWindow, &mut sh);
        assert_eq!(sh.spawn.len(), 1);
        w.run(Command::FindInFiles, &mut sh);
        assert!(sh.settings.show_sidebar);
        w.run(Command::ToggleFocus, &mut sh);
        w.run(Command::Palette, &mut sh);
        w.run(Command::GotoLine, &mut sh);
        assert!(w.has_prompt());
    });
}

#[test]
fn undo_redo_and_format_commands_act_on_the_active_tab_only() {
    let mut w = window(2);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.tabs[0].format = formats::registry::by_id("json").unwrap();
        w.tabs[0].replace_text("{\"a\":1,\"b\":[1,2]}");
        w.tabs[1].replace_text("other");
        w.active = 0;
        w.run(Command::FormatDoc, &mut sh);
        assert!(w.tabs[0].text().contains("\n  \"a\": 1"), "formatted");
        w.run(Command::Undo, &mut sh);
        assert_eq!(w.tabs[0].text(), "{\"a\":1,\"b\":[1,2]}");
        w.run(Command::Redo, &mut sh);
        w.run(Command::MinifyDoc, &mut sh);
        assert_eq!(w.tabs[0].text(), "{\"a\":1,\"b\":[1,2]}");
        assert_eq!(w.tabs[1].text(), "other", "the other tab is untouched");
        w.active = 1;
        w.run(Command::FormatDoc, &mut sh); // plain text cannot be minified: a message, not a crash
        w.run(Command::MinifyDoc, &mut sh);
    });
}

#[test]
fn find_commands_open_the_bar_and_step_without_a_pattern() {
    let mut w = window(1);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        for c in [Command::Find, Command::Replace, Command::FindNext, Command::FindPrev] {
            w.run(c, &mut sh);
        }
        assert!(w.find.visible);
    });
}

#[test]
fn actions_activate_clamp_close_and_set_formats() {
    let mut w = window(3);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.apply_all(vec![Action::Activate(99)], &mut sh);
        assert_eq!(w.active, 2, "an out-of-range index is clamped");
        w.apply_all(vec![Action::SetFormat("json".into()), Action::SetFormat("no-such-format".into())], &mut sh);
        assert_eq!(w.tab().format.id(), "json");
        w.apply_all(vec![Action::CloseTab(0), Action::CloseTab(0), Action::CloseTab(0), Action::CloseTab(0)], &mut sh);
        assert_eq!(w.tabs.len(), 1, "closing everything leaves one fresh tab");
        w.apply_all(vec![Action::JumpToDiagnostic, Action::ReloadActive, Action::KeepMineActive], &mut sh);
        w.apply_all(vec![Action::ReplaceCurrent, Action::ReplaceAll, Action::FindStep { forward: true }], &mut sh);
        w.apply_all(vec![Action::OpenPathInNewWindow("/x".into())], &mut sh);
        assert_eq!(sh.spawn.len(), 1);
    });
}

#[test]
fn opening_a_result_selects_it_only_in_the_tab_that_was_opened() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hit.txt");
    std::fs::write(&file, "find me here").unwrap();
    let mut w = window(1);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.tabs[0].replace_text("keep this tab quiet");
        w.apply_all(vec![Action::OpenAt(dir.path().join("missing.txt"), 3..5)], &mut sh);
        assert!(w.tab().pending_select.is_none(), "a failed open must not move the selection of another tab");
        w.apply_all(vec![Action::OpenAt(file.clone(), 5..7)], &mut sh);
        assert_eq!(w.tab().path(), app_io::files::canonicalize_clean(&file).ok().as_deref());
        assert_eq!(w.tab().pending_select, Some(5..7));
    });
}

#[test]
fn regression_last_untitled_close_returns_to_welcome_and_new_tab_reuses_placeholder() {
    let _serial = perfkit::serial();
    let mut w = window(1);
    w.page = None;
    w.welcome_dismissed = true;
    w.request_close_tab(0);
    assert_eq!(w.page, Some(super::Page::Welcome));
    assert!(!w.welcome_dismissed);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        w.run(Command::NewTab, &mut sh);
    });
    assert_eq!(w.tabs.len(), 1);
    assert!(w.page.is_none());
    w.tab_mut().replace_text("keep my text");
    w.request_close_tab(0);
    assert!(w.prompt.is_some());
    assert_eq!(w.tab().text(), "keep my text");
    // The same transition applies after an explicit discard, including a recovered tab over the placeholder.
    w.prompt = None;
    w.remove_tab(0);
    assert!(w.restore_entry(
        app_io::recovery::Entry { id: "r".into(), original: None, bytes: b"recovered".to_vec(), native_codec: None },
        0
    ));
    w.remove_tab(1);
    assert_eq!(w.page, Some(super::Page::Welcome));
}

#[test]
fn closing_untitled_with_a_file_still_open_keeps_the_file_visible() {
    let _serial = perfkit::serial();
    for file_index in [0, 1] {
        let mut w = window(2);
        w.tabs[file_index].replace_text("preserve this file text");
        w.tabs[file_index].doc.path = Some("kept.txt".into());
        w.tabs[file_index].doc.mark_saved();
        let uid = w.tabs[file_index].uid;
        w.page = None;
        w.active = 1 - file_index;
        w.request_close_tab(1 - file_index);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.active, 0);
        assert_eq!(w.tab().uid, uid);
        assert_eq!(w.tab().text(), "preserve this file text");
        assert!(w.page.is_none());
        assert!(w.prompt.is_none());
    }
}

#[test]
fn hunk_navigation_steps_between_head_and_unsaved_change_hunks() {
    let mut w = window(1);
    let head = editor_core::Buffer::from_text("one\ntwo\nthree\nfour\nfive\nsix\n");
    w.tab_mut().git_head = Some((1, head));
    w.tab_mut().replace_text("one\nTWO\nTHREE\nfour\nfive\nSIX\n");
    w.tab_mut().caret = 0..0;
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        assert_eq!(w.tab_mut().hunk_lines(), vec![2, 6]);
        w.run(Command::GitNextHunk, &mut sh);
        assert_eq!(w.tab().caret_pos().line, 2);
        w.run(Command::GitNextHunk, &mut sh);
        assert_eq!(w.tab().caret_pos().line, 6);
        w.run(Command::GitNextHunk, &mut sh);
        assert_eq!(w.tab().caret_pos().line, 2);
        w.run(Command::GitPrevHunk, &mut sh);
        assert_eq!(w.tab().caret_pos().line, 6);
    });
}

#[test]
fn back_and_forward_navigate_across_tabs_and_line_jumps() {
    let mut w = window(2);
    w.page = None;
    w.tabs[0].replace_text("l1\nl2\nl3\nl4\nl5\n");
    w.tabs[1].replace_text("a\nb\nc\n");
    w.active = 0;
    w.tabs[0].caret = 0..0;
    w.track_nav_caret();
    assert!(!w.can_go_back());
    assert!(!w.can_go_forward());

    // Jumping >= 2 lines within the same tab records navigation history.
    w.tabs[0].caret = 12..12; // line 5
    w.track_nav_caret();
    assert!(w.can_go_back());
    assert!(!w.can_go_forward());

    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        // Switching tabs records the previous tab location.
        w.apply_all(vec![Action::Activate(1)], &mut sh);
        assert_eq!(w.active, 1);
        assert!(w.can_go_back());

        // Go Back returns to tab 0 line 5, then tab 0 line 1.
        w.run(Command::GoBack, &mut sh);
        assert_eq!(w.active, 0);
        assert_eq!(w.tab().caret, 12..12);
        assert!(w.can_go_forward());

        w.run(Command::GoBack, &mut sh);
        assert_eq!(w.active, 0);
        assert_eq!(w.tab().caret, 0..0);
        assert!(!w.can_go_back());
        assert!(w.can_go_forward());

        // Go Forward steps back through tab 0 line 5 -> tab 1.
        w.run(Command::GoForward, &mut sh);
        assert_eq!(w.active, 0);
        assert_eq!(w.tab().caret, 12..12);

        w.run(Command::GoForward, &mut sh);
        assert_eq!(w.active, 1);
        assert!(!w.can_go_forward());
    });
}

#[test]
fn untitled_tabs_always_reuse_lowest_available_number_starting_at_one() {
    let mut w = window(1);
    w.page = None;
    w.welcome_dismissed = true;
    assert_eq!(w.tabs[0].untitled_n, 1);
    let mut settings = Settings::default();
    with_shared!(w, settings, spawn, sh, {
        // Closing the only untitled tab and opening a new one starts back at Untitled 1.
        w.request_close_tab(0);
        assert_eq!(w.page, Some(super::Page::Welcome));
        w.run(Command::NewTab, &mut sh);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.tabs[0].untitled_n, 1);

        // Opening a second tab gets Untitled 2; closing Untitled 1 lets the next tab reuse 1.
        w.run(Command::NewTab, &mut sh);
        assert_eq!(w.tabs[1].untitled_n, 2);
        w.request_close_tab(0);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.tabs[0].untitled_n, 2);
        w.run(Command::NewTab, &mut sh);
        assert_eq!(w.tabs[1].untitled_n, 1);
    });
}

#[test]
fn retry_save_targets_the_failed_tab_even_after_switch_or_close() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let mut w = window(2);
    let mut settings = Settings::default();
    let path = dir.path().join("retry.txt");
    let other = dir.path().join("active.txt");
    for (index, file) in [&path, &other].into_iter().enumerate() {
        std::fs::write(file, "old").unwrap();
        w.tabs[index] = Tab::open(file, index as u32 + 1).unwrap();
        w.tabs[index].replace_text("edited");
    }
    let uid = w.tabs[0].uid;
    w.set_save_failure(uid, "failed".into(), false);
    w.active = 1;
    with_shared!(w, settings, spawn, sh, {
        w.apply_all(vec![Action::RetrySave { uid, save_as: false }], &mut sh);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited");
        assert!(w.notice.is_none());
        w.remove_tab(0);
        w.apply_all(vec![Action::RetrySave { uid, save_as: false }], &mut sh);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "old");
        assert!(w.tab().is_dirty());
    });
}

#[test]
fn changing_save_options_during_a_write_preserves_the_newer_revision() {
    let _serial = perfkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("save.txt");
    let mut w = window(1);
    let mut settings = Settings::default();
    std::fs::write(&path, "old\n").unwrap();
    w.tabs[0] = Tab::open(&path, 1).unwrap();
    with_shared!(w, settings, spawn, sh, {
        for action in [
            Action::SetEncoding(editor_core::TextEncoding::Utf16Le),
            Action::SetLineEnding(editor_core::LineEnding::CrLf),
        ] {
            let req = w.tab_mut().prepare_save(false).unwrap();
            let revision = w.tab().revision;
            w.apply_all(vec![action.clone(), action], &mut sh);
            assert_eq!(w.tab().revision, revision + 1);
            assert_eq!(w.tab_mut().complete_save(req.write()), crate::tab::SaveOutcome::SavedOlderRevision);
            assert!(w.tab().is_dirty());
        }
        assert!(w.save_tab(0, false, &mut sh));
        assert_eq!(std::fs::read(&path).unwrap(), b"\xff\xfeo\0l\0d\0\r\0\n\0");
    });
}

#[test]
fn native_commands_cannot_change_a_hidden_text_buffer_and_trimming_is_one_edit() {
    let _serial = perfkit::serial();
    let mut w = window(1);
    let mut settings = Settings::default();
    w.tab_mut().native_doc = Some(crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(
        doc_codecs::rich::RichDoc::from_markdown("original"),
    )));
    let rev = w.tab().revision;
    with_shared!(w, settings, spawn, sh, {
        w.run(Command::InsertLineBelow, &mut sh);
        w.apply_all(vec![Action::SetEncoding(editor_core::TextEncoding::Utf16Le)], &mut sh);
        assert!(!w.tab_mut().insert_snippet("oops"));
        assert!(!w.tab_mut().apply_extension_edit(0..0, "oops"));
        assert_eq!(w.tab().revision, rev);
        assert!(w.tab().doc.buffer().is_empty());
        assert!(!w.tab().is_dirty());
        w.tab_mut().native_doc = None;
        w.tab_mut().replace_text("trim  ");
        let rev = w.tab().revision;
        assert!(w.tab_mut().trim_trailing());
        assert_eq!(w.tab().text(), "trim");
        assert_eq!(w.tab().revision, rev + 1);
        w.run(Command::ReloadFile, &mut sh);
        assert!(w.tab().external.is_none());
    });
}

#[test]
fn recovered_text_uses_decoded_bytes_for_admission() {
    let _serial = perfkit::serial();
    let mut w = window(1);
    let mut bytes = Vec::with_capacity(66);
    bytes.extend([0xff, 0xfe]);
    bytes.extend("\u{754c}".repeat(32).encode_utf16().flat_map(u16::to_le_bytes));
    let entry = app_io::recovery::Entry { id: "r".into(), original: None, bytes, native_codec: None };
    let other = super::files::DOCUMENT_BUDGET - w.document_bytes() - 68;
    assert!(!w.restore_entry(entry, other));
    assert_eq!(w.tabs.len(), 1);
}

#[test]
fn mru_skips_closed_and_duplicate_entries_and_orders_new_tabs_after_recent_ones() {
    let _serial = perfkit::serial();
    let mut w = window(4);
    w.active = 1;
    w.mru_tabs = vec![w.tabs[3].uid, w.tabs[1].uid, u64::MAX, w.tabs[3].uid];
    assert_eq!(w.mru_ordered_indices(), [1, 3, 0, 2]);
}
