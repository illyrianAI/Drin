//! Revision-bound HTML preview export.

use super::{dialogs::Purpose, EditorWindow};
use crate::dialog::Mode;
use app_io::FileStamp;
use formats::{registry::FormatHandle, Preview};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, mpsc, Arc};

const CONVERSION_LIMIT: usize = crate::tab::MAX_CODEC_FILE_BYTES as usize;
const TOO_LARGE: &str = "Document exceeds the conversion size limit.";

/// The only state retained while a save picker is open: no document text or preview tree is copied here.
#[derive(Clone)]
pub(super) struct ExportRequest {
    pub uid: u64,
    pub revision: u64,
    pub format: FormatHandle,
}

enum ExportDone {
    Prepared { uid: u64, revision: u64, format: FormatHandle, result: formats::FormatResult<Preview> },
    Written(Result<String, String>),
    Image { uid: u64, revision: u64, insert_at: usize, filename: String, bytes: Result<Vec<u8>, String> },
}

pub(super) struct ExportJob {
    receive: mpsc::Receiver<ExportDone>,
}

impl EditorWindow {
    pub(super) fn has_export_pending(&self) -> bool {
        self.pending_export.is_some() || self.export_job.is_some()
    }

    pub(super) fn clear_export_preview(&mut self) {
        if self.export_preview.take().is_some() {
            memtrim::after_work(512 * 1024);
        }
    }

