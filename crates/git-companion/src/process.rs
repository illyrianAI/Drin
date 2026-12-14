//! The only process launcher used by the first-party Git provider.

#[cfg(unix)]
use rustix::process::{kill_process, waitid, Pid, Signal, WaitId, WaitIdOptions};
#[cfg(unix)]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Condvar, Mutex,
};
use std::{
    ffi::OsString,
    io::{ErrorKind, Read, Write},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::Duration,
};

pub(super) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
}

#[cfg(target_os = "linux")]
pub(super) fn run(
    program: &Path,
    args: &[OsString],
    input: &[u8],
    limit: usize,
    timeout: Duration,
) -> Result<Output, String> {
    run_with_env(program, args, &[], Path::new("/"), input, limit, timeout)
}

pub(super) fn run_with_env(
    program: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
    current_dir: &Path,
    input: &[u8],
    limit: usize,
    timeout: Duration,
) -> Result<Output, String> {
    let mut child = launch(program, args, env, current_dir)?;
    #[cfg(unix)]
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not open the Git companion pipes".into());
    };
    #[cfg(windows)]
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not open the Git companion pipes".into());
    };
    #[cfg(unix)]
    let result = with_watchdog(&mut child, timeout, |pid| {
        thread::scope(|scope| {
            let writer = if input.is_empty() {
                drop(stdin);
                None
            } else {
                Some(
                    thread::Builder::new()
                        .spawn_scoped(scope, move || stdin.write_all(input))
                        .map_err(|e| format!("Could not send Git request: {e}"))?,
                )
            };
            let reader = thread::Builder::new()
                .spawn_scoped(scope, move || read_bounded(stdout, limit))
                .map_err(|e| format!("Could not read Git response: {e}"))?;
            wait_unreaped(pid)?;
            let stdout = reader.join().map_err(|_| "Git response reader stopped")?.map_err(|e| e.to_string())?;
            if let Some(writer) = writer {
                let _ = writer.join();
            }
            if stdout.len() > limit {
                return Err("Git output exceeds the review limit".into());
            }
            Ok(stdout)
        })
    });
    #[cfg(windows)]
    let result = run_windows(&mut child, stdin, stdout, input, limit, timeout);
    match result {
        Ok((status, stdout)) => Ok(Output { status, stdout }),
        Err(error) => Err(error),
    }
}

fn read_bounded(stdout: impl Read, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stdout.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn launch(
    program: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
    current_dir: &Path,
) -> Result<Child, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k.as_os_str(), v.as_os_str())))
        .current_dir(current_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|e| format!("Could not start {}: {e}", program.display()))
}

#[cfg(unix)]
fn wait_unreaped(pid: Pid) -> Result<(), String> {
    loop {
        match waitid(WaitId::Pid(pid), WaitIdOptions::EXITED | WaitIdOptions::NOWAIT) {
            Ok(_) => return Ok(()),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(unix)]
fn with_watchdog<T>(
    child: &mut Child,
    timeout: Duration,
    work: impl FnOnce(Pid) -> Result<T, String>,
) -> Result<(ExitStatus, T), String> {
    let raw_pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let Some(pid) = raw_pid else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Invalid Git companion process id".into());
    };
    let state = (Mutex::new(false), Condvar::new());
    let timed_out = AtomicBool::new(false);
    let outcome = thread::scope(|scope| {
        let watchdog = thread::Builder::new()
            .spawn_scoped(scope, || {
                let (lock, cvar) = &state;
                let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                let (done, _) =
                    cvar.wait_timeout_while(guard, timeout, |done| !*done).unwrap_or_else(|p| p.into_inner());
                if !*done {
                    timed_out.store(true, Ordering::Release);
                    let _ = kill_process(pid, Signal::KILL);
                }
            })
            .map_err(|e| format!("Could not start Git watchdog: {e}"));
        let res = match watchdog {
            Ok(watchdog) => {
                let res = work(pid);
                if res.is_err() {
                    let _ = kill_process(pid, Signal::KILL);
                }
                {
                    let (lock, cvar) = &state;
                    let mut done = lock.lock().unwrap_or_else(|p| p.into_inner());
                    *done = true;
                    cvar.notify_all();
                }
                let _ = watchdog.join();
                res
            }
            Err(e) => {
                let _ = kill_process(pid, Signal::KILL);
                Err(e)
            }
        };
        res
    });
    let status = child.wait().map_err(|e| e.to_string());
    if timed_out.load(Ordering::Acquire) {
        return Err("Git review timed out".into());
    }
    let value = outcome?;
    Ok((status?, value))
}

#[cfg(windows)]
fn run_windows(
    child: &mut Child,
    mut stdin: std::process::ChildStdin,
    stdout: std::process::ChildStdout,
    input: &[u8],
    limit: usize,
    timeout: Duration,
) -> Result<(ExitStatus, Vec<u8>), String> {
    use std::{sync::mpsc, time::Instant};
    let deadline = Instant::now() + timeout;
    let (tx, rx) = mpsc::sync_channel(1);
    let outcome = thread::scope(|scope| {
        let writer = if input.is_empty() {
            drop(stdin);
            None
        } else {
            Some(
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let _ = stdin.write_all(input);
                        drop(stdin);
                    })
                    .map_err(|e| format!("Could not send Git request: {e}"))?,
            )
        };
        let reader = thread::Builder::new()
            .spawn_scoped(scope, move || {
                let _ = tx.send(read_bounded(stdout, limit));
            })
            .map_err(|e| format!("Could not read Git response: {e}"))?;
        let bytes = match rx.recv_timeout(timeout) {
            Ok(Ok(bytes)) => {
                if bytes.len() > limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err("Git output exceeds the review limit".into())
                } else {
                    Ok(bytes)
                }
            }
            Ok(Err(error)) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error.to_string())
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Err("Git review timed out".into())
            }
        };
        let _ = reader.join();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        bytes
    })?;
    let status = wait_until(child, deadline)?;
    Ok((status, outcome))
}

