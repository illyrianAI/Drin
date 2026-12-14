//! Runtime UI localisation: four built-in languages alongside English plus `.dpx` locale packs.

mod de;
mod es;
mod fr;
mod sq;
mod system;

use crate::commands::{Command, Menu};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, RwLock,
    },
};

/// Metadata for a built-in UI language.
pub struct BuiltinLocale {
    pub code: &'static str,
    pub name: &'static str,
}

/// Built-in languages in display order (English is always the fallback).
pub const BUILTINS: &[BuiltinLocale] = &[
    BuiltinLocale { code: "en", name: "English" },
    BuiltinLocale { code: "sq", name: "Shqip" },
    BuiltinLocale { code: "de", name: "Deutsch" },
    BuiltinLocale { code: "fr", name: "Français" },
    BuiltinLocale { code: "es", name: "Español" },
];

type StaticTable = &'static [(&'static str, &'static str)];

struct ActiveLocale {
    #[cfg(test)]
    key: String,
    builtin: Option<StaticTable>,
    custom: Arc<BTreeMap<String, String>>,
    font: Option<Arc<egui::FontData>>,
    rtl: bool,
}

static RTL: AtomicBool = AtomicBool::new(false);
static IS_ENGLISH: AtomicBool = AtomicBool::new(true);
static FONT_GENERATION: AtomicU64 = AtomicU64::new(0);
static LOCALE_GENERATION: AtomicU64 = AtomicU64::new(0);
static ACTIVE: RwLock<Option<ActiveLocale>> = RwLock::new(None);
#[cfg(feature = "plugins")]
type FontCacheKey = (std::path::PathBuf, Option<std::time::SystemTime>);
#[cfg(feature = "plugins")]
static FONT_CACHE: RwLock<BTreeMap<FontCacheKey, Arc<egui::FontData>>> = RwLock::new(BTreeMap::new());

#[cfg(feature = "plugins")]
fn load_cached_font(asset: extensions::locale_font::LocaleFont, path: &std::path::Path) -> Option<Arc<egui::FontData>> {
    let mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let key = (path.to_path_buf(), mtime);
    if let Some(cached) = FONT_CACHE.read().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return Some(cached.clone());
    }
    let data = Arc::new(egui::FontData::from_owned(asset.load(path).ok()?));
    let mut cache = FONT_CACHE.write().unwrap_or_else(|p| p.into_inner());
    if cache.len() >= 8 {
        cache.clear();
    }
    cache.insert(key, data.clone());
    Some(data)
}

fn builtin_table(code: &str) -> Option<StaticTable> {
    match code {
        "sq" => Some(sq::STRINGS),
        "de" => Some(de::STRINGS),
        "fr" => Some(fr::STRINGS),
        "es" => Some(es::STRINGS),
        _ => None,
    }
}

pub fn apply_preference(preference: Option<&str>) {
    if let Some(preference) = preference {
        set_active(Some(preference));
        return;
    }
    let packs = crate::ext::locales();
    let available: Vec<_> = BUILTINS
        .iter()
        .map(|entry| (entry.code, entry.code))
        .chain(packs.iter().map(|pack| (pack.key.as_str(), pack.language_tag.as_str())))
        .collect();
    set_active(Some(system::resolve(system::requested(), &available)));
}

