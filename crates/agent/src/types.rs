//! Core serializable data types for conversations, tools, workflows, todos, and streaming UI events.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Which backend executes turns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    /// Direct native Rust HTTPS to `generativelanguage.googleapis.com` using an API key.
    #[default]
    GeminiApi,
    /// Official `gemini --acp` subprocess using a Google Account subscription (or CLI auth).
    GeminiAcp,
}

impl BackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GeminiApi => "gemini-api",
            Self::GeminiAcp => "gemini-acp",
        }
    }

    pub fn from_setting(s: &str) -> Self {
        match s {
            "gemini-acp" | "cli" | "acp" => Self::GeminiAcp,
            _ => Self::GeminiApi,
        }
    }
}

/// Tool approval policy controlling which operations pause for explicit user confirmation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalMode {
    /// Auto-approve reads/searches; ask before edits, writes, deletes, and shell commands.
    #[default]
    Ask,
    /// Auto-approve reads and file/buffer edits; ask before deletes and shell commands.
    AutoEdit,
    /// Auto-approve every tool call without pausing.
    Yolo,
}

impl ApprovalMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoEdit => "auto-edit",
            Self::Yolo => "yolo",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::AutoEdit => "Auto-Edit",
            Self::Yolo => "YOLO",
        }
    }

    pub fn from_setting(s: &str) -> Self {
        match s {
            "auto-edit" | "auto" => Self::AutoEdit,
            "yolo" => Self::Yolo,
            _ => Self::Ask,
        }
    }
}

/// Harness persona / task focus preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RolePreset {
    #[default]
    Assistant,
    Writer,
    Summarizer,
    Coder,
}

impl RolePreset {
    pub const ALL: [Self; 4] = [Self::Assistant, Self::Writer, Self::Summarizer, Self::Coder];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::Writer => "writer",
            Self::Summarizer => "summarizer",
            Self::Coder => "coder",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Assistant => "Assistant",
            Self::Writer => "Writer",
            Self::Summarizer => "Summarizer",
            Self::Coder => "Coder",
        }
    }

    pub fn from_setting(s: &str) -> Self {
        match s {
            "writer" => Self::Writer,
            "summarizer" => Self::Summarizer,
            "coder" => Self::Coder,
            _ => Self::Assistant,
        }
    }
}

/// Runtime configuration for a single agent run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub backend: BackendKind,
    pub model: String,
    pub approval: ApprovalMode,
    pub role: RolePreset,
    pub thinking: bool,
    pub search_grounding: bool,
    pub custom_instructions: String,
    pub gemini_cli_path: String,
    pub max_steps: usize,
    pub workspace_root: Option<PathBuf>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            backend: BackendKind::GeminiApi,
            model: "gemini-4-hydrogen".into(),
            approval: ApprovalMode::Ask,
            role: RolePreset::Assistant,
            thinking: false,
            search_grounding: false,
            custom_instructions: String::new(),
            gemini_cli_path: String::new(),
            max_steps: 20,
            workspace_root: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub display_name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
}

impl TokenUsage {
    pub fn accumulate(&mut self, other: Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.thinking_tokens = self.thinking_tokens.saturating_add(other.thinking_tokens);
    }

