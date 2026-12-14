//! Custom extension views (`contributes.views`): lazy background `ViewRender` / `ViewAction` workers
//! driving `panels::ext_view::show`. Only currently visible views spawn workers; hidden views stay idle.

use super::{ext_jobs::tab_document_meta, EditorWindow};
use crate::{
    ext,
    panels::ext_view::{self, ExtViewItem, ExtViewModel, ExtViewNode, ExtViewState},
    shared::Shared,
};
use extensions::{CommandResult, ExtensionViewContribution};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const IDLE_DEBOUNCE: Duration = Duration::from_millis(300);
const MAX_VIEW_INPUT: usize = 250 * 1024;
const RETRY: Duration = Duration::from_secs(10);

struct RenderDone {
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    result: Result<ExtViewModel, String>,
}

struct ActionJob {
    handle: u32,
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    receive: mpsc::Receiver<CommandResult>,
    cancel: Arc<AtomicBool>,
}

impl Drop for ActionJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct ViewSlotState {
    ui: ExtViewState,
    model: Option<ExtViewModel>,
    error: Option<String>,
    computed: Option<(u64, u64)>,
    job: Option<mpsc::Receiver<RenderDone>>,
    job_key: Option<(u64, u64)>,
    cancel: Option<Arc<AtomicBool>>,
    retry_after: Option<Instant>,
}

impl ViewSlotState {
    fn cancel_in_flight(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.job_key = None;
    }
}

impl Drop for ViewSlotState {
    fn drop(&mut self) {
        self.cancel_in_flight();
        self.ui.clear();
    }
}

#[derive(Default)]
pub(super) struct ExtViewsState {
    slots: HashMap<u32, ViewSlotState>,
    action_job: Option<ActionJob>,
}

impl ExtViewsState {
    pub(super) fn clear(&mut self) {
        self.slots.clear(); // ViewSlotState::drop cancels any render in progress.
        self.action_job = None;
    }
}

/// Stable dock view id for an extension view contribution (`"ext:<ext_id>/<view_id>"`).
pub(crate) fn dock_id(v: &ExtensionViewContribution) -> String {
    format!("ext:{}/{}", v.ext_id, v.view_id)
}

fn convert_node(n: plugin_host::abi::ViewNode) -> ExtViewNode {
    ExtViewNode {
        id: n.id,
        label: n.label,
        detail: n.detail,
        action_id: n.action,
        children: n.children.into_iter().map(convert_node).collect(),
    }
}

pub(crate) fn convert_model(m: plugin_host::abi::ViewModel) -> ExtViewModel {
    match m {
        plugin_host::abi::ViewModel::Tree(nodes) => ExtViewModel::Tree(nodes.into_iter().map(convert_node).collect()),
        plugin_host::abi::ViewModel::List(items) => ExtViewModel::List(
            items
                .into_iter()
                .map(|i| ExtViewItem { label: i.label, detail: i.detail, badge: i.badge, action_id: i.action })
                .collect(),
        ),
        plugin_host::abi::ViewModel::KeyValue(pairs) => {
            ExtViewModel::KeyValue(pairs.into_iter().map(|kv| (kv.key, kv.value)).collect())
        }
        plugin_host::abi::ViewModel::Markdown(md) => ExtViewModel::Markdown(md),
        plugin_host::abi::ViewModel::Empty(msg) => ExtViewModel::Empty(msg),
    }
}

