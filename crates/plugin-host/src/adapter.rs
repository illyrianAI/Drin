//! Lets a sandboxed ABI v1 module stand in wherever the app expects a built-in `Format`.
//! Every call goes through the module's [`ExtensionSlot`].

use crate::{
    abi::{self, Kind, Severity},
    ExtensionSlot, PluginError,
};
use formats_core::{Buffer, Diagnostic, Format, FormatLimits, FormatResult, Preview};
use std::sync::{atomic::AtomicBool, Arc};

/// What a manifest declares about one contributed format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatSpec {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    pub format: bool,
    pub minify: bool,
    pub validate: bool,
    pub preview: bool,
}

pub struct PluginFormat {
    slot: Arc<ExtensionSlot>,
    spec: FormatSpec,
}

impl PluginFormat {
    /// A format contributed by an ABI v1 extension.
    pub fn new(slot: Arc<ExtensionSlot>, spec: FormatSpec) -> Self {
        Self { slot, spec }
    }

    pub fn slot(&self) -> &Arc<ExtensionSlot> {
        &self.slot
    }

    pub fn spec(&self) -> &FormatSpec {
        &self.spec
    }

    fn diagnostic(&self, e: PluginError) -> Diagnostic {
        Diagnostic::new(format!("extension `{}`: {e}", self.slot.id()))
    }

    /// One ABI v1 request, decoded inside the slot so a malformed response disables the extension like a trap. An
    /// error the extension reported itself becomes a diagnostic and leaves it enabled.
    fn request<T>(
        &self,
        kind: Kind,
        text: &str,
        cancel: Option<&AtomicBool>,
        decode: impl FnOnce(abi::Response) -> Result<T, PluginError>,
    ) -> FormatResult<T> {
        self.request_chunks(kind, text.len(), [text], cancel, decode)
    }

    fn request_chunks<'a, T>(
        &self,
        kind: Kind,
        len: usize,
        chunks: impl IntoIterator<Item = &'a str>,
        cancel: Option<&AtomicBool>,
        decode: impl FnOnce(abi::Response) -> Result<T, PluginError>,
    ) -> FormatResult<T> {
        let meta = abi::format_meta(&self.spec.id);
        self.slot
            .call(|p| match abi::reported(p.request_chunks(kind, &meta, len, chunks, cancel)?)? {
                Ok(response) => decode(response).map(Ok),
                Err(reported) => Ok(Err(reported)),
            })
            .map_err(|e| self.diagnostic(e))?
            .map_err(|r| r.to_diagnostic())
    }

    fn text(&self, kind: Kind, text: &str, cancel: Option<&AtomicBool>) -> FormatResult<String> {
        self.request(kind, text, cancel, |r| Ok(r.payload))
    }

    /// Cancellable format call for background workers holding an `AtomicBool` cancel flag.
    pub fn format_cancellable(&self, text: &str, cancel: Option<&AtomicBool>) -> FormatResult<String> {
        if !self.spec.format {
            return Err(Diagnostic::new(format!("{} has no formatter", self.spec.name)));
        }
        self.text(Kind::Format, text, cancel)
    }

    /// Cancellable minify call for background workers holding an `AtomicBool` cancel flag.
    pub fn minify_cancellable(&self, text: &str, cancel: Option<&AtomicBool>) -> FormatResult<String> {
        if !self.spec.minify {
            return Err(Diagnostic::new(format!("{} does not support minify", self.spec.name)));
        }
        self.text(Kind::Minify, text, cancel)
    }

    /// Cancellable preview call for background workers holding an `AtomicBool` cancel flag.
    pub fn preview_cancellable(&self, text: &str, cancel: Option<&AtomicBool>) -> FormatResult<Preview> {
        if !self.spec.preview {
            return self.validate_cancellable(text, cancel).map(|()| Preview::None);
        }
        self.request(Kind::Preview, text, cancel, abi::decode_preview)
    }

    /// Cancellable validation call; surfaces the first `Severity::Error` diagnostic (matching `Format::validate`).
    pub fn validate_cancellable(&self, text: &str, cancel: Option<&AtomicBool>) -> FormatResult<()> {
        if !self.spec.validate {
            return Ok(());
        }
        let findings = self.request(Kind::Validate, text, cancel, |r| abi::decode_diagnostics(&r))?;
        match findings.into_iter().find(|f| f.severity == Severity::Error) {
            Some(f) => Err(Diagnostic::at(f.message, f.line, f.col)),
            None => Ok(()),
        }
    }
}

