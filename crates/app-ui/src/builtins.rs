//! Built-in extensions: installed by default, disabled by default.
//!
//! Formats that failed the Phase 4 Wasm interpreter gate (CSV/TSV, TOML, YAML, HTML, INI, JSONC/NDJSON)
//! and optional feature packs (Text Tools, HTML Export, Bookmarks, Split & Compare) stay native for zero
//! runtime overhead when enabled, while remaining completely off and out of menus/detection until the user
//! enables them (either from the Extensions panel or via the calm on-demand banner when opening a file).

use crate::commands::Command;
use app_io::Settings;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinCategory {
    Format,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinSettingKind {
    Bool(bool),
    Int {
        default: i64,
        min: i64,
        max: i64,
    },
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Choice {
        default: &'static str,
        options: &'static [&'static str],
    },
    #[cfg_attr(any(target_os = "android", not(feature = "agent")), allow(dead_code))]
    Text {
        default: &'static str,
        hint: &'static str,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinSetting {
    pub id: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    pub kind: BuiltinSettingKind,
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinExt {
    pub id: &'static str,
    pub name: &'static str,
    pub badge: &'static str,
    pub description: &'static str,
    pub category: BuiltinCategory,
    pub capability_summary: &'static str,
    /// File extensions (lowercase, without leading dot) that trigger an on-demand enable prompt.
    pub file_extensions: &'static [&'static str],
    /// Format ids in `formats::registry` controlled by this extension.
    pub format_ids: &'static [&'static str],
    /// Built-in commands gated in menus and the palette when this extension is disabled.
    pub commands: &'static [Command],
    /// User-configurable built-in settings persisted under `settings.builtin_settings[id]`.
    pub settings: &'static [BuiltinSetting],
    /// Release history entries `(version, summary)`, newest first.
    pub changelog: &'static [(&'static str, &'static str)],
}

const JSON_SETTINGS: &[BuiltinSetting] = &[BuiltinSetting {
    id: "auto_expand_depth",
    title: "Auto-expand depth",
    help: "Initial JSON tree depth expanded automatically (0 collapses all, 8 expands deeper).",
    kind: BuiltinSettingKind::Int { default: 2, min: 0, max: 8 },
}];

const MARKDOWN_SETTINGS: &[BuiltinSetting] = &[BuiltinSetting {
    id: "live_preview",
    title: "Live preview in editor",
    help: "Render 1:1 inline styling in Edit/Split mode while keeping Markdown markers visible.",
    kind: BuiltinSettingKind::Bool(true),
}];

const CSV_SETTINGS: &[BuiltinSetting] = &[BuiltinSetting {
    id: "preview_rows",
    title: "Max preview rows",
    help: "Maximum CSV/TSV rows indexed for sortable/filterable table preview.",
    kind: BuiltinSettingKind::Int { default: 50_000, min: 1_000, max: 50_000 },
}];

#[cfg(not(target_os = "android"))]
const TERMINAL_SETTINGS: &[BuiltinSetting] = &[
    BuiltinSetting {
        id: "default_profile",
        title: "Default shell profile",
        help: "Shell launched for new terminals (auto detects your OS default shell).",
        kind: BuiltinSettingKind::Choice {
            default: "auto",
            #[cfg(windows)]
            options: &["auto", "pwsh", "powershell", "cmd", "git-bash", "wsl"],
            #[cfg(not(windows))]
            options: &["auto", "zsh", "bash", "fish", "sh"],
        },
    },
    BuiltinSetting {
        id: "cursor_style",
        title: "Cursor style",
        help: "Visual cursor shape inside the terminal (no blink timer; zero idle CPU).",
        kind: BuiltinSettingKind::Choice { default: "block", options: &["block", "bar", "underline"] },
    },
    BuiltinSetting {
        id: "scrollback_lines",
        title: "Scrollback lines",
        help: "Maximum lines retained per terminal scrollback buffer.",
        kind: BuiltinSettingKind::Int { default: 5_000, min: 500, max: 50_000 },
    },
    BuiltinSetting {
        id: "font_size",
        title: "Terminal font size",
        help: "Monospace font size in points (0 inherits the editor font size).",
        kind: BuiltinSettingKind::Int { default: 0, min: 0, max: 40 },
    },
];

