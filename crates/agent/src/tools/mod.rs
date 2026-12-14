//! Tool schema registry, risk classification, approval policy checks, and tool execution dispatcher.

pub mod dev;
pub mod editor;
pub mod files;
pub mod shell;

use crate::{
    backend::ToolDeclaration,
    checkpoint::{ApprovedTarget, TurnCheckpoint},
    types::{ApprovalMode, PlanProposal, TodoItem, TodoStatus, UserQuestion},
};
use editor::{EditorBridge, TabEditOp};
use serde_json::{json, Value};
use std::{path::Path, sync::atomic::AtomicBool};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolRisk {
    /// Read-only inspection (tabs, files, search, git) or safe meta-tools (`update_todos`, `ask_user`, `propose_plan`).
    Read,
    /// Reversible edit to an open tab or workspace file (checkpointed).
    Edit,
    /// File deletion.
    Destructive,
    /// Arbitrary shell execution.
    Shell,
}

impl ToolRisk {
    pub fn needs_approval(self, mode: ApprovalMode) -> bool {
        match mode {
            ApprovalMode::Yolo => false,
            ApprovalMode::AutoEdit => matches!(self, Self::Destructive | Self::Shell),
            ApprovalMode::Ask => !matches!(self, Self::Read),
        }
    }

    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::Read)
    }
}

pub fn classify_risk(tool_name: &str) -> ToolRisk {
    match tool_name {
        "read_active_document"
        | "list_open_tabs"
        | "read_tab"
        | "list_files"
        | "read_file"
        | "search_workspace"
        | "git_status"
        | "git_diff"
        | "update_todos"
        | "ask_user"
        | "propose_plan"
        | "spawn_subagents" => ToolRisk::Read,
        "edit_document" | "replace_selection" | "insert_at_caret" | "create_new_tab" | "write_file" | "edit_file" => {
            ToolRisk::Edit
        }
        "delete_file" => ToolRisk::Destructive,
        "run_shell" => ToolRisk::Shell,
        _ => ToolRisk::Shell,
    }
}