    pub(super) fn start_export_html(&mut self) {
        if self.has_export_pending() {
            self.toast("An export is already in progress.");
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.native_doc.is_some() {
            self.toast("Convert this document to a Markdown tab before exporting its preview as HTML.");
            return;
        }
        let uid = tab.uid;
        let revision = tab.revision;
        let format = tab.format.clone();
        if !format.is_available() {
            self.toast(crate::i18n::tr("export.format-unavailable", "This document format is no longer available."));
            return;
        }
        let len = tab.doc.buffer().len();
        if format.id() == "plain" || len > format.limits().max_preview_bytes || tab.diagnostic().is_some() {
            self.toast(crate::i18n::tr(
                "export.preview-unavailable",
                "The preview is not ready or contains errors; export was cancelled.",
            ));
            return;
        }
        let dir = tab.path().and_then(Path::parent).map(Path::to_owned);
        let name = format!("{}.html", tab.title());
        if let Some(state) = tab.preview_if_current() {
            let valid = state.error.is_none()
                && state.preview.as_deref().is_some_and(|p| !matches!(p, Preview::TooLarge { .. } | Preview::None));
            if !valid {
                self.toast(crate::i18n::tr(
                    "export.preview-unavailable",
                    "The preview is not ready or contains errors; export was cancelled.",
                ));
                return;
            }
            self.export_preview = state.preview.as_ref().map(|p| (uid, revision, format.clone(), Arc::clone(p)));
            self.open_export_picker(uid, revision, format, dir.as_deref(), &name);
            return;
        }
        if !format.is_sandboxed() && (len <= crate::tab::IMMEDIATE_LIMIT || self.open_jobs.context.is_none()) {
            let valid = tab.preview().ok().is_some_and(|state| {
                state.revision == revision
                    && state.error.is_none()
                    && state.preview.as_deref().is_some_and(|p| !matches!(p, Preview::TooLarge { .. } | Preview::None))
            });
            if !valid {
                self.toast(crate::i18n::tr(
                    "export.preview-unavailable",
                    "The preview is not ready or contains errors; export was cancelled.",
                ));
                return;
            }
            self.export_preview = tab
                .preview_if_current()
                .and_then(|s| s.preview.as_ref())
                .map(|p| (uid, revision, format.clone(), Arc::clone(p)));
            self.open_export_picker(uid, revision, format, dir.as_deref(), &name);
            return;
        }
        // Sandboxed or large previews never run on the UI thread.
        let Some(ctx) = self.open_jobs.context.clone() else {
            self.toast(crate::i18n::tr(
                "export.preview-unavailable",
                "The preview is not ready or contains errors; export was cancelled.",
            ));
            return;
        };
        let (text, truncated) = tab.preview_input_owned();
        let worker_format = format.clone();
        let (send, receive) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("drin-export".into()).spawn(move || {
            let result = crate::tab::parse_preview(worker_format.as_ref(), Cow::Owned(text), truncated);
            let _ = send.send(ExportDone::Prepared { uid, revision, format, result });
            ctx.request_repaint();
        }) {
            Ok(_) => self.export_job = Some(ExportJob { receive }),
            Err(e) => self.toast(format!("Could not start export: {e}")),
        }
    }

    fn open_export_picker(&mut self, uid: u64, revision: u64, format: FormatHandle, dir: Option<&Path>, name: &str) {
        self.pending_export = Some(ExportRequest { uid, revision, format });
        self.start_dialog(Purpose::ExportHtml, Mode::SaveFile, "Export Preview as HTML…", dir, name);
    }

    pub(super) fn poll_export(&mut self, other_document_bytes: usize) {
        let Some(job) = &self.export_job else { return };
        let done = match job.receive.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.export_job = None;
                self.toast("Export worker stopped unexpectedly.");
                return;
            }
        };
        self.export_job = None;
        match done {
            ExportDone::Prepared { uid, revision, format, result } => {
                let Some(tab) = self.tabs.iter().find(|t| t.uid == uid) else {
                    self.toast(crate::i18n::tr(
                        "export.document-closed",
                        "Export cancelled because the document was closed.",
                    ));
                    return;
                };
                if tab.revision != revision
                    || !Arc::ptr_eq(&tab.format, &format)
                    || !tab.format.is_available()
                    || self.dialog.is_some()
                    || self.pending_export.is_some()
                {
                    self.toast(crate::i18n::tr(
                        "export.document-changed",
                        "Export cancelled because the document changed.",
                    ));
                    return;
                }
                match result {
                    Ok(preview) if !matches!(preview, Preview::TooLarge { .. } | Preview::None) => {
                        let dir = tab.path().and_then(Path::parent).map(Path::to_owned);
                        let name = format!("{}.html", tab.title());
                        self.export_preview = Some((uid, revision, format.clone(), Arc::new(preview)));
                        self.open_export_picker(uid, revision, format, dir.as_deref(), &name);
                    }
                    Ok(_) | Err(_) => self.toast(crate::i18n::tr(
                        "export.preview-unavailable",
                        "The preview is not ready or contains errors; export was cancelled.",
                    )),
                }
            }
            ExportDone::Written(result) => self.toast_export_result(result),
            ExportDone::Image { uid, revision, insert_at, filename, bytes } => {
                self.complete_image(uid, revision, insert_at, &filename, bytes, other_document_bytes);
            }
        }
    }

    pub(super) fn finish_export(&mut self, paths: Vec<PathBuf>, expected: Option<FileStamp>) {
        let Some(request) = self.pending_export.take() else { return };
        let took_preview = self.export_preview.take();
        let had_export_preview = took_preview.is_some();
        let prepared = took_preview
            .filter(|(u, r, f, _)| *u == request.uid && *r == request.revision && Arc::ptr_eq(f, &request.format))
            .map(|(_, _, _, p)| p);
        let trim_if_dropped = || {
            if had_export_preview {
                memtrim::after_work(512 * 1024);
            }
        };
        let Some(path) = paths.into_iter().next() else {
            drop(prepared);
            trim_if_dropped();
            return;
        };
        if !self.allow_file_write(&path) {
            drop(prepared);
            trim_if_dropped();
            return;
        }
        let Some(index) = self.tabs.iter().position(|t| t.uid == request.uid) else {
            drop(prepared);
            trim_if_dropped();
            self.toast(crate::i18n::tr("export.document-closed", "Export cancelled because the document was closed."));
            return;
        };
        let tab = &mut self.tabs[index];
        if tab.revision != request.revision || !Arc::ptr_eq(&tab.format, &request.format) || !tab.format.is_available()
        {
            drop(prepared);
            trim_if_dropped();
            self.toast(crate::i18n::tr("export.document-changed", "Export cancelled because the document changed."));
            return;
        }
        if let Some(source) = tab.path() {
            if same_file(source, &path) {
                drop(prepared);
                trim_if_dropped();
                self.toast(crate::i18n::tr(
                    "export.source-destination",
                    "Refusing to export over the source document.",
                ));
                return;
            }
        }
        if tab.diagnostic().is_some() {
            drop(prepared);
            trim_if_dropped();
            self.toast("Export cancelled because the preview is stale or contains errors.");
            return;
        }
        let precomputed = prepared.or_else(|| {
            tab.preview_if_current().and_then(|state| {
                if state.error.is_some() {
                    None
                } else {
                    state.preview.as_ref().map(Arc::clone)
                }
            })
        });
        if tab.preview_if_current().is_some_and(|s| s.error.is_some()) {
            drop(precomputed);
            trim_if_dropped();
            self.toast("Export cancelled because the preview is stale or contains errors.");
            return;
        }
        if let Some(ctx) = self.open_jobs.context.clone() {
            let title = tab.title();
            let format = tab.format.clone();
            let input = if precomputed.is_none() { Some(tab.preview_input_owned()) } else { None };
            let (send, receive) = mpsc::sync_channel(1);
            match std::thread::Builder::new().name("drin-export".into()).spawn(move || {
                let result = write_export_worker(title, format, precomputed, input, path, expected);
                let _ = send.send(ExportDone::Written(result));
                ctx.request_repaint();
            }) {
                Ok(_) => self.export_job = Some(ExportJob { receive }),
                Err(e) => {
                    trim_if_dropped();
                    self.toast(format!("Could not start export: {e}"));
                }
            }
            return;
        }
        let result = write_export_with_preview(tab, precomputed, &path, expected);
        trim_if_dropped();
        self.toast_export_result(result);
    }

    fn toast_export_result(&mut self, result: Result<String, String>) {
        match result {
            Ok(name) => self.toast(format!("Exported {name}")),
            Err(message) => self.toast(message),
        }
    }

    /// Starts an explicit non-destructive conversion/export (`"pdf"`, `"docx"`, `"md"`) without altering the active tab.
    pub(super) fn start_export_converted(&mut self, target_ext: &'static str) {
        if self.has_export_pending() {
            self.toast("An export is already in progress.");
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let uid = tab.uid;
        let dir = tab.path().and_then(Path::parent).map(Path::to_owned);
        let stem = tab
            .path()
            .and_then(Path::file_stem)
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| tab.title());
        let name = format!("{stem}.{target_ext}");
        let title = match target_ext {
            "pdf" => "Export as PDF…",
            "docx" => "Export as Word (.docx)…",
            "md" => "Export as Markdown…",
            _ => "Export Document…",
        };
        self.start_dialog(
            Purpose::ExportConverted { uid, revision: tab.revision, target_ext },
            Mode::SaveFile,
            title,
            dir.as_deref(),
            &name,
        );
    }

    /// Completes explicit format conversion on a background worker without touching the source tab's path or state.
    pub(super) fn finish_export_converted(
        &mut self,
        uid: u64,
        target_ext: &'static str,
        paths: Vec<PathBuf>,
        expected: Option<FileStamp>,
    ) {
        let Some(path) = paths.into_iter().next() else { return };
        if self.has_export_pending() {
            self.toast("An export is already in progress.");
            return;
        }
        if !self.allow_file_write(&path) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.uid == uid) else {
            self.toast(crate::i18n::tr("export.document-closed", "Export cancelled because the document was closed."));
            return;
        };
        if let Some(source) = tab.path() {
            if same_file(source, &path) {
                self.toast(crate::i18n::tr(
                    "export.source-destination",
                    "Refusing to export over the source document.",
                ));
                return;
            }
        }
        if tab.native_doc.is_none() && tab.doc.buffer().len() > CONVERSION_LIMIT {
            self.toast(TOO_LARGE);
            return;
        }
        let native_snap = tab.native_doc.as_ref().map(|n| n.doc.clone());
        let orig_bytes = tab.codec.as_ref().and_then(|c| c.original_bytes.clone());
        let text_snap = native_snap.is_none().then(|| tab.doc.snapshot_for_write());

        let work = move || -> Result<String, String> {
            let commit = |base: &[u8], payload: &[u8]| {
                if base.len().saturating_add(payload.len()) > CONVERSION_LIMIT {
                    return Err(TOO_LARGE.to_owned());
                }
                app_io::files::write_atomic_checked_with(&path, expected, |w| {
                    w.write_all(base)?;
                    w.write_all(payload)
                })
                .map(|_| {
                    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
                })
                .map_err(|e| format!("Export failed: {e}"))
            };
            let markdown = || match &native_snap {
                Some(doc) => doc.to_markdown_limited(CONVERSION_LIMIT, &AtomicBool::new(false)),
                None => Ok(text_snap.as_ref().map_or_else(String::new, editor_core::Document::to_text)),
            };
            let payload = match target_ext {
                "md" => markdown()?.into_bytes(),
                "pdf" | "docx" => {
                    if let ("pdf", Some(doc_codecs::NativeDocument::Pdf(pdf))) = (target_ext, native_snap.as_ref()) {
                        let base = orig_bytes.as_deref().ok_or_else(|| {
                            "Large streamed PDFs (> 32 MiB) cannot be re-exported as PDF. Export as Markdown or DOCX instead."
                                .to_owned()
                        })?;
                        let delta = doc_codecs::pdf_incremental::incremental_update(pdf, base)?;
                        return commit(base, &delta);
                    }
                    let converted;
                    let rich = if let Some(doc_codecs::NativeDocument::Office(rich)) = &native_snap {
                        rich
                    } else {
                        let text = markdown()?;
                        doc_codecs::model::check_conversion_budget(&text)?;
                        converted = doc_codecs::rich::RichDoc::from_markdown(&text);
                        &converted
                    };
                    if target_ext == "pdf" {
                        doc_codecs::pdf_writer::encode_rich(rich)?
                    } else {
                        doc_codecs::docx_rich::encode_rich_fresh(rich)?
                    }
                }
                other => return Err(format!("Unsupported export format: .{other}")),
            };
            commit(&[], &payload)
        };

        if let Some(ctx) = self.open_jobs.context.clone() {
            let (send, receive) = mpsc::sync_channel(1);
            match std::thread::Builder::new().name("drin-export".into()).spawn(move || {
                let result = work();
                let _ = send.send(ExportDone::Written(result));
                ctx.request_repaint();
            }) {
                Ok(_) => self.export_job = Some(ExportJob { receive }),
                Err(e) => self.toast(format!("Could not start export: {e}")),
            }
            return;
        }
        let result = work();
        self.toast_export_result(result);
    }

    /// Opens a brand-new untitled Markdown tab containing the active document's converted Markdown,
    /// leaving the original Office/Spreadsheet/PDF tab untouched.
    pub(super) fn convert_to_markdown_tab(&mut self, sh: &crate::shared::Shared) {
        if self.tabs.len() >= super::files::MAX_LOADED_TABS {
            self.toast("Too many open tabs; close one first.");
            return;
        }
        let limit = self.open_limit(sh);
        let md = match self.tab().markdown_limited(limit) {
            Ok(text) => text,
            Err(message) => return self.toast(message),
        };
        match self.open_scratch(&md, limit) {
            Ok(tab) => {
                if let Some(fmt) = formats::registry::by_id("markdown") {
                    tab.format = fmt;
                }
            }
            Err(msg) => self.toast(msg),
        }
    }

    /// Only offer image types the active codec can preserve.
    pub(super) fn start_insert_doc_image(&mut self, uid: u64, insert_at: usize, sh: &crate::shared::Shared) {
        let Some(tab) = self.tabs.iter().find(|t| t.uid == uid) else { return };
        let title = match tab.native_doc.as_ref().map(|n| &n.doc) {
            Some(doc_codecs::NativeDocument::Pdf(_)) => "Insert PDF Stamp (JPEG)…",
            Some(doc_codecs::NativeDocument::Office(_)) => "Insert Image (PNG / JPEG / BMP)…",
            _ => return,
        };
        let dir = tab.path().and_then(Path::parent).map(Path::to_owned).or_else(|| sh.settings.workspace_root.clone());
        self.start_dialog(
            Purpose::InsertDocImage { uid, revision: tab.revision, insert_at },
            Mode::OpenFiles,
            title,
            dir.as_deref(),
            "",
        );
    }

    pub(super) fn finish_insert_doc_image(
        &mut self,
        uid: u64,
        insert_at: usize,
        paths: Vec<PathBuf>,
        other_document_bytes: usize,
    ) {
        let Some(path) = paths.into_iter().next() else { return };
        if self.has_export_pending() {
            self.toast("Please wait for the current export or image to finish.");
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.uid == uid) else { return };
        let revision = tab.revision;
        let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("image.png").to_owned();
        let limit = self.open_limit_with(other_document_bytes).min(doc_codecs::rich::MAX_SINGLE_MEDIA_BYTES);
        let read = move || {
            app_io::files::read_limited(&path, limit as u64)
                .map(|(b, _)| b)
                .map_err(|e| format!("Could not read image: {e}"))
        };
        let Some(ctx) = self.open_jobs.context.clone() else {
            self.complete_image(uid, revision, insert_at, &filename, read(), other_document_bytes);
            return;
        };
        let (send, receive) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("drin-insert-image".into()).spawn(move || {
            let bytes = read();
            let _ = send.send(ExportDone::Image { uid, revision, insert_at, filename, bytes });
            ctx.request_repaint();
        }) {
            Ok(_) => self.export_job = Some(ExportJob { receive }),
            Err(e) => self.toast(format!("Could not start image loading: {e}")),
        }
    }

    fn complete_image(
        &mut self,
        uid: u64,
        revision: u64,
        insert_at: usize,
        filename: &str,
        bytes: Result<Vec<u8>, String>,
        other_document_bytes: usize,
    ) {
        let remaining = self.open_limit_with(other_document_bytes);
        if bytes.as_ref().is_ok_and(|data| data.capacity() > remaining) {
            self.toast("Not enough document memory to insert the image. Close other files and try again.");
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.uid == uid && t.revision == revision) else {
            self.toast("Image insertion cancelled because the document changed, moved or closed.");
            return;
        };
        let bytes = match bytes {
            Ok(b) => b,
            Err(msg) => {
                self.toast(msg);
                return;
            }
        };
        let res = match &mut tab.native_doc {
            Some(native) => native.insert_image_bytes(insert_at, filename, bytes, remaining),
            None => Err(String::from("Active tab does not support embedded images.")),
        };
        match res {
            Ok(()) => {
                tab.sync_native_revision();
                self.toast(format!("Inserted {filename}"));
            }
            Err(msg) => self.toast(format!("Could not insert image: {msg}")),
        }
    }
}

