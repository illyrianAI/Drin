//! Terminal command execution and clickable `file:line[:col]` jump helpers on `EditorWindow`.

use super::EditorWindow;
use crate::shared::Shared;
use std::path::Path;

impl EditorWindow {
    pub(super) fn terminal_has_focus(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        {
            self.terminals.has_focus
        }
        #[cfg(target_os = "android")]
        {
            false
        }
    }

    pub(super) fn run_terminal_toggle(&mut self, sh: &mut Shared) {
        if !crate::builtins::terminal_enabled(sh.settings) {
            self.toast("Enable the built-in Terminal extension in Extensions to use the terminal.");
            return;
        }
        match sh.settings.dock_slot_for("terminal") {
            app_io::settings::DockSlot::Primary => {
                if sh.settings.show_sidebar && self.primary_override.as_deref() == Some("terminal") {
                    sh.settings.show_sidebar = false;
                    #[cfg(not(target_os = "android"))]
                    {
                        self.terminals.has_focus = false;
                    }
                } else {
                    sh.settings.show_sidebar = true;
                    self.primary_override = Some(std::borrow::Cow::Borrowed("terminal"));
                    #[cfg(not(target_os = "android"))]
                    self.terminals.request_focus();
                }
            }
            app_io::settings::DockSlot::Secondary => {
                if sh.settings.show_secondary_sidebar && self.secondary_view == "terminal" {
                    sh.settings.show_secondary_sidebar = false;
                    #[cfg(not(target_os = "android"))]
                    {
                        self.terminals.has_focus = false;
                    }
                } else {
                    sh.settings.show_secondary_sidebar = true;
                    self.secondary_view = std::borrow::Cow::Borrowed("terminal");
                    #[cfg(not(target_os = "android"))]
                    self.terminals.request_focus();
                }
            }
            app_io::settings::DockSlot::Bottom => {
                let showing_terminal = sh.settings.show_bottom_panel && self.bottom_view == "terminal";
                if showing_terminal {
                    sh.settings.show_bottom_panel = false;
                    self.ext_log.open = false;
                    self.bottom_maximized = false;
                    sh.settings.bottom_panel_maximized = false;
                    #[cfg(not(target_os = "android"))]
                    {
                        self.terminals.has_focus = false;
                    }
                } else {
                    sh.settings.show_bottom_panel = true;
                    self.ext_log.open = false;
                    self.bottom_view = std::borrow::Cow::Borrowed("terminal");
                    #[cfg(not(target_os = "android"))]
                    self.terminals.request_focus();
                }
            }
        }
    }

    pub(super) fn run_terminal_new(&mut self, sh: &mut Shared) {
        if !crate::builtins::terminal_enabled(sh.settings) {
            self.toast("Enable the built-in Terminal extension in Extensions to use the terminal.");
            return;
        }
        #[cfg(not(target_os = "android"))]
        {
            self.reveal_terminal_dock(sh);
            if let Some(ctx) = self.open_jobs.context.clone() {
                let active_file = self.tab().path().map(Path::to_path_buf);
                if let Err(e) = self.terminals.new_terminal(
                    &ctx,
                    sh.settings,
                    None,
                    sh.settings.workspace_root.as_deref(),
                    active_file.as_deref(),
                ) {
                    self.toast(e);
                }
            }
        }
    }

    pub(super) fn run_terminal_split(&mut self, sh: &mut Shared) {
        if !crate::builtins::terminal_enabled(sh.settings) {
            self.toast("Enable the built-in Terminal extension in Extensions to use the terminal.");
            return;
        }
        #[cfg(not(target_os = "android"))]
        {
            self.reveal_terminal_dock(sh);
            if let Some(ctx) = self.open_jobs.context.clone() {
                let active_file = self.tab().path().map(Path::to_path_buf);
                if let Err(e) = self.terminals.split_terminal(
                    &ctx,
                    sh.settings,
                    None,
                    sh.settings.workspace_root.as_deref(),
                    active_file.as_deref(),
                ) {
                    self.toast(e);
                }
            }
        }
    }

    pub(super) fn run_terminal_kill(&mut self, sh: &mut Shared) {
        #[cfg(not(target_os = "android"))]
        {
            self.terminals.kill_active();
            if self.terminals.is_empty() {
                match sh.settings.dock_slot_for("terminal") {
                    app_io::settings::DockSlot::Bottom if self.bottom_view == "terminal" => {
                        sh.settings.show_bottom_panel = false;
                        self.bottom_maximized = false;
                        sh.settings.bottom_panel_maximized = false;
                    }
                    app_io::settings::DockSlot::Secondary if self.secondary_view == "terminal" => {
                        sh.settings.show_secondary_sidebar = false;
                    }
                    app_io::settings::DockSlot::Primary if self.primary_override.as_deref() == Some("terminal") => {
                        sh.settings.show_sidebar = false;
                    }
                    _ => {}
                }
            }
        }
        #[cfg(target_os = "android")]
        let _ = sh;
    }

    /// Moves the active tab's caret to 1-based `line` and 1-based `col` (clamped to line bounds).
    pub(super) fn go_to_line_col(&mut self, line: usize, col: usize) {
        self.go_to_line(line);
        let tab = self.tab_mut();
        let buf = tab.doc.buffer();
        let line_idx = line.saturating_sub(1).min(buf.len_lines().saturating_sub(1));
        let line_start = buf.line_start(line_idx);
        let col_chars = col.saturating_sub(1);
        let prefix = buf.line_prefix(line_idx, col_chars);
        let prefix = prefix.trim_end_matches(['\r', '\n']);
        let at = (line_start + prefix.len()).min(buf.len());
        tab.caret = at..at;
        tab.pending_select = Some(at..at);
        tab.request_scroll();
    }

    /// Opens `path` in Drin and moves the caret to 1-based `line` (and optional 1-based `col`).
    pub(super) fn open_file_at_line(&mut self, path: &Path, line: usize, col: Option<usize>, sh: &mut Shared) {
        self.open_path(path, sh);
        if let Some(col_1based) = col {
            self.go_to_line_col(line, col_1based);
        } else {
            self.go_to_line(line);
        }
    }
}
