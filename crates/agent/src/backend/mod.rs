//! Provider-agnostic `AgentBackend` trait plus Gemini API and Gemini CLI (`--acp`) implementations.

pub mod gemini_acp;
pub mod gemini_api;

use crate::{
    error::AgentError,
    types::{GroundingSource, ModelInfo, TokenUsage},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::AtomicBool;

/// Curated active Gemini 4 & 3.x models shown before live `/v1beta/models` refresh.
pub fn curated_gemini_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo {
            id: "gemini-4-hydrogen".into(),
            display_name: "Gemini 4 Hydrogen".into(),
            description: "Default general-purpose Gemini 4 model for documents & everyday agent tasks".into(),
        },
        ModelInfo {
            id: "gemini-4-neon".into(),
            display_name: "Gemini 4 Neon".into(),
            description: "High-speed reasoning and coding model for fast technical workflows".into(),
        },
        ModelInfo {
            id: "gemini-4-carbon".into(),
            display_name: "Gemini 4 Carbon".into(),
            description: "Flagship deep reasoning model for complex analysis and multi-file engineering".into(),
        },
        ModelInfo {
            id: "gemini-3.8-flash".into(),
            display_name: "Gemini 3.8 Flash".into(),
            description: "Fast agentic reasoning & coding workhorse with configurable thinking".into(),
        },
        ModelInfo {
            id: "gemini-3.6-flash".into(),
            display_name: "Gemini 3.6 Flash".into(),
            description: "Cost-efficient fast flash model for summaries and quick edits".into(),
        },
        ModelInfo {
            id: "gemini-3.1-flash-lite".into(),
            display_name: "Gemini 3.1 Flash-Lite".into(),
            description: "Ultra-fast lightweight model for high-frequency text edits".into(),
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDeclaration {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
    /// Preserved verbatim for Gemini 2.5/3 thinking models on multi-turn tool calls.
    #[serde(default)]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub call_id: String,
    pub name: String,
    pub content: String,
    pub is_error: bool,
}

#[derive(Debug, Clone)]
pub enum TurnMessage {
    User(String),
    Model { text: String, thought: String, tool_calls: Vec<ModelToolCall> },
    ToolResponses(Vec<ToolOutput>),
}

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub model: String,
    pub system_prompt: String,
    pub messages: Vec<TurnMessage>,
    pub tools: Vec<ToolDeclaration>,
    pub thinking: bool,
    pub search_grounding: bool,
    pub temperature: Option<f32>,
}

#[derive(Debug, Clone)]
pub enum StreamDelta {
    Thought(String),
    Text(String),
    ToolCall(ModelToolCall),
    Sources(Vec<GroundingSource>),
    Usage(TokenUsage),
}

#[derive(Debug, Clone, Default)]
pub struct TurnResponse {
    pub text: String,
    pub thought: String,
    pub tool_calls: Vec<ModelToolCall>,
    pub sources: Vec<GroundingSource>,
    pub usage: TokenUsage,
}

/// Provider abstraction for native agent turns (`GeminiApiBackend` today; extensible to future providers).
pub trait AgentBackend: Send {
    fn stream_turn(
        &mut self,
        req: &TurnRequest,
        cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(StreamDelta),
    ) -> Result<TurnResponse, AgentError>;

    fn list_models(&mut self, _cancel: &AtomicBool) -> Result<Vec<ModelInfo>, AgentError> {
        Ok(curated_gemini_models())
    }
}
