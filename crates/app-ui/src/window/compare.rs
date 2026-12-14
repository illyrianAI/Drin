//! Compare commands: a side-by-side window (the compared documents are untouched); "Open as Unified Diff" puts the
//! same comparison in a new, clean untitled tab.

use super::compare_view::{self, CompareView, Request, Source};
use super::EditorWindow;
use crate::tab::Tab;
use editor_core::{diff, Buffer, Document};

use std::{
    io::BufRead,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

const INLINE_BYTES: usize = 4096;

struct TabStamp {
    uid: u64,
    revision: u64,
    path: Option<PathBuf>,
    disk: Option<app_io::FileStamp>,
}

impl TabStamp {
    fn capture(tab: &Tab) -> Self {
        Self { uid: tab.uid, revision: tab.revision, path: tab.path().map(ToOwned::to_owned), disk: tab.stamp }
    }

    fn matches(&self, tab: &Tab) -> bool {
        self.uid == tab.uid
            && self.revision == tab.revision
            && self.path.as_deref() == tab.path()
            && self.disk == tab.stamp
    }
}

// Native documents keep an empty backing rope. Snapshot the model before dispatch
// and flatten it only on the worker, regardless of which side it occupies.
enum Input {
    Text(Buffer),
    Native(Box<doc_codecs::NativeDocument>),
}

impl Input {
    fn snapshot(tab: &Tab) -> Result<Self, String> {
        if let Some(native) = &tab.native_doc {
            if native.doc.memory_bytes() > diff::MAX_DIFF_BYTES {
                return Err(format!("Cannot compare: {}", diff::DiffError::Budget));
            }
            Ok(Self::Native(Box::new(native.doc.clone())))
        } else {
            Ok(Self::Text(tab.doc.buffer().clone()))
        }
    }

    fn into_buffer(self, cancelled: &AtomicBool) -> Result<Buffer, String> {
        match self {
            Self::Text(buf) => Ok(buf),
            Self::Native(doc) => {
                Ok(Buffer::from_text_normalizing(&doc.to_markdown_limited(diff::MAX_DIFF_BYTES, cancelled)?))
            }
        }
    }
}

fn read_comparison(path: &Path, cancelled: &AtomicBool) -> Result<Buffer, String> {
    if let Some(codec) = doc_codecs::enabled_for_path(path) {
        let (bytes, _) = app_io::files::read_limited(path, diff::MAX_DIFF_BYTES as u64)
            .map_err(|e| format!("Cannot read the file on disk: {e}"))?;
        check_cancel(cancelled)?;
        let available = diff::MAX_DIFF_BYTES.saturating_sub(bytes.capacity());
        let disk = doc_codecs::decode_native_limited(codec.id, &bytes, available)
            .map_err(|e| format!("Cannot decode disk document: {e}"))?;
        drop(bytes);
        check_cancel(cancelled)?;
        return Ok(Buffer::from_text_normalizing(&disk.to_markdown_limited(diff::MAX_DIFF_BYTES, cancelled)?));
    }
    if doc_codecs::known_binary_extension(path).is_some() {
        return Err("Cannot compare binary document: enable its built-in codec first.".into());
    }
    let (disk, _) = app_io::files::read_with(path, diff::MAX_DIFF_BYTES as u64, |r, _| {
        let mut reader = std::io::BufReader::new(r);
        let head = reader.fill_buf()?;
        if workspace::ignore::looks_binary(head) || head.starts_with(b"PK\x03\x04") || head.starts_with(b"%PDF-") {
            return Err(std::io::Error::other("unsupported binary document"));
        }
        Document::from_reader_limited(&mut reader, None, diff::MAX_DIFF_BYTES)
    })
    .map_err(|e| format!("Cannot read file to compare: {e}"))?;
    Ok(disk.buffer().clone())
}

enum Comparison {
    View(Box<CompareView>),
    Report(String),
}

pub(super) struct CompareJob {
    active: TabStamp,
    other: Option<TabStamp>,
    result: mpsc::Receiver<Result<Comparison, String>>,
    cancelled: Arc<AtomicBool>,
    needs_poll: bool,
}

impl Drop for CompareJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn check_cancel(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("Comparison cancelled".into());
    }
    Ok(())
}

const CONTEXT: usize = 3;

fn build(label: &str, old: &Buffer, new: &Buffer) -> Result<Comparison, String> {
    let view = CompareView::build(label, old, new).map_err(|e| format!("Cannot compare: {e}"))?;
    if view.changes == 0 {
        Err(format!("No differences: {label}"))
    } else {
        Ok(Comparison::View(Box::new(view)))
    }
}

