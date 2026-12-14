//! Every user action in one table: drives menus, shortcuts and the command palette.

use egui::{Key, KeyboardShortcut, Modifiers};
#[cfg(test)]
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewTab,
    NewWindow,
    Open,
    OpenReadOnly,
    Save,
    SaveAs,
    SaveAll,
    ReloadFile,
    CloseTab,
    CloseFolder,
    CloseWindow,
    Quit,
    ReopenClosedTab,
    TogglePinTab,
    NextTab,
    PrevTab,
    MoveTabLeft,
    MoveTabRight,
    QuickOpen,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    Replace,
    FindNext,
    FindPrev,
    GotoLine,
    GotoBracket,
    FormatDoc,
    MinifyDoc,
    SortJsonKeys,
    TogglePreview,
    ExportHtml,
    ExportPdf,
    ExportDocx,
    ExportMarkdown,
    ConvertToMarkdownTab,
    ToggleSplitEditor,
    SelectNextOccurrence,
    ToggleWrap,
    ToggleLineNumbers,
    ToggleWhitespace,
    ToggleBookmark,
    NextBookmark,
    PrevBookmark,
    ToggleTheme,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Palette,
    ShowExplorer,
    ShowOutline,
    OpenFolder,
    ToggleSidebar,
    ToggleSecondarySidebar,
    ToggleBottomPanel,
    ToggleSidebarSide,
    ToggleBreadcrumbs,
    ToggleActivityBar,
    ToggleStatusBar,
    ShowProblems,
    ResetWorkbenchLayout,
    GoBack,
    GoForward,
    GoToSymbol,
    FindInFiles,
    ToggleFocus,
    ClearUndo,
    ToggleSmartTyping,
    CompareDisk,
    CompareTab,
    DuplicateLine,
    MoveLineUp,
    MoveLineDown,
    DeleteLine,
    InsertLineBelow,
    InsertLineAbove,
    JoinLines,
    ToggleComment,
    Indent,
    Unindent,
    InstallExtension,
    ShowExtensions,
    ShowExtensionLog,
    LoadDevExtension,
    ReloadDevExtensions,
    InsertSnippet,
    Complete,
    SpellSuggest,
    ToggleSpellCheck,
    Settings,
    GitShowChanges,
    GitRefresh,
    GitStageFile,
    GitUnstageFile,
    GitBlameLine,
    GitNextHunk,
    GitPrevHunk,
    ToggleTerminal,
    NewTerminal,
    SplitTerminal,
    KillTerminal,
    ClearTerminal,
    NextTerminal,
    PrevTerminal,
    FocusTerminal,
    ToggleBottomPanelMaximize,
    ExpandSelection,
    ShrinkSelection,
    ToggleCenteredLayout,
    ToggleFold,
    FoldAll,
    UnfoldAll,
    ToggleAgent,
    AgentInlineEdit,
    AgentNewThread,
    AgentSummarize,
    AgentRewriteSelection,
    AgentExplainSelection,
    AgentDraft,
    /// A command contributed by an extension (its handle in the extension command table; never in `ALL`).
    Extension(u32),
    /// A snippet contributed by an extension (its handle in the snippet table; never in `ALL`).
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    Snippet(u32),
}

