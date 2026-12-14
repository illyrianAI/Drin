//! Reviewed Unix PTY FFI boundary (Linux & macOS).
//!
//! All `unsafe` POSIX calls for PTY session setup are confined to this file.

#![allow(unsafe_code)]

use super::{profiles::ShellProfile, PtySize};
use crate::error::TerminalError;
use rustix::{
    fd::AsRawFd,
    fs::{open, Mode, OFlags},
    io::{fcntl_dupfd_cloexec, retry_on_intr},
    process::{kill_process_group, waitpid, Pid, Signal, WaitOptions},
    pty::{grantpt, ptsname, unlockpt},
    termios::{tcsetwinsize, Winsize},
};
use std::{
    fs::File,
    io::{self, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
};

pub(super) struct UnixPty {
    master: File,
    child: Child,
    killed: bool,
}

impl UnixPty {
    pub(super) fn spawn(profile: &ShellProfile, cwd: &Path, size: PtySize) -> Result<(Self, File), TerminalError> {
        // Darwin's posix_openpt opens /dev/ptmx. Use open directly there so
        // close-on-exec is atomic even though OpenptFlags lacks CLOEXEC.
        #[cfg(target_os = "macos")]
        let master = open("/dev/ptmx", OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty());
        #[cfg(not(target_os = "macos"))]
        let master = {
            use rustix::pty::{openpt, OpenptFlags};
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
        };
        let master_fd = master.map_err(|e| TerminalError::PtyCreate(e.to_string()))?;
        grantpt(&master_fd).map_err(|e| TerminalError::PtyCreate(e.to_string()))?;
        unlockpt(&master_fd).map_err(|e| TerminalError::PtyCreate(e.to_string()))?;

        let slave_name = ptsname(&master_fd, Vec::new()).map_err(|e| TerminalError::PtyCreate(e.to_string()))?;
        let slave_fd = open(slave_name.as_c_str(), OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())
            .map_err(|e| TerminalError::PtyCreate(e.to_string()))?;

        let winsize = Winsize { ws_row: size.rows, ws_col: size.cols, ws_xpixel: 0, ws_ypixel: 0 };
        tcsetwinsize(&master_fd, winsize).map_err(|e| TerminalError::Resize(e.to_string()))?;

        // Keep all copies out of concurrent child processes. Reserve the reader
        // before spawning so descriptor exhaustion cannot orphan the new shell.
        let duplicate =
            |fd: &rustix::fd::OwnedFd| fcntl_dupfd_cloexec(fd, 3).map_err(|e| TerminalError::PtyCreate(e.to_string()));
        let reader = File::from(duplicate(&master_fd)?);
        let stdin_fd = duplicate(&slave_fd)?;
        let stdout_fd = duplicate(&slave_fd)?;
        let stderr_fd = duplicate(&slave_fd)?;
        let slave_raw = slave_fd.as_raw_fd();

        let mut cmd = Command::new(&profile.program);
        cmd.args(&profile.args)
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(stdin_fd))
            .stdout(Stdio::from(stdout_fd))
            .stderr(Stdio::from(stderr_fd));

        // SAFETY: Runs in the forked child before `exec`. Only async-signal-safe syscalls
        // (`setsid` and `ioctl(TIOCSCTTY)`) are invoked on the inherited slave PTY fd.
        unsafe {
            cmd.pre_exec(move || {
                rustix::process::setsid().map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))?;
                set_controlling_tty(slave_raw)?;
                Ok(())
            });
        }

        let child = cmd.spawn().map_err(|e| TerminalError::Spawn {
            program: profile.program.display().to_string(),
            reason: e.to_string(),
        })?;
        drop(slave_fd);

        let master = File::from(master_fd);

        Ok((Self { master, child, killed: false }, reader))
    }

    pub(super) fn write_all(&mut self, bytes: &[u8]) -> Result<(), TerminalError> {
        self.master.write_all(bytes).map_err(|e| TerminalError::Write(e.to_string()))
    }

    pub(super) fn resize(&mut self, size: PtySize) -> Result<(), TerminalError> {
        let winsize = Winsize { ws_row: size.rows, ws_col: size.cols, ws_xpixel: 0, ws_ypixel: 0 };
        tcsetwinsize(&self.master, winsize).map_err(|e| TerminalError::Resize(e.to_string()))
    }

    pub(super) fn try_exit_code(&mut self) -> Option<i32> {
        self.child.try_wait().ok().flatten().map(|s| s.code().unwrap_or(1))
    }

    pub(super) fn kill(&mut self) {
        // An earlier exit poll may already have reaped the child and freed its PID.
        if self.killed || !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        self.killed = true;
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::HUP);
        let _ = self.child.kill();
    }
}

impl Drop for UnixPty {
    fn drop(&mut self) {
        self.kill();
        if !self.killed || !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        // The final handle can go away before the kernel reports exit. No one
        // else can now wait on this child. Keep the wait off the UI thread.
        let pid = Pid::from_child(&self.child);
        let reap = move || {
            let _ = retry_on_intr(|| waitpid(Some(pid), WaitOptions::empty()));
        };
        if std::thread::Builder::new().name("drin-pty-reap".into()).spawn(reap).is_err() {
            // If thread creation itself failed, still collect the terminated child.
            let _ = self.child.wait();
        }
    }
}

fn set_controlling_tty(fd: std::os::fd::RawFd) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    const TIOCSCTTY: rustix::ioctl::Opcode = 0x2000_7461;
    #[cfg(not(target_os = "macos"))]
    const TIOCSCTTY: rustix::ioctl::Opcode = 0x540E;

    // SAFETY: `fd` is a valid slave PTY file descriptor owned by this forked child process.
    let ctl = unsafe { rustix::ioctl::Setter::<TIOCSCTTY, usize>::new(0) };
    // SAFETY: `fd` is open and `TIOCSCTTY` takes an integer argument (0 = do not steal).
    unsafe {
        let borrowed = rustix::fd::BorrowedFd::borrow_raw(fd);
        rustix::ioctl::ioctl(borrowed, ctl).map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::{fcntl_getfd, FdFlags};

    fn shell(script: &str) -> (UnixPty, File) {
        let profile = ShellProfile {
            id: "test".into(),
            label: "Test".into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        };
        UnixPty::spawn(&profile, Path::new("/"), PtySize::clamped(80, 24)).unwrap()
    }

    #[test]
    fn terminal_descriptors_are_closed_on_exec() {
        let (mut pty, reader) = shell("test -t 0 && test -t 1 && test -t 2");
        for fd in [&pty.master, &reader] {
            assert!(fcntl_getfd(fd).unwrap().contains(FdFlags::CLOEXEC));
        }
        assert!(pty.child.wait().unwrap().success());
        assert_eq!(pty.try_exit_code(), Some(0));
        pty.kill();
        assert!(!pty.killed, "never signal a reaped process group");
    }

    #[test]
    fn closing_a_live_terminal_reaps_its_shell_without_further_polling() {
        use std::time::{Duration, Instant};

        let (pty, _reader) = shell("read line");
        let pid = Pid::from_child(&pty.child);
        drop(pty);
        let deadline = Instant::now() + Duration::from_secs(3);
        while rustix::process::test_kill_process(pid).is_ok() {
            assert!(Instant::now() < deadline, "the terminal child was never reaped");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rustix::process::test_kill_process(pid), Err(rustix::io::Errno::SRCH));
    }
}
