//! Per-window Gemini Agent runtime bridge on `EditorWindow`:
//! - Services thread-safe `EditorBridge` requests from background workers on the UI frame
//! - Drains streaming `AgentEvent`s with zero idle CPU / zero idle repaints
//! - Executes buffer-first single-undo edits, Turn Checkpoint reverts, `Ctrl+K` inline edits,
//!   and clickable `file:line` jumps.

use super::EditorWindow;
use crate::{
    panels::agent::{
        history::{self, Job, Operation},
        ActiveTabHint, AgentPanelState, AgentUiAction, PendingApproval, PendingQuestionState,
    },
    shared::Shared,
    tab::Tab,
};
use agent::checkpoint::SnapshotBudget;
use agent::{
    detect_google_cli_state, launch_google_cli_login, load_api_key, now_unix_secs, parse_prompt, save_api_key,
    start_compact_thread, start_inline_edit, start_install_google_cli, start_refresh_models, start_sidebar_turn,
    ActiveRun, AgentEvent, ApprovalDecision, ChatMessage, CheckpointLedger, ContextAttachment, EditorBridge,
    EditorContextSummary, MessageRole, OpenTabInfo, PlanDecision, TabEditOp, TabEditOutcome, TabReadResult,
};
use egui::Context;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::Duration,
};

enum BridgeRequest {
    ListTabs,
    ReadTab { tab_id: Option<u64> },
    ReadOpenPath(PathBuf),
    EditTab { tab_id: Option<u64>, op: TabEditOp, budget: SnapshotBudget },
    EditOpenPath { path: PathBuf, op: TabEditOp, budget: SnapshotBudget },
    CreateTab { title: Option<String>, content: String },
}

enum BridgeResponse {
    Tabs(Result<Vec<OpenTabInfo>, String>),
    Read(Result<TabReadResult, String>),
    OptRead(Result<Option<TabReadResult>, String>),
    Edit(Result<TabEditOutcome, String>),
    OptEdit(Result<Option<TabEditOutcome>, String>),
    Created(Result<OpenTabInfo, String>),
}

struct PendingRequest {
    req: BridgeRequest,
    reply: Sender<BridgeResponse>,
    claimed: Arc<AtomicBool>,
}

struct WindowEditorBridge {
    tx: Sender<PendingRequest>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl WindowEditorBridge {
    fn call(&self, req: BridgeRequest) -> Result<BridgeResponse, String> {
        let (rtx, rrx) = mpsc::channel();
        let claimed = Arc::new(AtomicBool::new(false));
        self.tx
            .send(PendingRequest { req, reply: rtx, claimed: Arc::clone(&claimed) })
            .map_err(|_| "Editor window is no longer available".to_owned())?;
        (self.wake)();
        match rrx.recv_timeout(Duration::from_secs(10)) {
            Ok(response) => Ok(response),
            // A queued request must never execute after a timeout. Once
            // claimed, wait for its result so no applied edit goes untracked.
            Err(mpsc::RecvTimeoutError::Timeout) if claimed.swap(true, Ordering::AcqRel) => {
                rrx.recv().map_err(|_| "Editor window closed during the request.".into())
            }
            Err(_) => Err("Editor UI did not respond in time".into()),
        }
    }
}

impl EditorBridge for WindowEditorBridge {
    fn list_open_tabs(&self) -> Result<Vec<OpenTabInfo>, String> {
        match self.call(BridgeRequest::ListTabs)? {
            BridgeResponse::Tabs(r) => r,
            _ => Err("Unexpected bridge response".into()),
        }
    }
    fn read_tab(&self, tab_id: Option<u64>) -> Result<TabReadResult, String> {
        match self.call(BridgeRequest::ReadTab { tab_id })? {
            BridgeResponse::Read(r) => r,
            _ => Err("Unexpected bridge response".into()),
        }
    }
    fn read_open_path(&self, path: &Path) -> Result<Option<TabReadResult>, String> {
        match self.call(BridgeRequest::ReadOpenPath(path.to_path_buf()))? {
            BridgeResponse::OptRead(r) => r,
            _ => Err("Unexpected bridge response".into()),
        }
    }
    fn edit_tab(&self, tab_id: Option<u64>, op: TabEditOp, budget: SnapshotBudget) -> Result<TabEditOutcome, String> {
        match self.call(BridgeRequest::EditTab { tab_id, op, budget })? {
            BridgeResponse::Edit(r) => r,
            _ => Err("Unexpected bridge response".into()),
        }
    }
    fn edit_open_path(
        &self,
        path: &Path,
        op: TabEditOp,
        budget: SnapshotBudget,
    ) -> Result<Option<TabEditOutcome>, String> {
        match self.call(BridgeRequest::EditOpenPath { path: path.to_path_buf(), op, budget })? {
            BridgeResponse::OptEdit(r) => r,
            _ => Err("Unexpected bridge response".into()),
        }
    }
    fn create_tab(&self, title: Option<String>, content: String) -> Result<OpenTabInfo, String> {
        match self.call(BridgeRequest::CreateTab { title, content })? {
            BridgeResponse::Created(r) => r,
            _ => Err("Unexpected bridge response".into()),
        }
    }
}

#[derive(Default)]
pub(super) struct WindowAgent {
    pub panel: AgentPanelState,
    active_run: Option<ActiveRun>,
    active_is_inline: bool,
    inline_target: Option<(u64, u64, std::ops::Range<usize>)>,
    bridge_rx: Option<Receiver<PendingRequest>>,
    checkpoints: CheckpointLedger,
    next_checkpoint_id: u64,
    store_workspace: Option<PathBuf>,
    history: Option<Job<history::Update>>,
    history_dirty: bool,
    interrupted_checkpoint: bool,
}

impl Drop for WindowAgent {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl WindowAgent {
    pub fn shutdown(&mut self) {
        if let Some(run) = self.active_run.take() {
            run.cancel();
        }
        self.bridge_rx = None;
        self.panel.running = false;
        self.panel.inline.close();
        self.inline_target = None;
        self.active_is_inline = false;
        self.interrupted_checkpoint = false;
        self.panel.pending_approval = None;
        self.panel.pending_plan = None;
        self.panel.pending_question = None;
        self.panel.clear_caches_if_hidden();
        self.checkpoints.clear();
        self.panel.live_checkpoints.clear();
    }

    fn alloc_checkpoint_id(&mut self) -> u64 {
        self.next_checkpoint_id = self.next_checkpoint_id.saturating_add(1);
        self.next_checkpoint_id
    }
}

impl EditorWindow {
    /// Lazily initializes auth status, thread index, workspace commands, and `@file` list when shown.
    pub(super) fn ensure_agent_loaded(&mut self, settings: &app_io::Settings) {
        let ws = &settings.workspace_root;
        if self.agent.panel.loaded && &self.agent.store_workspace != ws {
            return;
        }
        if !self.agent.panel.loaded {
            self.agent.panel.loaded = true;
            self.agent.store_workspace = ws.clone();
            self.refresh_agent_auth_status(settings);
            self.start_history_job(Operation::Load);
        }
        if &self.agent.panel.workspace_cache_root != ws {
            self.agent.panel.workspace_cache_root = ws.clone();
            if let Some(root) = ws {
                match history::discover(self.open_jobs.context.clone().unwrap_or_default(), root.clone()) {
                    Ok(job) => self.agent.panel.discovery = Some(job),
                    Err(e) => self.agent.panel.last_error = Some(e),
                }
            }
        }
    }

