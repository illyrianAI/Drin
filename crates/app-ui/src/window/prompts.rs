//! Modal questions: unsaved changes, go-to-line.

use super::EditorWindow;
use crate::shared::Shared;
use editor_core::LineCol;
use egui::{Context, Id, Key, Modal, TextEdit};

pub enum Prompt {
    /// The tab's stable uid, not its index: other tabs may close while the question is open.
    CloseTab(u64),
    CloseWindow,
    GotoLine {
        uid: u64,
        text: String,
        just_opened: bool,
    },
    LossySave {
        uid: u64,
        revision: u64,
        path: Option<std::path::PathBuf>,
        title: String,
        summary: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Position {
    Line(LineCol),
    Byte(usize),
}

enum Answer {
    Pending,
    Save,
    SaveAs,
    Overwrite,
    Discard,
    Cancel,
    Goto(Position),
}

impl EditorWindow {
    pub(super) fn show_prompt(&mut self, ctx: &Context, sh: &mut Shared) {
        let Some(prompt) = &mut self.prompt else { return };
        let answer = match prompt {
            Prompt::CloseTab(uid) => match self.tabs.iter().find(|t| t.uid == *uid) {
                Some(tab) => {
                    let title = tab.title();
                    let msg = format!(
                        "{} “{title}”",
                        crate::i18n::tr("prompt.save_before_close", "Save changes before closing:")
                    );
                    unsaved_dialog(ctx, &crate::i18n::tr("prompt.unsaved_title", "Unsaved changes"), &msg)
                }
                None => Answer::Cancel, // the tab is gone: nothing left to ask about
            },
            Prompt::CloseWindow => {
                let titles = self.dirty_titles();
                close_window_dialog(ctx, &titles)
            }
            Prompt::GotoLine { text, just_opened, .. } => {
                let buffer = self.tabs.get(self.active).map(|t| t.doc.buffer());
                goto_dialog(ctx, text, just_opened, buffer.map_or(0, |b| b.len_lines()), buffer.map_or(0, |b| b.len()))
            }
            Prompt::LossySave { title, summary, .. } => lossy_save_dialog(ctx, title, summary),
        };
        if matches!(answer, Answer::Pending) {
            return;
        }
        let Some(prompt) = self.prompt.take() else { return };
        let refocus = matches!(answer, Answer::Cancel | Answer::Goto(_));
        self.apply_answer(prompt, answer, sh);
        if refocus {
            self.focus_editor(ctx);
        }
    }

    fn apply_answer(&mut self, prompt: Prompt, answer: Answer, sh: &mut Shared) {
        match (prompt, answer) {
            (Prompt::CloseTab(_), Answer::Save | Answer::Discard) if self.document_job_pending() => {
                self.toast("Wait for the current file operation before closing a tab.");
            }
            (Prompt::CloseTab(uid), Answer::Save) => {
                if let Some(i) = self.tabs.iter().position(|t| t.uid == uid) {
                    let saved = self.save_tab(i, false, sh);
                    self.advance_save(i, saved, Some(super::dialogs::SaveContinuation::CloseTab), sh);
                }
            }
            (Prompt::CloseTab(uid), Answer::Discard) => {
                if let Some(i) = self.tabs.iter().position(|t| t.uid == uid) {
                    self.remove_tab(i);
                }
            }
            (Prompt::CloseWindow, Answer::Save) => {
                self.save_all_then(true, sh);
            }
            (Prompt::CloseWindow, Answer::Discard) => self.discard_window_changes(),
            (Prompt::GotoLine { uid, .. }, Answer::Goto(position)) => {
                if let Some(index) = self.tabs.iter().position(|tab| tab.uid == uid) {
                    let buffer = self.tabs[index].doc.buffer();
                    let at = match position {
                        Position::Line(pos) => buffer.offset_of(pos),
                        Position::Byte(byte) => buffer.clamp_range(byte..byte).start,
                    };
                    self.active = index;
                    if self.page == Some(super::Page::Welcome) {
                        self.welcome_dismissed = true;
                    }
                    self.page = None;
                    self.tab_mut().pending_select = Some(at..at);
                }
            }
            (Prompt::LossySave { uid, revision, path, .. }, answer) => {
                let Some(i) =
                    self.tabs.iter().position(|t| t.uid == uid && t.revision == revision && t.doc.path == path)
                else {
                    self.cancel_save_flow();
                    self.toast(crate::i18n::tr(
                        "save.source_changed",
                        "Save cancelled because the document changed or closed.",
                    ));
                    return;
                };
                let save_as = match answer {
                    Answer::Overwrite => false,
                    Answer::SaveAs => true,
                    _ => {
                        self.cancel_save_flow();
                        return;
                    }
                };
                let continuation = self.save_continuation.take();
                if !save_as {
                    self.tabs[i].lossy_confirmed = true;
                    if let Some(codec) = &mut self.tabs[i].codec {
                        codec.overwrite_confirmed = true;
                    }
                }
                let saved = self.save_tab(i, save_as, sh);
                // Authorization belongs to this attempt, even on worker startup failure.
                self.tabs[i].lossy_confirmed = false;
                if let Some(codec) = &mut self.tabs[i].codec {
                    codec.overwrite_confirmed = false;
                }
                self.advance_save(i, saved, continuation, sh);
            }
            _ => {}
        }
    }

    pub fn set_prompt(&mut self, prompt: Prompt) {
        self.prompt = Some(prompt);
    }

    pub fn request_close_tab(&mut self, index: usize) {
        if self.document_job_pending() {
            self.toast("Wait for the current file operation before closing a tab.");
            return;
        }
        if self.tabs.get(index).is_some_and(|t| t.is_dirty()) {
            self.active = index;
            self.prompt = self.tabs.get(index).map(|t| Prompt::CloseTab(t.uid));
        } else {
            self.remove_tab(index);
        }
    }

    pub(super) fn remove_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let closed = self.tabs.remove(index);
        self.shift_deferred_on_remove(index);
        if let Some(path) = closed.path().map(std::path::Path::to_path_buf) {
            self.closed_paths.retain(|p| p != &path);
            self.closed_paths.push(path);
            if self.closed_paths.len() > 20 {
                self.closed_paths.remove(0);
            }
        }
        self.mru_tabs.retain(|&u| u != closed.uid);
        self.closed_uids.push(closed.uid);
        self.preview.release_for_tab(closed.uid);
        let freed = closed.memory_footprint_hint();
        // Closing a file-backed or non-empty tab (e.g. a small .md file) drops widget/layout/preview heap pages
        // well beyond raw document bytes, so trigger a quiet-time malloc_trim even under 256 KiB.
        let trim_hint =
            if closed.path().is_some() || !closed.doc.buffer().is_empty() { freed.max(256 * 1024) } else { freed };
        drop(closed);
        memtrim::after_work(trim_hint);
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.len() < 2 {
            self.split_editor = false;
        }
        self.empty_close_pending |= self.tabs.is_empty();
        self.ensure_tab();
    }
}

/// A modal question: it blocks the rest of the window, so nothing underneath (a tab's × button, a middle-click)
/// can change the document set while it is open.
fn modal(ctx: &Context, title: &str, add: impl FnOnce(&mut egui::Ui)) -> bool {
    let mut x = false;
    let response = Modal::new(Id::unique(("drin-prompt", title))).show(ctx, |ui| {
        x = crate::panels::modal::title_bar(ui, title);
        add(ui);
    });
    response.should_close() || x
}

fn unsaved_footer(ui: &mut egui::Ui, answer: &mut Answer) {
    crate::panels::modal::footer(ui, &crate::i18n::tr("prompt.enter_saves_esc", "Enter saves · Esc cancels"), |ui| {
        use crate::panels::modal::{destructive, plain, primary};
        if primary(ui, &crate::i18n::tr("cmd.save", "Save")) || ui.input(|i| i.key_pressed(Key::Enter)) {
            *answer = Answer::Save;
        }
        if plain(ui, &crate::i18n::tr("status.cancel", "Cancel")) {
            *answer = Answer::Cancel;
        }
        if destructive(ui, &crate::i18n::tr("prompt.dont_save", "Don't save")) {
            *answer = Answer::Discard;
        }
    });
}

fn unsaved_dialog(ctx: &Context, title: &str, message: &str) -> Answer {
    let mut answer = Answer::Pending;
    let closed = modal(ctx, title, |ui| {
        ui.set_width((ctx.content_rect().width() - 32.0).clamp(260.0, 420.0));
        ui.label(message);
        unsaved_footer(ui, &mut answer);
    });
    if closed {
        answer = Answer::Cancel;
    }
    answer
}

fn lossy_save_dialog(ctx: &Context, filename: &str, summary: &str) -> Answer {
    let mut answer = Answer::Pending;
    let title = crate::i18n::tr("prompt.overwrite_codec_title", "Overwrite {codec}?").replace("{codec}", filename);
    let closed = modal(ctx, &title, |ui| {
        ui.set_width((ctx.content_rect().width() - 32.0).clamp(280.0, 440.0));
        ui.label(summary);
        ui.add_space(4.0);
        ui.label(crate::i18n::tr("prompt.overwrite_codec_body", "Choose Save As to keep the original file."));
        crate::panels::modal::footer(ui, &crate::i18n::tr("app.esc_cancels", "Esc cancels"), |ui| {
            use crate::panels::modal::{destructive, plain, primary};
            if primary(ui, &crate::i18n::tr("cmd.save-as", "Save As…")) {
                answer = Answer::SaveAs;
            }
            if plain(ui, &crate::i18n::tr("status.cancel", "Cancel")) {
                answer = Answer::Cancel;
            }
            if destructive(ui, &crate::i18n::tr("prompt.overwrite_original", "Overwrite Original")) {
                answer = Answer::Overwrite;
            }
        });
    });
    if closed {
        answer = Answer::Cancel;
    }
    answer
}

fn close_window_dialog(ctx: &Context, titles: &[String]) -> Answer {
    let mut answer = Answer::Pending;
    let closed = modal(ctx, &crate::i18n::tr("prompt.close_window_title", "Close window?"), |ui| {
        let p = crate::theme::palette(ui);
        ui.set_width((ctx.content_rect().width() - 32.0).clamp(260.0, 420.0));
        ui.label(crate::i18n::tr("prompt.unsaved_in", "Unsaved changes in:"));
        egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().id_salt("close-window-dirty").max_height(200.0).show(ui, |ui| {
                    for title in titles {
                        ui.label(title);
                    }
                });
            });
        unsaved_footer(ui, &mut answer);
    });
    if closed {
        answer = Answer::Cancel;
    }
    answer
}