#[cfg(windows)]
fn wait_until(child: &mut Child, deadline: std::time::Instant) -> Result<ExitStatus, String> {
    // Once stdout reaches EOF, fast git commands normally exit within a few hundred microseconds;
    // yield briefly before falling back to sleeping so we avoid Windows' 15.6 ms timer quantum.
    let mut spins = 0u8;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Git review timed out".into());
                }
                if spins < 16 {
                    spins += 1;
                    thread::yield_now();
                } else {
                    thread::sleep((deadline - now).min(Duration::from_millis(1)));
                }
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Validate the reflog while Git is holding its prepared ref lock.
#[cfg(target_os = "linux")]
pub(super) fn ref_transaction(
    program: &Path,
    args: &[OsString],
    prepare: &str,
    timeout: Duration,
    verify: impl FnOnce() -> Result<(), String> + Send,
) -> Result<(), String> {
    ref_transaction_with_env(program, args, &[], Path::new("/"), prepare, timeout, verify)
}

pub(super) fn ref_transaction_with_env(
    program: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
    current_dir: &Path,
    prepare: &str,
    timeout: Duration,
    verify: impl FnOnce() -> Result<(), String> + Send,
) -> Result<(), String> {
    let mut child = launch(program, args, env, current_dir)?;
    let result = (|| -> Result<ExitStatus, String> {
        let mut stdin = child.stdin.take().ok_or("Could not open the Git transaction input")?;
        let mut stdout = child.stdout.take().ok_or("Could not open the Git transaction output")?;
        #[cfg(unix)]
        let (status, ()) = with_watchdog(&mut child, timeout, |pid| {
            drive_transaction(&mut stdin, &mut stdout, prepare, verify)?;
            drop(stdin);
            drop(stdout);
            wait_unreaped(pid)
        })?;
        #[cfg(windows)]
        let status = {
            use std::{sync::mpsc, time::Instant};
            let deadline = Instant::now() + timeout;
            let (tx, rx) = mpsc::sync_channel(1);
            let outcome = thread::scope(|scope| {
                let worker = thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let res = drive_transaction(&mut stdin, &mut stdout, prepare, verify);
                        drop(stdin);
                        drop(stdout);
                        let _ = tx.send(res);
                    })
                    .map_err(|e| format!("Could not start Git transaction worker: {e}"))?;
                let res = match rx.recv_timeout(timeout) {
                    Ok(res) => {
                        if res.is_err() {
                            let _ = child.kill();
                        }
                        res
                    }
                    Err(_) => {
                        let _ = child.kill();
                        Err("Git review timed out".into())
                    }
                };
                let _ = worker.join();
                res
            });
            outcome?;
            wait_until(&mut child, deadline)?
        };
        Ok(status)
    })();
    match result {
        Ok(status) => status.success().then_some(()).ok_or_else(|| "Git could not finish the ref transaction".into()),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

fn drive_transaction(
    stdin: &mut impl Write,
    stdout: &mut impl Read,
    prepare: &str,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    stdin.write_all(prepare.as_bytes()).map_err(|error| error.to_string())?;
    expect_ack(&mut *stdout, b"start: ok\nprepare: ok\n")?;
    if let Err(error) = verify() {
        if stdin.write_all(b"abort\n").is_ok() {
            let _ = expect_ack(&mut *stdout, b"abort: ok\n");
        }
        return Err(error);
    }
    stdin.write_all(b"commit\n").map_err(|error| error.to_string())?;
    expect_ack(&mut *stdout, b"commit: ok\n")
}

fn expect_ack(mut stdout: impl Read, mut expected: &[u8]) -> Result<(), String> {
    let invalid = || "Git could not acquire or commit the ref transaction. Refresh and retry.".to_owned();
    let mut buffer = [0; 32];
    while !expected.is_empty() {
        let size = expected.len().min(buffer.len());
        match stdout.read(&mut buffer[..size]) {
            Ok(0) => return Err(invalid()),
            Ok(count) if expected.starts_with(&buffer[..count]) => expected = &expected[count..],
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

pub(super) fn default_working_dir() -> &'static Path {
    #[cfg(unix)]
    {
        Path::new("/")
    }
    #[cfg(windows)]
    {
        Path::new(r"\")
    }
}

pub(super) fn companion_env() -> Vec<(OsString, OsString)> {
    #[cfg(windows)]
    {
        let mut env = Vec::new();
        for key in ["PATH", "SYSTEMROOT", "TEMP", "TMP"] {
            if let Some(val) = std::env::var_os(key) {
                env.push((OsString::from(key), val));
            }
        }
        env
    }
    #[cfg(not(windows))]
    {
        let mut env = Vec::new();
        for key in ["PATH", "TMPDIR"] {
            if let Some(val) = std::env::var_os(key) {
                env.push((OsString::from(key), val));
            }
        }
        env
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[cfg(unix)]
    #[test]
    fn ref_transaction_kills_child_immediately_on_early_error() {
        let start = Instant::now();
        let err = ref_transaction_with_env(
            Path::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from("printf 'bad\\n'; sleep 5")],
            &[],
            Path::new("/"),
            "start\n",
            Duration::from_secs(5),
            || Ok(()),
        )
        .unwrap_err();
        assert!(err.contains("ref transaction"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(2), "child was not killed immediately");
    }

    #[cfg(unix)]
    #[test]
    fn run_times_out_and_kills_child_without_polling() {
        let start = Instant::now();
        let err = run_with_env(
            Path::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from("exec sleep 5")],
            &[],
            Path::new("/"),
            b"",
            1024,
            Duration::from_millis(80),
        )
        .err()
        .unwrap();
        assert_eq!(err, "Git review timed out");
        assert!(start.elapsed() < Duration::from_secs(2), "timed out child was not reaped promptly");
    }

    #[cfg(unix)]
    #[test]
    fn run_fast_command_completes_quickly() {
        let out = run_with_env(
            Path::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from("printf ok")],
            &[],
            Path::new("/"),
            b"",
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"ok");
    }

    #[cfg(unix)]
    #[test]
    fn run_rejects_stdout_exceeding_limit_on_unix() {
        let err = run_with_env(
            Path::new("/bin/sh"),
            &[OsString::from("-c"), OsString::from("printf '0123456789abcdef0123456789abcdef'")],
            &[],
            Path::new("/"),
            b"",
            16,
            Duration::from_secs(5),
        )
        .err()
        .unwrap();
        assert_eq!(err, "Git output exceeds the review limit");
    }

    #[cfg(windows)]
    #[test]
    fn run_fast_command_and_timeout_on_windows() {
        let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
        let env = companion_env();
        let out = run_with_env(
            cmd,
            &[OsString::from("/C"), OsString::from("echo ok")],
            &env,
            default_working_dir(),
            b"",
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).trim() == "ok");

        let ping = Path::new(r"C:\Windows\System32\PING.EXE");
        let start = Instant::now();
        let err = run_with_env(
            ping,
            &[OsString::from("-n"), OsString::from("6"), OsString::from("127.0.0.1")],
            &env,
            default_working_dir(),
            b"",
            1024,
            Duration::from_millis(120),
        )
        .err()
        .unwrap();
        assert_eq!(err, "Git review timed out");
        assert!(start.elapsed() < Duration::from_secs(2), "timed out child was not killed promptly");
    }

    #[cfg(windows)]
    #[test]
    fn run_rejects_stdout_exceeding_limit_on_windows() {
        let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
        let env = companion_env();
        let err = run_with_env(
            cmd,
            &[OsString::from("/C"), OsString::from("echo 0123456789abcdef0123456789abcdef")],
            &env,
            default_working_dir(),
            b"",
            16,
            Duration::from_secs(5),
        )
        .err()
        .unwrap();
        assert_eq!(err, "Git output exceeds the review limit");
    }
}
