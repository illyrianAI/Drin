//! Bounded parallel multi-agent orchestrator (`/teamwork`, `/swarm`, `/boost`).
//!
//! Spawns up to `MAX_PARALLEL_WORKERS` scoped threads only while a fan-out is running (zero
//! persistent idle thread pool), supporting both `GeminiApi` and `GeminiAcp` backends.

use crate::{
    backend::{
        gemini_acp::{run_acp_turn, AcpHost},
        gemini_api::GeminiApiBackend,
        AgentBackend, ToolOutput, TurnMessage, TurnRequest,
    },
    checkpoint::TurnCheckpoint,
    error::AgentError,
    tools::{self, editor::EditorBridge},
    types::{AgentConfig, AgentEvent, ApprovalDecision, ApprovalMode, BackendKind, SubagentProgress, SubagentState},
};
use serde_json::Value;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    thread,
};

pub const MAX_PARALLEL_WORKERS: usize = 4;
const MAX_WORKER_STEPS: usize = 8;

#[derive(Debug, Clone)]
pub struct WorkerSpec {
    pub id: String,
    pub name: String,
    pub role: String,
    pub prompt: String,
    pub read_only: bool,
}

#[derive(Debug, Clone)]
pub struct WorkerOutcome {
    pub id: String,
    pub name: String,
    pub role: String,
    pub state: SubagentState,
    pub output: String,
}

pub fn parse_worker_specs(args: &Value, force_read_only: bool) -> Result<Vec<WorkerSpec>, String> {
    let arr = args.get("workers").and_then(Value::as_array).ok_or("Missing `workers` array")?;
    if arr.is_empty() {
        return Err("`spawn_subagents` requires at least 1 worker".into());
    }
    let mut specs = Vec::with_capacity(arr.len().min(MAX_PARALLEL_WORKERS));
    for (idx, item) in arr.iter().take(MAX_PARALLEL_WORKERS).enumerate() {
        let prompt = item.get("prompt").and_then(Value::as_str).unwrap_or("").trim();
        if prompt.is_empty() {
            continue;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("worker-{}", idx + 1), str::to_owned);
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| "Specialist".into(), str::to_owned);
        let read_only = force_read_only || item.get("read_only").and_then(Value::as_bool).unwrap_or(true);
        specs.push(WorkerSpec { id: format!("sub-{}", idx + 1), name, role, prompt: prompt.to_owned(), read_only });
    }
    if specs.is_empty() {
        return Err("No valid worker prompts provided".into());
    }
    Ok(specs)
}

/// Runs `specs` concurrently via `std::thread::scope` using `make_backend` (API mode) or `gemini --acp` (CLI mode).
#[allow(clippy::too_many_arguments)]
pub fn run_workers<F>(
    specs: &[WorkerSpec],
    config: &AgentConfig,
    bridge: &dyn EditorBridge,
    checkpoint: &Mutex<TurnCheckpoint>,
    cancel: &AtomicBool,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
    make_backend: &F,
) -> Vec<WorkerOutcome>
where
    F: Fn(&WorkerSpec) -> Result<Box<dyn AgentBackend>, AgentError> + Sync,
{
    for spec in specs {
        emit(AgentEvent::SubagentUpdated(SubagentProgress {
            id: spec.id.clone(),
            name: spec.name.clone(),
            role: spec.role.clone(),
            state: SubagentState::Queued,
            summary: "Queued".into(),
            output: String::new(),
        }));
    }

    thread::scope(|scope| {
        let handles: Vec<_> = specs
            .iter()
            .map(|spec| {
                scope.spawn(move || run_single_worker(spec, config, bridge, checkpoint, cancel, emit, make_backend))
            })
            .collect();

        handles
            .into_iter()
            .zip(specs.iter())
            .map(|(h, spec)| {
                h.join().unwrap_or_else(|_| WorkerOutcome {
                    id: spec.id.clone(),
                    name: spec.name.clone(),
                    role: spec.role.clone(),
                    state: SubagentState::Failed,
                    output: "Worker thread stopped unexpectedly".into(),
                })
            })
            .collect()
    })
}