/// Returns the Gemini tool declarations enabled for the current turn.
pub fn declarations(allow_subagents: bool, read_only: bool) -> Vec<ToolDeclaration> {
    let mut list = vec![
        decl(
            "read_active_document",
            "Read the active open document in Drin (including unsaved edits and current selection).",
            json!({
                "type": "OBJECT",
                "properties": {
                    "start_line": { "type": "INTEGER", "description": "1-based start line (optional)" },
                    "end_line": { "type": "INTEGER", "description": "1-based inclusive end line (optional)" }
                }
            }),
        ),
        decl(
            "list_open_tabs",
            "List all currently open tabs in the Drin window with their ids, titles, paths, and dirty flags.",
            json!({ "type": "OBJECT", "properties": {} }),
        ),
        decl(
            "read_tab",
            "Read text from a specific open tab by `tab_id`.",
            json!({
                "type": "OBJECT",
                "properties": {
                    "tab_id": { "type": "INTEGER", "description": "Tab id from list_open_tabs" },
                    "start_line": { "type": "INTEGER" },
                    "end_line": { "type": "INTEGER" }
                },
                "required": ["tab_id"]
            }),
        ),
        decl(
            "list_files",
            "List files in the open workspace folder (respects .gitignore).",
            json!({
                "type": "OBJECT",
                "properties": {
                    "path": { "type": "STRING", "description": "Optional relative subdirectory" },
                    "limit": { "type": "INTEGER", "description": "Maximum files to return (default 150)" }
                }
            }),
        ),
        decl(
            "read_file",
            "Read a text, Markdown, code, Office (.docx/.odt/.rtf/.xlsx), or PDF (.pdf) file. Prefers open unsaved tab buffers when open.",
            json!({
                "type": "OBJECT",
                "properties": {
                    "path": { "type": "STRING", "description": "Relative workspace path or absolute path" },
                    "start_line": { "type": "INTEGER" },
                    "end_line": { "type": "INTEGER" }
                },
                "required": ["path"]
            }),
        ),
        decl(
            "search_workspace",
            "Search across files in the open workspace folder.",
            json!({
                "type": "OBJECT",
                "properties": {
                    "query": { "type": "STRING" },
                    "regex": { "type": "BOOLEAN" },
                    "case_sensitive": { "type": "BOOLEAN" },
                    "include": { "type": "STRING", "description": "Optional comma-separated include globs, e.g. *.rs, docs/**" }
                },
                "required": ["query"]
            }),
        ),
        decl(
            "git_status",
            "Show Git branch and modified/staged/untracked files in the workspace.",
            json!({ "type": "OBJECT", "properties": {} }),
        ),
        decl(
            "git_diff",
            "Show Git diff for a specific file or all changed files in the workspace.",
            json!({
                "type": "OBJECT",
                "properties": {
                    "path": { "type": "STRING", "description": "Optional relative file path" },
                    "staged": { "type": "BOOLEAN", "description": "Show staged diff instead of unstaged" }
                }
            }),
        ),
        decl(
            "update_todos",
            "Replace the live checklist shown in the Drin Agent Panel to track multi-step tasks.",
            json!({
                "type": "OBJECT",
                "properties": {
                    "items": {
                        "type": "ARRAY",
                        "items": {
                            "type": "OBJECT",
                            "properties": {
                                "id": { "type": "STRING" },
                                "title": { "type": "STRING" },
                                "status": { "type": "STRING", "enum": ["pending", "in_progress", "done", "blocked"] },
                                "owner": { "type": "STRING", "description": "Optional worker/role name" }
                            },
                            "required": ["title", "status"]
                        }
                    }
                },
                "required": ["items"]
            }),
        ),
        decl(
            "ask_user",
            "Ask the user ONE focused multiple-choice question in the Agent Panel and wait for their answer (used for /grill-me or ambiguous requirements).",
            json!({
                "type": "OBJECT",
                "properties": {
                    "question": { "type": "STRING" },
                    "options": { "type": "ARRAY", "items": { "type": "STRING" }, "description": "2 to 5 clear choices; put your recommended option first" },
                    "allow_multiple": { "type": "BOOLEAN" },
                    "recommended_index": { "type": "INTEGER", "description": "0-based index of the recommended option" }
                },
                "required": ["question", "options"]
            }),
        ),
        decl(
            "propose_plan",
            "Present a structured implementation/writing plan card for explicit user approval before executing edits (used for /plan).",
            json!({
                "type": "OBJECT",
                "properties": {
                    "title": { "type": "STRING" },
                    "summary": { "type": "STRING" },
                    "steps": { "type": "ARRAY", "items": { "type": "STRING" } },
                    "files": { "type": "ARRAY", "items": { "type": "STRING" } }
                },
                "required": ["title", "summary", "steps"]
            }),
        ),
    ];

    if allow_subagents {
        list.push(decl(
            "spawn_subagents",
            "Spawn up to 4 bounded parallel sub-agent workers (for /teamwork, /swarm, or /boost) and return all worker outputs.",
            json!({
                "type": "OBJECT",
                "properties": {
                    "workers": {
                        "type": "ARRAY",
                        "items": {
                            "type": "OBJECT",
                            "properties": {
                                "name": { "type": "STRING", "description": "Short worker name, e.g. researcher-1 or verifier" },
                                "role": { "type": "STRING", "description": "Role label, e.g. Code Reviewer, Writer, Verifier" },
                                "prompt": { "type": "STRING", "description": "Self-contained assignment and expected output" },
                                "read_only": { "type": "BOOLEAN", "description": "True for research/review/verifier workers" }
                            },
                            "required": ["name", "role", "prompt"]
                        }
                    }
                },
                "required": ["workers"]
            }),
        ));
    }

    if !read_only {
        list.extend([
            decl(
                "edit_document",
                "Edit an open Drin tab (active tab by default) as a single undo step, using exact `old_text`/`new_text` or 1-based `start_line`/`end_line`.",
                json!({
                    "type": "OBJECT",
                    "properties": {
                        "tab_id": { "type": "INTEGER", "description": "Optional tab id; defaults to active tab" },
                        "old_text": { "type": "STRING", "description": "Exact existing substring to replace" },
                        "new_text": { "type": "STRING", "description": "Replacement text" },
                        "replace_all": { "type": "BOOLEAN" },
                        "start_line": { "type": "INTEGER" },
                        "end_line": { "type": "INTEGER" },
                        "replace_entire": { "type": "BOOLEAN", "description": "Set true to replace the entire document with new_text" }
                    },
                    "required": ["new_text"]
                }),
            ),
            decl(
                "replace_selection",
                "Replace the current selection in the active tab (or insert at caret) as one undo step.",
                json!({
                    "type": "OBJECT",
                    "properties": { "new_text": { "type": "STRING" } },
                    "required": ["new_text"]
                }),
            ),
            decl(
                "insert_at_caret",
                "Insert text at the active tab's caret position as one undo step.",
                json!({
                    "type": "OBJECT",
                    "properties": { "new_text": { "type": "STRING" } },
                    "required": ["new_text"]
                }),
            ),
            decl(
                "create_new_tab",
                "Open a new untitled tab in Drin pre-filled with drafted content.",
                json!({
                    "type": "OBJECT",
                    "properties": {
                        "title": { "type": "STRING" },
                        "content": { "type": "STRING" }
                    },
                    "required": ["content"]
                }),
            ),
            decl(
                "write_file",
                "Create or overwrite a workspace file (edits open tab buffer-first if already open; writes atomically otherwise).",
                json!({
                    "type": "OBJECT",
                    "properties": {
                        "path": { "type": "STRING" },
                        "content": { "type": "STRING" }
                    },
                    "required": ["path", "content"]
                }),
            ),
            decl(
                "edit_file",
                "Apply a targeted substring or line-range edit to a workspace file (buffer-first if open; atomic write otherwise).",
                json!({
                    "type": "OBJECT",
                    "properties": {
                        "path": { "type": "STRING" },
                        "old_text": { "type": "STRING" },
                        "new_text": { "type": "STRING" },
                        "replace_all": { "type": "BOOLEAN" },
                        "start_line": { "type": "INTEGER" },
                        "end_line": { "type": "INTEGER" }
                    },
                    "required": ["path", "new_text"]
                }),
            ),
            decl(
                "delete_file",
                "Delete a regular file in the workspace (snapshotted so Revert Turn can restore it).",
                json!({
                    "type": "OBJECT",
                    "properties": { "path": { "type": "STRING" } },
                    "required": ["path"]
                }),
            ),
            decl(
                "run_shell",
                "Execute a shell command in the workspace folder (bounded 64 KiB output, default 30 s timeout).",
                json!({
                    "type": "OBJECT",
                    "properties": {
                        "command": { "type": "STRING" },
                        "timeout_secs": { "type": "INTEGER", "description": "Timeout in seconds (1-120, default 30)" }
                    },
                    "required": ["command"]
                }),
            ),
        ]);
    }
    list
}

