//! Spell checking: after typing pauses, the words around the visible text go to the spelling providers on a worker
//! (at most 256 per call); the misspelled ones are underlined, for the revision that was checked. Edits drop the
//! underlines until the next pass. A failing or over-budget provider is left alone for a while, never retried in a loop.

use super::{ext_complete::providers_of, EditorWindow};
use crate::ext;
use extensions::{manifest::ProviderKind, ProviderAnswer};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

/// Typing must pause this long before a check starts.
const IDLE: Duration = Duration::from_millis(500);
/// How far beyond the visible text the check reaches, so scrolling a little needs no new pass.
const MARGIN: usize = 8 * 1024;
/// The most text checked in one pass.
const MAX_TEXT: usize = 64 * 1024;
const BATCH: usize = extensions::providers::SPELL_BATCH;
const MAX_BATCHES: usize = 4;
const RETRY: Duration = Duration::from_secs(10);

struct Done {
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    range: Range<usize>,
    ranges: Vec<Range<usize>>,
    suggestions: HashMap<String, Vec<String>>,
    failed: bool,
}

struct SpellJob {
    uid: u64,
    revision: u64,
    receive: mpsc::Receiver<Done>,
    cancel: Arc<AtomicBool>,
}

impl Drop for SpellJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct SpellState {
    job: Option<SpellJob>,
    retry_after: Option<Instant>,
}

impl SpellState {
    pub(super) fn clear(&mut self) {
        self.job = None;
        self.retry_after = None;
    }
}

/// The document range to check for text visible at `visible`.
pub(super) fn check_range(buf: &editor_core::Buffer, visible: &Range<usize>) -> Range<usize> {
    let len = buf.len();
    let mut start = visible.start.min(len).saturating_sub(MARGIN);
    let mut end = visible.end.min(len).saturating_add(MARGIN).min(len);
    end = end.min(start + MAX_TEXT);
    while start < len && !buf.is_char_boundary(start) {
        start += 1;
    }
    while end > start && !buf.is_char_boundary(end) {
        end -= 1;
    }
    start..end
}

