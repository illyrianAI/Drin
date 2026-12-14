//! Comprehensive VT100/xterm parser, grid, input, link, and live PTY integration tests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use terminal::{
    detect_link_at, encode_ctrl_char, encode_key, encode_mouse, encode_paste, resolve_profile, vt::parser::Parser,
    AttrFlags, Color, Grid, KeyMods, MouseButton, PtySize, ShellProfile, TermKey, TerminalError, TerminalSession,
};

fn feed(grid: &mut Grid, data: &[u8]) {
    let mut parser = Parser::new();
    parser.advance(data, grid);
}

#[test]
fn vt_can_sub_and_esc_interrupt_sequences_and_utf8_cleanly() {
    let mut grid = Grid::new(30, 4, 10);
    let mut parser = Parser::new();

    // CAN (0x18) aborts mid-CSI; subsequent 'X' prints in default color, not red.
    parser.advance(b"\x1b[31\x18X", &mut grid);
    // SUB (0x1A) aborts mid-OSC; title must not update, subsequent 'Y' prints normally.
    parser.advance(b"\x1b]0;IgnoredTitle\x1aY", &mut grid);
    // ESC mid-CSI replaces the aborted CSI with the new green CSI.
    parser.advance(b"\x1b[31\x1b[32mG", &mut grid);
    // ESC mid-UTF-8 aborts the incomplete multibyte sequence cleanly and starts the next CSI.
    parser.advance(b"\xE2\x82\x1b[34mB", &mut grid);
    // CAN mid-UTF-8 discards incomplete lead bytes without leaking garbage.
    parser.advance(b"\xF0\x9F\x18Z", &mut grid);

    assert_eq!(grid.title, None);
    let row = grid.abs_row(0).unwrap();
    assert_eq!(row.text(), "XYGBZ");
    assert_eq!(row.cells[0].fg, Color::DefaultFg);
    assert_eq!(row.cells[1].fg, Color::DefaultFg);
    assert_eq!(row.cells[2].fg, Color::Ansi(2));
    assert_eq!(row.cells[3].fg, Color::Ansi(4));
    assert_eq!(row.cells[4].fg, Color::Ansi(4));
}

#[test]
fn vt_osc_st_vs_bel_oversized_osc_osc7_osc52_and_dcs_pm_apc_ignore() {
    let mut grid = Grid::new(40, 4, 10);
    let mut parser = Parser::new();

    // OSC terminated by BEL vs ST (ESC \).
    parser.advance(b"\x1b]0;BelTitle\x07", &mut grid);
    assert_eq!(grid.title.as_deref(), Some("BelTitle"));
    parser.advance(b"\x1b]2;StTitle\x1b\\", &mut grid);
    assert_eq!(grid.title.as_deref(), Some("StTitle"));

    // ESC followed by non-`\` inside OSC aborts OSC and dispatches the new escape sequence.
    parser.advance(b"\x1b]0;Aborted\x1b[31mR", &mut grid);
    assert_eq!(grid.title.as_deref(), Some("StTitle"));
    assert_eq!(grid.abs_row(0).unwrap().cells[0].ch, 'R');
    assert_eq!(grid.abs_row(0).unwrap().cells[0].fg, Color::Ansi(1));

    // Oversized OSC > 4096 bytes truncates safely without panic and resumes ground state.
    let mut huge_osc = b"\x1b]0;".to_vec();
    huge_osc.extend(std::iter::repeat_n(b'A', 10_000));
    huge_osc.push(0x07);
    huge_osc.extend_from_slice(b"OK");
    parser.advance(&huge_osc, &mut grid);
    assert!(grid.title.as_ref().unwrap().len() <= 4096);
    assert_eq!(grid.abs_row(0).unwrap().text(), "ROK");

    // OSC 7 updates cwd (POSIX & Windows /C:/...); OSC 52 clipboard sequence is safely ignored.
    parser.advance(b"\x1b]7;file://host/home/user/my%20proj\x07", &mut grid);
    assert_eq!(grid.osc_cwd.as_deref(), Some("/home/user/my proj"));
    parser.advance(b"\x1b]7;file://win/C:/Users/Test/My%20Repo\x1b\\", &mut grid);
    assert_eq!(grid.osc_cwd.as_deref(), Some("C:/Users/Test/My Repo"));
    parser.advance(b"\x1b]52;c;?\x07\x1b]52;c;SGVsbG8=\x1b\\", &mut grid);
    assert!(grid.pending_responses.is_empty(), "OSC 52 must never emit clipboard responses");

    // DCS (ESC P), PM (ESC ^), APC (ESC _) payloads including stray ESC X are ignored until ST (ESC \).
    parser.advance(b"\x1bPignored\x1bXstill\x1b\\1\x1b^pm_body\x1b\\2\x1b_apc_body\x1b\\3", &mut grid);
    assert_eq!(grid.abs_row(0).unwrap().text(), "ROK123");
}

