//! Loading, saving and reacting to external modification.

use super::{CodecOrigin, Tab};
use crate::doc_view::NativeDocState;
use crate::ext::CodecKey;
use app_io::{files, ExternalChange, FileStamp, IoError, IoResult};
use editor_core::Document;
use formats::registry;
use std::path::{Path, PathBuf};

pub(crate) const MAX_CODEC_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Image-rich Office containers (`.docx`/`.odt`/`.xlsx`/`.pptx`) may exceed 32 MiB on disk;
/// above `MAX_CODEC_FILE_BYTES` we decode them within the document budget without retaining the
/// raw container bytes in RAM.
const MAX_OFFICE_CONTAINER_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    /// The requested snapshot was written but the live document has since changed.
    SavedOlderRevision,
    /// Untitled document: the caller must ask for a path.
    NeedsPath,
    /// The file changed on disk since we loaded it; the user has to resolve it first.
    Conflict,
    /// Overwriting invalid text bytes with U+FFFD requires explicit confirmation.
    LossyUnconfirmed,
    /// The file was decoded from a binary codec with non-text elements; user must confirm overwrite or Save As.
    CodecLossyUnconfirmed,
    Failed(String),
}

pub(crate) struct SaveRequest {
    pub uid: u64,
    revision: u64,
    path: PathBuf,
    expected: Option<FileStamp>,
    doc: Document,
    source_stamp: Option<FileStamp>,
    source_codec: Option<CodecOrigin>,
    #[cfg(feature = "plugins")]
    encoder: Option<CodecKey>,
    native_doc: Option<doc_codecs::NativeDocument>,
    pub(crate) conversion_limit: usize,
}

pub(crate) struct SaveResult {
    pub uid: u64,
    revision: u64,
    source_path: Option<PathBuf>,
    source_stamp: Option<FileStamp>,
    path: PathBuf,
    result: IoResult<Option<FileStamp>>,
    content: SavedContent,
}

/// Record the actual encoder, not a second lookup after an extension reload.
#[derive(Default)]
struct SavedContent {
    codec: Option<(CodecOrigin, String)>,
    converted: Option<Box<NativeDocState>>,
    markdown: Option<Box<Document>>,
}

fn preserves_container(id: &str) -> bool {
    matches!(id, "docx" | "odt" | "xlsx" | "pdf")
}

impl SavedContent {
    fn replacement_bytes(&self) -> usize {
        if let Some(doc) = &self.markdown {
            doc.footprint_bytes()
        } else if let Some(state) = &self.converted {
            let base = self.codec.as_ref().and_then(|(c, _)| c.original_bytes.as_ref());
            state.memory_bytes().saturating_add(base.map_or(0, |b| b.capacity()))
        } else {
            0
        }
    }
}

impl SaveRequest {
    pub(crate) fn refresh_text(&mut self, tab: &Tab) {
        if self.revision != tab.revision && self.native_doc.is_none() {
            self.doc = tab.doc.snapshot_for_write();
            self.revision = tab.revision;
        }
    }

    pub fn write(mut self) -> SaveResult {
        // Keep concurrent jobs from multiplying peak encoder memory. File stamps
        // are still checked immediately before the destination is replaced.
        static SAVES: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SAVES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut content = SavedContent::default();
        let result = self.write_contents(&mut content);
        // Keep the chosen path through the atomic write and its link checks. Only
        // adopt Open's canonical identity if it still names the file we wrote.
        if let (false, Ok(Some(stamp))) = (self.in_place(), &result) {
            let canonical = files::canonicalize_or_clean(&self.path);
            if canonical != self.path && FileStamp::of(&canonical) == Some(*stamp) {
                if let Some(doc) = &mut content.markdown {
                    doc.path = Some(canonical.clone());
                }
                self.path = canonical;
            }
        }
        SaveResult {
            uid: self.uid,
            revision: self.revision,
            source_path: self.doc.path,
            source_stamp: self.source_stamp,
            path: self.path,
            result,
            content,
        }
    }

    fn error(&self, message: impl Into<String>) -> IoError {
        IoError::Io { path: self.path.clone(), source: std::io::Error::other(message.into()) }
    }

    fn in_place(&self) -> bool {
        self.doc.path.as_ref() == Some(&self.path)
    }

