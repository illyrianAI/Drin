//! Typed errors returned by the terminal PTY and session layer.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum TerminalError {
    #[error("terminal is not supported on this platform")]
    UnsupportedPlatform,
    #[error("failed to create pseudo-terminal: {0}")]
    PtyCreate(String),
    #[error("failed to spawn shell `{program}`: {reason}")]
    Spawn { program: String, reason: String },
    #[error("failed to resize terminal: {0}")]
    Resize(String),
    #[error("failed to write to terminal: {0}")]
    Write(String),
}