#[test]
fn vt_csi_ignore_overflow_and_split_or_invalid_utf8_recovery() {
    let mut grid = Grid::new(20, 4, 10);
    let mut parser = Parser::new();

    // >32 parameters do not panic; huge parameter 999999 saturates and clamps to grid bounds.
    let many_params = format!("\x1b[{}mA", vec!["1"; 50].join(";"));
    parser.advance(many_params.as_bytes(), &mut grid);
    assert_eq!(grid.abs_row(0).unwrap().cells[0].ch, 'A');
    assert!(grid.abs_row(0).unwrap().cells[0].flags.contains(AttrFlags::BOLD));

    parser.advance(b"\x1b[999999;999999H", &mut grid);
    assert_eq!(grid.cursor(), (3, 19));

    // Invalid byte inside CSI enters CsiIgnore and exits cleanly on final byte (0x40..=0x7E).
    parser.advance(b"\x1b[1;1H\x1b[1\x80;2mZ", &mut grid);
    assert_eq!(grid.abs_row(0).unwrap().cells[0].ch, 'Z');

    // Feed 2-byte ('é'), 3-byte ('中'), and 4-byte ('🚀') UTF-8 one byte at a time across chunks.
    let mut utf_grid = Grid::new(20, 2, 10);
    let mut utf_parser = Parser::new();
    for &byte in "é中🚀!".as_bytes() {
        utf_parser.advance(&[byte], &mut utf_grid);
    }
    assert_eq!(utf_grid.abs_row(0).unwrap().text(), "é中🚀!");

    // Invalid UTF-8: lone continuation, truncated 3-byte sequence followed by 'A', invalid 0xFF, overlong 0xC0 0xAF.
    let mut bad_grid = Grid::new(20, 2, 10);
    let mut bad_parser = Parser::new();
    bad_parser.advance(&[0x80, 0xE2, 0x82, b'A', 0xFF, 0xC0, 0xAF, b'B'], &mut bad_grid);
    assert_eq!(bad_grid.abs_row(0).unwrap().text(), "\u{FFFD}\u{FFFD}A\u{FFFD}\u{FFFD}B");
}

