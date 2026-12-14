//! Preview pane: one renderer per `Preview` variant, independent of the file format.

pub mod export;
mod markdown;
pub(crate) mod pages;
#[cfg(test)]
mod source_tests;
mod table;
mod tree;

pub(crate) use markdown::ParsedMarkdown;

use crate::{i18n::tr, tab::Tab};
use egui::{RichText, ScrollArea, Ui};
use formats::Preview;
use std::ops::Range;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PreviewOutcome {
    pub jump: Option<Range<usize>>,
    pub patch: Option<(Range<usize>, String)>,
    pub sync_editor_byte: Option<usize>,
    pub sync_editor_ratio: Option<f32>,
}

#[derive(Clone, Copy, Debug)]
struct SyncState {
    uid: u64,
    last_revision: u64,
    last_caret: usize,
    last_visible_start: usize,
    last_preview_scroll_y: f32,
    suppress_visible_sync: bool,
    jump_target: Option<usize>,
    pending_initial_sync: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrivePreview {
    None,
    Visible,
    CaretEnsureVisible,
}

#[derive(Default)]
pub struct PreviewRenderer {
    markdown_cache: Option<markdown::ParsedMarkdown>,
    sync: Option<SyncState>,
    last_tree_max_y: f32,
    used_markdown_fonts: bool,
}

#[derive(Clone, Default)]
struct MarkdownScrollId(Option<egui::Id>);

fn markdown_scroll_id(uid: u64) -> egui::Id {
    egui::Id::unique(("preview-markdown-scroll", uid))
}

pub(crate) fn forget_tab(ctx: &egui::Context, uid: u64) {
    tree::forget(ctx, uid);
    table::forget(ctx, uid);
    pages::forget(ctx, uid);
    ctx.data_mut(|data| {
        if let Some(MarkdownScrollId(Some(id))) = data.remove_temp::<MarkdownScrollId>(markdown_scroll_id(uid)) {
            data.remove::<egui::scroll_area::State>(id);
        }
    });
}

/// Drops derived preview index tables (`visible_rows`, `matched_ids`, `ancestor_ids`) for a hidden or
/// background tab while keeping user filter text, sort column, column widths, and expanded branches.
pub fn release_cached_state(ctx: &egui::Context, uid: u64) {
    let freed = ctx.data_mut(|data| {
        tree::release_cached_in(data, uid)
            .saturating_add(table::release_cached_in(data, uid))
            .saturating_add(pages::release_cached_in(data, uid))
    });
    memtrim::after_work(freed);
}

#[cfg(test)]
pub(crate) fn table_has_visible_rows(ctx: &egui::Context, uid: u64) -> bool {
    table::has_visible_rows(ctx, uid)
}

#[cfg(test)]
pub(crate) fn seed_table_filter_and_sort(ctx: &egui::Context, uid: u64, filter: &str, sort: (usize, bool)) {
    table::seed_filter_and_sort(ctx, uid, filter, sort);
}

impl PreviewRenderer {
    pub fn release(&mut self) {
        if self.markdown_cache.take().is_some() {
            memtrim::after_work(512 * 1024);
        }
        self.last_tree_max_y = 0.0;
    }

    pub(crate) fn release_for_tab(&mut self, uid: u64) {
        if self.markdown_cache.as_ref().is_some_and(|m| m.key.0 == uid) {
            self.markdown_cache = None;
            memtrim::after_work(512 * 1024);
        }
        if self.sync.is_some_and(|s| s.uid == uid) {
            self.sync = None;
            self.last_tree_max_y = 0.0;
        }
    }

    /// Releases cached preview data and, if Markdown preview previously rasterized heading/code font sizes into
    /// egui's font atlas, resets the atlas once so freed glyph pages can return to the OS.
    pub(crate) fn release_with_ctx(&mut self, ctx: &egui::Context) {
        self.release();
        if std::mem::take(&mut self.used_markdown_fonts) {
            crate::theme::reset_font_atlas(ctx);
            memtrim::after_work(4 * 1024 * 1024);
        }
    }

