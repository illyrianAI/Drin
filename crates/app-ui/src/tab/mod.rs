//! One open document plus its UI-side state (buffer, preview cache, disk tracking).

mod disk;
mod line_ops;
mod outline;
mod preview_cache;
mod sandboxed_check;
mod search;
mod smart_input;
mod spell;
pub(crate) use smart_input::try_smart_selection;
mod transform;

pub use disk::SaveOutcome;
pub(crate) use disk::{SaveRequest, SaveResult, MAX_CODEC_FILE_BYTES};
pub use line_ops::{comment_prefix, LineOp};
pub use preview_cache::PreviewState;
pub(crate) use preview_cache::{parse_preview, IMMEDIATE_LIMIT};
pub use spell::SpellMarks;
pub use transform::Transform;
pub(crate) use transform::{build_transform, check_transform};

use crate::large_view::LargeViewState;
use app_io::{editor_settings::ViewMode, ExternalChange, FileStamp, Settings};
use editor_core::{Document, LineCol, Selection};
use formats::registry;
use std::{
    borrow::Cow,
    ops::Range,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

/// Above this size the tab is edited by the rope editor instead of egui's text widget. The widget re-lays-out the
/// whole text on every change (measured ~0.3 ms and ~0.2 KB of transient memory per KB of text per keystroke:
/// 40 ms at 128 KB, 130 ms at 400 KB), whereas the rope editor only draws visible lines. Large tabs lose syntax
/// colours and word wrap; previews still work up to each format's own limit.
pub const LARGE_FILE_BYTES: usize = 48 * 1024;
pub(crate) const MAX_DOCUMENT_FILE_BYTES: usize = 512 * 1024 * 1024;
pub(crate) use editor_core::lines::MAX_INPUT_BYTES;

const SNIFF_BYTES: usize = 4096;
/// Rough transient memory of laying out text in egui's widget, per byte of text (measured ~200).
const LAYOUT_BYTES_PER_BYTE: usize = 200;
/// Assumed on-screen range before an editor view has reported the real one.
const VISIBLE_DEFAULT: usize = 16 * 1024;

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// Active interactive snippet tabstop session (`Tab` / `Shift+Tab` / `Esc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetSession {
    pub stops: Vec<Range<usize>>,
    pub index: usize,
    pub last_doc_len: usize,
}

/// Metadata for a tab opened or saved through a sandboxed binary document codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecOrigin {
    pub codec_id: String,
    /// Stable owner identity. Built-in codecs have no extension owner.
    pub extension_id: Option<String>,
    pub codec_name: String,
    pub extension_name: String,
    pub lossy: bool,
    pub warnings: Vec<String>,
    pub overwrite_confirmed: bool,
    /// Shared preservation base for native saves, exports and recovery.
    pub original_bytes: Option<std::sync::Arc<Vec<u8>>>,
}

impl CodecOrigin {
    pub(crate) fn builtin(
        codec: doc_codecs::BuiltinCodec,
        warnings: Vec<String>,
        original_bytes: Option<std::sync::Arc<Vec<u8>>>,
    ) -> Self {
        Self {
            codec_id: codec.id.to_owned(),
            codec_name: codec.name.to_owned(),
            extension_id: None,
            extension_name: codec.extension_name.to_owned(),
            warnings,
            lossy: false,
            overwrite_confirmed: false,
            original_bytes,
        }
    }

    #[cfg(feature = "plugins")]
    fn extension(codec: extensions::CodecEntry, warnings: Vec<String>, lossy: bool) -> Self {
        Self {
            codec_id: codec.id,
            codec_name: codec.name,
            extension_id: Some(codec.extension),
            extension_name: codec.extension_name,
            warnings,
            lossy,
            overwrite_confirmed: false,
            original_bytes: None,
        }
    }

    pub fn banner_summary(&self) -> String {
        if self.warnings.is_empty() {
            format!(
                "Opened via {} codec — complex layout or unsupported elements may not be preserved on save.",
                self.codec_name
            )
        } else {
            format!("Opened via {} codec — {}.", self.codec_name, self.warnings.join("; "))
        }
    }
}

/// One-shot vertical scroll target pushed by Preview -> Edit sync without moving the caret.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EditorScrollSync {
    Byte(usize),
    Ratio(f32),
}