/// Default factory creating a live `GeminiApiBackend` per worker when running in API mode.
pub fn api_worker_factory(api_key: String) -> impl Fn(&WorkerSpec) -> Result<Box<dyn AgentBackend>, AgentError> + Sync {
    move |_spec| {
        if api_key.trim().is_empty() {
            Err(AgentError::MissingApiKey)
        } else {
            Ok(Box::new(GeminiApiBackend::new(api_key.clone())))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_single_worker<F>(
    spec: &WorkerSpec,
    config: &AgentConfig,
    bridge: &dyn EditorBridge,
    checkpoint: &Mutex<TurnCheckpoint>,
    cancel: &AtomicBool,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
    make_backend: &F,
) -> WorkerOutcome
where
    F: Fn(&WorkerSpec) -> Result<Box<dyn AgentBackend>, AgentError> + Sync,
{
    if cancel.load(Ordering::Acquire) {
        return finish_worker(spec, SubagentState::Cancelled, "Cancelled".into(), emit);
    }

    emit(AgentEvent::SubagentUpdated(SubagentProgress {
        id: spec.id.clone(),
        name: spec.name.clone(),
        role: spec.role.clone(),
        state: SubagentState::Running,
        summary: format!("Running ({})", spec.role),
        output: String::new(),
    }));

    let res = match config.backend {
        BackendKind::GeminiAcp => run_acp_worker(spec, config, bridge, checkpoint, cancel),
        BackendKind::GeminiApi => match make_backend(spec) {
            Ok(mut backend) => run_api_worker(spec, config, &mut *backend, bridge, checkpoint, cancel),
            Err(e) => Err(e),
        },
    };

    match res {
        Ok(text) => finish_worker(spec, SubagentState::Done, text, emit),
        Err(AgentError::Cancelled) => finish_worker(spec, SubagentState::Cancelled, "Cancelled".into(), emit),
        Err(e) => finish_worker(spec, SubagentState::Failed, e.user_message(), emit),
    }
}

fn finish_worker(
    spec: &WorkerSpec,
    state: SubagentState,
    output: String,
    emit: &(dyn Fn(AgentEvent) + Send + Sync),
) -> WorkerOutcome {
    let summary = match state {
        SubagentState::Done => {
            output.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Completed").chars().take(90).collect()
        }
        SubagentState::Cancelled => "Cancelled".into(),
        SubagentState::Failed => output.chars().take(90).collect(),
        _ => String::new(),
    };
    emit(AgentEvent::SubagentUpdated(SubagentProgress {
        id: spec.id.clone(),
        name: spec.name.clone(),
        role: spec.role.clone(),
        state,
        summary,
        output: tools::editor::truncate_utf8(&output, 16 * 1024),
    }));
    WorkerOutcome { id: spec.id.clone(), name: spec.name.clone(), role: spec.role.clone(), state, output }
}

fn run_api_worker(
    spec: &WorkerSpec,
    config: &AgentConfig,
    backend: &mut dyn AgentBackend,
    bridge: &dyn EditorBridge,
    checkpoint: &Mutex<TurnCheckpoint>,
    cancel: &AtomicBool,
) -> Result<String, AgentError> {
    let system_prompt = format!(
        "You are sub-agent `{}` (role: {}) working inside Drin's multi-agent harness.\n\
         Stay strictly scoped to your assignment and return a concise, concrete report for the coordinator.\n\
         {}",
        spec.name,
        spec.role,
        if spec.read_only {
            "You are READ-ONLY: inspect files/documents and report findings without mutating files."
        } else {
            "Apply only your assigned edits cleanly and report exact files changed."
        }
    );
    let mut messages = vec![TurnMessage::User(spec.prompt.clone())];
    let decls = tools::declarations(false, spec.read_only);
    let mut final_text = String::new();

    for _step in 0..MAX_WORKER_STEPS {
        if cancel.load(Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        let req = TurnRequest {
            model: config.model.clone(),
            system_prompt: system_prompt.clone(),
            messages: messages.clone(),
            tools: decls.clone(),
            thinking: config.thinking,
            search_grounding: config.search_grounding,
            temperature: None,
        };
        let resp = backend.stream_turn(&req, cancel, &mut |_| {})?;
        if !resp.text.is_empty() {
            if !final_text.is_empty() {
                final_text.push('\n');
            }
            final_text.push_str(&resp.text);
        }
        if resp.tool_calls.is_empty() {
            break;
        }
        messages.push(TurnMessage::Model {
            text: resp.text,
            thought: resp.thought,
            tool_calls: resp.tool_calls.clone(),
        });
        let mut outputs = Vec::with_capacity(resp.tool_calls.len());
        for call in &resp.tool_calls {
            let risk = tools::classify_risk(&call.name);
            if spec.read_only && risk.is_mutating() {
                outputs.push(ToolOutput {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: "Refused: this worker is read-only.".into(),
                    is_error: true,
                });
                continue;
            }
            if matches!(call.name.as_str(), "ask_user" | "propose_plan" | "spawn_subagents" | "update_todos") {
                outputs.push(ToolOutput {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: "Meta-tools are owned by the coordinator; return your answer directly.".into(),
                    is_error: true,
                });
                continue;
            }
            if risk.needs_approval(config.approval) {
                outputs.push(ToolOutput {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: "Refused: sub-agent cannot run unapproved mutating/shell tool in current approval mode; report the proposed edit back to the coordinator.".into(),
                    is_error: true,
                });
                continue;
            }
            // Only edits and deletions record a reversible snapshot. A slow read
            // or shell command must not lock other workers out of the ledger.
            let execute = |turn: &mut TurnCheckpoint| {
                tools::execute_standard_tool(
                    &call.name,
                    &call.args,
                    config.workspace_root.as_deref(),
                    bridge,
                    turn,
                    cancel,
                    None,
                )
            };
            let result = match risk {
                tools::ToolRisk::Read | tools::ToolRisk::Shell => execute(&mut TurnCheckpoint::new(0)),
                tools::ToolRisk::Edit | tools::ToolRisk::Destructive => {
                    let mut guard = checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    execute(&mut guard)
                }
            };
            match result {
                Ok((out, _)) => outputs.push(ToolOutput {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: out,
                    is_error: false,
                }),
                Err(err) => outputs.push(ToolOutput {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: err,
                    is_error: true,
                }),
            }
        }
        messages.push(TurnMessage::ToolResponses(outputs));
    }
    Ok(final_text)
}

struct WorkerAcpHost<'a> {
    approval: ApprovalMode,
    cancel: &'a AtomicBool,
    read_only: bool,
    workspace_root: Option<&'a Path>,
    bridge: &'a dyn EditorBridge,
    checkpoint: &'a Mutex<TurnCheckpoint>,
}
impl AcpHost for WorkerAcpHost<'_> {
    fn emit(&mut self, _event: AgentEvent) {}
    fn request_approval(
        &mut self,
        _call_id: &str,
        _tool_name: &str,
        _summary: &str,
        _diff: Option<String>,
        is_edit: bool,
        approval: ApprovalMode,
    ) -> ApprovalDecision {
        if self.cancel.load(Ordering::Acquire) {
            return ApprovalDecision::Reject { reason: Some("cancelled".into()) };
        }
        if self.cancel.load(Ordering::Acquire) {
            return ApprovalDecision::Reject { reason: Some("Cancelled".into()) };
        }
        if self.read_only {
            return ApprovalDecision::Reject { reason: Some("read-only worker".into()) };
        }
        match approval {
            ApprovalMode::Yolo => ApprovalDecision::Approve,
            ApprovalMode::AutoEdit if is_edit => ApprovalDecision::Approve,
            _ => ApprovalDecision::Reject { reason: Some("requires coordinator approval".into()) },
        }
    }
    fn read_file(&mut self, path: &Path) -> Result<String, String> {
        tools::files::read_file(self.workspace_root, self.bridge, &path.to_string_lossy(), None, None)
    }
    fn write_file(&mut self, path: &Path, content: &str) -> Result<(), String> {
        if self.read_only || tools::ToolRisk::Edit.needs_approval(self.approval) {
            return Err("Worker cannot write without coordinator approval.".into());
        }
        tools::editor::check_edit_size(content.len())?;
        let mut guard = self.checkpoint.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        tools::files::apply_file_change(
            self.workspace_root,
            self.bridge,
            &mut guard,
            &path.to_string_lossy(),
            tools::editor::TabEditOp::ReplaceAll { new_text: content.to_owned() },
            None,
        )?;
        Ok(())
    }
}

fn run_acp_worker(
    spec: &WorkerSpec,
    config: &AgentConfig,
    bridge: &dyn EditorBridge,
    checkpoint: &Mutex<TurnCheckpoint>,
    cancel: &AtomicBool,
) -> Result<String, AgentError> {
    let cwd = config
        .workspace_root
        .as_deref()
        .ok_or_else(|| AgentError::Config("No workspace folder is currently open".into()))?;
    let framed_prompt = format!(
        "[Sub-agent `{}` — Role: {}{}]\n\n{}",
        spec.name,
        spec.role,
        if spec.read_only { ", READ-ONLY" } else { "" },
        spec.prompt
    );
    let mut host = WorkerAcpHost {
        approval: config.approval,
        cancel,
        read_only: spec.read_only,
        workspace_root: config.workspace_root.as_deref(),
        bridge,
        checkpoint,
    };
    run_acp_turn(&config.gemini_cli_path, &config.model, cwd, &framed_prompt, config.approval, cancel, &mut host)
}

/// Formats combined outcomes of all parallel workers into a clean tool response for the coordinator.
pub fn format_outcomes_for_coordinator(outcomes: &[WorkerOutcome]) -> String {
    let mut out = String::new();
    for o in outcomes {
        let status = match o.state {
            SubagentState::Done => "done",
            SubagentState::Failed => "failed",
            SubagentState::Cancelled => "cancelled",
            _ => "other",
        };
        out.push_str(&format!("### Worker `{}` ({}) [{}]\n{}\n\n", o.name, o.role, status, o.output));
    }
    tools::editor::truncate_utf8(&out, 48 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        backend::{ModelToolCall, StreamDelta, TurnResponse},
        tools::editor::NullEditorBridge,
    };
    use serde_json::json;
    use std::collections::VecDeque;

    struct DummyBackend {
        results: VecDeque<Result<TurnResponse, AgentError>>,
    }

    impl AgentBackend for DummyBackend {
        fn stream_turn(
            &mut self,
            _req: &TurnRequest,
            cancel: &AtomicBool,
            _on_delta: &mut dyn FnMut(StreamDelta),
        ) -> Result<TurnResponse, AgentError> {
            if cancel.load(Ordering::Acquire) {
                return Err(AgentError::Cancelled);
            }
            self.results.pop_front().unwrap_or_else(|| Ok(TurnResponse::default()))
        }
    }

    #[test]
    fn acp_worker_checks_direct_writes_even_without_a_permission_request() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = Mutex::new(TurnCheckpoint::new(1));
        let cancel = AtomicBool::new(false);
        let mut host = WorkerAcpHost {
            read_only: false,
            approval: ApprovalMode::Ask,
            cancel: &cancel,
            workspace_root: Some(dir.path()),
            bridge: &crate::NullEditorBridge,
            checkpoint: &checkpoint,
        };
        let path = dir.path().join("target.txt");
        assert!(host.write_file(&path, "denied").is_err());
        host.approval = ApprovalMode::Yolo;
        host.read_only = true;
        assert!(host.write_file(&path, "denied").is_err());
        assert!(!path.exists());
        host.read_only = false;
        host.approval = ApprovalMode::AutoEdit;
        host.write_file(&path, "ok").unwrap();
        cancel.store(true, Ordering::Release);
        assert!(host.write_file(&path, "cancelled").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ok");
    }

    #[test]
    fn parse_worker_specs_enforces_cap_validation_and_force_read_only() {
        assert!(parse_worker_specs(&json!({}), false).is_err());
        assert!(parse_worker_specs(&json!({"workers": []}), false).is_err());
        assert!(parse_worker_specs(&json!({"workers": [{"prompt": "   "}]}), false).is_err());

        // > 4 workers capped at MAX_PARALLEL_WORKERS (4); force_read_only overrides read_only=false.
        let six_workers = json!({
            "workers": [
                {"name": "w1", "role": "R1", "prompt": "p1", "read_only": false},
                {"name": "", "role": "", "prompt": "p2", "read_only": false},
                {"name": "w3", "role": "R3", "prompt": "p3"},
                {"name": "w4", "role": "R4", "prompt": "p4", "read_only": false},
                {"name": "w5", "role": "R5", "prompt": "p5", "read_only": false},
                {"name": "w6", "role": "R6", "prompt": "p6", "read_only": false}
            ]
        });
        let specs = parse_worker_specs(&six_workers, true).unwrap();
        assert_eq!(specs.len(), MAX_PARALLEL_WORKERS);
        assert!(specs.iter().all(|s| s.read_only), "force_read_only must force every worker read-only");
        assert_eq!(specs[1].name, "worker-2");
        assert_eq!(specs[1].role, "Specialist");

        let writable = parse_worker_specs(&six_workers, false).unwrap();
        assert!(!writable[0].read_only);
        assert!(writable[2].read_only); // default read_only = true
    }

    #[test]
    fn workers_propagate_errors_cancellation_and_enforce_readonly_and_approval_guards() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AgentConfig {
            workspace_root: Some(dir.path().to_path_buf()),
            approval: ApprovalMode::Ask,
            ..AgentConfig::default()
        };
        let ckpt = Mutex::new(TurnCheckpoint::new(1));
        let events = Mutex::new(Vec::new());

        // 1. Pre-cancelled run marks all workers Cancelled.
        let specs = vec![WorkerSpec {
            id: "sub-1".into(),
            name: "w1".into(),
            role: "Analyst".into(),
            prompt: "check".into(),
            read_only: true,
        }];
        let pre_cancel = AtomicBool::new(true);
        let outcomes = run_workers(
            &specs,
            &cfg,
            &NullEditorBridge,
            &ckpt,
            &pre_cancel,
            &|e| events.lock().unwrap().push(e),
            &|_| Ok(Box::new(DummyBackend { results: VecDeque::new() })),
        );
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].state, SubagentState::Cancelled);

        // 2. Factory error + backend error + read-only/meta-tool refusal + Ask approval refusal.
        let multi_specs = vec![
            WorkerSpec {
                id: "sub-1".into(),
                name: "factory-err".into(),
                role: "A".into(),
                prompt: "p".into(),
                read_only: true,
            },
            WorkerSpec {
                id: "sub-2".into(),
                name: "api-err".into(),
                role: "B".into(),
                prompt: "p".into(),
                read_only: true,
            },
            WorkerSpec {
                id: "sub-3".into(),
                name: "guarded".into(),
                role: "C".into(),
                prompt: "p".into(),
                read_only: true,
            },
            WorkerSpec {
                id: "sub-4".into(),
                name: "unapproved".into(),
                role: "D".into(),
                prompt: "p".into(),
                read_only: false,
            },
        ];
        let active = AtomicBool::new(false);
        let outcomes = run_workers(&multi_specs, &cfg, &NullEditorBridge, &ckpt, &active, &|_| {}, &|spec| match spec
            .name
            .as_str()
        {
            "factory-err" => Err(AgentError::MissingApiKey),
            "api-err" => Ok(Box::new(DummyBackend {
                results: VecDeque::from([Err(AgentError::RateLimited { status: 429, message: "slow down".into() })]),
            })),
            "guarded" => Ok(Box::new(DummyBackend {
                results: VecDeque::from([
                    Ok(TurnResponse {
                        tool_calls: vec![
                            ModelToolCall {
                                id: "c1".into(),
                                name: "write_file".into(),
                                args: json!({"path": "nope.txt", "content": "x"}),
                                thought_signature: None,
                            },
                            ModelToolCall {
                                id: "c2".into(),
                                name: "update_todos".into(),
                                args: json!({"items": []}),
                                thought_signature: None,
                            },
                        ],
                        ..Default::default()
                    }),
                    Ok(TurnResponse { text: "Recovered cleanly".into(), ..Default::default() }),
                ]),
            })),
            _ => Ok(Box::new(DummyBackend {
                results: VecDeque::from([
                    Ok(TurnResponse {
                        tool_calls: vec![ModelToolCall {
                            id: "c3".into(),
                            name: "write_file".into(),
                            args: json!({"path": "blocked.txt", "content": "x"}),
                            thought_signature: None,
                        }],
                        ..Default::default()
                    }),
                    Ok(TurnResponse { text: "Proposed edit to coordinator".into(), ..Default::default() }),
                ]),
            })),
        });

        assert_eq!(outcomes[0].state, SubagentState::Failed);
        assert_eq!(outcomes[1].state, SubagentState::Failed);
        assert!(outcomes[1].output.contains("slow down"));
        assert_eq!(outcomes[2].state, SubagentState::Done);
        assert_eq!(outcomes[3].state, SubagentState::Done);
        assert!(!dir.path().join("nope.txt").exists(), "read-only worker must never write files");
        assert!(!dir.path().join("blocked.txt").exists(), "unapproved worker in Ask mode must not write files");

        let formatted = format_outcomes_for_coordinator(&outcomes);
        assert!(formatted.contains("[failed]") && formatted.contains("[done]"));
    }
}
