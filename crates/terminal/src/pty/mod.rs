//! Cross-platform native PTY abstraction.

pub mod profiles;
#[cfg(unix)]
mod unix_ffi;
#[cfg(windows)]
mod windows_ffi;

use crate::error::TerminalError;
use profiles::ShellProfile;
use std::{io::Read, path::Path};

/// Terminal dimensions in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

impl PtySize {
    pub fn clamped(cols: u16, rows: u16) -> Self {
        Self { cols: cols.clamp(2, 500), rows: rows.clamp(1, 200) }
    }
}

/// Spawned PTY process + separate reader half for the blocking background reader thread.
pub struct PtySpawn {
    pub handle: PtyHandle,
    pub reader: Box<dyn Read + Send>,
}

/// Control half of a running PTY (write input, resize, poll exit, terminate).
pub struct PtyHandle {
    #[cfg(windows)]
    inner: windows_ffi::WindowsPty,
    #[cfg(unix)]
    inner: unix_ffi::UnixPty,
}

impl PtyHandle {
    pub fn spawn(profile: &ShellProfile, cwd: &Path, size: PtySize) -> Result<PtySpawn, TerminalError> {
        let size = PtySize::clamped(size.cols, size.rows);
        #[cfg(windows)]
        {
            let (inner, reader) = windows_ffi::WindowsPty::spawn(profile, cwd, size)?;
            Ok(PtySpawn { handle: Self { inner }, reader: Box::new(reader) })
        }
        #[cfg(unix)]
        {
            let (inner, reader) = unix_ffi::UnixPty::spawn(profile, cwd, size)?;
            Ok(PtySpawn { handle: Self { inner }, reader: Box::new(reader) })
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (profile, cwd, size);
            Err(TerminalError::UnsupportedPlatform)
        }
    }

    pub fn write_all(&mut self, bytes: &[u8]) -> Result<(), TerminalError> {
        #[cfg(any(windows, unix))]
        {
            self.inner.write_all(bytes)
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = bytes;
            Err(TerminalError::UnsupportedPlatform)
        }
    }

    pub fn resize(&mut self, size: PtySize) -> Result<(), TerminalError> {
        let size = PtySize::clamped(size.cols, size.rows);
        #[cfg(any(windows, unix))]
        {
            self.inner.resize(size)
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = size;
            Err(TerminalError::UnsupportedPlatform)
        }
    }

    pub fn try_exit_code(&mut self) -> Option<i32> {
        #[cfg(any(windows, unix))]
        {
            self.inner.try_exit_code()
        }
        #[cfg(not(any(windows, unix)))]
        {
            None
        }
    }

    pub fn kill(&mut self) {
        #[cfg(any(windows, unix))]
        {
            self.inner.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_size_clamped_enforces_lower_and_upper_bounds() {
        assert_eq!(PtySize::clamped(0, 0), PtySize { cols: 2, rows: 1 });
        assert_eq!(PtySize::clamped(1, 0), PtySize { cols: 2, rows: 1 });
        assert_eq!(PtySize::clamped(1, 1), PtySize { cols: 2, rows: 1 });
        assert_eq!(PtySize::clamped(2, 1), PtySize { cols: 2, rows: 1 });
        assert_eq!(PtySize::clamped(80, 24), PtySize { cols: 80, rows: 24 });
        assert_eq!(PtySize::clamped(500, 200), PtySize { cols: 500, rows: 200 });
        assert_eq!(PtySize::clamped(501, 201), PtySize { cols: 500, rows: 200 });
        assert_eq!(PtySize::clamped(u16::MAX, u16::MAX), PtySize { cols: 500, rows: 200 });
    }
}