    fn start_history_job(&mut self, op: Operation) {
        if self.agent.history.is_some() || self.agent.active_run.is_some() {
            self.toast("Wait for the current conversation task to finish.");
            return;
        }
        let snapshot = self.agent.history_dirty.then(|| self.agent.panel.thread.clone());
        let ctx = self.open_jobs.context.clone().unwrap_or_default();
        match history::submit(ctx, self.agent.store_workspace.clone(), snapshot, op) {
            Ok(job) => self.agent.history = Some(job),
            Err(e) => self.agent.panel.last_error = Some(e),
        }
    }

    fn poll_history(&mut self) {
        if let Some(result) = Job::poll(&mut self.agent.history) {
            match result {
                Ok(update) => {
                    self.agent.history_dirty = false;
                    self.agent.panel.archive_available = false;
                    if let Some(path) = update.archive {
                        self.agent.panel.last_error = None;
                        self.toast(format!("Conversation archived in {}", path.display()));
                    } else {
                        self.agent.panel.thread_list = update.list;
                    }
                    if let Some(thread) = update.thread {
                        self.agent.interrupted_checkpoint = false;
                        self.agent.checkpoints.clear();
                        self.agent.panel.live_checkpoints.clear();
                        self.agent.panel.thread = thread;
                        self.agent.panel.last_error = None;
                        self.agent.panel.clear_timeline();
                        self.agent.panel.focus_composer = true;
                    }
                }
                Err(error) => {
                    self.agent.panel.archive_available = self.agent.history_dirty;
                    self.toast(error.clone());
                    self.agent.panel.last_error = Some(error);
                }
            }
        }
        if let Some(result) = Job::poll(&mut self.agent.panel.discovery) {
            match result {
                Ok(discovery) => {
                    self.agent.panel.workspace_files_cache = discovery.files;
                    self.agent.panel.custom_commands = discovery.commands;
                }
                Err(error) => self.agent.panel.last_error = Some(error),
            }
        }
    }

    fn refresh_agent_auth_status(&mut self, settings: &app_io::Settings) {
        let (key, src) = load_api_key(None);
        self.agent.panel.api_key_configured = key.is_some();
        self.agent.panel.api_key_status = src.label().to_owned();
        let cfg = AgentPanelState::config_from_settings(settings);
        self.agent.panel.cli_state = detect_google_cli_state(&cfg.gemini_cli_path);
    }

    pub(super) fn active_tab_hint(&self) -> Option<ActiveTabHint> {
        if self.page.is_some() {
            return None;
        }
        let tab = self.tabs.get(self.active)?;
        Some(ActiveTabHint {
            tab_id: tab.uid,
            revision: tab.revision,
            title: tab.title(),
            path: tab.path().map(Path::to_path_buf),
            char_count: tab.doc.buffer().len_chars(),
            selection: selection_range(tab),
        })
    }

    fn selection_attachment(&self, hint: &ActiveTabHint) -> Option<ContextAttachment> {
        let tab = self.tabs.get(self.active)?;
        let range = hint.selection.clone()?;
        if self.page.is_some()
            || range.len() > crate::tab::MAX_INPUT_BYTES
            || (tab.uid, tab.revision) != (hint.tab_id, hint.revision)
            || selection_range(tab).as_ref() != Some(&range)
        {
            return None;
        }
        let buf = tab.doc.buffer();
        Some(ContextAttachment::Selection {
            title: hint.title.clone(),
            start_line: buf.line_of(range.start) + 1,
            end_line: buf.line_of(range.end) + 1,
            text: buf.slice_string(range),
        })
    }

    /// O(1) idle no-op; drains bridge requests and streaming events only while a run is active.
    pub(super) fn poll_agent(&mut self, ctx: &Context, sh: &mut Shared) {
        self.poll_history();
        if (self.agent.active_run.is_some() || self.agent.panel.inline.open)
            && !crate::builtins::agent_enabled(sh.settings)
        {
            self.agent.shutdown();
            return;
        }
        let changed_workspace = self.agent.panel.loaded && self.agent.store_workspace != sh.settings.workspace_root;
        if changed_workspace {
            self.agent.panel.discovery = None;
            self.agent.inline_target = None;
            self.agent.panel.inline.close();
            if let Some(run) = &self.agent.active_run {
                // Reject new requests, but drain completion below so edits already
                // made in the old workspace still get their checkpoint.
                run.cancel();
                self.agent.bridge_rx = None;
            } else {
                if self.agent.history_dirty {
                    if self.agent.history.is_none() {
                        self.agent.panel.last_error.get_or_insert_with(|| {
                            "Unsaved history. Return to the previous workspace to copy the conversation.".into()
                        });
                    }
                } else if self.agent.interrupted_checkpoint {
                    self.agent.panel.last_error.get_or_insert_with(|| {
                        "Return to the previous workspace to revert edits, or start a new thread to keep them.".into()
                    });
                } else {
                    self.agent = WindowAgent::default();
                }
                return;
            }
        } else if self.agent.interrupted_checkpoint {
            self.agent.interrupted_checkpoint = false;
            if !self.agent.history_dirty {
                self.agent.panel.last_error = None;
            }
        }
        if self.agent.active_run.is_none() && self.agent.bridge_rx.is_none() {
            return;
        }

        // Bound each pass so an active producer cannot starve Stop, approvals
        // or typing. Leave queued events in order for the next repaint.
        for n in 1..=8 {
            let Some(request) = self.agent.bridge_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { break };
            if !request.claimed.swap(true, Ordering::AcqRel) {
                let limit = match &request.req {
                    BridgeRequest::EditTab { .. }
                    | BridgeRequest::EditOpenPath { .. }
                    | BridgeRequest::CreateTab { .. } => self.open_limit(sh),
                    _ => 0,
                };
                let _ = request.reply.send(self.handle_bridge_request(request.req, limit));
            }
            if n == 8 {
                ctx.request_repaint();
            }
        }
        let mut finished = false;
        let mut disconnected = false;
        let mut pending = None;
        for n in 1..=32 {
            let Some(run) = &self.agent.active_run else { break };
            let ev = match run.events.try_recv() {
                Ok(event) => event,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            };
            if n == 32 {
                ctx.request_repaint();
            }
            if join_delta(&mut pending, &ev) {
                continue;
            }
            if let Some(event) = pending.take() {
                self.apply_agent_event(event, sh);
            }
            if matches!(ev, AgentEvent::TextDelta(_) | AgentEvent::ThoughtDelta(_)) {
                pending = Some(ev);
            } else {
                finished = matches!(ev, AgentEvent::RunFinished { .. } | AgentEvent::RunError(_));
                self.apply_agent_event(ev, sh);
                if finished {
                    break;
                }
            }
        }
        if let Some(event) = pending {
            self.apply_agent_event(event, sh);
        }

        if finished || disconnected {
            if let Some(run) = self.agent.active_run.take() {
                if let Some(ckpt) = run.take_checkpoint() {
                    self.agent.interrupted_checkpoint = changed_workspace;
                    if changed_workspace {
                        self.agent.panel.last_error = None;
                    }
                    self.agent.panel.live_checkpoints.insert(ckpt.id);
                    self.agent.checkpoints.push(ckpt);
                    self.agent.panel.live_checkpoints.retain(|id| self.agent.checkpoints.contains(*id));
                }
            }
            self.agent.bridge_rx = None;
            self.agent.panel.running = false;
            self.agent.panel.inline.running = false;
            self.agent.panel.status_line.clear();
            self.agent.panel.pending_approval = None;
            self.agent.panel.pending_plan = None;
            self.agent.panel.pending_question = None;
            if self.agent.history_dirty {
                self.start_history_job(Operation::Save);
            }
            ctx.request_repaint();
        }
    }

