//! Both editors share the same optional smart typing rules.
use super::Tab;
use editor_core::{smart, Document, Selection};
use egui::{Event, Key, Modifiers};

pub(crate) fn smart_selection(
    doc: &mut Document,
    selection: Selection,
    event: &Event,
    indent: &str,
) -> Option<Selection> {
    match event {
        Event::Text(text) if text.chars().count() == 1 => smart::type_char(doc, selection, text.chars().next()?),
        Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if *modifiers == Modifiers::NONE => {
            Some(smart::smart_newline_with_indent(doc, selection, indent))
        }
        Event::Key { key: Key::Backspace, pressed: true, modifiers, .. }
            if *modifiers == Modifiers::NONE
                && selection.is_empty()
                && smart::between_empty_pair(doc.buffer(), selection.head) =>
        {
            Some(smart::smart_backspace(doc, selection))
        }
        _ => None,
    }
}

pub(crate) fn try_smart_selection(
    tab: &mut Tab,
    selection: Selection,
    event: &Event,
    indent: &str,
) -> Option<Selection> {
    let min_added = match event {
        Event::Text(text) if text.chars().count() == 1 => text.len(),
        Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if *modifiers == Modifiers::NONE => 1,
        Event::Key { key: Key::Backspace, .. } => return smart_selection(&mut tab.doc, selection, event, indent),
        _ => return None,
    };
    if !tab.allows_input(min_added, selection.range().len()) {
        return None;
    }
    if tab.format.id() == "markdown"
        && matches!(event, Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if *modifiers == Modifiers::NONE)
    {
        if let Some(next) = markdown_enter(&mut tab.doc, selection) {
            return Some(next);
        }
    }
    smart_selection(&mut tab.doc, selection, event, indent)
}

fn ordered_list_prefix(rest: &str) -> Option<(usize, u64)> {
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 6 || !rest[digits..].starts_with(". ") {
        return None;
    }
    let n = rest[..digits].parse::<u64>().ok()?;
    Some((digits + 2, n))
}

fn markdown_enter(doc: &mut Document, sel: Selection) -> Option<Selection> {
    if !sel.is_empty() {
        return None;
    }
    let buf = doc.buffer();
    let pos = sel.head.min(buf.len());
    let line = buf.line_of(pos);
    let line_start = buf.line_start(line);
    let line_len = buf.line_len(line);
    let sample_len = line_len.min(128);
    let raw = buf.slice_string(line_start..line_start + sample_len);
    let sample = raw.trim_end_matches(['\n', '\r']);
    let indent_len = sample.bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
    let indent = &sample[..indent_len];
    let rest = &sample[indent_len..];

    let (prefix_len, next_prefix) = if let Some((bullet, task_len)) =
        ["- ", "* ", "+ "].iter().find_map(|b| rest.starts_with(*b).then_some(&b[..1])).and_then(|bullet| {
            let after = &rest[2..];
            ["[ ]", "[x]", "[X]"]
                .iter()
                .find(|t| after.starts_with(**t) && after.as_bytes().get(3).is_none_or(|b| *b == b' '))
                .map(|_| {
                    let has_space = after.as_bytes().get(3) == Some(&b' ');
                    (bullet, 2 + 3 + usize::from(has_space))
                })
        }) {
        (task_len, format!("{indent}{bullet} [ ] "))
    } else if let Some(bullet) = ["- ", "* ", "+ "].iter().find(|b| rest.starts_with(**b)).map(|b| &b[..1]) {
        (2, format!("{indent}{bullet} "))
    } else if let Some((num_len, n)) = ordered_list_prefix(rest) {
        (num_len, format!("{indent}{}. ", n.saturating_add(1)))
    } else if rest.starts_with("> ") || rest == ">" {
        (if rest.starts_with("> ") { 2 } else { 1 }, format!("{indent}> "))
    } else {
        return None;
    };

    if pos < line_start + indent_len + prefix_len {
        return None;
    }
    let empty_line = line_len <= 128 && rest[prefix_len..].trim().is_empty() && pos == line_start + sample.len();
    if empty_line {
        doc.edit(line_start..line_start + sample.len(), "", false);
        return Some(Selection::caret(line_start));
    }
    let insert = format!("\n{next_prefix}");
    doc.edit(pos..pos, &insert, false);
    Some(Selection::caret(pos + insert.len()))
}

impl Tab {
    pub(crate) fn smart_event(&mut self, event: &Event, indent: &str) -> bool {
        let selection = Selection { anchor: self.caret.start, head: self.caret.end };
        let Some(next) = try_smart_selection(self, selection, event, indent) else { return false };
        self.resync_mirror();
        self.touch();
        self.caret = next.range();
        self.pending_select = Some(next.range());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_editor_paths_share_pair_and_indent_behavior() {
        let mut tab = Tab::untitled(1);
        let mut doc = Document::new();
        let event = Event::Text("{".into());
        assert!(tab.smart_event(&event, "    "));
        let next = smart_selection(&mut doc, Selection::caret(0), &event, "    ").unwrap();
        assert_eq!(tab.text(), doc.to_text());
        assert_eq!(tab.caret, next.range());
        let enter = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert!(tab.smart_event(&enter, "    "));
        let next = smart_selection(&mut doc, next, &enter, "    ").unwrap();
        assert_eq!(tab.text(), doc.to_text());
        assert_eq!(tab.caret, next.range());
        assert_eq!(doc.to_text(), "{\n    \n}");
    }

    #[test]
    fn markdown_enter_continues_and_clears_lists_tasks_numbers_and_quotes() {
        let enter = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let md = formats::registry::by_id("markdown").expect("markdown format");

        let mut tab = Tab::untitled(2);
        tab.format = md.clone();
        tab.doc.set_text("- [x] first");
        tab.caret = 11..11;
        assert!(tab.smart_event(&enter, "  "));
        assert_eq!(tab.text(), "- [x] first\n- [ ] ");
        assert!(tab.smart_event(&enter, "  "));
        assert_eq!(tab.text(), "- [x] first\n");

        let mut num = Tab::untitled(3);
        num.format = md.clone();
        num.doc.set_text("  3. item");
        num.caret = 9..9;
        assert!(num.smart_event(&enter, "  "));
        assert_eq!(num.text(), "  3. item\n  4. ");

        let mut quote = Tab::untitled(4);
        quote.format = md;
        quote.doc.set_text("> note");
        quote.caret = 6..6;
        assert!(quote.smart_event(&enter, "  "));
        assert_eq!(quote.text(), "> note\n> ");
        assert!(quote.smart_event(&enter, "  "));
        assert_eq!(quote.text(), "> note\n");
    }
}
