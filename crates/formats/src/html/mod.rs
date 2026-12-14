//! HTML: indent/normalise and preview as a tree. Uses an in-house lenient tokenizer (no third-party HTML stack);
//! see `lex`, `tree` and `print`. Nesting is capped, parsing is iterative and linear.

mod lex;
mod print;
mod tree;

use crate::{write_failed, Diagnostic, Format, FormatLimits, FormatResult, Preview};
use std::fmt::Write;
use tree::Tree;

pub struct HtmlFormat;

fn build(text: &str) -> FormatResult<Tree<'_>> {
    Tree::build(text).map_err(|e| Diagnostic::new(e.message()))
}

impl Format for HtmlFormat {
    fn id(&self) -> &str {
        "html"
    }
    fn name(&self) -> &str {
        "HTML"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["html", "htm", "xhtml"])
    }

    /// The arena tree costs a few dozen bytes per node (`docs/PERF.md`), so both operations are capped.
    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 4 * 1024 * 1024, max_preview_bytes: 256 * 1024 }
    }

    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }

    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        let tree = build(text)?;
        print::format_to(&tree, out).map_err(write_failed)
    }

    /// Only the tree is built (no JSON preview value on top of it).
    fn validate(&self, text: &str) -> FormatResult<()> {
        build(text).map(|_| ())
    }

    fn preview(&self, text: &str) -> FormatResult<Preview> {
        Ok(Preview::Tree(print::preview(&build(text)?)))
    }
}

#[cfg(test)]
mod tests;
