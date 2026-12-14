//! Panels never mutate state directly; they emit `Action`s the window applies afterwards.

use crate::commands::Command;
use std::{borrow::Cow, path::PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Run(Command),
    RetrySave {
        uid: u64,
        save_as: bool,
    },
    OpenPath(PathBuf),
    /// Single-click from Explorer opens a reusable italic preview tab.
    OpenPathPreview(PathBuf),
    /// Promote a preview tab to a permanent tab (double-click on tab).
    PromotePreviewTab(usize),
    ForgetDeferred(PathBuf),
    OpenPathInNewWindow(PathBuf),
    /// Open a file and select a byte range (search results).
    OpenAt(PathBuf, std::ops::Range<usize>),
    SelectPreviewSource {
        uid: u64,
        revision: u64,
        range: std::ops::Range<usize>,
    },
    SetViewMode(app_io::editor_settings::ViewMode),
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    PatchPreviewSource {
        uid: u64,
        revision: u64,
        range: std::ops::Range<usize>,
        replacement: String,
    },
    SetFormat(String),
    /// How the active document is written on the next save.
    SetEncoding(editor_core::TextEncoding),
    SetLineEnding(editor_core::LineEnding),
    SetIndentation(app_io::editor_settings::Indentation),
    SetTabWidth(u8),
    ConvertIndentation {
        to_spaces: bool,
    },
    /// Open an untitled scratch tab pre-filled with `text` (e.g. search results).
    OpenScratchTab {
        text: String,
    },
    /// Open a file picker to insert a PNG/JPEG/BMP image into a native Office or PDF tab.
    InsertDocImage {
        uid: u64,
        insert_at: usize,
    },
    /// Open Settings -> Keyboard Shortcuts filtered to `Command`.
    EditShortcut(Command),
    Activate(usize),
    CloseTab(usize),
    /// Tab menu: close every other tab / every tab to the right / all saved tabs (unsaved tabs are kept).
    CloseOtherTabs(usize),
    CloseTabsToTheRight(usize),
    CloseSavedTabs,
    /// Pin or unpin tab `usize`.
    TogglePinTab(usize),
    /// Compare the active tab against tab `usize`.
    CompareTabWith(usize),
    /// Reorder tab `index` by `delta` (-1 left, +1 right).
    MoveTab {
        index: usize,
        delta: isize,
    },
    /// Move the existing document to another window, or a new window when target is None.
    TransferTab {
        uid: u64,
        target: Option<app_shell::WindowKey>,
    },
    BeginTabDrag(u64),
    /// Return keyboard focus to the active document's editor widget.
    FocusEditor,
    ReloadActive,
    /// Select or close non-document page tabs.
    ActivateViewer,
    CloseViewer,
    ActivateSettings,
    CloseSettings,
    ActivateWelcome,
    CloseWelcome,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    ActivateGitDiff(u64),
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    CloseGitDiff(u64),
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    OpenExtDetails(String),
    CloseExtDetails,
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    ToggleExtLog(Option<String>),
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    ToggleExtLogPanel,
    /// Stop the background file-loading job.
    CancelLoading,
    /// Stop the background formatting job.
    CancelFormatting,
    /// Stop the background extension command job.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    CancelExtCommand,
    KeepMineActive,
    FindStep {
        forward: bool,
    },
    ReplaceCurrent,
    ReplaceAll,
    JumpToDiagnostic,
    /// Jump to a 1-based line (the Outline panel).
    GoToLine(usize),
    /// Jump to a 1-based line and 1-based column (Command Palette `:line:col`).
    GoToLineCol {
        line: usize,
        col: usize,
    },
    /// Open a file at a 1-based line and optional 1-based column (Quick Open `file:line[:col]`).
    OpenAtLineCol {
        path: PathBuf,
        line: usize,
        col: Option<usize>,
    },
    /// Show and focus a dock view by id (Palette `view ` mode).
    FocusDockView(Cow<'static, str>),
    /// Open Search panel scoped to a folder (Explorer context menu).
    FindInFolder(PathBuf),
    /// Open integrated terminal with working directory set to folder (Explorer context menu).
    OpenTerminalAt(PathBuf),
    /// Compare active tab against an arbitrary file path on disk (Explorer context menu).
    CompareWithPath(PathBuf),
    /// Jump to a specific open tab by uid and 1-based line (the Problems panel).
    JumpToTabLine {
        tab_uid: u64,
        line: usize,
    },
    /// Move a dockable workbench view to Primary / Secondary / Bottom.
    MoveView {
        view: Cow<'static, str>,
        slot: app_io::settings::DockSlot,
    },
    /// Select a view inside a dock slot and open that dock.
    SelectDockView {
        slot: app_io::settings::DockSlot,
        view: Cow<'static, str>,
    },
    /// Reset all custom view dock locations back to defaults.
    ResetPanelLocations,
    /// Reveal a file path in the Explorer file tree.
    RevealInExplorer(PathBuf),
    /// Copy a path relative to workspace root (or full path if outside).
    CopyRelativePath(PathBuf),
    /// Close all open document tabs in this window.
    CloseAllTabs,
    /// Select a theme: `None` for the built-in one, else an extension theme key (and its light/dark mode).
    SetTheme(Option<String>, bool),
    /// Select a UI language: `None` for English, built-in code (`"sq"`, `"de"`, `"fr"`, `"es"`), or extension key.
    SetLanguage(Option<String>),
    /// Enable or disable a built-in extension (e.g. `drin.csv`).
    SetBuiltinEnabled(String, bool),
    /// Update a per-built-in extension setting (`ext_id`, `key`, `value`).
    SetBuiltinSetting(String, String, serde_json::Value),
    /// Override the default view mode for a file type (`None` clears the override).
    SetFileTypeViewMode(String, Option<app_io::editor_settings::ViewMode>),
    /// Permanently mute the on-demand enable prompt for an extension id.
    DismissSuggestion(String),
    /// A request from the Extensions panel.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    Ext(ExtAction),
    OpenSourceControl,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitCommitted,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitReferenceCreated,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitReferenceDeleted,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitPickWorktreeFolder {
        root: PathBuf,
        repository: git_companion::RepositoryKey,
        branch: String,
        id: String,
    },
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitWorktreeFinished {
        scope: PathBuf,
        result: Result<WorktreeOutcome, String>,
    },
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitSelectionFinished(Result<(), String>),
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitReviewReport {
        label: String,
        patch: String,
        single_file: bool,
        review: Option<crate::panels::source_control::GitReview>,
        generation: (u64, u64),
    },
}

#[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeOutcome {
    BranchSwitched,
    StashCreated,
    StashApplied { conflicted: bool },
    Merge { outcome: git_companion::MergeOutcome },
    WorktreeRemoved { archive: PathBuf },
}

/// What the Extensions panel can ask for.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub enum ExtAction {
    SetEnabled(String, bool),
    Uninstall(String),
    Rollback(String),
    Reenable(String),
    SetSetting(String, String, serde_json::Value),
    ClearStorage(String),
    SetDeveloperMode(bool),
    #[cfg(feature = "plugins")]
    AllowInternet(String, String),
    #[cfg(feature = "plugins")]
    RevokeInternet(String, Option<extensions::internet::Destination>),
    #[cfg(feature = "plugins")]
    TrustKey(String),
    #[cfg(feature = "plugins")]
    RevokeKey(String),
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    SetGitDestinationAccess(extensions::internet::Destination, bool),
}

pub type Actions = Vec<Action>;
