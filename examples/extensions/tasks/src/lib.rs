//! Flagship example extension: a `.todo` task-list format (validate, format, table preview), outline & rich
//! status-bar providers, task commands (`progress`, `toggle-task`, `sort-open`, `archive-done`), and an interactive
//! `Tasks` sidebar view (`contributes.views`).

use drin_ext::{
    CommandResult, Context, Diagnostic, Error, Extension, OutlineItem, Preview, Settings, Status, StatusTone, ViewItem,
    ViewModel,
};
use std::fmt::Write as _;

const MAX_PREVIEW_ROWS: usize = 5000;

#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    Blank,
    Heading {
        level: usize,
        text: &'a str,
    },
    Task {
        done: bool,
        text: &'a str,
    },
    /// Unparseable: (column, message).
    Bad(u32, &'static str),
}

pub fn parse_line(line: &str) -> Line<'_> {
    let lead_cols = line.chars().take_while(|c| c.is_whitespace()).count() as u32;
    let t = line.trim();
    if t.is_empty() {
        return Line::Blank;
    }
    if t.starts_with('#') {
        let level = t.bytes().take_while(|&b| b == b'#').count();
        return Line::Heading { level, text: t[level..].trim() };
    }
    let Some(rest) = t.strip_prefix('[') else {
        return Line::Bad(lead_cols + 1, "expected `[ ]`, `[x]` or `# heading`");
    };
    let Some(close) = rest.find(']') else {
        return Line::Bad(lead_cols + 2, "missing `]`");
    };
    let done = match rest[..close].trim() {
        "" => false,
        "x" | "X" => true,
        _ => return Line::Bad(lead_cols + 2, "the mark must be empty or `x`"),
    };
    Line::Task { done, text: rest[close + 1..].trim() }
}

pub struct Tasks {
    mark: char,
}

impl Default for Tasks {
    fn default() -> Self {
        Self { mark: 'x' }
    }
}

impl Tasks {
    fn toggle_line(&self, text: &str, target_1based: usize) -> Option<String> {
        if target_1based == 0 {
            return None;
        }
        let trailing_nl = text.ends_with('\n');
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let idx = target_1based - 1;
        let line = lines.get(idx)?;
        let Line::Task { done, text: body } = parse_line(line) else {
            return None;
        };
        let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
        let next_mark = if done { ' ' } else { self.mark };
        lines[idx] = format!("{indent}[{next_mark}] {body}");
        let mut out = lines.join("\n");
        if trailing_nl {
            out.push('\n');
        }
        Some(out)
    }

    fn sort_open_first(&self, text: &str) -> String {
        let trailing_nl = text.ends_with('\n');
        let mut out: Vec<String> = Vec::new();
        let mut open_buf: Vec<String> = Vec::new();
        let mut done_buf: Vec<String> = Vec::new();
        let flush = |out: &mut Vec<String>, open: &mut Vec<String>, done: &mut Vec<String>| {
            out.append(open);
            out.append(done);
        };
        for line in text.lines() {
            match parse_line(line) {
                Line::Task { done: false, .. } => open_buf.push(line.to_owned()),
                Line::Task { done: true, .. } => done_buf.push(line.to_owned()),
                _ => {
                    flush(&mut out, &mut open_buf, &mut done_buf);
                    out.push(line.to_owned());
                }
            }
        }
        flush(&mut out, &mut open_buf, &mut done_buf);
        let mut res = out.join("\n");
        if trailing_nl && !res.is_empty() {
            res.push('\n');
        }
        res
    }

    fn archive_done(&self, text: &str) -> String {
        let trailing_nl = text.ends_with('\n');
        let mut kept: Vec<String> = Vec::new();
        let mut archived: Vec<String> = Vec::new();
        let mut in_archive = false;
        for line in text.lines() {
            match parse_line(line) {
                Line::Heading { text: h, .. } if h.eq_ignore_ascii_case("Archive") => {
                    in_archive = true;
                }
                Line::Task { done: true, .. } => archived.push(line.to_owned()),
                _ if in_archive && line.trim().is_empty() => {}
                _ => {
                    if matches!(parse_line(line), Line::Heading { .. }) {
                        in_archive = false;
                    }
                    kept.push(line.to_owned());
                }
            }
        }
        if !archived.is_empty() {
            while kept.last().is_some_and(|l| l.trim().is_empty()) {
                kept.pop();
            }
            if !kept.is_empty() {
                kept.push(String::new());
            }
            kept.push("# Archive".into());
            kept.extend(archived);
        }
        let mut res = kept.join("\n");
        if trailing_nl && !res.is_empty() {
            res.push('\n');
        }
        res
    }
}

impl Extension for Tasks {
    fn activate(&mut self, settings: &Settings, cx: &mut Context) -> Result<(), Error> {
        self.mark = if settings.str("done_mark") == Some("X") { 'X' } else { 'x' };
        cx.debug("activated");
        Ok(())
    }