#[test]
fn grid_scroll_regions_line_char_ops_and_erase_modes() {
    // DECSTBM scroll regions (1-based rows 2..=3 inside a 4-row grid) leave rows 0 and 3 untouched.
    let mut grid = Grid::new(10, 4, 10);
    feed(&mut grid, b"TOP\r\nMID1\r\nMID2\r\nBOT");
    feed(&mut grid, b"\x1b[2;3r");
    assert_eq!(grid.cursor(), (0, 0), "DECSTBM resets cursor to home");

    // Line feed at scroll_bottom (row 2) scrolls only rows 1..=2.
    feed(&mut grid, b"\x1b[3;1H\nMID3");
    assert_eq!(grid.abs_row(0).unwrap().text(), "TOP");
    assert_eq!(grid.abs_row(1).unwrap().text(), "MID2");
    assert_eq!(grid.abs_row(2).unwrap().text(), "MID3");
    assert_eq!(grid.abs_row(3).unwrap().text(), "BOT");
    assert_eq!(grid.scrollback_len(), 0, "sub-region scroll must not push to scrollback");

    // RI (ESC M) at scroll_top (row 1) scrolls region down.
    feed(&mut grid, b"\x1b[2;1H\x1bMNEW");
    assert_eq!(grid.abs_row(0).unwrap().text(), "TOP");
    assert_eq!(grid.abs_row(1).unwrap().text(), "NEW");
    assert_eq!(grid.abs_row(2).unwrap().text(), "MID2");
    assert_eq!(grid.abs_row(3).unwrap().text(), "BOT");

    // IL (CSI L) inserts blank line inside region; DL (CSI M) deletes it back.
    feed(&mut grid, b"\x1b[2;1H\x1b[1L");
    assert_eq!(grid.abs_row(1).unwrap().text(), "");
    assert_eq!(grid.abs_row(2).unwrap().text(), "NEW");
    assert_eq!(grid.abs_row(3).unwrap().text(), "BOT");
    feed(&mut grid, b"\x1b[1M");
    assert_eq!(grid.abs_row(1).unwrap().text(), "NEW");
    assert_eq!(grid.abs_row(2).unwrap().text(), "");

    // Reset region with CSI r and verify ICH (@), DCH (P), and ECH (X).
    feed(&mut grid, b"\x1b[r\x1b[1;1HABCDEF");
    feed(&mut grid, b"\x1b[1;3H\x1b[2@"); // insert 2 blanks before C -> AB  CDEF
    assert_eq!(grid.abs_row(0).unwrap().text(), "AB  CDEF");
    feed(&mut grid, b"\x1b[1;3H\x1b[2P"); // delete 2 blanks -> ABCDEF
    assert_eq!(grid.abs_row(0).unwrap().text(), "ABCDEF");
    feed(&mut grid, b"\x1b[1;2H\x1b[3X"); // erase 3 chars without shifting -> A   EF
    assert_eq!(grid.abs_row(0).unwrap().text(), "A   EF");

    // EL (CSI K) modes 0, 1, 2.
    let mut el = Grid::new(10, 3, 10);
    feed(&mut el, b"012345\r\n012345\r\n012345");
    feed(&mut el, b"\x1b[1;4H\x1b[0K"); // erase col 3..end -> "012"
    feed(&mut el, b"\x1b[2;3H\x1b[1K"); // erase 0..=2 -> "   345"
    feed(&mut el, b"\x1b[3;2H\x1b[2K"); // erase whole row -> ""
    assert_eq!(el.abs_row(0).unwrap().text(), "012");
    assert_eq!(el.abs_row(1).unwrap().text(), "   345");
    assert_eq!(el.abs_row(2).unwrap().text(), "");

    // ED (CSI J) modes 0, 1, 2, 3 (mode 3 clears scrollback too).
    let mut ed = Grid::new(10, 3, 10);
    feed(&mut ed, b"sb0\r\nrow0\r\nrow1\r\nrow2");
    assert_eq!(ed.scrollback_len(), 1);
    feed(&mut ed, b"\x1b[2;3H\x1b[0J"); // clear from (1,2) to bottom
    assert_eq!(ed.abs_row(1).unwrap().text(), "row0");
    assert_eq!(ed.abs_row(2).unwrap().text(), "ro");
    assert_eq!(ed.abs_row(3).unwrap().text(), "");
    feed(&mut ed, b"\x1b[2;2H\x1b[1J"); // clear from top through (1,1)
    assert_eq!(ed.abs_row(1).unwrap().text(), "");
    assert_eq!(ed.abs_row(2).unwrap().text(), "");
    feed(&mut ed, b"\x1b[1;1Hkeep\x1b[2J");
    assert_eq!(ed.abs_row(1).unwrap().text(), "");
    assert_eq!(ed.scrollback_len(), 1, "ED 2 preserves scrollback");
    feed(&mut ed, b"\x1b[3J");
    assert_eq!(ed.scrollback_len(), 0, "ED 3 clears scrollback");
}

