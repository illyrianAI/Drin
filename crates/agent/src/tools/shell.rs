//! Bounded cross-platform shell command execution for the approved `run_shell` agent tool.
//!
//! Contains the single reviewed process launcher boundary in `tools/shell.rs`.

use super::editor::truncate_utf8;
use std::{
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const MAX_SHELL_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl ShellOutput {
    pub fn format_for_model(&self) -> String {
        let mut out =
            if self.timed_out { "Command timed out.\n".to_owned() } else { format!("Exit code: {}\n", self.exit_code) };
        if !self.stdout.trim().is_empty() {
            out.push_str("--- stdout ---\n");
            out.push_str(&self.stdout);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        if !self.stderr.trim().is_empty() {
            out.push_str("--- stderr ---\n");
            out.push_str(&self.stderr);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        truncate_utf8(&out, MAX_SHELL_OUTPUT_BYTES)
    }
}

/// Runs `command` in `cwd` with bounded output capture, timeout, and `cancel` termination.
pub fn run_shell_command(
    command: &str,
    cwd: &Path,
    timeout_secs: Option<u64>,
    cancel: &AtomicBool,
) -> Result<ShellOutput, String> {
    let timeout = Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS));
    run_shell_with_timeout(command, cwd, timeout, cancel)
}

fn run_shell_with_timeout(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<ShellOutput, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("`command` must not be empty".into());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    let mut child = spawn_shell(trimmed, cwd)?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || read_bounded(stdout_pipe));
    let err_handle = thread::spawn(move || read_bounded(stderr_pipe));

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err("Cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().map_err(|e| format!("Failed waiting on shell process: {e}"))?;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Failed polling shell process: {e}"));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(ShellOutput { exit_code: status.code().unwrap_or(-1), stdout, stderr, timed_out })
}

/// The single reviewed process launcher boundary in `tools/shell.rs`.
fn spawn_shell(command: &str, cwd: &Path) -> Result<Child, String> {
    #[cfg(windows)]
    let (program, args) = ("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", command]);
    #[cfg(not(windows))]
    let (program, args) = ("/bin/sh", ["-c", command]);

    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| format!("Could not launch shell: {e}"))
}

fn read_bounded<R: Read>(pipe: Option<R>) -> String {
    let Some(reader) = pipe else { return String::new() };
    let mut buf = Vec::new();
    let _ = reader.take((MAX_SHELL_OUTPUT_BYTES + 1) as u64).read_to_end(&mut buf);
    let truncated = buf.len() > MAX_SHELL_OUTPUT_BYTES;
    if truncated {
        buf.truncate(MAX_SHELL_OUTPUT_BYTES);
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        text.push_str("\n... [output truncated at 64 KiB]");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_simple_command_and_captures_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let res = run_shell_command("echo drin-agent-ok", dir.path(), Some(10), &cancel).unwrap();
        assert_eq!(res.exit_code, 0);
        assert!(!res.timed_out);
        assert!(res.stdout.contains("drin-agent-ok"));
    }

    #[test]
    fn handles_empty_cancel_timeout_nonzero_stderr_truncation_and_formatting() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);

        // Empty / whitespace command rejected.
        assert!(run_shell_command("", dir.path(), Some(5), &cancel).is_err());
        assert!(run_shell_command("   \t ", dir.path(), Some(5), &cancel).is_err());

        // Pre-cancelled flag aborts before spawning.
        let pre_cancel = AtomicBool::new(true);
        assert_eq!(run_shell_command("echo hi", dir.path(), Some(5), &pre_cancel).unwrap_err(), "Cancelled");

        // Non-zero exit code & stderr capture.
        #[cfg(windows)]
        let err_cmd = "[Console]::Error.WriteLine('err-msg'); exit 7";
        #[cfg(not(windows))]
        let err_cmd = "echo err-msg >&2; exit 7";
        let res = run_shell_command(err_cmd, dir.path(), Some(10), &cancel).unwrap();
        assert_eq!(res.exit_code, 7);
        assert!(!res.timed_out);
        assert!(res.stderr.contains("err-msg"), "stderr={:?}", res.stderr);

        // Short 200ms timeout sets timed_out=true and kills child promptly.
        #[cfg(windows)]
        let sleep_cmd = "Start-Sleep -Seconds 10";
        #[cfg(not(windows))]
        let sleep_cmd = "exec sleep 10";
        let start = Instant::now();
        let res = run_shell_with_timeout(sleep_cmd, dir.path(), Duration::from_millis(200), &cancel).unwrap();
        assert!(res.timed_out, "expected timed_out=true");
        assert!(start.elapsed() < Duration::from_secs(3), "timed out child was not killed promptly");

        // > 64 KiB stdout/stderr truncation via read_bounded.
        let huge = vec![b'A'; MAX_SHELL_OUTPUT_BYTES + 2048];
        let truncated = read_bounded(Some(std::io::Cursor::new(huge)));
        assert!(truncated.contains("[output truncated at 64 KiB]"));
        assert!(truncated.len() < MAX_SHELL_OUTPUT_BYTES + 128);

        // format_for_model covers timed_out, exit_code, stdout, stderr, and 64 KiB cap.
        let formatted_timeout =
            ShellOutput { exit_code: -1, stdout: "partial".into(), stderr: "warn".into(), timed_out: true }
                .format_for_model();
        assert!(formatted_timeout.starts_with("Command timed out.\n"));
        assert!(formatted_timeout.contains("--- stdout ---\npartial\n"));
        assert!(formatted_timeout.contains("--- stderr ---\nwarn\n"));

        let formatted_big = ShellOutput {
            exit_code: 0,
            stdout: "x".repeat(MAX_SHELL_OUTPUT_BYTES + 500),
            stderr: String::new(),
            timed_out: false,
        }
        .format_for_model();
        assert!(formatted_big.starts_with("Exit code: 0\n"));
        assert!(formatted_big.contains("... [truncated]"));
    }
}
