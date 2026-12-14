//! Built-in and workspace-discovered slash commands (`/plan`, `/grill-me`, `/teamwork`, `/swarm`,
//! `/boost`, `/security`, `/compact`, document workflows, and `.drin/commands/*.md` / `.agents/skills/*/SKILL.md`).

use std::path::{Path, PathBuf};

const MAX_CUSTOM_COMMANDS: usize = 64;
const MAX_CUSTOM_BYTES: u64 = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCategory {
    Workflow,
    MultiAgent,
    Document,
    Session,
    Custom,
}

impl SlashCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workflow => "Workflow",
            Self::MultiAgent => "Multi-Agent",
            Self::Document => "Document",
            Self::Session => "Session",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandDef {
    pub name: String,
    pub description: String,
    pub category: SlashCategory,
    pub custom_body: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OrchestrationMode {
    #[default]
    Single,
    Teamwork,
    Swarm,
}

/// Active workflow modifiers decoded from leading `/command` tokens in a prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowFlags {
    pub plan_first: bool,
    pub grill_me: bool,
    pub orchestration: OrchestrationMode,
    pub boost: bool,
    pub security_audit: bool,
    pub compact_only: bool,
    pub clear_only: bool,
    pub show_todos_only: bool,
    pub doc_action: Option<&'static str>,
    pub custom_prompts: Vec<(String, String)>,
    pub invoked: Vec<String>,
}

impl WorkflowFlags {
    /// True while write/edit/delete/shell tools must stay blocked (until `/plan` is approved, or throughout `/security`).
    pub const fn starts_read_only(&self) -> bool {
        self.plan_first || self.security_audit
    }

    pub const fn forces_thinking(&self) -> bool {
        self.boost || self.plan_first || self.security_audit
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPrompt {
    pub flags: WorkflowFlags,
    pub body: String,
}

pub fn builtin_commands() -> Vec<SlashCommandDef> {
    const BUILTINS: &[(&str, &str, SlashCategory)] = &[
        ("plan", "Research first, propose a step-by-step plan, and wait for approval", SlashCategory::Workflow),
        ("grill-me", "Interview with targeted choices one at a time until aligned", SlashCategory::Workflow),
        ("teamwork", "Run a Planner -> Parallel Workers -> Verifier pipeline", SlashCategory::MultiAgent),
        ("swarm", "Fan out parallel sub-agents with a live roster and synthesis", SlashCategory::MultiAgent),
        ("boost", "Enable deep thinking, todos, secondary review, and verification", SlashCategory::Workflow),
        ("security", "Read-only security audit with severity-ranked file:line findings", SlashCategory::Workflow),
        ("summarize", "Summarize the active document, selection, or attached files", SlashCategory::Document),
        ("rewrite", "Rewrite the selection or active document for clarity and flow", SlashCategory::Document),
        ("draft", "Draft a new document or section from your brief", SlashCategory::Document),
        ("explain", "Explain the selected text, code, or active document clearly", SlashCategory::Document),
        ("review", "Review code or prose for bugs, edge cases, and clarity", SlashCategory::Document),
        ("fix", "Diagnose and fix issues in the current document or workspace", SlashCategory::Document),
        ("compact", "Compact older messages in this thread to save context", SlashCategory::Session),
        ("todos", "Show or refresh the current task checklist", SlashCategory::Session),
        ("clear", "Start a fresh thread in the agent panel", SlashCategory::Session),
    ];
    BUILTINS
        .iter()
        .map(|&(name, desc, category)| SlashCommandDef {
            name: name.into(),
            description: desc.into(),
            category,
            custom_body: None,
        })
        .collect()
}

/// Discovers optional custom slash commands from `.drin/commands/*.md` and `.agents/skills/*/SKILL.md`.
pub fn discover_workspace_commands(root: Option<&Path>) -> Vec<SlashCommandDef> {
    discover_commands_cancellable(root, &std::sync::atomic::AtomicBool::new(false))
}

pub fn discover_commands_cancellable(
    root: Option<&Path>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Vec<SlashCommandDef> {
    let Some(root) = root else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(dir) = discovery_dir(root, ".drin", "commands") {
        collect_markdown_commands(&dir, &mut out, cancel);
    }
    if let Some(dir) = discovery_dir(root, ".agents", "skills") {
        collect_skill_commands(&dir, &mut out, cancel);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out.truncate(MAX_CUSTOM_COMMANDS);
    out
}

fn discovery_dir(root: &Path, parent: &str, child: &str) -> Option<PathBuf> {
    let parent = root.join(parent);
    let dir = parent.join(child);
    if !std::fs::symlink_metadata(parent).ok()?.is_dir() || !std::fs::symlink_metadata(&dir).ok()?.is_dir() {
        return None;
    }
    Some(dir)
}

fn collect_markdown_commands(dir: &Path, out: &mut Vec<SlashCommandDef>, cancel: &std::sync::atomic::AtomicBool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || out.len() >= MAX_CUSTOM_COMMANDS {
            break;
        }
        let path = entry.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        let name = sanitize_slash_name(stem);
        if name.is_empty() {
            continue;
        }
        if let Some((desc, body)) = read_custom_markdown(&path) {
            out.push(SlashCommandDef {
                name,
                description: desc,
                category: SlashCategory::Custom,
                custom_body: Some(body),
            });
        }
    }
}

fn collect_skill_commands(dir: &Path, out: &mut Vec<SlashCommandDef>, cancel: &std::sync::atomic::AtomicBool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || out.len() >= MAX_CUSTOM_COMMANDS {
            break;
        }
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let skill_file: PathBuf = path.join("SKILL.md");
        let Some(folder) = path.file_name().and_then(|s| s.to_str()) else { continue };
        let name = sanitize_slash_name(folder);
        if name.is_empty() {
            continue;
        }
        if let Some((desc, body)) = read_custom_markdown(&skill_file) {
            out.push(SlashCommandDef {
                name,
                description: desc,
                category: SlashCategory::Custom,
                custom_body: Some(body),
            });
        }
    }
}

fn sanitize_slash_name(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' })
        .take(32)
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

fn read_custom_markdown(path: &Path) -> Option<(String, String)> {
    let text = crate::instructions::read_workspace_text(path, MAX_CUSTOM_BYTES)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let desc = extract_description(trimmed).unwrap_or_else(|| "Custom workspace workflow".into());
    Some((desc, trimmed.to_owned()))
}

fn extract_description(md: &str) -> Option<String> {
    if let Some(rest) = md.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let front = &rest[..end];
            for line in front.lines() {
                if let Some(val) = line.trim().strip_prefix("description:") {
                    let v = val.trim().trim_matches('"').trim_matches('\'').trim_start_matches(">-").trim();
                    if !v.is_empty() {
                        return Some(v.chars().take(90).collect());
                    }
                }
            }
        }
    }
    md.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("---"))
        .map(|l| l.trim_start_matches('#').trim().chars().take(90).collect())
}

