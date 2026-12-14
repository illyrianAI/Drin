//! SDK for Drin extensions (ABI v1).
//!
//! Implement [`Extension`] for a `Default` type and call [`export!`]. Handlers are plain Rust: unit-test them
//! natively with [`testing::TestHost::context`], then build with `cargo build --release --target wasm32-unknown-unknown` and
//! pack with `extkit pack`. See `docs/extensions/getting-started.md`.
//!
//! ```
//! use drin_ext::{CommandResult, Context, Extension};
//!
//! #[derive(Default)]
//! struct Reverse;
//!
//! impl Extension for Reverse {
//!     fn command(&mut self, id: &str, input: &str, _cx: &mut Context) -> CommandResult {
//!         match id {
//!             "reverse" => CommandResult::Replace(input.chars().rev().collect()),
//!             _ => CommandResult::Message(format!("unknown command {id}")),
//!         }
//!     }
//! }
//!
//! let mut cx = drin_ext::testing::host();
//! assert_eq!(Reverse.command("reverse", "abc", &mut cx.context()), CommandResult::Replace("cba".into()));
//! ```

#[cfg(target_arch = "wasm32")]
mod ffi;
mod guest;
mod host;
mod json;
pub mod testing;

pub use host::{Context, FakeHost, Host, Level};
pub use json::Json;

/// Returns `true` if the host has requested cooperative cancellation for the current invocation.
pub fn is_cancelled() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        ffi::is_cancelled()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Reports bounded progress (`pct` clamped to `0..=100`, `msg` truncated to at most 128 UTF-8 bytes) to the host.
pub fn report_progress(pct: u8, msg: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        ffi::report_progress(pct, msg);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (pct, msg);
    }
}

/// Optional document metadata attached by Drin to request envelopes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentMeta {
    pub filename: Option<String>,
    pub extension: Option<String>,
    pub language_id: Option<String>,
    pub caret_line: Option<u32>,
    pub caret_col: Option<u32>,
    pub selection_len: Option<u32>,
}

/// Visual tone for a rich status-bar item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusTone {
    #[default]
    Normal,
    Warn,
    Error,
    Accent,
}

/// Rich status-bar item returned by [`Extension::status_rich`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub tooltip: Option<String>,
    pub tone: StatusTone,
    pub command: Option<String>,
}

impl Status {
    pub fn text(text: impl Into<String>) -> Self {
        Self { text: text.into(), tooltip: None, tone: StatusTone::Normal, command: None }
    }
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
    pub fn with_tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }
    pub fn with_command(mut self, command: impl Into<String>) -> Self {
        self.command = Some(command.into());
        self
    }
}

/// One node in a sandboxed extension [`ViewModel::Tree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewNode {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub action: Option<String>,
    pub children: Vec<ViewNode>,
}

impl ViewNode {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), detail: None, action: None, children: Vec::new() }
    }
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }
    pub fn with_children(mut self, children: Vec<ViewNode>) -> Self {
        self.children = children;
        self
    }
}

/// One item in a sandboxed extension [`ViewModel::List`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewItem {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub badge: Option<String>,
    pub action: Option<String>,
}

impl ViewItem {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), detail: None, badge: None, action: None }
    }
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    pub fn with_badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = Some(badge.into());
        self
    }
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }
}

/// One key/value row in a sandboxed extension [`ViewModel::KeyValue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewKv {
    pub key: String,
    pub value: String,
    pub action: Option<String>,
}

impl ViewKv {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self { key: key.into(), value: value.into(), action: None }
    }
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }
}

/// Declarative, host-rendered model returned by [`Extension::view_render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewModel {
    Tree(Vec<ViewNode>),
    List(Vec<ViewItem>),
    KeyValue(Vec<ViewKv>),
    Markdown(String),
    Empty(String),
}

/// Re-exports used by [`export!`]; not part of the API.
#[doc(hidden)]
pub mod __private {
    pub use crate::guest::{alloc, call};
}

/// An error an extension reports; shown to the user (as a diagnostic for formats). It does not disable the extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    /// 1-based position, if the error has one.
    pub line: Option<u32>,
    pub col: Option<u32>,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), line: None, col: None }
    }

    pub fn at(message: impl Into<String>, line: u32, col: u32) -> Self {
        Self { message: message.into(), line: Some(line), col: Some(col) }
    }
}

/// What a command asks Drin to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandResult {
    /// Replace exactly the text the command received (one undo step).
    Replace(String),
    /// Show a short message.
    Message(String),
    Nothing,
    Error(Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub line: u32,
    pub col: u32,
    pub message: String,
}

impl Diagnostic {
    pub fn error(line: u32, col: u32, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, line, col, message: message.into() }
    }
    pub fn warning(line: u32, col: u32, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, ..Self::error(line, col, message) }
    }
    pub fn info(line: u32, col: u32, message: impl Into<String>) -> Self {
        Self { severity: Severity::Info, ..Self::error(line, col, message) }
    }
}

/// A preview Drin renders for the extension (it never draws its own UI).
#[derive(Debug, Clone, PartialEq)]
pub enum Preview {
    None,
    Markdown(String),
    /// Any JSON value, shown as a collapsible tree (at most 64 levels and 100 000 nodes).
    Tree(Json),
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        truncated: bool,
    },
}

/// A completion offered for the word before the caret; choosing it replaces that word with `label`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub detail: Option<String>,
}