pub struct Tab {
    /// Stable id for egui widget state; never reused.
    pub uid: u64,
    pub doc: Document,
    /// Editable `String` mirror of the document for egui's text widget. Empty for large tabs,
    /// which are edited straight on the rope; read text through `Tab::text()`.
    pub buffer: String,
    /// Large tabs use the virtualised rope editor instead of egui's text widget (decided when loaded).
    large: bool,
    pub view: LargeViewState,
    /// Bumped on every text change; caches key off it.
    pub revision: u64,
    pub format: registry::FormatHandle,
    pub view_mode: ViewMode,
    pub stamp: Option<FileStamp>,
    /// Set when the file on disk changed (or vanished) and the user must decide.
    pub external: Option<ExternalChange>,
    /// The file was deleted from disk but the user chose to keep the buffer.
    pub detached: bool,
    /// Pinned tabs stay grouped on the left and are skipped by bulk close commands.
    pub pinned: bool,
    /// Transient single-click preview tab (promoted to permanent on edit or pin).
    pub preview_tab: bool,
    /// 1-based bookmarked line numbers in this tab.
    pub bookmarks: std::collections::BTreeSet<usize>,
    /// 0-based start line indices of currently folded code regions.
    pub folded_lines: std::collections::BTreeSet<usize>,
    /// Previous byte selections saved by `expand_selection` for `shrink_selection` (capped at 32).
    selection_stack: Vec<Range<usize>>,
    /// Cheap O(1) rope snapshot of the buffer as last opened/saved (small tabs only; drives unsaved-change gutter bars).
    pub saved_snapshot: Option<editor_core::Buffer>,
    /// Cached Git `HEAD` blob `(head_generation, buffer)` for showing committed-to-HEAD gutter diff markers.
    #[cfg_attr(
        not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")),
        allow(dead_code)
    )]
    pub git_head: Option<(u64, editor_core::Buffer)>,
    /// Tracks the `(path, head_generation)` already checked for `git_head` to avoid redundant fetches.
    #[cfg_attr(
        not(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins")),
        allow(dead_code)
    )]
    pub git_head_path: Option<(std::path::PathBuf, u64)>,
    /// Cached per-(revision, head_generation) gutter diff marks so unchanged frames never re-run Myers diff.
    pub diff_cache: Option<(u64, u64, std::collections::HashMap<usize, crate::editor_decor::ChangeKind>)>,
    /// Cached per-revision foldable ranges so non-editing frames never re-scan the document.
    fold_ranges_cache: Option<(u64, std::sync::Arc<[crate::editor_decor::FoldRange]>)>,
    /// Cached per-revision built-in outline rows (fallback when no extension outline provider applies).
    outline_cache: Option<(u64, std::sync::Arc<Vec<crate::panels::outline::OutlineRow>>)>,
    /// Current selection in byte offsets (collapsed = caret).
    pub caret: Range<usize>,
    /// Additional carets/selections for multi-cursor editing (empty in normal single-caret mode).
    pub extra_carets: Vec<Selection>,
    /// Active snippet tabstop session when cycling through `$1` -> `$2` -> `$0`.
    pub snippet_session: Option<SnippetSession>,
    /// Byte range currently on screen, reported by the editor views (drives visible-only match highlights).
    pub visible: Range<usize>,
    /// One-shot request for the editor to select a range and scroll to it.
    pub pending_select: Option<Range<usize>>,
    /// One-shot vertical scroll target pushed by Preview -> Edit sync without changing the selection.
    pub pending_scroll_sync: Option<EditorScrollSync>,
    /// Where the caret was drawn last frame (screen coordinates); popups open below it. `None` in the large-file editor.
    pub caret_rect: Option<egui::Rect>,
    pub editor_scroll: egui::Vec2,
    pub untitled_n: u32,
    /// The user was told this file has invalid bytes and pressed save again.
    pub(crate) lossy_confirmed: bool,
    /// Present when this tab was opened through a sandboxed binary document codec.
    pub codec: Option<CodecOrigin>,
    /// Present when this tab is rendered and edited by Drin's format-native Office, Spreadsheet, or PDF UI.
    pub native_doc: Option<crate::doc_view::NativeDocState>,
    scroll_pending: bool,
    /// Last laid-out galley for the text widget (see `highlight::LayoutCache`).
    pub layout_cache: Option<crate::highlight::LayoutCache>,
    preview: Option<PreviewState>,
    preview_job: Option<preview_cache::PreviewJob>,
    /// Diagnostic for the current text when only the diagnostic is wanted (preview pane hidden).
    check: Option<preview_cache::CheckState>,
    /// A running background check for a sandboxed (extension) format.
    check_job: Option<sandboxed_check::CheckJob>,
    /// Misspelled words of the current revision (see `spell.rs`), and a counter for their layout cache key.
    spell: Option<std::sync::Arc<SpellMarks>>,
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    spell_generation: u64,
    last_edit: Instant,
    max_edit_len: usize,
    input_rejected: bool,
    clipboard_rejected: bool,
}