/// Returns built-in + custom workspace commands matching `query` (without leading `/`).
pub fn filter_commands(all: &[SlashCommandDef], query: &str) -> Vec<SlashCommandDef> {
    let q = query.trim().to_ascii_lowercase();
    all.iter()
        .filter(|cmd| q.is_empty() || cmd.name.contains(&q) || cmd.description.to_ascii_lowercase().contains(&q))
        .cloned()
        .collect()
}

/// Parses one or more leading `/command` tokens from `input` (supporting chaining like `/plan /grill-me ...`).
pub fn parse_prompt(input: &str, custom: &[SlashCommandDef]) -> ParsedPrompt {
    let mut flags = WorkflowFlags::default();
    let mut rest = input.trim_start();

    while rest.starts_with('/') {
        let token_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let raw_token = &rest[1..token_end];
        let lower = raw_token.to_ascii_lowercase();
        let matched = match lower.as_str() {
            "plan" => {
                flags.plan_first = true;
                true
            }
            "grill-me" | "grill" => {
                flags.grill_me = true;
                true
            }
            "teamwork" | "team" => {
                flags.orchestration = OrchestrationMode::Teamwork;
                true
            }
            "swarm" => {
                flags.orchestration = OrchestrationMode::Swarm;
                true
            }
            "boost" => {
                flags.boost = true;
                true
            }
            "security" | "audit" => {
                flags.security_audit = true;
                true
            }
            "compact" => {
                flags.compact_only = true;
                true
            }
            "clear" => {
                flags.clear_only = true;
                true
            }
            "todos" | "todo" => {
                flags.show_todos_only = true;
                true
            }
            "summarize" => {
                flags.doc_action = Some("summarize");
                true
            }
            "rewrite" => {
                flags.doc_action = Some("rewrite");
                true
            }
            "draft" => {
                flags.doc_action = Some("draft");
                true
            }
            "explain" => {
                flags.doc_action = Some("explain");
                true
            }
            "review" => {
                flags.doc_action = Some("review");
                true
            }
            "fix" => {
                flags.doc_action = Some("fix");
                true
            }
            other => {
                if let Some(cmd) = custom.iter().find(|c| c.name == other) {
                    if let Some(body) = &cmd.custom_body {
                        flags.custom_prompts.push((cmd.name.clone(), body.clone()));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        };

        if !matched {
            break;
        }
        flags.invoked.push(lower);
        rest = rest[token_end..].trim_start();
    }

    let body = if rest.is_empty() { default_body_for(&flags) } else { rest.to_owned() };
    ParsedPrompt { flags, body }
}

fn default_body_for(flags: &WorkflowFlags) -> String {
    if flags.security_audit {
        "Perform a thorough security audit of the active document and workspace.".into()
    } else if let Some(action) = flags.doc_action {
        match action {
            "summarize" => "Summarize the active document or selection clearly with key takeaways.".into(),
            "rewrite" => "Rewrite the active selection or document for clarity, conciseness, and flow.".into(),
            "draft" => "Help me draft this document. Ask clarifying questions or propose an outline first.".into(),
            "explain" => "Explain the active selection or document clearly step by step.".into(),
            "review" => "Review the active document or workspace changes for bugs, edge cases, and clarity.".into(),
            "fix" => "Diagnose and fix issues in the active document or selection.".into(),
            _ => String::new(),
        }
    } else {
        String::new()
    }
}

/// Builds workflow-specific system directives appended when slash commands are active.
pub fn workflow_instructions(flags: &WorkflowFlags) -> String {
    let mut out = String::new();
    if flags.grill_me {
        out.push_str(
            "\n## Workflow: /grill-me (Interactive Requirements Interview)\n\
             Interview the user until every key design/content decision is aligned.\n\
             - Explore existing files/documents first instead of asking questions the workspace already answers.\n\
             - Ask ONE focused question at a time using the `ask_user` tool, putting your recommended option first.\n\
             - Once aligned, proceed cleanly (or propose a plan if /plan is also active).\n",
        );
    }
    if flags.plan_first {
        out.push_str(
            "\n## Workflow: /plan (Plan Before Execution)\n\
             Write and shell tools are currently locked in read-only planning mode.\n\
             - Research relevant tabs and workspace files thoroughly first.\n\
             - Call `propose_plan` with a clear title, concise summary, ordered steps, and affected files.\n\
             - Wait for explicit user approval before making any edits or running shell commands.\n\
             - After approval, track progress with `update_todos` and verify your changes.\n",
        );
    }
    match flags.orchestration {
        OrchestrationMode::Teamwork => out.push_str(
            "\n## Workflow: /teamwork (Planner -> Parallel Workers -> Verifier)\n\
             Orchestrate this task cleanly as a structured team:\n\
             1. Maintain the shared checklist with `update_todos` (assigning `owner` per step).\n\
             2. Use `spawn_subagents` with disjoint file/section ownership for independent work slices.\n\
             3. After workers complete, run a read-only Verifier sub-agent (or verification checks) before reporting done.\n",
        ),
        OrchestrationMode::Swarm => out.push_str(
            "\n## Workflow: /swarm (Parallel Multi-Agent Fan-Out)\n\
             Break this request into independent parallel perspectives, files, or workstreams.\n\
             - Call `spawn_subagents` to fan out up to 4 specialist workers concurrently.\n\
             - Track live progress with `update_todos` and synthesize all worker outputs into one cohesive final answer.\n",
        ),
        OrchestrationMode::Single => {}
    }
    if flags.boost {
        out.push_str(
            "\n## Workflow: /boost (Deep Thinking & Rigorous Verification)\n\
             - Break non-trivial work into tracked steps using `update_todos`.\n\
             - Reason deeply about edge cases, failure modes, and alternatives.\n\
             - Before finalizing, run an independent critique/review pass (via `spawn_subagents` if complex) and verify every change.\n",
        );
    }
    if flags.security_audit {
        out.push_str(
            "\n## Workflow: /security (Read-Only Security Audit)\n\
             Write and shell tools are locked. Perform a zero-trust security review of the active document and workspace:\n\
             - Inspect inputs, auth/secret handling, injection risks, path traversal, unsafe boundaries, and dependency/config hygiene.\n\
             - Present findings grouped by severity (**Critical**, **High**, **Medium**, **Low**) with exact `path:line` references and concrete remediations.\n",
        );
    }
    if let Some(action) = flags.doc_action {
        out.push_str(&format!("\n## Document Action: /{action}\nFocus directly on delivering a crisp, high-craft `{action}` result for the active document/selection.\n"));
    }
    for (name, body) in &flags.custom_prompts {
        out.push_str(&format!("\n## Custom Command: /{name}\n{body}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chained_slash_commands_and_flags() {
        let parsed = parse_prompt("/plan /grill-me /boost design a new markdown exporter", &[]);
        assert!(parsed.flags.plan_first);
        assert!(parsed.flags.grill_me);
        assert!(parsed.flags.boost);
        assert!(parsed.flags.starts_read_only());
        assert!(parsed.flags.forces_thinking());
        assert_eq!(parsed.body, "design a new markdown exporter");
        assert_eq!(parsed.flags.invoked, ["plan", "grill-me", "boost"]);
    }

    #[test]
    fn parses_teamwork_swarm_security_and_doc_defaults() {
        let sec = parse_prompt("/security", &[]);
        assert!(sec.flags.security_audit && sec.flags.starts_read_only());
        assert!(sec.body.contains("security audit"));

        let sw = parse_prompt("/swarm analyze all crates", &[]);
        assert_eq!(sw.flags.orchestration, OrchestrationMode::Swarm);
        assert_eq!(sw.body, "analyze all crates");

        let tw = parse_prompt("/teamwork refactor parser", &[]);
        assert_eq!(tw.flags.orchestration, OrchestrationMode::Teamwork);

        let sum = parse_prompt("/summarize", &[]);
        assert_eq!(sum.flags.doc_action, Some("summarize"));
        assert!(!sum.body.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn automatic_discovery_never_follows_links_to_private_files_or_directories() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let secret = other.path().join("SKILL.md");
        std::fs::write(&secret, "private").unwrap();
        let commands = dir.path().join(".drin/commands");
        let skills = dir.path().join(".agents/skills");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::create_dir_all(skills.join("file")).unwrap();
        symlink(&secret, commands.join("leak.md")).unwrap();
        symlink(&secret, skills.join("file/SKILL.md")).unwrap();
        symlink(other.path(), skills.join("dir")).unwrap();
        symlink(&secret, dir.path().join("GEMINI.md")).unwrap();
        assert!(discover_workspace_commands(Some(dir.path())).is_empty());
        assert!(crate::instructions::load_workspace_instructions(Some(dir.path())).is_empty());
        let indirect = tempfile::tempdir().unwrap();
        symlink(dir.path().join(".drin"), indirect.path().join(".drin")).unwrap();
        std::fs::write(commands.join("command.md"), "custom").unwrap();
        assert!(discover_workspace_commands(Some(indirect.path())).is_empty());
    }

    #[test]
    fn discovers_custom_workspace_commands_and_skills() {
        let dir = tempfile::tempdir().unwrap();
        let cmds = dir.path().join(".drin").join("commands");
        std::fs::create_dir_all(&cmds).unwrap();
        std::fs::write(cmds.join("release-notes.md"), "# Release Notes\nSummarize changes nicely.").unwrap();
        let skill = dir.path().join(".agents").join("skills").join("tone-check");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: tone-check\ndescription: Check writing tone and clarity\n---\nReview tone.",
        )
        .unwrap();

        let found = discover_workspace_commands(Some(dir.path()));
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "release-notes");
        assert_eq!(found[1].name, "tone-check");
        assert_eq!(found[1].description, "Check writing tone and clarity");

        let parsed = parse_prompt("/tone-check check intro", &found);
        assert_eq!(parsed.flags.custom_prompts.len(), 1);
        assert_eq!(parsed.body, "check intro");
    }

    #[test]
    fn enforces_custom_command_caps_skips_bad_files_filters_and_passes_through_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let cmds = dir.path().join(".drin").join("commands");
        std::fs::create_dir_all(&cmds).unwrap();

        // Oversized (> 32 KiB) and invalid UTF-8 files are ignored cleanly.
        std::fs::write(cmds.join("too-big.md"), "X".repeat(MAX_CUSTOM_BYTES as usize + 64)).unwrap();
        std::fs::write(cmds.join("bad-utf8.md"), [0xffu8, 0xfe, 0x00]).unwrap();
        std::fs::write(cmds.join("empty.md"), "   \n  ").unwrap();

        // Create 70 valid custom commands -> capped at MAX_CUSTOM_COMMANDS (64).
        for i in 0..70 {
            std::fs::write(cmds.join(format!("cmd-{i:02}.md")), format!("# Command {i}\nBody {i}.")).unwrap();
        }
        let found = discover_workspace_commands(Some(dir.path()));
        assert_eq!(found.len(), MAX_CUSTOM_COMMANDS);
        assert!(!found.iter().any(|c| c.name == "too-big" || c.name == "bad-utf8" || c.name == "empty"));

        // filter_commands matches by name and description case-insensitively.
        let all = builtin_commands();
        assert_eq!(filter_commands(&all, "").len(), all.len());
        let plan_hits = filter_commands(&all, "PLAN");
        assert!(plan_hits.iter().any(|c| c.name == "plan"));
        let desc_hits = filter_commands(&all, "severity-ranked");
        assert!(desc_hits.iter().any(|c| c.name == "security"));
        assert!(filter_commands(&all, "zz_no_such_command_zz").is_empty());

        // Unknown /slash token passes through verbatim into body without consuming it.
        let unknown = parse_prompt("/nonexistent-cmd hello world", &[]);
        assert!(unknown.flags.invoked.is_empty());
        assert_eq!(unknown.body, "/nonexistent-cmd hello world");
    }
}