fn decl(name: &str, description: &str, parameters: Value) -> ToolDeclaration {
    ToolDeclaration { name: name.into(), description: description.into(), parameters }
}

/// Concise human-readable one-liner for tool call cards and approval prompts.
pub fn summarize_call(name: &str, args: &Value) -> String {
    let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    match name {
        "read_active_document" => "Read active document".into(),
        "list_open_tabs" => "List open tabs".into(),
        "read_tab" => format!("Read tab #{}", args.get("tab_id").and_then(Value::as_u64).unwrap_or(0)),
        "list_files" => {
            let p = str_arg("path");
            if p.is_empty() {
                "List workspace files".into()
            } else {
                format!("List files in {p}")
            }
        }
        "read_file" => format!("Read {}", str_arg("path")),
        "search_workspace" => format!("Search workspace for `{}`", str_arg("query")),
        "git_status" => "Inspect Git status".into(),
        "git_diff" => {
            let p = str_arg("path");
            if p.is_empty() {
                "Inspect Git diff".into()
            } else {
                format!("Git diff {p}")
            }
        }
        "edit_document" => "Edit open document".into(),
        "replace_selection" => "Replace selection".into(),
        "insert_at_caret" => "Insert text at caret".into(),
        "create_new_tab" => {
            let t = str_arg("title");
            if t.is_empty() {
                "Create new tab".into()
            } else {
                format!("Create tab `{t}`")
            }
        }
        "write_file" => format!("Write {}", str_arg("path")),
        "edit_file" => format!("Edit {}", str_arg("path")),
        "delete_file" => format!("Delete {}", str_arg("path")),
        "run_shell" => format!("Run shell: {}", editor::truncate_utf8(str_arg("command"), 80)),
        "update_todos" => "Update task checklist".into(),
        "ask_user" => format!("Ask: {}", editor::truncate_utf8(str_arg("question"), 80)),
        "propose_plan" => format!("Propose plan: {}", editor::truncate_utf8(str_arg("title"), 80)),
        "spawn_subagents" => {
            let n = args.get("workers").and_then(Value::as_array).map_or(0, Vec::len);
            format!("Spawn {n} sub-agent(s)")
        }
        other => other.to_owned(),
    }
}