    fn apply_agent_event(&mut self, ev: AgentEvent, sh: &mut Shared) {
        if self.agent.active_run.as_ref().is_some_and(|run| run.cancel.load(Ordering::Acquire))
            && !matches!(
                &ev,
                AgentEvent::CheckpointRecorded { .. } | AgentEvent::RunFinished { .. } | AgentEvent::RunError(_)
            )
        {
            return;
        }
        match ev {
            AgentEvent::StatusLine(line) => {
                if self.agent.active_is_inline {
                    self.agent.panel.inline.status = line;
                } else {
                    self.agent.panel.status_line = line;
                }
            }
            AgentEvent::ThoughtDelta(delta) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    if msg.role == MessageRole::Assistant {
                        msg.thought.push_str(&delta);
                    }
                }
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::TextDelta(delta) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    if msg.role == MessageRole::Assistant {
                        msg.text.push_str(&delta);
                    }
                }
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::ToolCallStarted(rec) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    if msg.role == MessageRole::Assistant {
                        msg.tool_calls.push(rec);
                    }
                }
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::ToolCallUpdated(rec) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    if let Some(existing) = msg.tool_calls.iter_mut().find(|t| t.id == rec.id) {
                        *existing = rec;
                    } else if msg.role == MessageRole::Assistant {
                        msg.tool_calls.push(rec);
                    }
                }
            }
            AgentEvent::ApprovalNeeded { tool_name, summary, diff, .. } => {
                self.agent.panel.pending_approval = Some(PendingApproval { tool_name, summary, diff });
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::PlanProposed(plan) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    msg.plan = Some(plan.clone());
                }
                self.agent.panel.pending_plan = Some(plan);
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::QuestionAsked(q) => {
                self.agent.panel.pending_question = Some(PendingQuestionState::new(q));
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::TodosUpdated(todos) => {
                self.agent.panel.thread.todos = todos;
                self.agent.panel.show_todos = true;
            }
            AgentEvent::SubagentUpdated(prog) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    if let Some(existing) = msg.subagents.iter_mut().find(|s| s.id == prog.id) {
                        *existing = prog;
                    } else if msg.role == MessageRole::Assistant {
                        msg.subagents.push(prog);
                    }
                }
                self.agent.panel.scroll_to_bottom = true;
            }
            AgentEvent::SourcesAdded(sources) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    for s in sources {
                        if !msg.sources.contains(&s) {
                            msg.sources.push(s);
                        }
                    }
                }
            }
            AgentEvent::UsageUpdated(u) => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    msg.usage = Some(u);
                }
            }
            AgentEvent::CheckpointRecorded { checkpoint_id, .. } => {
                if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                    msg.checkpoint_id = Some(checkpoint_id);
                }
            }
            AgentEvent::InlineResult { replacement, summary } => {
                let Some((uid, revision, range)) = self.agent.inline_target.take() else { return };
                self.agent.panel.inline.applied_summary = None;
                self.agent.panel.inline.error = None;
                let limit = self.open_limit(sh);
                if let Some(tab) = self
                    .tabs
                    .get_mut(self.active)
                    .filter(|t| self.page.is_none() && t.uid == uid && t.revision == revision)
                {
                    tab.set_edit_budget(limit);
                    if !tab.apply_extension_edit(range.clone(), &replacement) {
                        self.agent.panel.inline.error = Some("Edit exceeded document memory budget.".into());
                    } else if tab.revision == revision {
                        self.agent.panel.inline.error = Some("No text changed.".into());
                    } else {
                        self.agent.inline_target = Some((uid, tab.revision, range));
                        self.agent.panel.inline.applied_summary = Some(summary);
                    }
                } else {
                    self.agent.panel.inline.error = Some("Document changed. Request a new edit.".into());
                }
            }
            AgentEvent::ModelsListed(models) => {
                if !models.is_empty() {
                    self.agent.panel.models = models;
                    self.toast("Refreshed Gemini model list.");
                }
            }
            AgentEvent::ThreadCompacted { summary_text, kept_tail } => {
                let len = self.agent.panel.thread.messages.len();
                let split = len.saturating_sub(kept_tail);
                let tail: Vec<ChatMessage> = self.agent.panel.thread.messages.drain(split..).collect();
                self.agent.panel.thread.messages.clear();
                let id = self.agent.panel.thread.alloc_id();
                self.agent.panel.thread.messages.push(ChatMessage {
                    id,
                    role: MessageRole::SystemSummary,
                    text: summary_text,
                    thought: String::new(),
                    attachments: Vec::new(),
                    tool_calls: Vec::new(),
                    subagents: Vec::new(),
                    sources: Vec::new(),
                    plan: None,
                    usage: None,
                    checkpoint_id: None,
                    reverted: false,
                });
                self.agent.history_dirty = true;
                self.agent.panel.thread.messages.extend(tail);
                self.agent.panel.clear_timeline();
                self.toast("Thread compacted.");
            }
            AgentEvent::SetupFinished { ok, message } => {
                self.agent.panel.setup_notice = Some((ok, message.clone()));
                self.refresh_agent_auth_status(sh.settings);
                self.toast(message);
            }
            AgentEvent::RunFinished { usage, checkpoint_id } => {
                if !self.agent.active_is_inline {
                    if let Some(msg) = self.agent.panel.thread.messages.last_mut() {
                        if usage.total() > 0 {
                            msg.usage = Some(usage);
                        }
                        if checkpoint_id.is_some() {
                            msg.checkpoint_id = checkpoint_id;
                        }
                    }
                    self.agent.panel.thread.updated_unix_secs = now_unix_secs();
                }
            }
            AgentEvent::RunError(err) => {
                if self.agent.active_is_inline {
                    self.agent.panel.inline.error = Some(err);
                } else {
                    self.agent.panel.last_error = Some(err);
                }
                let _ = sh;
            }
        }
    }

    pub(super) fn handle_agent_actions(&mut self, ctx: &Context, actions: Vec<AgentUiAction>, sh: &mut Shared) {
        if !crate::builtins::agent_enabled(sh.settings) {
            return;
        }
        for action in actions {
            if self.agent.panel.loaded
                && self.agent.store_workspace != sh.settings.workspace_root
                && !matches!(&action, AgentUiAction::CopyText(_) | AgentUiAction::ArchiveThread)
                && !(self.agent.interrupted_checkpoint
                    && !self.agent.history_dirty
                    && matches!(&action, AgentUiAction::NewThread))
            {
                if let AgentUiAction::SendPrompt { text, attachments } = action {
                    self.agent.panel.composer = text;
                    self.agent.panel.attachments = attachments;
                }
                continue;
            }
            match action {
                AgentUiAction::AttachSelection(hint) => {
                    if let Some(selection) = self.selection_attachment(&hint) {
                        self.agent.panel.attachments.push(selection);
                    } else {
                        self.toast("Selection changed. Attach it again.");
                    }
                }
                AgentUiAction::SendPrompt { text, attachments } => {
                    self.dispatch_agent_prompt(ctx, text, attachments, sh);
                }
                AgentUiAction::CancelRun => {
                    if let Some(run) = &self.agent.active_run {
                        run.cancel();
                    }
                    self.agent.bridge_rx = None;
                    self.agent.inline_target = None;
                    self.agent.panel.pending_approval = None;
                    self.agent.panel.pending_plan = None;
                    self.agent.panel.pending_question = None;
                    self.agent.panel.status_line = "Stopping...".into();
                    self.agent.panel.inline.status = "Stopping...".into();
                }
                AgentUiAction::ArchiveThread => self.start_history_job(Operation::Archive),
                AgentUiAction::NewThread => self.start_history_job(Operation::New),
                AgentUiAction::SwitchThread(id) => self.start_history_job(Operation::Switch(id)),
                AgentUiAction::DeleteThread(id) => self.start_history_job(Operation::Delete(id)),
                AgentUiAction::CompactThread => {
                    if self.agent.active_run.is_some() || self.agent.history.is_some() {
                        continue;
                    }
                    let cfg = AgentPanelState::config_from_settings(sh.settings);
                    let wake = make_wake(ctx);
                    self.agent.active_is_inline = false;
                    self.agent.panel.running = true;
                    self.agent.panel.last_error = None;
                    self.agent.active_run =
                        Some(start_compact_thread(cfg, self.agent.panel.thread.messages.clone(), wake));
                }
                AgentUiAction::SetBackend(kind) => {
                    sh.settings.set_builtin_setting("drin.agent", "backend", kind.as_str().into());
                    self.refresh_agent_auth_status(sh.settings);
                }
                AgentUiAction::SetModel(model) => {
                    sh.settings.set_builtin_setting("drin.agent", "model", model.clone().into());
                    self.agent.panel.model_draft = model;
                }
                AgentUiAction::RefreshModels => {
                    if self.agent.active_run.is_some() {
                        continue;
                    }
                    self.agent.active_is_inline = false;
                    self.agent.panel.running = true;
                    self.agent.panel.status_line = "Fetching models...".into();
                    self.agent.active_run = Some(start_refresh_models(make_wake(ctx)));
                }
                AgentUiAction::SetApproval(mode) => {
                    sh.settings.set_builtin_setting("drin.agent", "approval_mode", mode.as_str().into());
                }
                AgentUiAction::SetRole(role) => {
                    sh.settings.set_builtin_setting("drin.agent", "role_preset", role.as_str().into());
                }
                AgentUiAction::ToggleThinking(on) => {
                    sh.settings.set_builtin_setting("drin.agent", "thinking", on.into());
                }
                AgentUiAction::ToggleSearch(on) => {
                    sh.settings.set_builtin_setting("drin.agent", "search_grounding", on.into());
                }
                AgentUiAction::SaveApiKey(key) => match save_api_key(None, &key) {
                    Ok(()) => {
                        self.refresh_agent_auth_status(sh.settings);
                        let cleared = key.trim().is_empty();
                        self.toast(if cleared {
                            "Cleared saved Gemini API key."
                        } else {
                            "Saved Gemini API key privately."
                        });
                        if !cleared && self.agent.active_run.is_none() {
                            self.agent.active_is_inline = false;
                            self.agent.panel.running = true;
                            self.agent.panel.status_line = "Fetching latest Gemini models...".into();
                            self.agent.active_run = Some(start_refresh_models(make_wake(ctx)));
                        }
                    }
                    Err(e) => self.toast(e.user_message()),
                },
                AgentUiAction::SetCliPath(path) => {
                    sh.settings.set_builtin_setting("drin.agent", "gemini_cli_path", path.into());
                    self.refresh_agent_auth_status(sh.settings);
                }
                AgentUiAction::InstallGoogleCli => {
                    if self.agent.active_run.is_some() {
                        continue;
                    }
                    let cfg = AgentPanelState::config_from_settings(sh.settings);
                    self.agent.active_is_inline = false;
                    self.agent.panel.running = true;
                    self.agent.panel.last_error = None;
                    self.agent.panel.setup_notice = None;
                    self.agent.panel.status_line = "Installing Gemini CLI...".into();
                    self.agent.active_run = Some(start_install_google_cli(cfg.gemini_cli_path, make_wake(ctx)));
                }
                AgentUiAction::LaunchGoogleLogin => {
                    let cfg = AgentPanelState::config_from_settings(sh.settings);
                    match launch_google_cli_login(&cfg.gemini_cli_path) {
                        Ok(msg) => {
                            self.agent.panel.setup_notice = Some((true, msg.clone()));
                            self.toast(msg);
                        }
                        Err(err) => {
                            self.agent.panel.setup_notice = Some((false, err.clone()));
                            self.toast(err);
                        }
                    }
                }
                AgentUiAction::RecheckAuth => {
                    self.refresh_agent_auth_status(sh.settings);
                    self.agent.panel.setup_notice = None;
                    let status = self.agent.panel.cli_state.short_status();
                    self.toast(status);
                }
                AgentUiAction::ApproveTool => {
                    if self.agent.panel.pending_approval.take().is_none() {
                        continue;
                    }
                    if let Some(run) = &self.agent.active_run {
                        run.send_approval(ApprovalDecision::Approve);
                    }
                }
                AgentUiAction::RejectTool => {
                    if self.agent.panel.pending_approval.take().is_none() {
                        continue;
                    }
                    if let Some(run) = &self.agent.active_run {
                        run.send_approval(ApprovalDecision::Reject { reason: Some("Rejected by user.".into()) });
                    }
                }
                AgentUiAction::ApprovePlan => {
                    if self.agent.panel.pending_plan.take().is_none() {
                        continue;
                    }
                    if let Some(run) = &self.agent.active_run {
                        run.send_plan_decision(PlanDecision::Approve);
                    }
                }
                AgentUiAction::RevisePlan(feedback) => {
                    if self.agent.panel.pending_plan.take().is_none() {
                        continue;
                    }
                    if let Some(run) = &self.agent.active_run {
                        run.send_plan_decision(PlanDecision::Revise { feedback });
                    }
                }
                AgentUiAction::CancelPlan => {
                    if self.agent.panel.pending_plan.take().is_none() {
                        continue;
                    }
                    if let Some(run) = &self.agent.active_run {
                        run.send_plan_decision(PlanDecision::Cancel);
                    }
                }
                AgentUiAction::AnswerQuestion(answer) => {
                    if self.agent.panel.pending_question.take().is_none() {
                        continue;
                    }
                    if let Some(run) = &self.agent.active_run {
                        run.send_answer(answer);
                    }
                }
                AgentUiAction::RevertTurn(ckpt_id) => {
                    if self.agent.history.is_none() && self.agent.active_run.is_none() {
                        self.revert_agent_checkpoint(ckpt_id, self.open_limit(sh));
                    }
                }
                AgentUiAction::InsertIntoEditor(text) => {
                    self.insert_agent_text(&text, self.open_limit(sh));
                }
                AgentUiAction::CopyText(text) => {
                    ctx.copy_text(text);
                    self.toast("Copied response to clipboard.");
                }
                AgentUiAction::OpenFileAtLine { path, line } => {
                    let target = if Path::new(&path).is_absolute() {
                        PathBuf::from(&path)
                    } else if let Some(root) = &sh.settings.workspace_root {
                        root.join(&path)
                    } else {
                        PathBuf::from(&path)
                    };
                    if target.is_file() {
                        self.open_file_at_line(&target, line, None, sh);
                    } else {
                        self.toast(format!("File not found: {path}"));
                    }
                }
                AgentUiAction::InlineSubmit(instruction) => {
                    self.start_inline_edit_run(ctx, instruction, sh);
                }
                AgentUiAction::InlineKeep => {
                    self.agent.inline_target = None;
                    self.agent.panel.inline.close();
                }
                AgentUiAction::InlineUndo => {
                    if let Some((uid, revision, _)) = self.agent.inline_target.take() {
                        if let Some(tab) = self
                            .tabs
                            .get_mut(self.active)
                            .filter(|t| self.page.is_none() && t.uid == uid && t.revision == revision)
                        {
                            tab.undo();
                        } else {
                            self.toast("Document changed. Use Undo in the edited tab.");
                        }
                    }
                    self.agent.panel.inline.close();
                }
                AgentUiAction::InlineClose => {
                    self.agent.inline_target = None;
                    if self.agent.active_is_inline {
                        if let Some(run) = &self.agent.active_run {
                            run.cancel();
                        }
                    }
                    self.agent.panel.inline.close();
                }
            }
        }
    }

    fn dispatch_agent_prompt(
        &mut self,
        ctx: &Context,
        text: String,
        attachments: Vec<ContextAttachment>,
        sh: &mut Shared,
    ) {
        self.ensure_agent_loaded(sh.settings);
        if self.agent.active_run.is_some()
            || self.agent.history.is_some()
            || self.agent.panel.discovery.is_some()
            || self.agent.store_workspace != sh.settings.workspace_root
        {
            self.agent.panel.composer = text;
            self.agent.panel.attachments = attachments;
            self.toast("Conversation busy. Your draft is ready to send when loading finishes.");
            return;
        }
        let parsed = parse_prompt(&text, &self.agent.panel.custom_commands);
        if parsed.flags.clear_only {
            self.handle_agent_actions(ctx, vec![AgentUiAction::NewThread], sh);
            return;
        }
        if parsed.flags.compact_only {
            self.handle_agent_actions(ctx, vec![AgentUiAction::CompactThread], sh);
            return;
        }
        if parsed.flags.show_todos_only {
            self.agent.panel.show_todos = true;
            if self.agent.panel.thread.todos.is_empty() {
                self.toast("No active tasks in this thread.");
            }
            return;
        }

        self.agent.history_dirty = true;
        let history = self.agent.panel.thread.messages.clone();
        self.agent.panel.thread.derive_title_from(&text);
        self.agent.panel.thread.updated_unix_secs = now_unix_secs();

        let user_id = self.agent.panel.thread.alloc_id();
        self.agent.panel.thread.messages.push(ChatMessage::user(user_id, text.clone(), attachments.clone()));
        let asst_id = self.agent.panel.thread.alloc_id();
        self.agent.panel.thread.messages.push(ChatMessage::assistant(asst_id));

        let (btx, brx) = mpsc::channel();
        let wake = make_wake(ctx);
        let bridge: Arc<dyn EditorBridge> = Arc::new(WindowEditorBridge { tx: btx, wake: Arc::clone(&wake) });
        self.agent.bridge_rx = Some(brx);

        let editor_summary = self.build_editor_context_summary();
        let cfg = AgentPanelState::config_from_settings(sh.settings);
        let ckpt_id = self.agent.alloc_checkpoint_id();

        self.agent.active_is_inline = false;
        self.agent.panel.running = true;
        self.agent.panel.last_error = None;
        self.agent.panel.status_line = "Starting...".into();
        self.agent.panel.scroll_to_bottom = true;

        self.agent.active_run = Some(start_sidebar_turn(
            cfg,
            history,
            text,
            attachments,
            self.agent.panel.custom_commands.clone(),
            editor_summary,
            ckpt_id,
            bridge,
            wake,
        ));
    }

    fn start_inline_edit_run(&mut self, ctx: &Context, instruction: String, sh: &Shared) {
        if self.agent.active_run.is_some() || self.page.is_some() || !crate::builtins::agent_enabled(sh.settings) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| t.native_doc.is_none()) else { return };
        let buffer = tab.doc.buffer();
        let range = buffer.clamp_range(tab.caret.start..tab.caret.end);
        if range.len() > crate::tab::MAX_INPUT_BYTES {
            self.agent.panel.inline.error = Some("Select less text for an inline edit.".into());
            return;
        }
        let selected = (!range.is_empty()).then(|| buffer.slice_string(range.clone()));
        let start = range.start.saturating_sub(2000);
        let mut end = range.end.saturating_add(2000).min(buffer.len());
        while !buffer.is_char_boundary(end) {
            end += 1;
        }
        let surrounding = buffer.slice_string(start..end);
        self.agent.inline_target = Some((tab.uid, tab.revision, range));
        let lang = Some(tab.format.id().to_owned());

        let cfg = AgentPanelState::config_from_settings(sh.settings);
        self.agent.active_is_inline = true;
        self.agent.panel.inline.running = true;
        self.agent.panel.inline.error = None;
        self.agent.panel.inline.status = "Generating...".into();
        self.agent.active_run = Some(start_inline_edit(cfg, instruction, lang, selected, surrounding, make_wake(ctx)));
    }

    fn insert_agent_text(&mut self, text: &str, limit: usize) {
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| self.page.is_none() && t.native_doc.is_none()) else {
            self.toast("Select an editable text tab first.");
            return;
        };
        let range = tab.doc.buffer().clamp_range(tab.caret.start..tab.caret.end);
        tab.set_edit_budget(limit);
        if !tab.apply_extension_edit(range, text) {
            self.toast("Insertion exceeded the document memory budget.");
        }
    }

    fn revert_agent_checkpoint(&mut self, ckpt_id: u64, limit: usize) {
        let Some(mut ckpt) = self.agent.checkpoints.take(ckpt_id) else {
            self.toast("Checkpoint is no longer in memory.");
            return;
        };
        let tab_count = ckpt.tabs.len();
        match self.restore_agent_changes(&mut ckpt, limit) {
            Ok(file_count) => {
                self.agent.panel.live_checkpoints.remove(&ckpt_id);
                for msg in &mut self.agent.panel.thread.messages {
                    if msg.checkpoint_id == Some(ckpt_id) {
                        msg.reverted = true;
                    }
                }
                self.agent.history_dirty = true;
                self.start_history_job(Operation::Save);
                self.toast(format!("Reverted turn ({file_count} file(s), {tab_count} tab(s))."));
            }
            Err(e) => {
                self.agent.checkpoints.push(ckpt);
                self.toast(e);
            }
        }
    }

    fn restore_agent_changes(
        &mut self,
        ckpt: &mut agent::TurnCheckpoint,
        mut remaining: usize,
    ) -> Result<usize, String> {
        if self.has_save_pending() {
            return Err("Wait for the current save before reverting.".into());
        }
        // Preflight every tab before touching disk. Undo can pin removed
        // text, so don't spend a shrink as free space in another tab.
        for (&id, snap) in &ckpt.tabs {
            if id != snap.tab_id {
                return Err("The tab checkpoint is invalid.".into());
            }
            let tab = self
                .tabs
                .iter_mut()
                .find(|tab| tab.uid == snap.tab_id)
                .ok_or("A tab from the turn has closed. Revert stopped.")?;
            if tab.revision != snap.revision || (snap.created_during_turn && tab.path().is_some()) {
                return Err("A tab changed after the turn. Revert stopped to protect your edits.".into());
            }
            let current = tab.doc.buffer().len();
            let restored = snap.before_text.len();
            tab.set_edit_budget(remaining);
            if !tab.allows_input(restored, current) {
                return Err("The original tab no longer fits the edit budget.".into());
            }
            remaining = remaining.saturating_sub(restored.saturating_sub(current));
        }
        if ckpt.disk_paths().any(|path| !matches!(self.agent_path_tab(path), Ok(None))) {
            return Err("Close the affected file tabs before reverting disk changes.".into());
        }
        let count = ckpt.revert_disk_files().map_err(|e| e.user_message())?;
        while let Some((&id, snap)) = ckpt.tabs.first_key_value() {
            let index = self.tabs.iter().position(|tab| tab.uid == id).ok_or("A tab from this turn is missing.")?;
            if snap.created_during_turn && self.tabs.len() > 1 {
                self.remove_tab(index);
            } else {
                let tab = &mut self.tabs[index];
                let original = snap.before_text.slice_string(0..snap.before_text.len());
                if !tab.apply_extension_edit(0..tab.doc.buffer().len(), &original) {
                    return Err("Tab restore interrupted. Check the edit budget and retry.".into());
                }
                if snap.created_during_turn {
                    tab.doc.mark_saved();
                }
            }
            ckpt.tabs.pop_first();
        }
        Ok(count)
    }

    fn build_editor_context_summary(&self) -> EditorContextSummary {
        let active = self.tabs.get(self.active);
        EditorContextSummary {
            active_title: active.map(Tab::title),
            active_path: active.and_then(|t| t.path().map(|p| p.display().to_string())),
            active_language: active.map(|t| t.format.id().to_owned()),
            open_tab_titles: self.tabs.iter().map(Tab::title).collect(),
        }
    }

    fn agent_path_tab(&self, path: &Path) -> Result<Option<usize>, String> {
        let wanted = app_io::files::canonicalize_or_clean(path);
        for (idx, tab) in self.tabs.iter().enumerate() {
            let Some(open) = tab.path() else { continue };
            let open = app_io::files::canonicalize_or_clean(open);
            if open == wanted {
                return Ok(Some(idx));
            }
            // Canonicalization cannot normalize the case of a deleted file.
            // Refuse to guess which tab to mutate on a case-sensitive volume.
            #[cfg(windows)]
            if open.to_string_lossy().to_lowercase().replace('/', "\\")
                == wanted.to_string_lossy().to_lowercase().replace('/', "\\")
            {
                return Err("A tab has the same path with different casing. Use its exact name.".into());
            }
        }
        Ok(None)
    }

    fn handle_bridge_request(&mut self, req: BridgeRequest, limit: usize) -> BridgeResponse {
        match req {
            BridgeRequest::ListTabs => {
                let list = self.tabs.iter().enumerate().map(|(i, t)| tab_info(t, i == self.active)).collect();
                BridgeResponse::Tabs(Ok(list))
            }
            BridgeRequest::ReadTab { tab_id } => {
                let idx = match tab_id {
                    Some(id) => self.tabs.iter().position(|t| t.uid == id),
                    None => Some(self.active),
                };
                let res = idx
                    .and_then(|i| self.tabs.get(i).map(|t| read_tab_snapshot(t, i == self.active)))
                    .ok_or_else(|| "Requested tab is not open".to_owned());
                BridgeResponse::Read(res)
            }
            BridgeRequest::ReadOpenPath(path) => {
                let res = self
                    .agent_path_tab(&path)
                    .map(|found| found.map(|i| read_tab_snapshot(&self.tabs[i], i == self.active)));
                BridgeResponse::OptRead(res)
            }
            BridgeRequest::EditTab { tab_id, op, budget } => {
                let idx = match tab_id {
                    Some(id) => self.tabs.iter().position(|t| t.uid == id),
                    None => Some(self.active),
                };
                let res = match idx.and_then(|i| self.tabs.get_mut(i)) {
                    Some(tab) => apply_tab_edit(tab, op, budget, limit),
                    None => Err("Requested tab is not open".into()),
                };
                BridgeResponse::Edit(res)
            }
            BridgeRequest::EditOpenPath { path, op, budget } => {
                let idx = match self.agent_path_tab(&path) {
                    Ok(idx) => idx,
                    Err(e) => return BridgeResponse::OptEdit(Err(e)),
                };
                let res = match idx.and_then(|i| self.tabs.get_mut(i)) {
                    Some(tab) => apply_tab_edit(tab, op, budget, limit).map(Some),
                    None => Ok(None),
                };
                BridgeResponse::OptEdit(res)
            }
            BridgeRequest::CreateTab { title, content } => {
                let tab = match self.open_scratch(&content, limit) {
                    Ok(tab) => tab,
                    Err(err) => return BridgeResponse::Created(Err(err.into())),
                };
                // The generated document has no on-disk copy. Protect it on close and in recovery.
                if !content.is_empty() {
                    tab.doc.history.forget(true);
                }
                if let Some(hint) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let head = &content[..content.floor_char_boundary(4096)];
                    tab.format = formats::registry::detect(Some(Path::new(hint)), head);
                }
                BridgeResponse::Created(Ok(tab_info(tab, true)))
            }
        }
    }

    // ---- Command palette & shortcut entry points ----

    pub(super) fn run_agent_toggle(&mut self, sh: &mut Shared) {
        if !crate::builtins::agent_enabled(sh.settings) {
            self.toast(agent_disabled_toast("Enable Gemini Agent in Extensions to use the agent panel."));
            return;
        }
        match sh.settings.dock_slot_for("agent") {
            app_io::settings::DockSlot::Secondary => {
                if sh.settings.show_secondary_sidebar && self.secondary_view == "agent" {
                    sh.settings.show_secondary_sidebar = false;
                } else {
                    sh.settings.show_secondary_sidebar = true;
                    self.secondary_view = std::borrow::Cow::Borrowed("agent");
                    self.agent.panel.focus_composer = true;
                }
            }
            app_io::settings::DockSlot::Primary => {
                if sh.settings.show_sidebar && self.primary_override.as_deref() == Some("agent") {
                    sh.settings.show_sidebar = false;
                } else {
                    sh.settings.show_sidebar = true;
                    self.primary_override = Some(std::borrow::Cow::Borrowed("agent"));
                    self.agent.panel.focus_composer = true;
                }
            }
            app_io::settings::DockSlot::Bottom => {
                if sh.settings.show_bottom_panel && self.bottom_view == "agent" {
                    sh.settings.show_bottom_panel = false;
                } else {
                    sh.settings.show_bottom_panel = true;
                    self.bottom_view = std::borrow::Cow::Borrowed("agent");
                    self.agent.panel.focus_composer = true;
                }
            }
        }
    }

    pub(super) fn reveal_agent_dock(&mut self, sh: &mut Shared) {
        match sh.settings.dock_slot_for("agent") {
            app_io::settings::DockSlot::Secondary => {
                sh.settings.show_secondary_sidebar = true;
                self.secondary_view = std::borrow::Cow::Borrowed("agent");
            }
            app_io::settings::DockSlot::Primary => {
                sh.settings.show_sidebar = true;
                self.primary_override = Some(std::borrow::Cow::Borrowed("agent"));
            }
            app_io::settings::DockSlot::Bottom => {
                sh.settings.show_bottom_panel = true;
                self.bottom_view = std::borrow::Cow::Borrowed("agent");
            }
        }
    }

    pub(super) fn run_agent_inline_edit(&mut self, sh: &mut Shared) {
        if !crate::builtins::agent_enabled(sh.settings) {
            self.toast(agent_disabled_toast("Enable Gemini Agent in Extensions to use inline edit."));
            return;
        }
        if self.page.is_some() {
            self.toast("Open a document tab to use Agent Inline Edit.");
            return;
        }
        let has_sel = self.tabs.get(self.active).is_some_and(|t| t.caret.start != t.caret.end);
        self.agent.panel.inline.open_for(has_sel, None);
    }

    pub(super) fn run_agent_new_thread(&mut self, sh: &mut Shared) {
        if !crate::builtins::agent_enabled(sh.settings) {
            return;
        }
        self.reveal_agent_dock(sh);
        if !self.agent.panel.loaded {
            self.agent.panel.loaded = true;
            self.agent.store_workspace = sh.settings.workspace_root.clone();
            self.refresh_agent_auth_status(sh.settings);
        }
        if self.agent.store_workspace == sh.settings.workspace_root {
            self.start_history_job(Operation::New);
        }
    }

    pub(super) fn run_agent_quick_prompt(&mut self, slash_cmd: &str, auto_send: bool, sh: &mut Shared) {
        if !crate::builtins::agent_enabled(sh.settings) {
            self.toast(agent_disabled_toast("Enable Gemini Agent in Extensions to use agent actions."));
            return;
        }
        self.reveal_agent_dock(sh);
        self.ensure_agent_loaded(sh.settings);
        if self.agent.store_workspace != sh.settings.workspace_root {
            return;
        }
        let mut atts = Vec::new();
        if let Some(hint) = self.active_tab_hint() {
            if let Some(selection) = self.selection_attachment(&hint) {
                atts.push(selection);
            } else {
                atts.push(ContextAttachment::ActiveDocument {
                    tab_id: hint.tab_id,
                    revision: hint.revision,
                    title: hint.title,
                    path: hint.path,
                    char_count: hint.char_count,
                });
            }
        }
        if auto_send {
            if let Some(ctx) = self.open_jobs.context.clone() {
                self.dispatch_agent_prompt(&ctx, slash_cmd.to_owned(), atts, sh);
                return;
            }
        }
        self.agent.panel.attachments = atts;
        self.agent.panel.composer = format!("{slash_cmd} ");
        self.agent.panel.focus_composer = true;
    }
}