    fn command(&mut self, id: &str, input: &str, cx: &mut Context) -> CommandResult {
        match id {
            "progress" => {
                let (mut done, mut total) = (0u64, 0u64);
                for line in input.lines() {
                    if let Line::Task { done: d, .. } = parse_line(line) {
                        total += 1;
                        done += u64::from(d);
                    }
                }
                let percent = (done * 100).checked_div(total).unwrap_or(0) as u32;
                let best = cx.get("best").and_then(|b| b.parse::<u32>().ok()).unwrap_or(0).max(percent);
                if !cx.set("best", &best.to_string()) {
                    cx.warn("could not store progress");
                }
                CommandResult::Message(format!("{done} of {total} tasks done ({percent}%, best so far {best}%)"))
            }
            "toggle-task" => {
                let line = cx.document_meta().caret_line.unwrap_or(1) as usize;
                match self.toggle_line(input, line) {
                    Some(next) => CommandResult::Replace(next),
                    None => CommandResult::Message(format!("Line {line} is not a task.")),
                }
            }
            "sort-open" => CommandResult::Replace(self.sort_open_first(input)),
            "archive-done" => CommandResult::Replace(self.archive_done(input)),
            _ => CommandResult::Error(Error::new(format!("unknown command `{id}`"))),
        }
    }

    fn format(&mut self, _format: &str, text: &str, _cx: &mut Context) -> Result<String, Error> {
        let mut out = String::with_capacity(text.len());
        for (i, line) in text.lines().enumerate() {
            match parse_line(line) {
                Line::Blank => {}
                Line::Heading { level, text } => {
                    for _ in 0..level {
                        out.push('#');
                    }
                    if !text.is_empty() {
                        out.push(' ');
                        out.push_str(text);
                    }
                }
                Line::Task { done, text } => {
                    let _ = write!(out, "[{}] {text}", if done { self.mark } else { ' ' });
                }
                Line::Bad(col, message) => return Err(Error::at(message, i as u32 + 1, col)),
            }
            out.push('\n');
        }
        Ok(out)
    }

    fn validate(&mut self, _format: &str, text: &str, _cx: &mut Context) -> Vec<Diagnostic> {
        text.lines()
            .enumerate()
            .filter_map(|(i, line)| match parse_line(line) {
                Line::Bad(col, message) => Some(Diagnostic::error(i as u32 + 1, col, message)),
                Line::Task { text: "", .. } => Some(Diagnostic::warning(i as u32 + 1, 1, "task without text")),
                _ => None,
            })
            .collect()
    }

    fn preview(&mut self, _format: &str, text: &str, _cx: &mut Context) -> Result<Preview, Error> {
        let mut section = String::new();
        let mut rows = Vec::new();
        let mut truncated = false;
        for line in text.lines() {
            match parse_line(line) {
                Line::Heading { text, .. } => section = text.to_owned(),
                Line::Task { done, text } => {
                    if rows.len() == MAX_PREVIEW_ROWS {
                        truncated = true;
                        break;
                    }
                    rows.push(vec![if done { "yes" } else { "" }.into(), text.into(), section.clone()]);
                }
                _ => {}
            }
        }
        Ok(Preview::Table { headers: vec!["Done".into(), "Task".into(), "Section".into()], rows, truncated })
    }

    fn outline(&mut self, _provider: &str, text: &str, _cx: &mut Context) -> Vec<OutlineItem> {
        text.lines()
            .enumerate()
            .filter_map(|(i, line)| match parse_line(line) {
                Line::Heading { level, text } if !text.is_empty() => {
                    Some(OutlineItem { line: i as u32 + 1, level: level.clamp(1, 6) as u8, title: text.to_owned() })
                }
                _ => None,
            })
            .collect()
    }

    fn status_rich(&mut self, _provider: &str, text: &str, _cx: &mut Context) -> Option<Status> {
        let (mut done, mut total) = (0usize, 0usize);
        for line in text.lines() {
            if let Line::Task { done: d, .. } = parse_line(line) {
                total += 1;
                done += usize::from(d);
            }
        }
        if total == 0 {
            return None;
        }
        let open = total - done;
        let pct = done * 100 / total;
        let tone = if open == 0 {
            StatusTone::Accent
        } else if pct < 50 {
            StatusTone::Warn
        } else {
            StatusTone::Normal
        };
        Some(
            Status::text(format!("{done}/{total} tasks ({pct}%)"))
                .with_tooltip(format!("{open} open, {done} done — click for progress summary"))
                .with_tone(tone)
                .with_command("progress"),
        )
    }

    fn view_render(&mut self, _view: &str, text: &str, _cx: &mut Context) -> Result<ViewModel, Error> {
        let mut section = String::new();
        let mut items = Vec::new();
        for (i, line) in text.lines().enumerate() {
            match parse_line(line) {
                Line::Heading { text: h, .. } => section = h.to_owned(),
                Line::Task { done, text: body } => {
                    let line_no = i + 1;
                    let mut item = ViewItem::new(format!("line-{line_no}"), body)
                        .with_badge(if done { "[x]" } else { "[ ]" })
                        .with_action(format!("toggle:{line_no}"));
                    if !section.is_empty() {
                        item = item.with_detail(format!("{section} · L{line_no}"));
                    } else {
                        item = item.with_detail(format!("L{line_no}"));
                    }
                    items.push(item);
                    if items.len() >= 500 {
                        break;
                    }
                }
                _ => {}
            }
        }
        if items.is_empty() {
            Ok(ViewModel::Empty("Open a .todo file with `[ ]` or `[x]` lines to see tasks here.".into()))
        } else {
            Ok(ViewModel::List(items))
        }
    }

