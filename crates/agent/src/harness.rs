//! Main background agent harness loop, interactive pause/resume gates (`Approval`, `Plan`, `Ask`),
//! `Ctrl+K` inline edit runner, thread compaction, and model refresh.

use crate::{
    backend::{
        gemini_acp::{run_acp_turn, AcpHost},
        gemini_api::GeminiApiBackend,
        AgentBackend, StreamDelta, ToolOutput, TurnMessage, TurnRequest,
    },
    checkpoint::TurnCheckpoint,
    error::AgentError,
    instructions::{build_inline_prompt, build_system_prompt, EditorContextSummary},
    slash::{parse_prompt, OrchestrationMode, SlashCommandDef, WorkflowFlags},
    store::load_api_key,
    swarm::{api_worker_factory, format_outcomes_for_coordinator, parse_worker_specs, run_workers},
    tools::{self, editor::EditorBridge},
    types::{
        AgentConfig, AgentEvent, ApprovalDecision, ApprovalMode, BackendKind, ChatMessage, ContextAttachment,
        MessageRole, PlanDecision, TodoItem, TodoStatus, TokenUsage, ToolCallRecord, ToolCallStatus, UserAnswer,
    },
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const DELTA_WAKE_INTERVAL: Duration = Duration::from_millis(16);

/// Interactive replies sent from the UI thread back to a paused worker run.
#[derive(Debug, Clone)]
pub enum UserReply {
    Approval(ApprovalDecision),
    Plan(PlanDecision),
    Answer(UserAnswer),
}

/// Handle to one active background run (dropped/cancelled on Stop, disable, or window close).
pub struct ActiveRun {
    pub events: Receiver<AgentEvent>,
    pub replies: Sender<UserReply>,
    pub cancel: Arc<AtomicBool>,
    pub completed_checkpoint: Arc<Mutex<Option<TurnCheckpoint>>>,
}

impl ActiveRun {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn send_approval(&self, decision: ApprovalDecision) {
        let _ = self.replies.send(UserReply::Approval(decision));
    }

    pub fn send_plan_decision(&self, decision: PlanDecision) {
        let _ = self.replies.send(UserReply::Plan(decision));
    }

    pub fn send_answer(&self, answer: UserAnswer) {
        let _ = self.replies.send(UserReply::Answer(answer));
    }

    pub fn take_checkpoint(&self) -> Option<TurnCheckpoint> {
        self.completed_checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

/// Starts a full sidebar agent turn on one dedicated background thread (zero idle thread pool).
#[allow(clippy::too_many_arguments)]
pub fn start_sidebar_turn(
    config: AgentConfig,
    history: Vec<ChatMessage>,
    prompt: String,
    attachments: Vec<ContextAttachment>,
    custom_commands: Vec<SlashCommandDef>,
    editor_summary: EditorContextSummary,
    checkpoint_id: u64,
    bridge: Arc<dyn EditorBridge>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> ActiveRun {
    let (ev_tx, ev_rx) = mpsc::sync_channel(64);
    let (rep_tx, rep_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let completed_checkpoint = Arc::new(Mutex::new(None));
    let ckpt_bg = Arc::clone(&completed_checkpoint);

    let _ = thread::Builder::new().name("drin-agent".into()).spawn(move || {
        let emitter = CoalescedEmitter::new(ev_tx, wake);
        let parsed = parse_prompt(&prompt, &custom_commands);
        let mut effective_config = config;
        if parsed.flags.forces_thinking() {
            effective_config.thinking = true;
        }
        let system_prompt = build_system_prompt(&effective_config, &parsed.flags, &editor_summary);
        let checkpoint = Mutex::new(TurnCheckpoint::new(checkpoint_id));
        let user_text = match assemble_user_turn(
            &parsed.body,
            &attachments,
            &*bridge,
            effective_config.workspace_root.as_deref(),
        ) {
            Ok(text) => text,
            Err(reason) => {
                emitter.emit(AgentEvent::RunError(reason));
                return;
            }
        };

        let result = match effective_config.backend {
            BackendKind::GeminiApi => {
                let (api_key, _) = load_api_key(None);
                match api_key {
                    Some(key) => {
                        let mut backend = GeminiApiBackend::new(key.clone());
                        let factory = api_worker_factory(key);
                        run_native_loop(
                            &mut backend,
                            &effective_config,
                            &parsed.flags,
                            &system_prompt,
                            &history,
                            &user_text,
                            &*bridge,
                            &checkpoint,
                            &cancel_bg,
                            &rep_rx,
                            &|ev| emitter.emit(ev),
                            &factory,
                        )
                    }
                    None => Err(AgentError::MissingApiKey),
                }
            }
            BackendKind::GeminiAcp => run_acp_sidebar_turn(
                &effective_config,
                &parsed.flags,
                &system_prompt,
                &user_text,
                &*bridge,
                &checkpoint,
                &cancel_bg,
                &rep_rx,
                &|ev| emitter.emit(ev),
            ),
        };

        let saved_ckpt = checkpoint.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        let ckpt_id = if saved_ckpt.is_empty() {
            None
        } else {
            let summary = saved_ckpt.summary();
            let id = saved_ckpt.id;
            *ckpt_bg.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(saved_ckpt);
            emitter.emit(AgentEvent::CheckpointRecorded { checkpoint_id: id, summary });
            Some(id)
        };

        match result {
            Ok(usage) => emitter.emit(AgentEvent::RunFinished { usage, checkpoint_id: ckpt_id }),
            Err(AgentError::Cancelled) => emitter.emit(AgentEvent::RunError("Cancelled.".into())),
            Err(e) => emitter.emit(AgentEvent::RunError(e.user_message())),
        }
    });

    ActiveRun { events: ev_rx, replies: rep_tx, cancel, completed_checkpoint }
}

/// Starts a fast `Ctrl+K` inline edit turn for the active selection or caret.
#[allow(clippy::too_many_arguments)]
pub fn start_inline_edit(
    config: AgentConfig,
    instruction: String,
    language: Option<String>,
    selected_text: Option<String>,
    surrounding_context: String,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> ActiveRun {
    let (ev_tx, ev_rx) = mpsc::sync_channel(64);
    let (rep_tx, _rep_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let completed_checkpoint = Arc::new(Mutex::new(None));

    let _ = thread::Builder::new().name("drin-agent-inline".into()).spawn(move || {
        let emitter = CoalescedEmitter::new(ev_tx, wake);
        let res: Result<(String, TokenUsage), AgentError> = match config.backend {
            BackendKind::GeminiApi => match load_api_key(None).0 {
                Some(key) => {
                    let mut backend = GeminiApiBackend::new(key);
                    run_inline_edit_with_backend(
                        &mut backend,
                        &config.model,
                        &instruction,
                        language.as_deref(),
                        selected_text.as_deref(),
                        &surrounding_context,
                        &cancel_bg,
                        &|ev| emitter.emit(ev),
                    )
                }
                None => Err(AgentError::MissingApiKey),
            },
            BackendKind::GeminiAcp => {
                let (sys, prompt) = build_inline_messages(
                    &instruction,
                    language.as_deref(),
                    selected_text.as_deref(),
                    &surrounding_context,
                );
                emitter.emit(AgentEvent::StatusLine("Generating inline edit...".into()));
                let full = format!("{sys}\n\n{prompt}");
                let fallback = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                let cwd = config.workspace_root.as_deref().unwrap_or(&fallback);
                let mut host = InlineAcpHost;
                run_acp_turn(
                    &config.gemini_cli_path,
                    &config.model,
                    cwd,
                    &full,
                    ApprovalMode::Ask,
                    &cancel_bg,
                    &mut host,
                )
                .map(|t| (strip_outer_fences(&t), TokenUsage::default()))
            }
        };

        match res {
            Ok((replacement, usage)) => {
                emitter.emit(AgentEvent::InlineResult {
                    replacement,
                    summary: format!("Applied inline edit: {}", tools::editor::truncate_utf8(&instruction, 48)),
                });
                emitter.emit(AgentEvent::RunFinished { usage, checkpoint_id: None });
            }
            Err(AgentError::Cancelled) => emitter.emit(AgentEvent::RunError("Cancelled.".into())),
            Err(e) => emitter.emit(AgentEvent::RunError(e.user_message())),
        }
    });

    ActiveRun { events: ev_rx, replies: rep_tx, cancel, completed_checkpoint }
}

fn build_inline_messages(
    instruction: &str,
    language: Option<&str>,
    selected_text: Option<&str>,
    surrounding_context: &str,
) -> (String, String) {
    let has_sel = selected_text.is_some_and(|s| !s.is_empty());
    let sys = build_inline_prompt(language, has_sel);
    let mut prompt = format!("Instruction: {}\n\n", instruction.trim());
    if let Some(sel) = selected_text {
        if !sel.is_empty() {
            prompt.push_str("Selected text to replace:\n```\n");
            prompt.push_str(sel);
            prompt.push_str("\n```\n\n");
        }
    }
    if !surrounding_context.is_empty() {
        prompt.push_str("Surrounding document context (for reference only):\n```\n");
        prompt.push_str(surrounding_context);
        prompt.push_str("\n```\n");
    }
    (sys, prompt)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_inline_edit_with_backend(
    backend: &mut dyn AgentBackend,
    model: &str,
    instruction: &str,
    language: Option<&str>,
    selected_text: Option<&str>,
    surrounding_context: &str,
    cancel: &AtomicBool,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
) -> Result<(String, TokenUsage), AgentError> {
    let (sys, prompt) = build_inline_messages(instruction, language, selected_text, surrounding_context);
    emit(AgentEvent::StatusLine("Generating inline edit...".into()));
    let req = TurnRequest {
        model: model.to_owned(),
        system_prompt: sys,
        messages: vec![TurnMessage::User(prompt)],
        tools: Vec::new(),
        thinking: false,
        search_grounding: false,
        temperature: Some(0.2),
    };
    backend
        .stream_turn(&req, cancel, &mut |d| {
            if let StreamDelta::Text(_) = d {
                emit(AgentEvent::StatusLine("Streaming inline edit...".into()));
            }
        })
        .map(|r| (strip_outer_fences(&r.text), r.usage))
}

/// Summarizes older turns in a long conversation into one compact summary block.
pub fn start_compact_thread(
    config: AgentConfig,
    messages: Vec<ChatMessage>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> ActiveRun {
    let (ev_tx, ev_rx) = mpsc::sync_channel(64);
    let (rep_tx, _rep_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let completed_checkpoint = Arc::new(Mutex::new(None));

    let _ = thread::Builder::new().name("drin-agent-compact".into()).spawn(move || {
        let emitter = CoalescedEmitter::new(ev_tx, wake);
        let Some((keep_tail, prompt)) = build_compact_prompt(&messages) else {
            emitter.emit(AgentEvent::RunError("Thread is already short; nothing to compact.".into()));
            return;
        };
        emitter.emit(AgentEvent::StatusLine("Compacting thread...".into()));
        let res: Result<String, AgentError> = match config.backend {
            BackendKind::GeminiApi => match load_api_key(None).0 {
                Some(key) => {
                    let mut backend = GeminiApiBackend::new(key);
                    run_compact_with_backend(&mut backend, &config.model, &messages, &cancel_bg).map(|(s, _)| s)
                }
                None => Err(AgentError::MissingApiKey),
            },
            BackendKind::GeminiAcp => {
                let fallback = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                let cwd = config.workspace_root.as_deref().unwrap_or(&fallback);
                let mut host = InlineAcpHost;
                run_acp_turn(
                    &config.gemini_cli_path,
                    &config.model,
                    cwd,
                    &prompt,
                    ApprovalMode::Ask,
                    &cancel_bg,
                    &mut host,
                )
            }
        };

        match res {
            Ok(summary_text) => {
                emitter.emit(AgentEvent::ThreadCompacted { summary_text, kept_tail: keep_tail });
                emitter.emit(AgentEvent::RunFinished { usage: TokenUsage::default(), checkpoint_id: None });
            }
            Err(e) => emitter.emit(AgentEvent::RunError(e.user_message())),
        }
    });

    ActiveRun { events: ev_rx, replies: rep_tx, cancel, completed_checkpoint }
}

fn build_compact_prompt(messages: &[ChatMessage]) -> Option<(usize, String)> {
    let keep_tail = 4usize;
    if messages.len() <= keep_tail {
        return None;
    }
    let split = messages.len() - keep_tail;
    let mut transcript = String::new();
    for m in &messages[..split] {
        let role = match m.role {
            MessageRole::User => "User",
            MessageRole::Assistant => "Assistant",
            MessageRole::SystemSummary => "Prior Summary",
        };
        transcript.push_str(&format!("[{role}]: {}\n\n", tools::editor::truncate_utf8(&m.text, 2000)));
    }
    let prompt = format!(
        "Summarize this earlier conversation concisely so we can continue without losing key decisions, file paths, constraints, or open todos:\n\n{transcript}"
    );
    Some((keep_tail, prompt))
}

pub(crate) fn run_compact_with_backend(
    backend: &mut dyn AgentBackend,
    model: &str,
    messages: &[ChatMessage],
    cancel: &AtomicBool,
) -> Result<(String, usize), AgentError> {
    let Some((keep_tail, prompt)) = build_compact_prompt(messages) else {
        return Err(AgentError::Config("Thread is already short; nothing to compact.".into()));
    };
    let req = TurnRequest {
        model: model.to_owned(),
        system_prompt: "Produce a tight bulleted summary preserving decisions, exact file paths, and open tasks."
            .into(),
        messages: vec![TurnMessage::User(prompt)],
        tools: Vec::new(),
        thinking: false,
        search_grounding: false,
        temperature: Some(0.1),
    };
    let text = backend.stream_turn(&req, cancel, &mut |_| {})?.text;
    Ok((text, keep_tail))
}

/// Fetches the live Gemini models list on a background thread without blocking the UI.
pub fn start_refresh_models(wake: Arc<dyn Fn() + Send + Sync>) -> ActiveRun {
    let (ev_tx, ev_rx) = mpsc::sync_channel(64);
    let (rep_tx, _rep_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let completed_checkpoint = Arc::new(Mutex::new(None));

    let _ = thread::Builder::new().name("drin-agent-models".into()).spawn(move || {
        let emitter = CoalescedEmitter::new(ev_tx, wake);
        match load_api_key(None).0 {
            Some(key) => {
                let mut backend = GeminiApiBackend::new(key);
                match backend.list_models(&cancel_bg) {
                    Ok(models) => {
                        emitter.emit(AgentEvent::ModelsListed(models));
                        emitter.emit(AgentEvent::RunFinished { usage: TokenUsage::default(), checkpoint_id: None });
                    }
                    Err(e) => emitter.emit(AgentEvent::RunError(e.user_message())),
                }
            }
            None => emitter.emit(AgentEvent::RunError(AgentError::MissingApiKey.user_message())),
        }
    });

    ActiveRun { events: ev_rx, replies: rep_tx, cancel, completed_checkpoint }
}

/// Installs `@google/gemini-cli` (and Node.js LTS via winget/Homebrew first if needed) on a background thread.
pub fn start_install_google_cli(override_path: String, wake: Arc<dyn Fn() + Send + Sync>) -> ActiveRun {
    let (ev_tx, ev_rx) = mpsc::sync_channel(64);
    let (rep_tx, _rep_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let completed_checkpoint = Arc::new(Mutex::new(None));

    let _ = thread::Builder::new().name("drin-agent-setup".into()).spawn(move || {
        let emitter = CoalescedEmitter::new(ev_tx, wake);
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let state = crate::backend::gemini_acp::detect_google_cli_state(&override_path);

        let result: Result<String, String> = match state {
            crate::backend::gemini_acp::GoogleCliState::SignedIn { .. }
            | crate::backend::gemini_acp::GoogleCliState::InstalledNeedsLogin { .. } => {
                Ok("Gemini CLI is already installed.".into())
            }
            crate::backend::gemini_acp::GoogleCliState::MissingCliCanInstall { npm_path } => {
                emitter.emit(AgentEvent::StatusLine("Installing @google/gemini-cli via npm...".into()));
                #[cfg(windows)]
                let cmd = format!("& '{}' install -g @google/gemini-cli", npm_path.display());
                #[cfg(not(windows))]
                let cmd = format!("'{}' install -g @google/gemini-cli", npm_path.display());
                match tools::shell::run_shell_command(&cmd, &cwd, Some(120), &cancel_bg) {
                    Ok(out) if out.exit_code == 0 => Ok("Installed Gemini CLI. Click Sign in with Google next.".into()),
                    Ok(out) => Err(format!("npm install failed (exit {}): {}", out.exit_code, tools::editor::truncate_utf8(&out.stderr, 300))),
                    Err(e) => Err(e),
                }
            }
            crate::backend::gemini_acp::GoogleCliState::MissingNodeCanBootstrap { manager } => {
                if manager == "winget" {
                    emitter.emit(AgentEvent::StatusLine("Installing Node.js LTS via winget (1/2)...".into()));
                    let node_cmd = "winget install -e --id OpenJS.NodeJS.LTS --accept-source-agreements --accept-package-agreements";
                    match tools::shell::run_shell_command(node_cmd, &cwd, Some(120), &cancel_bg) {
                        Ok(out) if out.exit_code == 0 || crate::backend::gemini_acp::find_npm().is_some() => {
                            emitter.emit(AgentEvent::StatusLine("Installing @google/gemini-cli via npm (2/2)...".into()));
                            let npm = crate::backend::gemini_acp::find_npm()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| r"C:\Program Files\nodejs\npm.cmd".into());
                            let cli_cmd = format!("& '{npm}' install -g @google/gemini-cli");
                            match tools::shell::run_shell_command(&cli_cmd, &cwd, Some(120), &cancel_bg) {
                                Ok(o2) if o2.exit_code == 0 => Ok("Installed Node.js & Gemini CLI. Click Sign in with Google next.".into()),
                                Ok(o2) => Err(format!("Gemini CLI install failed (exit {}): {}", o2.exit_code, tools::editor::truncate_utf8(&o2.stderr, 300))),
                                Err(e) => Err(e),
                            }
                        }
                        Ok(out) => Err(format!("Node.js install failed (exit {}): {}", out.exit_code, tools::editor::truncate_utf8(&out.stderr, 300))),
                        Err(e) => Err(e),
                    }
                } else {
                    emitter.emit(AgentEvent::StatusLine("Installing gemini-cli via Homebrew...".into()));
                    match tools::shell::run_shell_command("brew install gemini-cli", &cwd, Some(120), &cancel_bg) {
                        Ok(out) if out.exit_code == 0 => Ok("Installed Gemini CLI via Homebrew. Click Sign in with Google next.".into()),
                        Ok(out) => Err(format!("brew install failed (exit {}): {}", out.exit_code, tools::editor::truncate_utf8(&out.stderr, 300))),
                        Err(e) => Err(e),
                    }
                }
            }
            crate::backend::gemini_acp::GoogleCliState::MissingNodeManual => {
                Err("Install Node.js LTS first, then run `npm install -g @google/gemini-cli`.".into())
            }
        };

        match result {
            Ok(message) => {
                emitter.emit(AgentEvent::SetupFinished { ok: true, message });
                emitter.emit(AgentEvent::RunFinished { usage: TokenUsage::default(), checkpoint_id: None });
            }
            Err(message) => {
                emitter.emit(AgentEvent::SetupFinished { ok: false, message: message.clone() });
                emitter.emit(AgentEvent::RunError(message));
            }
        }
    });

    ActiveRun { events: ev_rx, replies: rep_tx, cancel, completed_checkpoint }
}

/// Launches `gemini` in a visible interactive terminal window so the user can pick
/// "1. Login with Google" and complete browser OAuth for their Google Account subscription.
pub fn launch_google_cli_login(override_path: &str) -> Result<String, String> {
    let cli = crate::backend::gemini_acp::find_gemini_cli(override_path)
        .ok_or_else(|| "Gemini CLI is not installed yet.".to_owned())?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let cancel = AtomicBool::new(false);
    #[cfg(windows)]
    let cmd =
        format!("Start-Process cmd.exe -ArgumentList '/k','\"{}\"'", cli.display().to_string().replace('\'', "''"));
    #[cfg(target_os = "macos")]
    let cmd = format!(
        "osascript -e 'tell application \"Terminal\" to do script \"{}\"'",
        cli.display().to_string().replace('"', "\\\"")
    );
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = format!(
        "(x-terminal-emulator -e '{p}' || gnome-terminal -- '{p}' || konsole -e '{p}' || xterm -e '{p}') >/dev/null 2>&1 &",
        p = cli.display().to_string().replace('\'', "'\\''")
    );
    let out = tools::shell::run_shell_command(&cmd, &cwd, Some(10), &cancel)?;
    if out.exit_code == 0 {
        Ok("Opened Gemini sign-in terminal. Pick 'Login with Google' in the window, complete browser login, then click Re-check.".into())
    } else {
        Err(format!("Could not launch sign-in terminal: {}", out.stderr.trim()))
    }
}

/// Core multi-step agent loop (public for deterministic offline testing with mock backends).
#[allow(clippy::too_many_arguments)]
pub fn run_native_loop<F>(
    backend: &mut dyn AgentBackend,
    config: &AgentConfig,
    flags: &WorkflowFlags,
    system_prompt: &str,
    history: &[ChatMessage],
    user_text: &str,
    bridge: &dyn EditorBridge,
    checkpoint: &Mutex<TurnCheckpoint>,
    cancel: &AtomicBool,
    replies: &Receiver<UserReply>,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
    worker_factory: &F,
) -> Result<TokenUsage, AgentError>
where
    F: Fn(&crate::swarm::WorkerSpec) -> Result<Box<dyn AgentBackend>, AgentError> + Sync,
{
    let mut messages = history_to_turn_messages(history);
    messages.push(TurnMessage::User(user_text.to_owned()));

    let mut read_only = flags.starts_read_only();
    let mut total_usage = TokenUsage::default();
    let max_steps = config.max_steps.clamp(1, 50);

    for step in 0..max_steps {
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        emit(AgentEvent::StatusLine(if step == 0 { "Thinking...".into() } else { format!("Step {}...", step + 1) }));

        let req = TurnRequest {
            model: config.model.clone(),
            system_prompt: system_prompt.to_owned(),
            messages: messages.clone(),
            tools: tools::declarations(true, read_only),
            thinking: config.thinking || flags.forces_thinking(),
            search_grounding: config.search_grounding,
            temperature: None,
        };

        let resp = backend.stream_turn(&req, cancel, &mut |delta| match delta {
            StreamDelta::Thought(t) => emit(AgentEvent::ThoughtDelta(t)),
            StreamDelta::Text(t) => emit(AgentEvent::TextDelta(t)),
            StreamDelta::Sources(s) => emit(AgentEvent::SourcesAdded(s)),
            StreamDelta::Usage(u) => emit(AgentEvent::UsageUpdated(u)),
            StreamDelta::ToolCall(_) => {}
        })?;
        total_usage.accumulate(resp.usage);

        if resp.tool_calls.is_empty() {
            return Ok(total_usage);
        }

        messages.push(TurnMessage::Model {
            text: resp.text,
            thought: resp.thought,
            tool_calls: resp.tool_calls.clone(),
        });

        let mut outputs = Vec::with_capacity(resp.tool_calls.len());
        for call in &resp.tool_calls {
            if cancel.load(Ordering::Acquire) {
                return Err(AgentError::Cancelled);
            }
            let summary = tools::summarize_call(&call.name, &call.args);
            let args_preview = tools::editor::truncate_utf8(&call.args.to_string(), 512);
            let mut rec = ToolCallRecord {
                id: call.id.clone(),
                name: call.name.clone(),
                summary: summary.clone(),
                args_preview,
                output: String::new(),
                diff: None,
                status: ToolCallStatus::Running,
            };
            emit(AgentEvent::ToolCallStarted(rec.clone()));

            // Meta-tools handled directly by the harness
            match call.name.as_str() {
                "update_todos" => {
                    match tools::parse_todos_arg(&call.args) {
                        Ok(items) => {
                            let n = items.len();
                            emit(AgentEvent::TodosUpdated(items));
                            rec.status = ToolCallStatus::Completed;
                            rec.output = format!("Updated {n} todo item(s).");
                            emit(AgentEvent::ToolCallUpdated(rec));
                            outputs.push(ToolOutput {
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: format!("Updated {n} todo item(s)."),
                                is_error: false,
                            });
                        }
                        Err(err) => push_tool_err(&mut rec, call, err, emit, &mut outputs),
                    }
                    continue;
                }
                "ask_user" => {
                    match tools::parse_question_arg(&call.args) {
                        Ok(q) => {
                            emit(AgentEvent::StatusLine("Waiting for your answer...".into()));
                            emit(AgentEvent::QuestionAsked(q));
                            let ans = wait_for_reply(replies, cancel, |r| match r {
                                UserReply::Answer(a) => Some(a),
                                _ => None,
                            })?;
                            let formatted = ans.format_for_model();
                            rec.status = ToolCallStatus::Completed;
                            rec.output = formatted.clone();
                            emit(AgentEvent::ToolCallUpdated(rec));
                            outputs.push(ToolOutput {
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: formatted,
                                is_error: false,
                            });
                        }
                        Err(err) => push_tool_err(&mut rec, call, err, emit, &mut outputs),
                    }
                    continue;
                }
                "propose_plan" => {
                    match tools::parse_plan_arg(&call.args) {
                        Ok(plan) => {
                            emit(AgentEvent::StatusLine("Waiting for plan approval...".into()));
                            emit(AgentEvent::PlanProposed(plan.clone()));
                            match wait_for_reply(replies, cancel, |r| match r {
                                UserReply::Plan(d) => Some(d),
                                _ => None,
                            }) {
                                Ok(PlanDecision::Approve) => {
                                    if !flags.security_audit {
                                        read_only = false;
                                    }
                                    let seeded: Vec<TodoItem> = plan
                                        .steps
                                        .iter()
                                        .enumerate()
                                        .map(|(i, s)| TodoItem {
                                            id: format!("plan-{}", i + 1),
                                            title: s.clone(),
                                            status: if i == 0 { TodoStatus::InProgress } else { TodoStatus::Pending },
                                            owner: None,
                                        })
                                        .collect();
                                    emit(AgentEvent::TodosUpdated(seeded));
                                    rec.status = ToolCallStatus::Completed;
                                    rec.output = "Plan approved by user; write tools unlocked.".into();
                                    emit(AgentEvent::ToolCallUpdated(rec));
                                    outputs.push(ToolOutput {
                                        call_id: call.id.clone(),
                                        name: call.name.clone(),
                                        content: "User APPROVED the plan. Write/edit tools are now unlocked and the checklist has been populated. Proceed cleanly.".into(),
                                        is_error: false,
                                    });
                                }
                                Ok(PlanDecision::Revise { feedback }) => {
                                    rec.status = ToolCallStatus::Completed;
                                    rec.output = format!("Revision requested: {feedback}");
                                    emit(AgentEvent::ToolCallUpdated(rec));
                                    outputs.push(ToolOutput {
                                        call_id: call.id.clone(),
                                        name: call.name.clone(),
                                        content: format!("User requested plan revisions (stay in read-only planning mode and propose an updated plan): {feedback}"),
                                        is_error: false,
                                    });
                                }
                                Ok(PlanDecision::Cancel) => {
                                    rec.status = ToolCallStatus::Rejected;
                                    rec.output = "Plan cancelled by user.".into();
                                    emit(AgentEvent::ToolCallUpdated(rec));
                                    return Ok(total_usage);
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        Err(err) => push_tool_err(&mut rec, call, err, emit, &mut outputs),
                    }
                    continue;
                }
                "spawn_subagents" => {
                    match parse_worker_specs(&call.args, read_only) {
                        Ok(specs) => {
                            emit(AgentEvent::StatusLine(format!("Running {} sub-agent(s)...", specs.len())));
                            let outcomes =
                                run_workers(&specs, config, bridge, checkpoint, cancel, emit, worker_factory);
                            let combined = format_outcomes_for_coordinator(&outcomes);
                            rec.status = ToolCallStatus::Completed;
                            rec.output = format!("{} worker(s) finished.", outcomes.len());
                            emit(AgentEvent::ToolCallUpdated(rec));
                            outputs.push(ToolOutput {
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: combined,
                                is_error: false,
                            });
                        }
                        Err(err) => push_tool_err(&mut rec, call, err, emit, &mut outputs),
                    }
                    continue;
                }
                _ => {}
            }

            // Standard tools: enforce read-only lock & approval mode
            let risk = tools::classify_risk(&call.name);
            if read_only && risk.is_mutating() {
                push_tool_err(
                    &mut rec,
                    call,
                    "Blocked: read-only mode is active (/plan awaiting approval or /security audit).".into(),
                    emit,
                    &mut outputs,
                );
                continue;
            }

            let mut approval = None;
            if risk.needs_approval(config.approval) {
                let (diff, target) =
                    match tools::approval_preview(&call.name, &call.args, config.workspace_root.as_deref(), bridge) {
                        Ok(preview) => preview,
                        Err(err) => {
                            push_tool_err(&mut rec, call, err, emit, &mut outputs);
                            continue;
                        }
                    };
                approval = target;
                rec.status = ToolCallStatus::PendingApproval;
                rec.diff = diff.clone();
                emit(AgentEvent::ToolCallUpdated(rec.clone()));
                emit(AgentEvent::StatusLine(format!("Approve `{}`?", call.name)));
                emit(AgentEvent::ApprovalNeeded {
                    call_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    summary: summary.clone(),
                    diff,
                });
                match wait_for_reply(replies, cancel, |r| match r {
                    UserReply::Approval(d) => Some(d),
                    _ => None,
                }) {
                    Ok(ApprovalDecision::Approve) => {
                        rec.status = ToolCallStatus::Running;
                        emit(AgentEvent::ToolCallUpdated(rec.clone()));
                    }
                    Ok(ApprovalDecision::Reject { reason }) => {
                        let msg = reason.unwrap_or_else(|| "Rejected by user.".into());
                        rec.status = ToolCallStatus::Rejected;
                        rec.output = msg.clone();
                        emit(AgentEvent::ToolCallUpdated(rec));
                        outputs.push(ToolOutput {
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: msg,
                            is_error: true,
                        });
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }

            let exec_res = {
                let mut guard = checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                tools::execute_standard_tool(
                    &call.name,
                    &call.args,
                    config.workspace_root.as_deref(),
                    bridge,
                    &mut guard,
                    cancel,
                    approval,
                )
            };

            match exec_res {
                Ok((out, diff)) => {
                    rec.status = ToolCallStatus::Completed;
                    rec.output = tools::editor::truncate_utf8(&out, 4 * 1024);
                    if diff.is_some() {
                        rec.diff = diff;
                    }
                    emit(AgentEvent::ToolCallUpdated(rec));
                    outputs.push(ToolOutput {
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        content: out,
                        is_error: false,
                    });
                }
                Err(err) => push_tool_err(&mut rec, call, err, emit, &mut outputs),
            }
        }

        messages.push(TurnMessage::ToolResponses(outputs));
    }

    Ok(total_usage)
}

#[allow(clippy::too_many_arguments)]
fn run_acp_sidebar_turn(
    config: &AgentConfig,
    flags: &WorkflowFlags,
    system_prompt: &str,
    user_text: &str,
    bridge: &dyn EditorBridge,
    checkpoint: &Mutex<TurnCheckpoint>,
    cancel: &AtomicBool,
    replies: &Receiver<UserReply>,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
) -> Result<TokenUsage, AgentError> {
    let full_prompt = if matches!(flags.orchestration, OrchestrationMode::Swarm | OrchestrationMode::Teamwork) {
        let specs = build_acp_orchestration_specs(flags.orchestration, user_text);
        emit(AgentEvent::StatusLine(format!("Running {} Gemini CLI worker(s)...", specs.len())));
        let dummy_factory = |_: &crate::swarm::WorkerSpec| Err(AgentError::MissingApiKey);
        let outcomes = run_workers(&specs, config, bridge, checkpoint, cancel, emit, &dummy_factory);
        format!(
            "{system_prompt}\n\n## User Request\n{user_text}\n\n## Parallel Worker Reports\n{}\n\nSynthesize these worker results into one cohesive, actionable final response.",
            format_outcomes_for_coordinator(&outcomes)
        )
    } else {
        format!("{system_prompt}\n\n## User Request\n{user_text}")
    };
    let fallback = std::env::current_dir().map_err(|e| AgentError::Config(e.to_string()))?;
    let cwd = config.workspace_root.as_deref().unwrap_or(&fallback);
    let mut host = LiveAcpHost {
        read_only: flags.starts_read_only(),
        approval: config.approval,
        workspace_root: config.workspace_root.as_deref(),
        bridge,
        checkpoint,
        cancel,
        replies,
        emit,
    };
    run_acp_turn(&config.gemini_cli_path, &config.model, cwd, &full_prompt, config.approval, cancel, &mut host)?;
    Ok(TokenUsage::default())
}

fn build_acp_orchestration_specs(mode: OrchestrationMode, user_text: &str) -> Vec<crate::swarm::WorkerSpec> {
    match mode {
        OrchestrationMode::Teamwork => vec![
            crate::swarm::WorkerSpec {
                id: "sub-1".into(),
                name: "planner".into(),
                role: "Planner & Researcher".into(),
                prompt: format!("Inspect the workspace and produce a crisp implementation plan with exact file paths for:\n{user_text}"),
                read_only: true,
            },
            crate::swarm::WorkerSpec {
                id: "sub-2".into(),
                name: "verifier".into(),
                role: "Risk & Edge-Case Auditor".into(),
                prompt: format!("Inspect existing tests, constraints, and edge cases relevant to:\n{user_text}"),
                read_only: true,
            },
        ],
        _ => vec![
            crate::swarm::WorkerSpec {
                id: "sub-1".into(),
                name: "analyst-1".into(),
                role: "Architecture & Code Analyst".into(),
                prompt: format!("Analyze the relevant files and structure for:\n{user_text}"),
                read_only: true,
            },
            crate::swarm::WorkerSpec {
                id: "sub-2".into(),
                name: "analyst-2".into(),
                role: "Quality & Security Reviewer".into(),
                prompt: format!("Inspect risks, edge cases, clarity, and quality concerns for:\n{user_text}"),
                read_only: true,
            },
        ],
    }
}

struct LiveAcpHost<'a> {
    read_only: bool,
    approval: ApprovalMode,
    workspace_root: Option<&'a Path>,
    bridge: &'a dyn EditorBridge,
    checkpoint: &'a Mutex<TurnCheckpoint>,
    cancel: &'a AtomicBool,
    replies: &'a Receiver<UserReply>,
    emit: &'a (dyn Fn(AgentEvent) + Send + Sync),
}

impl AcpHost for LiveAcpHost<'_> {
    fn emit(&mut self, event: AgentEvent) {
        (self.emit)(event);
    }
    fn request_approval(
        &mut self,
        call_id: &str,
        tool_name: &str,
        summary: &str,
        diff: Option<String>,
        is_edit: bool,
        approval: ApprovalMode,
    ) -> ApprovalDecision {
        if self.cancel.load(Ordering::Acquire) {
            return ApprovalDecision::Reject { reason: Some("Cancelled".into()) };
        }
        if self.read_only {
            return ApprovalDecision::Reject { reason: Some("Read-only workflow active".into()) };
        }
        match approval {
            ApprovalMode::Yolo => return ApprovalDecision::Approve,
            ApprovalMode::AutoEdit if is_edit => return ApprovalDecision::Approve,
            _ => {}
        }
        (self.emit)(AgentEvent::ApprovalNeeded {
            call_id: call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            summary: summary.to_owned(),
            diff,
        });
        wait_for_reply(self.replies, self.cancel, |r| match r {
            UserReply::Approval(d) => Some(d),
            _ => None,
        })
        .unwrap_or(ApprovalDecision::Reject { reason: Some("Cancelled".into()) })
    }
    fn read_file(&mut self, path: &Path) -> Result<String, String> {
        tools::files::read_file(self.workspace_root, self.bridge, &path.to_string_lossy(), None, None)
    }
    fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        if self.read_only {
            return Err("Read-only workflow active".into());
        }
        let raw_path = path.to_str().ok_or("Invalid UTF-8 path")?;
        tools::editor::check_edit_size(content.len())?;
        let op = tools::editor::TabEditOp::ReplaceAll { new_text: content.to_owned() };
        // A CLI permission request supplies neither the target revision nor
        // the bytes being written. Bind consent to this exact write instead.
        let approval = if self.approval == ApprovalMode::Ask {
            let (diff, target) =
                tools::files::preview_file_change(self.workspace_root, self.bridge, raw_path, Some(&op))?;
            let summary = format!("Write {raw_path}");
            if let ApprovalDecision::Reject { reason } =
                self.request_approval("fs/write_text_file", "write_file", &summary, diff, true, self.approval)
            {
                return Err(reason.unwrap_or_else(|| "Write rejected.".into()));
            }
            Some(target)
        } else {
            None
        };
        let mut guard = self.checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        tools::files::apply_file_change(self.workspace_root, self.bridge, &mut guard, raw_path, op, approval)?;
        Ok(())
    }
}

struct InlineAcpHost;
impl AcpHost for InlineAcpHost {
    fn emit(&mut self, _: AgentEvent) {}
    fn request_approval(
        &mut self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<String>,
        _: bool,
        _: ApprovalMode,
    ) -> ApprovalDecision {
        ApprovalDecision::Reject { reason: Some("Inline mode is read-only".into()) }
    }
    fn read_file(&mut self, _: &Path) -> Result<String, String> {
        Err("Not available in inline mode".into())
    }
    fn write_file(&mut self, _: &Path, _: &str) -> Result<(), String> {
        Err("Not available in inline mode".into())
    }
}

fn push_tool_err(
    rec: &mut ToolCallRecord,
    call: &crate::backend::ModelToolCall,
    err: String,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
    outputs: &mut Vec<ToolOutput>,
) {
    rec.status = ToolCallStatus::Failed;
    rec.output = err.clone();
    emit(AgentEvent::ToolCallUpdated(rec.clone()));
    outputs.push(ToolOutput { call_id: call.id.clone(), name: call.name.clone(), content: err, is_error: true });
}

fn wait_for_reply<T>(
    replies: &Receiver<UserReply>,
    cancel: &AtomicBool,
    extract: impl Fn(UserReply) -> Option<T>,
) -> Result<T, AgentError> {
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        match replies.recv_timeout(Duration::from_millis(50)) {
            Ok(msg) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(AgentError::Cancelled);
                }
                if let Some(val) = extract(msg) {
                    return Ok(val);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(AgentError::Cancelled),
        }
    }
}

fn history_to_turn_messages(history: &[ChatMessage]) -> Vec<TurnMessage> {
    let mut out = Vec::with_capacity(history.len());
    for msg in history {
        match msg.role {
            MessageRole::User => out.push(TurnMessage::User(msg.text.clone())),
            MessageRole::Assistant => {
                if !msg.text.is_empty() || !msg.thought.is_empty() {
                    out.push(TurnMessage::Model {
                        text: msg.text.clone(),
                        thought: msg.thought.clone(),
                        tool_calls: Vec::new(),
                    });
                }
            }
            MessageRole::SystemSummary => {
                out.push(TurnMessage::User(format!("[Compacted conversation summary]\n{}", msg.text)));
            }
        }
    }
    out
}

fn assemble_user_turn(
    body: &str,
    attachments: &[ContextAttachment],
    bridge: &dyn EditorBridge,
    workspace_root: Option<&Path>,
) -> Result<String, String> {
    if attachments.is_empty() {
        return Ok(body.to_owned());
    }
    let mut out = String::new();
    for att in attachments {
        match att {
            ContextAttachment::Selection { title, start_line, end_line, text } => {
                out.push_str(&format!(
                    "<attached_selection file=\"{title}\" lines=\"{start_line}-{end_line}\">\n{}\n</attached_selection>\n\n",
                    tools::editor::truncate_utf8(text, 24 * 1024)
                ));
            }
            ContextAttachment::ActiveDocument { tab_id, revision, .. } => {
                let res = bridge.read_tab(Some(*tab_id))?;
                if res.tab.tab_id != *tab_id || res.tab.revision != *revision {
                    return Err("Attached document changed. Remove and reattach the tab before sending.".into());
                }
                out.push_str(&format!(
                    "<attached_document title=\"{}\" language=\"{}\">\n{}\n</attached_document>\n\n",
                    res.tab.title,
                    res.tab.language,
                    res.excerpt(0..res.buffer.len(), 32 * 1024)
                ));
            }
            ContextAttachment::OpenTab { tab_id, .. } => {
                if let Ok(res) = bridge.read_tab(Some(*tab_id)) {
                    out.push_str(&format!(
                        "<attached_tab title=\"{}\" language=\"{}\">\n{}\n</attached_tab>\n\n",
                        res.tab.title,
                        res.tab.language,
                        res.excerpt(0..res.buffer.len(), 24 * 1024)
                    ));
                }
            }
            ContextAttachment::WorkspaceFile { rel_path } => {
                if let Ok(text) = tools::files::read_file(workspace_root, bridge, rel_path, None, None) {
                    out.push_str(&format!(
                        "<attached_file path=\"{rel_path}\">\n{}\n</attached_file>\n\n",
                        tools::editor::truncate_utf8(&text, 24 * 1024)
                    ));
                }
            }
        }
    }
    out.push_str(body);
    Ok(out)
}

fn strip_outer_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(nl) = rest.find('\n') {
            let inner = &rest[nl + 1..];
            if let Some(stripped) = inner.strip_suffix("```") {
                return stripped.trim_end_matches('\n').to_owned();
            }
        }
    }
    trimmed.to_owned()
}

struct CoalescedEmitter {
    tx: SyncSender<AgentEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
    last_delta_wake: Mutex<Option<Instant>>,
}

impl CoalescedEmitter {
    fn new(tx: SyncSender<AgentEvent>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { tx, wake, last_delta_wake: Mutex::new(None) }
    }

    fn emit(&self, event: AgentEvent) {
        const MAX_DELTA: usize = 8192;
        if let AgentEvent::TextDelta(data) | AgentEvent::ThoughtDelta(data) = &event {
            if data.len() > MAX_DELTA {
                let mut rest = data.as_str();
                while !rest.is_empty() {
                    let mut end = rest.len().min(MAX_DELTA);
                    while !rest.is_char_boundary(end) {
                        end -= 1;
                    }
                    let chunk = rest[..end].to_owned();
                    let delta = if matches!(&event, AgentEvent::TextDelta(_)) {
                        AgentEvent::TextDelta(chunk)
                    } else {
                        AgentEvent::ThoughtDelta(chunk)
                    };
                    self.emit_one(delta);
                    rest = &rest[end..];
                }
                return;
            }
        }
        self.emit_one(event);
    }

    fn emit_one(&self, event: AgentEvent) {
        let is_delta = matches!(event, AgentEvent::TextDelta(_) | AgentEvent::ThoughtDelta(_));
        if let Err(mpsc::TrySendError::Full(ev)) = self.tx.try_send(event) {
            // A throttled delta may have been the last wake. Wake before
            // applying backpressure, including when the next event is a prompt.
            (self.wake)();
            if self.tx.send(ev).is_err() {
                return;
            }
        }

        if !is_delta {
            (self.wake)();
            return;
        }
        let mut last = self.last_delta_wake.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if last.is_none_or(|t| now.duration_since(t) >= DELTA_WAKE_INTERVAL) {
            *last = Some(now);
            drop(last);
            (self.wake)();
        }
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    #[test]
    fn acp_rechecks_each_write_against_approved_snapshot_and_blocks_read_only_commands() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.txt");
        let bridge = crate::NullEditorBridge;
        let checkpoint = Mutex::new(TurnCheckpoint::new(42));
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let attempt = std::sync::atomic::AtomicUsize::new(0);
        let on_event = |event| {
            let AgentEvent::ApprovalNeeded { diff: Some(diff), .. } = event else { panic!("Expected a write preview") };
            assert!(diff.contains("new content"));
            let answer = match attempt.fetch_add(1, Ordering::Relaxed) {
                0 => ApprovalDecision::Reject { reason: None },
                1 => {
                    std::fs::write(&path, "concurrent edit").unwrap();
                    ApprovalDecision::Approve
                }
                _ => ApprovalDecision::Approve,
            };
            tx.send(UserReply::Approval(answer)).unwrap();
        };
        let mut host = LiveAcpHost {
            read_only: true,
            approval: ApprovalMode::Yolo,
            workspace_root: Some(dir.path()),
            bridge: &bridge,
            checkpoint: &checkpoint,
            cancel: &cancel,
            replies: &rx,
            emit: &on_event,
        };
        assert!(matches!(
            host.request_approval("one", "shell", "run", None, false, ApprovalMode::Yolo),
            ApprovalDecision::Reject { .. }
        ));
        assert!(host.write_file(&path, "new content").is_err());
        host.read_only = false;
        host.approval = ApprovalMode::Ask;
        assert!(host.write_file(&path, "new content").is_err());
        assert!(!path.exists());
        assert!(host.write_file(&path, "new content").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "concurrent edit");
        assert!(checkpoint.lock().unwrap().is_empty());
        host.write_file(&path, "new content").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new content");
        assert_eq!(attempt.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn split_utf8_and_deliver_control_events_through_a_full_channel() {
        let (tx, rx) = mpsc::sync_channel(1);
        let emitter = CoalescedEmitter::new(tx, Arc::new(|| {}));
        let expected = "界".repeat(8000);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                emitter.emit(AgentEvent::TextDelta(expected.clone()));
                emitter.emit(AgentEvent::RunError("done".into()));
            });
            let mut got = String::new();
            loop {
                match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                    AgentEvent::TextDelta(s) => {
                        assert!(s.len() <= 8192);
                        got.push_str(&s);
                    }
                    AgentEvent::RunError(e) => {
                        assert_eq!(e, "done");
                        break;
                    }
                    _ => panic!("unexpected stream event"),
                }
            }
            assert_eq!(got, expected);
        });
    }
}