fn goto_dialog(ctx: &Context, text: &mut String, just_opened: &mut bool, lines: usize, bytes: usize) -> Answer {
    let mut answer = Answer::Pending;
    let closed = modal(ctx, &crate::i18n::tr("prompt.goto_title", "Go to position"), |ui| {
        ui.set_width((ctx.content_rect().width() - 32.0).clamp(260.0, 420.0));
        let p = crate::theme::palette(ui);
        let position = parse_position(text);
        let hint = position_hint(text, lines, bytes);
        let border = if text.trim().is_empty() {
            p.accent
        } else {
            match hint.tone {
                HintTone::Ok => p.accent,
                HintTone::Warn => p.warn(),
                HintTone::Error => p.danger(),
            }
        };
        let edit_resp = egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.5, border))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.add(
                    TextEdit::singleline(text)
                        .frame(egui::Frame::NONE)
                        .font(egui::FontId::monospace(13.0))
                        .hint_text("12:3 or @1200")
                        .desired_width(f32::INFINITY)
                        .char_limit(42),
                )
            })
            .inner;
        if std::mem::take(just_opened) {
            edit_resp.request_focus();
        }
        ui.add_space(4.0);
        if !hint.text.is_empty() {
            let color = match hint.tone {
                HintTone::Ok => p.accent_text,
                HintTone::Warn => p.warn(),
                HintTone::Error => p.danger(),
            };
            ui.label(egui::RichText::new(hint.text).small().color(color));
        }
        ui.label(
            egui::RichText::new(crate::i18n::tr(
                "prompt.goto_help",
                "Line, line:column (1-based), or @byte (0-based, normalized UTF-8)",
            ))
            .small()
            .color(p.faint),
        );
        let enter_from_edit =
            (edit_resp.has_focus() || edit_resp.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
        crate::panels::modal::footer(ui, &crate::i18n::tr("prompt.goto_footer", "Enter go · Esc cancel"), |ui| {
            let go_clicked = ui
                .add_enabled_ui(position.is_some(), |ui| {
                    crate::panels::modal::primary(ui, &crate::i18n::tr("prompt.go", "Go"))
                })
                .inner;
            let cancel_clicked = crate::panels::modal::plain(ui, &crate::i18n::tr("status.cancel", "Cancel"));
            if cancel_clicked {
                answer = Answer::Cancel;
            } else if let (true, Some(position)) = (go_clicked || enter_from_edit, position) {
                answer = Answer::Goto(position);
            }
        });
    });
    if closed {
        answer = Answer::Cancel;
    }
    answer
}