impl Command {
    /// Commands that operate on the source rope or its caret, never on a native document model.
    pub(crate) fn requires_source_text(self) -> bool {
        matches!(
            self,
            Command::DuplicateLine
                | Command::MoveLineUp
                | Command::MoveLineDown
                | Command::DeleteLine
                | Command::InsertLineBelow
                | Command::InsertLineAbove
                | Command::JoinLines
                | Command::ToggleComment
                | Command::Indent
                | Command::Unindent
                | Command::FormatDoc
                | Command::MinifyDoc
                | Command::SortJsonKeys
                | Command::SelectNextOccurrence
                | Command::ExpandSelection
                | Command::ShrinkSelection
                | Command::ToggleFold
                | Command::FoldAll
                | Command::UnfoldAll
                | Command::Snippet(_)
                | Command::Extension(_)
                | Command::ToggleBookmark
                | Command::NextBookmark
                | Command::PrevBookmark
                | Command::GotoLine
                | Command::GotoBracket
                | Command::Complete
                | Command::SpellSuggest
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    File,
    Edit,
    Selection,
    View,
    Go,
}

impl Menu {
    pub const ALL: [Menu; 5] = [Menu::File, Menu::Edit, Menu::Selection, Menu::View, Menu::Go];

    pub fn label(self) -> &'static str {
        match self {
            Menu::File => "File",
            Menu::Edit => "Edit",
            Menu::Selection => "Selection",
            Menu::View => "View",
            Menu::Go => "Go",
        }
    }
}

pub struct CommandInfo {
    pub command: Command,
    pub label: &'static str,
    pub menu: Menu,
    pub shortcut: Option<KeyboardShortcut>,
}

const CMD: Modifiers = Modifiers::COMMAND;
const CMD_SHIFT: Modifiers = Modifiers { command: true, shift: true, ..Modifiers::NONE };
const CMD_ALT: Modifiers = Modifiers { command: true, alt: true, ..Modifiers::NONE };

const fn entry(command: Command, label: &'static str, menu: Menu, shortcut: Option<(Modifiers, Key)>) -> CommandInfo {
    let shortcut = match shortcut {
        Some((m, k)) => Some(KeyboardShortcut::new(m, k)),
        None => None,
    };
    CommandInfo { command, label, menu, shortcut }
}

use Command as C;
use Menu as M;

pub const ALL: &[CommandInfo] = &[
    // File
    entry(C::NewTab, "New Tab", M::File, Some((CMD, Key::N))),
    entry(C::NewWindow, "New Window", M::File, Some((CMD_SHIFT, Key::N))),
    entry(C::Open, "Open…", M::File, Some((CMD, Key::O))),
    entry(C::OpenFolder, "Open Folder…", M::File, Some((CMD_SHIFT, Key::O))),
    entry(C::OpenReadOnly, "Open Read-Only (Huge File)…", M::File, None),
    entry(C::Save, "Save", M::File, Some((CMD, Key::S))),
    entry(C::SaveAs, "Save As…", M::File, Some((CMD_SHIFT, Key::S))),
    entry(C::SaveAll, "Save All", M::File, Some((CMD_ALT, Key::S))),
    entry(C::ReloadFile, "Reload from Disk", M::File, Some((Modifiers::NONE, Key::F5))),
    entry(C::CompareDisk, "Compare with File on Disk", M::File, None),
    entry(C::CompareTab, "Compare with Next Tab", M::File, None),
    entry(C::ExportHtml, "Export Preview as HTML…", M::File, None),
    entry(C::ExportPdf, "Export as PDF…", M::File, None),
    entry(C::ExportDocx, "Export as Word (.docx)…", M::File, None),
    entry(C::ExportMarkdown, "Export as Markdown…", M::File, None),
    entry(C::ConvertToMarkdownTab, "Convert to Editable Markdown Tab", M::File, None),
    entry(C::Settings, "Settings…", M::File, Some((CMD, Key::Comma))),
    entry(C::CloseTab, "Close Tab", M::File, Some((CMD, Key::W))),
    entry(C::CloseFolder, "Close Folder", M::File, None),
    entry(C::CloseWindow, "Close Window", M::File, Some((CMD_SHIFT, Key::W))),
    entry(C::Quit, "Quit", M::File, Some((CMD, Key::Q))),
    // Edit
    entry(C::Undo, "Undo", M::Edit, Some((CMD, Key::Z))),
    entry(C::Redo, "Redo", M::Edit, Some((CMD_SHIFT, Key::Z))),
    entry(C::ClearUndo, "Clear Undo History", M::Edit, None),
    entry(C::Cut, "Cut", M::Edit, None),
    entry(C::Copy, "Copy", M::Edit, None),
    entry(C::Paste, "Paste", M::Edit, None),
    entry(C::Find, "Find…", M::Edit, Some((CMD, Key::F))),
    entry(C::Replace, "Replace…", M::Edit, Some((CMD, Key::H))),
    entry(C::FindNext, "Find Next", M::Edit, Some((Modifiers::NONE, Key::F3))),
    entry(C::FindPrev, "Find Previous", M::Edit, Some((Modifiers::SHIFT, Key::F3))),
    entry(C::FindInFiles, "Find in Files…", M::Edit, Some((CMD_SHIFT, Key::H))),
    entry(C::ToggleComment, "Toggle Line Comment", M::Edit, Some((CMD, Key::Slash))),
    entry(C::Indent, "Indent Lines", M::Edit, None),
    entry(C::Unindent, "Unindent Lines", M::Edit, None),
    entry(C::FormatDoc, "Format Document", M::Edit, Some((CMD_SHIFT, Key::F))),
    entry(C::MinifyDoc, "Minify Document", M::Edit, Some((CMD_SHIFT, Key::M))),
    entry(C::SortJsonKeys, "Sort JSON Keys", M::Edit, None),
    entry(C::ToggleSmartTyping, "Toggle Smart Typing", M::Edit, None),
    entry(C::InsertSnippet, "Insert Snippet…", M::Edit, None),
    entry(C::Complete, "Complete Word", M::Edit, Some((Modifiers::CTRL, Key::Space))),
    entry(C::SpellSuggest, "Spelling: Suggestions…", M::Edit, Some((Modifiers::CTRL, Key::Period))),
    entry(C::ToggleSpellCheck, "Toggle Spell Check", M::Edit, None),
    entry(C::GitStageFile, "Git: Stage Current File", M::Edit, None),
    entry(C::GitUnstageFile, "Git: Unstage Current File", M::Edit, None),
    entry(C::AgentInlineEdit, "Agent: Inline Edit…", M::Edit, Some((CMD, Key::K))),
    entry(C::AgentSummarize, "Agent: Summarize Document", M::Edit, None),
    entry(C::AgentRewriteSelection, "Agent: Rewrite Selection", M::Edit, None),
    entry(C::AgentExplainSelection, "Agent: Explain Selection", M::Edit, None),
    entry(C::AgentDraft, "Agent: Draft Document…", M::Edit, None),
    // Selection
    entry(C::SelectAll, "Select All", M::Selection, None),
    entry(C::SelectNextOccurrence, "Select Next Occurrence", M::Selection, Some((CMD, Key::D))),
    entry(
        C::ExpandSelection,
        "Expand Selection",
        M::Selection,
        Some((Modifiers { alt: true, shift: true, ..Modifiers::NONE }, Key::ArrowRight)),
    ),
    entry(
        C::ShrinkSelection,
        "Shrink Selection",
        M::Selection,
        Some((Modifiers { alt: true, shift: true, ..Modifiers::NONE }, Key::ArrowLeft)),
    ),
    entry(C::DuplicateLine, "Duplicate Line", M::Selection, Some((CMD_SHIFT, Key::D))),
    entry(C::MoveLineUp, "Move Line Up", M::Selection, Some((Modifiers::ALT, Key::ArrowUp))),
    entry(C::MoveLineDown, "Move Line Down", M::Selection, Some((Modifiers::ALT, Key::ArrowDown))),
    entry(C::DeleteLine, "Delete Line", M::Selection, Some((CMD_SHIFT, Key::K))),
    entry(C::InsertLineBelow, "Insert Line Below", M::Selection, Some((CMD, Key::Enter))),
    entry(C::InsertLineAbove, "Insert Line Above", M::Selection, Some((CMD_SHIFT, Key::Enter))),
    entry(C::JoinLines, "Join Lines", M::Selection, Some((CMD, Key::J))),
    // View
    entry(C::Palette, "Command Palette…", M::View, Some((CMD, Key::P))),
    entry(C::ShowExplorer, "Explorer", M::View, None),
    entry(C::ShowOutline, "Outline", M::View, None),
    entry(C::GitShowChanges, "Git: Show Source Control", M::View, None),
    entry(C::ShowExtensions, "Extensions: Show Installed", M::View, None),
    entry(C::ShowExtensionLog, "Extensions: Show Log", M::View, None),
    entry(C::InstallExtension, "Extensions: Install from File…", M::View, None),
    entry(C::LoadDevExtension, "Developer: Load Extension…", M::View, None),
    entry(C::ReloadDevExtensions, "Developer: Reload Extensions", M::View, None),
    entry(C::ToggleFocus, "Focus Mode", M::View, Some((Modifiers::NONE, Key::F11))),
    entry(C::ToggleCenteredLayout, "Toggle Centered Layout", M::View, None),
    entry(C::ToggleFold, "Toggle Fold", M::View, Some((CMD_SHIFT, Key::OpenBracket))),
    entry(C::FoldAll, "Fold All", M::View, None),
    entry(C::UnfoldAll, "Unfold All", M::View, Some((CMD_SHIFT, Key::CloseBracket))),
    entry(C::ToggleSidebar, "Toggle Sidebar", M::View, Some((CMD, Key::B))),
    entry(C::ToggleSecondarySidebar, "Toggle Secondary Side Bar", M::View, Some((CMD_ALT, Key::B))),
    entry(C::ToggleBottomPanel, "Toggle Panel", M::View, Some((CMD_ALT, Key::J))),
    entry(C::ToggleBottomPanelMaximize, "Maximize / Restore Bottom Panel", M::View, None),
    entry(C::ToggleTerminal, "Terminal: Toggle Terminal", M::View, Some((CMD, Key::Backtick))),
    entry(C::ToggleAgent, "Agent: Toggle Panel", M::View, Some((CMD, Key::L))),
    entry(C::AgentNewThread, "Agent: New Thread", M::View, None),
    entry(C::NewTerminal, "Terminal: New Terminal", M::View, Some((CMD_SHIFT, Key::Backtick))),
    entry(C::SplitTerminal, "Terminal: Split Terminal", M::View, Some((CMD_SHIFT, Key::Num5))),
    entry(C::KillTerminal, "Terminal: Kill Active Terminal", M::View, None),
    entry(C::ClearTerminal, "Terminal: Clear", M::View, None),
    entry(C::NextTerminal, "Terminal: Focus Next Terminal", M::View, None),
    entry(C::PrevTerminal, "Terminal: Focus Previous Terminal", M::View, None),
    entry(C::FocusTerminal, "Terminal: Focus Terminal", M::View, None),
    entry(C::ToggleSidebarSide, "Move Primary Side Bar", M::View, None),
    entry(C::ToggleBreadcrumbs, "Toggle Breadcrumbs", M::View, None),
    entry(C::ToggleActivityBar, "Toggle Activity Bar", M::View, None),
    entry(C::ToggleStatusBar, "Toggle Status Bar", M::View, None),
    entry(C::ShowProblems, "Problems", M::View, None),
    entry(C::ResetWorkbenchLayout, "Reset Workbench Layout", M::View, None),
    entry(C::ToggleSplitEditor, "Toggle Split Editor", M::View, Some((CMD, Key::Backslash))),
    entry(C::TogglePreview, "Toggle Preview", M::View, Some((CMD_ALT, Key::V))),
    entry(C::ToggleWrap, "Toggle Word Wrap", M::View, Some((Modifiers::ALT, Key::Z))),
    entry(C::ToggleLineNumbers, "Toggle Line Numbers", M::View, None),
    entry(C::ToggleWhitespace, "Toggle Render Whitespace", M::View, None),
    entry(C::ToggleTheme, "Toggle Dark/Light Theme", M::View, None),
    entry(C::ZoomIn, "Zoom In", M::View, Some((CMD, Key::Equals))),
    entry(C::ZoomOut, "Zoom Out", M::View, Some((CMD, Key::Minus))),
    entry(C::ZoomReset, "Reset Zoom", M::View, Some((CMD, Key::Num0))),
    entry(C::TogglePinTab, "Pin / Unpin Tab", M::View, None),
    entry(
        C::MoveTabLeft,
        "Move Tab Left",
        M::View,
        Some((Modifiers { ctrl: true, shift: true, ..Modifiers::NONE }, Key::PageUp)),
    ),
    entry(
        C::MoveTabRight,
        "Move Tab Right",
        M::View,
        Some((Modifiers { ctrl: true, shift: true, ..Modifiers::NONE }, Key::PageDown)),
    ),
    entry(C::GitRefresh, "Git: Refresh", M::View, None),
    entry(C::GitBlameLine, "Git: Blame Current Line", M::View, None),
    // Go
    entry(C::QuickOpen, "Quick Open File…", M::Go, Some((CMD, Key::E))),
    entry(C::GoToSymbol, "Go to Symbol in Editor…", M::Go, Some((CMD_ALT, Key::O))),
    entry(C::GoBack, "Go Back", M::Go, Some((Modifiers::ALT, Key::ArrowLeft))),
    entry(C::GoForward, "Go Forward", M::Go, Some((Modifiers::ALT, Key::ArrowRight))),
    entry(C::GotoLine, "Go to Position…", M::Go, Some((CMD, Key::G))),
    entry(C::GotoBracket, "Go to Matching Bracket", M::Go, Some((CMD_SHIFT, Key::Backslash))),
    entry(C::NextTab, "Next Tab", M::Go, Some((Modifiers::CTRL, Key::PageDown))),
    entry(C::PrevTab, "Previous Tab", M::Go, Some((Modifiers::CTRL, Key::PageUp))),
    entry(C::ReopenClosedTab, "Reopen Closed Tab", M::Go, Some((CMD_SHIFT, Key::T))),
    entry(C::ToggleBookmark, "Toggle Bookmark", M::Go, Some((Modifiers::CTRL, Key::F2))),
    entry(C::NextBookmark, "Next Bookmark", M::Go, Some((Modifiers::NONE, Key::F2))),
    entry(C::PrevBookmark, "Previous Bookmark", M::Go, Some((Modifiers::SHIFT, Key::F2))),
    entry(C::GitNextHunk, "Git: Next Change Hunk", M::Go, None),
    entry(C::GitPrevHunk, "Git: Previous Change Hunk", M::Go, None),
];

/// The stable id extensions use to name a built-in command (its name in kebab case, e.g. `format-doc`).
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub fn id(command: Command) -> String {
    let name = format!("{command:?}");
    let mut id = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            id.push('-');
        }
        id.push(c.to_ascii_lowercase());
    }
    id
}