impl From<&editor::TabReadResult> for ApprovedTarget {
    fn from(tab: &editor::TabReadResult) -> Self {
        Self::Tab { id: tab.tab.tab_id, revision: tab.tab.revision, caret: tab.caret, selection: tab.selection.clone() }
    }
}

fn file_op(name: &str, args: &Value) -> Result<TabEditOp, String> {
    if name == "write_file" {
        let content = args.get("content").and_then(Value::as_str).ok_or("Missing content")?;
        editor::check_edit_size(content.len())?;
        Ok(TabEditOp::ReplaceAll { new_text: content.to_owned() })
    } else {
        parse_edit_op(args)
    }
}

/// Build the approval from the same snapshot as the diff. Never turn a
/// preview read error into permission to write a different target.
pub(crate) fn approval_preview(
    name: &str,
    args: &Value,
    workspace_root: Option<&Path>,
    bridge: &dyn EditorBridge,
) -> Result<(Option<String>, Option<ApprovedTarget>), String> {
    match name {
        "write_file" | "edit_file" | "delete_file" => {
            let path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let op = (name != "delete_file").then(|| file_op(name, args)).transpose()?;
            let (diff, target) = files::preview_file_change(workspace_root, bridge, path, op.as_ref())?;
            Ok((diff, Some(target)))
        }
        "edit_document" | "insert_at_caret" | "replace_selection" => {
            let (id, op) = tab_op(name, args)?;
            let current = bridge.read_tab(id)?;
            Ok((Some(current.preview_edit(&op)?), Some(ApprovedTarget::from(&current))))
        }
        "create_new_tab" => {
            let content = args.get("content").and_then(Value::as_str).ok_or("Missing `content`")?;
            editor::check_edit_size(content.len())?;
            Ok((Some(editor::truncate_utf8(content, 12 * 1024)), None))
        }
        "run_shell" => Ok((args.get("command").and_then(Value::as_str).map(|c| format!("$ {c}")), None)),
        _ => Ok((None, None)),
    }
}

pub fn parse_todos_arg(args: &Value) -> Result<Vec<TodoItem>, String> {
    let items = args.get("items").and_then(Value::as_array).ok_or("Missing `items` array")?;
    let mut out = Vec::with_capacity(items.len().min(64));
    for (idx, item) in items.iter().take(64).enumerate() {
        let title = item.get("title").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("step-{}", idx + 1), str::to_owned);
        let status = match item.get("status").and_then(Value::as_str).unwrap_or("pending") {
            "in_progress" => TodoStatus::InProgress,
            "done" | "completed" => TodoStatus::Done,
            "blocked" => TodoStatus::Blocked,
            _ => TodoStatus::Pending,
        };
        let owner =
            item.get("owner").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        out.push(TodoItem { id, title: title.to_owned(), status, owner });
    }
    Ok(out)
}

pub fn parse_question_arg(args: &Value) -> Result<UserQuestion, String> {
    let question = args.get("question").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    if question.is_empty() {
        return Err("Missing `question` text".into());
    }
    let options: Vec<String> = args
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(8)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let allow_multiple = args.get("allow_multiple").and_then(Value::as_bool).unwrap_or(false);
    let recommended_index = args.get("recommended_index").and_then(Value::as_u64).map(|i| i as usize);
    Ok(UserQuestion { question, options, allow_multiple, recommended_index })
}

pub fn parse_plan_arg(args: &Value) -> Result<PlanProposal, String> {
    let title = args.get("title").and_then(Value::as_str).unwrap_or("Implementation Plan").trim().to_owned();
    let summary = args.get("summary").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    let steps: Vec<String> = args
        .get("steps")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
        })
        .unwrap_or_default();
    if steps.is_empty() {
        return Err("`propose_plan` requires at least one step".into());
    }
    let files: Vec<String> = args
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
        })
        .unwrap_or_default();
    Ok(PlanProposal { title, summary, steps, files })
}

