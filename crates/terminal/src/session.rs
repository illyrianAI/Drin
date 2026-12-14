//! Live terminal session: couples a native PTY with a thread-safe VT grid and a blocking reader thread.

use crate::{
    error::TerminalError,
    pty::{profiles::ShellProfile, PtyHandle, PtySize},
    vt::{grid::Grid, parser::Parser},
};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Maximum time `run_reader` will defer `wake()` while DECSET 2026 (Synchronized Output) is active.
const SYNC_OUTPUT_FALLBACK: Duration = Duration::from_millis(50);
/// Tiny batching window when consecutive full-buffer PTY reads arrive back-to-back.
const COALESCE_WINDOW: Duration = Duration::from_millis(2);
/// Minimum interval between consecutive wakes during sustained bursts (~60 Hz).
const FRAME_PACE: Duration = Duration::from_millis(16);
const COALESCE_MAX_BYTES: usize = 64 * 1024;

/// Shared mutable VT state guarded by a short-held mutex.
pub struct TerminalState {
    pub grid: Grid,
    pub exited: Option<i32>,
    pub eof: bool,
}

/// Callback invoked from the reader thread whenever new PTY bytes arrive (e.g. `ctx.request_repaint()`).
pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Running interactive terminal session.
pub struct TerminalSession {
    pty: Arc<Mutex<PtyHandle>>,
    state: Arc<Mutex<TerminalState>>,
    generation: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    pub profile: ShellProfile,
    pub initial_cwd: PathBuf,
}

impl TerminalSession {
    pub fn spawn(
        profile: ShellProfile,
        cwd: PathBuf,
        size: PtySize,
        scrollback_limit: usize,
        wake: WakeCallback,
    ) -> Result<Self, TerminalError> {
        let size = PtySize::clamped(size.cols, size.rows);
        let spawned = PtyHandle::spawn(&profile, &cwd, size)?;
        let pty = Arc::new(Mutex::new(spawned.handle));
        let state = Arc::new(Mutex::new(TerminalState {
            grid: Grid::new(usize::from(size.cols), usize::from(size.rows), scrollback_limit),
            exited: None,
            eof: false,
        }));
        let generation = Arc::new(AtomicU64::new(1));
        let alive = Arc::new(AtomicBool::new(true));

        let reader_state = Arc::clone(&state);
        let reader_pty = Arc::clone(&pty);
        let reader_gen = Arc::clone(&generation);
        let reader_alive = Arc::clone(&alive);
        let mut reader = spawned.reader;

        let reader_thread = thread::Builder::new()
            .name(format!("drin-pty-{}", profile.id))
            .spawn(move || {
                let mut sink = HandleSink(&reader_pty);
                run_reader(&mut *reader, &reader_state, Some(&mut sink), &reader_gen, &reader_alive, &wake);
            })
            .map_err(|e| TerminalError::PtyCreate(format!("failed to start PTY reader thread: {e}")))?;

        Ok(Self { pty, state, generation, alive, reader_thread: Some(reader_thread), profile, initial_cwd: cwd })
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Polls whether the underlying shell process has exited, returning its exit code if so.
    ///
    /// On Windows ConPTY the output pipe stays open until the pseudo-console is closed, so once
    /// the child process exits this also closes the PTY so the reader thread drains and reaches EOF.
    pub fn try_exit_code(&self) -> Option<i32> {
        if let Some(code) = self.with_state(|st| st.exited) {
            return Some(code);
        }
        let code = {
            let mut pty = self.pty.lock().unwrap_or_else(|p| p.into_inner());
            let code = pty.try_exit_code();
            #[cfg(windows)]
            if code.is_some() {
                pty.kill();
            }
            code
        };
        if let Some(code) = code {
            self.alive.store(false, Ordering::Release);
            self.with_state_mut(|st| {
                st.exited = Some(code);
            });
            self.generation.fetch_add(1, Ordering::Release);
        }
        code
    }

    pub fn with_state<R>(&self, f: impl FnOnce(&TerminalState) -> R) -> R {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        f(&guard)
    }

    pub fn with_state_mut<R>(&self, f: impl FnOnce(&mut TerminalState) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut guard)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut pty = self.pty.lock().unwrap_or_else(|p| p.into_inner());
        pty.write_all(bytes)
    }