#[test]
fn grid_saved_cursors_wide_partner_clearing_resize_and_scrollback_shrink() {
    // DECSC/DECRC (ESC 7 / ESC 8) saves & restores cursor + SGR; CSI s / u restores cursor.
    let mut grid = Grid::new(10, 4, 10);
    feed(&mut grid, b"\x1b[2;4H\x1b[1;33m\x1b7\x1b[4;1H\x1b[0m\x1b8A");
    assert_eq!(grid.cursor(), (1, 4));
    let cell = grid.abs_row(1).unwrap().cells[3];
    assert_eq!(cell.ch, 'A');
    assert_eq!(cell.fg, Color::Ansi(3));
    assert!(cell.flags.contains(AttrFlags::BOLD));

    feed(&mut grid, b"\x1b[3;6H\x1b[s\x1b[1;1H\x1b[u");
    assert_eq!(grid.cursor(), (2, 5));

    // Overwriting left half (WIDE) or right half (WIDE_CONT) of a wide CJK glyph clears its partner.
    let mut wide = Grid::new(10, 2, 10);
    feed(&mut wide, "中文".as_bytes()); // cols 0..1 = '中', cols 2..3 = '文'
                                        // Overwrite right half of '中' (col 1) -> col 0 becomes blank.
    feed(&mut wide, b"\x1b[1;2HX");
    let r = wide.abs_row(0).unwrap();
    assert_eq!(r.cells[0].ch, ' ');
    assert!(!r.cells[0].flags.contains(AttrFlags::WIDE));
    assert_eq!(r.cells[1].ch, 'X');
    // Overwrite left half of '文' (col 2) -> col 3 becomes blank.
    feed(&mut wide, b"\x1b[1;3HY");
    let r = wide.abs_row(0).unwrap();
    assert_eq!(r.cells[2].ch, 'Y');
    assert_eq!(r.cells[3].ch, ' ');
    assert!(!r.cells[3].flags.contains(AttrFlags::WIDE_CONT));

    // Grid::resize shrink pushes top rows to scrollback on primary when cursor is below new rows.
    let mut rs = Grid::new(10, 4, 10);
    feed(&mut rs, b"r0\r\nr1\r\nr2\r\nr3");
    assert_eq!(rs.cursor(), (3, 2));
    rs.resize(8, 2);
    assert_eq!((rs.cols(), rs.rows()), (8, 2));
    assert_eq!(rs.scrollback_len(), 2);
    assert_eq!(rs.abs_row(0).unwrap().text(), "r0");
    assert_eq!(rs.abs_row(1).unwrap().text(), "r1");
    assert_eq!(rs.abs_row(2).unwrap().text(), "r2");
    assert_eq!(rs.abs_row(3).unwrap().text(), "r3");

    // Grow & clamp boundaries.
    rs.resize(1000, 1000);
    assert_eq!((rs.cols(), rs.rows()), (500, 200));
    rs.resize(0, 0);
    assert_eq!((rs.cols(), rs.rows()), (2, 1));
    assert_eq!(rs.cursor(), (0, 1));

    // set_scrollback_limit trims oldest scrollback rows first and drops all at 0.
    let mut sb = Grid::new(10, 2, 10);
    feed(&mut sb, b"l0\r\nl1\r\nl2\r\nl3\r\nl4\r\nl5");
    assert_eq!(sb.scrollback_len(), 4);
    sb.set_scrollback_limit(2);
    assert_eq!(sb.scrollback_len(), 2);
    assert_eq!(sb.abs_row(0).unwrap().text(), "l2");
    assert_eq!(sb.abs_row(1).unwrap().text(), "l3");
    sb.set_scrollback_limit(0);
    assert_eq!(sb.scrollback_len(), 0);
}