    fn native_markdown(&self, doc: &doc_codecs::NativeDocument) -> IoResult<String> {
        doc.to_markdown_limited(
            self.conversion_limit.min(MAX_CODEC_FILE_BYTES as usize),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .map_err(|message| self.error(message))
    }

    fn prepare_markdown(&self, saved: &mut SavedContent, text: &str) -> IoResult<()> {
        if text.len() > self.conversion_limit {
            return Err(self.error("Not enough document memory for conversion. Close other files and try again."));
        }
        saved.markdown = Some(Box::new(Document::from_bytes(text.as_bytes(), Some(self.path.clone()))));
        Ok(())
    }

    fn write_contents(&self, saved: &mut SavedContent) -> IoResult<Option<FileStamp>> {
        #[cfg(feature = "plugins")]
        let encoder = crate::ext::bound_codec(&self.path).filter(|(_, c, _)| c.encode);
        #[cfg(feature = "plugins")]
        if encoder.as_ref().map(|(_, _, key)| *key) != self.encoder {
            return Err(self.error("The active codec changed. Reopen a copy with the intended codec."));
        }
        #[cfg(feature = "plugins")]
        if let Some((rt, codec, key)) = encoder {
            let same = self
                .source_codec
                .as_ref()
                .is_some_and(|c| c.extension_id.as_ref() == Some(&codec.extension) && c.codec_id == codec.id);
            let copying_native = self.native_doc.is_some()
                && self.source_codec.as_ref().is_some_and(|c| {
                    self.path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(&c.codec_id))
                });
            if (self.in_place() && !same) || copying_native {
                return Err(self.error("The active codec changed. Reopen a copy with the intended codec."));
            }
            let filename = self.path.file_name().and_then(|n| n.to_str());
            let text = if let Some(native) = &self.native_doc {
                let text = self.native_markdown(native)?;
                self.prepare_markdown(saved, &text)?;
                text
            } else {
                self.check_size(self.doc.buffer().len())?;
                self.doc.to_text()
            };
            let encoded = rt.encode_document(codec.handle, filename, &text, None).map_err(|msg| self.error(msg))?;
            self.check_size(encoded.len())?;
            let format = codec.text_format.clone();
            saved.codec = Some((CodecOrigin::extension(codec, Vec::new(), false), format));
            return files::write_atomic_guarded_with(
                &self.path,
                self.expected,
                |w| w.write_all(&encoded),
                || key.verify(&self.path),
            );
        }
        if let Some(codec) = doc_codecs::enabled_for_path(&self.path) {
            return self.write_builtin(codec, saved);
        }
        if let Some(codec) = self.source_codec.as_ref().filter(|_| self.in_place()) {
            return Err(self.error(format!(
                "cannot save {}: no encoder is available (re-enable the codec or use Save As to export as Markdown)",
                codec.codec_name
            )));
        }
        if let Some(bin_ext) = doc_codecs::known_binary_extension(&self.path) {
            return Err(self.error(format!("cannot save {bin_ext}: the built-in codec is disabled (enable Office/PDF in Extensions or save as .md)")));
        }
        if let Some(native) = &self.native_doc {
            let md = self.native_markdown(native)?;
            self.prepare_markdown(saved, &md)?;
            return files::write_atomic_checked_with(&self.path, self.expected, |w| w.write_all(md.as_bytes()));
        }
        files::write_atomic_checked_with(&self.path, self.expected, |w| self.doc.write_to(w))
    }

    fn write_builtin(&self, codec: doc_codecs::BuiltinCodec, saved: &mut SavedContent) -> IoResult<Option<FileStamp>> {
        use doc_codecs::NativeDocument;
        let native = self.native_doc.as_ref();
        let source = self
            .source_codec
            .as_ref()
            .filter(|c| c.extension_id.is_none() && c.codec_id == codec.id && native.is_some());
        if self.in_place() && source.is_none() {
            return Err(self.error("The active codec changed. Reopen the file or save a separate copy."));
        }
        let workbook = codec.id == "xlsx" && matches!(native, Some(NativeDocument::Workbook(_)));
        if !(codec.encode || workbook) {
            return Err(
                self.error(format!("cannot save {}: read-only codec (use Save As to export as Markdown)", codec.name))
            );
        }
        let mut origin = CodecOrigin::builtin(codec, Vec::new(), source.and_then(|c| c.original_bytes.clone()));
        if source.is_some() && preserves_container(codec.id) && origin.original_bytes.is_none() {
            let msg = if codec.id == "pdf" {
                "Large streamed PDFs (> 32 MiB) are opened read-only. Export text as Markdown or DOCX instead."
            } else {
                "The original archive is unavailable. Export a separate copy to keep this file intact."
            };
            return Err(self.error(msg));
        }
        // Only a matching native source can supply the preservation base. Never
        // patch a different format's ZIP or reapply PDF/XLSX edits to a prior output.
        let original = origin.original_bytes.as_deref().map(Vec::as_slice);
        let stamp = match (codec.id, native, original) {
            ("pdf", Some(NativeDocument::Pdf(pdf)), Some(base)) => {
                let delta = doc_codecs::pdf_incremental::incremental_update(pdf, base).map_err(|s| self.error(s))?;
                self.check_size(base.len().saturating_add(delta.len()))?;
                files::write_atomic_checked_with(&self.path, self.expected, |w| {
                    w.write_all(base)?;
                    w.write_all(&delta)
                })?
            }
            ("xlsx", Some(NativeDocument::Workbook(wb)), Some(base)) => {
                files::write_atomic_checked_with(&self.path, self.expected, |w| {
                    doc_codecs::xlsx_workbook::write_workbook_preserving(wb, base, w, MAX_CODEC_FILE_BYTES as usize)
                        .map_err(std::io::Error::other)
                })?
            }
            _ => {
                let encoded = if let Some(doc) = native {
                    doc_codecs::encode_native_limited(
                        codec.id,
                        doc,
                        original,
                        self.conversion_limit.min(MAX_CODEC_FILE_BYTES as usize),
                    )
                } else {
                    self.check_size(self.doc.buffer().len())?;
                    doc_codecs::encode_with_original(codec.id, &self.doc.to_text(), None)
                }
                .map_err(|msg| self.error(msg))?;
                self.check_size(encoded.len())?;
                if source.is_none() {
                    let retained = if preserves_container(codec.id) { encoded.capacity() } else { 0 };
                    let available = self.conversion_limit.saturating_sub(retained);
                    let decoded =
                        doc_codecs::decode_native_limited(codec.id, &encoded, available).map_err(|s| self.error(s))?;
                    origin.warnings = decoded.warnings().to_vec();
                    origin.lossy = matches!(&decoded,NativeDocument::Office(doc) if doc.lossy);
                    let converted = NativeDocState::new(decoded);
                    if converted.memory_bytes() > available {
                        return Err(
                            self.error("Not enough document memory for conversion. Close other files and try again.")
                        );
                    }
                    saved.converted = Some(Box::new(converted));
                }
                let stamp = files::write_atomic_checked_with(&self.path, self.expected, |w| w.write_all(&encoded))?;
                origin.original_bytes = preserves_container(codec.id).then(|| std::sync::Arc::new(encoded));
                stamp
            }
        };
        saved.codec = Some((origin, codec.text_format.to_owned()));
        Ok(stamp)
    }