impl Tab {
    pub(crate) fn settings_type(&self) -> std::borrow::Cow<'_, str> {
        let format = self.format.id();
        if format != "txt" && format != "text" && format != "plain" {
            return std::borrow::Cow::Borrowed(format);
        }
        let extension = self.path().and_then(Path::extension).and_then(|value| value.to_str());
        if let Some(language) = extension.and_then(formats::languages::by_extension) {
            return std::borrow::Cow::Owned(language.key.clone());
        }
        match extension {
            Some(ext) if !ext.is_empty() => std::borrow::Cow::Owned(ext.to_ascii_lowercase()),
            _ => std::borrow::Cow::Borrowed("txt"),
        }
    }

    pub(crate) fn editor_settings(&self, settings: &app_io::Settings) -> app_io::editor_settings::EditorOverrides {
        settings.effective_editor(self.path(), &self.settings_type())
    }

    fn with_doc(doc: Document, stamp: Option<FileStamp>, untitled_n: u32) -> Self {
        let large = doc.buffer().len() > LARGE_FILE_BYTES;
        let buffer = if large { String::new() } else { doc.to_text() };
        let format = registry::detect(doc.path.as_deref(), &doc.buffer().slice_string(0..SNIFF_BYTES));
        let saved_snapshot =
            (doc.path.is_some() && !large && doc.buffer().len() <= crate::editor_decor::MAX_GUTTER_DIFF_BYTES)
                .then(|| doc.buffer().clone());
        Self {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            doc,
            buffer,
            large,
            view: LargeViewState::default(),
            revision: 0,
            format,
            view_mode: ViewMode::Edit,
            stamp,
            external: None,
            detached: false,
            pinned: false,
            preview_tab: false,
            bookmarks: std::collections::BTreeSet::new(),
            folded_lines: std::collections::BTreeSet::new(),
            selection_stack: Vec::new(),
            saved_snapshot,
            git_head: None,
            git_head_path: None,
            diff_cache: None,
            fold_ranges_cache: None,
            outline_cache: None,
            caret: 0..0,
            extra_carets: Vec::new(),
            snippet_session: None,
            visible: 0..VISIBLE_DEFAULT,
            pending_select: None,
            pending_scroll_sync: None,
            caret_rect: None,
            editor_scroll: egui::Vec2::ZERO,
            untitled_n,
            lossy_confirmed: false,
            codec: None,
            native_doc: None,
            scroll_pending: false,
            layout_cache: None,
            preview: None,
            preview_job: None,
            check: None,
            check_job: None,
            spell: None,
            spell_generation: 0,
            last_edit: Instant::now(),
            max_edit_len: MAX_DOCUMENT_FILE_BYTES,
            input_rejected: false,
            clipboard_rejected: false,
        }
    }

    /// Switches back to automatic detection when the tab's format was revoked (its extension was disabled or
    /// removed). Returns true when it switched.
    pub fn ensure_format_available(&mut self) -> bool {
        if self.format.is_available() {
            return false;
        }
        self.format = registry::detect(self.doc.path.as_deref(), &self.doc.buffer().slice_string(0..SNIFF_BYTES));
        if !crate::preview::available(self) {
            self.view_mode = ViewMode::Edit;
        }
        self.invalidate_preview();
        true
    }

    /// Resolves and applies the opening `ViewMode` for this tab using `EditorOverrides` and safe fallbacks.
    pub fn apply_default_view_mode(&mut self, settings: &Settings) {
        let len = self.doc.buffer().len();
        if !crate::preview::available(self) || len == 0 || len > self.format.limits().max_preview_bytes {
            self.view_mode = ViewMode::Edit;
            return;
        }
        let target = self.editor_settings(settings).view_mode.unwrap_or(settings.default_view_mode);
        if target == ViewMode::Preview
            && !self.large
            && !self.format.is_sandboxed()
            && self.format.validate(&self.text()).is_err()
        {
            self.view_mode = ViewMode::Edit;
            return;
        }
        self.view_mode = target;
    }

    pub fn untitled(n: u32) -> Self {
        Self::with_doc(Document::new(), None, n)
    }

    /// An untitled scratch buffer pre-filled with `text` and a clean undo baseline.
    pub(crate) fn scratch(text: &str, untitled_n: u32) -> Self {
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        doc.line_ending = editor_core::LineEnding::PLATFORM;
        doc.encoding = editor_core::TextEncoding::Utf8;
        Self::with_doc(doc, None, untitled_n)
    }

    /// A buffer restored from the crash journal: its text is dirty (it exists nowhere on disk). The journal holds the
    /// file image (in the document's own encoding and line endings), so both are restored with the text.
    pub fn recovered(image: &[u8], untitled_n: u32) -> Self {
        let mut doc = Document::from_bytes(image, None);
        // Recovery has no saved baseline. Do not build a second undo snapshot solely to mark it dirty.
        doc.history.forget(true);
        Self::with_doc(doc, None, untitled_n)
    }

    pub fn title(&self) -> String {
        match self.doc.path.as_deref().and_then(Path::file_name) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => format!("Untitled {}", self.untitled_n),
        }
    }

    pub fn is_large(&self) -> bool {
        self.large
    }

    /// Persistent document bytes charged against the shared load budget.
    /// The text rope is empty for native tabs. Include the preservation base and
    /// the live model, plus unique payloads retained by both undo stacks.
    pub(crate) fn admission_bytes(&self) -> usize {
        self.doc
            .footprint_bytes()
            .saturating_add(self.codec.as_ref().and_then(|c| c.original_bytes.as_ref()).map_or(0, |b| b.capacity()))
            .saturating_add(self.native_doc.as_ref().map_or(0, |n| n.memory_bytes()))
    }

    /// Estimated heap bytes held by this tab (document rope, undo history, widget mirror, layout, and preview).
    pub(crate) fn memory_footprint_hint(&self) -> usize {
        let len = self.doc.buffer().len();
        let layout = if self.layout_cache.is_some() { len.saturating_mul(LAYOUT_BYTES_PER_BYTE) } else { 0 };
        let preview =
            if self.has_preview_cache() { len.saturating_mul(preview_cache::PREVIEW_MEMORY_FACTOR) } else { 0 };
        self.admission_bytes().saturating_add(self.buffer.capacity()).saturating_add(layout).saturating_add(preview)
    }

    /// Returns cached foldable ranges for the current revision (recomputed at most once per edit).
    pub(crate) fn foldable_ranges(&mut self) -> std::sync::Arc<[crate::editor_decor::FoldRange]> {
        if let Some((rev, ref ranges)) = self.fold_ranges_cache {
            if rev == self.revision {
                return std::sync::Arc::clone(ranges);
            }
        }
        let computed: std::sync::Arc<[crate::editor_decor::FoldRange]> =
            crate::editor_decor::foldable_ranges(&self.buffer).into();
        self.fold_ranges_cache = Some((self.revision, std::sync::Arc::clone(&computed)));
        computed
    }

    /// Cached built-in structural outline for the current revision (bounded to 256 KiB / 500 items).
    pub(crate) fn builtin_outline(&mut self) -> std::sync::Arc<Vec<crate::panels::outline::OutlineRow>> {
        if let Some((rev, ref rows)) = self.outline_cache {
            if rev == self.revision {
                return std::sync::Arc::clone(rows);
            }
        }
        let rows = if self.doc.buffer().len() > outline::MAX_OUTLINE_BYTES {
            Vec::new()
        } else {
            let text_owned;
            let text: &str = if self.large {
                text_owned = self.doc.buffer().to_string();
                &text_owned
            } else {
                &self.buffer
            };
            outline::extract(text, self.format.id(), self.doc.path.as_deref())
        };
        let arc = std::sync::Arc::new(rows);
        self.outline_cache = Some((self.revision, std::sync::Arc::clone(&arc)));
        arc
    }

    /// Clears any multi-cursor extra carets and resyncs the small-file mirror when needed.
    pub fn clear_extra_carets(&mut self) {
        if !self.extra_carets.is_empty() {
            self.extra_carets.clear();
            if !self.large {
                self.resync_mirror();
            }
        }
    }

    /// Advances (`forward = true`) or rewinds (`false`) the active snippet tabstop session.
    pub fn step_snippet_stop(&mut self, forward: bool) -> bool {
        let Some(mut session) = self.snippet_session.take() else { return false };
        let cur_len = self.doc.buffer().len();
        let delta = cur_len as isize - session.last_doc_len as isize;
        let cur_stop = session.stops.get(session.index).cloned().unwrap_or(0..0);
        if delta != 0 {
            for stop in &mut session.stops {
                if stop.start >= cur_stop.end {
                    stop.start = (stop.start as isize + delta).clamp(0, cur_len as isize) as usize;
                    stop.end = (stop.end as isize + delta).clamp(0, cur_len as isize) as usize;
                } else if stop.end >= cur_stop.end {
                    stop.end = (stop.end as isize + delta).clamp(stop.start as isize, cur_len as isize) as usize;
                }
            }
            session.last_doc_len = cur_len;
        }
        let next_idx = if forward { session.index + 1 } else { session.index.saturating_sub(1) };
        if next_idx >= session.stops.len() {
            return false;
        }
        let target = self.doc.buffer().clamp_range(session.stops[next_idx].clone());
        session.index = next_idx;
        let keep = next_idx + 1 < session.stops.len();
        self.pending_select = Some(target.clone());
        self.caret = target;
        self.request_scroll();
        if keep {
            self.snippet_session = Some(session);
        }
        true
    }

    /// Drops rebuildable caches (layout, preview, diff, fold ranges, outline) on suspend or memory pressure.
    pub(crate) fn release_caches(&mut self) {
        self.layout_cache = None;
        self.diff_cache = None;
        self.fold_ranges_cache = None;
        self.outline_cache = None;
        self.release_preview();
    }

    #[cfg(test)]
    pub(crate) fn has_outline_cache(&self) -> bool {
        self.outline_cache.is_some()
    }

    /// Returns cached gutter diff marks for the current revision (computed at most once per edit).
    pub(crate) fn refresh_diff_marks(&mut self) {
        if let Some((head_gen, head)) = &self.git_head {
            if self.diff_cache.as_ref().is_some_and(|(rev, hg, _)| *rev == self.revision && *hg == *head_gen) {
                return;
            }
            let marks = crate::editor_decor::diff_marks(head, self.doc.buffer());
            self.diff_cache = Some((self.revision, *head_gen, marks));
            return;
        }
        if !self.is_dirty() || self.saved_snapshot.is_none() {
            self.diff_cache = None;
            return;
        }
        if self.diff_cache.as_ref().is_some_and(|(rev, hg, _)| *rev == self.revision && *hg == 0) {
            return;
        }
        if let Some(saved) = &self.saved_snapshot {
            let marks = crate::editor_decor::diff_marks(saved, self.doc.buffer());
            self.diff_cache = Some((self.revision, 0, marks));
        }
    }

    /// Returns sorted 1-based starting line numbers of contiguous changed hunks in the gutter diff.
    pub(crate) fn hunk_lines(&mut self) -> Vec<usize> {
        self.refresh_diff_marks();
        let Some((_, _, marks)) = &self.diff_cache else { return Vec::new() };
        let mut lines: Vec<usize> = marks.keys().copied().collect();
        lines.sort_unstable();
        let mut starts = Vec::new();
        let mut prev = None;
        for line in lines {
            if prev.is_none_or(|p: usize| line > p + 1) {
                starts.push(line);
            }
            prev = Some(line);
        }
        starts
    }

    pub fn is_dirty(&self) -> bool {
        self.native_doc.as_ref().map_or_else(|| self.doc.is_dirty(), |n| n.dirty) || self.detached
    }

    pub fn caret_pos(&self) -> LineCol {
        self.doc.buffer().line_col(self.caret.end)
    }

    pub(crate) fn set_edit_budget(&mut self, extra: usize) {
        let len = self.doc.buffer().len();
        self.max_edit_len = len.saturating_add(extra).min(MAX_DOCUMENT_FILE_BYTES).max(len);
    }

    pub(crate) fn allows_input(&mut self, bytes: usize, removed: usize) -> bool {
        if self.native_doc.is_some() {
            return false;
        }
        let current = self.doc.buffer().len();
        let fits =
            bytes <= MAX_INPUT_BYTES && current.saturating_sub(removed).saturating_add(bytes) <= self.max_edit_len;
        self.input_rejected |= !fits;
        fits
    }

    pub(crate) fn take_input_rejected(&mut self) -> bool {
        std::mem::take(&mut self.input_rejected)
    }

    pub(crate) fn mark_clipboard_rejected(&mut self) {
        self.clipboard_rejected = true;
    }

    pub(crate) fn take_clipboard_rejected(&mut self) -> bool {
        std::mem::take(&mut self.clipboard_rejected)
    }

    /// Called after the editor widget changed `buffer`.
    pub fn sync_from_buffer(&mut self) {
        if self.native_doc.is_some() {
            self.buffer.clear();
            return;
        }
        if self.buffer.contains("\r\n") {
            self.buffer = editor_core::LineEnding::normalize(&self.buffer).into_owned();
        }
        self.doc.set_text(&self.buffer);
        self.touch();
    }

    /// Replaces the whole text as one undo step (format, replace-all, ...).
    pub fn replace_text(&mut self, new: &str) {
        if let Some(native) = &mut self.native_doc {
            // A native tab has one editable model. A second rope/history would
            // drift out of sync on native undo; PDFs and sheets are not text buffers.
            if native.replace_office_text(new) {
                self.sync_native_revision();
            }
            return;
        }
        self.doc.replace_all_text(new);
        self.resync_mirror();
        self.clamp_selections();
        self.touch();
    }

    pub(crate) fn markdown_limited(&self, limit: usize) -> Result<String, String> {
        if let Some(native) = &self.native_doc {
            native.doc.to_markdown_limited(limit, &std::sync::atomic::AtomicBool::new(false))
        } else if self.doc.buffer().len() <= limit {
            Ok(self.text().into_owned())
        } else {
            Err("Document text exceeds the conversion size limit.".into())
        }
    }

    #[cfg(test)]
    pub fn native_export_markdown(&self) -> String {
        self.markdown_limited(usize::MAX).unwrap()
    }

    /// Syncs tab revision & edit timestamp after an in-place edit inside `native_doc`.
    pub(crate) fn sync_native_revision(&mut self) {
        self.touch();
    }

    /// Patches a UTF-8 byte range as a single undo step (used by editable previews).
    pub fn replace_byte_range(&mut self, range: Range<usize>, replacement: &str) -> bool {
        let range = self.doc.buffer().clamp_range(range);
        if !self.allows_input(replacement.len(), range.len()) {
            return false;
        }
        if !replacement.contains('\r') && self.doc.buffer().slice_string(range.clone()) == replacement {
            return true;
        }
        let added = self.doc.edit_normalizing(range.clone(), replacement);
        let new_caret = range.start.saturating_add(added);
        self.caret = new_caret..new_caret;
        if self.doc.buffer().len() <= LARGE_FILE_BYTES {
            self.resync_mirror();
        }
        self.clamp_selections();
        self.touch();
        true
    }

    /// Clamps `caret`, `view.sel`, and any pending selection to valid UTF-8 boundaries in the current buffer.
    pub(crate) fn clamp_selections(&mut self) {
        let buf = self.doc.buffer();
        let len = buf.len();
        self.caret = buf.clamp_range(self.caret.start.min(len)..self.caret.end.min(len));
        let clamped_sel = self.view.sel.clamped(len);
        let sel_range = buf.clamp_range(clamped_sel.anchor..clamped_sel.head);
        self.view.sel = if clamped_sel.anchor <= clamped_sel.head {
            Selection { anchor: sel_range.start, head: sel_range.end }
        } else {
            Selection { anchor: sel_range.end, head: sel_range.start }
        };
        self.view.reset_wrap_anchor();
        if let Some(pending) = self.pending_select.take() {
            self.pending_select = Some(buf.clamp_range(pending));
        }
    }

    /// The whole text. Borrowed for small tabs; building it from the rope is O(n) for large ones.
    pub fn text(&self) -> Cow<'_, str> {
        if self.large {
            Cow::Owned(self.doc.to_text())
        } else {
            Cow::Borrowed(&self.buffer)
        }
    }

    /// Re-copies the document into the widget mirror (no-op for large tabs).
    pub(crate) fn resync_mirror(&mut self) {
        self.buffer.clear();
        if !self.large {
            self.doc.buffer().write_into(&mut self.buffer);
            if self.buffer.capacity() > self.buffer.len().saturating_mul(2).max(4096) {
                self.buffer.shrink_to(self.buffer.len().max(4096));
            }
        } else if self.buffer.capacity() > 0 {
            self.buffer.shrink_to_fit();
        }
    }

    /// Records which bytes are on screen; returns whether the visible range changed.
    pub fn set_visible(&mut self, range: Range<usize>) -> bool {
        if self.visible != range {
            self.visible = range;
            true
        } else {
            false
        }
    }

    /// Instant of the last text change.
    pub fn last_edit(&self) -> Instant {
        self.last_edit
    }

    /// Time since the last text change.
    pub fn idle_for(&self) -> std::time::Duration {
        self.last_edit.elapsed()
    }

    #[cfg(test)]
    pub(crate) fn settle_for_test(&mut self) {
        self.last_edit = Instant::now() - std::time::Duration::from_secs(1);
    }

    #[cfg(test)]
    pub(crate) fn set_last_edit_for_test(&mut self, at: Instant) {
        self.last_edit = at;
    }

    pub fn undo(&mut self) {
        if let Some(native) = &mut self.native_doc {
            if native.undo() {
                self.sync_native_revision();
            }
            return;
        }
        if let Some(caret) = self.doc.undo() {
            self.after_history_move(caret);
        }
    }

    pub fn redo(&mut self) {
        if let Some(native) = &mut self.native_doc {
            if native.redo() {
                self.sync_native_revision();
            }
            return;
        }
        if let Some(caret) = self.doc.redo() {
            self.after_history_move(caret);
        }
    }

    fn after_history_move(&mut self, caret: usize) {
        self.resync_mirror();
        self.pending_select = Some(caret..caret);
        self.touch();
    }

    /// Record one document mutation, including changes to how it will be saved.
    pub(crate) fn touch(&mut self) {
        self.revision += 1;
        self.preview_tab = false;
        self.selection_stack.clear();
        self.last_edit = Instant::now();
        if !self.large && self.doc.buffer().len() > LARGE_FILE_BYTES {
            self.promote_to_large();
        }
        // The text widget's layouts are freed after each edit; hand the pages back once typing pauses.
        memtrim::after_work(self.doc.buffer().len().saturating_mul(LAYOUT_BYTES_PER_BYTE));
    }

    /// A small tab that grew past the limit (a big paste, a format, a replace-all) switches to the rope editor,
    /// dropping the widget's text mirror and layout, and keeps the caret.
    pub(crate) fn promote_to_large(&mut self) {
        self.large = true;
        self.buffer = String::new();
        self.layout_cache = None;
        self.saved_snapshot = None;
        self.git_head = None;
        self.git_head_path = None;
        self.diff_cache = None;
        let len = self.doc.buffer().len();
        self.view.sel = Selection { anchor: self.caret.start.min(len), head: self.caret.end.min(len) };
        self.view.request_scroll_to_caret();
        memtrim::after_work(len);
    }
}

