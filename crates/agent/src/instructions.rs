//! System instruction assembly: role preset, slash workflow directives, custom prompt,
//! auto-discovered workspace `GEMINI.md` / `AGENTS.md`, and active editor metadata.

use crate::{
    slash::{workflow_instructions, WorkflowFlags},
    types::{AgentConfig, RolePreset},
};
use std::path::Path;

const MAX_INSTRUCTION_FILE_BYTES: u64 = 32 * 1024;
const INSTRUCTION_FILES: &[&str] = &["GEMINI.md", "AGENTS.md"];

#[derive(Debug, Clone, Default)]
pub struct EditorContextSummary {
    pub active_title: Option<String>,
    pub active_path: Option<String>,
    pub active_language: Option<String>,
    pub open_tab_titles: Vec<String>,
}

/// Loads `GEMINI.md` and `AGENTS.md` from `workspace_root` (if present), capped at 32 KiB each.
pub fn load_workspace_instructions(workspace_root: Option<&Path>) -> Vec<(String, String)> {
    let Some(root) = workspace_root else { return Vec::new() };
    let mut found = Vec::new();
    for &name in INSTRUCTION_FILES {
        let path = root.join(name);
        if let Some(text) = read_workspace_text(&path, MAX_INSTRUCTION_FILE_BYTES) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                found.push((name.to_owned(), trimmed.to_owned()));
            }
        }
    }
    found
}

// Automatically discovered workspace content must not follow a link to
// an unrelated local file and inject its contents into an outgoing prompt.
pub(crate) fn read_workspace_text(path: &Path, limit: u64) -> Option<String> {
    let (bytes, _) = crate::checkpoint::read_snapshot(path, limit).ok()??;
    String::from_utf8(bytes).ok()
}

/// Builds the full system instruction prompt for a sidebar agent turn.
pub fn build_system_prompt(config: &AgentConfig, flags: &WorkflowFlags, editor: &EditorContextSummary) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str(
        "You are Drin's built-in AI Agent Harness operating directly inside the Drin editor.\n\
         Be concise, accurate, and grounded in actual file/document contents.\n\
         - Prefer calling tools to inspect documents, tabs, workspace files, Office/PDF files, or Git state rather than guessing.\n\
         - When editing an open document, prefer `edit_document` / `replace_selection` so changes become clean single-undo edits.\n\
         - For multi-step tasks (3+ steps), maintain a live checklist via `update_todos`.\n\
         - Cite exact `path:line` locations when discussing files so the user can jump directly to them.\n",
    );

    out.push_str("\n## Role Focus\n");
    out.push_str(match config.role {
        RolePreset::Assistant => {
            "General-purpose document and software assistant: balance clear writing, research, and engineering precision.\n"
        }
        RolePreset::Writer => {
            "Editorial writer & collaborator: craft crisp, structured, engaging prose matching the user's voice and audience.\n"
        }
        RolePreset::Summarizer => {
            "Precision summarizer: distill long documents, reports, and PDFs into structured executive takeaways, key facts, and open items.\n"
        }
        RolePreset::Coder => {
            "Software engineering harness: inspect codebases carefully, make minimal idiomatic edits, and verify with tests.\n"
        }
    });

    if !flags.invoked.is_empty() {
        out.push_str(&workflow_instructions(flags));
    }

    let custom = config.custom_instructions.trim();
    if !custom.is_empty() {
        out.push_str("\n## User Custom Instructions\n");
        out.push_str(custom);
        out.push('\n');
    }

    let ws_docs = load_workspace_instructions(config.workspace_root.as_deref());
    for (name, body) in ws_docs {
        out.push_str(&format!("\n## Workspace Instructions ({name})\n{body}\n"));
    }

    out.push_str("\n## Current Editor State\n");
    if let Some(root) = &config.workspace_root {
        out.push_str(&format!("- Workspace folder: `{}`\n", root.display()));
    } else {
        out.push_str("- Workspace folder: none open\n");
    }
    if let Some(title) = &editor.active_title {
        let lang = editor.active_language.as_deref().unwrap_or("plain");
        match &editor.active_path {
            Some(p) => out.push_str(&format!("- Active tab: `{title}` (`{p}`, format: {lang})\n")),
            None => out.push_str(&format!("- Active tab: `{title}` (untitled, format: {lang})\n")),
        }
    }
    if !editor.open_tab_titles.is_empty() {
        out.push_str(&format!("- Open tabs: {}\n", editor.open_tab_titles.join(", ")));
    }
    out
}

/// Builds a focused system prompt for `Ctrl+K` inline editor edits.
pub fn build_inline_prompt(language: Option<&str>, has_selection: bool) -> String {
    let lang = language.unwrap_or("plain text");
    if has_selection {
        format!(
            "You are Drin's inline editor assistant working on a `{lang}` document.\n\
             Return ONLY the exact replacement text for the selected range.\n\
             Do NOT wrap the output in markdown code fences or add commentary before/after unless the document itself is Markdown prose requesting fences."
        )
    } else {
        format!(
            "You are Drin's inline editor assistant working on a `{lang}` document.\n\
             Return ONLY the exact text to insert at the caret position.\n\
             Do NOT wrap the output in markdown code fences or add explanations."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_gemini_and_agents_md_and_builds_prompt() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("GEMINI.md"), "Always answer in bullet points.").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Follow zero-trust rules.").unwrap();

        let cfg = AgentConfig {
            role: RolePreset::Writer,
            custom_instructions: "Prefer active voice.".into(),
            workspace_root: Some(dir.path().to_path_buf()),
            ..AgentConfig::default()
        };
        let editor = EditorContextSummary {
            active_title: Some("draft.md".into()),
            active_path: Some("docs/draft.md".into()),
            active_language: Some("markdown".into()),
            open_tab_titles: vec!["draft.md".into(), "notes.txt".into()],
        };
        let flags = WorkflowFlags { plan_first: true, invoked: vec!["plan".into()], ..WorkflowFlags::default() };

        let prompt = build_system_prompt(&cfg, &flags, &editor);
        assert!(prompt.contains("Editorial writer"));
        assert!(prompt.contains("Always answer in bullet points."));
        assert!(prompt.contains("Follow zero-trust rules."));
        assert!(prompt.contains("Prefer active voice."));
        assert!(prompt.contains("Workflow: /plan"));
        assert!(prompt.contains("docs/draft.md"));
    }

    #[test]
    fn enforces_32kib_cap_skips_invalid_utf8_and_builds_inline_prompts() {
        let dir = tempfile::tempdir().unwrap();
        // > 32 KiB GEMINI.md is skipped cleanly.
        std::fs::write(dir.path().join("GEMINI.md"), "A".repeat(MAX_INSTRUCTION_FILE_BYTES as usize + 100)).unwrap();
        // Invalid UTF-8 AGENTS.md is skipped cleanly.
        std::fs::write(dir.path().join("AGENTS.md"), [0xffu8, 0xfe, 0x80]).unwrap();
        assert!(load_workspace_instructions(Some(dir.path())).is_empty());
        assert!(load_workspace_instructions(None).is_empty());

        let with_sel = build_inline_prompt(Some("rust"), true);
        assert!(with_sel.contains("`rust`") && with_sel.contains("replacement text"));
        let without_sel = build_inline_prompt(None, false);
        assert!(without_sel.contains("`plain text`") && without_sel.contains("insert at the caret"));
    }
}