/// Executes a standard (non-meta) tool and returns `(output_text, optional_unified_diff)`.
pub(crate) fn execute_standard_tool(
    name: &str,
    args: &Value,
    workspace_root: Option<&Path>,
    bridge: &dyn EditorBridge,
    checkpoint: &mut TurnCheckpoint,
    cancel: &AtomicBool,
    approval: Option<ApprovedTarget>,
) -> Result<(String, Option<String>), String> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    let opt_usize = |k: &str| args.get(k).and_then(Value::as_u64).map(|v| usize::try_from(v).unwrap_or(usize::MAX));
    let opt_str = |k: &str| args.get(k).and_then(Value::as_str);

    match name {
        "read_active_document" => {
            let res = bridge.read_tab(None)?;
            let (s, e, body) = res.numbered(opt_usize("start_line"), opt_usize("end_line"), 48 * 1024);
            let mut out = format!(
                "Active tab #{}: `{}` ({}, {} lines, dirty={})\nLines {s}-{e}:\n{body}",
                res.tab.tab_id, res.tab.title, res.tab.language, res.tab.line_count, res.tab.dirty
            );
            if let Some(sel) = res.selection.clone() {
                out.push_str(&format!(
                    "\nCurrent selection (L{}-L{}):\n{}\n",
                    res.buffer.line_of(sel.start) + 1,
                    res.buffer.line_of(sel.end) + 1,
                    res.excerpt(sel, 8 * 1024)
                ));
            }
            Ok((out, None))
        }
        "list_open_tabs" => {
            let tabs = bridge.list_open_tabs()?;
            if tabs.is_empty() {
                return Ok(("No open tabs.".into(), None));
            }
            let mut out = String::new();
            for t in tabs {
                let mark = if t.active { "*" } else { " " };
                let dirty = if t.dirty { " [modified]" } else { "" };
                let path = t.path.as_ref().map_or("(untitled)".into(), |p| p.display().to_string());
                out.push_str(&format!(
                    "{mark} #{}: {} — {} ({}, {} lines){dirty}\n",
                    t.tab_id, t.title, path, t.language, t.line_count
                ));
            }
            Ok((out, None))
        }
        "read_tab" => {
            let tab_id = args.get("tab_id").and_then(Value::as_u64).ok_or("Missing `tab_id`")?;
            let res = bridge.read_tab(Some(tab_id))?;
            let (s, e, body) = res.numbered(opt_usize("start_line"), opt_usize("end_line"), 48 * 1024);
            Ok((
                format!(
                    "Tab #{}: `{}` (lines {s}-{e} of {})\n{body}",
                    res.tab.tab_id, res.tab.title, res.tab.line_count
                ),
                None,
            ))
        }
        "list_files" => {
            Ok((files::list_files(workspace_root, opt_str("path"), opt_usize("limit").unwrap_or(150), cancel)?, None))
        }
        "read_file" => {
            let path = opt_str("path").ok_or("Missing `path`")?;
            Ok((files::read_file(workspace_root, bridge, path, opt_usize("start_line"), opt_usize("end_line"))?, None))
        }
        "search_workspace" => {
            let query = opt_str("query").ok_or("Missing `query`")?;
            let regex = args.get("regex").and_then(Value::as_bool).unwrap_or(false);
            let case = args.get("case_sensitive").and_then(Value::as_bool).unwrap_or(false);
            Ok((files::search_workspace(workspace_root, query, regex, case, opt_str("include"), cancel)?, None))
        }
        "git_status" => Ok((dev::git_status(workspace_root)?, None)),
        "git_diff" => {
            let staged = args.get("staged").and_then(Value::as_bool).unwrap_or(false);
            Ok((dev::git_diff(workspace_root, opt_str("path"), staged)?, None))
        }
        "edit_document" | "replace_selection" | "insert_at_caret" => {
            let (tab_id, op) = tab_op(name, args)?;
            let mut budget = checkpoint.budget();
            budget.approved = approval;
            let outcome = bridge.edit_tab(tab_id, op, budget)?;
            outcome.record(checkpoint);
            let msg = if outcome.changed {
                format!("Applied edit to `{}` (single undo step).", outcome.title)
            } else {
                format!("No changes applied to `{}`.", outcome.title)
            };
            Ok((msg, Some(outcome.unified_diff)))
        }
        "create_new_tab" => {
            let content = opt_str("content").ok_or("Missing `content`")?;
            editor::check_edit_size(content.len())?;
            let title = opt_str("title").map(str::to_owned);
            let tab = bridge.create_tab(title, content.to_owned())?;
            checkpoint.record_tab_created(tab.tab_id, tab.revision);
            Ok((format!("Created new tab #{}: `{}`.", tab.tab_id, tab.title), None))
        }
        "write_file" | "edit_file" => {
            let path = opt_str("path").ok_or("Missing path")?;
            let (msg, diff) =
                files::apply_file_change(workspace_root, bridge, checkpoint, path, file_op(name, args)?, approval)?;
            Ok((msg, Some(diff)))
        }
        "delete_file" => {
            let path = opt_str("path").ok_or("Missing `path`")?;
            Ok((files::delete_file(workspace_root, bridge, checkpoint, path, approval)?, None))
        }
        "run_shell" => {
            let command = opt_str("command").ok_or("Missing `command`")?;
            let timeout = args.get("timeout_secs").and_then(Value::as_u64);
            let cwd = workspace_root.ok_or("No workspace folder is currently open")?;
            let out = shell::run_shell_command(command, cwd, timeout, cancel)?;
            Ok((out.format_for_model(), None))
        }
        other => Err(format!("Unknown tool `{other}`")),
    }
}

