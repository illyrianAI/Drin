//! Restore to a new unsaved tab. The origin is untrusted metadata, never a save destination.
use super::{
    files::{DOCUMENT_BUDGET, MAX_LOADED_TABS},
    EditorWindow,
};
use crate::{
    doc_view::NativeDocState,
    tab::{CodecOrigin, Tab},
};
use app_io::recovery::Entry;

impl EditorWindow {
    pub(crate) fn restore_entry(&mut self, mut entry: Entry, other_bytes: usize) -> bool {
        if self.tabs.len() >= MAX_LOADED_TABS {
            return false;
        }
        let budget = DOCUMENT_BUDGET.saturating_sub(self.document_bytes()).saturating_sub(other_bytes);
        if entry.bytes.len() > budget {
            return false;
        }
        let Some(id) = entry.native_codec else {
            let tab = Tab::recovered(&entry.bytes, self.take_untitled());
            return self.admit_recovered(tab, budget);
        };
        let Some(codec) = doc_codecs::enabled_for_extension(&id) else { return false };
        let available = budget.saturating_sub(entry.bytes.capacity());
        let model = if id == "pdf" {
            doc_codecs::pdf_doc::recovery::restore(&mut entry.bytes, budget).map(doc_codecs::NativeDocument::Pdf)
        } else if entry.bytes.len() as u64 <= crate::tab::MAX_CODEC_FILE_BYTES {
            doc_codecs::decode_native_limited(codec.id, &entry.bytes, available).ok()
        } else {
            None
        };
        let Some(model) = model else { return false };
        let mut tab = Tab::untitled(self.take_untitled());
        let original = (codec.id != "rtf").then(|| std::sync::Arc::new(entry.bytes));
        let mut origin = CodecOrigin::builtin(codec, model.warnings().to_vec(), original);
        origin.lossy = matches!(&model, doc_codecs::NativeDocument::Office(doc) if doc.lossy);
        tab.codec = Some(origin);
        let mut state = NativeDocState::new(model);
        state.mark_edited();
        tab.native_doc = Some(state);
        if let Some(f) = formats::registry::by_id(codec.text_format) {
            tab.format = f;
        }
        tab.sync_native_revision();
        self.admit_recovered(tab, budget)
    }

    fn admit_recovered(&mut self, tab: Tab, budget: usize) -> bool {
        if tab.admission_bytes() > budget {
            return false;
        }
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.page = None;
        true
    }
}