pub const ALL: &[BuiltinExt] = &[
    BuiltinExt {
        id: "drin.json",
        name: "JSON",
        badge: "{ }",
        description: "JSON formatting, minifying, key sorting, diagnostics, and tree preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Runs in-process on open .json buffers with zero network or filesystem writes.",
        file_extensions: &["json"],
        format_ids: &["json"],
        commands: &[Command::SortJsonKeys],
        settings: JSON_SETTINGS,
        changelog: &[(
            "0.1.0",
            "Built-in JSON formatter, minifier, key sorting, diagnostics, and source-backed tree preview.",
        )],
    },
    BuiltinExt {
        id: "drin.markdown",
        name: "Markdown",
        badge: "MD",
        description: "Markdown formatting, live inline styling, and interactive preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Runs locally on open Markdown buffers; blocks external images and network fetches.",
        file_extensions: &["md", "markdown"],
        format_ids: &["markdown"],
        commands: &[],
        settings: MARKDOWN_SETTINGS,
        changelog: &[("0.1.0", "Built-in Markdown formatter, live inline editor styling, and lazy viewport preview.")],
    },
    BuiltinExt {
        id: "drin.csv",
        name: "CSV & TSV",
        badge: "CSV",
        description: "Tabular CSV/TSV formatting, validation, and sortable table preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Streams open delimited buffers locally within fixed memory and row caps.",
        file_extensions: &["csv", "tsv"],
        format_ids: &["csv", "tsv"],
        commands: &[],
        settings: CSV_SETTINGS,
        changelog: &[("0.1.0", "Built-in CSV/TSV formatting, validation, and virtualized sortable table preview.")],
    },
    BuiltinExt {
        id: "drin.toml",
        name: "TOML",
        badge: "TML",
        description: "TOML syntax formatting, diagnostics, and collapsible tree preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Parses open TOML buffers locally with no network or disk side effects.",
        file_extensions: &["toml"],
        format_ids: &["toml"],
        commands: &[],
        settings: &[],
        changelog: &[("0.1.0", "Built-in TOML formatting, syntax diagnostics, and collapsible tree preview.")],
    },
    BuiltinExt {
        id: "drin.yaml",
        name: "YAML",
        badge: "YML",
        description: "YAML formatting, validation, and collapsible tree preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Parses open YAML buffers locally with bounded nesting and zero execution.",
        file_extensions: &["yaml", "yml"],
        format_ids: &["yaml"],
        commands: &[],
        settings: &[],
        changelog: &[("0.1.0", "Built-in YAML formatting, bounded-depth validation, and collapsible tree preview.")],
    },
    BuiltinExt {
        id: "drin.html",
        name: "HTML",
        badge: "< >",
        description: "HTML formatting, tag diagnostics, and preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Inspects HTML DOM structure statically without executing scripts or loading assets.",
        file_extensions: &["html", "htm"],
        format_ids: &["html"],
        commands: &[],
        settings: &[],
        changelog: &[("0.1.0", "Built-in HTML formatting, static tag diagnostics, and safe offline preview.")],
    },
    BuiltinExt {
        id: "drin.ini",
        name: "INI & Config",
        badge: "INI",
        description: "INI / config file formatting, diagnostics, and tree preview.",
        category: BuiltinCategory::Format,
        capability_summary: "Parses open config buffers locally with no network or external access.",
        file_extensions: &["ini", "cfg", "conf"],
        format_ids: &["ini"],
        commands: &[],
        settings: &[],
        changelog: &[("0.1.0", "Built-in INI / config file formatting, diagnostics, and section tree preview.")],
    },
    BuiltinExt {
        id: "drin.json-extras",
        name: "JSONC & NDJSON",
        badge: "{ }",
        description: "JSON with Comments (.jsonc) and Newline-Delimited JSON (.ndjson, .jsonl).",
        category: BuiltinCategory::Format,
        capability_summary: "Parses JSONC comments and streaming JSON Lines locally with strict byte caps.",
        file_extensions: &["jsonc", "ndjson", "jsonl"],
        format_ids: &["jsonc", "ndjson"],
        commands: &[],
        settings: &[],
        changelog: &[("0.1.0", "Built-in JSONC comment support and streaming NDJSON / JSONL tree preview.")],
    },
    BuiltinExt {
        id: "drin.office",
        name: "Office Documents",
        badge: "DOC",
        description: "Native rich editor for Word (.docx), OpenDocument (.odt), Rich Text (.rtf), and spreadsheets (.xlsx) with embedded images and format-preserving saves.",
        category: BuiltinCategory::Format,
        capability_summary:
            "Pure-Rust bomb-bounded decoders/writers on background threads; preserves embedded media, formulas, and container styles on save.",
        file_extensions: &["docx", "odt", "rtf", "xlsx"],
        format_ids: &[],
        commands: &[Command::ExportDocx],
        settings: &[],
        changelog: &[
            ("0.2.0", "Native WYSIWYG Office editor, multi-sheet .xlsx spreadsheet editor, inline image rendering, and format-preserving saves."),
            ("0.1.0", "Pure-Rust .docx, .odt, and .rtf Markdown import/export with bomb-bounded parsers."),
        ],
    },
    BuiltinExt {
        id: "drin.pdf",
        name: "PDF Documents",
        badge: "PDF",
        description: "Native visual PDF viewer and non-destructive editor with images, forms, outlines, annotations, and PDF incremental saves.",
        category: BuiltinCategory::Format,
        capability_summary:
            "Pure-Rust PDF 1.4/1.7 visual renderer and incremental updater on background threads; preserves original PDF bytes and refuses encrypted PDFs.",
        file_extensions: &["pdf"],
        format_ids: &[],
        commands: &[Command::ExportPdf],
        settings: &[],
        changelog: &[
            ("0.2.0", "Native visual PDF page renderer (images, vectors, forms, links, outlines), non-destructive annotations/page tools via PDF Incremental Updates, and explicit Convert/Export."),
            ("0.1.0", "Pure-Rust PDF 1.4/1.7 text extraction and multi-page Markdown-to-PDF export."),
        ],
    },
    BuiltinExt {
        id: "drin.export-html",
        name: "HTML Export",
        badge: "EXP",
        description: "Export Markdown, CSV/TSV tables, or JSON/YAML/TOML trees to standalone HTML.",
        category: BuiltinCategory::Tool,
        capability_summary: "Exports escaped offline HTML only when explicitly saved through Drin's save dialog.",
        file_extensions: &[],
        format_ids: &[],
        commands: &[Command::ExportHtml],
        settings: &[],
        changelog: &[("0.1.0", "Standalone escaped offline HTML export for Markdown, CSV/TSV, and structured trees.")],
    },
    BuiltinExt {
        id: "drin.bookmarks",
        name: "Bookmarks",
        badge: "BMK",
        description: "Line bookmarks in the gutter (Ctrl+F2 toggle, F2 / Shift+F2 jump).",
        category: BuiltinCategory::Tool,
        capability_summary: "Tracks line numbers per open tab in memory only; no disk writes or background work.",
        file_extensions: &[],
        format_ids: &[],
        commands: &[Command::ToggleBookmark, Command::NextBookmark, Command::PrevBookmark],
        settings: &[],
        changelog: &[(
            "0.1.0",
            "In-memory line bookmarks in the gutter with Ctrl+F2 toggle and F2/Shift+F2 navigation.",
        )],
    },
    BuiltinExt {
        id: "drin.split-compare",
        name: "Split & Compare",
        badge: "DIF",
        description: "Side-by-side Split Editor pane (Ctrl+\\) and Compare with Disk / Tab.",
        category: BuiltinCategory::Tool,
        capability_summary: "Reads only open tabs or the active file on disk on explicit user request.",
        file_extensions: &[],
        format_ids: &[],
        commands: &[Command::ToggleSplitEditor, Command::CompareDisk, Command::CompareTab],
        settings: &[],
        changelog: &[("0.1.0", "Side-by-side Split Editor pane and diff Compare with Disk / Tab views.")],
    },
    #[cfg(not(target_os = "android"))]
    BuiltinExt {
        id: "drin.terminal",
        name: "Terminal",
        badge: ">_",
        description: "Integrated cross-platform PTY terminal with VT100/xterm emulation, split panes, profiles, and clickable file links.",
        category: BuiltinCategory::Tool,
        capability_summary: "Opt-in local shell via audited native PTY (disabled by default and in safe mode). Never auto-runs workspace commands or opens external URLs.",
        file_extensions: &[],
        format_ids: &[],
        commands: &[
            Command::ToggleTerminal,
            Command::NewTerminal,
            Command::SplitTerminal,
            Command::KillTerminal,
            Command::ClearTerminal,
            Command::NextTerminal,
            Command::PrevTerminal,
            Command::FocusTerminal,
            Command::ToggleBottomPanelMaximize,
        ],
        settings: TERMINAL_SETTINGS,
        changelog: &[("0.1.0", "Integrated desktop PTY terminal with VT100/xterm grid, alternate screen, split panes, profiles, Find, and local file:line links.")],
    },
    #[cfg(all(not(target_os = "android"), feature = "agent"))]
    BuiltinExt {
        id: "drin.agent",
        name: "Gemini Agent",
        badge: "AI",
        description: "Built-in Gemini AI agent harness with dual API key + Google Account CLI (--acp) backends, /plan /grill-me /teamwork /swarm /boost /security workflows, live todos, and Ctrl+K inline edits.",
        category: BuiltinCategory::Tool,
        capability_summary: "Disabled and locked; cannot be enabled by users. Connects to Google Gemini API (HTTPS) or your installed `gemini --acp` CLI only when enabled and invoked.",
        file_extensions: &[],
        format_ids: &[],
        commands: &[
            Command::ToggleAgent,
            Command::AgentInlineEdit,
            Command::AgentNewThread,
            Command::AgentSummarize,
            Command::AgentRewriteSelection,
            Command::AgentExplainSelection,
            Command::AgentDraft,
        ],
        settings: AGENT_SETTINGS,
        changelog: &[(
            "0.1.0",
            "Built-in Gemini Agent harness with dual API/CLI backends, slash workflows, live todo checklist, parallel sub-agent swarm, Ctrl+K inline edits, and Turn Checkpoints.",
        )],
    },
];