/// The built-in command with id `id`.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub fn by_id(id: &str) -> Option<Command> {
    ALL.iter().map(|i| i.command).find(|c| self::id(*c) == id)
}

pub fn in_menu(menu: Menu) -> impl Iterator<Item = &'static CommandInfo> {
    ALL.iter().filter(move |i| i.menu == menu)
}

pub fn shortcut(command: Command) -> Option<KeyboardShortcut> {
    ALL.iter().find(|i| i.command == command).and_then(|i| i.shortcut)
}

/// Shortcuts sorted most-specific first, so Ctrl+Shift+Z wins over Ctrl+Z.
#[cfg(test)]
pub fn shortcuts_by_specificity() -> &'static [(KeyboardShortcut, Command)] {
    static ORDERED: OnceLock<Vec<(KeyboardShortcut, Command)>> = OnceLock::new();
    ORDERED.get_or_init(|| {
        let mut v: Vec<_> = ALL.iter().filter_map(|i| i.shortcut.map(|s| (s, i.command))).collect();
        let weight = |m: Modifiers| [m.alt, m.shift, m.ctrl, m.command, m.mac_cmd].iter().filter(|b| **b).count();
        v.sort_by_key(|(s, _)| std::cmp::Reverse(weight(s.modifiers)));
        v
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_listed_once_and_shortcuts_unique() {
        let _serial = perfkit::serial();
        let mut seen = Vec::new();
        for i in ALL {
            assert!(!seen.contains(&i.command), "{:?} duplicated", i.command);
            seen.push(i.command);
        }
        let mut shortcuts: Vec<_> = ALL
            .iter()
            .filter_map(|i| i.shortcut)
            .map(|s| (s.modifiers.alt, s.modifiers.shift, s.modifiers.command, s.modifiers.ctrl, s.logical_key))
            .collect();
        let n = shortcuts.len();
        shortcuts.sort_by_key(|s| format!("{s:?}"));
        shortcuts.dedup();
        assert_eq!(shortcuts.len(), n, "duplicate shortcut");
    }

    #[test]
    fn the_ordered_shortcut_table_is_built_once_not_every_frame() {
        let _serial = perfkit::serial();
        assert!(std::ptr::eq(shortcuts_by_specificity().as_ptr(), shortcuts_by_specificity().as_ptr()));
    }

    #[test]
    fn selections_folding_and_extension_edits_require_a_source_document() {
        for command in [
            Command::ExpandSelection,
            Command::ShrinkSelection,
            Command::ToggleFold,
            Command::FoldAll,
            Command::UnfoldAll,
            Command::Snippet(0),
            Command::Extension(0),
        ] {
            assert!(command.requires_source_text(), "{command:?}");
        }
    }

    #[test]
    fn ids_are_kebab_case_unique_documented_and_round_trip() {
        let _serial = perfkit::serial();
        assert_eq!(id(Command::FormatDoc), "format-doc");
        assert_eq!(id(Command::NewTab), "new-tab");
        let docs =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/extensions/manifest.md")).unwrap();
        let mut seen = std::collections::HashSet::new();
        for info in ALL {
            let i = id(info.command);
            assert!(i.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'), "{i}");
            assert!(seen.insert(i.clone()), "duplicate id {i}");
            assert_eq!(by_id(&i), Some(info.command));
            assert!(docs.contains(&format!("`{i}`")), "docs/extensions/manifest.md does not list `{i}`");
        }
        assert_eq!(by_id("extension"), None);
    }

    #[test]
    fn redo_checked_before_undo() {
        let _serial = perfkit::serial();
        let order = shortcuts_by_specificity();
        let pos = |c| order.iter().position(|(_, x)| *x == c).unwrap();
        assert!(pos(Command::Redo) < pos(Command::Undo));
    }
}
