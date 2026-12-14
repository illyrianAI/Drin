//! GUI-free cross-platform native PTY and VT100/xterm terminal emulator for Drin.

pub mod error;
pub mod pty;
pub mod session;
pub mod vt;

pub use error::TerminalError;
pub use pty::{
    profiles::{discover_profiles, resolve_profile, ShellProfile},
    PtySize,
};
pub use session::{resolve_cwd, TerminalSession, TerminalState, WakeCallback};
pub use vt::{
    cell::{AttrFlags, Cell, Color, Row},
    grid::{CursorStyle, Grid, MouseMode, TerminalModes, DEFAULT_SCROLLBACK, MAX_SCROLLBACK},
    input::{encode_ctrl_char, encode_key, encode_mouse, encode_paste, KeyMods, MouseButton, TermKey},
    links::{detect_link_at, DetectedLink},
    search::{find_matches, SearchMatch},
};