    fn check_size(&self, len: usize) -> IoResult<()> {
        if len as u64 > MAX_CODEC_FILE_BYTES {
            return Err(IoError::TooLarge { path: self.path.clone(), len: len as u64, limit: MAX_CODEC_FILE_BYTES });
        }
        Ok(())
    }
}

impl Tab {
    #[cfg(test)]
    pub fn open(path: &Path, untitled_n: u32) -> IoResult<Self> {
        Self::open_limited(path, untitled_n, super::MAX_DOCUMENT_FILE_BYTES)
    }

    pub fn open_limited(path: &Path, untitled_n: u32, limit: usize) -> IoResult<Self> {
        let opened = Self::open_cancellable(path, limit, &std::sync::atomic::AtomicBool::new(false))?;
        let mut tab = Self::finish_open(path, opened)?;
        tab.untitled_n = untitled_n;
        Ok(tab)
    }

    pub(crate) fn finish_open(path: &Path, (tab, codec): (Self, Option<CodecKey>)) -> IoResult<Self> {
        if let Some(key) = codec {
            key.verify(path).map_err(|error| IoError::io(path, error))?;
        }
        Ok(tab)
    }

    pub(crate) fn open_cancellable(
        path: &Path,
        limit: usize,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> IoResult<(Self, Option<CodecKey>)> {
        #[cfg(feature = "plugins")]
        if let Some((rt, codec, key)) = crate::ext::bound_codec(path).filter(|(_, c, _)| c.decode) {
            let (bytes, stamp) = files::read_limited(path, MAX_CODEC_FILE_BYTES.min(limit as u64))?;
            let filename = path.file_name().and_then(|n| n.to_str());
            let decoded = rt
                .decode_document(codec.handle, filename, &bytes, Some(cancelled))
                .map_err(|msg| IoError::Io { path: path.to_owned(), source: std::io::Error::other(msg) })?;
            if decoded.text.len() > limit {
                return Err(IoError::TooLarge {
                    path: path.to_owned(),
                    len: decoded.text.len() as u64,
                    limit: limit as u64,
                });
            }
            let doc = Document::from_bytes(decoded.text.as_bytes(), Some(path.to_owned()));
            let mut tab = Self::with_doc(doc, stamp, 0);
            if let Some(fmt) = registry::by_id(&codec.text_format) {
                tab.format = fmt;
            }
            tab.codec = Some(CodecOrigin::extension(codec, decoded.warnings, decoded.lossy));
            return Ok((tab, Some(key)));
        }
        if let Some(codec) = doc_codecs::enabled_for_path(path) {
            if codec.id == "pdf" {
                return Self::open_pdf_cancellable(path, codec, limit, cancelled);
            }
            let read_cap = if matches!(codec.id, "docx" | "odt" | "xlsx" | "pptx") {
                MAX_OFFICE_CONTAINER_BYTES.min(limit as u64)
            } else {
                MAX_CODEC_FILE_BYTES.min(limit as u64)
            };
            let (bytes, stamp) = files::read_limited(path, read_cap)?;
            let keep_original = preserves_container(codec.id) && (bytes.len() as u64) <= MAX_CODEC_FILE_BYTES;
            let available = if keep_original { limit.saturating_sub(bytes.capacity()) } else { limit };
            let decoded = doc_codecs::decode_native_limited(codec.id, &bytes, available)
                .map_err(|msg| IoError::Io { path: path.to_owned(), source: std::io::Error::other(msg) })?;
            // Keep the rope lightweight: the format-native model owns structured blocks, sheets, pages, and media.
            let doc = Document::from_bytes(b"", Some(path.to_owned()));
            let mut tab = Self::with_doc(doc, stamp, 0);
            if let Some(fmt) = registry::by_id(codec.text_format) {
                tab.format = fmt;
            }
            // A verified immutable base survives external changes and Save As (for files <= 32 MiB).
            // Charge the retained bytes as part of the native tab, regardless of file size.
            let original_bytes = keep_original.then(|| std::sync::Arc::new(bytes));
            let lossy = matches!(&decoded, doc_codecs::NativeDocument::Office(doc) if doc.lossy);
            let mut origin = CodecOrigin::builtin(codec, decoded.warnings().to_vec(), original_bytes);
            origin.lossy = lossy;
            tab.native_doc = Some(NativeDocState::new(decoded));
            tab.codec = Some(origin);
            let charge = tab.admission_bytes();
            if charge > limit {
                return Err(IoError::TooLarge { path: path.to_owned(), len: charge as u64, limit: limit as u64 });
            }
            return Ok((tab, None));
        }
        struct Cancellable<'a> {
            reader: &'a mut dyn std::io::Read,
            cancelled: &'a std::sync::atomic::AtomicBool,
        }
        impl std::io::Read for Cancellable<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(std::io::Error::other("file loading cancelled"));
                }
                self.reader.read(out)
            }
        }
        let source_limit = (limit as u64).saturating_mul(2).saturating_add(3).min(files::MAX_READ_BYTES);
        let (doc, stamp) = files::read_with(path, source_limit, |reader, _| {
            Document::from_reader_limited(&mut Cancellable { reader, cancelled }, Some(path.to_owned()), limit)
        })?;
        Ok((Self::with_doc(doc, stamp, 0), None))
    }

    /// Opens PDFs up to `files::MAX_READ_BYTES` (2 GiB): files `> MAX_CODEC_FILE_BYTES` (32 MiB)
    /// stream pages and images on demand straight from disk (0 file bytes retained in RAM), while
    /// files `<= 32 MiB` keep their immutable preservation base and decode large (> 4 MiB) PDFs
    /// lazily to avoid upfront multi-page image copies.
    fn open_pdf_cancellable(
        path: &Path,
        codec: doc_codecs::BuiltinCodec,
        limit: usize,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> IoResult<(Self, Option<CodecKey>)> {
        const LAZY_BYTES_THRESHOLD: usize = 256 * 1024;
        let (file, file_stamp) = files::open_regular_read(path, files::MAX_READ_BYTES)?;
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(IoError::Io { path: path.to_owned(), source: std::io::Error::other("file loading cancelled") });
        }
        let (decoded, stamp, original_bytes) = if file_stamp.len > MAX_CODEC_FILE_BYTES {
            let pdf = doc_codecs::pdf_lazy::open_lazy_file(file, file_stamp.len, limit)
                .map_err(|msg| IoError::Io { path: path.to_owned(), source: std::io::Error::other(msg) })?;
            (doc_codecs::NativeDocument::Pdf(pdf), Some(file_stamp), None)
        } else {
            drop(file);
            let (bytes, stamp) = files::read_limited(path, MAX_CODEC_FILE_BYTES.min(limit as u64))?;
            let available = limit.saturating_sub(bytes.capacity());
            let bytes_arc = std::sync::Arc::new(bytes);
            let decoded = if bytes_arc.len() > LAZY_BYTES_THRESHOLD {
                match doc_codecs::pdf_lazy::open_lazy_bytes(std::sync::Arc::clone(&bytes_arc), available) {
                    Ok(pdf) => doc_codecs::NativeDocument::Pdf(pdf),
                    Err(msg) if msg.contains("password") || msg.contains("memory budget") => {
                        return Err(IoError::Io { path: path.to_owned(), source: std::io::Error::other(msg) });
                    }
                    Err(_) => doc_codecs::decode_native_limited(codec.id, &bytes_arc, available)
                        .map_err(|msg| IoError::Io { path: path.to_owned(), source: std::io::Error::other(msg) })?,
                }
            } else {
                doc_codecs::decode_native_limited(codec.id, &bytes_arc, available)
                    .map_err(|msg| IoError::Io { path: path.to_owned(), source: std::io::Error::other(msg) })?
            };
            (decoded, stamp, Some(bytes_arc))
        };

        let doc = Document::from_bytes(b"", Some(path.to_owned()));
        let mut tab = Self::with_doc(doc, stamp, 0);
        if let Some(fmt) = registry::by_id(codec.text_format) {
            tab.format = fmt;
        }
        let origin = CodecOrigin::builtin(codec, decoded.warnings().to_vec(), original_bytes);
        tab.native_doc = Some(NativeDocState::new(decoded));
        tab.codec = Some(origin);
        let charge = tab.admission_bytes();
        if charge > limit {
            return Err(IoError::TooLarge { path: path.to_owned(), len: charge as u64, limit: limit as u64 });
        }
        Ok((tab, None))
    }

    pub fn path(&self) -> Option<&Path> {
        self.doc.path.as_deref()
    }

    /// Saves to the current path. Refuses to clobber a file modified by someone else unless `force`.
    #[cfg(test)]
    pub fn save(&mut self, force: bool) -> SaveOutcome {
        match self.prepare_save(force) {
            Ok(request) => self.complete_save(request.write()),
            Err(outcome) => outcome,
        }
    }

    pub(crate) fn prepare_save(&mut self, force: bool) -> Result<SaveRequest, SaveOutcome> {
        let Some(path) = self.doc.path.clone() else { return Err(SaveOutcome::NeedsPath) };
        if !force {
            let change = FileStamp::check(&path, self.stamp);
            if change == ExternalChange::Modified || (change == ExternalChange::Deleted && !self.detached) {
                self.external = Some(change);
                return Err(SaveOutcome::Conflict);
            }
        }
        if self.doc.lossy && !self.lossy_confirmed {
            return Err(SaveOutcome::LossyUnconfirmed);
        }
        if self.codec.as_ref().is_some_and(|c| c.lossy && !c.overwrite_confirmed) {
            return Err(SaveOutcome::CodecLossyUnconfirmed);
        }
        let expected = if force { FileStamp::of(&path) } else { self.stamp };
        Ok(self.save_request(path, expected))
    }

    #[cfg(test)]
    pub fn save_as(&mut self, path: PathBuf) -> SaveOutcome {
        match self.prepare_save_as(path) {
            Ok(request) => self.complete_save(request.write()),
            Err(outcome) => outcome,
        }
    }

    #[cfg(test)]
    pub(crate) fn prepare_save_as(&mut self, path: PathBuf) -> Result<SaveRequest, SaveOutcome> {
        let expected = FileStamp::of(&path);
        self.prepare_save_as_checked(path, expected)
    }

    pub(crate) fn prepare_save_as_checked(
        &mut self,
        path: PathBuf,
        expected: Option<FileStamp>,
    ) -> Result<SaveRequest, SaveOutcome> {
        if self.path().is_some_and(|original| {
            original == path || original.canonicalize().ok().is_some_and(|p| path.canonicalize().ok() == Some(p))
        }) {
            return self.prepare_save(false);
        }
        Ok(self.save_request(path, expected))
    }

    fn save_request(&self, path: PathBuf, expected: Option<FileStamp>) -> SaveRequest {
        SaveRequest {
            uid: self.uid,
            revision: self.revision,
            #[cfg(feature = "plugins")]
            encoder: crate::ext::bound_codec(&path).filter(|(_, c, _)| c.encode).map(|(_, _, key)| key),
            path,
            expected,
            source_stamp: self.stamp,
            source_codec: self.codec.clone(),
            doc: self.doc.snapshot_for_write(),
            native_doc: self.native_doc.as_ref().map(|n| n.doc.clone()),
            conversion_limit: super::MAX_DOCUMENT_FILE_BYTES,
        }
    }

    #[cfg(test)]
    pub(crate) fn complete_save(&mut self, done: SaveResult) -> SaveOutcome {
        self.complete_save_limited(done, super::MAX_DOCUMENT_FILE_BYTES)
    }

    pub(crate) fn complete_save_limited(&mut self, done: SaveResult, limit: usize) -> SaveOutcome {
        let SaveResult { uid, path, source_path, source_stamp, revision, result, content } = done;
        if self.uid != uid || self.doc.path != source_path || self.stamp != source_stamp {
            return match result {
                Ok(_) => SaveOutcome::SavedOlderRevision,
                Err(e) => SaveOutcome::Failed(e.to_string()),
            };
        }
        match result {
            Ok(stamp) => {
                let changed_path = self.doc.path.as_ref() != Some(&path);
                let current = self.revision == revision;
                if changed_path && !current {
                    // An older copy exists at the destination. Do not redirect a
                    // later Save or transplant a base into a newer source revision.
                    return SaveOutcome::SavedOlderRevision;
                }
                if content.replacement_bytes() > limit {
                    return SaveOutcome::Failed(
                        "A copy was written, but the memory budget changed. The source tab was kept open.".into(),
                    );
                }
                self.doc.path = Some(path);
                self.stamp = stamp;
                self.external = None;
                self.detached = false;
                self.doc.lossy = false;
                self.lossy_confirmed = false;
                if changed_path {
                    self.git_head = None;
                    self.git_head_path = None;
                    if let Some(md) = content.markdown {
                        self.native_doc = None;
                        self.doc = *md;
                        self.reset_converted_editor();
                    } else if let Some(native) = content.converted {
                        self.native_doc = Some(*native);
                        self.doc = Document::from_bytes(b"", self.doc.path.clone());
                        self.reset_converted_editor();
                    }
                    self.format =
                        content.codec.as_ref().and_then(|(_, format)| registry::by_id(format)).unwrap_or_else(|| {
                            registry::detect(self.doc.path.as_deref(), &self.doc.buffer().slice_string(0..4096))
                        });
                    self.invalidate_preview();
                    self.touch();
                }
                self.codec = content.codec.map(|(origin, _)| origin);
                self.diff_cache = None;
                if current {
                    self.doc.mark_saved();
                    if let Some(native) = &mut self.native_doc {
                        native.mark_saved();
                    }
                    self.saved_snapshot = (!self.large
                        && self.doc.buffer().len() <= crate::editor_decor::MAX_GUTTER_DIFF_BYTES)
                        .then(|| self.doc.buffer().clone());
                    SaveOutcome::Saved
                } else {
                    self.doc.history.invalidate_save_point();
                    self.saved_snapshot = None;
                    SaveOutcome::SavedOlderRevision
                }
            }
            Err(IoError::Changed { .. }) if self.path() == Some(path.as_path()) => {
                self.external = Some(if FileStamp::of(&path).is_some() {
                    ExternalChange::Modified
                } else {
                    ExternalChange::Deleted
                });
                SaveOutcome::Conflict
            }
            Err(e) => SaveOutcome::Failed(e.to_string()),
        }
    }

    fn reset_converted_editor(&mut self) {
        self.large = self.doc.buffer().len() > super::LARGE_FILE_BYTES;
        self.layout_cache = None;
        self.caret = 0..0;
        self.extra_carets.clear();
        self.snippet_session = None;
        self.pending_select = None;
        self.view = Default::default();
        self.resync_mirror();
    }

    /// Discards the buffer and re-reads the file.
    pub fn reload_limited(&mut self, limit: usize) -> IoResult<()> {
        let Some(path) = self.doc.path.clone() else { return Ok(()) };
        let loaded = Self::open_limited(&path, self.untitled_n, limit)?;
        self.apply_reload(loaded);
        Ok(())
    }

    #[cfg(test)]
    pub fn reload(&mut self) -> IoResult<()> {
        self.reload_limited(super::MAX_DOCUMENT_FILE_BYTES)
    }

    pub(crate) fn apply_reload(&mut self, mut loaded: Self) {
        let freed = self.admission_bytes();
        loaded.doc.path.clone_from(&self.doc.path);
        self.doc = loaded.doc;
        self.buffer = loaded.buffer;
        self.large = loaded.large;
        self.format = loaded.format;
        self.stamp = loaded.stamp;
        self.lossy_confirmed = false;
        self.codec = loaded.codec;
        self.native_doc = loaded.native_doc;
        self.saved_snapshot = loaded.saved_snapshot;
        self.diff_cache = None;
        self.snippet_session = None;
        self.extra_carets.clear();
        self.layout_cache = None;
        self.invalidate_preview();
        memtrim::after_work(freed);
        self.external = None;
        self.detached = false;
        self.clamp_selections();
        self.touch();
    }

    /// "Keep my version": accept the current disk state as the baseline so saving works again.
    pub fn keep_mine(&mut self) {
        let previous = self.stamp;
        if let Some(path) = &self.doc.path {
            let now = FileStamp::of(path);
            if self.external == Some(ExternalChange::Deleted) && now.is_some() {
                self.external = Some(ExternalChange::Modified);
                return;
            }
            self.stamp = now;
        }
        self.detached = self.external == Some(ExternalChange::Deleted);
        self.external = None;
        // Even a dirty tab can undo back to a now-obsolete saved revision.
        if previous != self.stamp {
            // A native tab derives dirtiness from the model, not the text rope.
            if let Some(native) = &mut self.native_doc {
                native.mark_edited();
            } else {
                self.doc.history.invalidate_save_point();
                self.saved_snapshot = None;
                self.diff_cache = None;
            }
            self.touch();
        }
    }

    /// Checks the disk. Clean buffers are reloaded silently (returns true); dirty ones raise `external`.
    #[cfg(test)]
    pub fn poll_external(&mut self) -> bool {
        self.check_external() == Some(ExternalChange::Modified) && !self.is_dirty() && self.reload().is_ok()
    }

    pub(crate) fn check_external(&mut self) -> Option<ExternalChange> {
        let path = self.doc.path.as_deref()?;
        if self.external.is_some() || self.detached {
            return None;
        }
        match FileStamp::check(path, self.stamp) {
            ExternalChange::Unchanged => None,
            change => {
                self.external = Some(change);
                Some(change)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping_a_clean_buffer_after_an_external_change_makes_it_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "old").unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        std::fs::write(&path, "new on disk").unwrap();
        assert_eq!(tab.check_external(), Some(ExternalChange::Modified));
        tab.keep_mine();
        assert!(tab.is_dirty());
        assert_eq!(tab.save(false), SaveOutcome::Saved);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
    }

    #[test]
    fn keep_mine_invalidates_the_old_undo_baseline_only_if_disk_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dirty.txt");
        std::fs::write(&path, "old").unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        tab.replace_text("edited");
        tab.external = Some(ExternalChange::Modified);
        tab.keep_mine();
        tab.undo();
        assert!(!tab.is_dirty());
        tab.replace_text("edited again");
        std::fs::write(&path, "different on disk").unwrap();
        assert_eq!(tab.check_external(), Some(ExternalChange::Modified));
        tab.keep_mine();
        tab.undo();
        assert_eq!(tab.text(), "old");
        assert!(tab.is_dirty());
        assert!(tab.saved_snapshot.is_none());
    }

    #[test]
    fn saving_a_snapshot_does_not_mark_later_edits_or_undo_clean() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "old").unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        tab.replace_text("snapshot");
        let request = tab.prepare_save(false).unwrap();
        tab.undo();
        assert!(!tab.is_dirty());
        assert_eq!(tab.complete_save(request.write()), SaveOutcome::SavedOlderRevision);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "snapshot");
        assert_eq!(tab.text(), "old");
        assert!(tab.is_dirty());
        assert_eq!(tab.save(false), SaveOutcome::Saved);
        assert!(!tab.is_dirty());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
    }

    #[test]
    fn file_open_streams_into_the_rope_without_a_full_source_copy() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.txt");
        let size = 8 * 1024 * 1024;
        std::fs::write(&path, perfkit::data::text(size)).unwrap();
        let (old, baseline) = perfkit::measure(|| {
            let (bytes, stamp) = files::read(&path).unwrap();
            Tab::with_doc(Document::from_bytes(&bytes, Some(path.clone())), stamp, 1)
        });
        drop(old);
        let (tab, stats) = perfkit::measure(|| Tab::open(&path, 1).unwrap());
        assert!(tab.doc.buffer().len() >= size);
        assert!(stats.peak_extra < size * 3 / 2, "streamed file open peaked at {} bytes", stats.peak_extra);
        assert!(
            stats.peak_extra < baseline.peak_extra * 3 / 4,
            "streamed {} vs full read {} bytes",
            stats.peak_extra,
            baseline.peak_extra
        );
        eprintln!(
            "8 MiB file: full-read peak {} bytes, streaming peak {} bytes",
            baseline.peak_extra, stats.peak_extra
        );
    }

    #[test]
    #[ignore = "large-file integration measurement"]
    fn a_file_above_the_old_128_mib_limit_is_editable() {
        use std::io::Write;
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.txt");
        let mut file = std::fs::File::create(&path).unwrap();
        let block = "0123456789abcde\n".repeat(64 * 1024);
        for _ in 0..144 {
            file.write_all(block.as_bytes()).unwrap();
        }
        drop(file);
        let (mut tab, stats) = perfkit::measure(|| Tab::open_limited(&path, 1, 409 * 1024 * 1024).unwrap());
        let len = tab.doc.buffer().len();
        assert_eq!(len, 144 * 1024 * 1024);
        tab.doc.edit(len..len, "tail", false);
        tab.touch();
        assert!(tab.is_dirty());
        assert_eq!(tab.doc.buffer().slice_string(len..len + 4), "tail");
        tab.undo();
        assert_eq!(tab.doc.buffer().len(), len);
        assert!(stats.peak_extra < len * 3 / 2, "peak heap: {}", stats.peak_extra);
        eprintln!("144 MiB open peak extra: {} MiB", stats.peak_extra / (1024 * 1024));
    }

    fn latin1_file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("latin1.txt");
        std::fs::write(&path, b"caf\xE9 au lait\n").unwrap(); // not valid UTF-8
        (dir, path)
    }

    #[test]
    fn a_recreated_file_requires_a_new_save_decision() {
        let _serial = perfkit::serial();
        let (dir, path) = latin1_file();
        std::fs::write(&path, "original").unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        tab.replace_text("my edit");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(tab.save(false), SaveOutcome::Conflict);
        tab.keep_mine();
        std::fs::write(&path, "new file").unwrap();
        assert_eq!(tab.save(false), SaveOutcome::Conflict);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new file");
        drop(dir);
    }

    #[test]
    fn a_file_with_invalid_bytes_is_flagged_and_the_first_save_is_refused() {
        let (_dir, path) = latin1_file();
        let mut tab = Tab::open(&path, 1).unwrap();
        assert!(tab.doc.lossy);
        tab.replace_text("changed\n");
        assert_eq!(tab.save(false), SaveOutcome::LossyUnconfirmed);
        assert_eq!(std::fs::read(&path).unwrap(), b"caf\xE9 au lait\n", "nothing was written");
        assert_eq!(tab.save(false), SaveOutcome::LossyUnconfirmed, "retrying is not consent");
        tab.lossy_confirmed = true;
        assert_eq!(tab.save(false), SaveOutcome::Saved);
        assert_eq!(std::fs::read(&path).unwrap(), b"changed\n");
        assert!(!tab.doc.lossy, "once written, the file is valid text");
    }

    #[test]
    fn save_as_never_touches_the_original_so_it_needs_no_confirmation() {
        let (dir, path) = latin1_file();
        let mut tab = Tab::open(&path, 1).unwrap();
        assert_eq!(tab.save_as(dir.path().join("copy.txt")), SaveOutcome::Saved);
        assert_eq!(std::fs::read(&path).unwrap(), b"caf\xE9 au lait\n", "the original keeps its bytes");
    }

    #[test]
    fn save_as_to_the_same_file_uses_normal_save_confirmation() {
        let (_dir, path) = latin1_file();
        let mut tab = Tab::open(&path, 1).unwrap();
        assert_eq!(tab.save_as(path.clone()), SaveOutcome::LossyUnconfirmed);
        assert_eq!(std::fs::read(&path).unwrap(), b"caf\xE9 au lait\n");
    }

    #[test]
    fn valid_files_are_not_flagged_and_reload_reflags_a_changed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ok.txt");
        std::fs::write(&path, "héllo\n").unwrap();
        let mut tab = Tab::open(&path, 1).unwrap();
        assert!(!tab.doc.lossy);
        assert_eq!(tab.save(false), SaveOutcome::Saved);
        std::fs::write(&path, b"bad \xFF byte").unwrap();
        tab.reload().unwrap();
        assert!(tab.doc.lossy);
    }

    #[test]
    fn codec_tab_refuses_raw_markdown_overwrite_when_encoder_is_disabled() {
        let _serial = perfkit::serial();
        doc_codecs::set_enabled(true, false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.docx");
        let original = doc_codecs::encode("docx", "# Original\n\nBody text.\n").unwrap();
        std::fs::write(&path, &original).unwrap();

        let mut tab = Tab::open(&path, 1).unwrap();
        assert!(tab.codec.is_some());
        tab.replace_text("# Edited\n\nNew text.\n");

        // Disable the codec before saving — must refuse instead of overwriting DOCX with raw Markdown.
        doc_codecs::set_enabled(false, false);
        let outcome = tab.save(false);
        match outcome {
            SaveOutcome::Failed(msg) => {
                assert!(msg.contains("no encoder is available"), "unexpected error: {msg}");
                assert!(msg.contains("Save As"), "error should suggest Save As: {msg}");
            }
            other => panic!("expected SaveOutcome::Failed, got {other:?}"),
        }
        assert_eq!(std::fs::read(&path).unwrap(), original, "original binary DOCX must remain untouched");

        // Save As to a Markdown path succeeds and clears codec metadata.
        let md_path = dir.path().join("export.md");
        assert_eq!(tab.save_as(md_path.clone()), SaveOutcome::Saved);
        assert!(tab.codec.is_none());
        assert_eq!(std::fs::read_to_string(&md_path).unwrap(), "# Edited\n\nNew text.\n");
        assert_eq!(std::fs::read(&path).unwrap(), original, "original binary DOCX still untouched");
    }

    #[test]
    fn save_as_to_enabled_codec_extension_updates_tab_codec_and_format() {
        let _serial = perfkit::serial();
        doc_codecs::set_enabled(true, false);
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("draft.md");
        std::fs::write(&src, "# Draft\n\nHello.\n").unwrap();

        let mut tab = Tab::open(&src, 1).unwrap();
        assert!(tab.codec.is_none());

        let dst = dir.path().join("draft.docx");
        assert_eq!(tab.save_as(dst.clone()), SaveOutcome::Saved);
        assert_eq!(tab.codec.as_ref().map(|c| c.codec_id.as_str()), Some("docx"));
        assert!(tab.doc.buffer().is_empty());
        assert!(tab.native_export_markdown().contains("Hello."));
        assert_eq!(tab.format.id(), "markdown");
        let bytes = std::fs::read(&dst).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"), "saved DOCX must be a valid ZIP archive");

        doc_codecs::set_enabled(false, false);
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }
        let mut buf = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let off = buf.len() as u32;
            let crc = crc32(data);
            let nb = name.as_bytes();
            buf.extend_from_slice(b"PK\x03\x04");
            buf.extend_from_slice(&20u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes()); // stored
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
            buf.extend_from_slice(nb);
            buf.extend_from_slice(data);

            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&off.to_le_bytes());
            central.extend_from_slice(nb);
        }
        let cd_off = buf.len() as u32;
        let cd_size = central.len() as u32;
        let count = entries.len() as u16;
        buf.extend_from_slice(&central);
        buf.extend_from_slice(b"PK\x05\x06");
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_off.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf
    }

    #[test]
    fn docx_save_preserves_original_media_entries_via_codec_origin() {
        let _serial = perfkit::serial();
        doc_codecs::set_enabled(true, false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("illustrated.docx");
        let fake_png = b"\x89PNG\r\n\x1a\nPRESERVED_MEDIA_BYTES";
        let orig_docx = build_stored_zip(&[
            ("[Content_Types].xml", b"<Types/>"),
            (
                "word/document.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Before edit</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:body></w:document>"#,
            ),
            ("word/media/image1.png", fake_png),
        ]);
        std::fs::write(&path, &orig_docx).unwrap();

        let mut tab = Tab::open(&path, 1).unwrap();
        let origin = tab.codec.as_mut().expect("docx codec origin must be populated");
        assert!(origin.original_bytes.is_some(), "original DOCX archive bytes must be retained");
        origin.overwrite_confirmed = true;

        tab.replace_text("# After Edit\n\nUpdated body.\n");
        assert_eq!(tab.save(false), SaveOutcome::Saved);

        let saved = std::fs::read(&path).unwrap();
        assert!(
            saved.windows(fake_png.len()).any(|w| w == fake_png),
            "word/media/image1.png payload must survive edit+save"
        );
        assert!(
            saved.windows(b"word/media/image1.png".len()).any(|w| w == b"word/media/image1.png"),
            "word/media/image1.png entry must remain in ZIP directory"
        );
        let decoded = doc_codecs::decode("docx", &saved).unwrap();
        assert!(decoded.text.contains("# After Edit"), "decoded text: {}", decoded.text);
        assert!(decoded.text.contains("Updated body."), "decoded text: {}", decoded.text);
        assert_eq!(
            tab.codec.as_ref().and_then(|c| c.original_bytes.as_deref()).map(Vec::as_slice),
            Some(saved.as_slice()),
            "CodecOrigin::original_bytes must stay synced with newly written archive"
        );

        doc_codecs::set_enabled(false, false);
    }
}

#[cfg(test)]
mod native_tests;