    #[cfg(test)]
    pub(crate) fn markdown_key(&self) -> Option<(u64, u64)> {
        self.markdown_cache.as_ref().map(|m| m.key)
    }

    pub(crate) fn markdown_scroll_id(ctx: &egui::Context, uid: u64) -> Option<egui::Id> {
        ctx.data(|d| d.get_temp::<MarkdownScrollId>(markdown_scroll_id(uid)).and_then(|s| s.0))
    }

    #[cfg(test)]
    pub fn show(&mut self, ui: &mut Ui, tab: &mut Tab) -> Option<Range<usize>> {
        self.show_impl(ui, tab, false, &app_io::Settings::default()).jump
    }

    #[cfg(test)]
    pub(crate) fn show_split(&mut self, ui: &mut Ui, tab: &mut Tab, settings: &app_io::Settings) -> PreviewOutcome {
        self.show_with_mode(ui, tab, false, settings, true)
    }

    pub fn show_background(
        &mut self,
        ui: &mut Ui,
        tab: &mut Tab,
        settings: &app_io::Settings,
        split_mode: bool,
    ) -> PreviewOutcome {
        self.show_with_mode(ui, tab, true, settings, split_mode)
    }

    #[cfg(test)]
    fn show_impl(
        &mut self,
        ui: &mut Ui,
        tab: &mut Tab,
        background: bool,
        settings: &app_io::Settings,
    ) -> PreviewOutcome {
        self.show_with_mode(ui, tab, background, settings, false)
    }

