//! Offline integration tests for the agent harness loop: `/plan` read-only lock & approval,
//! `/grill-me` `ask_user` flow, `/swarm` parallel workers, `/security` lock, live `update_todos`,
//! buffer-first open-tab edits, and Turn Checkpoint revert.

use crate::checkpoint::SnapshotBudget;
use crate::{
    backend::{AgentBackend, ModelToolCall, StreamDelta, TurnRequest, TurnResponse},
    checkpoint::TurnCheckpoint,
    error::AgentError,
    harness::{run_native_loop, UserReply},
    slash::parse_prompt,
    tools::editor::{
        apply_edit_op_to_string, unified_diff_preview, EditorBridge, OpenTabInfo, TabEditOp, TabEditOutcome,
        TabReadResult,
    },
    types::{
        AgentConfig, AgentEvent, ApprovalDecision, ApprovalMode, PlanDecision, SubagentState, TokenUsage, UserAnswer,
    },
};
use serde_json::json;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, mpsc, Mutex},
};

struct ScriptedBackend {
    turns: VecDeque<TurnResponse>,
}

impl ScriptedBackend {
    fn new(turns: Vec<TurnResponse>) -> Self {
        Self { turns: turns.into() }
    }
}

impl AgentBackend for ScriptedBackend {
    fn stream_turn(
        &mut self,
        _req: &TurnRequest,
        _cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<TurnResponse, AgentError> {
        let resp = self.turns.pop_front().unwrap_or_default();
        if !resp.text.is_empty() {
            on_delta(StreamDelta::Text(resp.text.clone()));
        }
        Ok(resp)
    }
}

struct MemoryEditor {
    path: PathBuf,
    text: Mutex<String>,
}

impl EditorBridge for MemoryEditor {
    fn list_open_tabs(&self) -> Result<Vec<OpenTabInfo>, String> {
        let text = self.text.lock().unwrap();
        Ok(vec![OpenTabInfo {
            tab_id: 1,
            revision: 1,
            title: "draft.md".into(),
            path: Some(self.path.clone()),
            language: "markdown".into(),
            line_count: text.lines().count().max(1),
            char_count: text.chars().count(),
            dirty: false,
            active: true,
        }])
    }
    fn read_tab(&self, _id: Option<u64>) -> Result<TabReadResult, String> {
        Ok(TabReadResult {
            tab: self.list_open_tabs()?[0].clone(),

            buffer: editor_core::Buffer::from_text(&self.text.lock().unwrap()),
            selection: None,
            caret: 0,
        })
    }
    fn read_open_path(&self, path: &Path) -> Result<Option<TabReadResult>, String> {
        if path == self.path {
            Ok(Some(self.read_tab(Some(1))?))
        } else {
            Ok(None)
        }
    }
    fn edit_tab(&self, _id: Option<u64>, op: TabEditOp, budget: SnapshotBudget) -> Result<TabEditOutcome, String> {
        let mut text = self.text.lock().unwrap();
        budget.check_approval(1, 1, 0, None)?;
        budget.check(1, 1, text.len())?;
        let before = text.clone();
        let after = apply_edit_op_to_string(&before, &op)?;
        let diff = unified_diff_preview(&before, &after);
        let changed = before != after;
        *text = after;
        Ok(TabEditOutcome {
            tab_id: 1,
            revision: 1,
            title: "draft.md".into(),
            before_text: editor_core::Buffer::from_text(&before),
            unified_diff: diff,
            changed,
        })
    }
    fn edit_open_path(
        &self,
        path: &Path,
        op: TabEditOp,
        budget: SnapshotBudget,
    ) -> Result<Option<TabEditOutcome>, String> {
        if path == self.path {
            Ok(Some(self.edit_tab(Some(1), op, budget)?))
        } else {
            Ok(None)
        }
    }
    fn create_tab(&self, title: Option<String>, content: String) -> Result<OpenTabInfo, String> {
        Ok(OpenTabInfo {
            tab_id: 2,
            revision: 1,
            title: title.unwrap_or_else(|| "Untitled".into()),
            path: None,
            language: "plain".into(),
            line_count: content.lines().count().max(1),
            char_count: content.chars().count(),
            dirty: true,
            active: true,
        })
    }
}

#[test]
fn plan_and_grill_me_enforce_readonly_then_unlock_and_edit_buffer_first() {
    let dir = tempfile::tempdir().unwrap();
    let editor = MemoryEditor { path: dir.path().join("draft.md"), text: Mutex::new("# Draft\nOld line.\n".into()) };
    let parsed = parse_prompt("/plan /grill-me polish draft", &[]);
    assert!(parsed.flags.starts_read_only());

    let mut backend = ScriptedBackend::new(vec![
        // Step 1: tries to edit prematurely -> blocked by read-only plan mode, plus asks a /grill-me question.
        TurnResponse {
            tool_calls: vec![
                ModelToolCall {
                    id: "c1".into(),
                    name: "edit_document".into(),
                    args: json!({"old_text": "Old line.", "new_text": "Premature"}),
                    thought_signature: None,
                },
                ModelToolCall {
                    id: "c2".into(),
                    name: "ask_user".into(),
                    args: json!({"question": "Tone?", "options": ["Concise", "Formal"], "recommended_index": 0}),
                    thought_signature: None,
                },
            ],
            ..Default::default()
        },
        // Step 2: proposes plan -> user approves -> unlocks writes and populates todos.
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "c3".into(),
                name: "propose_plan".into(),
                args: json!({"title": "Polish Draft", "summary": "Tighten prose", "steps": ["Edit draft.md", "Verify"]}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        // Step 3: now edit succeeds (after Ask approval).
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "c4".into(),
                name: "edit_document".into(),
                args: json!({"old_text": "Old line.", "new_text": "Crisp line."}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        // Step 4: final answer.
        TurnResponse {
            text: "Polished draft.md.".into(),
            usage: TokenUsage { prompt_tokens: 100, output_tokens: 20, thinking_tokens: 10 },
            ..Default::default()
        },
    ]);

    let (rep_tx, rep_rx) = mpsc::channel();
    rep_tx
        .send(UserReply::Answer(UserAnswer { selected: vec!["Concise".into()], custom_text: String::new() }))
        .unwrap();
    rep_tx.send(UserReply::Plan(PlanDecision::Approve)).unwrap();
    rep_tx.send(UserReply::Approval(ApprovalDecision::Approve)).unwrap();

    let cfg = AgentConfig {
        workspace_root: Some(dir.path().to_path_buf()),
        approval: ApprovalMode::Ask,
        ..AgentConfig::default()
    };
    let ckpt = Mutex::new(TurnCheckpoint::new(99));
    let cancel = AtomicBool::new(false);
    let events = Mutex::new(Vec::new());
    let no_workers = |_: &crate::swarm::WorkerSpec| Err(AgentError::MissingApiKey);

    let usage = run_native_loop(
        &mut backend,
        &cfg,
        &parsed.flags,
        "sys",
        &[],
        &parsed.body,
        &editor,
        &ckpt,
        &cancel,
        &rep_rx,
        &|ev| events.lock().unwrap().push(ev),
        &no_workers,
    )
    .unwrap();

    assert_eq!(usage.prompt_tokens, 100);
    assert_eq!(*editor.text.lock().unwrap(), "# Draft\nCrisp line.\n");
    let ckpt = ckpt.into_inner().unwrap();
    assert_eq!(ckpt.tabs.len(), 1);
    assert_eq!(ckpt.tabs[&1].before_text, editor_core::Buffer::from_text("# Draft\nOld line.\n"));
    let evs = events.into_inner().unwrap();
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::QuestionAsked(_))));
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::PlanProposed(_))));
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::TodosUpdated(t) if t.len() == 2)));
}