impl EditorWindow {
    pub(super) fn poll_spell(&mut self, ctx: &egui::Context, settings: &app_io::Settings) {
        if self.page_showing() {
            self.ext.spell.job = None;
            return;
        }
        let other = if self.split_editor && !self.focus { self.split_tab_index() } else { None };
        if self.ext.spell.job.as_ref().is_some_and(|job| {
            !std::iter::once(self.active).chain(other).any(|index| {
                let tab = &self.tabs[index];
                tab.uid == job.uid
                    && tab.revision == job.revision
                    && tab.native_doc.is_none()
                    && tab.editor_settings(settings).spell_check.unwrap_or(true)
            })
        }) {
            self.ext.spell.job = None;
        }
        if let Some(job) = &self.ext.spell.job {
            match job.receive.try_recv() {
                Ok(done) => {
                    self.ext.spell.job = None;
                    if ext::is_current(done.runtime_generation) {
                        if let Some(tab) =
                            self.tabs.iter_mut().find(|t| t.uid == done.uid && t.revision == done.revision)
                        {
                            if tab.native_doc.is_some() || !tab.editor_settings(settings).spell_check.unwrap_or(true) {
                                return;
                            }
                            if done.failed {
                                self.ext.spell.retry_after = Some(Instant::now() + RETRY);
                            }
                            tab.set_spell_marks(crate::tab::SpellMarks {
                                revision: done.revision,
                                checked: done.range,
                                ranges: done.ranges,
                                suggestions: done.suggestions,
                                generation: 0,
                            });
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.ext.spell.job = None,
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        if self.ext.spell.retry_after.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let Some((runtime, runtime_generation)) = ext::bound_runtime() else { return };
        let entries = runtime.providers();
        if !entries.iter().any(|p| p.kind == ProviderKind::Spelling) {
            return;
        }
        let split = other.map(|index| &self.tabs[index]);
        let candidate = std::iter::once(self.tab()).chain(split).find_map(|tab| {
            if tab.native_doc.is_some() || !tab.editor_settings(settings).spell_check.unwrap_or(true) {
                return None;
            }
            let range = check_range(tab.doc.buffer(), &tab.visible);
            if range.is_empty() || !tab.spell_needs_check(&range) {
                return None;
            }
            let file_ext = tab.path().and_then(|p| p.extension()).and_then(|e| e.to_str());
            let mut providers = providers_of(&entries, ProviderKind::Spelling, file_ext).peekable();
            providers.peek()?;
            let idle = tab.idle_for();
            if idle < IDLE {
                ctx.request_repaint_after(IDLE - idle);
                return None;
            }
            Some((tab, range, providers.map(|p| p.handle).collect::<Vec<_>>()))
        });
        let Some((tab, range, providers)) = candidate else { return };
        let (uid, revision, runtime_generation) = (tab.uid, tab.revision, runtime_generation);
        let doc_meta = super::ext_jobs::tab_document_meta(tab);
        let text = tab.doc.buffer().slice_string(range.clone());
        let ctx = ctx.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let spawned = std::thread::Builder::new().name("drin-ext-spell".into()).spawn(move || {
            let found = editor_core::words::words(&text);
            let mut seen = HashSet::new();
            let unique: Vec<&str> = found.iter().map(|(_, w)| *w).filter(|w| seen.insert(*w)).collect();
            let mut bad: HashMap<String, Vec<String>> = HashMap::new();
            let mut failed = false;
            for chunk in unique.chunks(BATCH).take(MAX_BATCHES) {
                let input = chunk.join("\n");
                for &handle in &providers {
                    if worker_cancel.load(Ordering::Acquire) {
                        return;
                    }
                    match runtime.call_provider_chunks_with_doc(
                        handle,
                        "",
                        input.len(),
                        [input.as_str()],
                        Some(&doc_meta),
                        Some(&worker_cancel),
                    ) {
                        Ok(ProviderAnswer::Spelling(list)) => {
                            for m in list {
                                bad.entry(m.word).or_insert(m.suggestions);
                            }
                        }
                        Ok(_) => {}
                        Err(_) => failed = true,
                    }
                }
            }
            let words: HashSet<&str> = bad.keys().map(String::as_str).collect();
            let ranges = editor_core::words::occurrences(&text, &words)
                .into_iter()
                .map(|r| range.start + r.start..range.start + r.end)
                .collect();
            let _ = send.send(Done {
                uid,
                revision,
                runtime_generation,
                range: range.clone(),
                ranges,
                suggestions: bad,
                failed,
            });
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.ext.spell.job = Some(SpellJob { uid, revision, receive, cancel }),
            Err(_) => self.ext.spell.retry_after = Some(Instant::now() + RETRY),
        }
    }

    /// Offers the provider's suggestions for the misspelled word at the caret in the completion popup.
    pub(super) fn spell_suggestions(&mut self) {
        self.sync_ext_lifecycle();
        let tab = self.tab();
        let Some((range, word, suggestions)) = tab.misspelling_at(tab.caret.end) else {
            self.toast("No misspelled word at the caret.");
            return;
        };
        if suggestions.is_empty() {
            self.toast(format!("No suggestions for “{word}”."));
            return;
        }
        let (uid, revision) = (tab.uid, tab.revision);
        let items = suggestions.into_iter().map(|s| (s, None)).collect::<Vec<(String, Option<String>)>>();
        let Some(runtime_generation) = self.ext.runtime_generation else { return };
        self.ext.completion.popup =
            Some(super::ext_complete::Popup::new(uid, revision, runtime_generation, range, tab.caret.clone(), items));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_ranges_cover_the_visible_text_with_a_margin_and_stay_bounded() {
        let buf = editor_core::Buffer::from_text(&"é".repeat(100_000));
        let r = check_range(&buf, &(40_000..40_100));
        assert!(r.start <= 40_000 - MARGIN + 1 && r.end >= 40_100 && r.len() <= MAX_TEXT);
        assert!(buf.is_char_boundary(r.start) && buf.is_char_boundary(r.end));
        let r = check_range(&buf, &(0..10));
        assert_eq!(r.start, 0);
        assert!(check_range(&editor_core::Buffer::from_text(""), &(0..0)).is_empty());
        let huge = check_range(&buf, &(0..1_000_000));
        assert!(huge.len() <= MAX_TEXT, "visible ranges past the end are clamped");
    }
}
