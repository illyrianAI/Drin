//! Validation for sandboxed (extension) formats. Their code never runs on the UI thread: each check runs on a
//! worker, after typing pauses, and its result is kept only if the text and the format are still the same.

use super::{
    preview_cache::{materialize, CheckState, PreviewLease, DEBOUNCE, RETRY},
    Tab,
};
use formats::{registry::FormatHandle, Diagnostic};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

pub(super) struct CheckJob {
    revision: u64,
    format: FormatHandle,
    receive: mpsc::Receiver<Option<Diagnostic>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for CheckJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Tab {
    /// Keeps the diagnostic of a sandboxed format current. Without a context (headless tests) nothing runs.
    /// Returns how long until another look is due; a finished check also requests a repaint itself.
    pub(super) fn refresh_sandboxed_check(&mut self, ctx: Option<&egui::Context>) -> Option<Duration> {
        if self
            .check_job
            .as_ref()
            .is_some_and(|job| job.revision != self.revision || !Arc::ptr_eq(&job.format, &self.format))
        {
            self.cancel_sandboxed_check();
        }
        if let Some(job) = &self.check_job {
            match job.receive.try_recv() {
                Ok(error) => {
                    self.check_job = None;
                    self.check = Some(CheckState { revision: self.revision, checked: true, error });
                }
                Err(mpsc::TryRecvError::Disconnected) => self.check_job = None,
                Err(mpsc::TryRecvError::Empty) => return None,
            }
        }
        if self.check.as_ref().is_some_and(|c| c.revision == self.revision) {
            return None;
        }
        let ctx = ctx?;
        let idle = self.last_edit.elapsed();
        if idle < DEBOUNCE {
            return Some(DEBOUNCE - idle);
        }
        if self.doc.buffer().len() > self.format.limits().max_preview_bytes {
            self.check = Some(CheckState { revision: self.revision, checked: false, error: None });
            return None;
        }
        let Some(lease) = PreviewLease::acquire() else { return Some(RETRY) };
        let buffer = self.doc.buffer().clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let format = self.format.clone();
        let worker_format = format.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new().name("drin-ext-check".into()).spawn(move || {
            let Some((text, _)) = materialize(&buffer, None, &stop) else { return };
            drop(buffer);
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let error = worker_format.validate(&text).err();
            drop(text);
            // Only one diagnostic per tab can be pending. A background tab may never
            // poll its receiver, so it must not hold the global parser slot.
            drop(lease);
            if send.send(error).is_ok() {
                ctx.request_repaint();
            }
        });
        match spawned {
            Ok(_) => self.check_job = Some(CheckJob { revision: self.revision, format, receive, cancelled }),
            Err(e) => {
                let error = Some(Diagnostic::new(format!("Could not start validation: {e}")));
                self.check = Some(CheckState { revision: self.revision, checked: false, error });
            }
        }
        None
    }

    pub(crate) fn cancel_sandboxed_check(&mut self) {
        self.check_job = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use formats::{Format, FormatResult, Preview};

    /// A sandboxed format that fails validation for text containing `!`, and records the thread it ran on.
    struct Fake(std::sync::Mutex<Vec<String>>, std::sync::atomic::AtomicBool);
    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self(std::sync::Mutex::new(Vec::new()), std::sync::atomic::AtomicBool::new(true)))
        }
        fn record(&self) {
            self.0.lock().unwrap().push(std::thread::current().name().unwrap_or("").to_owned());
        }
    }
    impl Format for Fake {
        fn id(&self) -> &str {
            "fake-ext"
        }
        fn name(&self) -> &str {
            "Fake"
        }
        fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
            std::borrow::Cow::Borrowed(&[])
        }
        fn is_sandboxed(&self) -> bool {
            true
        }
        fn is_available(&self) -> bool {
            self.1.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn format(&self, text: &str) -> FormatResult<String> {
            Ok(text.into())
        }
        fn preview(&self, _: &str) -> FormatResult<Preview> {
            self.record();
            Ok(Preview::None)
        }
        fn validate(&self, text: &str) -> FormatResult<()> {
            self.record();
            if text.contains('!') {
                Err(Diagnostic::at("bang", 1, 1))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn sandboxed_validation_runs_on_a_worker_and_drops_stale_results() {
        let _serial = perfkit::serial();
        let fake = Fake::new();
        let mut t = Tab::untitled(1);
        t.format = fake.clone();
        t.replace_text("hello!");
        t.last_edit = std::time::Instant::now() - DEBOUNCE;
        assert!(t.refresh_diagnostic(false).is_none(), "without a context nothing runs");
        assert!(t.check_job.is_none() && t.diagnostic().is_none());
        let ctx = egui::Context::default();
        t.refresh_diagnostic_in(false, Some(&ctx));
        assert!(t.check_job.is_some(), "validation went to a worker");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while t.diagnostic().is_none() && std::time::Instant::now() < deadline {
            t.refresh_diagnostic_in(false, Some(&ctx));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(t.diagnostic().map(|d| d.message.as_str()), Some("bang"));
        assert_eq!(fake.0.lock().unwrap().as_slice(), ["drin-ext-check"]);
        // A result for an older revision is discarded.
        t.last_edit = std::time::Instant::now() - DEBOUNCE;
        t.check = None;
        t.refresh_diagnostic_in(false, Some(&ctx));
        t.replace_text("fine");
        std::thread::sleep(Duration::from_millis(50));
        t.refresh_diagnostic_in(false, Some(&ctx));
        assert!(t.diagnostic().is_none(), "the stale `bang` never shows for the new text");
        // With the preview visible, the preview renderer (also background) owns validation.
        assert!(t.refresh_diagnostic_in(true, Some(&ctx)).is_none());
    }

    #[test]
    fn unread_diagnostic_does_not_block_another_tabs_preview() {
        let _serial = perfkit::serial();
        let ctx = egui::Context::default();
        let mut hidden = Tab::untitled(1);
        hidden.format = Fake::new();
        hidden.replace_text("!");
        hidden.last_edit = std::time::Instant::now() - DEBOUNCE;
        hidden.refresh_diagnostic_in(false, Some(&ctx));
        assert!(hidden.check_job.is_some());

        let mut active = Tab::untitled(2);
        active.format = Fake::new();
        active.last_edit = std::time::Instant::now() - DEBOUNCE;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !active.preview_is_current() && std::time::Instant::now() < deadline {
            let _ = active.preview_background(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(active.preview_is_current());
        hidden.refresh_diagnostic_in(false, Some(&ctx));
        assert_eq!(hidden.diagnostic().unwrap().message, "bang");
    }

    #[test]
    fn small_sandboxed_previews_build_in_the_background_and_revoked_formats_fall_back() {
        let _serial = perfkit::serial();
        let fake = Fake::new();
        let mut t = Tab::untitled(1);
        t.format = fake.clone();
        t.replace_text("{\"tiny\": true}");
        t.last_edit = std::time::Instant::now() - DEBOUNCE;
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !t.preview_is_current() && std::time::Instant::now() < deadline {
            let _ = t.preview_background(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(t.preview_is_current());
        assert_eq!(fake.0.lock().unwrap().as_slice(), ["drin-preview"], "never on the calling thread");
        assert!(!t.ensure_format_available());
        fake.1.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(t.ensure_format_available());
        assert_eq!(t.format.id(), "json", "detected again from the content");
        assert!(!t.preview_is_current());
    }
}