#[derive(Debug, PartialEq, Eq)]
enum HintTone {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, PartialEq, Eq)]
struct Hint {
    tone: HintTone,
    text: String,
}

/// What the Go to position box tells you about the text typed so far (empty input: nothing).
fn position_hint(input: &str, lines: usize, bytes: usize) -> Hint {
    let hint = |tone, text: String| Hint { tone, text };
    if input.trim().is_empty() {
        return hint(HintTone::Ok, String::new());
    }
    match parse_position(input) {
        Some(Position::Line(p)) if p.line > lines => hint(
            HintTone::Warn,
            crate::i18n::tr("prompt.goto_line_clamp", "The document has {lines} lines; Go jumps to line {lines}")
                .replace("{lines}", &lines.to_string()),
        ),
        Some(Position::Line(p)) => hint(
            HintTone::Ok,
            crate::i18n::tr("prompt.goto_line_col", "Line {line}, column {col} · {lines} lines")
                .replace("{line}", &p.line.to_string())
                .replace("{col}", &p.col.to_string())
                .replace("{lines}", &lines.to_string()),
        ),
        Some(Position::Byte(b)) if b > bytes => hint(
            HintTone::Warn,
            crate::i18n::tr("prompt.goto_byte_clamp", "The document has {bytes} bytes; Go jumps to the end")
                .replace("{bytes}", &bytes.to_string()),
        ),
        Some(Position::Byte(b)) => hint(
            HintTone::Ok,
            crate::i18n::tr("prompt.goto_byte_of", "Byte {byte} of {bytes}")
                .replace("{byte}", &b.to_string())
                .replace("{bytes}", &bytes.to_string()),
        ),
        None => hint(HintTone::Error, crate::i18n::tr("prompt.goto_format_hint", "Use 12, 12:3 or @1200").into_owned()),
    }
}