#[test]
fn swarm_fans_out_parallel_workers_and_aggregates_reports() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha content").unwrap();
    let editor = MemoryEditor { path: dir.path().join("draft.md"), text: Mutex::new(String::new()) };
    let parsed = parse_prompt("/swarm analyze workspace", &[]);

    let mut coordinator = ScriptedBackend::new(vec![
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "sw-1".into(),
                name: "spawn_subagents".into(),
                args: json!({
                    "workers": [
                        {"name": "reader-1", "role": "Reader", "prompt": "Summarize a.txt", "read_only": true},
                        {"name": "reviewer-2", "role": "Reviewer", "prompt": "Check risks", "read_only": true}
                    ]
                }),
                thought_signature: None,
            }],
            ..Default::default()
        },
        TurnResponse { text: "Combined synthesis complete.".into(), ..Default::default() },
    ]);

    let factory = |spec: &crate::swarm::WorkerSpec| -> Result<Box<dyn AgentBackend>, AgentError> {
        Ok(Box::new(ScriptedBackend::new(vec![TurnResponse {
            text: format!("Report from {}", spec.name),
            ..Default::default()
        }])))
    };

    let (_tx, rx) = mpsc::channel();
    let cfg = AgentConfig { workspace_root: Some(dir.path().to_path_buf()), ..AgentConfig::default() };
    let ckpt = Mutex::new(TurnCheckpoint::new(1));
    let cancel = AtomicBool::new(false);
    let events = Mutex::new(Vec::new());

    run_native_loop(
        &mut coordinator,
        &cfg,
        &parsed.flags,
        "sys",
        &[],
        &parsed.body,
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|ev| events.lock().unwrap().push(ev),
        &factory,
    )
    .unwrap();

    let evs = events.into_inner().unwrap();
    let done_workers =
        evs.iter().filter(|e| matches!(e, AgentEvent::SubagentUpdated(p) if p.state == SubagentState::Done)).count();
    assert_eq!(done_workers, 2);
}