impl EditorWindow {
    /// The active tab as it is now against the file on disk.
    pub(super) fn compare_with_disk(&mut self) {
        let Some(path) = self.tab().path().map(ToOwned::to_owned) else {
            return self.toast("Save the file first: there is no file on disk to compare with");
        };
        if self.tab().codec.is_some() && doc_codecs::enabled_for_path(&path).is_none() {
            return self.toast("Cannot compare binary document: enable its built-in codec first.");
        }
        let label = format!("{} (disk → editor)", self.tab().title());
        self.compare_file(path, label, true);
    }

    fn compare_file(&mut self, path: PathBuf, label: String, disk_first: bool) {
        if self.compare_job.is_some() {
            return self.toast("Comparison already running");
        }
        let live = match Input::snapshot(self.tab()) {
            Ok(live) => live,
            Err(e) => return self.toast(e),
        };
        self.start_compare(None, move |cancelled| {
            let disk = read_comparison(&path, cancelled)?;
            check_cancel(cancelled)?;
            let live = live.into_buffer(cancelled)?;
            check_cancel(cancelled)?;
            if disk_first {
                build(&label, &disk, &live)
            } else {
                build(&label, &live, &disk)
            }
        });
    }

    /// The active tab against the next tab.
    pub(super) fn compare_with_next_tab(&mut self) {
        if self.tabs.len() < 2 {
            return self.toast("Open a second tab to compare with");
        }
        let next = (self.active + 1) % self.tabs.len();
        self.compare_with_tab(next);
    }

    /// The active tab against an arbitrary file on disk.
    pub(super) fn compare_with_path(&mut self, path: &std::path::Path) {
        let other_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let label = format!("{} → {other_name}", self.tab().title());
        self.compare_file(path.to_owned(), label, false);
    }

    /// The active tab against tab `other`.
    pub(super) fn compare_with_tab(&mut self, other: usize) {
        if other >= self.tabs.len() || other == self.active {
            return self.toast("Open a second tab to compare with");
        }
        if self.compare_job.is_some() {
            return self.toast("Comparison already running");
        }
        let label = format!("{} → {}", self.tab().title(), self.tabs[other].title());
        let inputs = Input::snapshot(self.tab()).and_then(|a| Input::snapshot(&self.tabs[other]).map(|b| (a, b)));
        let (a, b) = match inputs {
            Ok(inputs) => inputs,
            Err(e) => return self.toast(e),
        };
        if let (Input::Text(a), Input::Text(b)) = (&a, &b) {
            if a.len().saturating_add(b.len()) <= INLINE_BYTES {
                self.finish_compare(build(&label, a, b), 0);
                return;
            }
        }
        self.start_compare(Some(TabStamp::capture(&self.tabs[other])), move |cancelled| {
            let a = a.into_buffer(cancelled)?;
            check_cancel(cancelled)?;
            let b = b.into_buffer(cancelled)?;
            check_cancel(cancelled)?;
            build(&label, &a, &b)
        });
    }

    /// Shows `text` in a new, clean untitled tab: a report, not work to lose, so closing it never asks.
    pub(super) fn open_report(&mut self, text: &str, other_document_bytes: usize) -> bool {
        if self.tabs.len() >= super::files::MAX_LOADED_TABS {
            self.toast("Close a tab before opening a comparison");
            return false;
        }
        if text.len() > self.open_limit_with(other_document_bytes) {
            self.toast("Document memory budget reached; close some files before opening more.");
            return false;
        }
        let n = self.take_untitled();
        let mut tab = Tab::untitled(n);
        tab.replace_text(text);
        tab.doc.mark_saved();
        tab.doc.clear_history();
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        true
    }

    fn finish_compare(&mut self, result: Result<Comparison, String>, other_document_bytes: usize) {
        match result {
            Ok(Comparison::View(view)) => self.compare = Some(*view),
            Ok(Comparison::Report(text)) => {
                if self.open_report(&text, other_document_bytes) {
                    self.compare = None;
                }
            }
            Err(message) => self.toast(message),
        }
    }

    fn start_compare(
        &mut self,
        other: Option<TabStamp>,
        run: impl FnOnce(&AtomicBool) -> Result<Comparison, String> + Send + 'static,
    ) {
        debug_assert!(self.compare_job.is_none());
        let (send, result) = mpsc::sync_channel(1);
        let ctx = self.open_jobs.context.clone();
        let needs_poll = ctx.is_none();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        match std::thread::Builder::new().name("drin-compare".into()).spawn(move || {
            let _ = send.send(check_cancel(&cancel).and_then(|()| run(&cancel)));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        }) {
            Ok(_) => {
                self.compare_job =
                    Some(CompareJob { active: TabStamp::capture(self.tab()), other, result, cancelled, needs_poll })
            }
            Err(e) => self.toast(format!("Cannot start comparison: {e}")),
        }
    }