/// Monotonic generation bumped whenever the active UI language changes.
pub fn generation() -> u64 {
    LOCALE_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

/// Switches the active UI language (`None` or `"en"` selects the fast zero-alloc English path).
pub fn set_active(key: Option<&str>) {
    let clean = key.map(str::trim).filter(|k| !k.is_empty() && *k != "en");
    let next = match clean {
        None => None,
        Some(code) => {
            if let Some(table) = builtin_table(code) {
                Some(ActiveLocale {
                    #[cfg(test)]
                    key: code.to_owned(),
                    builtin: Some(table),
                    custom: Default::default(),
                    font: None,
                    rtl: false,
                })
            } else {
                #[cfg(feature = "plugins")]
                {
                    crate::ext::locales().iter().find(|locale| locale.key == code).and_then(|locale| {
                        let font = match &locale.font {
                            Some((asset, path)) => Some(load_cached_font(*asset, path)?),
                            None => None,
                        };
                        Some(ActiveLocale {
                            #[cfg(test)]
                            key: code.to_owned(),
                            builtin: builtin_table(&locale.code),
                            custom: locale.strings.clone(),
                            font,
                            rtl: locale.rtl,
                        })
                    })
                }
                #[cfg(not(feature = "plugins"))]
                None
            }
        }
    };
    let english = next.is_none();
    let mut active = ACTIVE.write().unwrap_or_else(|p| p.into_inner());
    let old_font = active.as_ref().and_then(|locale| locale.font.as_ref());
    let new_font = next.as_ref().and_then(|locale| locale.font.as_ref());
    let font_changed = match (old_font, new_font) {
        (None, None) => false,
        (Some(old), Some(new)) => old.as_ref() != new.as_ref(),
        _ => true,
    };
    RTL.store(next.as_ref().is_some_and(|locale| locale.rtl), Ordering::Release);
    *active = next;
    if font_changed {
        FONT_GENERATION.fetch_add(1, Ordering::Release);
    }
    LOCALE_GENERATION.fetch_add(1, Ordering::Release);
    IS_ENGLISH.store(english, Ordering::Release);
}

pub(crate) fn locale_generation() -> u64 {
    LOCALE_GENERATION.load(Ordering::Acquire)
}

pub(crate) fn font_generation() -> u64 {
    FONT_GENERATION.load(Ordering::Acquire)
}

pub(crate) fn font() -> Option<Arc<egui::FontData>> {
    ACTIVE.read().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|locale| locale.font.clone())
}

pub(crate) fn is_rtl() -> bool {
    RTL.load(Ordering::Acquire)
}

pub(crate) fn horizontal(align: egui::Align) -> egui::Layout {
    if is_rtl() {
        egui::Layout::right_to_left(align)
    } else {
        egui::Layout::left_to_right(align)
    }
}

pub(crate) fn opposite_horizontal(align: egui::Align) -> egui::Layout {
    if is_rtl() {
        egui::Layout::left_to_right(align)
    } else {
        egui::Layout::right_to_left(align)
    }
}

pub(crate) fn leading() -> egui::Align {
    if is_rtl() {
        egui::Align::Max
    } else {
        egui::Align::Min
    }
}

pub(crate) fn leading_panel(id: &'static str) -> egui::Panel {
    if is_rtl() {
        egui::Panel::right(id)
    } else {
        egui::Panel::left(id)
    }
}

pub(crate) fn trailing_panel(id: &'static str) -> egui::Panel {
    if is_rtl() {
        egui::Panel::left(id)
    } else {
        egui::Panel::right(id)
    }
}

/// Returns `true` when English (`None` / `"en"`) is active cleanly with zero allocations.
pub fn is_english() -> bool {
    IS_ENGLISH.load(Ordering::Acquire)
}

/// Returns the active language key (`"en"` when English / default).
#[cfg(test)]
pub fn active_key() -> String {
    if is_english() {
        return "en".to_owned();
    }
    ACTIVE.read().unwrap_or_else(|p| p.into_inner()).as_ref().map_or_else(|| "en".to_owned(), |a| a.key.clone())
}

/// Returns the display name of `key` (built-in native name, extension locale name, or `"English"`).
pub fn display_name(key: Option<&str>) -> String {
    let Some(k) = key.filter(|s| !s.is_empty() && *s != "en") else {
        return "English".to_owned();
    };
    if let Some(b) = BUILTINS.iter().find(|b| b.code == k) {
        return b.name.to_owned();
    }
    #[cfg(feature = "plugins")]
    if let Some(l) = crate::ext::locales().iter().find(|l| l.key == k) {
        return format!("{} [{}]", l.name, l.extension_name);
    }
    k.to_owned()
}

