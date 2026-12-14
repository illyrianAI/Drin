//! Workspace filesystem & search tools: gitignore-aware listing, Office/PDF-aware reading via
//! `doc-codecs`, `workspace::search_folder`, buffer-first open-tab edits, atomic disk writes,
//! and automatic `TurnCheckpoint` recording.

use super::editor::{
    apply_edit_op_to_string, slice_lines_numbered, truncate_utf8, unified_diff_preview, EditorBridge, TabEditOp,
};
use crate::checkpoint::{read_snapshot, ApprovedTarget, TurnCheckpoint, MAX_CHECKPOINT_FILE_BYTES};
use editor_core::SearchQuery;
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use workspace::SearchOptions;

const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOOL_OUTPUT_BYTES: usize = 48 * 1024;
const MAX_LIST_ENTRIES: usize = 300;
const MAX_SEARCH_HITS: usize = 120;

/// Resolves a tool path argument strictly inside `workspace_root`, rejecting missing workspaces,
/// NUL bytes, `..` escapes, prefix collisions, and symlinks resolving outside the workspace root.
pub fn resolve_path(workspace_root: Option<&Path>, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("`path` must not be empty".into());
    }
    if trimmed.contains('\0') {
        return Err("`path` must not contain NUL bytes".into());
    }
    let root = app_io::files::canonicalize_clean(workspace_root.ok_or("No workspace folder is currently open")?)
        .map_err(|e| e.to_string())?;
    let candidate = app_io::files::strip_verbatim(PathBuf::from(trimmed));
    let joined = root.join(candidate);
    let resolved = resolve_deepest_existing(&normalize_lexical(&joined)?)?;
    if !resolved.starts_with(&root) {
        return Err(format!("Access denied: `{trimmed}` escapes the open workspace folder"));
    }
    Ok(resolved)
}

fn normalize_lexical(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err("Path traversal escapes filesystem root".into());
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    Ok(out)
}