impl EditorWindow {
    fn poll_ext_view_action(&mut self, sh: &Shared) {
        let Some(job) = &self.ext.views.action_job else { return };
        let tab = self.tab();
        if self.page_showing()
            || tab.native_doc.is_some()
            || (tab.uid, tab.revision) != (job.uid, job.revision)
            || !ext::is_current(job.runtime_generation)
        {
            // The receiver goes away with the cancellation token, including any queued guest message.
            self.ext.views.action_job = None;
            return;
        }
        let result = match job.receive.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.ext.views.action_job = None;
                return;
            }
            Err(mpsc::TryRecvError::Empty) => return,
        };
        let handle = job.handle;
        let generation = job.runtime_generation;
        self.ext.views.action_job = None;
        if !ext::is_current(generation) {
            return;
        }
        match result {
            CommandResult::Replace(text) => {
                let limit = self.open_limit(sh);
                let tab = self.tab_mut();
                let len = tab.doc.buffer().len();
                tab.set_edit_budget(limit);
                if !tab.apply_extension_edit(0..len, &text) {
                    self.toast("The extension view result does not fit the document memory budget.");
                }
            }
            CommandResult::Message(m) | CommandResult::Failed(m) => self.toast(m),
            CommandResult::Nothing => {}
        }
        if let Some(slot) = self.ext.views.slots.get_mut(&handle) {
            slot.computed = None;
        }
    }

    /// Polls in-flight view render & action workers and starts renders for currently visible extension views.
    pub(super) fn poll_ext_views(&mut self, ctx: &egui::Context, visible_handles: &[u32], sh: &Shared) {
        if self.page_showing() || self.tab().native_doc.is_some() {
            self.ext.views.clear();
            return;
        }
        self.poll_ext_view_action(sh);
        let Some((runtime, runtime_generation)) = ext::bound_runtime() else { return };
        let current_key = (self.tab().uid, self.tab().revision);
        let visible_set: HashSet<u32> = visible_handles.iter().copied().collect();

        // Cancel renders for views that are no longer visible or stale.
        for (&handle, slot) in &mut self.ext.views.slots {
            if !visible_set.contains(&handle) {
                slot.cancel_in_flight();
                slot.job = None;
                continue;
            }
            if slot.computed.is_some_and(|(uid, _)| uid != current_key.0) {
                slot.model = None;
                slot.error = None;
                slot.computed = None;
                slot.retry_after = None;
                slot.ui.clear();
            }
            if slot.job.is_some() && slot.job_key.is_some_and(|k| k != current_key) {
                slot.cancel_in_flight();
            }
            if let Some(rx) = &slot.job {
                match rx.try_recv() {
                    Ok(done) => {
                        let current = slot.job_key == Some(current_key)
                            && done.runtime_generation == runtime_generation
                            && (done.uid, done.revision) == current_key;
                        slot.job = None;
                        slot.cancel_in_flight();
                        if current {
                            match done.result {
                                Ok(model) => {
                                    slot.model = Some(model);
                                    slot.error = None;
                                    slot.retry_after = None;
                                }
                                Err(err) => {
                                    slot.model = None;
                                    slot.error = Some(err);
                                    slot.retry_after = Some(Instant::now() + RETRY);
                                }
                            }
                            slot.computed = Some(current_key);
                            // The panel was drawn before we collected this result.
                            ctx.request_repaint();
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        slot.job = None;
                        slot.cancel_in_flight();
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
        }

        if visible_handles.is_empty() {
            return;
        }
        let (uid, revision) = current_key;
        let tab_len = self.tab().doc.buffer().len();
        let idle = self.tab().idle_for();
        let mut cached_text: Option<Arc<(String, plugin_host::abi::DocumentMeta)>> = None;
        for &handle in visible_handles {
            let slot = self.ext.views.slots.entry(handle).or_default();
            if slot.job.is_some() || slot.computed == Some(current_key) {
                continue;
            }
            if let Some(wait) = slot.retry_after.and_then(|t| t.checked_duration_since(Instant::now())) {
                ctx.request_repaint_after(wait);
                continue;
            }
            if tab_len > MAX_VIEW_INPUT {
                slot.error = None;
                slot.model = Some(ExtViewModel::Empty("Document exceeds view size limit.".into()));
                slot.computed = Some(current_key);
                ctx.request_repaint();
                continue;
            }
            if idle < IDLE_DEBOUNCE {
                ctx.request_repaint_after(IDLE_DEBOUNCE - idle);
                continue;
            }
            let input = cached_text
                .get_or_insert_with(|| {
                    let tab = &self.tabs[self.active];
                    Arc::new((tab.doc.buffer().to_string(), tab_document_meta(tab)))
                })
                .clone();
            let runtime = runtime.clone();
            let worker_ctx = ctx.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = cancel.clone();
            let (send, receive) = mpsc::sync_channel(1);
            let spawned = std::thread::Builder::new().name("drin-ext-view".into()).spawn(move || {
                let result =
                    runtime.render_view(handle, &input.0, Some(&input.1), Some(&worker_cancel)).map(convert_model);
                let _ = send.send(RenderDone { uid, revision, runtime_generation, result });
                worker_ctx.request_repaint();
            });
            match spawned {
                Ok(_) => {
                    slot.job = Some(receive);
                    slot.job_key = Some(current_key);
                    slot.cancel = Some(cancel);
                }
                Err(_) => {
                    slot.retry_after = Some(Instant::now() + RETRY);
                    ctx.request_repaint_after(RETRY);
                }
            }
        }
    }

    /// Renders a contributed extension view inside a dock panel and dispatches any clicked action.
    pub(super) fn draw_ext_view(&mut self, ui: &mut egui::Ui, view: &ExtensionViewContribution) {
        let p = crate::theme::palette(ui);
        if self.page_showing() || self.tab().native_doc.is_some() {
            ui.label(egui::RichText::new("Open a text document to use this view.").small().color(p.dim));
            return;
        }
        let current_key = (self.tab().uid, self.tab().revision);
        let slot = self.ext.views.slots.entry(view.handle).or_default();
        let current = slot.computed == Some(current_key);
        if let Some(err) = slot.error.as_ref().filter(|_| current) {
            ui.label(egui::RichText::new(err).small().color(p.danger()));
            return;
        }
        let Some(model) = slot.model.as_ref().filter(|_| current) else {
            ui.label(egui::RichText::new("Loading…").small().color(p.dim));
            return;
        };
        if let Some(action_id) = ext_view::show(ui, &mut slot.ui, model) {
            self.start_ext_view_action(view.handle, action_id, ui.ctx().clone());
        }
    }

    fn start_ext_view_action(&mut self, handle: u32, action_id: String, ctx: egui::Context) {
        if self.ext.views.action_job.is_some() {
            self.toast("An extension view action is already running.");
            return;
        }
        let Some((runtime, runtime_generation)) = ext::bound_runtime() else { return };
        let tab = self.tab();
        let (uid, revision) = (tab.uid, tab.revision);
        if self.ext.runtime_generation != Some(runtime_generation)
            || self.ext.views.slots.get(&handle).is_none_or(|s| s.computed != Some((uid, revision)))
        {
            return;
        }
        if self.page_showing() || tab.native_doc.is_some() {
            self.toast("This action requires a text document.");
            return;
        }
        if tab.doc.buffer().len() > MAX_VIEW_INPUT {
            self.toast("Document exceeds extension view size limit.");
            return;
        }
        let text = tab.doc.buffer().to_string();
        let doc_meta = tab_document_meta(tab);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new().name("drin-ext-view-act".into()).spawn(move || {
            let result =
                runtime.invoke_view_action(handle, &action_id, None, &text, Some(&doc_meta), Some(&worker_cancel));
            let _ = send.send(result);
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => {
                self.ext.views.action_job =
                    Some(ActionJob { handle, uid, revision, runtime_generation, receive, cancel });
            }
            Err(e) => self.toast(format!("Could not run extension view action: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_jobs_and_retry_delays_stay_with_their_text_document() {
        let _serial = perfkit::serial();
        let mut settings = app_io::Settings::default();
        let mut spawn = Vec::new();
        let sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let ctx = egui::Context::default();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        w.page = None;
        ext::set_runtime(Some(extensions::Runtime::start(Default::default())));
        let (send, receive) = mpsc::sync_channel(1);
        send.send(CommandResult::Message("stale guest".into())).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        w.ext.views.action_job = Some(ActionJob {
            handle: 1,
            uid: w.tab().uid,
            revision: w.tab().revision,
            runtime_generation: ext::runtime_key(),
            receive,
            cancel: cancel.clone(),
        });
        w.tab_mut().replace_text("new");
        w.poll_ext_views(&ctx, &[], &sh);
        assert!(cancel.load(Ordering::Acquire));
        assert!(!w.debug_status().contains("stale guest"));

        let old_tab = w.tab().uid.wrapping_add(1);
        let slot = w.ext.views.slots.entry(1).or_default();
        slot.computed = Some((old_tab, 0));
        slot.error = Some("old error".into());
        slot.retry_after = Some(Instant::now() + RETRY);
        w.tab_mut().settle_for_test();
        w.poll_ext_views(&ctx, &[1], &sh);
        let slot = &w.ext.views.slots[&1];
        assert!(slot.retry_after.is_none() && slot.error.is_none());
        assert!(slot.job.is_some());

        let render_cancel = slot.cancel.clone().unwrap();
        let rich = doc_codecs::rich::RichDoc::from_markdown("Keep this");
        w.tab_mut().native_doc = Some(crate::doc_view::NativeDocState::new(doc_codecs::NativeDocument::Office(rich)));
        w.poll_ext_views(&ctx, &[1], &sh);
        assert!(render_cancel.load(Ordering::Acquire));
        assert!(w.ext.views.slots.is_empty());
        w.tab_mut().native_doc = None;
        w.page = Some(crate::window::Page::Settings);
        w.poll_ext_views(&ctx, &[1], &sh);
        assert!(w.ext.views.slots.is_empty());
        ext::set_runtime(None);
    }
}
