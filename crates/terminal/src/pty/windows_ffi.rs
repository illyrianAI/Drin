//! Reviewed Windows ConPTY FFI boundary.
//!
//! All `unsafe` Win32 calls for pseudo-console lifecycle are confined to this file.

#![allow(unsafe_code)]

use super::{profiles::ShellProfile, PtySize};
use crate::error::TerminalError;
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE},
    System::{
        Console::{ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON},
        Pipes::CreatePipe,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList,
            TerminateProcess, UpdateProcThreadAttribute, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

pub(super) struct WindowsPty {
    hpcon: HPCON,
    process: OwnedHandle,
    writer: File,
    closed: bool,
}

// SAFETY: `HPCON` is an OS kernel handle; access is serialized through `&mut WindowsPty`.
unsafe impl Send for WindowsPty {}

impl WindowsPty {
    pub(super) fn spawn(profile: &ShellProfile, cwd: &Path, size: PtySize) -> Result<(Self, File), TerminalError> {
        let (pty_in_read, writer) = create_pipe()?;
        let (reader, pty_out_write) = create_pipe()?;

        let coord = COORD { X: size.cols as i16, Y: size.rows as i16 };
        let mut hpcon: HPCON = 0;

        // SAFETY: `pty_in_read` and `pty_out_write` are valid pipe handles created by `CreatePipe`.
        // `hpcon` is a valid out-pointer.
        let hr = unsafe {
            CreatePseudoConsole(coord, pty_in_read.as_raw_handle(), pty_out_write.as_raw_handle(), 0, &mut hpcon)
        };

        if hr < 0 {
            return Err(TerminalError::PtyCreate(format!("CreatePseudoConsole failed (HRESULT 0x{:08x})", hr as u32)));
        }

        let cmdline = build_command_line(&profile.program, &profile.args);
        let mut cmd_wide: Vec<u16> = OsStr::new(&cmdline).encode_wide().chain(Some(0)).collect();
        let cwd_wide: Vec<u16> = cwd.as_os_str().encode_wide().chain(Some(0)).collect();

        let spawned = spawn_with_conpty(hpcon, &mut cmd_wide, &cwd_wide);
        // Keep the console ends through CreateProcessW, then allow EOF to propagate.
        drop((pty_in_read, pty_out_write));
        let process = match spawned {
            Ok(proc_handle) => proc_handle,
            Err(reason) => {
                // SAFETY: Creation succeeded and we still own the pseudo-console.
                unsafe { ClosePseudoConsole(hpcon) };
                return Err(TerminalError::Spawn { program: profile.program.display().to_string(), reason });
            }
        };

        Ok((Self { hpcon, process, writer, closed: false }, reader))
    }

    pub(super) fn write_all(&mut self, bytes: &[u8]) -> Result<(), TerminalError> {
        self.writer.write_all(bytes).map_err(|e| TerminalError::Write(e.to_string()))
    }

    pub(super) fn resize(&mut self, size: PtySize) -> Result<(), TerminalError> {
        if self.closed {
            return Ok(());
        }
        let coord = COORD { X: size.cols as i16, Y: size.rows as i16 };
        // SAFETY: `self.hpcon` is a live pseudo-console handle while `!self.closed`.
        let hr = unsafe { ResizePseudoConsole(self.hpcon, coord) };
        if hr < 0 {
            return Err(TerminalError::Resize(format!("ResizePseudoConsole failed (HRESULT 0x{:08x})", hr as u32)));
        }
        Ok(())
    }

    pub(super) fn try_exit_code(&mut self) -> Option<i32> {
        let mut code: u32 = 0;
        // SAFETY: `self.process` is a valid process handle and `code` is a valid out-pointer.
        let ok = unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) };
        if ok == 0 || code == STILL_ACTIVE as u32 {
            None
        } else {
            Some(code as i32)
        }
    }

    pub(super) fn kill(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        // SAFETY: Close the ConPTY first so attached console readers receive EOF, then terminate child.
        unsafe {
            ClosePseudoConsole(self.hpcon);
            TerminateProcess(self.process.as_raw_handle(), 1);
        }
    }
}

impl Drop for WindowsPty {
    fn drop(&mut self) {
        self.kill();
    }
}