struct FlexibleBackend {
    outcomes: VecDeque<Result<TurnResponse, AgentError>>,
    calls_seen: usize,
    cancel_after_first: Option<std::sync::Arc<AtomicBool>>,
}

impl FlexibleBackend {
    fn from_results(outcomes: Vec<Result<TurnResponse, AgentError>>) -> Self {
        Self { outcomes: outcomes.into(), calls_seen: 0, cancel_after_first: None }
    }
}

impl AgentBackend for FlexibleBackend {
    fn stream_turn(
        &mut self,
        _req: &TurnRequest,
        cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<TurnResponse, AgentError> {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err(AgentError::Cancelled);
        }
        self.calls_seen += 1;
        if self.calls_seen == 1 {
            if let Some(flag) = &self.cancel_after_first {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let outcome = self.outcomes.pop_front().unwrap_or_else(|| Ok(TurnResponse::default()))?;
        if !outcome.text.is_empty() {
            on_delta(StreamDelta::Text(outcome.text.clone()));
        }
        Ok(outcome)
    }
}

#[test]
fn max_steps_termination_and_backend_error_propagation() {
    let dir = tempfile::tempdir().unwrap();
    let editor = MemoryEditor { path: dir.path().join("draft.md"), text: Mutex::new("hello\n".into()) };
    let no_workers = |_: &crate::swarm::WorkerSpec| Err(AgentError::MissingApiKey);
    let (_tx, rx) = mpsc::channel();
    let cancel = AtomicBool::new(false);

    // 1. max_steps = 2 stops cleanly after 2 steps even though backend always requests tool calls.
    let read_call = || TurnResponse {
        tool_calls: vec![ModelToolCall {
            id: "r1".into(),
            name: "list_open_tabs".into(),
            args: json!({}),
            thought_signature: None,
        }],
        usage: TokenUsage { prompt_tokens: 10, output_tokens: 5, thinking_tokens: 0 },
        ..Default::default()
    };
    let mut looping_backend = FlexibleBackend::from_results(vec![Ok(read_call()), Ok(read_call()), Ok(read_call())]);
    let cfg = AgentConfig { workspace_root: Some(dir.path().to_path_buf()), max_steps: 2, ..AgentConfig::default() };
    let ckpt = Mutex::new(TurnCheckpoint::new(1));
    let usage = run_native_loop(
        &mut looping_backend,
        &cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "keep reading",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|_| {},
        &no_workers,
    )
    .unwrap();
    assert_eq!(looping_backend.calls_seen, 2);
    assert_eq!(usage.prompt_tokens, 20);

    // 2. Backend error propagates directly out of run_native_loop.
    let mut err_backend = FlexibleBackend::from_results(vec![Err(AgentError::RateLimited {
        status: 429,
        message: "too many requests".into(),
    })]);
    let err = run_native_loop(
        &mut err_backend,
        &cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "hi",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|_| {},
        &no_workers,
    )
    .unwrap_err();
    assert!(matches!(err, AgentError::RateLimited { status: 429, .. }));
}

#[test]
fn approval_rejection_plan_revise_plan_cancel_and_security_permanent_lock() {
    use crate::types::ToolCallStatus;

    let dir = tempfile::tempdir().unwrap();
    let editor = MemoryEditor { path: dir.path().join("draft.md"), text: Mutex::new("original\n".into()) };
    let no_workers = |_: &crate::swarm::WorkerSpec| Err(AgentError::MissingApiKey);
    let cancel = AtomicBool::new(false);

    // 1. User rejects edit approval -> file/tab stays unmodified and ToolCallStatus::Rejected emitted.
    let mut reject_backend = ScriptedBackend::new(vec![
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "e1".into(),
                name: "edit_document".into(),
                args: json!({"old_text": "original", "new_text": "mutated"}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        TurnResponse { text: "Understood, skipping edit.".into(), ..Default::default() },
    ]);
    let (tx, rx) = mpsc::channel();
    tx.send(UserReply::Approval(ApprovalDecision::Reject { reason: Some("keep original".into()) })).unwrap();
    let cfg = AgentConfig {
        workspace_root: Some(dir.path().to_path_buf()),
        approval: ApprovalMode::Ask,
        ..AgentConfig::default()
    };
    let events = Mutex::new(Vec::new());
    let ckpt = Mutex::new(TurnCheckpoint::new(2));
    run_native_loop(
        &mut reject_backend,
        &cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "edit",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|ev| events.lock().unwrap().push(ev),
        &no_workers,
    )
    .unwrap();
    assert_eq!(*editor.text.lock().unwrap(), "original\n");
    assert!(events
        .into_inner()
        .unwrap()
        .iter()
        .any(|e| matches!(e, AgentEvent::ToolCallUpdated(r) if r.id == "e1" && r.status == ToolCallStatus::Rejected)));

    // 2. Plan Revise keeps read-only active, then Plan Cancel terminates the turn cleanly.
    let parsed_plan = parse_prompt("/plan refactor", &[]);
    let mut plan_backend = ScriptedBackend::new(vec![
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "p1".into(),
                name: "propose_plan".into(),
                args: json!({"title": "V1", "summary": "first", "steps": ["step 1"]}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        // Attempt edit after Revise -> must still be blocked! Then propose V2 -> Cancel.
        TurnResponse {
            tool_calls: vec![
                ModelToolCall {
                    id: "blocked-edit".into(),
                    name: "edit_document".into(),
                    args: json!({"old_text": "original", "new_text": "nope"}),
                    thought_signature: None,
                },
                ModelToolCall {
                    id: "p2".into(),
                    name: "propose_plan".into(),
                    args: json!({"title": "V2", "summary": "second", "steps": ["step 1", "step 2"]}),
                    thought_signature: None,
                },
            ],
            ..Default::default()
        },
        TurnResponse { text: "should never run after cancel".into(), ..Default::default() },
    ]);
    let (tx, rx) = mpsc::channel();
    tx.send(UserReply::Plan(PlanDecision::Revise { feedback: "add tests".into() })).unwrap();
    tx.send(UserReply::Plan(PlanDecision::Cancel)).unwrap();
    let events = Mutex::new(Vec::new());
    run_native_loop(
        &mut plan_backend,
        &cfg,
        &parsed_plan.flags,
        "sys",
        &[],
        "refactor",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|ev| events.lock().unwrap().push(ev),
        &no_workers,
    )
    .unwrap();
    assert_eq!(*editor.text.lock().unwrap(), "original\n");
    let evs = events.into_inner().unwrap();
    assert!(evs.iter().any(
        |e| matches!(e, AgentEvent::ToolCallUpdated(r) if r.id == "blocked-edit" && r.status == ToolCallStatus::Failed)
    ));
    assert!(evs
        .iter()
        .any(|e| matches!(e, AgentEvent::ToolCallUpdated(r) if r.id == "p2" && r.status == ToolCallStatus::Rejected)));
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::TextDelta(t) if t.contains("should never run"))));

    // 3. `/security /plan` keeps writes permanently locked even after PlanDecision::Approve!
    let parsed_sec = parse_prompt("/security /plan audit repo", &[]);
    let mut sec_backend = ScriptedBackend::new(vec![
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "sp1".into(),
                name: "propose_plan".into(),
                args: json!({"title": "Audit", "summary": "Check", "steps": ["Inspect"]}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "sec-write".into(),
                name: "write_file".into(),
                args: json!({"path": "hacked.txt", "content": "bad"}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        TurnResponse { text: "Audit done.".into(), ..Default::default() },
    ]);
    let (tx, rx) = mpsc::channel();
    tx.send(UserReply::Plan(PlanDecision::Approve)).unwrap();
    let yolo_cfg = AgentConfig {
        workspace_root: Some(dir.path().to_path_buf()),
        approval: ApprovalMode::Yolo,
        ..AgentConfig::default()
    };
    let events = Mutex::new(Vec::new());
    run_native_loop(
        &mut sec_backend,
        &yolo_cfg,
        &parsed_sec.flags,
        "sys",
        &[],
        "audit",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|ev| events.lock().unwrap().push(ev),
        &no_workers,
    )
    .unwrap();
    assert!(!dir.path().join("hacked.txt").exists(), "/security must block writes even after plan approval");
    assert!(events.into_inner().unwrap().iter().any(
        |e| matches!(e, AgentEvent::ToolCallUpdated(r) if r.id == "sec-write" && r.status == ToolCallStatus::Failed)
    ));
}

#[test]
fn auto_edit_yolo_modes_update_todos_mid_turn_cancel_and_channel_disconnect() {
    use crate::types::ToolCallStatus;

    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("temp.txt");
    std::fs::write(&victim, "delete me").unwrap();
    let editor = MemoryEditor { path: dir.path().join("draft.md"), text: Mutex::new("hello\n".into()) };
    let no_workers = |_: &crate::swarm::WorkerSpec| Err(AgentError::MissingApiKey);
    let cancel = AtomicBool::new(false);

    // 1. ApprovalMode::AutoEdit auto-approves edit_document without ApprovalNeeded,
    //    but STILL prompts for delete_file (which we reject), and handles update_todos (valid + invalid).
    let mut auto_backend = ScriptedBackend::new(vec![
        TurnResponse {
            tool_calls: vec![
                ModelToolCall {
                    id: "td-ok".into(),
                    name: "update_todos".into(),
                    args: json!({"items": [{"id": "1", "title": "Edit doc", "status": "in_progress"}]}),
                    thought_signature: None,
                },
                ModelToolCall {
                    id: "td-bad".into(),
                    name: "update_todos".into(),
                    args: json!({}),
                    thought_signature: None,
                },
                ModelToolCall {
                    id: "auto-ed".into(),
                    name: "edit_document".into(),
                    args: json!({"old_text": "hello", "new_text": "auto-edited"}),
                    thought_signature: None,
                },
                ModelToolCall {
                    id: "del-ask".into(),
                    name: "delete_file".into(),
                    args: json!({"path": "temp.txt"}),
                    thought_signature: None,
                },
            ],
            ..Default::default()
        },
        TurnResponse { text: "Done.".into(), ..Default::default() },
    ]);
    let (tx, rx) = mpsc::channel();
    tx.send(UserReply::Approval(ApprovalDecision::Reject { reason: None })).unwrap();
    let auto_cfg = AgentConfig {
        workspace_root: Some(dir.path().to_path_buf()),
        approval: ApprovalMode::AutoEdit,
        ..AgentConfig::default()
    };
    let events = Mutex::new(Vec::new());
    let ckpt = Mutex::new(TurnCheckpoint::new(3));
    run_native_loop(
        &mut auto_backend,
        &auto_cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "go",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|ev| events.lock().unwrap().push(ev),
        &no_workers,
    )
    .unwrap();
    assert_eq!(*editor.text.lock().unwrap(), "auto-edited\n");
    assert!(victim.exists(), "delete_file must still require approval in AutoEdit mode");
    let evs = events.into_inner().unwrap();
    let approvals: Vec<_> = evs
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ApprovalNeeded { tool_name, .. } => Some(tool_name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(approvals, vec!["delete_file"]);
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::TodosUpdated(t) if t.len() == 1)));
    assert!(evs.iter().any(
        |e| matches!(e, AgentEvent::ToolCallUpdated(r) if r.id == "td-bad" && r.status == ToolCallStatus::Failed)
    ));

    // 2. ApprovalMode::Yolo auto-approves delete_file without emitting ApprovalNeeded.
    let mut yolo_backend = ScriptedBackend::new(vec![
        TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "del-yolo".into(),
                name: "delete_file".into(),
                args: json!({"path": "temp.txt"}),
                thought_signature: None,
            }],
            ..Default::default()
        },
        TurnResponse { text: "Deleted.".into(), ..Default::default() },
    ]);
    let (_tx, rx) = mpsc::channel();
    let yolo_cfg = AgentConfig {
        workspace_root: Some(dir.path().to_path_buf()),
        approval: ApprovalMode::Yolo,
        ..AgentConfig::default()
    };
    let events = Mutex::new(Vec::new());
    run_native_loop(
        &mut yolo_backend,
        &yolo_cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "delete",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|ev| events.lock().unwrap().push(ev),
        &no_workers,
    )
    .unwrap();
    assert!(!victim.exists(), "Yolo mode must auto-approve delete_file");
    assert!(!events.into_inner().unwrap().iter().any(|e| matches!(e, AgentEvent::ApprovalNeeded { .. })));

    // 3. Mid-turn cancellation via AtomicBool returns AgentError::Cancelled cleanly.
    let mid_cancel = std::sync::Arc::new(AtomicBool::new(false));
    let mut cancelling_backend = FlexibleBackend {
        outcomes: VecDeque::from([Ok(TurnResponse {
            tool_calls: vec![ModelToolCall {
                id: "c1".into(),
                name: "list_open_tabs".into(),
                args: json!({}),
                thought_signature: None,
            }],
            ..Default::default()
        })]),
        calls_seen: 0,
        cancel_after_first: Some(std::sync::Arc::clone(&mid_cancel)),
    };
    let (_tx, rx) = mpsc::channel();
    let err = run_native_loop(
        &mut cancelling_backend,
        &yolo_cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "cancel me",
        &editor,
        &ckpt,
        &mid_cancel,
        &rx,
        &|_| {},
        &no_workers,
    )
    .unwrap_err();
    assert!(matches!(err, AgentError::Cancelled));

    // 4. Dropped reply sender (channel disconnect) unblocks wait_for_reply with AgentError::Cancelled.
    let mut ask_backend = ScriptedBackend::new(vec![TurnResponse {
        tool_calls: vec![ModelToolCall {
            id: "d1".into(),
            name: "edit_document".into(),
            args: json!({"old_text": "auto-edited", "new_text": "never"}),
            thought_signature: None,
        }],
        ..Default::default()
    }]);
    let (tx, rx) = mpsc::channel();
    drop(tx); // disconnect immediately
    let ask_cfg = AgentConfig {
        workspace_root: Some(dir.path().to_path_buf()),
        approval: ApprovalMode::Ask,
        ..AgentConfig::default()
    };
    let err = run_native_loop(
        &mut ask_backend,
        &ask_cfg,
        &crate::slash::WorkflowFlags::default(),
        "sys",
        &[],
        "edit",
        &editor,
        &ckpt,
        &cancel,
        &rx,
        &|_| {},
        &no_workers,
    )
    .unwrap_err();
    assert!(matches!(err, AgentError::Cancelled));
}