fn write_export_worker(
    title: String,
    format: FormatHandle,
    precomputed: Option<Arc<Preview>>,
    input: Option<(String, bool)>,
    path: PathBuf,
    expected: Option<FileStamp>,
) -> Result<String, String> {
    let preview = match precomputed {
        Some(p) => p,
        None => {
            let (text, truncated) =
                input.ok_or_else(|| "Export cancelled because the preview is no longer available.".to_owned())?;
            Arc::new(
                crate::tab::parse_preview(format.as_ref(), Cow::Owned(text), truncated)
                    .map_err(|_| "Export cancelled because the preview is stale or contains errors.".to_owned())?,
            )
        }
    };
    let result = write_preview_file(&title, &preview, &path, expected);
    drop(preview);
    memtrim::after_work(512 * 1024);
    result
}

#[cfg(test)]
pub(super) fn write_export(
    tab: &mut crate::tab::Tab,
    path: &Path,
    expected: Option<FileStamp>,
) -> Result<String, String> {
    write_export_with_preview(tab, None, path, expected)
}

fn write_export_with_preview(
    tab: &mut crate::tab::Tab,
    precomputed: Option<Arc<Preview>>,
    path: &Path,
    expected: Option<FileStamp>,
) -> Result<String, String> {
    let title = tab.title();
    let revision = tab.revision;
    if tab.diagnostic().is_some() {
        return Err("Export cancelled because the preview is stale or contains errors.".into());
    }
    if let Some(preview) = precomputed {
        return write_preview_file(&title, &preview, path, expected);
    }
    if let Some(state) = tab.preview_if_current() {
        if state.error.is_some() {
            return Err("Export cancelled because the preview is stale or contains errors.".into());
        }
        let Some(preview) = state.preview.as_deref() else {
            return Err("Export cancelled because the preview is no longer available.".into());
        };
        return write_preview_file(&title, preview, path, expected);
    }
    if tab.format.is_sandboxed() {
        return Err("Export cancelled because the preview is not ready.".into());
    }
    let Some(state) = tab.preview().ok() else {
        return Err("Export cancelled because the preview is no longer available.".into());
    };
    let state_revision = state.revision;
    let state_error = state.error.is_some();
    let Some(preview) = state.preview.as_deref() else {
        return Err("Export cancelled because the preview is no longer available.".into());
    };
    if state_revision != revision || state_error {
        return Err("Export cancelled because the preview is stale or contains errors.".into());
    }
    write_preview_file(&title, preview, path, expected)
}