fn create_pipe() -> Result<(File, File), TerminalError> {
    let mut read_h: HANDLE = INVALID_HANDLE_VALUE;
    let mut write_h: HANDLE = INVALID_HANDLE_VALUE;
    // SAFETY: Both out-pointers are valid stack variables.
    let ok = unsafe { CreatePipe(&mut read_h, &mut write_h, ptr::null(), 0) };
    if ok == 0 {
        return Err(TerminalError::PtyCreate(io::Error::last_os_error().to_string()));
    }
    // SAFETY: CreatePipe returned a valid, exclusively owned read end.
    let reader = unsafe { File::from_raw_handle(read_h) };
    // SAFETY: The independent write end is also ours. Both now close on any later error.
    let writer = unsafe { File::from_raw_handle(write_h) };
    Ok((reader, writer))
}

fn spawn_with_conpty(hpcon: HPCON, cmd_wide: &mut [u16], cwd_wide: &[u16]) -> Result<OwnedHandle, String> {
    let mut attr_size: usize = 0;
    // SAFETY: Querying required byte size for a 1-attribute `PROC_THREAD_ATTRIBUTE_LIST`.
    unsafe {
        InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attr_size);
    }
    if attr_size == 0 {
        return Err(io::Error::last_os_error().to_string());
    }

    let mut attr_buf = vec![0u8; attr_size];
    let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;

    // SAFETY: `attr_buf` has size `attr_size` as requested by Windows; `hpcon` is valid for the
    // duration of `CreateProcessW`; `DeleteProcThreadAttributeList` is always called before return.
    let process = unsafe {
        if InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        if UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            hpcon as *const core::ffi::c_void,
            std::mem::size_of::<HPCON>(),
            ptr::null_mut(),
            ptr::null(),
        ) == 0
        {
            let err = io::Error::last_os_error().to_string();
            DeleteProcThreadAttributeList(attr_list);
            return Err(err);
        }

        let mut si: STARTUPINFOEXW = std::mem::zeroed();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.lpAttributeList = attr_list;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();

        let ok = CreateProcessW(
            ptr::null(),
            cmd_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT,
            ptr::null(),
            cwd_wide.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        );
        let failure = (ok == 0).then(io::Error::last_os_error);
        DeleteProcThreadAttributeList(attr_list);
        if let Some(error) = failure {
            return Err(error.to_string());
        }
        CloseHandle(pi.hThread);
        pi.hProcess
    };
    // SAFETY: The successful CreateProcessW returned one exclusively owned process handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(process) })
}