impl Tab {
    pub(crate) fn take_pending_selection(&mut self) -> Option<Range<usize>> {
        self.pending_select.take().map(|range| self.doc.buffer().clamp_range(range))
    }

    /// Ask the editor view to scroll the caret into view on the next frame.
    pub fn request_scroll(&mut self) {
        self.scroll_pending = true;
    }

    pub fn take_scroll_request(&mut self) -> bool {
        std::mem::take(&mut self.scroll_pending)
    }

    /// Sets pinned state; pinning a preview tab automatically promotes it to permanent.
    pub fn set_pinned(&mut self, pinned: bool) {
        self.pinned = pinned;
        if pinned {
            self.preview_tab = false;
        }
    }

    /// Expands the current selection to the next larger semantic unit, pushing the previous range onto
    /// `selection_stack` (capped at 32 entries). Returns `true` if the selection grew.
    pub fn expand_selection(&mut self) -> bool {
        const MAX_SELECTION_STACK: usize = 32;
        let cur = self.doc.buffer().clamp_range(self.caret.clone());
        let next = {
            let text = self.text();
            line_ops::expand_selection_range(&text, cur.clone())
        };
        if next == cur {
            return false;
        }
        if self.selection_stack.last().is_some_and(|top| cur.start > top.start || top.end > cur.end) {
            self.selection_stack.clear();
        }
        if self.selection_stack.len() >= MAX_SELECTION_STACK {
            self.selection_stack.remove(0);
        }
        self.selection_stack.push(cur);
        self.caret = next.clone();
        self.pending_select = Some(next);
        true
    }