fn parse_position(input: &str) -> Option<Position> {
    let input = input.trim();
    if let Some(byte) = input.strip_prefix('@') {
        return byte.parse().ok().map(Position::Byte);
    }
    let (line, col) = input.split_once(':').unwrap_or((input, "1"));
    let (line, col) = (line.parse().ok()?, col.parse().ok()?);
    (line > 0 && col > 0).then_some(Position::Line(LineCol { line, col }))
}

#[cfg(test)]
mod hint_tests {
    use super::*;

    #[test]
    fn the_go_to_box_says_where_you_will_land_or_what_is_wrong() {
        assert_eq!(position_hint("", 38, 900), Hint { tone: HintTone::Ok, text: String::new() });
        assert_eq!(
            position_hint("22:14", 38, 900),
            Hint { tone: HintTone::Ok, text: "Line 22, column 14 · 38 lines".into() }
        );
        assert_eq!(position_hint("500", 38, 900).tone, HintTone::Warn);
        assert!(position_hint("500", 38, 900).text.contains("38 lines"));
        assert_eq!(position_hint("@1200", 38, 900).tone, HintTone::Warn);
        assert_eq!(position_hint("@120", 38, 900).text, "Byte 120 of 900");
        assert_eq!(position_hint("line 12", 38, 900).tone, HintTone::Error);
        assert_eq!(position_hint("0", 38, 900).tone, HintTone::Error, "lines start at 1");
        // The warning promises a jump to the end, so a position past the end must land inside the document.
        let buffer = editor_core::Buffer::from_text("a\nb\nc\n");
        assert!(buffer.offset_of(LineCol { line: 999, col: 999 }) <= buffer.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab::Tab;
    use app_io::Settings;

    fn window_with(texts: &[&str]) -> EditorWindow {
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("t", "a", [800.0, 600.0]));
        w.tabs.clear();
        for (i, t) in texts.iter().enumerate() {
            let mut tab = Tab::untitled(i as u32 + 1);
            if !t.is_empty() {
                tab.replace_text(t);
            }
            w.tabs.push(tab);
        }
        w
    }

    fn answer(w: &mut EditorWindow, answer: Answer) {
        let (mut settings, mut spawn) = (Settings::default(), Vec::new());
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        if let Some(prompt) = w.prompt.take() {
            w.apply_answer(prompt, answer, &mut sh);
        }
    }

    #[test]
    fn cancelling_or_editing_during_lossy_confirmation_never_authorizes_a_later_save() {
        let _serial = perfkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("notes.txt");
        let bytes = b"broken \xff";
        std::fs::write(&source, bytes).unwrap();
        let mut w = window_with(&[""]);
        w.tabs[0] = Tab::open(&source, 1).unwrap();
        w.tab_mut().replace_text("replacement");
        w.request_close_tab(0);
        answer(&mut w, Answer::Save);
        assert!(w.has_save_pending() && w.has_dialog());
        answer(&mut w, Answer::Cancel);
        assert!(!w.closed && w.save_flow_failed && w.save_continuation.is_none());
        assert!(!w.tab().lossy_confirmed);
        w.request_close_tab(0);
        answer(&mut w, Answer::Save);
        assert!(matches!(w.prompt, Some(Prompt::LossySave { .. })));
        w.tab_mut().replace_text("later");
        answer(&mut w, Answer::Overwrite);
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert!(w.tab().is_dirty());
        assert!(!w.tab().lossy_confirmed);
        w.request_close_tab(0);
        answer(&mut w, Answer::Save);
        answer(&mut w, Answer::Overwrite);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "later");
        assert!(w.take_empty_document_close());
    }

