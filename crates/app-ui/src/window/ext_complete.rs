//! Completion: Ctrl+Space asks the completion providers for the file's type on a worker, never per keystroke, and
//! shows a small list. The answer is dropped if the document or caret moved meanwhile; choosing an item replaces the
//! word before the caret as one undo step.

use super::EditorWindow;
use crate::{ext, shared::Shared};
use egui::{Align2, Context, Key, Modifiers, RichText};
use extensions::{ProviderAnswer, ProviderEntry};
use plugin_host::abi::Completion;
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

/// The most completions shown (providers return at most 64 each).
const MAX_SHOWN: usize = 64;
/// Bytes of the current line (up to the caret) sent to providers.
const LINE_CONTEXT: usize = 1024;

pub(super) struct CompletionJob {
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    caret: usize,
    word: Range<usize>,
    receive: mpsc::Receiver<Result<Vec<Completion>, String>>,
    cancel: Arc<AtomicBool>,
}

pub(super) struct Popup {
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    caret: Range<usize>,
    word: Range<usize>,
    items: Candidates,
    selected: usize,
    just_opened: bool,
}

/// Preserve the original order and labels across typing and backspacing.
struct Candidates {
    all: Vec<Completion>,
    keys: Vec<String>,
    visible: Vec<usize>,
}

impl Candidates {
    fn new(all: Vec<Completion>) -> Self {
        let keys = all.iter().map(|item| item.label.to_lowercase()).collect();
        let visible = (0..all.len()).collect();
        Self { all, keys, visible }
    }

    fn refine(&mut self, prefix: &str) {
        self.visible.clear();
        self.visible.extend(self.keys.iter().enumerate().filter(|(_, key)| key.starts_with(prefix)).map(|(i, _)| i));
    }

    fn get(&self, index: usize) -> Option<&Completion> {
        self.visible.get(index).and_then(|&n| self.all.get(n))
    }
}

#[derive(Default)]
pub(super) struct CompletionState {
    job: Option<CompletionJob>,
    pub popup: Option<Popup>,
}

impl CompletionState {
    pub(super) fn clear(&mut self) {
        self.popup = None;
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Release);
        }
    }
}

impl Drop for CompletionState {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Popup {
    /// A popup replacing `word` in tab `uid` at `revision` with one of `items` (label, detail).
    pub(super) fn new(
        uid: u64,
        revision: u64,
        runtime_generation: (u64, u64),
        word: Range<usize>,
        caret: Range<usize>,
        items: Vec<(String, Option<String>)>,
    ) -> Self {
        let items: Vec<Completion> = items.into_iter().map(|(label, detail)| Completion { label, detail }).collect();
        Self {
            uid,
            revision,
            runtime_generation,
            caret,
            word,
            items: Candidates::new(items),
            selected: 0,
            just_opened: true,
        }
    }

    /// A popup over the active tab's current revision (tests and headless rendering).
    #[cfg(test)]
    pub(super) fn for_test(w: &EditorWindow, word: Range<usize>, items: Vec<(&str, Option<&str>)>) -> Self {
        let items = items.into_iter().map(|(l, d)| (l.to_owned(), d.map(str::to_owned))).collect();
        Self::new(w.tab().uid, w.tab().revision, ext::runtime_key(), word, w.tab().caret.clone(), items)
    }
}

/// The providers of `kind` that apply to files with extension `file_ext`.
pub(super) fn providers_of<'a>(
    entries: &'a [ProviderEntry],
    kind: extensions::manifest::ProviderKind,
    file_ext: Option<&'a str>,
) -> impl Iterator<Item = &'a ProviderEntry> {
    entries.iter().filter(move |p| p.kind == kind && p.applies_to(file_ext))
}