#[cfg(all(not(target_os = "android"), feature = "agent"))]
const AGENT_SETTINGS: &[BuiltinSetting] = &[
    BuiltinSetting {
        id: "backend",
        title: "Backend engine",
        help: "Use direct Gemini API key (HTTPS) or your Google Account subscription via official `gemini --acp` CLI.",
        kind: BuiltinSettingKind::Choice { default: "gemini-api", options: &["gemini-api", "gemini-acp"] },
    },
    BuiltinSetting {
        id: "model",
        title: "Model ID",
        help: "Gemini model id (e.g. gemini-4-hydrogen, gemini-4-neon, gemini-4-carbon, gemini-3.8-flash, or custom).",
        kind: BuiltinSettingKind::Text { default: "gemini-4-hydrogen", hint: "gemini-4-hydrogen" },
    },
    BuiltinSetting {
        id: "approval_mode",
        title: "Tool approval mode",
        help: "Ask before edits/commands, Auto-Edit (ask on delete/shell), or YOLO (auto-approve all tools).",
        kind: BuiltinSettingKind::Choice { default: "ask", options: &["ask", "auto-edit", "yolo"] },
    },
    BuiltinSetting {
        id: "role_preset",
        title: "Default role preset",
        help: "Default persona for new turns: assistant, writer, summarizer, or coder.",
        kind: BuiltinSettingKind::Choice { default: "assistant", options: &["assistant", "writer", "summarizer", "coder"] },
    },
    BuiltinSetting {
        id: "thinking",
        title: "Enable Thinking",
        help: "Request Gemini reasoning summaries (automatically enabled during /boost, /plan, and /security).",
        kind: BuiltinSettingKind::Bool(false),
    },
    BuiltinSetting {
        id: "search_grounding",
        title: "Google Search grounding",
        help: "Enable live Google Search grounding on Gemini API turns.",
        kind: BuiltinSettingKind::Bool(false),
    },
    BuiltinSetting {
        id: "max_steps",
        title: "Max tool steps per turn",
        help: "Upper bound on consecutive tool-calling iterations in one agent turn.",
        kind: BuiltinSettingKind::Int { default: 20, min: 1, max: 50 },
    },
    BuiltinSetting {
        id: "gemini_cli_path",
        title: "Gemini CLI path override",
        help: "Optional full path to `gemini` executable (leave blank to auto-detect on PATH).",
        kind: BuiltinSettingKind::Text { default: "", hint: "Auto-detect on PATH" },
    },
    BuiltinSetting {
        id: "custom_instructions",
        title: "Custom instructions",
        help: "Optional short instruction appended to every turn (workspace GEMINI.md / AGENTS.md are also loaded automatically).",
        kind: BuiltinSettingKind::Text { default: "", hint: "e.g. Prefer concise bullet summaries" },
    },
];

