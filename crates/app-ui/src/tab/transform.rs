//! Whole-document transforms driven by the active format.

use super::Tab;
use formats::{check_format_size, Diagnostic};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_TRANSFORM_INPUT: usize = 128 * 1024 * 1024;
const MAX_TRANSFORM_OUTPUT: usize = 256 * 1024 * 1024;

struct BoundedOutput<'a> {
    inner: &'a mut dyn std::fmt::Write,
    remaining: usize,
    exceeded: bool,
    cancelled: &'a AtomicBool,
}
impl std::fmt::Write for BoundedOutput<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(std::fmt::Error);
        }
        let Some(remaining) = self.remaining.checked_sub(s.len()) else {
            self.exceeded = true;
            return Err(std::fmt::Error);
        };
        self.remaining = remaining;
        self.inner.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    Format,
    Minify,
    SortKeys,
}

pub(crate) fn check_transform(format: &dyn formats::Format, len: usize, kind: Transform) -> Result<(), Diagnostic> {
    if kind == Transform::SortKeys {
        if format.id() != "json" {
            return Err(Diagnostic::new("Choose JSON language before sorting keys (JSONC comments are not sorted)"));
        }
        if len > formats::json_sort::MAX_INPUT {
            return Err(Diagnostic::new("JSON key sorting is limited to 1 MiB"));
        }
    }
    check_format_size(format, len)?;
    if len > MAX_TRANSFORM_INPUT {
        return Err(Diagnostic::new(
            "Document exceeds the formatting work budget; editing and saving remain available",
        ));
    }
    Ok(())
}

fn format_into(
    format: &dyn formats::Format,
    text: &str,
    kind: Transform,
    sink: &mut dyn std::fmt::Write,
    output_limit: usize,
    cancelled: &AtomicBool,
) -> Result<(), Diagnostic> {
    let mut bounded =
        BoundedOutput { inner: sink, remaining: output_limit.min(MAX_TRANSFORM_OUTPUT), exceeded: false, cancelled };
    let result = match kind {
        Transform::Format => format.format_to(text, &mut bounded),
        Transform::Minify => format.minify_to(text, &mut bounded),
        Transform::SortKeys => formats::json_sort::sort_keys_to(text, &mut bounded),
    };
    finish_bounded(result, cancelled, bounded.exceeded)
}

fn format_buffer_into(
    format: &dyn formats::Format,
    buffer: &editor_core::Buffer,
    kind: Transform,
    sink: &mut dyn std::fmt::Write,
    output_limit: usize,
    cancelled: &AtomicBool,
) -> Result<(), Diagnostic> {
    let mut bounded =
        BoundedOutput { inner: sink, remaining: output_limit.min(MAX_TRANSFORM_OUTPUT), exceeded: false, cancelled };
    let result = match kind {
        Transform::Format => format.format_buffer_to(buffer, &mut bounded),
        Transform::Minify => format.minify_buffer_to(buffer, &mut bounded),
        Transform::SortKeys => formats::json_sort::sort_keys_to(&buffer.to_string(), &mut bounded),
    };
    finish_bounded(result, cancelled, bounded.exceeded)
}

fn finish_bounded(result: Result<(), Diagnostic>, cancelled: &AtomicBool, exceeded: bool) -> Result<(), Diagnostic> {
    if cancelled.load(Ordering::Relaxed) {
        Err(Diagnostic::new("Formatting cancelled"))
    } else if exceeded {
        Err(Diagnostic::new("Formatted output exceeds the work budget; document unchanged"))
    } else {
        result
    }
}

pub(crate) fn build_transform(
    buffer: &editor_core::Buffer,
    format: &dyn formats::Format,
    kind: Transform,
    output_limit: usize,
    cancelled: &AtomicBool,
) -> Result<editor_core::Buffer, Diagnostic> {
    check_transform(format, buffer.len(), kind)?;
    if cancelled.load(Ordering::Relaxed) {
        return Err(Diagnostic::new("Formatting cancelled"));
    }
    let mut sink = editor_core::BufferSink::default();
    format_buffer_into(format, buffer, kind, &mut sink, output_limit, cancelled)?;
    Ok(sink.finish())
}