#[test]
fn input_mouse_paste_and_link_detection_edge_cases() {
    let none = KeyMods::default();
    let shift = KeyMods { shift: true, alt: false, ctrl: false };
    let alt = KeyMods { shift: false, alt: true, ctrl: false };
    let ctrl = KeyMods { shift: false, alt: false, ctrl: true };
    let ctrl_shift = KeyMods { shift: true, alt: false, ctrl: true };

    // Modified arrows ignore app_cursor and encode CSI 1;<mod><dir>.
    assert_eq!(encode_key(TermKey::Up, shift, false), b"\x1b[1;2A");
    assert_eq!(encode_key(TermKey::Down, alt, true), b"\x1b[1;3B");
    assert_eq!(encode_key(TermKey::Right, ctrl, false), b"\x1b[1;5C");
    assert_eq!(encode_key(TermKey::Left, ctrl_shift, true), b"\x1b[1;6D");

    // F1-F12 unmodified and modified, plus out-of-range F keys.
    assert_eq!(encode_key(TermKey::F(1), none, false), b"\x1bOP");
    assert_eq!(encode_key(TermKey::F(4), none, false), b"\x1bOS");
    assert_eq!(encode_key(TermKey::F(1), ctrl, false), b"\x1b[1;5P");
    assert_eq!(encode_key(TermKey::F(5), none, false), b"\x1b[15~");
    assert_eq!(encode_key(TermKey::F(12), none, false), b"\x1b[24~");
    assert_eq!(encode_key(TermKey::F(12), shift, false), b"\x1b[24;2~");
    assert!(encode_key(TermKey::F(0), none, false).is_empty());
    assert!(encode_key(TermKey::F(13), none, false).is_empty());

    // Special key modifier variants.
    assert_eq!(encode_key(TermKey::Tab, shift, false), b"\x1b[Z");
    assert_eq!(encode_key(TermKey::Tab, none, false), b"\t");
    assert_eq!(encode_key(TermKey::Enter, alt, false), b"\x1b\r");
    assert_eq!(encode_key(TermKey::Enter, none, false), b"\r");
    assert_eq!(encode_key(TermKey::Backspace, ctrl, false), b"\x08");
    assert_eq!(encode_key(TermKey::Backspace, alt, false), b"\x1b\x7f");
    assert_eq!(encode_key(TermKey::Backspace, none, false), b"\x7f");
    assert_eq!(encode_key(TermKey::Delete, ctrl, false), b"\x1b[3;5~");
    assert_eq!(encode_ctrl_char(' '), Some(0x00));
    assert_eq!(encode_ctrl_char('a'), Some(0x01));
    assert_eq!(encode_ctrl_char('['), Some(0x1b));
    assert_eq!(encode_ctrl_char('1'), None);

    // X10 mouse rejects coords > 223 (1-based), accepts 222 (1-based 223); SGR handles large coords.
    assert!(encode_mouse(MouseButton::Left, 222, 222, true, false, none, false).is_some());
    assert_eq!(encode_mouse(MouseButton::Left, 223, 0, true, false, none, false), None);
    assert_eq!(encode_mouse(MouseButton::Left, 0, 223, true, false, none, false), None);
    assert_eq!(
        encode_mouse(MouseButton::Left, 0, 0, false, false, none, false),
        Some(vec![0x1b, b'[', b'M', 35, 33, 33])
    );
    assert_eq!(
        encode_mouse(MouseButton::WheelUp, 300, 400, true, false, ctrl, true),
        Some(b"\x1b[<80;301;401M".to_vec())
    );

    // Unbracketed vs bracketed paste: CRLF/LF normalized to CR, embedded paste-end stripped.
    assert_eq!(encode_paste("a\r\nb\nc\x1b[201~d", false), b"a\rb\rcd");
    assert_eq!(encode_paste("a\r\nb\x1b[201~c", true), b"\x1b[200~a\rbc\x1b[201~");

    // Link detection rejects all URL schemes, directories, and nonexistent/traversal paths.
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for rejected in [
        "ftp://files.example/src/lib.rs:1",
        "mailto:dev@example.com",
        "file:///etc/hosts:1",
        "https://example.com/src/lib.rs:1",
        "HTTP://EXAMPLE.COM/src/lib.rs:1",
        "src/definitely_missing_file.rs:10:2",
        "../../../definitely_missing_drin_traversal.rs:1",
        "../..",
        "src",
    ] {
        assert!(detect_link_at(rejected, 2, &[manifest_dir]).is_none(), "must reject `{rejected}`");
    }
    let valid = detect_link_at("src/lib.rs:5:1", 2, &[manifest_dir]).expect("valid local file must resolve");
    assert_eq!((valid.line, valid.column), (Some(5), Some(1)));
}

fn noop_wake() -> terminal::WakeCallback {
    Arc::new(|| {})
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    pred()
}