#[test]
fn inline_edit_and_compact_thread_paths_work_offline() {
    use crate::{
        harness::{run_compact_with_backend, run_inline_edit_with_backend, start_compact_thread, start_inline_edit},
        types::ChatMessage,
    };

    // 1. run_inline_edit_with_backend strips markdown fences and emits status updates.
    let mut inline_backend = ScriptedBackend::new(vec![TurnResponse {
        text: "```rust\nfn clean() -> u32 { 42 }\n```".into(),
        usage: TokenUsage { prompt_tokens: 15, output_tokens: 8, thinking_tokens: 0 },
        ..Default::default()
    }]);
    let cancel = AtomicBool::new(false);
    let statuses = Mutex::new(Vec::new());
    let (replacement, usage) = run_inline_edit_with_backend(
        &mut inline_backend,
        "gemini-4-hydrogen",
        "simplify function",
        Some("rust"),
        Some("fn old() -> u32 { return 42; }"),
        "mod demo;",
        &cancel,
        &|ev| statuses.lock().unwrap().push(ev),
    )
    .unwrap();
    assert_eq!(replacement, "fn clean() -> u32 { 42 }");
    assert_eq!(usage.prompt_tokens, 15);
    assert!(statuses.into_inner().unwrap().iter().any(|e| matches!(e, AgentEvent::StatusLine(_))));

    // 2. Public start_inline_edit rejects invalid model (or missing key) cleanly on background thread without network.
    let wake_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wake_bg = std::sync::Arc::clone(&wake_count);
    let bad_cfg = AgentConfig { model: "../invalid-model".into(), ..AgentConfig::default() };
    let run = start_inline_edit(
        bad_cfg,
        "rewrite".into(),
        Some("plain".into()),
        None,
        String::new(),
        std::sync::Arc::new(move || {
            wake_bg.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }),
    );
    let evs: Vec<_> = run.events.iter().collect();
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::RunError(_))), "{evs:?}");
    assert!(wake_count.load(std::sync::atomic::Ordering::Relaxed) >= 1);

    // 3. Public start_compact_thread refuses short threads (<= 4 messages) immediately without network.
    let short_msgs = vec![ChatMessage::user(1, "hi".into(), Vec::new()), ChatMessage::assistant(2)];
    let run = start_compact_thread(AgentConfig::default(), short_msgs, std::sync::Arc::new(|| {}));
    let evs: Vec<_> = run.events.iter().collect();
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::RunError(m) if m.contains("already short"))), "{evs:?}");

    // 4. run_compact_with_backend compacts older messages (> 4) and keeps 4-message tail.
    let mut long_msgs = Vec::new();
    for i in 1..=6u64 {
        let mut msg = if i % 2 == 1 {
            ChatMessage::user(i, format!("User turn {i}"), Vec::new())
        } else {
            ChatMessage::assistant(i)
        };
        if msg.text.is_empty() {
            msg.text = format!("Assistant reply {i}");
        }
        long_msgs.push(msg);
    }
    let mut compact_backend = ScriptedBackend::new(vec![TurnResponse {
        text: "- Decided on architecture\n- Open task: add tests".into(),
        ..Default::default()
    }]);
    let (summary, kept_tail) =
        run_compact_with_backend(&mut compact_backend, "gemini-4-hydrogen", &long_msgs, &cancel).unwrap();
    assert_eq!(kept_tail, 4);
    assert!(summary.contains("Decided on architecture"));
}