// Only append genuinely absent components. Dangling links, broken junctions
// and inaccessible parents must never be mistaken for new directories.
fn resolve_deepest_existing(path: &Path) -> Result<PathBuf, String> {
    for prefix in path.ancestors() {
        match std::fs::symlink_metadata(prefix) {
            Ok(_) => {
                let base = app_io::files::canonicalize_clean(prefix).map_err(|e| e.to_string())?;
                let tail = path.strip_prefix(prefix).map_err(|e| e.to_string())?;
                return Ok(if tail.as_os_str().is_empty() { base } else { base.join(tail) });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("No accessible parent directory for this path.".into())
}

pub fn list_files(
    workspace_root: Option<&Path>,
    subdir: Option<&str>,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let base = match subdir.map(str::trim).filter(|s| !s.is_empty() && *s != ".") {
        Some(sub) => resolve_path(workspace_root, sub)?,
        None => workspace_root.ok_or("No workspace folder is currently open")?.to_path_buf(),
    };
    let cap = limit.clamp(1, MAX_LIST_ENTRIES);
    let files = workspace::list_files_recursive_cancellable(&base, false, cap, cancel);
    if files.is_empty() {
        return Ok(format!("No files found under {}", base.display()));
    }
    let mut out = String::new();
    for p in &files {
        let rel = p.strip_prefix(&base).unwrap_or(p);
        out.push_str(&rel.to_string_lossy().replace('\\', "/"));
        out.push('\n');
    }
    if files.len() >= cap {
        out.push_str(&format!("... [capped at {cap} files; pass a `path` subdirectory to narrow]\n"));
    }
    Ok(truncate_utf8(&out, MAX_TOOL_OUTPUT_BYTES))
}

pub fn read_file(
    workspace_root: Option<&Path>,
    bridge: &dyn EditorBridge,
    raw_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String, String> {
    let path = resolve_path(workspace_root, raw_path)?;
    // Buffer-first: if the file is open in a Drin tab, return the live buffer text (including unsaved edits!).
    if let Some(tab_res) = bridge.read_open_path(&path)? {
        let (s, e, body) = tab_res.numbered(start_line, end_line, MAX_TOOL_OUTPUT_BYTES);
        let dirty = if tab_res.tab.dirty { " [unsaved buffer]" } else { "" };
        return Ok(format!("File: {}{} (lines {s}-{e} of {})\n{body}", path.display(), dirty, tab_res.tab.line_count));
    }

    let (bytes, _) = read_snapshot(&path, MAX_READ_BYTES)?
        .ok_or_else(|| format!("Could not read `{}`: file not found", path.display()))?;

    // Check binary document codecs (.docx, .odt, .rtf, .xlsx, .pdf) transparently.
    if let Some(codec_id) = binary_codec_for(&path) {
        let decoded = doc_codecs::decode(codec_id, &bytes)
            .map_err(|e| format!("Could not decode {} document `{}`: {e}", codec_id.to_uppercase(), path.display()))?;
        let (s, e, body) = slice_lines_numbered(&decoded.text, start_line, end_line, MAX_TOOL_OUTPUT_BYTES);
        let note = if decoded.warnings.is_empty() {
            String::new()
        } else {
            format!(" [notes: {}]", decoded.warnings.join("; "))
        };
        return Ok(format!(
            "Decoded {} document: {}{note} (lines {s}-{e})\n{body}",
            codec_id.to_uppercase(),
            path.display()
        ));
    }

    let text = String::from_utf8(bytes).map_err(|_| format!("`{}` is not valid UTF-8 text", path.display()))?;
    let total = text.lines().count().max(1);
    let (s, e, body) = slice_lines_numbered(&text, start_line, end_line, MAX_TOOL_OUTPUT_BYTES);
    Ok(format!("File: {} (lines {s}-{e} of {total})\n{body}", path.display()))
}

pub fn search_workspace(
    workspace_root: Option<&Path>,
    query_str: &str,
    regex: bool,
    case_sensitive: bool,
    include_glob: Option<&str>,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let root = workspace_root.ok_or("No workspace folder is currently open")?;
    let query = SearchQuery { pattern: query_str.to_owned(), case_sensitive, whole_word: false, use_regex: regex };
    let opts = SearchOptions {
        max_results: MAX_SEARCH_HITS,
        include: include_glob.unwrap_or("").to_owned(),
        ..SearchOptions::default()
    };
    let results = workspace::search_folder(root, &query, &opts, cancel).map_err(|e| format!("Search failed: {e}"))?;
    if results.is_empty() {
        return Ok(format!("No matches for `{query_str}`."));
    }
    let mut out = String::new();
    let mut total_hits = 0usize;
    for file in &results {
        let rel = file.path.strip_prefix(root).unwrap_or(&file.path).to_string_lossy().replace('\\', "/");
        for hit in &file.hits {
            total_hits += 1;
            let line = hit.pos.line;
            let col = hit.pos.col;
            let snippet = hit.line_text.trim();
            out.push_str(&format!("{rel}:{line}:{col}: {snippet}\n"));
            if out.len() >= MAX_TOOL_OUTPUT_BYTES {
                out.push_str("... [search output truncated]\n");
                return Ok(out);
            }
        }
    }
    out.push_str(&format!("\n({total_hits} match(es) across {} file(s))", results.len()));
    Ok(out)
}

/// Bind a preview to a specific open revision or resolved disk destination.
/// An absent file is an explicit create-only approval. Deletion has no text diff.
pub(crate) fn preview_file_change(
    workspace_root: Option<&Path>,
    bridge: &dyn EditorBridge,
    raw_path: &str,
    op: Option<&TabEditOp>,
) -> Result<(Option<String>, ApprovedTarget), String> {
    let path = resolve_path(workspace_root, raw_path)?;
    if let Some(tab) = bridge.read_open_path(&path)? {
        let op = op.ok_or("Close the open tab before deleting its file.")?;
        return Ok((Some(tab.preview_edit(op)?), ApprovedTarget::from(&tab)));
    }
    let (bytes, stamp) = read_snapshot(&path, MAX_CHECKPOINT_FILE_BYTES)?.unzip();
    let target = ApprovedTarget::Disk { path: path.clone(), stamp };
    let Some(op) = op else {
        if stamp.is_none() {
            return Err("Cannot delete a missing file.".into());
        }
        return Ok((None, target));
    };
    let before = String::from_utf8(bytes.unwrap_or_default())
        .map_err(|_| format!("{} is not valid UTF-8 text", path.display()))?;
    let after = apply_edit_op_to_string(&before, op)?;
    let diff = unified_diff_preview(&before, &after);
    Ok((Some(diff), target))
}

/// Applies a write/edit: buffer-first if open in a tab, otherwise atomic disk write with checkpoint.
pub(crate) fn apply_file_change(
    workspace_root: Option<&Path>,
    bridge: &dyn EditorBridge,
    checkpoint: &mut TurnCheckpoint,
    raw_path: &str,
    op: TabEditOp,
    approval: Option<ApprovedTarget>,
) -> Result<(String, String), String> {
    let path = resolve_path(workspace_root, raw_path)?;

    // The bridge checks the approval against the actual tab before applying anything.
    let mut budget = checkpoint.budget();
    budget.approved = approval.clone();
    if let Some(outcome) = bridge.edit_open_path(&path, op.clone(), budget)? {
        outcome.record(checkpoint);
        let msg = if outcome.changed {
            format!("Updated open tab `{}` (single undo step; save when ready).", outcome.title)
        } else {
            format!("No changes needed in open tab `{}`.", outcome.title)
        };
        return Ok((msg, outcome.unified_diff));
    }

    let diff = checkpoint.change_file(&path, approval.as_ref(), |bytes| {
        let before = std::str::from_utf8(bytes.unwrap_or_default())
            .map_err(|_| format!("{} is not valid UTF-8 text", path.display()))?;
        let after = apply_edit_op_to_string(before, &op)?;
        let diff = unified_diff_preview(before, &after);
        Ok((Some(after.into_bytes()), diff))
    })?;
    Ok((format!("Wrote `{}` atomically.", path.display()), diff))
}

pub(crate) fn delete_file(
    workspace_root: Option<&Path>,
    bridge: &dyn EditorBridge,
    checkpoint: &mut TurnCheckpoint,
    raw_path: &str,
    approval: Option<ApprovedTarget>,
) -> Result<String, String> {
    let path = resolve_path(workspace_root, raw_path)?;
    if bridge.read_open_path(&path)?.is_some() {
        return Err("Close the open tab before deleting its file.".into());
    }
    checkpoint.change_file(&path, approval.as_ref(), |before| {
        before.ok_or_else(|| format!("`{}` does not exist or is not a regular file", path.display()))?;
        Ok((None, ()))
    })?;
    Ok(format!("Deleted `{}` (restorable via Revert Turn).", path.display()))
}

fn binary_codec_for(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("docx") {
        Some("docx")
    } else if ext.eq_ignore_ascii_case("odt") {
        Some("odt")
    } else if ext.eq_ignore_ascii_case("rtf") {
        Some("rtf")
    } else if ext.eq_ignore_ascii_case("xlsx") {
        Some("xlsx")
    } else if ext.eq_ignore_ascii_case("pdf") {
        Some("pdf")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::editor::NullEditorBridge;

    #[test]
    fn no_workspace_rejects_arbitrary_absolute_host_paths_and_workspace_allows_nested_creates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "secret").unwrap();
        let abs_secret = secret.to_string_lossy().replace('\\', "/");
        assert!(resolve_path(None, &abs_secret).is_err());
        assert!(read_file(None, &NullEditorBridge, &abs_secret, None, None).is_err());
        let cancel = AtomicBool::new(false);
        assert!(list_files(None, Some(&outside.path().to_string_lossy()), 50, &cancel).is_err());
        let mut turn = TurnCheckpoint::new(1);
        let op = TabEditOp::ReplaceAll { new_text: "hello".into() };
        assert!(preview_file_change(None, &NullEditorBridge, &abs_secret, Some(&op)).is_err());
        assert!(apply_file_change(None, &NullEditorBridge, &mut turn, &abs_secret, op.clone(), None).is_err());
        assert!(delete_file(None, &NullEditorBridge, &mut turn, &abs_secret, None).is_err());

        // Inside an open workspace, nested creates bind the resolved parent without pre-creating unused dirs.
        let raw = root.join("unused/../nested/file.txt").to_string_lossy().replace('\\', "/");
        let (_, approval) = preview_file_change(Some(root), &NullEditorBridge, &raw, Some(&op)).unwrap();
        assert!(!root.join("nested").exists(), "preview must not create parent directories before approval");
        apply_file_change(Some(root), &NullEditorBridge, &mut turn, &raw, op, Some(approval)).unwrap();
        let path = root.join("nested/file.txt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
        assert!(!root.join("unused").exists());
        turn.revert_disk_files().unwrap();
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_links_do_not_count_as_new_targets() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(dir.path().join("missing"), dir.path().join("link")).unwrap();
        assert!(resolve_path(Some(dir.path()), "link").is_err());
        assert!(resolve_path(Some(dir.path()), "link/child").is_err());
    }

    #[test]
    fn lists_reads_searches_edits_and_reverts_workspace_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.md");
        std::fs::write(&file, "# Hello\nDrin is lightweight.\n").unwrap();

        let listed = list_files(Some(dir.path()), None, 50, &AtomicBool::new(false)).unwrap();
        assert!(listed.contains("hello.md"));

        let read = read_file(Some(dir.path()), &NullEditorBridge, "hello.md", Some(1), Some(2)).unwrap();
        assert!(read.contains("Drin is lightweight."));

        let cancel = AtomicBool::new(false);
        let hits = search_workspace(Some(dir.path()), "lightweight", false, false, None, &cancel).unwrap();
        assert!(hits.contains("hello.md:2:"));

        let mut ckpt = TurnCheckpoint::new(1);
        let (msg, diff) = apply_file_change(
            Some(dir.path()),
            &NullEditorBridge,
            &mut ckpt,
            "hello.md",
            TabEditOp::ReplaceText { old_text: "lightweight".into(), new_text: "fast".into(), replace_all: false },
            None,
        )
        .unwrap();
        assert!(msg.contains("Wrote"));
        assert!(diff.contains("+Drin is fast."));
        assert!(std::fs::read_to_string(&file).unwrap().contains("Drin is fast."));

        // Decode RTF through doc-codecs transparently.
        let rtf = dir.path().join("memo.rtf");
        std::fs::write(&rtf, br"{\rtf1\ansi Hello from RTF}").unwrap();
        let decoded = read_file(Some(dir.path()), &NullEditorBridge, "memo.rtf", None, None).unwrap();
        assert!(decoded.contains("Hello from RTF"));

        delete_file(Some(dir.path()), &NullEditorBridge, &mut ckpt, "hello.md", None).unwrap();
        assert!(!file.exists());

        ckpt.revert_disk_files().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "# Hello\nDrin is lightweight.\n");
    }

    #[test]
    fn resolve_path_blocks_traversal_nul_prefix_collision_and_missing_workspace() {
        let parent = tempfile::tempdir().unwrap();
        let ws = parent.path().join("ws");
        let sibling = parent.path().join("ws-evil");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let secret = sibling.join("secret.txt");
        std::fs::write(&secret, "nope").unwrap();

        assert!(resolve_path(Some(&ws), "").is_err());
        assert!(resolve_path(Some(&ws), "   ").is_err());
        assert!(resolve_path(Some(&ws), "bad\0name").is_err());
        assert!(resolve_path(None, "rel.txt").is_err());
        assert!(resolve_path(Some(&ws), "../ws-evil/secret.txt").is_err());
        assert!(resolve_path(Some(&ws), "sub/../../ws-evil/new.txt").is_err());
        assert!(resolve_path(Some(&ws), &secret.to_string_lossy()).is_err());

        // Valid relative & non-existent nested targets inside workspace succeed.
        let inside = resolve_path(Some(&ws), "sub/new.txt").unwrap();
        assert!(inside.starts_with(app_io::files::canonicalize_or_clean(&ws)));

        #[cfg(unix)]
        {
            let link = ws.join("escape_dir");
            std::os::unix::fs::symlink(&sibling, &link).unwrap();
            assert!(resolve_path(Some(&ws), "escape_dir/secret.txt").is_err());
            assert!(resolve_path(Some(&ws), "escape_dir/new.txt").is_err());
        }
    }

    #[test]
    fn handles_hostile_binary_corrupt_codecs_list_cap_search_and_delete_errors() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        // Invalid UTF-8 binary file rejected cleanly.
        std::fs::write(ws.join("bin.dat"), [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        assert!(read_file(Some(ws), &NullEditorBridge, "bin.dat", None, None).unwrap_err().contains("not valid UTF-8"));

        // Corrupt .docx, .pdf, .xlsx files return decode error without panicking.
        for bad_doc in ["bad.docx", "bad.pdf", "bad.xlsx"] {
            std::fs::write(ws.join(bad_doc), b"corrupt-binary-\x00\xff-payload").unwrap();
            let err = read_file(Some(ws), &NullEditorBridge, bad_doc, None, None).unwrap_err();
            assert!(err.contains("Could not decode"), "{bad_doc}: {err}");
        }

        // delete_file rejects missing path and directory.
        let sub = ws.join("subdir");
        std::fs::create_dir_all(&sub).unwrap();
        let mut ckpt = TurnCheckpoint::new(2);
        assert!(delete_file(Some(ws), &NullEditorBridge, &mut ckpt, "missing.txt", None).is_err());
        assert!(delete_file(Some(ws), &NullEditorBridge, &mut ckpt, "subdir", None).is_err());

        // search_workspace bad regex -> Err, pre-cancelled -> no panic/empty.
        let cancel = AtomicBool::new(false);
        assert!(search_workspace(Some(ws), "[unclosed(", true, false, None, &cancel).is_err());
        assert!(search_workspace(None, "hello", false, false, None, &cancel).is_err());
        let cancelled = AtomicBool::new(true);
        let res = search_workspace(Some(ws), "hello", false, false, None, &cancelled).unwrap();
        assert!(res.contains("No matches"));

        // list_files hits MAX_LIST_ENTRIES (300) cap cleanly.
        let many = ws.join("many");
        std::fs::create_dir_all(&many).unwrap();
        for i in 0..305 {
            std::fs::write(many.join(format!("f_{i:03}.txt")), "x").unwrap();
        }
        let listed = list_files(Some(ws), Some("many"), 999, &cancel).unwrap();
        assert!(listed.contains("capped at 300 files"), "{listed}");
    }
}