    fn poll_compare(&mut self, other_document_bytes: usize) {
        let Some(job) = &self.compare_job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Comparison stopped".to_owned()),
        };
        // A unified report belongs to the displayed immutable comparison.
        // Only initial comparisons depend on live document revisions.
        let valid = !job.cancelled.load(Ordering::Relaxed)
            && match &result {
                Ok(Comparison::Report(_)) => self.compare.is_some(),
                Err(_) => true,
                Ok(Comparison::View(_)) => {
                    job.active.matches(self.tab())
                        && job.other.as_ref().is_none_or(|other| self.tabs.iter().any(|t| other.matches(t)))
                }
            };
        self.compare_job = None;
        if valid {
            self.finish_compare(result, other_document_bytes);
        } else {
            self.toast("Comparison cancelled");
        }
    }

    /// The open comparison as a unified diff in a new tab (the side-by-side window closes).
    pub(super) fn open_unified_compare(&mut self, other_document_bytes: usize) {
        if self.compare_job.is_some() {
            return self.toast("Comparison already running");
        }
        let Some(view) = &self.compare else { return };
        let label = view.label.clone();
        let (old, new) = match &view.source {
            Source::Buffers { old, new } => (old.clone(), new.clone()),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Source::GitPatch(patch) => {
                self.finish_compare(Ok(Comparison::Report(format!("# {label}\n{patch}"))), other_document_bytes);
                return;
            }
        };
        let large = old.len().saturating_add(new.len()) > INLINE_BYTES;
        let generate = move || {
            let report = diff::unified(&old, &new, CONTEXT);
            memtrim::after_work(256 * 1024);
            report
                .map(|text| Comparison::Report(format!("# {label}\n{text}")))
                .map_err(|e| format!("Cannot compare: {e}"))
        };
        if large {
            self.start_compare(None, move |_| generate());
        } else {
            self.finish_compare(generate(), other_document_bytes);
        }
    }

    pub(super) fn show_compare(&mut self, ctx: &egui::Context, allow_escape: bool, other_document_bytes: usize) {
        if let Some(job) = &mut self.compare_job {
            if allow_escape && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                // Keep our single slot until the worker exits, even after cancellation.
                job.cancelled.store(true, Ordering::Relaxed);
            }
            if job.needs_poll {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            self.poll_compare(other_document_bytes);
        }
        let Some(view) = &mut self.compare else { return };
        match compare_view::show_with_escape(ctx, view, allow_escape) {
            Request::Close => {
                if let Some(job) = &self.compare_job {
                    job.cancelled.store(true, Ordering::Relaxed);
                }
                self.compare = None;
                memtrim::after_work(256 * 1024);
            }
            Request::Unified => self.open_unified_compare(other_document_bytes),
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Request::ApplyGitSelection(_) => {}
            Request::None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_shell::WindowSpec;

    fn window() -> EditorWindow {
        EditorWindow::new(1, true, WindowSpec::new("t", "a", [800.0, 600.0]))
    }

    fn wait_for_compare(w: &mut EditorWindow) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while w.compare_job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            w.poll_compare(0);
        }
    }

    #[test]
    fn edits_to_either_tab_discard_an_inflight_comparison() {
        let _serial = perfkit::serial();
        for modified in [0, 1] {
            let mut w = window();
            w.tabs.push(Tab::untitled(2));
            w.tabs[1].replace_text(&"x".repeat(5000));
            w.compare_with_next_tab();
            assert!(w.compare_job.is_some());
            w.tabs[modified].replace_text("new");
            wait_for_compare(&mut w);
            assert!(w.compare.is_none());
            assert!(w.debug_status().contains("cancelled"));
        }
    }

    #[test]
    fn native_tab_text_and_disk_stamp_are_part_of_a_comparison() {
        let _serial = perfkit::serial();
        let mut w = window();
        let native = doc_codecs::decode_native("rtf", br"{\rtf1 Hello}").unwrap();
        w.tabs.push(Tab::untitled(2));
        w.tabs[1].native_doc = Some(crate::doc_view::NativeDocState::new(native));
        w.compare_with_next_tab();
        wait_for_compare(&mut w);
        assert!(w.compare.take().unwrap().rows.iter().any(|r| r.new.contains("Hello")));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved");
        std::fs::write(&path, "saved").unwrap();
        w.compare_with_next_tab();
        w.tabs[1].stamp = Some(app_io::FileStamp::of(&path).unwrap());
        wait_for_compare(&mut w);
        assert!(w.compare.is_none());
        assert!(w.debug_status().contains("cancelled"));
    }

    #[test]
    fn arbitrary_binary_files_are_not_compared_as_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.zip");
        std::fs::write(&path, b"PK\x03\x04data").unwrap();
        assert!(read_comparison(&path, &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn unified_report_keeps_the_comparison_until_it_is_ready() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.tabs.push(Tab::untitled(2));
        let text = "same\n".repeat(1024);
        w.tabs[0].replace_text(&format!("{text}before\n"));
        w.tabs[1].replace_text(&format!("{text}after\n"));
        w.compare_with_tab(1);
        wait_for_compare(&mut w);
        w.open_unified_compare(0);
        assert!(w.compare.is_some() && w.compare_job.is_some());
        w.active = 1;
        wait_for_compare(&mut w);
        assert!(w.compare.is_none());
        assert!(w.tab().text().contains("-before\n+after\n"));
    }

    #[test]
    fn comparing_with_disk_shows_the_unsaved_changes_in_a_new_clean_tab() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let mut w = window();
        w.tabs[0] = Tab::open(&path, 1).unwrap();
        w.tab_mut().replace_text("one\n2\nthree\n");
        w.compare_with_disk();
        wait_for_compare(&mut w);
        assert_eq!(w.tabs.len(), 1, "the side-by-side window opens first, not a tab");
        let view = w.compare.as_ref().unwrap();
        assert_eq!(view.changes, 1);
        assert!(view.rows.iter().any(|r| r.old == "two" && r.new == "2"));
        w.open_unified_compare(0);
        assert!(w.compare.is_none());
        assert_eq!(w.tabs.len(), 2);
        let report = w.tab().text().into_owned();
        assert!(report.contains("-two\n+2\n"), "{report}");
        assert!(report.starts_with("# a.txt (disk → editor)\n@@"));
        assert!(!w.tab().is_dirty(), "the report does not block quitting");
        assert_eq!(w.tabs[0].text(), "one\n2\nthree\n", "the compared tab is untouched");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\nthree\n", "and so is the file");
    }

    #[test]
    fn nothing_to_compare_is_a_message_not_a_tab() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.compare_with_disk();
        wait_for_compare(&mut w);
        assert!(w.debug_status().contains("Save the file first"));
        w.compare_with_next_tab();
        assert!(w.debug_status().contains("second tab"));
        assert_eq!(w.tabs.len(), 1);
        w.tabs.push(Tab::untitled(2));
        w.compare_with_next_tab();
        assert!(w.debug_status().contains("No differences"));
        assert_eq!(w.tabs.len(), 2);
        assert!(w.compare.is_none());
    }

    #[test]
    fn comparing_two_tabs_and_a_vanished_file_and_hopelessly_different_texts_never_panic() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.tab_mut().replace_text("a\nb\n");
        w.tabs.push(Tab::untitled(2));
        w.tabs[1].replace_text("a\nc\n");
        w.compare_with_next_tab();
        w.open_unified_compare(0);
        assert!(w.tab().text().contains("-b\n+c\n"));
        let big_a: String = (0..30_000).map(|i| format!("a{i}\n")).collect();
        let big_b: String = (0..30_000).map(|i| format!("b{i}\n")).collect();
        w.tabs[0].replace_text(&big_a);
        w.tabs[1].replace_text(&big_b);
        w.active = 0;
        w.compare_with_next_tab();
        wait_for_compare(&mut w);
        assert!(w.debug_status().contains("differ too much"), "{}", w.debug_status());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.txt");
        std::fs::write(&path, "x").unwrap();
        w.tabs[0] = Tab::open(&path, 1).unwrap();
        std::fs::remove_file(&path).unwrap();
        w.active = 0;
        w.compare_with_disk();
        wait_for_compare(&mut w);
        assert!(w.debug_status().contains("Cannot read"));
    }

    #[test]
    fn open_unified_compare_respects_document_budget() {
        let _serial = perfkit::serial();
        let mut w = window();
        w.tab_mut().replace_text("a\nb\n");
        w.tabs.push(Tab::untitled(2));
        w.tabs[1].replace_text("a\nc\n");
        w.compare_with_next_tab();
        let before = w.tabs.len();
        w.open_unified_compare(super::super::files::DOCUMENT_BUDGET);
        assert_eq!(w.tabs.len(), before);
        assert!(w.compare.is_some());
        assert!(w.debug_status().contains("budget"));
    }
}