#[test]
fn file_approval_cannot_switch_between_disk_and_an_open_buffer() {
    use crate::tools::{approval_preview, editor::NullEditorBridge, execute_standard_tool};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("draft.md");
    let root = Some(dir.path());
    std::fs::write(&path, "disk").unwrap();
    let bridge =
        MemoryEditor { path: app_io::files::canonicalize_clean(&path).unwrap(), text: Mutex::new("editor".into()) };
    let args = json!({"path":"draft.md","content":"new"});
    let mut turn = crate::checkpoint::TurnCheckpoint::new(1);
    let cancel = AtomicBool::new(false);
    let (_, disk) = approval_preview("write_file", &args, root, &NullEditorBridge).unwrap();
    let (_, tab) = approval_preview("write_file", &args, root, &bridge).unwrap();
    assert!(matches!(disk, Some(crate::checkpoint::ApprovedTarget::Disk { .. })));
    assert!(matches!(tab, Some(crate::checkpoint::ApprovedTarget::Tab { .. })));
    assert!(execute_standard_tool("write_file", &args, root, &bridge, &mut turn, &cancel, disk).is_err());
    assert!(
        execute_standard_tool("write_file", &args, root, &NullEditorBridge, &mut turn, &cancel, tab.clone()).is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "disk");
    assert_eq!(*bridge.text.lock().unwrap(), "editor");
    execute_standard_tool("write_file", &args, root, &bridge, &mut turn, &cancel, tab).unwrap();
    assert_eq!(*bridge.text.lock().unwrap(), "new");
}

#[test]
fn cursor_and_new_tab_approvals_identify_the_proposed_content() {
    let bridge = MemoryEditor { path: "draft.md".into(), text: Mutex::new("existing".into()) };
    for name in ["insert_at_caret", "replace_selection"] {
        let (preview, approval) =
            crate::tools::approval_preview(name, &json!({"new_text":"proposal"}), None, &bridge).unwrap();
        let preview = preview.unwrap();
        assert!(preview.contains("draft.md") && preview.contains("proposal"));
        assert!(approval.is_some());
    }
    let (preview, _) =
        crate::tools::approval_preview("create_new_tab", &json!({"content":"new tab"}), None, &bridge).unwrap();
    assert_eq!(preview.as_deref(), Some("new tab"));
}