impl Tab {
    /// Applies the transform as one undo step, streaming the result straight into a new rope. Refuses documents
    /// above the format's size limit. On failure the document is untouched and the caret moves to the error.
    pub fn transform(&mut self, kind: Transform) -> Result<(), Diagnostic> {
        let format = self.format.clone();
        check_transform(format.as_ref(), self.doc.buffer().len(), kind)?;
        let result = if self.large {
            let before = self.doc.buffer().clone();
            self.doc.replace_with(|sink| {
                format_buffer_into(format.as_ref(), &before, kind, sink, MAX_TRANSFORM_OUTPUT, &AtomicBool::new(false))
            })
        } else {
            // Small tabs borrow their contiguous String mirror directly.
            let text = self.buffer.as_str();
            self.doc.replace_with(|sink| {
                format_into(format.as_ref(), text, kind, sink, MAX_TRANSFORM_OUTPUT, &AtomicBool::new(false))
            })
        };
        match result {
            Ok(changed) => {
                if changed {
                    self.resync_mirror();
                    self.clamp_selections();
                    self.touch();
                    memtrim::after_work(self.doc.buffer().len());
                }
                Ok(())
            }
            Err(diag) => {
                if let Some(pos) = diag.pos {
                    let at = self.doc.buffer().offset_of(pos);
                    self.pending_select = Some(at..at);
                }
                Err(diag)
            }
        }
    }