    fn show_with_mode(
        &mut self,
        ui: &mut Ui,
        tab: &mut Tab,
        background: bool,
        settings: &app_io::Settings,
        split_mode: bool,
    ) -> PreviewOutcome {
        let (uid, revision) = (tab.uid, tab.revision);
        let pending = if background { None } else { tab.is_preview_pending() };
        let format = tab.format.clone();
        let format_name = format.name();
        let file_len = tab.doc.buffer().len();
        let caret_byte = tab.caret.end;
        let visible_start = tab.visible.start;
        let has_pending_select = tab.pending_select.is_some();
        let visible_contains_caret = tab.visible.contains(&caret_byte);
        let sync_ratio = scroll_ratio(visible_start, file_len);
        let tab_changed = self.sync.is_none_or(|s| s.uid != uid);
        if tab_changed {
            self.last_tree_max_y = 0.0;
        }
        let state = match if background { tab.preview_background(ui.ctx()) } else { tab.preview() } {
            Ok(s) => s,
            Err(wait) => {
                ui.ctx().request_repaint_after(wait);
                ui.label(tr("preview.rendering", "Rendering…"));
                return PreviewOutcome::default();
            }
        };
        let stale = state.revision != revision;
        let source_current = !stale && state.error.is_none();
        let mut sync_st = match self.sync {
            Some(s) if s.uid == uid => s,
            _ => SyncState {
                uid,
                last_revision: state.revision,
                last_caret: caret_byte,
                last_visible_start: visible_start,
                last_preview_scroll_y: 0.0,
                suppress_visible_sync: false,
                jump_target: None,
                pending_initial_sync: false,
            },
        };
        let rev_changed = sync_st.last_revision != state.revision;
        let caret_changed = sync_st.last_caret != caret_byte;
        let visible_changed = sync_st.last_visible_start != visible_start;
        let drive_mode = if has_pending_select {
            DrivePreview::None
        } else if sync_st.jump_target == Some(caret_byte) {
            sync_st.jump_target = None;
            sync_st.last_caret = caret_byte;
            sync_st.last_visible_start = visible_start;
            sync_st.suppress_visible_sync = false;
            sync_st.pending_initial_sync = false;
            DrivePreview::None
        } else {
            sync_st.jump_target = None;
            if sync_st.suppress_visible_sync {
                if visible_changed {
                    sync_st.last_visible_start = visible_start;
                    sync_st.suppress_visible_sync = false;
                } else if caret_changed {
                    sync_st.suppress_visible_sync = false;
                }
            }
            let effective_visible_changed =
                !sync_st.suppress_visible_sync && visible_start != sync_st.last_visible_start;
            if std::mem::take(&mut sync_st.pending_initial_sync) {
                if caret_byte > 0 && split_mode && visible_contains_caret {
                    DrivePreview::CaretEnsureVisible
                } else {
                    DrivePreview::Visible
                }
            } else if tab_changed {
                if visible_start > 0 && !visible_contains_caret {
                    DrivePreview::Visible
                } else if split_mode && caret_byte > 0 {
                    DrivePreview::CaretEnsureVisible
                } else {
                    DrivePreview::None
                }
            } else if caret_changed && split_mode {
                DrivePreview::CaretEnsureVisible
            } else if effective_visible_changed {
                DrivePreview::Visible
            } else {
                DrivePreview::None
            }
        };

        if stale {
            let p = crate::theme::palette(ui);
            ui.label(RichText::new(tr("preview.updating", "Updating preview…")).small().color(p.info()));
        }
        if let Some(err) = state.error.as_ref().filter(|_| !stale) {
            let p = crate::theme::palette(ui);
            let at = err
                .pos
                .map(|pos| {
                    tr("preview.error_pos", " (line {line}, col {col})")
                        .replace("{line}", &pos.line.to_string())
                        .replace("{col}", &pos.col.to_string())
                })
                .unwrap_or_default();
            let err_text = tr("preview.format_error", "{format} error{at}: {message}")
                .replace("{format}", format_name)
                .replace("{at}", &at)
                .replace("{message}", &err.message);
            egui::Frame::new()
                .fill(p.danger().gamma_multiply(0.14))
                .stroke(egui::Stroke::new(1.0, p.danger().gamma_multiply(0.45)))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(err_text).color(p.danger()));
                });
            ui.add_space(6.0);
        }
        // The last good preview stays on screen, dimmed, while stale or until the text is valid again.
        let dim = stale || state.error.is_some();
        let area = ui.available_rect_before_wrap();
        if let Some(wait) = pending {
            ui.ctx().request_repaint_after(wait);
        }
        // Releasing every non-Markdown frame also erased the tree's previous scroll extent,
        // preventing proportional synchronization when switching from source to preview.
        if (self.markdown_cache.is_some() || self.used_markdown_fonts)
            && !matches!(state.preview.as_deref(), Some(Preview::Markdown(_) | Preview::Pages(_)))
        {
            self.release_with_ctx(ui.ctx());
        }

        let mut outcome = PreviewOutcome::default();
        let mut meta: Option<(f32, f32, Option<usize>, bool, bool)> = None;
        match state.preview.as_deref() {
            Some(preview @ (Preview::Tree(_) | Preview::IndexedJson(_))) => {
                let auto_depth = settings
                    .builtin_setting("drin.json", "auto_expand_depth")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize);
                let fold = tree::toolbar(ui, preview, uid, state.revision, auto_depth);
                let collapsed_all = fold == Some(tree::Fold::CollapseAll);
                let sa = ScrollArea::both().id_salt(("tree-preview", uid)).auto_shrink(false);
                let tree_sync = tree::TreeSync {
                    split_mode,
                    active_byte: (split_mode && source_current).then_some(caret_byte),
                    follow_caret: !collapsed_all && drive_mode == DrivePreview::CaretEnsureVisible,
                    scroll_ratio: (!collapsed_all && drive_mode == DrivePreview::Visible).then_some(sync_ratio),
                    last_max_y: self.last_tree_max_y,
                };
                let res = tree::show(ui, sa, preview, uid, state.revision, fold, source_current, tree_sync);
                self.last_tree_max_y = res.max_y;
                outcome = res.outcome;
                let drove = !collapsed_all && drive_mode != DrivePreview::None;
                meta = Some((res.scroll_y, res.max_y, res.top_byte, collapsed_all, drove));
            }
            Some(Preview::Markdown(text)) => {
                self.used_markdown_fonts = true;
                let key = (uid, state.revision);
                if self.markdown_cache.as_ref().is_none_or(|c| c.key != key) {
                    self.markdown_cache = Some(markdown::ParsedMarkdown::parse(key, text));
                }
                if let Some(doc) = &mut self.markdown_cache {
                    let avail_h = ui.available_height();
                    let was_measured = doc.is_measured();
                    let active_entry = if split_mode && source_current { doc.entry_for_byte(caret_byte) } else { None };
                    let mut sa = ScrollArea::vertical().id_salt(("markdown-preview", uid)).auto_shrink(false);
                    if was_measured {
                        match drive_mode {
                            DrivePreview::Visible => {
                                if let Some(target_y) = doc.offset_for_byte(visible_start) {
                                    sa = sa.vertical_scroll_offset(target_y);
                                }
                            }
                            DrivePreview::CaretEnsureVisible => {
                                if let Some(entry_idx) = active_entry.or_else(|| doc.entry_for_byte(caret_byte)) {
                                    if let Some((y0, y1)) = doc.entry_span_y(entry_idx) {
                                        let cur_y = Self::markdown_scroll_id(ui.ctx(), uid)
                                            .and_then(|sid| egui::scroll_area::State::load(ui.ctx(), sid))
                                            .map_or(0.0, |s| s.clamped_offset().y);
                                        if y0 < cur_y || y1 > cur_y + avail_h {
                                            sa = sa.vertical_scroll_offset((y0 - avail_h * 0.35).max(0.0));
                                        }
                                    }
                                }
                            }
                            DrivePreview::None => {}
                        }
                    }
                    let res = doc.show_synced(
                        ui,
                        sa,
                        text,
                        source_current,
                        markdown::MarkdownSync { split_mode, active_entry },
                    );
                    if !was_measured && drive_mode != DrivePreview::None && doc.max_scroll_y(avail_h) > 0.0 {
                        let needs_initial = match drive_mode {
                            DrivePreview::Visible => doc.offset_for_byte(visible_start).is_some_and(|y| y > 0.5),
                            DrivePreview::CaretEnsureVisible => doc
                                .entry_for_byte(caret_byte)
                                .and_then(|e| doc.entry_span_y(e))
                                .is_some_and(|(_, y1)| y1 > avail_h),
                            DrivePreview::None => false,
                        };
                        if needs_initial {
                            sync_st.pending_initial_sync = true;
                            ui.ctx().request_repaint();
                        }
                    }
                    outcome = res.outcome;
                    ui.data_mut(|data| {
                        data.insert_temp(markdown_scroll_id(uid), MarkdownScrollId(Some(res.scroll_id)));
                    });
                    meta = Some((
                        res.scroll_y,
                        res.max_y,
                        res.top_byte,
                        false,
                        was_measured && drive_mode != DrivePreview::None,
                    ));
                }
            }
            Some(Preview::Pages(doc_pages)) => {
                self.used_markdown_fonts = true;
                pages::show(ui, uid, state.revision, doc_pages);
            }
            Some(Preview::IndexedCsv(csv)) => {
                let max_rows = settings
                    .builtin_setting("drin.csv", "preview_rows")
                    .and_then(|v| v.as_u64())
                    .map(|n| (n as usize).clamp(1_000, 50_000));
                let active_row = if split_mode && source_current { csv.row_at_offset(caret_byte) } else { None };
                let scroll_to_row = match drive_mode {
                    DrivePreview::CaretEnsureVisible => {
                        active_row.or_else(|| csv.row_at_offset(caret_byte)).map(|r| (r, true))
                    }
                    DrivePreview::Visible => csv.row_at_offset(visible_start).or(Some(0)).map(|r| (r, false)),
                    DrivePreview::None => None,
                };
                let res = table::show_indexed_synced(
                    ui,
                    uid,
                    state.revision,
                    csv,
                    source_current,
                    max_rows,
                    table::TableSync { split_mode, active_row, scroll_to_row, scroll_ratio: None },
                );
                outcome = res.outcome;
                meta = Some((res.scroll_y, res.max_y, res.top_byte, false, drive_mode != DrivePreview::None));
            }
            Some(Preview::Table(t)) => {
                let res = table::show_table_synced(
                    ui,
                    uid,
                    state.revision,
                    t,
                    table::TableSync {
                        split_mode,
                        active_row: None,
                        scroll_to_row: None,
                        scroll_ratio: (drive_mode == DrivePreview::Visible).then_some(sync_ratio),
                    },
                );
                outcome = res.outcome;
                meta = Some((res.scroll_y, res.max_y, None, false, drive_mode == DrivePreview::Visible));
            }
            Some(Preview::TooLarge { limit_bytes }) => {
                let kb = |b: usize| format!("{} KB", b / 1024);
                let msg = tr(
                    "preview.too_large",
                    "{format} preview is limited to files under {limit} (this one is {actual}).",
                )
                .replace("{format}", format_name)
                .replace("{limit}", &kb(*limit_bytes))
                .replace("{actual}", &kb(file_len));
                ui.label(RichText::new(msg).weak());
            }
            Some(Preview::None) | None => {
                let msg = tr("preview.none", "No preview for {format}").replace("{format}", format_name);
                ui.label(RichText::new(msg).weak());
            }
        }
        if dim {
            // Regardless of the renderer, no action can safely target a stale byte range.
            outcome = PreviewOutcome::default();
            // A veil in the panel colour: the stale result is still readable, but clearly not current.
            let veil = ui.visuals().panel_fill.gamma_multiply(0.55);
            ui.painter().rect_filled(area, 0.0, veil);
        }

        sync_st.last_revision = state.revision;
        sync_st.last_caret = caret_byte;
        sync_st.last_visible_start = visible_start;
        if let Some((scroll_y, max_y, top_byte, collapsed_all, edit_drove_preview)) = meta {
            if tab_changed || rev_changed || edit_drove_preview || collapsed_all {
                sync_st.last_preview_scroll_y = scroll_y;
            } else if split_mode
                && source_current
                && outcome.jump.is_none()
                && (scroll_y - sync_st.last_preview_scroll_y).abs() > 1.0
            {
                sync_st.last_preview_scroll_y = scroll_y;
                sync_st.suppress_visible_sync = true;
                let effective_top = if scroll_y <= 0.5 { Some(0) } else { top_byte };
                if let Some(byte) = effective_top {
                    outcome.sync_editor_byte = Some(byte);
                } else if max_y > 0.0 {
                    outcome.sync_editor_ratio = Some((scroll_y / max_y).clamp(0.0, 1.0));
                }
            }
            if let Some(range) = &outcome.jump {
                sync_st.jump_target = Some(range.end);
                sync_st.last_preview_scroll_y = scroll_y;
            }
        }
        self.sync = Some(sync_st);
        outcome
    }
}

