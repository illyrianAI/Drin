//! The periodic worker and last-chance sync must encode exactly the same revision.
//! A native tab's editing rope is empty. Only a self-contained container is recoverable.
use super::{Key, Recovery, LARGE_CAP_THRESHOLD};
use crate::tab::Tab;
use app_io::recovery::Checkpoint;
use editor_core::{Buffer, Document, LineEnding, TextEncoding};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(super) enum Snapshot {
    Text(Document),
    Native {
        path: Option<PathBuf>,
        codec: String,
        original: Option<Arc<Vec<u8>>>,
        model: Box<doc_codecs::NativeDocument>,
    },
}

pub(super) fn estimated_bytes(tab: &Tab) -> usize {
    tab.native_doc.as_ref().map_or_else(
        || tab.doc.buffer().len(),
        |n| {
            let orig = tab.codec.as_ref().and_then(|c| c.original_bytes.as_ref()).map_or(0, |b| b.len());
            n.live_bytes().saturating_add(orig)
        },
    )
}

// Keep one shared rope, never a second serialized copy. Its pins are bounded even
// after an unrelated replacement. All other tabs retain the streaming full path.
const MAX_ANCHOR: usize = 16 * 1024 * 1024;
const MAX_CHANGE: usize = 256 * 1024;
#[derive(Default)]
pub(super) struct Anchor(Mutex<Option<(Key, Buffer, Checkpoint)>>);
impl Anchor {
    pub fn retain(&self, keep: impl FnOnce(Key) -> bool) {
        if let Ok(mut slot) = self.0.try_lock() {
            if slot.as_ref().is_some_and(|(k, _, _)| !keep(*k)) {
                *slot = None;
            }
        }
    }

    fn try_text(&self, store: &Recovery, key: Key, id: &str, doc: &Document) -> bool {
        let Ok(mut slot) = self.0.try_lock() else { return false };
        let buffer = doc.buffer();
        let path = doc.path.as_deref();
        if buffer.len() <= LARGE_CAP_THRESHOLD
            || buffer.len() > MAX_ANCHOR
            || doc.line_ending != LineEnding::Lf
            || doc.encoding != TextEncoding::Utf8
        {
            if slot.as_ref().is_some_and(|(k, _, _)| *k == key) {
                *slot = None;
            }
            return false;
        }
        if let Some((k, base, handle)) = slot.as_ref() {
            if *k != key {
                return false;
            }
            let prefix = base.common_prefix_len(buffer);
            let tail = base.common_suffix_len(buffer).min(base.len().min(buffer.len()) - prefix);
            let end = buffer.len() - tail;
            if end - prefix <= MAX_CHANGE {
                let changed = buffer.slice_string(prefix..end);
                if store.splice(handle, path, prefix..base.len() - tail, changed.as_bytes()).is_ok() {
                    return true;
                }
            }
            *slot = None;
            return false;
        }
        if let Ok(handle) = store.checkpoint(id, path, |w| doc.write_to(w)) {
            *slot = Some((key, buffer.clone(), handle));
            true
        } else {
            false
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Status {
    Saved,
    Retry,
    Blocked,
}
impl Status {
    fn from_write(result: app_io::IoResult<()>) -> Self {
        match result {
            Ok(()) => Self::Saved,
            Err(app_io::IoError::TooLarge { .. }) => Self::Blocked,
            Err(_) => Self::Retry,
        }
    }
}

impl Snapshot {
    pub fn capture(tab: &Tab) -> Self {
        if let Some(native) = &tab.native_doc {
            Self::Native {
                path: tab.doc.path.clone(),
                codec: tab.codec.as_ref().map(|c| c.codec_id.clone()).unwrap_or_default(),
                original: tab.codec.as_ref().and_then(|c| c.original_bytes.clone()),
                model: Box::new(native.doc.clone()),
            }
        } else {
            Self::Text(tab.doc.snapshot_for_write())
        }
    }
    pub fn write(self, store: &Recovery, key: Key, id: &str, anchor: &Anchor) -> Status {
        let saved = match self {
            Self::Text(doc) => {
                if anchor.try_text(store, key, id, &doc) {
                    return Status::Saved;
                }
                store.save_with(id, doc.path.as_deref(), |w| doc.write_to(w))
            }
            Self::Native { path, codec, original, model } => {
                anchor.retain(|k| k != key);
                if let doc_codecs::NativeDocument::Pdf(pdf) = &*model {
                    let Some(base) = original.as_deref().filter(|_| codec == "pdf") else { return Status::Blocked };
                    let Some(edits) = doc_codecs::pdf_doc::recovery::edits(pdf, base.len()) else {
                        return Status::Blocked;
                    };
                    return Status::from_write(store.save_native_parts(id, path.as_deref(), &codec, base, &edits));
                }
                let Ok(bytes) = doc_codecs::encode_native(&codec, &model, original.as_deref().map(Vec::as_slice))
                else {
                    return Status::Blocked;
                };
                // Only acknowledge an image that the native reader can reopen within its limit.
                drop(model);
                if bytes.len() as u64 > crate::tab::MAX_CODEC_FILE_BYTES
                    || doc_codecs::decode_native(&codec, &bytes).is_err()
                {
                    return Status::Blocked;
                }
                store.save_native(id, path.as_deref(), &codec, &bytes)
            }
        };
        Status::from_write(saved)
    }
}