    pub(crate) fn apply_transform_buffer(&mut self, buffer: editor_core::Buffer) {
        if self.doc.buffer() != &buffer {
            let len = buffer.len();
            self.doc.replace_buffer(buffer, len.max(self.doc.buffer().len()));
            self.resync_mirror();
            self.clamp_selections();
            self.touch();
            memtrim::after_work(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_sort_is_single_undo_and_duplicate_keys_do_not_mutate_the_document() {
        let mut tab = Tab::untitled(1);
        tab.format = formats::registry::by_id("json").unwrap();
        tab.replace_text(r#"{"z":1e5,"a":-0.0}"#);
        tab.doc.mark_saved();
        tab.transform(Transform::SortKeys).unwrap();
        assert_eq!(tab.text(), "{\n  \"a\": -0.0,\n  \"z\": 1e5\n}\n");
        tab.undo();
        assert_eq!(tab.text(), r#"{"z":1e5,"a":-0.0}"#);
        assert!(!tab.is_dirty());
        tab.replace_text(r#"{"a":1,"\u0061":2}"#);
        tab.doc.mark_saved();
        assert!(tab.transform(Transform::SortKeys).is_err());
        assert_eq!(tab.text(), r#"{"a":1,"\u0061":2}"#);
        assert!(!tab.is_dirty());
    }

    #[test]
    fn bounded_output_never_appends_an_over_budget_piece() {
        use std::fmt::Write;
        let mut result = String::new();
        let mut out =
            BoundedOutput { inner: &mut result, remaining: 5, exceeded: false, cancelled: &AtomicBool::new(false) };
        out.write_str("abc").unwrap();
        assert!(out.write_str("def").is_err());
        assert!(out.exceeded);
        assert_eq!(result, "abc");
    }

    fn tab(text: &str, format_id: &str) -> Tab {
        formats::registry::set_disabled([]);
        let mut t = Tab::untitled(1);
        t.replace_text(text);
        t.format = formats::registry::by_id(format_id).unwrap();
        t.doc.mark_saved();
        t
    }

    #[test]
    fn format_and_minify_are_one_undo_step_each() {
        let _serial = perfkit::serial();
        let mut t = tab(r#"{"a":[1,2],"b":{"c":null}}"#, "json");
        t.transform(Transform::Format).unwrap();
        assert!(t.buffer.starts_with("{\n  \"a\": ["), "{}", t.buffer);
        assert_eq!(t.buffer, t.doc.to_text(), "the widget mirror follows the document");
        assert!(t.is_dirty());
        t.transform(Transform::Minify).unwrap();
        assert_eq!(t.buffer, r#"{"a":[1,2],"b":{"c":null}}"#);
        t.undo();
        assert!(t.buffer.starts_with("{\n"));
        t.undo();
        assert_eq!(t.buffer, r#"{"a":[1,2],"b":{"c":null}}"#);
        assert!(!t.is_dirty());
    }

    #[test]
    fn formatting_already_formatted_text_changes_nothing() {
        let _serial = perfkit::serial();
        let mut t = tab("{\n  \"a\": 1\n}\n", "json");
        let revision = t.revision;
        t.transform(Transform::Format).unwrap();
        assert!(!t.is_dirty() && t.revision == revision, "no history entry for a no-op");
    }

    #[test]
    fn invalid_input_leaves_the_document_untouched_and_points_at_the_error() {
        let _serial = perfkit::serial();
        let mut t = tab("{\n  \"a\": ,\n}", "json");
        let err = t.transform(Transform::Format).unwrap_err();
        assert_eq!(err.pos.map(|p| p.line), Some(2));
        assert_eq!(t.buffer, "{\n  \"a\": ,\n}");
        assert!(!t.is_dirty());
        assert_eq!(
            t.pending_select,
            Some(t.doc.buffer().offset_of(err.pos.unwrap())..t.doc.buffer().offset_of(err.pos.unwrap()))
        );
    }

    #[test]
    fn tree_building_formats_are_refused_above_their_limit_without_touching_the_text() {
        let _serial = perfkit::serial();
        let big = "<p>x</p>\n".repeat(600_000); // > 4 MB
        let mut t = tab(&big, "html");
        let err = t.transform(Transform::Format).unwrap_err();
        assert!(err.message.contains("too large to format"), "{}", err.message);
        assert!(err.pos.is_none() && t.pending_select.is_none());
        assert_eq!(t.doc.buffer().len(), big.len());
    }

    #[test]
    fn large_tabs_format_without_a_widget_mirror() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.json");
        let body = "{\"id\":1,\"name\":\"item\"},".repeat(40_000);
        std::fs::write(&path, format!("[{body}{{}}]")).unwrap();
        let mut t = Tab::open(&path, 1).unwrap();
        assert!(t.is_large());
        t.transform(Transform::Format).unwrap();
        assert!(t.buffer.is_empty(), "large tabs never grow a String mirror");
        assert!(t.doc.buffer().line_text(1).starts_with("  {"));
        t.transform(Transform::Minify).unwrap();
        assert_eq!(t.doc.buffer().len_lines(), 1);
        t.undo();
        t.undo();
        assert!(!t.is_dirty());
    }

    #[test]
    fn unsupported_minify_is_an_error_not_a_panic() {
        let _serial = perfkit::serial();
        let mut t = tab("a = 1\n", "toml");
        assert!(t.transform(Transform::Minify).is_err());
        assert_eq!(t.buffer, "a = 1\n");
    }

    #[test]
    fn shrinking_a_large_tab_clamps_caret_and_view_selection_to_char_boundaries() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.json");
        let pretty = format!("[\n{}\n  1\n]\n", "  \"é\",\n".repeat(12_000));
        std::fs::write(&path, &pretty).unwrap();
        let mut t = Tab::open(&path, 1).unwrap();
        assert!(t.is_large());
        let len = t.doc.buffer().len();
        t.caret = (len - 8)..len;
        t.view.sel = editor_core::Selection { anchor: len - 8, head: len };
        t.transform(Transform::Minify).unwrap();
        let new_len = t.doc.buffer().len();
        assert!(new_len < len);
        assert!(t.caret.end <= new_len);
        assert!(t.view.sel.anchor <= new_len && t.view.sel.head <= new_len);
        assert!(t.doc.buffer().is_char_boundary(t.view.sel.anchor));
        assert!(t.doc.buffer().is_char_boundary(t.view.sel.head));
    }
}