/// Returns whether the built-in desktop Gemini Agent extension is enabled and allowed.
pub fn agent_enabled(settings: &Settings) -> bool {
    #[cfg(not(all(not(target_os = "android"), feature = "agent")))]
    {
        let _ = settings;
        false
    }
    #[cfg(all(not(target_os = "android"), feature = "agent"))]
    {
        if !settings.is_builtin_enabled("drin.agent") {
            return false;
        }
        #[cfg(feature = "plugins")]
        {
            if crate::panels::activity::safe_mode() {
                return false;
            }
            if let Some(rt) = crate::ext::runtime() {
                if rt.disabled_reason().is_some() {
                    return false;
                }
            }
        }
        true
    }
}

/// Returns whether the built-in desktop Terminal extension is enabled and allowed.
pub fn terminal_enabled(settings: &Settings) -> bool {
    if cfg!(target_os = "android") || !settings.is_builtin_enabled("drin.terminal") {
        return false;
    }
    #[cfg(feature = "plugins")]
    {
        if crate::panels::activity::safe_mode() {
            return false;
        }
        if let Some(rt) = crate::ext::runtime() {
            if rt.disabled_reason().is_some() {
                return false;
            }
        }
    }
    true
}

pub fn by_id(id: &str) -> Option<&'static BuiltinExt> {
    ALL.iter().find(|b| b.id == id)
}