fn tab_op(name: &str, args: &Value) -> Result<(Option<u64>, TabEditOp), String> {
    if name == "edit_document" {
        return Ok((args.get("tab_id").and_then(Value::as_u64), parse_edit_op(args)?));
    }
    let new_text = replacement(args)?;
    let op = if name == "replace_selection" {
        TabEditOp::ReplaceSelection { new_text }
    } else {
        TabEditOp::InsertAtCaret { new_text }
    };
    Ok((None, op))
}

fn replacement(args: &Value) -> Result<String, String> {
    let text = args.get("new_text").and_then(Value::as_str).ok_or("Missing `new_text`")?;
    editor::check_edit_size(text.len())?;
    Ok(text.to_owned())
}

fn parse_edit_op(args: &Value) -> Result<TabEditOp, String> {
    let new_text = replacement(args)?;
    if args.get("replace_entire").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(TabEditOp::ReplaceAll { new_text });
    }
    if let Some(old) = args.get("old_text").and_then(Value::as_str) {
        let replace_all = args.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
        return Ok(TabEditOp::ReplaceText { old_text: old.to_owned(), new_text, replace_all });
    }
    if let Some(start) = args.get("start_line").and_then(Value::as_u64) {
        let end = args.get("end_line").and_then(Value::as_u64).unwrap_or(start);
        return Ok(TabEditOp::ReplaceLines { start_line: start as usize, end_line: end as usize, new_text });
    }
    Ok(TabEditOp::ReplaceAll { new_text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_approval_cannot_overwrite_unseen_changes_or_retarget_a_create() {
        let dir = tempfile::tempdir().unwrap();
        let root = Some(dir.path());
        let bridge = editor::NullEditorBridge;
        let mut turn = TurnCheckpoint::new(1);
        let cancel = AtomicBool::new(false);
        let path = dir.path().join("note.txt");
        let args = json!({"path":"note.txt","content":"intended"});
        let (_, creation) = approval_preview("write_file", &args, root, &bridge).unwrap();
        let other = json!({"path":"other.txt","content":"intended"});
        assert!(
            execute_standard_tool("write_file", &other, root, &bridge, &mut turn, &cancel, creation.clone()).is_err()
        );
        assert!(!dir.path().join("other.txt").exists());
        std::fs::write(&path, "unexpected").unwrap();
        assert!(execute_standard_tool("write_file", &args, root, &bridge, &mut turn, &cancel, creation).is_err());
        for name in ["write_file", "edit_file", "delete_file"] {
            let args = json!({"path":"note.txt","content":"overwrite","new_text":"replace"});
            let (_, approval) = approval_preview(name, &args, root, &bridge).unwrap();
            let newer = std::fs::read_to_string(&path).unwrap() + "!";
            std::fs::write(&path, &newer).unwrap();
            assert!(execute_standard_tool(name, &args, root, &bridge, &mut turn, &cancel, approval).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
            assert_eq!(turn.disk_paths().count(), 0);
        }
        let (preview, approval) = approval_preview("write_file", &args, root, &bridge).unwrap();
        assert!(preview.unwrap().contains("intended"));
        execute_standard_tool("write_file", &args, root, &bridge, &mut turn, &cancel, approval).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "intended");
    }

    #[test]
    fn risk_matrix_classification_and_declarations_gate_mutations_correctly() {
        // Complete ToolRisk x ApprovalMode matrix.
        let matrix = [
            (ToolRisk::Read, false, false, false, false),
            (ToolRisk::Edit, true, false, false, true),
            (ToolRisk::Destructive, true, true, false, true),
            (ToolRisk::Shell, true, true, false, true),
        ];
        for (risk, ask, auto_edit, yolo, mutating) in matrix {
            assert_eq!(risk.needs_approval(ApprovalMode::Ask), ask);
            assert_eq!(risk.needs_approval(ApprovalMode::AutoEdit), auto_edit);
            assert_eq!(risk.needs_approval(ApprovalMode::Yolo), yolo);
            assert_eq!(risk.is_mutating(), mutating);
        }

        // Known + unknown fallback risk classification.
        assert_eq!(classify_risk("read_file"), ToolRisk::Read);
        assert_eq!(classify_risk("update_todos"), ToolRisk::Read);
        assert_eq!(classify_risk("edit_file"), ToolRisk::Edit);
        assert_eq!(classify_risk("delete_file"), ToolRisk::Destructive);
        assert_eq!(classify_risk("run_shell"), ToolRisk::Shell);
        assert_eq!(classify_risk("totally_unknown_tool"), ToolRisk::Shell);

        // declarations(allow_subagents, read_only) across all 4 combinations.
        let has = |decls: &[ToolDeclaration], name: &str| decls.iter().any(|d| d.name == name);
        let ro_no_sub = declarations(false, true);
        let ro_sub = declarations(true, true);
        let rw_no_sub = declarations(false, false);
        let rw_sub = declarations(true, false);

        assert!(!has(&ro_no_sub, "spawn_subagents") && !has(&ro_no_sub, "write_file") && !has(&ro_no_sub, "run_shell"));
        assert!(has(&ro_sub, "spawn_subagents") && !has(&ro_sub, "edit_document"));
        assert!(!has(&rw_no_sub, "spawn_subagents") && has(&rw_no_sub, "write_file") && has(&rw_no_sub, "delete_file"));
        assert!(has(&rw_sub, "spawn_subagents") && has(&rw_sub, "run_shell"));
    }

    #[test]
    fn meta_tool_parsers_reject_missing_or_malformed_json_and_bound_items() {
        // parse_todos_arg
        assert!(parse_todos_arg(&json!({})).is_err());
        assert!(parse_todos_arg(&json!({"items": "not-an-array"})).is_err());
        let todos = parse_todos_arg(&json!({
            "items": [
                {"title": "   ", "status": "done"},
                {"id": "t1", "title": "Build", "status": "in_progress", "owner": "worker"},
                {"title": "Ship", "status": "completed"}
            ]
        }))
        .unwrap();
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].id, "t1");
        assert_eq!(todos[0].status, TodoStatus::InProgress);
        assert_eq!(todos[0].owner.as_deref(), Some("worker"));
        assert_eq!(todos[1].status, TodoStatus::Done);

        // parse_question_arg
        assert!(parse_question_arg(&json!({})).is_err());
        assert!(parse_question_arg(&json!({"question": "   "})).is_err());
        let q = parse_question_arg(&json!({
            "question": "Pick one",
            "options": ["A", "", "B", "C", "D", "E", "F", "G", "H", "I"],
            "allow_multiple": true,
            "recommended_index": 1
        }))
        .unwrap();
        assert_eq!(q.options.len(), 8);
        assert!(q.allow_multiple);
        assert_eq!(q.recommended_index, Some(1));

        // parse_plan_arg
        assert!(parse_plan_arg(&json!({})).is_err());
        assert!(parse_plan_arg(&json!({"title": "P", "steps": []})).is_err());
        assert!(parse_plan_arg(&json!({"title": "P", "steps": ["  ", 42]})).is_err());
        let plan = parse_plan_arg(&json!({
            "title": "Refactor",
            "summary": "Clean up",
            "steps": ["Step 1", "Step 2"],
            "files": ["src/lib.rs"]
        }))
        .unwrap();
        assert_eq!(plan.title, "Refactor");
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.files, vec!["src/lib.rs"]);
    }
}