/// Translates `key`, returning `english` verbatim when English is active or no override exists.
pub fn tr(key: &str, english: &'static str) -> Cow<'static, str> {
    if is_english() {
        return Cow::Borrowed(english);
    }
    let guard = ACTIVE.read().unwrap_or_else(|p| p.into_inner());
    let Some(active) = guard.as_ref() else {
        return Cow::Borrowed(english);
    };
    if let Some(v) = active.custom.get(key) {
        return Cow::Owned(v.clone());
    }
    if let Some(table) = active.builtin {
        if let Ok(idx) = table.binary_search_by_key(&key, |&(k, _)| k) {
            return Cow::Borrowed(table[idx].1);
        }
    }
    Cow::Borrowed(english)
}

/// Translates `menu` to the active locale.
pub fn menu_label(menu: Menu) -> Cow<'static, str> {
    let key = match menu {
        Menu::File => "menu.file",
        Menu::Edit => "menu.edit",
        Menu::Selection => "menu.selection",
        Menu::View => "menu.view",
        Menu::Go => "menu.go",
    };
    tr(key, menu.label())
}

/// Translates a built-in `Command` label (extension commands keep their manifest title).
pub fn command_label(command: Command, english: &'static str) -> Cow<'static, str> {
    if is_english() {
        return Cow::Borrowed(english);
    }
    command_key(command).map_or(Cow::Borrowed(english), |k| tr(k, english))
}

const fn command_key(c: Command) -> Option<&'static str> {
    Some(match c {
        Command::NewTab => "cmd.new-tab",
        Command::NewWindow => "cmd.new-window",
        Command::Open => "cmd.open",
        Command::OpenReadOnly => "cmd.open-read-only",
        Command::OpenFolder => "cmd.open-folder",
        Command::Save => "cmd.save",
        Command::SaveAs => "cmd.save-as",
        Command::SaveAll => "cmd.save-all",
        Command::ReloadFile => "cmd.reload-file",
        Command::CloseTab => "cmd.close-tab",
        Command::CloseFolder => "cmd.close-folder",
        Command::CloseWindow => "cmd.close-window",
        Command::Quit => "cmd.quit",
        Command::Cut => "cmd.cut",
        Command::Copy => "cmd.copy",
        Command::Paste => "cmd.paste",
        Command::SelectAll => "cmd.select-all",
        Command::ShowExplorer => "cmd.show-explorer",
        Command::ShowOutline => "cmd.show-outline",
        Command::ReopenClosedTab => "cmd.reopen-closed-tab",
        Command::TogglePinTab => "cmd.toggle-pin-tab",
        Command::NextTab => "cmd.next-tab",
        Command::PrevTab => "cmd.prev-tab",
        Command::MoveTabLeft => "cmd.move-tab-left",
        Command::MoveTabRight => "cmd.move-tab-right",
        Command::QuickOpen => "cmd.quick-open",
        Command::Undo => "cmd.undo",
        Command::Redo => "cmd.redo",
        Command::Find => "cmd.find",
        Command::Replace => "cmd.replace",
        Command::FindNext => "cmd.find-next",
        Command::FindPrev => "cmd.find-prev",
        Command::ClearUndo => "cmd.clear-undo",
        Command::ToggleSmartTyping => "cmd.toggle-smart-typing",
        Command::CompareDisk => "cmd.compare-disk",
        Command::CompareTab => "cmd.compare-tab",
        Command::DuplicateLine => "cmd.duplicate-line",
        Command::MoveLineUp => "cmd.move-line-up",
        Command::MoveLineDown => "cmd.move-line-down",
        Command::DeleteLine => "cmd.delete-line",
        Command::JoinLines => "cmd.join-lines",
        Command::ToggleComment => "cmd.toggle-comment",
        Command::Indent => "cmd.indent",
        Command::Unindent => "cmd.unindent",
        Command::FindInFiles => "cmd.find-in-files",
        Command::ToggleFocus => "cmd.toggle-focus",
        Command::ToggleSidebar => "cmd.toggle-sidebar",
        Command::ToggleSecondarySidebar => "cmd.toggle-secondary-sidebar",
        Command::ToggleBottomPanel => "cmd.toggle-bottom-panel",
        Command::ToggleSidebarSide => "cmd.toggle-sidebar-side",
        Command::ToggleBreadcrumbs => "cmd.toggle-breadcrumbs",
        Command::ToggleActivityBar => "cmd.toggle-activity-bar",
        Command::ToggleStatusBar => "cmd.toggle-status-bar",
        Command::ShowProblems => "cmd.show-problems",
        Command::ResetWorkbenchLayout => "cmd.reset-workbench-layout",
        Command::GoBack => "cmd.go-back",
        Command::GoForward => "cmd.go-forward",
        Command::GoToSymbol => "cmd.go-to-symbol",
        Command::GotoLine => "cmd.goto-line",
        Command::GotoBracket => "cmd.goto-bracket",
        Command::FormatDoc => "cmd.format-doc",
        Command::MinifyDoc => "cmd.minify-doc",
        Command::SortJsonKeys => "cmd.sort-json-keys",
        Command::TogglePreview => "cmd.toggle-preview",
        Command::ExportHtml => "cmd.export-html",
        Command::ToggleSplitEditor => "cmd.toggle-split-editor",
        Command::SelectNextOccurrence => "cmd.select-next-occurrence",
        Command::ToggleWrap => "cmd.toggle-wrap",
        Command::ToggleLineNumbers => "cmd.toggle-line-numbers",
        Command::ToggleWhitespace => "cmd.toggle-whitespace",
        Command::ToggleBookmark => "cmd.toggle-bookmark",
        Command::NextBookmark => "cmd.next-bookmark",
        Command::PrevBookmark => "cmd.prev-bookmark",
        Command::ToggleTheme => "cmd.toggle-theme",
        Command::ZoomIn => "cmd.zoom-in",
        Command::ZoomOut => "cmd.zoom-out",
        Command::ZoomReset => "cmd.zoom-reset",
        Command::Palette => "cmd.palette",
        Command::Settings => "cmd.settings",
        Command::InsertSnippet => "cmd.insert-snippet",
        Command::Complete => "cmd.complete",
        Command::SpellSuggest => "cmd.spell-suggest",
        Command::ToggleSpellCheck => "cmd.toggle-spell-check",
        Command::InstallExtension => "cmd.install-extension",
        Command::ShowExtensions => "cmd.show-extensions",
        Command::ShowExtensionLog => "cmd.show-extension-log",
        Command::LoadDevExtension => "cmd.load-dev-extension",
        Command::ReloadDevExtensions => "cmd.reload-dev-extensions",
        Command::GitShowChanges => "cmd.git-show-changes",
        Command::GitRefresh => "cmd.git-refresh",
        Command::GitStageFile => "cmd.git-stage-file",
        Command::GitUnstageFile => "cmd.git-unstage-file",
        Command::GitBlameLine => "cmd.git-blame-line",
        Command::GitNextHunk => "cmd.git-next-hunk",
        Command::GitPrevHunk => "cmd.git-prev-hunk",
        Command::ToggleTerminal => "cmd.toggle-terminal",
        Command::NewTerminal => "cmd.new-terminal",
        Command::SplitTerminal => "cmd.split-terminal",
        Command::KillTerminal => "cmd.kill-terminal",
        Command::ClearTerminal => "cmd.clear-terminal",
        Command::NextTerminal => "cmd.next-terminal",
        Command::PrevTerminal => "cmd.prev-terminal",
        Command::FocusTerminal => "cmd.focus-terminal",
        Command::ToggleBottomPanelMaximize => "cmd.toggle-bottom-panel-maximize",
        Command::ExportPdf
        | Command::ExportDocx
        | Command::ExportMarkdown
        | Command::ConvertToMarkdownTab
        | Command::ExpandSelection
        | Command::ShrinkSelection
        | Command::ToggleCenteredLayout
        | Command::ToggleFold
        | Command::FoldAll
        | Command::UnfoldAll
        | Command::InsertLineBelow
        | Command::InsertLineAbove
        | Command::ToggleAgent
        | Command::AgentInlineEdit
        | Command::AgentNewThread
        | Command::AgentSummarize
        | Command::AgentRewriteSelection
        | Command::AgentExplainSelection
        | Command::AgentDraft
        | Command::Extension(_)
        | Command::Snippet(_) => return None,
    })
}

/// Every translated string across all built-in locales (used by glyph coverage checks and tests).
#[cfg(test)]
pub(crate) fn all_builtin_strings() -> impl Iterator<Item = &'static str> {
    BUILTINS
        .iter()
        .map(|b| b.name)
        .chain([sq::STRINGS, de::STRINGS, fr::STRINGS, es::STRINGS].into_iter().flat_map(|t| t.iter().map(|&(_, v)| v)))
}

#[cfg(test)]
mod tests;