/// Pushes the disabled built-in format ids into `formats::registry` so disabled formats do zero work.
pub fn sync_registry(settings: &Settings) {
    let disabled = ALL.iter().filter(|b| !settings.is_builtin_enabled(b.id)).flat_map(|b| b.format_ids.iter().copied());
    formats::registry::set_disabled(disabled);
    doc_codecs::set_enabled(settings.is_builtin_enabled("drin.office"), settings.is_builtin_enabled("drin.pdf"));
}

/// Returns whether `cmd` should appear in menus and the palette (core commands are always enabled).
pub fn command_enabled(cmd: Command, settings: &Settings) -> bool {
    #[cfg(not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")))]
    if matches!(
        cmd,
        Command::GitShowChanges
            | Command::GitRefresh
            | Command::GitStageFile
            | Command::GitUnstageFile
            | Command::GitBlameLine
    ) {
        return false;
    }
    #[cfg(not(all(not(target_os = "android"), feature = "agent")))]
    if matches!(
        cmd,
        Command::ToggleAgent
            | Command::AgentInlineEdit
            | Command::AgentNewThread
            | Command::AgentSummarize
            | Command::AgentRewriteSelection
            | Command::AgentExplainSelection
            | Command::AgentDraft
    ) {
        return false;
    }
    ALL.iter().find(|b| b.commands.contains(&cmd)).is_none_or(|b| settings.is_builtin_enabled(b.id))
}

/// Returns a disabled, non-dismissed built-in extension that handles `path`'s file extension, if any.
pub fn suggest_for_path(path: &Path, settings: &Settings) -> Option<&'static BuiltinExt> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    ALL.iter().find(|b| {
        b.file_extensions.contains(&ext.as_str())
            && !Settings::is_builtin_locked_disabled(b.id)
            && !settings.is_builtin_enabled(b.id)
            && !settings.is_suggestion_dismissed(b.id)
    })
}

/// A suggestion to enable an installed-but-disabled extension (built-in or `.dpx`) for the open file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub id: String,
    pub name: String,
    pub is_builtin: bool,
}

