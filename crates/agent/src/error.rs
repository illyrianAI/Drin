//! Typed errors for `crates/agent`. Never expose raw API keys or internal debug dumps.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("Gemini API key is not configured. Set an API key in Agent settings or GEMINI_API_KEY.")]
    MissingApiKey,
    #[error("Gemini CLI (`gemini`) was not found. Install `@google/gemini-cli` and run `gemini` once to sign in, or switch to API Key mode.")]
    MissingGeminiCli,
    #[error("Cancelled")]
    Cancelled,
    #[error("Authentication failed ({status}): {message}")]
    Auth { status: u16, message: String },
    #[error("Rate limit or quota exceeded ({status}): {message}")]
    RateLimited { status: u16, message: String },
    #[error("Network request failed: {0}")]
    Transport(String),
    #[error("Gemini API returned status {status}: {message}")]
    Api { status: u16, message: String },
    #[error("Gemini CLI protocol error: {0}")]
    Acp(String),
    #[error("Tool `{tool}` failed: {message}")]
    Tool { tool: String, message: String },
    #[error("Storage error: {0}")]
    Storage(String),
    #[error("Invalid configuration: {0}")]
    Config(String),
}

impl AgentError {
    /// Returns a concise, honest message suitable for direct UI display.
    pub fn user_message(&self) -> String {
        self.to_string()
    }
}