/// Approximate vertical scroll fraction `[0.0, 1.0]` from the first visible byte in a file of `len` bytes.
pub fn scroll_ratio(visible_start: usize, len: usize) -> f32 {
    if len == 0 {
        0.0
    } else {
        (visible_start as f32 / len as f32).clamp(0.0, 1.0)
    }
}

/// Whether the preview pane has anything useful to show for this tab.
pub fn available(tab: &Tab) -> bool {
    tab.native_doc.is_none() && tab.format.id() != "plain"
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Pos2, RawInput, Rect, Vec2};

    fn markdown_tab(text: &str) -> Tab {
        let mut tab = Tab::untitled(1);
        tab.format = formats::registry::by_id("markdown").unwrap();
        tab.replace_text(text);
        tab
    }

    fn run(ctx: &Context, renderer: &mut PreviewRenderer, tab: &mut Tab) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            renderer.show(ui, tab);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn scroll_ratio_clamps_to_unit_interval() {
        assert_eq!(scroll_ratio(0, 0), 0.0);
        assert_eq!(scroll_ratio(0, 100), 0.0);
        assert!((scroll_ratio(50, 100) - 0.5).abs() < 1e-6);
        assert_eq!(scroll_ratio(200, 100), 1.0);
    }

    /// A Markdown file is hostile input: `![](path)` must never make the app read that path (it could be
    /// `/dev/zero`, a FIFO, or a private file). egui_extras' file/image loaders therefore must not be built in.
    #[test]
    fn markdown_images_never_install_file_loaders_or_read_local_paths() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.png");
        std::fs::write(&secret, b"not really a png").unwrap();
        let mut tab = markdown_tab(&format!(
            "![pic]({})\n\n![dev](/dev/zero)\n\n![web](https://example.com/x.png)\n",
            secret.display()
        ));
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let mut renderer = PreviewRenderer::default();
        for _ in 0..3 {
            run(&ctx, &mut renderer, &mut tab);
        }
        let loaders = ctx.loaders();
        assert_eq!(loaders.bytes.lock().len(), 1, "only egui's built-in include loader may exist");
        assert!(loaders.image.lock().is_empty(), "no image decoder/loader may be installed");
    }

    #[test]
    fn markdown_still_renders_text_and_reports_no_error() {
        let mut tab = markdown_tab("# Title\n\nsome *text*\n");
        let ctx = Context::default();
        crate::theme::install_fonts(&ctx);
        let mut renderer = PreviewRenderer::default();
        run(&ctx, &mut renderer, &mut tab);
        assert!(tab.preview().unwrap().error.is_none());
    }

    #[test]
    fn plain_text_has_no_preview_and_known_formats_do() {
        let plain = Tab::untitled(2);
        assert!(!available(&plain));
        assert!(available(&markdown_tab("x")));
    }

    fn doc(kb: usize) -> String {
        "## Heading\n\nSome *emphasis*, `code` and a [link](http://x.y).\n\n- one\n- two\n\n".repeat(kb * 1024 / 72)
    }

    /// Idle frames of the Markdown preview must not parse and lay out the document again.
    #[test]
    fn idle_frames_of_a_big_markdown_preview_reuse_the_parse() {
        let _serial = perfkit::serial();
        let mut tab = markdown_tab(&doc(150));
        let (ctx, mut renderer) = (Context::default(), PreviewRenderer::default());
        crate::theme::install_fonts(&ctx);
        for _ in 0..3 {
            run(&ctx, &mut renderer, &mut tab);
        }
        let ((), stats) = perfkit::measure(|| {
            for _ in 0..20 {
                run(&ctx, &mut renderer, &mut tab);
            }
        });
        assert!(stats.peak_extra < 32 * 1024 * 1024, "idle preview frames peaked at {} bytes", stats.peak_extra);
    }

    #[test]
    fn editing_the_markdown_invalidates_the_cached_parse() {
        let _serial = perfkit::serial();
        let mut tab = markdown_tab("# first\n");
        let (ctx, mut renderer) = (Context::default(), PreviewRenderer::default());
        crate::theme::install_fonts(&ctx);
        run(&ctx, &mut renderer, &mut tab);
        let before = renderer.markdown_key();
        tab.replace_text("# second\n");
        run(&ctx, &mut renderer, &mut tab);
        assert_ne!(renderer.markdown_key(), before, "a new revision rebuilds the cache");
        assert_eq!(renderer.markdown_key(), Some((tab.uid, tab.revision)));
    }

    #[test]
    fn switching_markdown_tabs_releases_the_previous_viewer() {
        let _serial = perfkit::serial();
        let mut first = markdown_tab("# first\n");
        let mut second = markdown_tab("# second\n");
        let (ctx, mut renderer) = (Context::default(), PreviewRenderer::default());
        crate::theme::install_fonts(&ctx);
        run(&ctx, &mut renderer, &mut first);
        run(&ctx, &mut renderer, &mut second);
        assert_eq!(renderer.markdown_key(), Some((second.uid, second.revision)));
        renderer.release();
        assert!(renderer.markdown_key().is_none());
    }

    #[test]
    fn the_last_good_tree_stays_visible_but_dimmed_while_the_json_is_invalid() {
        use egui::epaint::Shape;
        // The veil is the only translucent rectangle in the pane.
        fn collect(shape: &Shape, out: &mut Vec<(String, f32)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), 1.0)),
                Shape::Rect(r) if r.fill.a() > 0 && r.fill.a() < 255 => {
                    out.push(("<veil>".to_owned(), f32::from(r.fill.a()) / 255.0))
                }
                Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let mut tab = Tab::untitled(1);
        tab.format = formats::registry::by_id("json").unwrap();
        tab.replace_text(r#"{"name": "Drin"}"#);
        let (ctx, mut renderer) = (Context::default(), PreviewRenderer::default());
        let frame = |ctx: &Context, renderer: &mut PreviewRenderer, tab: &mut Tab, t: f64| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                time: Some(t),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                renderer.show(ui, tab);
            });
            out.textures_delta.clear();
            let mut found = Vec::new();
            out.shapes.iter().for_each(|s| collect(&s.shape, &mut found));
            found
        };
        let mut t = 0.0;
        let mut texts = Vec::new();
        for _ in 0..200 {
            t += 0.25;
            tab.settle_for_test();
            texts = frame(&ctx, &mut renderer, &mut tab, t);
            if texts.iter().any(|(s, _)| s.contains("Drin")) {
                break;
            }
        }
        assert!(texts.iter().any(|(s, _)| s.contains("Drin")), "valid preview shown");
        assert!(!texts.iter().any(|(s, _)| s == "<veil>"), "no veil while the text is valid");
        tab.replace_text(r#"{"name": "#);
        for _ in 0..200 {
            t += 0.25;
            tab.settle_for_test();
            texts = frame(&ctx, &mut renderer, &mut tab, t);
            if texts.iter().any(|(s, _)| s.contains("error")) {
                break;
            }
        }
        assert!(texts.iter().any(|(s, _)| s.contains("error")), "the error is reported: {texts:?}");
        assert!(texts.iter().any(|(s, _)| s.contains("Drin")), "the last good tree is still drawn: {texts:?}");
        assert!(texts.iter().any(|(s, _)| s == "<veil>"), "and veiled: {texts:?}");
    }

    #[test]
    fn switching_tree_tabs_resets_previous_tabs_max_scroll_extent() {
        formats::registry::set_disabled([]);
        let mut tall = Tab::untitled(1);
        tall.format = formats::registry::by_id("json").unwrap();
        let items: Vec<String> = (0..120).map(|i| format!("\"k{i}\":{i}")).collect();
        tall.replace_text(&format!("{{{}}}", items.join(",")));
        tall.visible = 100..200;

        let mut short = Tab::untitled(2);
        short.format = formats::registry::by_id("json").unwrap();
        short.replace_text("{\"a\":1}");

        let (ctx, mut renderer) = (Context::default(), PreviewRenderer::default());
        run(&ctx, &mut renderer, &mut tall);
        assert!(renderer.last_tree_max_y > 0.0);
        run(&ctx, &mut renderer, &mut short);
        assert_eq!(renderer.last_tree_max_y, 0.0);
    }
}