fn one_line(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().any(char::is_control) {
        std::borrow::Cow::Owned(s.replace(char::is_control, " "))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The word before `caret` and the line text up to it (bounded).
pub(super) fn context(buf: &editor_core::Buffer, caret: usize) -> (Range<usize>, String) {
    let caret = caret.min(buf.len());
    let line_start = buf.line_start(buf.line_of(caret));
    let mut from = line_start.max(caret.saturating_sub(LINE_CONTEXT));
    while from < caret && !buf.is_char_boundary(from) {
        from += 1;
    }
    let line = buf.slice_string(from..caret);
    let word_len = line.chars().rev().take_while(|c| is_word(*c)).map(char::len_utf8).sum::<usize>();
    (caret - word_len..caret, line)
}

impl EditorWindow {
    pub(super) fn start_completion(&mut self) {
        let Some((runtime, runtime_generation)) = ext::bound_runtime() else { return };
        if self.page_showing() || self.tab().native_doc.is_some() || self.ext.completion.job.is_some() {
            return;
        }
        let tab = self.tab();
        if tab.caret.start != tab.caret.end {
            self.toast("Completion works at the caret; collapse the selection first.");
            return;
        }
        let file_ext = tab.path().and_then(|p| p.extension()).and_then(|e| e.to_str());
        let providers: Vec<_> =
            providers_of(&runtime.providers(), extensions::manifest::ProviderKind::Completion, file_ext)
                .map(|p| p.handle)
                .collect();
        let (word, line) = context(tab.doc.buffer(), tab.caret.end);
        let prefix = line[line.len() - word.len()..].to_owned();
        if providers.is_empty() {
            let items = local_completions(tab, &prefix, &word, file_ext);
            if items.is_empty() {
                self.toast("No completion provider for this file type and no local completions found.");
            } else {
                self.ext.completion.popup = Some(Popup {
                    uid: tab.uid,
                    revision: tab.revision,
                    runtime_generation,
                    caret: tab.caret.clone(),
                    word,
                    items: Candidates::new(items),
                    selected: 0,
                    just_opened: true,
                });
            }
            return;
        }
        let doc_meta = super::ext_jobs::tab_document_meta(tab);
        let (uid, revision, caret, runtime_generation) = (tab.uid, tab.revision, tab.caret.end, runtime_generation);
        let ctx = self.open_jobs.context.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let spawned = std::thread::Builder::new().name("drin-ext-complete".into()).spawn(move || {
            let mut items: Vec<Completion> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut error = None;
            for handle in providers {
                if worker_cancel.load(Ordering::Acquire) {
                    return;
                }
                match runtime.call_provider_chunks_with_doc(
                    handle,
                    &prefix,
                    line.len(),
                    [line.as_str()],
                    Some(&doc_meta),
                    Some(&worker_cancel),
                ) {
                    Ok(ProviderAnswer::Completions(found)) => {
                        for item in found {
                            if items.len() == MAX_SHOWN {
                                break;
                            }
                            if seen.insert(item.label.clone()) {
                                items.push(item);
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(e) => error = error.or(Some(e)),
                }
            }
            let _ = send.send(match (items.is_empty(), error) {
                (true, Some(e)) => Err(e),
                _ => Ok(items),
            });
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        match spawned {
            Ok(_) => {
                self.ext.completion.job =
                    Some(CompletionJob { uid, revision, runtime_generation, caret, word, receive, cancel })
            }
            Err(e) => self.toast(format!("Could not start completion: {e}")),
        }
    }

    pub(super) fn poll_completion(&mut self) {
        if self.page_showing() || self.tab().native_doc.is_some() {
            self.ext.completion.clear();
            return;
        }
        let state = &mut self.ext.completion;
        if let Some(job) = &state.job {
            match job.receive.try_recv() {
                Ok(result) => {
                    let Some(job) = state.job.take() else { return };
                    let tab = self.tabs.get(self.active);
                    let current = tab.is_some_and(|t| {
                        t.uid == job.uid
                            && t.revision == job.revision
                            && t.native_doc.is_none()
                            && t.caret == (job.caret..job.caret)
                    }) && ext::is_current(job.runtime_generation);
                    match (current, result) {
                        (false, _) => {}
                        (true, Err(e)) => self.toast(e),
                        (true, Ok(items)) if items.is_empty() => self.toast("No completions"),
                        (true, Ok(items)) => {
                            self.ext.completion.popup = Some(Popup {
                                uid: job.uid,
                                revision: job.revision,
                                runtime_generation: job.runtime_generation,
                                caret: job.caret..job.caret,
                                word: job.word,
                                items: Candidates::new(items),
                                selected: 0,
                                just_opened: true,
                            });
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => state.job = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        // Live-filter the open popup when typing/backspacing inside the same word; close on unrelated moves.
        if let Some(p) = self.ext.completion.popup.as_mut() {
            let runtime_ok = ext::is_current(p.runtime_generation);
            let mut keep = false;
            if runtime_ok {
                if let Some(tab) = self.tabs.get(self.active).filter(|t| t.uid == p.uid && t.native_doc.is_none()) {
                    if tab.revision == p.revision {
                        keep = tab.caret == p.caret;
                    } else if tab.caret.start == tab.caret.end && tab.caret.end >= p.word.start {
                        let (cur_word, line) = context(tab.doc.buffer(), tab.caret.end);
                        if cur_word.start == p.word.start {
                            let new_prefix = line[line.len() - cur_word.len()..].to_lowercase();
                            p.caret = tab.caret.clone();
                            p.word = cur_word;
                            p.revision = tab.revision;
                            p.items.refine(&new_prefix);
                            p.selected = p.selected.min(p.items.visible.len().saturating_sub(1));
                            keep = !p.items.visible.is_empty();
                        }
                    }
                }
            }
            if !keep {
                self.ext.completion.popup = None;
            }
        }
    }

    /// Replaces the word with item `index` of the open popup as one undo step.
    pub(super) fn accept_completion(&mut self, index: usize, sh: &Shared) {
        let Some(popup) = self.ext.completion.popup.take() else { return };
        let Some(item) = popup.items.get(index) else { return };
        let i = self.active;
        if self.page_showing()
            || !self.tabs.get(i).is_some_and(|t| {
                t.uid == popup.uid && t.revision == popup.revision && t.caret == popup.caret && t.native_doc.is_none()
            })
        {
            return;
        }
        if !ext::is_current(popup.runtime_generation) {
            self.toast("The completion was discarded because the extension runtime changed.");
            return;
        }
        let end = popup.word.start + item.label.len();
        let limit = self.open_limit(sh);
        self.tabs[i].set_edit_budget(limit);
        if self.tabs[i].apply_extension_edit(popup.word.clone(), &item.label) {
            self.tabs[i].pending_select = Some(end..end);
        } else {
            self.toast("The completion does not fit the document memory budget.");
        }
    }

    /// While the popup is open it owns Up/Down/Enter/Tab/Escape (consumed before the editor sees them).
    pub(super) fn completion_keys(&mut self, ctx: &Context, sh: &Shared) {
        if self.page_showing() {
            self.ext.completion.clear();
            return;
        }
        let Some(popup) = &mut self.ext.completion.popup else { return };
        let last = popup.items.visible.len().saturating_sub(1);
        let (down, up, accept, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::Enter) | i.consume_key(Modifiers::NONE, Key::Tab),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if down {
            popup.selected = (popup.selected + 1).min(last);
        }
        if up {
            popup.selected = popup.selected.saturating_sub(1);
        }
        let selected = popup.selected;
        if accept {
            self.accept_completion(selected, sh);
            self.focus_editor(ctx);
        } else if esc {
            self.ext.completion.popup = None;
            self.focus_editor(ctx);
        }
    }

    pub(super) fn show_completion(&mut self, ctx: &Context, sh: &Shared) {
        if self.page_showing() {
            return;
        }
        let Some(popup) = &self.ext.completion.popup else { return };
        let mut chosen = None;
        let content = ctx.content_rect();
        let popup_w = 300.0;
        let popup_h = (popup.items.visible.len() as f32 * 24.0).min(220.0) + 36.0;
        let window = egui::Window::new("completion")
            .title_bar(false)
            .resizable(false)
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(0)));
        let window = match popup_position(self.tab().caret_rect, content, popup_w, popup_h) {
            Some(pos) => window.fixed_pos(pos),
            None => {
                let fallback_x = 300.0f32.min((content.width() - popup_w - 8.0).max(8.0));
                window.anchor(Align2::LEFT_BOTTOM, [fallback_x, -48.0])
            }
        };
        let was_just_opened = popup.just_opened;
        let inner = window.show(ctx, |ui| {
            let p = crate::theme::palette(ui);
            ui.set_width(300.0);
            egui::Frame::new().inner_margin(egui::Margin::symmetric(4, 4)).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for (i, &idx) in popup.items.visible.iter().enumerate() {
                        let item = &popup.items.all[idx];
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
                        let on = i == popup.selected;
                        if on {
                            ui.painter().rect_filled(rect, 3.0, p.row_active());
                            let edge = egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height()));
                            ui.painter().rect_filled(edge, 0.0, p.accent);
                            resp.scroll_to_me(None);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 3.0, p.row);
                        }
                        let detail = item.detail.as_deref().map(one_line).filter(|s| !s.is_empty());
                        let split = if detail.is_some() { rect.right() - 104.0 } else { rect.right() - 8.0 };
                        let label_rect = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 10.0, rect.top()),
                            egui::pos2(split.max(rect.left() + 10.0), rect.bottom()),
                        );
                        ui.painter_at(label_rect).text(
                            egui::pos2(label_rect.left(), rect.center().y),
                            Align2::LEFT_CENTER,
                            one_line(&item.label),
                            egui::FontId::monospace(12.5),
                            if on { p.fg } else { p.dim },
                        );
                        if let Some(detail) = detail {
                            let detail_rect = egui::Rect::from_min_max(
                                egui::pos2((split + 4.0).min(rect.right()), rect.top()),
                                egui::pos2(rect.right() - 8.0, rect.bottom()),
                            );
                            ui.painter_at(detail_rect).text(
                                egui::pos2(detail_rect.right(), rect.center().y),
                                Align2::RIGHT_CENTER,
                                detail,
                                egui::FontId::proportional(11.0),
                                p.faint,
                            );
                        }
                        if resp.clicked() {
                            chosen = Some(i);
                        }
                    }
                });
            });
            ui.separator();
            egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Tab / Enter accept · Esc close").small().color(p.faint));
            });
        });
        let clicked_outside = !was_just_opened
            && inner.as_ref().is_some_and(|r| {
                ctx.input(|i| {
                    i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.response.rect.contains(p))
                })
            });
        if let Some(p) = &mut self.ext.completion.popup {
            p.just_opened = false;
        }
        if let Some(i) = chosen {
            self.accept_completion(i, sh);
            self.focus_editor(ctx);
        } else if clicked_outside {
            self.ext.completion.popup = None;
        }
    }
}

