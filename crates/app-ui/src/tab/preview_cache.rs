//! Cached preview, recomputed when the text changes (debounced for big documents).

use super::Tab;
use formats::{indexed_csv, indexed_json, Diagnostic, Preview};
use std::{
    borrow::Cow,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

/// Documents up to this size are re-previewed on every keystroke; bigger ones wait for typing to pause.
pub(crate) const IMMEDIATE_LIMIT: usize = 64 * 1024;
/// Rough ratio of a preview's parse-tree memory to the text it was built from.
pub(crate) const PREVIEW_MEMORY_FACTOR: usize = 20;
pub(super) const DEBOUNCE: Duration = Duration::from_millis(250);
pub(super) const RETRY: Duration = Duration::from_millis(100);
static PREVIEW_BUSY: AtomicBool = AtomicBool::new(false);

pub(super) struct PreviewLease;
impl PreviewLease {
    pub(super) fn acquire() -> Option<Self> {
        PREVIEW_BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Self)
    }
}
impl Drop for PreviewLease {
    fn drop(&mut self) {
        PREVIEW_BUSY.store(false, Ordering::Release);
    }
}

pub(super) struct PreviewJob {
    cancelled: Arc<AtomicBool>,
    revision: u64,
    format: formats::registry::FormatHandle,
    receive: mpsc::Receiver<(formats::FormatResult<Preview>, PreviewLease)>,
}

impl Drop for PreviewJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

// A Buffer clone is a cheap rope snapshot. Do all prefix selection and flattening on the worker.
pub(super) fn materialize(
    buffer: &editor_core::Buffer,
    limit: Option<usize>,
    cancelled: &AtomicBool,
) -> Option<(String, bool)> {
    if cancelled.load(Ordering::Relaxed) {
        return None;
    }
    let prefix = limit.filter(|&max| max < buffer.len());
    let end = prefix.map_or_else(|| buffer.len(), |max| buffer.line_aligned_prefix(max));
    let mut text = String::with_capacity(end);
    for chunk in buffer.chunks() {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let remaining = end - text.len();
        if remaining <= chunk.len() {
            text.push_str(chunk.get(..remaining)?);
            break;
        }
        text.push_str(chunk);
    }
    Some((text, prefix.is_some()))
}

pub struct PreviewState {
    pub(crate) revision: u64,
    /// Last successfully built preview; kept while the text is temporarily invalid.
    pub preview: Option<Arc<Preview>>,
    pub error: Option<Diagnostic>,
}

/// The outcome of validating (not previewing) one revision of the text.
pub struct CheckState {
    pub(super) revision: u64,
    pub(super) checked: bool,
    pub(super) error: Option<Diagnostic>,
}

impl Tab {
    /// Keeps the diagnostic (shown in the status bar, used by "jump to error") current. With the preview pane visible
    /// the preview model provides it; with the pane hidden only `Format::validate` runs, which for JSON, YAML, TOML
    /// and CSV builds no tree at all. Returns how long until a debounced re-check is due.
    #[cfg(test)]
    pub fn refresh_diagnostic(&mut self, preview_visible: bool) -> Option<Duration> {
        self.refresh_diagnostic_in(preview_visible, None)
    }

    /// Like [`Tab::refresh_diagnostic`]; sandboxed (extension) formats are only ever checked on a worker, which
    /// needs `ctx` to report back.
    pub fn refresh_diagnostic_in(&mut self, preview_visible: bool, ctx: Option<&egui::Context>) -> Option<Duration> {
        if preview_visible {
            // The renderer already polls preview_background in this frame. Running preview()
            // here first would flatten and parse large documents synchronously on the UI thread.
            self.cancel_sandboxed_check();
            if ctx.is_some() || self.format.is_sandboxed() {
                return None;
            }
            let _ = self.preview();
            return self.is_preview_pending();
        }
        self.preview_job = None;
        if self.format.is_sandboxed() {
            return self.refresh_sandboxed_check(ctx);
        }
        if self.check.as_ref().is_some_and(|c| c.revision == self.revision) {
            return None;
        }
        let idle = self.last_edit.elapsed();
        if self.doc.buffer().len() > IMMEDIATE_LIMIT && idle < DEBOUNCE && self.check.is_some() {
            return Some(DEBOUNCE - idle);
        }
        let too_big = self.doc.buffer().len() > self.format.limits().max_preview_bytes;
        let error = if too_big { None } else { self.format.validate(&self.text()).err() };
        self.check = Some(CheckState { revision: self.revision, checked: !too_big, error });
        None
    }

