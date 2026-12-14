//! Document insight providers: status-bar text and the outline. After typing pauses, one worker asks the file type's
//! status and outline providers about the whole document (up to 250 KiB) and the answer is shown, bound to the
//! revision it was computed for. Larger documents are skipped. Failures back off for 10 s.

use super::{ext_complete::providers_of, EditorWindow};

#[path = "provider_workers.rs"]
mod workers;
use crate::{
    ext,
    panels::{
        outline::OutlineRow,
        statusbar::{ExtStatusItem, ExtStatusTone},
    },
};
use extensions::{manifest::ProviderKind, ProviderAnswer};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_millis(500);
const MAX_DOCUMENT: usize = 250 * 1024;
const RETRY: Duration = Duration::from_secs(10);

struct Done {
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    want_status: bool,
    want_outline: bool,
    status: Vec<ExtStatusItem>,
    outline: Vec<OutlineRow>,
    failed: bool,
}

pub(super) struct InsightState {
    job: Option<mpsc::Receiver<Done>>,
    job_key: Option<(u64, u64)>,
    cancel: Option<Arc<AtomicBool>>,
    retry_after: Option<Instant>,
    /// What the last finished pass was computed for.
    pub(crate) computed: Option<(u64, u64)>,
    /// Which provider kinds `(status, outline)` were computed for `computed`.
    computed_kinds: (bool, bool),
    /// Visibility flags updated each frame by `ui_frame.rs` so hidden UI skips spawning workers.
    pub(crate) need_status: bool,
    pub(crate) need_outline: bool,
    /// Rich status-bar segments per status provider.
    pub status: Vec<ExtStatusItem>,
    pub outline: Arc<Vec<OutlineRow>>,
}

impl Default for InsightState {
    fn default() -> Self {
        Self {
            job: None,
            job_key: None,
            cancel: None,
            retry_after: None,
            computed: None,
            computed_kinds: (false, false),
            need_status: true,
            need_outline: true,
            status: Vec::new(),
            outline: Arc::default(),
        }
    }
}

impl InsightState {
    pub(super) fn invalidate(&mut self) {
        self.cancel_in_flight();
        self.status.clear();
        self.clear_outline();
        self.computed = None;
        self.computed_kinds = (false, false);
        self.retry_after = None;
    }

    pub(super) fn clear_outline(&mut self) {
        // Retire the shared result without copying the old rows into a temporary Vec.
        if !self.outline.is_empty() {
            self.outline = Arc::default();
        }
    }

    pub(super) fn cancel_in_flight(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.job_key = None;
    }
}

impl Drop for InsightState {
    fn drop(&mut self) {
        self.cancel_in_flight();
    }
}