/// Bounded ±16 KiB local-word and snippet completion fallback when no extension completion provider applies.
pub(super) fn local_completions(
    tab: &crate::tab::Tab,
    prefix: &str,
    word_range: &Range<usize>,
    file_ext: Option<&str>,
) -> Vec<Completion> {
    const WINDOW: usize = 16 * 1024;
    let needle = prefix.to_lowercase();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    if let Some(rt) = ext::runtime() {
        for snip in rt.snippets().iter() {
            if snip.applies_to(file_ext)
                && (needle.is_empty() || snip.prefix.to_lowercase().starts_with(&needle))
                && seen.insert(snip.prefix.clone())
            {
                out.push(Completion { label: snip.prefix.clone(), detail: Some("snippet".into()) });
                if out.len() >= MAX_SHOWN {
                    return out;
                }
            }
        }
    }
    let buf = tab.doc.buffer();
    let len = buf.len();
    let start = buf.clamp_range(word_range.start.saturating_sub(WINDOW)..word_range.start).start;
    let end = buf.clamp_range(word_range.end..word_range.end.saturating_add(WINDOW).min(len)).end;
    let slice = buf.slice_string(start..end);
    let mut words: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for tok in slice.split(|c: char| !is_word(c)) {
        if tok.len() >= 2
            && tok.len() <= 64
            && tok != prefix
            && (needle.is_empty() || tok.to_lowercase().starts_with(&needle))
        {
            words.insert(tok.to_owned());
        }
    }
    for w in words {
        if seen.insert(w.clone()) {
            out.push(Completion { label: w, detail: Some("word".into()) });
            if out.len() >= MAX_SHOWN {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refinement_restores_original_items_after_unicode_backspace() {
        let mut items = Candidates::new(vec![
            Completion { label: "other".into(), detail: None },
            Completion { label: "Äpfel".into(), detail: Some("fruit".into()) },
            Completion { label: "Äste".into(), detail: None },
        ]);
        let label = items.all[1].label.as_ptr();
        items.refine("äp");
        assert_eq!(items.visible, [1]);
        assert_eq!(items.get(0).and_then(|c| c.detail.as_deref()), Some("fruit"));
        items.refine("ä");
        assert_eq!(items.visible, [1, 2]);
        items.refine("");
        assert_eq!(items.visible, [0, 1, 2]);
        assert_eq!(items.get(1).map(|c| c.label.as_ptr()), Some(label));
    }

    #[test]
    fn context_finds_the_word_before_the_caret_and_the_line_so_far() {
        let buf = editor_core::Buffer::from_text("fn a() {\n    let héllo_wo = 1;\n}");
        let caret = buf.len_lines().min(2);
        let _ = caret;
        let at = "fn a() {\n    let héllo_wo".len();
        let (word, line) = context(&buf, at);
        assert_eq!(&buf.slice_string(word.clone()), "héllo_wo");
        assert_eq!(line, "    let héllo_wo");
        let (word, line) = context(&buf, 0);
        assert!(word.is_empty() && line.is_empty());
        let (word, _) = context(&buf, 1_000_000);
        assert!(word.end <= buf.len(), "an out-of-range caret is clamped");
    }

    #[test]
    fn local_completions_collects_nearby_words_without_extension_provider() {
        let mut tab = crate::tab::Tab::untitled(1);
        tab.replace_text("fn alpha_beta() {}\nfn alpha_gamma() {}\nalpha_");
        let len = tab.doc.buffer().len();
        let word = (len - "alpha_".len())..len;
        let items = local_completions(&tab, "alpha_", &word, Some("rs"));
        let labels: Vec<&str> = items.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["alpha_beta", "alpha_gamma"]);
    }
}

/// Just below the caret (or above if it would clip the bottom edge), clamped horizontally within `content`.
/// `None` when the editor did not report a caret rect (the popup then uses a clamped fallback corner).
fn popup_position(caret: Option<egui::Rect>, content: egui::Rect, popup_w: f32, popup_h: f32) -> Option<egui::Pos2> {
    caret.map(|r| {
        let x = r.left().clamp(content.left(), (content.right() - popup_w).max(content.left()));
        let below = r.bottom() + 4.0;
        let y = if below + popup_h > content.bottom() { (r.top() - popup_h - 4.0).max(content.top()) } else { below };
        egui::pos2(x, y)
    })
}

#[cfg(test)]
mod position_tests {
    use super::*;

    #[test]
    fn the_popup_opens_just_below_the_caret_when_the_editor_reports_one() {
        let content = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0));
        let caret = egui::Rect::from_min_max(egui::pos2(120.0, 200.0), egui::pos2(122.0, 218.0));
        assert_eq!(popup_position(Some(caret), content, 300.0, 160.0), Some(egui::pos2(120.0, 222.0)));
        assert_eq!(popup_position(None, content, 300.0, 160.0), None);
        // Near bottom edge flips above the caret.
        let low_caret = egui::Rect::from_min_max(egui::pos2(120.0, 520.0), egui::pos2(122.0, 538.0));
        assert_eq!(popup_position(Some(low_caret), content, 300.0, 160.0), Some(egui::pos2(120.0, 356.0)));
        // Near right edge clamps horizontally inside content.
        let right_caret = egui::Rect::from_min_max(egui::pos2(720.0, 200.0), egui::pos2(722.0, 218.0));
        assert_eq!(popup_position(Some(right_caret), content, 300.0, 160.0), Some(egui::pos2(500.0, 222.0)));
    }
}