    /// Returns the cached preview only if it already matches the current revision (never blocks).
    pub(crate) fn preview_if_current(&self) -> Option<&PreviewState> {
        self.preview.as_ref().filter(|p| p.revision == self.revision)
    }

    pub(crate) fn preview_input_owned(&self) -> (String, bool) {
        let (text, truncated) = self.preview_input();
        (text.into_owned(), truncated)
    }

    /// Returns the preview state, rebuilding it if stale. `Err(wait)` means a rebuild is pending.
    pub fn preview(&mut self) -> Result<&PreviewState, Duration> {
        let stale = self.preview.as_ref().is_none_or(|p| p.revision != self.revision);
        if stale {
            let idle = self.last_edit.elapsed();
            if self.doc.buffer().len() > IMMEDIATE_LIMIT && idle < DEBOUNCE && self.preview.is_some() {
                return self.preview.as_ref().ok_or(DEBOUNCE - idle);
            }
            self.rebuild_preview();
        }
        self.preview.as_ref().ok_or(DEBOUNCE)
    }

    /// The UI uses this path for expensive preview models. Tiny documents keep their immediate response.
    pub fn preview_background(&mut self, ctx: &egui::Context) -> Result<&PreviewState, Duration> {
        let size = self.doc.buffer().len();
        // Sandboxed (extension) formats never run on the UI thread, however small the document.
        let immediate = size <= IMMEDIATE_LIMIT && !self.format.is_sandboxed();
        if immediate || size > self.format.limits().max_preview_bytes {
            self.preview_job = None;
            return self.preview();
        }
        if self
            .preview_job
            .as_ref()
            .is_some_and(|job| job.revision != self.revision || !Arc::ptr_eq(&job.format, &self.format))
        {
            self.preview_job = None;
        }
        if let Some(job) = &self.preview_job {
            match job.receive.try_recv() {
                Ok((result, _lease)) => {
                    self.preview_job = None;
                    self.install_preview(result);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.preview_job = None;
                    self.install_preview(Err(Diagnostic::new("Preview worker stopped")));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    return self.preview.as_ref().ok_or(Duration::from_secs(1));
                }
            }
        }
        if self.preview.as_ref().is_some_and(|p| p.revision == self.revision) {
            return self.preview.as_ref().ok_or(RETRY);
        }
        let idle = self.last_edit.elapsed();
        if idle < DEBOUNCE {
            ctx.request_repaint_after(DEBOUNCE - idle);
            return self.preview.as_ref().ok_or(DEBOUNCE - idle);
        }
        let Some(lease) = PreviewLease::acquire() else {
            ctx.request_repaint_after(RETRY);
            return self.preview.as_ref().ok_or(RETRY);
        };
        let buffer = self.doc.buffer().clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let revision = self.revision;
        let format = self.format.clone();
        let worker_format = format.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("drin-preview".into()).spawn(move || {
            let Some((text, truncated)) = materialize(&buffer, worker_format.preview_prefix_bytes(), &stop) else {
                return;
            };
            drop(buffer);
            let bytes = text.len();
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let result = parse_with_cancel(worker_format.as_ref(), Cow::Owned(text), truncated, &stop);
            memtrim::after_work(bytes.saturating_mul(PREVIEW_MEMORY_FACTOR));
            // Keep the single large-model slot until installed or released on a visibility change.
            if !stop.load(Ordering::Relaxed) && send.send((result, lease)).is_ok() {
                ctx.request_repaint();
            }
        }) {
            Ok(_) => self.preview_job = Some(PreviewJob { revision, format, receive, cancelled }),
            Err(e) => self.install_preview(Err(Diagnostic::new(format!("Could not start preview: {e}")))),
        }
        self.preview.as_ref().ok_or(Duration::from_secs(1))
    }

    pub fn is_preview_pending(&self) -> Option<Duration> {
        let stale = self.preview.as_ref().is_some_and(|p| p.revision != self.revision);
        stale.then(|| DEBOUNCE.saturating_sub(self.last_edit.elapsed()))
    }