    pub const fn total(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.output_tokens)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundingSource {
    pub title: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextAttachment {
    ActiveDocument {
        #[serde(skip)]
        tab_id: u64,
        #[serde(skip)]
        revision: u64,
        title: String,
        path: Option<PathBuf>,
        char_count: usize,
    },
    Selection {
        title: String,
        start_line: usize,
        end_line: usize,
        text: String,
    },
    OpenTab {
        tab_id: u64,
        title: String,
        path: Option<PathBuf>,
    },
    WorkspaceFile {
        rel_path: String,
    },
}

impl ContextAttachment {
    pub fn chip_label(&self) -> String {
        match self {
            Self::ActiveDocument { title, .. } => format!("Tab: {title}"),
            Self::Selection { start_line, end_line, .. } => {
                if start_line == end_line {
                    format!("Selection L{start_line}")
                } else {
                    format!("Selection L{start_line}-{end_line}")
                }
            }
            Self::OpenTab { title, .. } => format!("Tab: {title}"),
            Self::WorkspaceFile { rel_path } => format!("@{rel_path}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    SystemSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    PendingApproval,
    Running,
    Completed,
    Rejected,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub args_preview: String,
    pub output: String,
    pub diff: Option<String>,
    pub status: ToolCallStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub title: String,
    pub status: TodoStatus,
    #[serde(default)]
    pub owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanProposal {
    pub title: String,
    pub summary: String,
    pub steps: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserQuestion {
    pub question: String,
    pub options: Vec<String>,
    #[serde(default)]
    pub allow_multiple: bool,
    #[serde(default)]
    pub recommended_index: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentProgress {
    pub id: String,
    pub name: String,
    pub role: String,
    pub state: SubagentState,
    pub summary: String,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: u64,
    pub role: MessageRole,
    pub text: String,
    #[serde(default)]
    pub thought: String,
    #[serde(default)]
    pub attachments: Vec<ContextAttachment>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallRecord>,
    #[serde(default)]
    pub subagents: Vec<SubagentProgress>,
    #[serde(default)]
    pub sources: Vec<GroundingSource>,
    #[serde(default)]
    pub plan: Option<PlanProposal>,
    #[serde(default)]
    pub usage: Option<TokenUsage>,
    // Checkpoints are local to one live turn and never survive a reload.
    #[serde(skip)]
    pub checkpoint_id: Option<u64>,
    #[serde(default)]
    pub reverted: bool,
}

impl ChatMessage {
    pub fn user(id: u64, text: String, attachments: Vec<ContextAttachment>) -> Self {
        Self {
            id,
            role: MessageRole::User,
            text,
            thought: String::new(),
            attachments,
            tool_calls: Vec::new(),
            subagents: Vec::new(),
            sources: Vec::new(),
            plan: None,
            usage: None,
            checkpoint_id: None,
            reverted: false,
        }
    }

    pub fn assistant(id: u64) -> Self {
        Self {
            id,
            role: MessageRole::Assistant,
            text: String::new(),
            thought: String::new(),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            subagents: Vec::new(),
            sources: Vec::new(),
            plan: None,
            usage: None,
            checkpoint_id: None,
            reverted: false,
        }
    }
}

/// Lightweight thread index row kept in memory even when full thread bodies are unloaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMeta {
    pub id: String,
    pub title: String,
    pub updated_unix_secs: u64,
    pub message_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub updated_unix_secs: u64,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    pub next_message_id: u64,
}

impl Thread {
    pub fn new(id: String, now_secs: u64) -> Self {
        Self {
            id,
            title: "New thread".into(),
            updated_unix_secs: now_secs,
            messages: Vec::new(),
            todos: Vec::new(),
            next_message_id: 1,
        }
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_message_id;
        self.next_message_id = self.next_message_id.saturating_add(1);
        id
    }

    pub fn meta(&self) -> ThreadMeta {
        ThreadMeta {
            id: self.id.clone(),
            title: self.title.clone(),
            updated_unix_secs: self.updated_unix_secs,
            message_count: self.messages.len(),
        }
    }

    pub fn derive_title_from(&mut self, prompt: &str) {
        if self.title != "New thread" {
            return;
        }
        let cleaned: String = prompt
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("New thread")
            .chars()
            .filter(|c| !c.is_control())
            .take(48)
            .collect();
        if !cleaned.is_empty() {
            self.title = cleaned;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approve,
    Reject { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanDecision {
    Approve,
    Revise { feedback: String },
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAnswer {
    pub selected: Vec<String>,
    pub custom_text: String,
}

impl UserAnswer {
    pub fn format_for_model(&self) -> String {
        let mut parts = Vec::new();
        if !self.selected.is_empty() {
            parts.push(self.selected.join(", "));
        }
        let custom = self.custom_text.trim();
        if !custom.is_empty() {
            parts.push(custom.to_owned());
        }
        if parts.is_empty() {
            "Proceed with recommended option.".into()
        } else {
            parts.join(" — ")
        }
    }
}

/// Live events emitted by the background worker to update the Drin Pro UI.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    StatusLine(String),
    ThoughtDelta(String),
    TextDelta(String),
    ToolCallStarted(ToolCallRecord),
    ToolCallUpdated(ToolCallRecord),
    ApprovalNeeded { call_id: String, tool_name: String, summary: String, diff: Option<String> },
    PlanProposed(PlanProposal),
    QuestionAsked(UserQuestion),
    TodosUpdated(Vec<TodoItem>),
    SubagentUpdated(SubagentProgress),
    SourcesAdded(Vec<GroundingSource>),
    UsageUpdated(TokenUsage),
    CheckpointRecorded { checkpoint_id: u64, summary: String },
    InlineResult { replacement: String, summary: String },
    ModelsListed(Vec<ModelInfo>),
    ThreadCompacted { summary_text: String, kept_tail: usize },
    SetupFinished { ok: bool, message: String },
    RunFinished { usage: TokenUsage, checkpoint_id: Option<u64> },
    RunError(String),
}