    fn view_action(
        &mut self,
        _view: &str,
        action: &str,
        _item: Option<&str>,
        text: &str,
        _cx: &mut Context,
    ) -> CommandResult {
        if let Some(rest) = action.strip_prefix("toggle:") {
            if let Ok(line_no) = rest.parse::<usize>() {
                if let Some(next) = self.toggle_line(text, line_no) {
                    return CommandResult::Replace(next);
                }
            }
        }
        CommandResult::Nothing
    }
}

drin_ext::export!(Tasks);

#[cfg(test)]
mod tests {
    use super::*;
    use drin_ext::testing;

    #[test]
    fn parses_lines() {
        assert_eq!(parse_line("  [x] ship it "), Line::Task { done: true, text: "ship it" });
        assert_eq!(parse_line("[] later"), Line::Task { done: false, text: "later" });
        assert_eq!(parse_line("# Today"), Line::Heading { level: 1, text: "Today" });
        assert_eq!(parse_line("## Subheading"), Line::Heading { level: 2, text: "Subheading" });
        assert!(matches!(parse_line("[?] what"), Line::Bad(2, _)));
        assert!(matches!(parse_line("  [?] what"), Line::Bad(4, _)));
        assert!(matches!(parse_line("nope"), Line::Bad(1, _)));
        assert!(matches!(parse_line("   nope"), Line::Bad(4, _)));
    }

    #[test]
    fn default_uses_x_mark_and_formats_multi_hash_headings() {
        let mut host = testing::host();
        let mut t = Tasks::default();
        assert_eq!(t.mark, 'x');
        assert_eq!(
            t.format("todo", "## Subheading\n###Deep\n[X] done", &mut host.context()).unwrap(),
            "## Subheading\n### Deep\n[x] done\n"
        );
    }

    #[test]
    fn preview_truncates_at_cap() {
        let mut host = testing::host();
        let mut t = Tasks::default();
        let input = "[ ] item\n".repeat(MAX_PREVIEW_ROWS + 5);
        let Ok(Preview::Table { rows, truncated, .. }) = t.preview("todo", &input, &mut host.context()) else {
            panic!()
        };
        assert_eq!(rows.len(), MAX_PREVIEW_ROWS);
        assert!(truncated);
    }

    #[test]
    fn formats_validates_previews_and_remembers_progress() {
        let mut host = testing::host();
        let mut t = Tasks::default();
        assert_eq!(
            t.format("todo", "#Today\n[X]  a\n\n[]b", &mut host.context()).unwrap(),
            "# Today\n[x] a\n\n[ ] b\n"
        );
        let found = t.validate("todo", "[x] a\n[?] b\n[ ]", &mut host.context());
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].line, found[0].col), (2, 2));
        let Ok(Preview::Table { rows, truncated, .. }) = t.preview("todo", "# S\n[x] a\n[ ] b", &mut host.context())
        else {
            panic!()
        };
        assert!(!truncated);
        assert_eq!(rows[0], ["yes", "a", "S"]);
        let msg = t.command("progress", "[x] a\n[ ] b", &mut host.context());
        assert_eq!(msg, CommandResult::Message("1 of 2 tasks done (50%, best so far 50%)".into()));
        let msg = t.command("progress", "[ ] a", &mut host.context());
        assert_eq!(msg, CommandResult::Message("0 of 1 tasks done (0%, best so far 50%)".into()));
    }

    #[test]
    fn outline_status_view_and_task_commands_work() {
        let mut host = testing::host();
        let mut t = Tasks::default();
        let doc = "# Sprint\n[x] done\n[ ] open\n";
        let outline = t.outline("todo-outline", doc, &mut host.context());
        assert_eq!(outline.len(), 1);
        assert_eq!(outline[0].title, "Sprint");

        let status = t.status_rich("todo-status", doc, &mut host.context()).unwrap();
        assert_eq!(status.text, "1/2 tasks (50%)");
        assert_eq!(status.command.as_deref(), Some("progress"));

        let ViewModel::List(items) = t.view_render("board", doc, &mut host.context()).unwrap() else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].action.as_deref(), Some("toggle:2"));

        let toggled = t.view_action("board", "toggle:3", None, doc, &mut host.context());
        assert_eq!(toggled, CommandResult::Replace("# Sprint\n[x] done\n[x] open\n".into()));

        let sorted = t.command("sort-open", doc, &mut host.context());
        assert_eq!(sorted, CommandResult::Replace("# Sprint\n[ ] open\n[x] done\n".into()));

        let archived = t.command("archive-done", doc, &mut host.context());
        assert_eq!(archived, CommandResult::Replace("# Sprint\n[ ] open\n\n# Archive\n[x] done\n".into()));
    }
}