    #[test]
    fn codec_overwrite_resumes_save_all_and_window_close() {
        let _serial = perfkit::serial();
        doc_codecs::set_enabled(true, false);
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("doc.docx");
        let second = dir.path().join("notes.txt");
        std::fs::write(&first, doc_codecs::encode("docx", "old").unwrap()).unwrap();
        std::fs::write(&second, "second").unwrap();
        let mut w = window_with(&["", ""]);
        w.tabs[0] = Tab::open(&first, 1).unwrap();
        w.tabs[0].codec.as_mut().unwrap().lossy = true;
        w.tabs[0].replace_text("edited");
        w.tabs[1] = Tab::open(&second, 2).unwrap();
        w.tabs[1].replace_text("also edited");
        w.prompt = Some(Prompt::CloseWindow);
        answer(&mut w, Answer::Save);
        assert!(w.has_dialog() && !w.closed && !w.save_flow_failed);
        answer(&mut w, Answer::Overwrite);
        assert!(w.closed && !w.has_dirty());
        assert_eq!(std::fs::read_to_string(second).unwrap(), "also edited");
        assert!(Tab::open(&first, 1).unwrap().native_export_markdown().contains("edited"));
        doc_codecs::set_enabled(false, false);
    }

    #[test]
    fn choosing_a_copy_during_lossy_close_keeps_the_continuation_until_the_picker_answers() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("notes.txt");
        std::fs::write(&source, b"broken \xff").unwrap();
        let mut w = window_with(&[""]);
        w.tabs[0] = Tab::open(&source, 1).unwrap();
        w.tab_mut().replace_text("edited");
        w.request_close_tab(0);
        answer(&mut w, Answer::Save);
        answer(&mut w, Answer::SaveAs);
        assert!(w.has_dialog());
        assert!(matches!(w.save_continuation, Some(super::super::dialogs::SaveContinuation::CloseTab)));
        assert!(!w.tab().lossy_confirmed);
        assert_eq!(std::fs::read(source).unwrap(), b"broken \xff");
    }

    #[test]
    fn closing_a_clean_tab_needs_no_question_but_a_dirty_one_asks() {
        let mut w = window_with(&["", "dirty"]);
        w.request_close_tab(0);
        assert!(w.prompt.is_none() && w.tabs.len() == 1);
        w.request_close_tab(0);
        assert!(w.prompt.is_some() && w.tabs.len() == 1);
    }

    #[test]
    fn final_document_cancel_and_failed_save_keep_text_but_discard_notifies_the_app() {
        let _serial = perfkit::serial();
        let mut w = window_with(&["important"]);
        w.request_close_tab(0);
        assert!(!w.take_empty_document_close());
        answer(&mut w, Answer::Cancel);
        assert_eq!(w.tab().text(), "important");
        assert!(!w.take_empty_document_close());
        let dir = tempfile::tempdir().unwrap();
        w.tab_mut().doc.path = Some(dir.path().to_owned());
        w.request_close_tab(0);
        answer(&mut w, Answer::Save);
        assert_eq!(w.tab().text(), "important");
        assert!(!w.take_empty_document_close());
        w.request_close_tab(0);
        answer(&mut w, Answer::Discard);
        assert!(w.take_empty_document_close());
    }

    #[test]
    fn discarding_removes_exactly_the_prompted_tab_even_after_other_tabs_closed() {
        let mut w = window_with(&["", "asked about", "bystander"]);
        w.request_close_tab(1);
        let asked = w.tabs[1].uid;
        w.request_close_tab(0); // a clean tab closes while the question is open: every index shifts
        assert_eq!(w.tabs.len(), 2);
        answer(&mut w, Answer::Discard);
        assert_eq!(w.tabs.len(), 1);
        assert!(w.tabs.iter().all(|t| t.uid != asked), "the asked tab is gone");
        assert!(w.tabs[0].is_dirty(), "the bystander with unsaved text survived");
    }

    #[test]
    fn an_answer_about_a_tab_that_no_longer_exists_does_nothing_and_never_panics() {
        let mut w = window_with(&["only"]);
        w.request_close_tab(0);
        w.tabs.push(Tab::untitled(9));
        w.tabs.remove(0);
        for a in [Answer::Discard, Answer::Save, Answer::Cancel] {
            w.prompt = Some(Prompt::CloseTab(u64::MAX));
            answer(&mut w, a);
            assert_eq!(w.tabs.len(), 1);
        }
    }

    #[test]
    fn cancel_keeps_the_tab_and_goto_line_selects_the_start_of_that_line() {
        let mut w = window_with(&["one\ntwo\nthree"]);
        w.request_close_tab(0);
        answer(&mut w, Answer::Cancel);
        assert_eq!(w.tabs.len(), 1);
        w.set_prompt(Prompt::GotoLine { uid: w.tab().uid, text: String::new(), just_opened: true });
        answer(&mut w, Answer::Goto(Position::Line(LineCol { line: 2, col: 1 })));
        assert_eq!(w.tab().pending_select, Some(4..4));
        w.set_prompt(Prompt::GotoLine { uid: w.tab().uid, text: String::new(), just_opened: true });
        answer(&mut w, Answer::Goto(Position::Line(LineCol { line: 9999, col: 1 })));
        assert!(w.tab().pending_select.is_some(), "a line past the end is clamped, not a panic");
    }

    #[test]
    fn navigation_parses_columns_and_bytes_and_stays_bound_to_the_original_tab() {
        assert_eq!(parse_position("2:3"), Some(Position::Line(LineCol { line: 2, col: 3 })));
        assert_eq!(parse_position("@0"), Some(Position::Byte(0)));
        for invalid in ["", "0", "1:0", "-1", "2:3:4", "@-1", "@"] {
            assert!(parse_position(invalid).is_none());
        }
        let mut w = window_with(&["one\né漢z", "other"]);
        w.set_prompt(Prompt::GotoLine { uid: w.tabs[0].uid, text: String::new(), just_opened: true });
        w.active = 1;
        answer(&mut w, Answer::Goto(parse_position("2:3").unwrap()));
        assert_eq!(w.active, 0);
        assert_eq!(w.tab().pending_select, Some(9..9));
        w.set_prompt(Prompt::GotoLine { uid: w.tab().uid, text: String::new(), just_opened: true });
        answer(&mut w, Answer::Goto(Position::Byte(7)));
        assert_eq!(w.tab().pending_select, Some(6..6), "byte offsets round down to UTF-8 boundaries");
    }

    #[test]
    fn closing_the_window_with_discard_marks_it_closed() {
        let mut w = window_with(&["dirty"]);
        w.set_prompt(Prompt::CloseWindow);
        answer(&mut w, Answer::Discard);
        assert!(w.closed);
    }

    #[test]
    fn removing_the_last_tab_leaves_a_fresh_untitled_one() {
        let mut w = window_with(&["x"]);
        w.remove_tab(0);
        assert_eq!(w.tabs.len(), 1);
        assert!(w.tabs[0].path().is_none());
        w.remove_tab(99);
        assert_eq!(w.tabs.len(), 1);
    }

    #[test]
    fn goto_line_focuses_once_on_open_and_clears_active_page_on_jump() {
        let _serial = perfkit::serial();
        let ctx = Context::default();
        let mut w = window_with(&["one\ntwo\nthree"]);
        w.page = Some(super::super::Page::Settings);
        w.settings_open = true;
        w.set_prompt(Prompt::GotoLine { uid: w.tab().uid, text: String::new(), just_opened: true });
        let (mut settings, mut spawn) = (Settings::default(), Vec::new());
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
        // Frame 1 consumes `just_opened` and requests focus for the text box.
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            w.show_prompt(ui.ctx(), &mut sh);
        });
        out.textures_delta.clear();
        assert!(
            matches!(w.prompt, Some(Prompt::GotoLine { just_opened: false, .. })),
            "just_opened must clear after frame 1"
        );
        let first_focused = ctx.memory(|m| m.focused());
        assert!(first_focused.is_some(), "text box should be focused on open");
        // Simulating Tab moving focus away must not be overridden on frame 2.
        let other_id = Id::unique("other-widget");
        ctx.memory_mut(|m| m.request_focus(other_id));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            w.show_prompt(ui.ctx(), &mut sh);
        });
        out.textures_delta.clear();
        assert_ne!(
            ctx.memory(|m| m.focused()),
            first_focused,
            "goto_dialog must not steal focus back after the initial open frame"
        );
        // Confirming Goto clears a non-document Page and jumps to the target line.
        answer(&mut w, Answer::Goto(Position::Line(LineCol { line: 2, col: 1 })));
        assert_eq!(w.page, None, "Goto must switch back to the document tab");
        assert_eq!(w.tab().pending_select, Some(4..4));
        // Also clears Page::Welcome and marks Welcome dismissed so draw_panels does not snap back.
        w.page = Some(super::super::Page::Welcome);
        w.welcome_dismissed = false;
        w.set_prompt(Prompt::GotoLine { uid: w.tab().uid, text: String::new(), just_opened: true });
        answer(&mut w, Answer::Goto(Position::Line(LineCol { line: 3, col: 1 })));
        assert_eq!(w.page, None);
        assert!(w.welcome_dismissed);
    }

    #[test]
    fn close_window_prompt_scrolls_many_dirty_tabs_and_closes_on_escape() {
        let _serial = perfkit::serial();
        let texts: Vec<&str> = vec!["dirty"; 24];
        let mut w = window_with(&texts);
        w.set_prompt(Prompt::CloseWindow);
        let ctx = Context::default();
        let (mut settings, mut spawn) = (Settings::default(), Vec::new());
        let mut sh = Shared {
            settings: &mut settings,
            spawn: &mut spawn,
            quitting: false,
            request_quit: false,
            dirty_paths: &[],
            other_document_bytes: 0,
        };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 420.0));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            w.show_prompt(ui.ctx(), &mut sh);
        });
        out.textures_delta.clear();
        assert!(w.prompt.is_some());
        let esc = egui::Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut out =
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events: vec![esc], ..Default::default() }, |ui| {
                w.show_prompt(ui.ctx(), &mut sh);
            });
        out.textures_delta.clear();
        assert!(w.prompt.is_none(), "Esc must cancel the CloseWindow modal");
    }
}