#[test]
fn live_pty_clean_exit_code_kill_idempotency_spawn_errors_and_dsr() {
    let cwd = std::env::current_dir().unwrap();

    // 1. Clean exit with explicit exit code (42).
    #[cfg(windows)]
    let exit_profile = ShellProfile {
        id: "cmd-exit".into(),
        label: "cmd".into(),
        program: PathBuf::from(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into())),
        args: vec!["/C".into(), "exit".into(), "42".into()],
    };
    #[cfg(unix)]
    let exit_profile = ShellProfile {
        id: "sh-exit".into(),
        label: "sh".into(),
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), "exit 42".into()],
    };

    let wakes = Arc::new(AtomicU64::new(0));
    let w = Arc::clone(&wakes);
    let session = TerminalSession::spawn(
        exit_profile,
        cwd.clone(),
        PtySize { cols: 80, rows: 24 },
        100,
        Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .expect("short-lived exit shell should spawn");

    let exited = wait_until(Duration::from_secs(5), || {
        session.try_exit_code().is_some() && !session.is_alive() && session.with_state(|st| st.eof)
    });
    assert!(exited, "session should observe clean exit and reach EOF after shell exits");
    let code = session.with_state(|st| st.exited);
    assert_eq!(code, Some(42), "clean shell exit code should be captured");
    assert_eq!(session.try_exit_code(), Some(42), "try_exit_code should remain stable after exit");
    assert!(wakes.load(Ordering::Relaxed) >= 1, "EOF should trigger wake");
    drop(session);

    // 2. Explicit kill() idempotency on an interactive shell.
    if let Some(profile) = resolve_profile("auto") {
        let session = TerminalSession::spawn(profile, cwd.clone(), PtySize { cols: 80, rows: 24 }, 100, noop_wake())
            .expect("default shell should spawn");
        session.kill();
        session.kill(); // second call must be an idempotent no-op
        assert!(!session.is_alive());
        assert!(
            wait_until(Duration::from_secs(5), || session.with_state(|st| st.eof)),
            "reader thread should observe EOF after kill()"
        );
        drop(session);
    }

    // 3. Spawn failure on missing program and nonexistent cwd cleanly returns Err(Spawn).
    let missing_prog = ShellProfile {
        id: "missing".into(),
        label: "missing".into(),
        program: PathBuf::from("drin_definitely_nonexistent_shell_binary_99999"),
        args: Vec::new(),
    };
    let err = TerminalSession::spawn(missing_prog, cwd.clone(), PtySize { cols: 80, rows: 24 }, 100, noop_wake())
        .err()
        .expect("missing program must fail to spawn");
    assert!(matches!(err, TerminalError::Spawn { .. }), "expected Spawn error, got {err:?}");

    if let Some(profile) = resolve_profile("auto") {
        let bad_cwd = cwd.join("drin_definitely_nonexistent_cwd_99999");
        let err = TerminalSession::spawn(profile, bad_cwd, PtySize { cols: 80, rows: 24 }, 100, noop_wake())
            .err()
            .expect("nonexistent cwd must fail to spawn");
        assert!(matches!(err, TerminalError::Spawn { .. }), "expected Spawn error for bad cwd, got {err:?}");
    }

    // 4. CSI 6 n DSR response queuing in Grid (and reader forwarding on live PTY).
    let mut dsr_grid = Grid::new(40, 10, 10);
    feed(&mut dsr_grid, b"\x1b[4;7H\x1b[6n");
    assert_eq!(dsr_grid.pending_responses, vec![b"\x1b[4;7R".to_vec()]);

    #[cfg(unix)]
    {
        // On Unix PTYs, child stdout goes directly to run_reader which writes CSI row;colR back to the PTY.
        let dsr_profile = ShellProfile {
            id: "sh-dsr".into(),
            label: "sh".into(),
            program: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".into(),
                "stty raw -echo; printf '\\033[2;5H\\033[6n'; dd bs=1 count=6 2>/dev/null | od -An -tx1; stty sane"
                    .into(),
            ],
        };
        let session = TerminalSession::spawn(dsr_profile, cwd, PtySize { cols: 80, rows: 24 }, 100, noop_wake())
            .expect("Unix DSR probe should spawn");
        let got_reply = wait_until(Duration::from_secs(5), || {
            session.with_state(|st| {
                (0..st.grid.total_rows())
                    .filter_map(|r| st.grid.abs_row(r))
                    .any(|row| row.text().contains("1b 5b 32 3b 35 52") || row.text().contains("52"))
            })
        });
        assert!(got_reply, "PTY reader should forward CSI 6 n cursor position report");
        drop(session);
    }
}