fn build_command_line(program: &Path, args: &[String]) -> String {
    let mut out = quote_win_arg(&program.to_string_lossy());
    for arg in args {
        out.push(' ');
        out.push_str(&quote_win_arg(arg));
    }
    out
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_owned();
    }
    let mut s = String::with_capacity(arg.len() + 2);
    s.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                s.push('\\');
            }
            s.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                s.push('\\');
            }
            backslashes = 0;
            s.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        s.push('\\');
    }
    s.push('"');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_read_end_closes_the_pipe_before_console_creation() {
        let (reader, mut writer) = create_pipe().unwrap();
        drop(reader);
        assert!(writer.write_all(b"x").is_err());
    }

    #[test]
    fn conpty_repeated_create_resize_and_teardown_preserves_errors_and_cleans_up() {
        let cwd = std::env::temp_dir();
        let bad = ShellProfile {
            id: "missing".into(),
            label: "Missing".into(),
            program: std::path::PathBuf::from(r"C:\__drin_nonexistent_shell__\no_such_shell.exe"),
            args: Vec::new(),
        };
        let err = WindowsPty::spawn(&bad, &cwd, PtySize::clamped(80, 24)).err().expect("missing shell must fail");
        assert!(matches!(err, TerminalError::Spawn { .. }), "unexpected error: {err:?}");

        let cmd = ShellProfile {
            id: "cmd".into(),
            label: "cmd".into(),
            program: std::path::PathBuf::from("cmd.exe"),
            args: vec!["/C".into(), "echo".into(), "drin-conpty-ok".into()],
        };
        for cycle in 0..6 {
            let (mut pty, reader) = WindowsPty::spawn(&cmd, &cwd, PtySize::clamped(80, 24))
                .unwrap_or_else(|e| panic!("cycle {cycle} spawn failed: {e}"));
            pty.resize(PtySize::clamped(100, 30)).unwrap_or_else(|e| panic!("cycle {cycle} resize failed: {e}"));
            pty.kill();
            drop(pty);
            drop(reader);
        }
    }

    /// Pure-Rust reference parser matching Win32 `CommandLineToArgvW` rules for argv[0] and argv[1..].
    fn parse_win32_argv(cmdline: &str) -> Vec<String> {
        let chars: Vec<char> = cmdline.chars().collect();
        let mut i = 0;
        let mut args = Vec::new();

        // argv[0]: backslashes are literal; quotes toggle quote mode.
        while i < chars.len() && matches!(chars[i], ' ' | '\t') {
            i += 1;
        }
        if i >= chars.len() {
            return args;
        }
        let mut prog = String::new();
        let mut in_quotes = false;
        while i < chars.len() {
            let c = chars[i];
            if c == '"' {
                in_quotes = !in_quotes;
                i += 1;
            } else if !in_quotes && matches!(c, ' ' | '\t') {
                break;
            } else {
                prog.push(c);
                i += 1;
            }
        }
        args.push(prog);

        // argv[1..]: standard MSVC / CommandLineToArgvW backslash + quote rules.
        while i < chars.len() {
            while i < chars.len() && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let mut arg = String::new();
            let mut quoted = false;
            while i < chars.len() {
                if chars[i] == '\\' {
                    let mut bs = 0;
                    while i < chars.len() && chars[i] == '\\' {
                        bs += 1;
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == '"' {
                        for _ in 0..(bs / 2) {
                            arg.push('\\');
                        }
                        if bs % 2 == 1 {
                            arg.push('"');
                        } else {
                            quoted = !quoted;
                        }
                        i += 1;
                    } else {
                        for _ in 0..bs {
                            arg.push('\\');
                        }
                    }
                } else if chars[i] == '"' {
                    quoted = !quoted;
                    i += 1;
                } else if !quoted && matches!(chars[i], ' ' | '\t') {
                    break;
                } else {
                    arg.push(chars[i]);
                    i += 1;
                }
            }
            args.push(arg);
        }
        args
    }

    #[test]
    fn quote_win_arg_handles_spaces_quotes_backslashes_empty_and_metacharacters() {
        assert_eq!(quote_win_arg("plain"), "plain");
        assert_eq!(quote_win_arg(""), "\"\"");
        assert_eq!(quote_win_arg("hello world"), "\"hello world\"");
        assert_eq!(quote_win_arg("a\tb"), "\"a\tb\"");
        assert_eq!(quote_win_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_win_arg(r#"foo\"bar"#), r#""foo\\\"bar""#);
        assert_eq!(quote_win_arg(r"C:\Program Files\"), r#""C:\Program Files\\""#);
        assert_eq!(quote_win_arg(r"C:\trailing\\"), r"C:\trailing\\");
        assert_eq!(quote_win_arg(r"with space\\"), r#""with space\\\\""#);
        assert_eq!(quote_win_arg("&|;<>^%"), "&|;<>^%");
        assert_eq!(quote_win_arg("$(whoami); calc"), "\"$(whoami); calc\"");
    }

    #[test]
    fn build_command_line_round_trips_through_win32_argv_rules() {
        let cases: &[(&str, &[&str])] = &[
            (r"C:\Windows\System32\cmd.exe", &["/C", "echo hello"]),
            (
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                &[
                    "-NoLogo",
                    "",
                    "arg with spaces",
                    "tab\there",
                    r#"embedded "quotes""#,
                    r#"slashes\"before\"quote"#,
                    r#"even\\"before"#,
                    r"trailing backslash\",
                    r"trailing two\\",
                    "&|;<>^%",
                    "$(id)",
                    "; calc",
                    r#"" & calc & ""#,
                    "%COMSPEC%",
                ],
            ),
        ];

        for &(program, raw_args) in cases {
            let args: Vec<String> = raw_args.iter().map(|s| (*s).to_owned()).collect();
            let cmdline = build_command_line(Path::new(program), &args);
            let mut expected = vec![program.to_owned()];
            expected.extend(args);
            assert_eq!(parse_win32_argv(&cmdline), expected, "round-trip failed for cmdline: {cmdline}");
        }
    }
}