    /// Current diagnostic, if the text is invalid for its format.
    pub fn diagnostic(&self) -> Option<&Diagnostic> {
        if let Some(check) = self.check.as_ref().filter(|c| c.revision == self.revision) {
            return check.error.as_ref();
        }
        self.preview.as_ref().filter(|p| p.revision == self.revision).and_then(|p| p.error.as_ref())
    }

    /// True only when the current revision has actually been checked.
    pub fn validation_is_current(&self) -> bool {
        self.check.as_ref().is_some_and(|c| c.revision == self.revision && c.checked)
            || self.preview.as_ref().is_some_and(|p| {
                p.revision == self.revision && !matches!(p.preview.as_deref(), Some(Preview::TooLarge { .. }))
            })
    }

    pub(crate) fn has_preview_cache(&self) -> bool {
        self.preview.is_some() || self.preview_job.is_some()
    }

    /// Free the potentially large preview while preserving its revision-specific diagnostic.
    pub fn release_preview(&mut self) {
        self.preview_job = None;
        if let Some(state) = self.preview.take() {
            if state.revision == self.revision {
                self.check = Some(CheckState {
                    revision: state.revision,
                    checked: !matches!(state.preview.as_deref(), Some(Preview::TooLarge { .. })),
                    error: state.error,
                });
            }
            memtrim::after_work(self.doc.buffer().len().saturating_mul(PREVIEW_MEMORY_FACTOR));
        }
    }

    fn rebuild_preview(&mut self) {
        let limit = self.format.limits().max_preview_bytes;
        if self.doc.buffer().len() > limit {
            self.preview = Some(PreviewState {
                revision: self.revision,
                preview: Some(Arc::new(Preview::TooLarge { limit_bytes: limit })),
                error: None,
            });
            return;
        }
        let (text, truncated) = self.preview_input();
        let bytes = text.len();
        let result = parse_preview(self.format.as_ref(), text, truncated);
        memtrim::after_work(bytes.saturating_mul(PREVIEW_MEMORY_FACTOR));
        self.install_preview(result);
    }

    fn preview_input(&self) -> (Cow<'_, str>, bool) {
        // Formats that only show the start of a document (a row-capped table) are given just that prefix, so a huge
        // file is never copied to preview its first rows.
        let total = self.doc.buffer().len();
        let prefix_end = self
            .format
            .preview_prefix_bytes()
            .filter(|max| total > *max)
            .map(|max| self.doc.buffer().line_aligned_prefix(max));
        let text: Cow<str> = match prefix_end {
            Some(end) => Cow::Owned(self.doc.buffer().slice_string(0..end)),
            None => self.text(),
        };
        (text, prefix_end.is_some())
    }

    fn install_preview(&mut self, result: formats::FormatResult<Preview>) {
        let previous = self.preview.take().and_then(|p| p.preview);
        let (preview, error) = match result {
            Ok(p) => (Some(Arc::new(p)), None),
            Err(e) => (previous, Some(e)),
        };
        // Parse trees are tens of times the text size; hand that memory back once the preview is replaced.
        self.preview = Some(PreviewState { revision: self.revision, preview, error });
    }

    /// Whether a preview has been built for the current text (test and diagnostics helper).
    #[cfg(test)]
    pub fn preview_is_current(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.revision == self.revision)
    }

    /// Forgets the cache (e.g. after switching the language).
    pub fn invalidate_preview(&mut self) {
        self.preview_job = None;
        self.cancel_sandboxed_check();
        self.preview = None;
        self.check = None;
    }
}

pub(crate) fn parse_preview(
    format: &dyn formats::Format,
    text: Cow<'_, str>,
    truncated: bool,
) -> formats::FormatResult<Preview> {
    parse_with_cancel(format, text, truncated, &AtomicBool::new(false))
}