impl Format for PluginFormat {
    fn id(&self) -> &str {
        &self.spec.id
    }
    fn name(&self) -> &str {
        &self.spec.name
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Owned(self.spec.extensions.iter().map(String::as_str).collect())
    }
    fn matches_extension(&self, ext: &str) -> bool {
        self.spec.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))
    }
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 4 * 1024 * 1024, max_preview_bytes: 256 * 1024 }
    }
    fn is_sandboxed(&self) -> bool {
        true
    }
    fn is_available(&self) -> bool {
        !self.slot.is_revoked()
    }
    fn can_format(&self) -> bool {
        self.spec.format
    }
    fn format(&self, text: &str) -> FormatResult<String> {
        self.format_cancellable(text, None)
    }
    fn format_buffer_to(&self, buffer: &Buffer, out: &mut dyn std::fmt::Write) -> FormatResult<()> {
        if !self.spec.format {
            return Err(Diagnostic::new(format!("{} has no formatter", self.spec.name)));
        }
        let formatted = self.request_chunks(Kind::Format, buffer.len(), buffer.chunks(), None, |r| Ok(r.payload))?;
        out.write_str(&formatted).map_err(|_| Diagnostic::new("failed to write formatted text"))
    }
    fn can_minify(&self) -> bool {
        self.spec.minify
    }
    fn minify(&self, text: &str) -> FormatResult<String> {
        self.minify_cancellable(text, None)
    }
    fn minify_buffer_to(&self, buffer: &Buffer, out: &mut dyn std::fmt::Write) -> FormatResult<()> {
        if !self.spec.minify {
            return Err(Diagnostic::new(format!("{} does not support minify", self.spec.name)));
        }
        let minified = self.request_chunks(Kind::Minify, buffer.len(), buffer.chunks(), None, |r| Ok(r.payload))?;
        out.write_str(&minified).map_err(|_| Diagnostic::new("failed to write minified text"))
    }
    /// Validates `text`, returning the first `Severity::Error` diagnostic to match `formats::Format::validate`.
    fn validate(&self, text: &str) -> FormatResult<()> {
        self.validate_cancellable(text, None)
    }
    fn preview(&self, text: &str) -> FormatResult<Preview> {
        self.preview_cancellable(text, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExtensionSlot, Loader, Plugin};

    struct UnusedLoader;
    impl Loader for UnusedLoader {
        fn load(&self) -> Result<Plugin, PluginError> {
            Err(PluginError::Cancelled)
        }
    }

    #[test]
    fn capability_flags_mirror_format_spec() {
        let slot = ExtensionSlot::new("acme.ext", Box::new(UnusedLoader));
        let only_minify = PluginFormat::new(
            slot.clone(),
            FormatSpec {
                id: "acme-min".into(),
                name: "Min".into(),
                extensions: vec!["min".into()],
                format: false,
                minify: true,
                validate: false,
                preview: false,
            },
        );
        assert!(!only_minify.can_format());
        assert!(only_minify.can_minify());

        let only_format = PluginFormat::new(
            slot,
            FormatSpec {
                id: "acme-fmt".into(),
                name: "Fmt".into(),
                extensions: vec!["fmt".into()],
                format: true,
                minify: false,
                validate: false,
                preview: false,
            },
        );
        assert!(only_format.can_format());
        assert!(!only_format.can_minify());
    }
}