    /// Restores the previous selection pushed by `expand_selection`. Returns `true` if a range was popped.
    pub fn shrink_selection(&mut self) -> bool {
        let Some(prev) = self.selection_stack.pop() else {
            return false;
        };
        let prev = self.doc.buffer().clamp_range(prev);
        self.caret = prev.clone();
        self.pending_select = Some(prev);
        true
    }

    /// Toggles folding at `start_line` (0-based).
    pub fn toggle_fold(&mut self, start_line: usize) {
        if !self.folded_lines.remove(&start_line) {
            self.folded_lines.insert(start_line);
        }
    }

    /// Folds all regions in `ranges` by inserting their `start_line`s into `folded_lines`.
    pub fn fold_all(&mut self, ranges: &[crate::editor_decor::FoldRange]) {
        for range in ranges {
            self.folded_lines.insert(range.start_line);
        }
    }

    /// Clears all folded lines.
    pub fn unfold_all(&mut self) {
        self.folded_lines.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_switch_to_viewer_mode() {
        let _serial = perfkit::serial();
        let mut tab = Tab::untitled(1);
        assert!(!tab.is_large());
        let _ = &mut tab;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        std::fs::write(&path, "x".repeat(LARGE_FILE_BYTES + 1)).unwrap();
        let tab = Tab::open(&path, 1).unwrap();
        assert!(tab.is_large());
        assert!(tab.buffer.is_empty(), "no String mirror for large tabs");
        assert_eq!(tab.text().len(), LARGE_FILE_BYTES + 1);
    }

    #[test]
    fn a_small_tab_that_outgrows_the_widget_switches_to_the_rope_editor() {
        let mut tab = Tab::untitled(1);
        tab.replace_text("hello world");
        tab.caret = 6..11;
        assert!(!tab.is_large() && tab.buffer == "hello world");
        tab.layout_cache = None;

        let big = "line of pasted text\n".repeat(120_000); // ~2.4 MB
        tab.replace_text(&big);
        assert!(tab.is_large(), "a 2 MB paste must promote the tab");
        assert!(tab.buffer.is_empty() && tab.buffer.capacity() == 0, "the widget mirror is released");
        assert!(tab.layout_cache.is_none());
        assert_eq!(tab.text().len(), big.len());
        assert_eq!(tab.view.sel, Selection { anchor: 6, head: 11 }, "the caret carries over");

        // It behaves like any large tab from now on, including editing and undo.
        tab.doc.edit(0..0, "X", true);
        tab.touch();
        assert_eq!(tab.doc.buffer().line_text(0), "Xline of pasted text");
        tab.undo();
        tab.undo();
        assert_eq!(tab.doc.buffer().len(), "hello world".len());
    }

    #[test]
    fn heavy_operations_ask_for_a_memory_trim_and_cheap_ones_do_not() {
        formats::registry::set_disabled([]);
        use crate::tab::Transform;
        let drain = || memtrim::take_requested();
        let json = format!("[{}0]", "1,".repeat(300_000));
        let mut t = Tab::untitled(1);
        t.format = formats::registry::by_id("json").unwrap();
        t.replace_text(&json);
        drain();

        t.transform(Transform::Format).unwrap();
        assert!(drain(), "formatting a large document asks for a trim");

        t.format = formats::registry::by_id("plain").unwrap();
        let word = editor_core::SearchQuery { pattern: "1".into(), ..Default::default() }.searcher().unwrap();
        t.replace_all(&word, "2").unwrap();
        assert!(drain(), "a large replace-all asks for a trim");

        // A keystroke in a big document also asks (the request is debounced by `Housekeeping`, so a burst of typing
        // causes a single trim once it pauses).
        t.doc.edit(0..0, "x", true);
        t.touch();
        assert!(drain(), "typing in a large document asks for a trim once it pauses");

        let mut small = Tab::untitled(2);
        small.replace_text("tiny");
        drain();
        small.format = formats::registry::by_id("json").unwrap();
        small.replace_text("{\"a\":1}");
        small.transform(Transform::Format).unwrap();
        assert!(!drain(), "formatting a tiny document does not");
    }

    #[test]
    fn large_previews_ask_for_a_trim_when_the_tree_is_replaced() {
        formats::registry::set_disabled([]);
        let drain = || memtrim::take_requested();
        let mut t = Tab::untitled(1);
        t.format = formats::registry::by_id("json").unwrap();
        t.replace_text(&format!("[{}0]", "1,".repeat(100_000)));
        drain();
        assert!(t.preview().is_ok());
        assert!(drain(), "a ~200 KB preview builds a tree many times its size");
    }

    #[test]
    fn default_view_mode_opens_preview_first_with_safe_fallbacks() {
        formats::registry::set_disabled([]);
        let settings = Settings::default();
        let mut t = Tab::untitled(1);
        t.format = formats::registry::by_id("json").unwrap();
        t.replace_text("{\"ok\": true}");
        t.apply_default_view_mode(&settings);
        assert_eq!(t.view_mode, ViewMode::Preview);

        t.replace_text("{invalid");
        t.apply_default_view_mode(&settings);
        assert_eq!(t.view_mode, ViewMode::Edit, "invalid syntax falls back to Edit");

        t.replace_text("");
        t.apply_default_view_mode(&settings);
        assert_eq!(t.view_mode, ViewMode::Edit, "empty document falls back to Edit");

        let mut plain = Tab::untitled(2);
        plain.replace_text("hello");
        plain.apply_default_view_mode(&settings);
        assert_eq!(plain.view_mode, ViewMode::Edit, "plain text stays in Edit");
    }

    #[test]
    fn replace_byte_range_patches_small_and_large_tabs_with_single_undo() {
        let mut small = Tab::untitled(1);
        small.replace_text("- [ ] task one\n- [ ] task two\n");
        small.doc.mark_saved();
        assert!(small.replace_byte_range(2..5, "[x]"));
        assert_eq!(small.text(), "- [x] task one\n- [ ] task two\n");
        assert!(small.is_dirty());
        small.undo();
        assert_eq!(small.text(), "- [ ] task one\n- [ ] task two\n");

        let mut big = Tab::untitled(2);
        let pad = "a\n".repeat(30_000);
        big.replace_text(&format!("{pad}- [ ] tail\n"));
        assert!(big.is_large());
        let start = pad.len() + 2;
        assert!(big.replace_byte_range(start..start + 3, "[x]"));
        assert!(big.text().ends_with("- [x] tail\n"));
        big.undo();
        assert!(big.text().ends_with("- [ ] tail\n"));
    }

    #[test]
    fn expand_and_shrink_selection_round_trip() {
        let mut t = Tab::untitled(1);
        t.replace_text("call(\"hello world\")\nother\n");
        let pos = t.text().find("hello").unwrap() + 2;
        t.caret = pos..pos;

        let mut history = vec![t.caret.clone()];
        while t.expand_selection() {
            assert_eq!(t.pending_select.as_ref(), Some(&t.caret));
            history.push(t.caret.clone());
        }
        assert_eq!(t.caret, 0..t.text().len());
        assert!(history.len() >= 6, "expected multiple progressive levels, got {history:?}");

        // Shrinking unwinds every pushed selection back to the original caret.
        for expected in history[..history.len() - 1].iter().rev() {
            assert!(t.shrink_selection());
            assert_eq!(&t.caret, expected);
            assert_eq!(t.pending_select.as_ref(), Some(expected));
        }
        assert!(!t.shrink_selection(), "stack should now be empty");

        // Moving caret outside the stack top clears stale history.
        assert!(t.expand_selection());
        t.caret = 20..20; // inside "other"
        assert!(t.expand_selection());
        assert!(t.shrink_selection());
        assert_eq!(t.caret, 20..20);
        assert!(!t.shrink_selection());
    }

    #[test]
    fn preview_tab_promotes_on_edit_and_pin() {
        let mut t = Tab::untitled(1);
        assert!(!t.preview_tab);
        t.preview_tab = true;
        t.replace_text("edited");
        assert!(!t.preview_tab, "editing a preview tab promotes it to permanent");

        t.preview_tab = true;
        t.buffer.push('!');
        t.sync_from_buffer();
        assert!(!t.preview_tab, "sync_from_buffer promotes a preview tab");

        t.preview_tab = true;
        t.set_pinned(true);
        assert!(t.pinned && !t.preview_tab, "pinning a preview tab promotes it");

        t.toggle_fold(2);
        assert!(t.folded_lines.contains(&2));
        t.toggle_fold(2);
        assert!(!t.folded_lines.contains(&2));
        t.toggle_fold(4);
        t.unfold_all();
        assert!(t.folded_lines.is_empty());
    }
}