impl EditorWindow {
    pub(super) fn poll_insight(&mut self, ctx: &egui::Context) {
        let current_key = (self.tab().uid, self.tab().revision);
        if self.ext.insight.job.is_some() {
            let stale_key = self.ext.insight.job_key.is_some_and(|k| k != current_key);
            if stale_key || ext::runtime().is_none() {
                self.ext.insight.cancel_in_flight();
            }
        }
        if let Some(job) = &self.ext.insight.job {
            match job.try_recv() {
                Ok(done) => {
                    let state = &mut self.ext.insight;
                    state.job = None;
                    state.cancel_in_flight();
                    if ext::is_current(done.runtime_generation)
                        && self.tabs.get(self.active).is_some_and(|t| t.uid == done.uid && t.revision == done.revision)
                    {
                        let state = &mut self.ext.insight;
                        if done.failed {
                            state.retry_after = Some(Instant::now() + RETRY);
                        }
                        let same_rev = state.computed == Some((done.uid, done.revision));
                        if done.want_status {
                            state.status = done.status;
                        } else if !same_rev {
                            state.status.clear();
                        }
                        if done.want_outline {
                            state.outline = Arc::new(done.outline);
                        } else if !same_rev {
                            state.clear_outline();
                        }
                        let (prev_s, prev_o) = if same_rev { state.computed_kinds } else { (false, false) };
                        state.computed_kinds = (prev_s || done.want_status, prev_o || done.want_outline);
                        state.computed = Some((done.uid, done.revision));
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.ext.insight.job = None,
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        let Some((runtime, runtime_generation)) = ext::bound_runtime() else { return };
        let (uid, revision, runtime_generation) = (self.tab().uid, self.tab().revision, runtime_generation);
        let state = &mut self.ext.insight;
        if state.computed.is_some_and(|(u, _)| u != uid) {
            state.invalidate();
        }
        let same_rev = state.computed == Some((uid, revision));
        let (done_status, done_outline) = if same_rev { state.computed_kinds } else { (false, false) };
        let want_status = state.need_status && !done_status;
        let want_outline = state.need_outline && !done_outline;
        if (!want_status && !want_outline) || state.retry_after.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let tab = &self.tabs[self.active];
        if tab.native_doc.is_some() || tab.doc.buffer().len() > MAX_DOCUMENT {
            state.status.clear();
            state.clear_outline();
            state.computed = Some((uid, revision));
            state.computed_kinds = (true, true);
            return;
        }
        let file_ext = tab.path().and_then(|p| p.extension()).and_then(|e| e.to_str());
        let entries = runtime.providers();
        // Test applicability without cloning a provider list for each frame while typing.
        let mut matches = [want_status.then_some(ProviderKind::Status), want_outline.then_some(ProviderKind::Outline)]
            .into_iter()
            .flatten()
            .flat_map(|kind| providers_of(&entries, kind, file_ext))
            .peekable();
        if matches.peek().is_none() {
            let state = &mut self.ext.insight;
            if want_status {
                state.status.clear();
            }
            if want_outline {
                state.clear_outline();
            }
            state.computed = Some((uid, revision));
            state.computed_kinds = (done_status || want_status, done_outline || want_outline);
            return;
        }
        let idle = tab.idle_for();
        if idle < IDLE {
            ctx.request_repaint_after(IDLE - idle);
            return;
        }
        let providers: Vec<_> = matches.cloned().collect();
        let buf = tab.doc.buffer().clone();
        let doc_meta = super::ext_jobs::tab_document_meta(tab);
        let ctx = ctx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new().name("drin-ext-insight".into()).spawn(move || {
            let (mut status, mut outline, mut failed) = (Vec::new(), Vec::new(), false);
            let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
            let work = providers.len().saturating_mul(buf.len());
            let answers = match workers::map(&providers, work, cpus, |p| {
                (
                    p,
                    runtime.call_provider_chunks_with_doc(
                        p.handle,
                        "",
                        buf.len(),
                        buf.chunks(),
                        Some(&doc_meta),
                        Some(&worker_cancel),
                    ),
                )
            }) {
                Ok(answers) => answers,
                Err(_) => {
                    failed = true;
                    Vec::new()
                }
            };
            let cmds = runtime.commands();
            for (p, answer) in answers {
                match answer {
                    Ok(ProviderAnswer::Status(Some(sr))) => {
                        let tone = match sr.tone {
                            plugin_host::abi::StatusTone::Normal => ExtStatusTone::Normal,
                            plugin_host::abi::StatusTone::Warn => ExtStatusTone::Warn,
                            plugin_host::abi::StatusTone::Error => ExtStatusTone::Error,
                            plugin_host::abi::StatusTone::Accent => ExtStatusTone::Accent,
                        };
                        let command = sr.command.as_deref().and_then(|cid| {
                            cmds.iter()
                                .find(|c| c.extension == p.extension && c.id == cid)
                                .map(|c| crate::commands::Command::Extension(c.handle))
                                .or_else(|| crate::commands::by_id(cid))
                        });
                        let tooltip = sr.tooltip.unwrap_or_else(|| format!("{} · {}", p.title, p.extension_name));
                        status.push(ExtStatusItem { text: sr.text, tooltip, tone, command });
                    }
                    Ok(ProviderAnswer::Outline(items)) => outline.extend(items.into_iter().map(|i| OutlineRow {
                        extension_name: p.extension_name.clone(),
                        line: i.line,
                        level: i.level,
                        title: i.title,
                    })),
                    Ok(_) => {}
                    Err(_) => failed = true,
                }
            }
            let _ = send.send(Done {
                uid,
                revision,
                runtime_generation,
                want_status,
                want_outline,
                status,
                outline,
                failed,
            });
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => {
                self.ext.insight.job = Some(receive);
                self.ext.insight.job_key = Some((uid, revision));
                self.ext.insight.cancel = Some(cancel);
            }
            Err(_) => self.ext.insight.retry_after = Some(Instant::now() + RETRY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RuntimeGuard;
    impl Drop for RuntimeGuard {
        fn drop(&mut self) {
            ext::set_runtime(None);
        }
    }

    #[test]
    fn completed_insight_for_old_revision_is_discarded() {
        let _serial = perfkit::serial();
        let directory = tempfile::tempdir().unwrap();
        let runtime = extensions::Runtime::start(extensions::StartOptions {
            root: Some(directory.path().to_owned()),
            ..Default::default()
        });
        let manifest = br#"{"schema":1,"id":"acme.insight","version":"1.0.0","name":"Insight","api":1,
            "permissions":["document:read"],"contributes":{"providers":[{"id":"state","kind":"status","title":"State"}]}}"#;
        let module = plugin_host::testkit::Script::new().wasm();
        let bytes = plugin_host::package::build(&module, manifest).unwrap();
        let info = extensions::inspect_bytes(bytes, &[], &extensions::PolicyState::Absent).unwrap();
        runtime.install(&info, false).unwrap();
        ext::set_runtime(Some(runtime));
        let _runtime = RuntimeGuard;
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        w.tab_mut().replace_text("before");
        let revision = w.tab().revision;
        let (send, receive) = mpsc::sync_channel(1);
        send.send(Done {
            uid: w.tab().uid,
            revision,
            runtime_generation: ext::runtime_key(),
            want_status: true,
            want_outline: true,
            status: vec![ExtStatusItem {
                text: "old".into(),
                tooltip: "provider".into(),
                tone: ExtStatusTone::Normal,
                command: None,
            }],
            outline: vec![],
            failed: true,
        })
        .unwrap();
        w.ext.insight.job = Some(receive);
        w.tab_mut().replace_text("after");
        w.poll_insight(&egui::Context::default());
        assert!(w.ext.insight.status.is_empty());
        assert!(w.ext.insight.outline.is_empty());
        assert!(w.ext.insight.retry_after.is_none(), "a stale failure cannot delay the current revision");
    }
}