/// Checks built-in extensions first, then installed-but-disabled `.dpx` extensions, for a file extension match.
pub fn suggest_any(path: &Path, settings: &Settings) -> Option<Suggestion> {
    if let Some(b) = suggest_for_path(path, settings) {
        return Some(Suggestion { id: b.id.to_owned(), name: b.name.to_owned(), is_builtin: true });
    }
    #[cfg(feature = "plugins")]
    if let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) {
        if let Some(runtime) = crate::ext::runtime() {
            if let Some((id, name)) = runtime.disabled_ext_for_file_ext(&ext) {
                if !settings.is_suggestion_dismissed(&id) {
                    return Some(Suggestion { id, name, is_builtin: false });
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_disabled_builtin_until_enabled_or_dismissed() {
        let mut s = Settings::default();
        let csv = Path::new("/tmp/data.CSV");
        assert_eq!(suggest_for_path(csv, &s).map(|b| b.id), Some("drin.csv"));
        assert_eq!(suggest_for_path(Path::new("/tmp/readme.md"), &s).map(|b| b.id), Some("drin.markdown"));
        assert_eq!(suggest_for_path(Path::new("/tmp/config.json"), &s).map(|b| b.id), Some("drin.json"));
        assert!(suggest_for_path(Path::new("/tmp/notes.txt"), &s).is_none(), "plain text is core");

        s.dismiss_suggestion("drin.csv");
        assert!(suggest_for_path(csv, &s).is_none(), "dismissed suggestion stays quiet");

        let mut s2 = Settings::default();
        s2.set_builtin_enabled("drin.csv", true);
        assert!(suggest_for_path(csv, &s2).is_none(), "enabled extension needs no prompt");
    }

    #[test]
    fn command_enabled_gates_optional_feature_packs_and_keeps_core_on() {
        let mut s = Settings::default();
        assert!(command_enabled(Command::Save, &s));
        assert!(command_enabled(Command::FormatDoc, &s));
        // Text tools are contributed by the extension, never duplicated by a static command.
        assert!(!crate::commands::ALL.iter().any(|cmd| cmd.label == "Sort Lines Ascending"));
        assert!(!command_enabled(Command::ExportHtml, &s));
        assert!(!command_enabled(Command::ToggleBookmark, &s));
        assert!(!command_enabled(Command::ToggleSplitEditor, &s));

        s.set_builtin_enabled("drin.export-html", true);
        assert!(command_enabled(Command::ExportHtml, &s));
    }

    #[test]
    fn every_builtin_extension_has_unique_id_valid_formats_and_toggles_cleanly() {
        let mut seen = std::collections::HashSet::new();
        for b in ALL {
            assert!(seen.insert(b.id), "duplicate built-in id {}", b.id);
            assert!(!b.name.is_empty() && !b.badge.is_empty() && !b.description.is_empty());
            assert!(b.id.starts_with("drin."), "built-in id must use drin.* namespace: {}", b.id);
        }

        // With all built-ins disabled, none of their formats are registered.
        let mut s = Settings::default();
        sync_registry(&s);
        for b in ALL {
            for &fid in b.format_ids {
                assert!(formats::registry::by_id(fid).is_none(), "format {fid} should be disabled by default");
            }
            for &ext in b.file_extensions {
                let p = Path::new("/tmp").join(format!("sample.{ext}"));
                assert_eq!(suggest_for_path(&p, &s).map(|x| x.id), Some(b.id), "missing suggestion for .{ext}");
            }
        }

        // Enabling every built-in registers every declared format and enables every gated command,
        // while locked-disabled built-ins remain disabled and keep their commands gated off.
        for b in ALL {
            s.set_builtin_enabled(b.id, true);
        }
        sync_registry(&s);
        for b in ALL {
            if Settings::is_builtin_locked_disabled(b.id) {
                assert!(!s.is_builtin_enabled(b.id), "locked built-in {} must remain disabled", b.id);
                for &fid in b.format_ids {
                    assert!(formats::registry::by_id(fid).is_none(), "locked format {fid} must stay disabled");
                }
                for &cmd in b.commands {
                    assert!(!command_enabled(cmd, &s), "locked command {cmd:?} must stay disabled for {}", b.id);
                }
                continue;
            }
            for &fid in b.format_ids {
                assert!(formats::registry::by_id(fid).is_some(), "format {fid} should be enabled");
            }
            for &ext in b.file_extensions {
                let p = Path::new("/tmp").join(format!("sample.{ext}"));
                assert!(suggest_for_path(&p, &s).is_none(), "enabled extension must not be suggested for .{ext}");
            }
            for &cmd in b.commands {
                assert!(command_enabled(cmd, &s), "command {cmd:?} should be enabled when {} is on", b.id);
            }
        }
        // Leave global registry clean for subsequent tests.
        formats::registry::set_disabled([]);
    }

    #[test]
    fn large_tabs_never_pin_saved_snapshot_and_diff_cache_reuses_revision() {
        let mut small = crate::tab::Tab::untitled(1);
        small.replace_text("a\nb\nc\n");
        small.saved_snapshot = Some(small.doc.buffer().clone());
        small.replace_text("z\na\nb\nc\n");
        small.refresh_diff_marks();
        let rev = small.revision;
        assert_eq!(small.diff_cache.as_ref().map(|(r, _, m)| (*r, !m.is_empty())), Some((rev, true)));

        let mut large = crate::tab::Tab::untitled(2);
        large.replace_text(&"x\n".repeat(30_000));
        assert!(large.is_large(), "60 KB tab promotes to large mode");
        assert!(large.saved_snapshot.is_none(), "large tab must not pin saved_snapshot in RAM");
        large.refresh_diff_marks();
        assert!(large.diff_cache.is_none(), "large tab must not compute Myers diff");
    }
}