fn write_preview_file(
    title: &str,
    preview: &Preview,
    path: &Path,
    expected: Option<FileStamp>,
) -> Result<String, String> {
    if matches!(preview, Preview::TooLarge { .. } | Preview::None) {
        return Err("Export cancelled because the preview is stale or contains errors.".into());
    }
    let Some(html) = crate::preview::export::to_html(title, preview) else {
        return Err("No exportable preview for this document.".into());
    };
    match app_io::files::write_atomic_checked_with(path, expected, |w| std::io::Write::write_all(w, html.as_bytes())) {
        Ok(_) => Ok(path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())),
        Err(e) => Err(format!("Export failed: {e}")),
    }
}

fn same_file(source: &Path, destination: &Path) -> bool {
    if source == destination {
        return true;
    }
    if lexical_normalize(source) == lexical_normalize(destination) {
        return true;
    }
    let source_canonical = std::fs::canonicalize(source).ok();
    let destination_canonical = std::fs::canonicalize(destination).ok();
    if source_canonical.is_some() && source_canonical == destination_canonical {
        return true;
    }
    // FileStamp includes stable device/inode identity on Unix, so this also rejects hard links.
    FileStamp::of(source).is_some_and(|stamp| FileStamp::of(destination) == Some(stamp))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let Some(file) = path.file_name() else { return path.to_owned() };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_owned()).join(file)
}