fn parse_with_cancel(
    format: &dyn formats::Format,
    mut text: Cow<'_, str>,
    truncated: bool,
    cancelled: &AtomicBool,
) -> formats::FormatResult<Preview> {
    if !format.is_sandboxed() {
        match format.id() {
            "csv" | "tsv" => {
                let delimiter = if format.id() == "tsv" { b'\t' } else { b',' };
                let mut result = indexed_csv::build_cow(text, delimiter).map(Preview::IndexedCsv);
                if let (true, Ok(Preview::IndexedCsv(csv))) = (truncated, &mut result) {
                    csv.set_truncated(true);
                }
                return result;
            }
            "markdown" => {
                let limit = format.limits().max_preview_bytes;
                if text.len() > limit {
                    return Ok(Preview::TooLarge { limit_bytes: limit });
                }
                if let Some(pages) = crate::preview::pages::paginated_pdf_markdown(&text) {
                    return Ok(Preview::Pages(pages));
                }
                return Ok(Preview::Markdown(text.into_owned()));
            }
            _ => {}
        }
    }
    let indexed = match format.id() {
        "json" => indexed_json::try_build(text),
        "ndjson" => indexed_json::try_build_lines(text),
        "jsonc" => {
            if text.len() > format.limits().max_preview_bytes {
                return format.preview(&text);
            }
            let normalized = formats::jsonc::blank_extras(&text)?;
            drop(text);
            if cancelled.load(Ordering::Relaxed) {
                return Ok(Preview::None);
            }
            return match indexed_json::try_build(Cow::Owned(normalized)) {
                Ok(indexed) => Ok(Preview::IndexedJson(indexed)),
                Err(_) if cancelled.load(Ordering::Relaxed) => Ok(Preview::None),
                Err(source) => formats::Format::preview(&formats::json::Json, &source),
            };
        }
        _ => Err(text),
    };
    match indexed {
        Ok(indexed) => return Ok(Preview::IndexedJson(indexed)),
        Err(source) => text = source,
    }
    if cancelled.load(Ordering::Relaxed) {
        return Ok(Preview::None);
    }
    let mut result = format.preview(&text);
    match (truncated, &mut result) {
        (true, Ok(Preview::Table(table))) => table.truncated = true,
        (true, Ok(Preview::IndexedCsv(csv))) => csv.set_truncated(true),
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_materializes_only_the_requested_unicode_prefix_and_honors_cancel() {
        let text = "列,é\n名,2\n".repeat(40_000);
        let source = editor_core::Buffer::from_text(&text);
        let stop = AtomicBool::new(false);
        for limit in [0, 1, 7, 1111, 8193, text.len()] {
            let (prefix, truncated) = materialize(&source, Some(limit), &stop).unwrap();
            assert_eq!(prefix, &text[..source.line_aligned_prefix(limit)]);
            assert_eq!(truncated, limit < text.len());
        }
        stop.store(true, Ordering::Relaxed);
        assert!(materialize(&source, None, &stop).is_none());
    }

    #[test]
    fn visible_diagnostics_leave_expensive_parsing_to_the_renderer() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut tab = json_tab(&perfkit::data::json(100 * 1024));
        tab.last_edit = std::time::Instant::now() - DEBOUNCE;
        assert!(tab.refresh_diagnostic_in(true, Some(&ctx)).is_none());
        assert!(tab.preview.is_none() && tab.preview_job.is_none());
        assert!(tab.preview_background(&ctx).is_err());
        assert!(tab.has_preview_cache());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !tab.preview_is_current() && std::time::Instant::now() < deadline {
            let _ = tab.preview_background(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(tab.preview_is_current());
        assert!(PreviewLease::acquire().is_some());
    }

    #[test]
    fn background_preview_never_reports_a_stale_error_or_model() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut t = json_tab(&format!("{{{}", " ".repeat(100 * 1024)));
        t.last_edit = std::time::Instant::now() - DEBOUNCE;
        assert!(t.preview_background(&ctx).is_err());
        assert!(t.preview_job.is_some());
        t.replace_text(&perfkit::data::json(100 * 1024));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !t.preview_is_current() && std::time::Instant::now() < deadline {
            let _ = t.preview_background(&ctx);
            assert!(t.diagnostic().is_none());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(t.preview_is_current());
        assert!(matches!(t.preview.as_ref().unwrap().preview.as_deref(), Some(Preview::IndexedJson(_))));
        assert!(t.diagnostic().is_none());
        t.release_preview();
        assert!(t.preview.is_none());
        assert!(t.preview_job.is_none());
    }

    #[test]
    fn large_json_preview_falls_back_without_changing_keys_numbers_or_errors() {
        let json = formats::json::Json;
        for content in
            [r#"{"x":1,"x":2}"#, r#"{"\u0078":2}"#, r#"{"$serde_json::private::Number":"2"}"#, r#"{"x":"\uD800"}"#]
        {
            let input = format!("{content}{}", " ".repeat(IMMEDIATE_LIMIT));
            let expected = formats::Format::preview(&json, &input);
            match expected {
                Ok(tree) => assert_eq!(parse_preview(&json, Cow::Owned(input), false).unwrap(), tree),
                Err(error) => {
                    let actual = parse_preview(&json, Cow::Owned(input), false).unwrap_err();
                    assert_eq!(actual.message, error.message);
                    assert_eq!(actual.pos, error.pos);
                }
            }
        }
    }

    #[test]
    fn indexed_preview_reduces_heap_and_survives_an_invalid_edit_until_rebuilt() {
        let _serial = perfkit::serial();
        let input = perfkit::data::json(192 * 1024);
        let json = formats::json::Json;
        let (original, baseline) = perfkit::measure(|| formats::Format::preview(&json, &input).unwrap());
        drop(original);
        let (indexed, compact) = perfkit::measure(|| parse_preview(&json, Cow::Borrowed(&input), false).unwrap());
        assert!(matches!(indexed, Preview::IndexedJson(_)));
        assert!(compact.peak_extra * 2 < baseline.peak_extra, "{compact:?} vs {baseline:?}");
        drop(indexed);

        let mut tab = json_tab(&input);
        assert!(matches!(tab.preview().unwrap().preview.as_deref(), Some(Preview::IndexedJson(_))));
        tab.replace_text(&format!("{input}x"));
        tab.last_edit = std::time::Instant::now() - DEBOUNCE;
        let state = tab.preview().unwrap();
        assert!(state.error.is_some());
        let Some(Preview::IndexedJson(last_good)) = state.preview.as_deref() else { panic!("missing compact preview") };
        assert_eq!(last_good.source(), input);
        tab.replace_text("{}");
        let repaired = tab.preview().unwrap();
        assert!(repaired.error.is_none());
        assert!(matches!(repaired.preview.as_deref(), Some(Preview::IndexedJson(_))));
    }

    fn markdown_tab(bytes: usize) -> Tab {
        let mut t = Tab::untitled(1);
        t.format = formats::registry::by_id("markdown").unwrap();
        t.replace_text(&"word ".repeat(bytes / 5));
        t
    }

    #[test]
    fn documents_over_the_preview_limit_get_a_notice_instead_of_a_parse() {
        let _serial = perfkit::serial();
        let mut t = markdown_tab(300 * 1024); // limit is 256 KB
        let state = t.preview().unwrap_or_else(|_| panic!("no preview"));
        assert_eq!(state.preview.as_deref(), Some(&Preview::TooLarge { limit_bytes: 256 * 1024 }));
        assert!(state.error.is_none());
    }

    #[test]
    fn small_documents_preview_immediately_on_every_edit() {
        let _serial = perfkit::serial();
        let mut t = markdown_tab(1000);
        assert!(t.preview().is_ok());
        t.replace_text("changed");
        assert!(!t.preview_is_current());
        assert!(t.preview().is_ok() && t.preview_is_current(), "<=64 KB rebuilds without waiting");
    }

    #[test]
    fn bigger_documents_wait_for_typing_to_pause() {
        let _serial = perfkit::serial();
        let mut t = markdown_tab(100 * 1024);
        assert!(t.preview().is_ok());
        t.replace_text(&"edited ".repeat(20_000));
        assert!(t.is_preview_pending().is_some());
        // Still typing: the stale preview is served, nothing is rebuilt.
        assert!(t.preview().is_ok() && !t.preview_is_current());
        std::thread::sleep(DEBOUNCE + Duration::from_millis(30));
        assert!(t.preview().is_ok() && t.preview_is_current(), "rebuilt once typing paused");
    }

    #[test]
    fn previewing_a_huge_csv_reads_only_a_bounded_prefix_not_the_whole_file() {
        let _serial = perfkit::serial();
        formats::registry::set_disabled([]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.csv");
        let size = 40 * 1024 * 1024;
        std::fs::write(&path, perfkit::data::csv(size)).unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        assert!(tab.is_large() && tab.format.id() == "csv");
        let (preview, stats) = perfkit::measure(|| tab.preview().ok().and_then(|s| s.preview.clone()));
        let Some(Preview::IndexedCsv(table)) = preview.as_deref() else { panic!("expected a csv preview") };
        assert!(table.truncated(), "a prefix was used, so the table is marked truncated");
        assert_eq!(table.row_count(), formats::csv_format::PREVIEW_ROWS);
        assert!(
            stats.peak_extra < size / 2,
            "previewing a 40 MB CSV peaked at {} bytes: it must not copy the whole file",
            stats.peak_extra
        );
    }

    #[test]
    fn a_csv_smaller_than_the_prefix_is_not_marked_truncated() {
        let _serial = perfkit::serial();
        formats::registry::set_disabled([]);
        let mut t = Tab::untitled(1);
        t.format = formats::registry::by_id("csv").unwrap();
        t.replace_text("a,b\n1,2\n");
        let preview = t.preview().ok().and_then(|s| s.preview.clone());
        let Some(Preview::IndexedCsv(table)) = preview.as_deref() else { panic!() };
        assert!(!table.truncated());
    }

    #[test]
    fn parse_preview_moves_owned_markdown_and_dispatches_csv_tsv_via_build_cow() {
        let _serial = perfkit::serial();
        let md = formats::markdown::Markdown;
        let body = "# Heading\n\n".repeat(16 * 1024); // ~176 KiB < 256 KiB limit
        let ptr_before = body.as_ptr();
        let Preview::Markdown(moved) = parse_preview(&md, Cow::Owned(body), false).unwrap() else {
            panic!("expected markdown preview");
        };
        assert_eq!(moved.as_ptr(), ptr_before, "owned markdown input must move without cloning");

        let huge_md = "x".repeat(300 * 1024);
        assert_eq!(
            parse_preview(&md, Cow::Owned(huge_md), false).unwrap(),
            Preview::TooLarge { limit_bytes: formats::Format::limits(&md).max_preview_bytes }
        );

        let csv_src = "name,score\n\"alice, a\",10\nbob,20\n".to_owned();
        let csv_fmt = formats::csv_format::Csv;
        let Preview::IndexedCsv(csv) = parse_preview(&csv_fmt, Cow::Owned(csv_src.clone()), true).unwrap() else {
            panic!("expected csv preview");
        };
        assert!(csv.truncated());
        assert_eq!(csv.delimiter(), b',');
        assert_eq!(csv.cell_text(0, 0), "alice, a");
        assert_eq!(csv.cell_text(1, 1), "20");

        let tsv_src = "name\tscore\nalice\t10\nbob\t20\n".to_owned();
        let tsv_fmt = formats::csv_format::Tsv;
        let Preview::IndexedCsv(tsv) = parse_preview(&tsv_fmt, Cow::Owned(tsv_src), false).unwrap() else {
            panic!("expected tsv preview");
        };
        assert!(!tsv.truncated());
        assert_eq!(tsv.delimiter(), b'\t');
        assert_eq!(tsv.cell_text(0, 0), "alice");
        assert_eq!(tsv.cell_text(1, 1), "20");
    }

    fn json_tab(text: &str) -> Tab {
        let mut t = Tab::untitled(1);
        t.format = formats::registry::by_id("json").unwrap();
        t.replace_text(text);
        t
    }

    #[test]
    fn a_hidden_preview_pane_only_validates_and_never_builds_a_tree() {
        let _serial = perfkit::serial();
        let text = perfkit::data::json(48 * 1024);
        let (mut hidden, mut shown) = (json_tab(&text), json_tab(&text));
        let ((), cheap) = perfkit::measure(|| assert!(hidden.refresh_diagnostic(false).is_none()));
        let ((), full) = perfkit::measure(|| assert!(shown.refresh_diagnostic(true).is_none()));
        assert!(hidden.preview.is_none(), "no preview state was built");
        assert!(shown.preview.is_some());
        assert!(hidden.diagnostic().is_none() && shown.diagnostic().is_none());
        assert!(cheap.peak_extra < 3 * text.len(), "validating peaked at {} bytes", cheap.peak_extra);
        assert!(full.peak_extra > 3 * cheap.peak_extra, "preview {} vs validate {}", full.peak_extra, cheap.peak_extra);
    }

    #[test]
    fn the_hidden_pane_still_reports_and_clears_errors_for_the_current_text() {
        let _serial = perfkit::serial();
        let mut t = json_tab("{\"a\": 1}");
        t.refresh_diagnostic(false);
        assert!(t.diagnostic().is_none());
        t.replace_text("{\"a\": ");
        assert!(t.diagnostic().is_none(), "a stale check is never reported for newer text");
        t.refresh_diagnostic(false);
        let d = t.diagnostic().expect("an error for broken JSON");
        assert!(d.pos.is_some());
        t.replace_text("[1, 2]");
        t.refresh_diagnostic(false);
        assert!(t.diagnostic().is_none());
        assert!(t.refresh_diagnostic(false).is_none(), "an unchanged text is not checked again");
    }

    #[test]
    fn big_documents_are_rechecked_only_after_typing_pauses_and_oversized_ones_never() {
        let _serial = perfkit::serial();
        let mut t = json_tab(&perfkit::data::json(100 * 1024));
        assert!(t.refresh_diagnostic(false).is_none(), "the first check is immediate");
        t.replace_text(&perfkit::data::json(110 * 1024));
        let wait = t.refresh_diagnostic(false);
        assert!(wait.is_some_and(|w| w <= DEBOUNCE), "a recent edit of a big document defers the check");
        let mut huge = json_tab(&"x".repeat(600 * 1024));
        huge.refresh_diagnostic(false);
        assert!(huge.diagnostic().is_none(), "past the preview limit nothing is validated");
    }

    #[test]
    fn invalidating_forgets_both_the_preview_and_the_check() {
        let _serial = perfkit::serial();
        let mut t = json_tab("{");
        t.refresh_diagnostic(false);
        assert!(t.diagnostic().is_some());
        t.invalidate_preview();
        assert!(t.diagnostic().is_none());
    }

    #[test]
    fn releasing_a_preview_preserves_only_current_diagnostics() {
        let mut t = json_tab("{");
        t.preview().unwrap();
        assert!(t.validation_is_current());
        assert!(t.diagnostic().is_some());
        t.release_preview();
        assert!(t.preview.is_none());
        assert!(t.diagnostic().is_some());
        t.replace_text("{}");
        assert!(!t.validation_is_current());
        assert!(t.diagnostic().is_none());
        t.preview().unwrap();
        assert!(t.validation_is_current());
        assert!(t.diagnostic().is_none());
    }
}

#[cfg(test)]
mod compact_format_tests {
    use super::*;

    #[test]
    fn compact_json_variants_use_less_heap_and_preserve_values_offsets_and_errors() {
        let _serial = perfkit::serial();
        let record = r#"{"β":42,"name":"🎺","active":true,"value":12.5}"#;
        let jsonc = format!("[\n{}]", format!("  {record}, // record\n").repeat(2400));
        let lines = format!("{record}\r\n").repeat(2400);
        for (format, text) in [
            (&formats::jsonc::Jsonc as &dyn formats::Format, jsonc),
            (&formats::ndjson::Ndjson as &dyn formats::Format, lines),
        ] {
            let (before, old) = perfkit::measure(|| format.preview(&text).unwrap());
            let Preview::Tree(wanted) = before else { panic!("expected fallback tree") };
            let (after, new) = perfkit::measure(|| parse_preview(format, Cow::Borrowed(&text), false).unwrap());
            let Preview::IndexedJson(indexed) = after else { panic!("expected index") };
            assert_eq!(indexed.to_value().unwrap(), wanted);
            assert!(new.peak_extra * 2 < old.peak_extra, "{} {new:?} vs {old:?}", format.id());
            let (_, node) = indexed.root().keyed_children().nth(1100).unwrap();
            assert_eq!(&text[node.source_range()], record);
            println!("{} {} bytes old {old:?}; new {new:?}", format.id(), text.len());
            for bad in ["{}\n{\"x\":,}\n", "{\"x\":1,\"x\":2}"] {
                match format.preview(bad) {
                    Ok(old) => assert_eq!(parse_preview(format, bad.into(), false).unwrap(), old),
                    Err(old) => {
                        let new = parse_preview(format, bad.into(), false).unwrap_err();
                        assert_eq!(new.message, old.message);
                        assert_eq!(new.pos, old.pos);
                    }
                }
            }
        }
    }
}
