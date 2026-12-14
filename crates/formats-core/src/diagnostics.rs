//! Error type shared by every format, with an optional source position.

use editor_core::LineCol;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Diagnostic {
    pub message: String,
    pub pos: Option<LineCol>,
}

pub type FormatResult<T> = Result<T, Diagnostic>;

impl Diagnostic {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), pos: None }
    }

    /// 1-based line and column.
    pub fn at(message: impl Into<String>, line: usize, col: usize) -> Self {
        Self { message: message.into(), pos: Some(LineCol { line: line.max(1), col: col.max(1) }) }
    }

    pub fn at_offset(message: impl Into<String>, text: &str, offset: usize) -> Self {
        Self { message: message.into(), pos: Some(LineCol::from_offset(text, offset)) }
    }
}