#[cfg(test)]
mod native_tests {
    use super::*;

    #[test]
    fn a_late_conversion_cannot_replace_an_active_job() {
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "drin", [640., 480.]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.md");
        let (send, receive) = mpsc::channel();
        window.export_job = Some(ExportJob { receive });
        window.finish_export_converted(window.tab().uid, "md", vec![path.clone()], None);
        assert!(send.send(ExportDone::Written(Ok("original".into()))).is_ok());
        assert!(!path.exists());
        window.poll_export(0);
        assert!(!window.has_export_pending());
    }

    #[test]
    fn loaded_image_must_still_match_the_original_tab_and_revision() {
        let mut window = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "drin", [640., 480.]));
        let rich = doc_codecs::rich::RichDoc::from_markdown("Control");
        window.tabs[0].native_doc =
            Some(crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(rich)));
        let uid = window.tabs[0].uid;
        let revision = window.tabs[0].revision;
        let image = || Ok(b"BMdata".to_vec());
        window.complete_image(uid.wrapping_add(1), revision, 0, "image.bmp", image(), 0);
        window.complete_image(uid, revision.wrapping_add(1), 0, "image.bmp", image(), 0);
        window.complete_image(uid, revision, 0, "image.bmp", image(), usize::MAX);
        assert!(!window.tabs[0].is_dirty());
        window.complete_image(uid, revision, 0, "image.bmp", image(), 0);
        assert!(window.tabs[0].is_dirty());
        assert_ne!(window.tabs[0].revision, revision);
    }
}