fn join_delta(pending: &mut Option<AgentEvent>, next: &AgentEvent) -> bool {
    match (pending, next) {
        (Some(AgentEvent::TextDelta(a)), AgentEvent::TextDelta(b))
        | (Some(AgentEvent::ThoughtDelta(a)), AgentEvent::ThoughtDelta(b))
            if a.len().saturating_add(b.len()) <= 64 * 1024 =>
        {
            a.push_str(b);
            true
        }
        _ => false,
    }
}

fn make_wake(ctx: &Context) -> Arc<dyn Fn() + Send + Sync> {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

fn tab_info(tab: &Tab, active: bool) -> OpenTabInfo {
    OpenTabInfo {
        tab_id: tab.uid,
        revision: tab.revision,
        title: tab.title(),
        path: tab.path().map(Path::to_path_buf),
        language: tab.format.id().to_owned(),
        line_count: tab.doc.buffer().len_lines().max(1),
        char_count: tab.doc.buffer().len_chars(),
        dirty: tab.is_dirty(),
        active,
    }
}

fn selection_range(tab: &Tab) -> Option<std::ops::Range<usize>> {
    let buf = tab.doc.buffer();
    let s = tab.caret.start.min(tab.caret.end);
    let e = tab.caret.start.max(tab.caret.end);
    (s < e && buf.is_char_boundary(s) && buf.is_char_boundary(e)).then_some(s..e)
}

fn read_tab_snapshot(tab: &Tab, active: bool) -> TabReadResult {
    TabReadResult {
        tab: tab_info(tab, active),
        buffer: tab.doc.buffer().clone(),
        selection: selection_range(tab),
        caret: tab.caret.end,
    }
}

fn apply_tab_edit(
    tab: &mut Tab,
    op: TabEditOp,
    budget: SnapshotBudget,
    limit: usize,
) -> Result<TabEditOutcome, String> {
    tab.set_edit_budget(limit);
    let len = tab.doc.buffer().len();
    budget.check_approval(tab.uid, tab.revision, tab.caret.end, selection_range(tab))?;
    budget.check(tab.uid, tab.revision, len)?;
    if len > crate::tab::MAX_INPUT_BYTES {
        return Err("Tab is too large for a reversible edit.".into());
    }
    let snapshot = tab.doc.buffer().clone();
    let revision = tab.revision;
    let (range, replacement) = match op {
        TabEditOp::ReplaceSelection { new_text } => (snapshot.clamp_range(tab.caret.start..tab.caret.end), new_text),
        TabEditOp::InsertAtCaret { new_text } => (tab.caret.end..tab.caret.end, new_text),
        other => (0..len, agent::tools::editor::apply_edit_op_to_string(&tab.text(), &other)?),
    };
    if !tab.apply_extension_edit(range, &replacement) {
        return Err("The edit is no longer valid or exceeds the document budget.".into());
    }
    let changed = revision != tab.revision;
    let diff = agent::tools::editor::buffer_diff_preview(&snapshot, tab.doc.buffer());
    Ok(TabEditOutcome {
        tab_id: tab.uid,
        revision: tab.revision,
        title: tab.title(),
        before_text: snapshot,
        unified_diff: diff,
        changed,
    })
}

fn agent_disabled_toast(fallback: &'static str) -> &'static str {
    if app_io::Settings::is_builtin_locked_disabled("drin.agent") {
        "Gemini Agent is disabled and locked."
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabling_agent_in_another_window_closes_inline_prompt() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        w.agent.panel.inline.open_for(false, None);
        w.agent.inline_target = Some((1, 1, 0..0));
        w.agent.active_is_inline = true;
        let mut sh = Shared {
            settings: &mut app_io::Settings::default(),
            spawn: &mut Vec::new(),
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        w.poll_agent(&Context::default(), &mut sh);
        assert!(!w.agent.panel.inline.open);
        assert!(w.agent.inline_target.is_none());
        assert!(!w.agent.active_is_inline);
    }

    #[test]
    fn inline_result_checks_current_memory_and_does_not_offer_undo_for_unchanged_text() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        w.page = None;
        w.tab_mut().set_edit_budget(1024);
        let mut sh = Shared {
            settings: &mut app_io::Settings::default(),
            spawn: &mut Vec::new(),
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: super::super::files::DOCUMENT_BUDGET,
        };
        let result = || AgentEvent::InlineResult { replacement: "text".into(), summary: "edited".into() };
        w.agent.inline_target = Some((w.tab().uid, w.tab().revision, 0..0));
        w.apply_agent_event(result(), &mut sh);
        assert!(w.tab().text().is_empty());
        assert!(w.agent.inline_target.is_none());
        sh.other_document_bytes = 0;
        w.agent.inline_target = Some((w.tab().uid, w.tab().revision, 0..0));
        w.apply_agent_event(result(), &mut sh);
        assert_eq!(w.tab().text(), "text");
        assert!(w.agent.inline_target.is_some());
        w.agent.inline_target = Some((w.tab().uid, w.tab().revision, 0..4));
        w.apply_agent_event(result(), &mut sh);
        assert!(w.agent.inline_target.is_none());
        assert!(w.agent.panel.inline.applied_summary.is_none());
    }

    #[test]
    fn revert_preflights_cumulative_growth_and_refreshes_inactive_tab_limits() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        w.tabs = vec![Tab::untitled(1), Tab::untitled(2)];
        let mut ckpt = agent::TurnCheckpoint::new(1);
        for tab in &mut w.tabs {
            tab.set_edit_budget(1024);
            ckpt.tabs.insert(
                tab.uid,
                agent::TabSnapshot {
                    tab_id: tab.uid,
                    revision: tab.revision,
                    created_during_turn: false,
                    before_text: editor_core::Buffer::from_text("1234"),
                },
            );
        }
        assert!(w.restore_agent_changes(&mut ckpt, 7).is_err());
        assert_eq!(ckpt.tabs.len(), 2);
        for tab in &mut w.tabs {
            assert!(tab.text().is_empty());
            tab.set_edit_budget(0);
        }
        w.restore_agent_changes(&mut ckpt, 8).unwrap();
        assert!(w.tabs.iter().all(|t| t.text() == "1234"));
    }

    #[test]
    fn insert_requires_visible_tab_and_fresh_budget_and_sole_created_tab_reverts_cleanly() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        w.tabs = vec![Tab::untitled(1)];
        w.insert_agent_text("hidden", 1024);
        assert!(w.tab().text().is_empty());
        w.page = None;
        w.tab_mut().set_edit_budget(1024);
        w.insert_agent_text("text", 3);
        assert!(w.tab().text().is_empty());
        w.insert_agent_text("text", 4);
        assert_eq!(w.tab().text(), "text");
        let mut ckpt = agent::TurnCheckpoint::new(1);
        ckpt.record_tab_created(w.tab().uid, w.tab().revision);
        w.restore_agent_changes(&mut ckpt, 0).unwrap();
        assert!(w.tab().text().is_empty());
        assert!(!w.tab().is_dirty());
    }

    #[test]
    fn generated_tabs_respect_admission_and_require_a_close_decision() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        let create = || BridgeRequest::CreateTab { title: None, content: "generated".into() };
        assert!(matches!(w.handle_bridge_request(create(), 2), BridgeResponse::Created(Err(_))));
        assert_eq!(w.tabs.len(), 1);
        assert!(matches!(w.handle_bridge_request(create(), 1 << 20), BridgeResponse::Created(Ok(_))));
        assert!(w.tab().is_dirty());
        assert_eq!(w.tab().text(), "generated");
        while w.tabs.len() < super::super::files::MAX_LOADED_TABS {
            w.tabs.push(Tab::untitled(1));
        }
        assert!(matches!(w.handle_bridge_request(create(), 1 << 20), BridgeResponse::Created(Err(_))));
    }

    #[test]
    fn revert_preserves_changes_to_a_new_tab_and_retains_the_checkpoint() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        w.tabs = vec![Tab::untitled(1), Tab::untitled(2)];
        w.active = 1;
        let mut checkpoint = agent::TurnCheckpoint::new(1);
        checkpoint.record_tab_created(w.tab().uid, w.tab().revision);
        w.agent.checkpoints.push(checkpoint);
        w.tab_mut().replace_text("my edits");
        w.revert_agent_checkpoint(1, usize::MAX);
        assert!(w.agent.checkpoints.contains(1));
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.tab().text(), "my edits");
    }

    #[test]
    fn selection_materializes_only_on_matching_revision() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("test", "test", [1100., 750.]));
        w.tabs = vec![Tab::untitled(1)];
        w.page = None;
        let text = "é\n界".repeat(10000);
        w.tab_mut().replace_text(&text);
        w.tab_mut().caret.start = text.len();
        w.tab_mut().caret.end = 0;
        let hint = w.active_tab_hint().unwrap();
        assert_eq!(hint.char_count, text.chars().count());
        let Some(ContextAttachment::Selection { text: got, start_line, end_line, .. }) = w.selection_attachment(&hint)
        else {
            panic!("missing selection")
        };
        assert_eq!(got, text);
        assert_eq!((start_line, end_line), (1, 10001));
        w.tab_mut().replace_text("after");
        assert!(w.selection_attachment(&hint).is_none());
    }

    #[test]
    fn adjacent_deltas_respect_type_order_and_byte_budget() {
        let mut pending = Some(AgentEvent::TextDelta("x".repeat(65533)));
        assert!(join_delta(&mut pending, &AgentEvent::TextDelta("界".into())));
        assert!(!join_delta(&mut pending, &AgentEvent::TextDelta("y".into())));
        assert!(!join_delta(&mut pending, &AgentEvent::ThoughtDelta("n".into())));
        assert!(!join_delta(&mut pending, &AgentEvent::RunError("stop".into())));
    }
}