impl Completion {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), detail: None }
    }
}

/// A word the spelling provider does not know, with up to 8 suggestions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misspelling {
    pub word: String,
    pub suggestions: Vec<String>,
}

/// One outline entry: a 1-based line, a level (1-6) and a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub line: u32,
    pub level: u8,
    pub title: String,
}

/// Decoded text and metadata returned by a binary document codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeResult {
    pub text: String,
    /// True if the original binary contained elements (images, layout, comments) not preserved on save.
    pub lossy: bool,
    pub warnings: Vec<String>,
    pub title: Option<String>,
}

impl DecodeResult {
    pub fn clean(text: impl Into<String>) -> Self {
        Self { text: text.into(), lossy: false, warnings: Vec::new(), title: None }
    }

    pub fn lossy(text: impl Into<String>, warnings: Vec<String>) -> Self {
        Self { text: text.into(), lossy: true, warnings, title: None }
    }
}

/// The current values of the extension's declared settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings(pub Json);

impl Settings {
    pub fn bool(&self, id: &str) -> Option<bool> {
        self.0.get(id).and_then(Json::as_bool)
    }
    pub fn int(&self, id: &str) -> Option<i64> {
        self.0.get(id).and_then(Json::as_i64)
    }
    pub fn str(&self, id: &str) -> Option<&str> {
        self.0.get(id).and_then(Json::as_str)
    }
}

/// An extension. Every method has a default, so implement only what your manifest contributes.
pub trait Extension: Default + 'static {
    /// Called when the module is loaded and whenever a setting changes.
    fn activate(&mut self, _settings: &Settings, _cx: &mut Context) -> Result<(), Error> {
        Ok(())
    }

    fn command(&mut self, id: &str, _input: &str, _cx: &mut Context) -> CommandResult {
        CommandResult::Error(Error::new(format!("unknown command `{id}`")))
    }

    fn format(&mut self, format: &str, _text: &str, _cx: &mut Context) -> Result<String, Error> {
        Err(Error::new(format!("`{format}` has no formatter")))
    }

    fn minify(&mut self, format: &str, _text: &str, _cx: &mut Context) -> Result<String, Error> {
        Err(Error::new(format!("`{format}` has no minifier")))
    }

    fn validate(&mut self, _format: &str, _text: &str, _cx: &mut Context) -> Vec<Diagnostic> {
        Vec::new()
    }

    fn preview(&mut self, _format: &str, _text: &str, _cx: &mut Context) -> Result<Preview, Error> {
        Ok(Preview::None)
    }

    /// Completions for `prefix` (the word before the caret); `line` is the line up to the caret. At most 64.
    fn complete(&mut self, _provider: &str, _prefix: &str, _line: &str, _cx: &mut Context) -> Vec<Completion> {
        Vec::new()
    }

    /// The words (at most 256 per call) that are misspelled.
    fn spell(&mut self, _provider: &str, _words: &[&str], _cx: &mut Context) -> Vec<Misspelling> {
        Vec::new()
    }

    /// Short status-bar text for the document (at most 64 characters), or `None`.
    fn status(&mut self, _provider: &str, _text: &str, _cx: &mut Context) -> Option<String> {
        None
    }

    /// Rich status-bar entry (text + optional tooltip, tone, and click command). Defaults to [`Self::status`].
    fn status_rich(&mut self, provider: &str, text: &str, cx: &mut Context) -> Option<Status> {
        self.status(provider, text, cx).map(Status::text)
    }

    /// The document's outline (at most 2000 entries).
    fn outline(&mut self, _provider: &str, _text: &str, _cx: &mut Context) -> Vec<OutlineItem> {
        Vec::new()
    }

    /// Decodes raw binary file bytes for `codec` into editable UTF-8 text (e.g. Markdown).
    fn decode(&mut self, codec: &str, _bytes: &[u8], _cx: &mut Context) -> Result<DecodeResult, Error> {
        Err(Error::new(format!("`{codec}` does not support decoding")))
    }

    /// Encodes editable UTF-8 text into raw binary file bytes for `codec`.
    fn encode(&mut self, codec: &str, _text: &str, _cx: &mut Context) -> Result<Vec<u8>, Error> {
        Err(Error::new(format!("`{codec}` does not support encoding")))
    }

    /// Renders a contributed extension view into a bounded [`ViewModel`].
    fn view_render(&mut self, _view: &str, _text: &str, _cx: &mut Context) -> Result<ViewModel, Error> {
        Ok(ViewModel::Empty(String::new()))
    }

    /// Handles a user action triggered inside a contributed extension view.
    fn view_action(
        &mut self,
        view: &str,
        action: &str,
        _item: Option<&str>,
        _text: &str,
        _cx: &mut Context,
    ) -> CommandResult {
        CommandResult::Error(Error::new(format!("unknown action `{action}` for view `{view}`")))
    }
}

/// Exports `$ty` (an [`Extension`]) as the module's ABI v1 entry points. Use once, in the crate root.
#[macro_export]
macro_rules! export {
    ($ty:ty) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn rp_abi() -> i32 {
            1
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn rp_alloc(len: i32) -> i32 {
            $crate::__private::alloc(len)
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn rp_call(ptr: i32, len: i32) -> i64 {
            $crate::__private::call::<$ty>(ptr, len)
        }
    };
}