    pub fn resize(&self, size: PtySize) -> Result<(), TerminalError> {
        let size = PtySize::clamped(size.cols, size.rows);
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.grid.cols() == usize::from(size.cols) && st.grid.rows() == usize::from(size.rows) {
                return Ok(());
            }
            st.grid.resize(usize::from(size.cols), usize::from(size.rows));
            self.generation.fetch_add(1, Ordering::Release);
        }
        let mut pty = self.pty.lock().unwrap_or_else(|p| p.into_inner());
        pty.resize(size)
    }

    pub fn clear(&self) {
        self.with_state_mut(|st| {
            st.grid.clear_all();
            self.generation.fetch_add(1, Ordering::Release);
        });
    }

    pub fn set_scrollback_limit(&self, limit: usize) {
        self.with_state_mut(|st| {
            let before = st.grid.history_origin();
            st.grid.set_scrollback_limit(limit);
            if before != st.grid.history_origin() {
                self.generation.fetch_add(1, Ordering::Release);
            }
        });
    }

    pub fn current_cwd(&self) -> PathBuf {
        self.with_state(|st| st.grid.osc_cwd.as_deref().map(PathBuf::from))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.initial_cwd.clone())
    }

    pub fn kill(&self) {
        self.alive.store(false, Ordering::Release);
        let mut pty = self.pty.lock().unwrap_or_else(|p| p.into_inner());
        pty.kill();
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.kill();
        // Detach reader thread so closing a window or pane never blocks the UI thread.
        let _ = self.reader_thread.take();
    }
}

trait PtySink {
    fn write_response(&mut self, bytes: &[u8]);
    fn try_exit_code(&mut self) -> Option<i32>;
}

struct HandleSink<'a>(&'a Mutex<PtyHandle>);

impl PtySink for HandleSink<'_> {
    fn write_response(&mut self, bytes: &[u8]) {
        let mut handle = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let _ = handle.write_all(bytes);
    }

    fn try_exit_code(&mut self) -> Option<i32> {
        let mut handle = self.0.lock().unwrap_or_else(|p| p.into_inner());
        handle.try_exit_code()
    }
}

fn run_reader(
    reader: &mut dyn Read,
    state: &Mutex<TerminalState>,
    mut pty: Option<&mut dyn PtySink>,
    generation: &AtomicU64,
    alive: &AtomicBool,
    wake: &WakeCallback,
) {
    let mut parser = Parser::new();
    let mut buf = [0u8; 8192];
    let mut sync_started: Option<Instant> = None;
    let mut coalesce_started: Option<Instant> = None;
    let mut coalesce_bytes: usize = 0;
    let mut last_wake: Option<Instant> = None;

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let (responses, sync_active) = {
                    let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
                    parser.advance(&buf[..n], &mut st.grid);
                    generation.fetch_add(1, Ordering::Release);
                    (std::mem::take(&mut st.grid.pending_responses), st.grid.modes.synchronized_output)
                };
                if !responses.is_empty() {
                    if let Some(pty) = pty.as_deref_mut() {
                        for resp in responses {
                            pty.write_response(&resp);
                        }
                    }
                }

                if sync_active {
                    let started = *sync_started.get_or_insert_with(Instant::now);
                    if started.elapsed() >= SYNC_OUTPUT_FALLBACK {
                        sync_started = Some(Instant::now());
                        coalesce_started = None;
                        coalesce_bytes = 0;
                        wake();
                    }
                    continue;
                }
                sync_started = None;

                // If the kernel pipe filled our entire read buffer, more bytes are likely already
                // queued: coalesce consecutive full chunks within a frame-paced window.
                if n == buf.len() {
                    let started = *coalesce_started.get_or_insert_with(Instant::now);
                    coalesce_bytes += n;
                    let pacing_window =
                        if last_wake.is_some_and(|t| t.elapsed() < FRAME_PACE) { FRAME_PACE } else { COALESCE_WINDOW };
                    if coalesce_bytes < COALESCE_MAX_BYTES && started.elapsed() < pacing_window {
                        continue;
                    }
                }
                coalesce_started = None;
                coalesce_bytes = 0;
                last_wake = Some(Instant::now());
                wake();
            }
            Err(_) => break,
        }
    }
    alive.store(false, Ordering::Release);
    let exit_code = pty.and_then(|pty| pty.try_exit_code());
    {
        let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
        st.eof = true;
        st.exited = st.exited.or(exit_code);
    }
    generation.fetch_add(1, Ordering::Release);
    wake();
}

