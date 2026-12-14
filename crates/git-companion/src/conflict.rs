//! Compare an unmerged file's index stages with the Source Control snapshot before resolving it.

use super::{os_str_to_git_bytes, sandbox::Sandbox, valid_id};
use std::ffi::OsStr;

pub(super) fn fingerprint<'a>(entries: impl Iterator<Item = (&'a [u8], &'a [u8], u8)>) -> Result<String, String> {
    let mut rows = Vec::new();
    let mut last_stage = b'0';
    for (mode, id, stage) in entries {
        if !matches!(mode, b"100644" | b"100755" | b"120000" | b"160000")
            || !std::str::from_utf8(id).is_ok_and(valid_id)
            || !(b'1'..=b'3').contains(&stage)
            || stage <= last_stage
        {
            return Err("Git returned invalid conflict stages".into());
        }
        rows.extend_from_slice(mode);
        rows.extend_from_slice(id);
        rows.push(stage);
        last_stage = stage;
    }
    if rows.is_empty() {
        return Err("The file is no longer conflicted. Refresh Source Control.".into());
    }
    Ok(crate::sha256::hex(&rows))
}

pub(super) fn check_current(sandbox: &Sandbox<'_>, path: &OsStr, expected: &str) -> Result<(), String> {
    let output = sandbox.git(
        &[OsStr::new("ls-files"), OsStr::new("--unmerged"), OsStr::new("-z"), OsStr::new("--"), path],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not read the conflict stages".into());
    }
    if output.stdout.is_empty() {
        return Err("The file is no longer conflicted. Refresh Source Control.".into());
    }
    let invalid = || "Git returned invalid conflict stages".to_owned();
    let mut entries = Vec::new();
    let data = output.stdout.strip_suffix(&[0]).ok_or_else(invalid)?;
    let path_bytes = os_str_to_git_bytes(path)?;
    for record in data.split(|byte| *byte == 0) {
        let tab = record.iter().position(|byte| *byte == b'\t').ok_or_else(invalid)?;
        let (fields, candidate) = record.split_at(tab);
        if candidate.get(1..) != Some(path_bytes.as_slice()) || entries.len() == 3 {
            return Err(invalid());
        }
        let mut fields = fields.split(|byte| *byte == b' ');
        let (Some(mode), Some(id), Some([stage]), None) = (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid());
        };
        entries.push((mode, id, *stage));
    }
    if fingerprint(entries.into_iter())? != expected {
        return Err("The conflict changed. Refresh Source Control before staging the resolution.".into());
    }
    Ok(())
}
