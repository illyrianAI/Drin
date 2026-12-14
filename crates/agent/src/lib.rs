//! Built-in Drin Gemini Agent Harness (`drin.agent`).
//!
//! GUI-free, zero-`unsafe`, dual-engine agent harness supporting both direct Gemini REST/SSE API
//! (`ureq` + `rustls`) and Google Account subscriptions via official `gemini --acp` JSON-RPC 2.0.

pub mod backend;
pub mod checkpoint;
pub mod error;
pub mod harness;
pub mod instructions;
pub mod slash;
pub mod store;
pub mod swarm;
pub mod tools;
pub mod types;

pub use backend::{
    curated_gemini_models,
    gemini_acp::{cli_status, detect_google_cli_state, find_gemini_cli, GoogleCliState},
    AgentBackend,
};
pub use checkpoint::{CheckpointLedger, TabSnapshot, TurnCheckpoint};
pub use error::AgentError;
pub use harness::{
    launch_google_cli_login, start_compact_thread, start_inline_edit, start_install_google_cli, start_refresh_models,
    start_sidebar_turn, ActiveRun, UserReply,
};
pub use instructions::EditorContextSummary;
pub use slash::{
    builtin_commands, discover_workspace_commands, filter_commands, parse_prompt, OrchestrationMode, ParsedPrompt,
    SlashCategory, SlashCommandDef, WorkflowFlags,
};
pub use store::{
    generate_thread_id, load_api_key, load_saved_api_key, now_unix_secs, save_api_key, ApiKeySource, ThreadStore,
};
pub use tools::editor::{EditorBridge, NullEditorBridge, OpenTabInfo, TabEditOp, TabEditOutcome, TabReadResult};
pub use types::{
    AgentConfig, AgentEvent, ApprovalDecision, ApprovalMode, BackendKind, ChatMessage, ContextAttachment,
    GroundingSource, MessageRole, ModelInfo, PlanDecision, PlanProposal, RolePreset, SubagentProgress, SubagentState,
    Thread, ThreadMeta, TodoItem, TodoStatus, TokenUsage, ToolCallRecord, ToolCallStatus, UserAnswer, UserQuestion,
};

#[cfg(test)]
#[path = "harness_tests.rs"]
mod harness_tests;