/// Resolves a sensible default working directory from optional workspace / file paths.
pub fn resolve_cwd(workspace: Option<&Path>, active_file: Option<&Path>) -> PathBuf {
    let raw = if let Some(ws) = workspace.filter(|p| p.is_dir()) {
        ws.to_path_buf()
    } else if let Some(parent) = active_file.and_then(Path::parent).filter(|p| p.is_dir()) {
        parent.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    };
    strip_windows_verbatim(raw)
}

fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(stripped) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{stripped}"));
            }
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(stripped);
            }
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pty::profiles::resolve_profile;
    use std::time::{Duration, Instant};

    #[test]
    fn live_pty_roundtrip_and_clean_exit() {
        let Some(profile) = resolve_profile("auto") else {
            return;
        };
        let cwd = std::env::current_dir().unwrap();
        let woke = Arc::new(AtomicU64::new(0));
        let woke_cb = Arc::clone(&woke);
        let session = TerminalSession::spawn(
            profile,
            cwd,
            PtySize { cols: 80, rows: 24 },
            500,
            Arc::new(move || {
                woke_cb.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .expect("PTY spawn should succeed on desktop");

        session.write(b"echo DRIN_PTY_OK\r").expect("write to PTY");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = false;
        while Instant::now() < deadline {
            found = session.with_state(|st| {
                (0..st.grid.total_rows())
                    .filter_map(|r| st.grid.abs_row(r))
                    .any(|row| row.text().contains("DRIN_PTY_OK"))
            });
            if found {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        assert!(found, "PTY output should contain echoed marker");
        assert!(woke.load(Ordering::Relaxed) > 0, "reader thread should invoke wake callback");
        session.resize(PtySize { cols: 100, rows: 30 }).expect("resize should succeed");
        drop(session);
    }

    struct ChunkReader {
        chunks: Vec<(Duration, Vec<u8>)>,
        idx: usize,
    }

    impl Read for ChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some((delay, chunk)) = self.chunks.get(self.idx) else {
                return Ok(0);
            };
            if !delay.is_zero() {
                thread::sleep(*delay);
            }
            let n = chunk.len().min(buf.len());
            buf[..n].copy_from_slice(&chunk[..n]);
            self.idx += 1;
            Ok(n)
        }
    }

    #[test]
    fn decset_2026_defers_wake_until_end_or_safety_fallback() {
        let state = Mutex::new(TerminalState { grid: Grid::new(40, 4, 100), exited: None, eof: false });
        let gen = AtomicU64::new(1);
        let alive = AtomicBool::new(true);
        let wakes = Arc::new(AtomicU64::new(0));
        let w = Arc::clone(&wakes);
        let wake: WakeCallback = Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        });

        // Three reads inside ?2026h..?2026l should produce only 1 wake for the frame (+ 1 final EOF wake).
        let mut reader = ChunkReader {
            chunks: vec![
                (Duration::ZERO, b"\x1b[?2026h\x1b[?25lhello ".to_vec()),
                (Duration::ZERO, b"world".to_vec()),
                (Duration::ZERO, b"\x1b[?25h\x1b[?2026l".to_vec()),
            ],
            idx: 0,
        };
        run_reader(&mut reader, &state, None, &gen, &alive, &wake);
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "1 wake on ?2026l + 1 wake on EOF");
        let st = state.lock().unwrap();
        assert_eq!(st.grid.abs_row(0).unwrap().text(), "hello world");
        assert!(!st.grid.modes.synchronized_output);
        assert!(st.grid.modes.cursor_visible);
    }

    #[test]
    fn decset_2026_safety_fallback_wakes_after_50ms() {
        let state = Mutex::new(TerminalState { grid: Grid::new(40, 4, 100), exited: None, eof: false });
        let gen = AtomicU64::new(1);
        let alive = AtomicBool::new(true);
        let wakes = Arc::new(AtomicU64::new(0));
        let w = Arc::clone(&wakes);
        let wake: WakeCallback = Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        });

        let mut reader = ChunkReader {
            chunks: vec![
                (Duration::ZERO, b"\x1b[?2026hpart1".to_vec()),
                (Duration::from_millis(60), b"part2".to_vec()),
            ],
            idx: 0,
        };
        run_reader(&mut reader, &state, None, &gen, &alive, &wake);
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "1 fallback wake after >=50ms + 1 EOF wake");
    }

    #[test]
    fn full_buffer_burst_reads_coalesce_wakes() {
        let state = Mutex::new(TerminalState { grid: Grid::new(80, 4, 100), exited: None, eof: false });
        let gen = AtomicU64::new(1);
        let alive = AtomicBool::new(true);
        let wakes = Arc::new(AtomicU64::new(0));
        let w = Arc::clone(&wakes);
        let wake: WakeCallback = Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        });

        // Two consecutive 8192-byte full chunks + a short tail should coalesce into 1 wake (+ 1 EOF wake).
        let mut reader = ChunkReader {
            chunks: vec![
                (Duration::ZERO, vec![b'a'; 8192]),
                (Duration::ZERO, vec![b'b'; 8192]),
                (Duration::ZERO, b"tail".to_vec()),
            ],
            idx: 0,
        };
        run_reader(&mut reader, &state, None, &gen, &alive, &wake);
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "burst should coalesce to 1 wake + 1 EOF wake");
    }

    #[test]
    fn strip_windows_verbatim_normalizes_drive_and_unc_prefixes() {
        let drive = strip_windows_verbatim(PathBuf::from(r"\\?\C:\Users\dev\Drin"));
        let unc = strip_windows_verbatim(PathBuf::from(r"\\?\UNC\server\share\proj"));
        let plain = strip_windows_verbatim(PathBuf::from(r"C:\Users\dev\Drin"));
        let posix = strip_windows_verbatim(PathBuf::from("/usr/local/bin"));

        #[cfg(windows)]
        {
            assert_eq!(drive, PathBuf::from(r"C:\Users\dev\Drin"));
            assert_eq!(unc, PathBuf::from(r"\\server\share\proj"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(drive, PathBuf::from(r"\\?\C:\Users\dev\Drin"));
            assert_eq!(unc, PathBuf::from(r"\\?\UNC\server\share\proj"));
        }
        assert_eq!(plain, PathBuf::from(r"C:\Users\dev\Drin"));
        assert_eq!(posix, PathBuf::from("/usr/local/bin"));
    }

    #[test]
    fn resolve_cwd_prefers_workspace_then_active_file_parent_then_current_dir() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cargo_toml = manifest_dir.join("Cargo.toml");
        let missing = manifest_dir.join("does-not-exist-drin-terminal");

        assert_eq!(
            resolve_cwd(Some(manifest_dir), Some(&cargo_toml)),
            strip_windows_verbatim(manifest_dir.to_path_buf())
        );
        assert_eq!(resolve_cwd(Some(&missing), Some(&cargo_toml)), strip_windows_verbatim(manifest_dir.to_path_buf()));
        assert_eq!(resolve_cwd(None, Some(&cargo_toml)), strip_windows_verbatim(manifest_dir.to_path_buf()));
        let fallback = resolve_cwd(Some(&missing), Some(&missing.join("a.rs")));
        assert!(fallback.is_dir(), "fallback cwd should be an existing directory: {fallback:?}");
    }

    #[test]
    fn run_reader_forwards_dsr_csi_6n_responses_and_records_exit_code() {
        struct RecordingSink {
            written: Vec<Vec<u8>>,
            exit_code: Option<i32>,
        }
        impl PtySink for RecordingSink {
            fn write_response(&mut self, bytes: &[u8]) {
                self.written.push(bytes.to_vec());
            }
            fn try_exit_code(&mut self) -> Option<i32> {
                self.exit_code
            }
        }

        let state = Mutex::new(TerminalState { grid: Grid::new(40, 10, 100), exited: None, eof: false });
        let gen = AtomicU64::new(1);
        let alive = AtomicBool::new(true);
        let wake: WakeCallback = Arc::new(|| {});
        let mut sink = RecordingSink { written: Vec::new(), exit_code: Some(7) };
        let mut reader = ChunkReader {
            chunks: vec![
                (Duration::ZERO, b"\x1b[3;5H\x1b[6n".to_vec()),
                (Duration::ZERO, b"\x1b[1;1H\x1b[6n".to_vec()),
            ],
            idx: 0,
        };
        run_reader(&mut reader, &state, Some(&mut sink), &gen, &alive, &wake);

        assert_eq!(sink.written, vec![b"\x1b[3;5R".to_vec(), b"\x1b[1;1R".to_vec()]);
        assert!(!alive.load(Ordering::Acquire));
        let st = state.lock().unwrap();
        assert!(st.eof);
        assert_eq!(st.exited, Some(7));
        assert!(st.grid.pending_responses.is_empty());
    }
}
