//! Pure-Rust VT100/xterm terminal emulator.

pub mod cell;
pub mod grid;
pub mod input;
pub mod links;
pub mod parser;
pub mod search;

#[cfg(test)]
mod tests {
    use super::{
        cell::{char_display_width, AttrFlags, Color},
        grid::{CursorStyle, Grid, MouseMode},
        input::{encode_ctrl_char, encode_key, encode_mouse, encode_paste, KeyMods, MouseButton, TermKey},
        links::{detect_link_at, split_path_and_location},
        parser::Parser,
        search::find_matches,
    };
    use std::path::Path;

    fn feed(grid: &mut Grid, data: &[u8]) {
        let mut parser = Parser::new();
        parser.advance(data, grid);
    }

    #[test]
    fn sgr_colors_attributes_and_truecolor_parse_correctly() {
        let mut grid = Grid::new(20, 4, 100);
        feed(&mut grid, b"\x1b[1;31mRed\x1b[38;2;10;20;30mRGB\x1b[0mPlain");
        let row = grid.abs_row(0).unwrap();
        assert_eq!(row.cells[0].ch, 'R');
        assert_eq!(row.cells[0].fg, Color::Ansi(1));
        assert!(row.cells[0].flags.contains(AttrFlags::BOLD));
        assert_eq!(row.cells[3].fg, Color::Rgb(10, 20, 30));
        assert_eq!(row.cells[6].fg, Color::DefaultFg);
        assert_eq!(row.cells[6].flags, AttrFlags::EMPTY);
    }

    #[test]
    fn alt_screen_preserves_primary_screen_and_cursor() {
        let mut grid = Grid::new(20, 4, 100);
        feed(&mut grid, b"primary\r\nline2");
        let before = grid.cursor();
        feed(&mut grid, b"\x1b[?1049hALT SCREEN");
        assert!(grid.modes.alt_screen);
        assert_eq!(grid.abs_row(0).unwrap().text(), "ALT SCREEN");
        feed(&mut grid, b"\x1b[?1049l");
        assert!(!grid.modes.alt_screen);
        assert_eq!(grid.cursor(), before);
        assert_eq!(grid.abs_row(0).unwrap().text(), "primary");
        assert_eq!(grid.abs_row(1).unwrap().text(), "line2");
    }

    #[test]
    fn scrollback_ring_respects_cap_and_search_finds_matches() {
        let mut grid = Grid::new(20, 2, 3);
        feed(&mut grid, b"l0\r\nl1\r\nl2\r\nl3\r\nl4\r\nl5");
        assert_eq!(grid.scrollback_len(), 3);
        assert_eq!(grid.history_origin(), 1);
        assert_eq!(grid.total_rows(), 5);
        let hits = find_matches(&grid, "L3", false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].col_start, 0);
        assert_eq!(hits[0].col_end, 2);
        assert!(find_matches(&grid, "L3", true).is_empty());
    }

    #[test]
    fn osc_title_and_mouse_modes_work() {
        let mut grid = Grid::new(20, 4, 100);
        feed(&mut grid, b"\x1b]0;Drin Shell\x07\x1b[?1002;1006;2004h");
        assert_eq!(grid.title.as_deref(), Some("Drin Shell"));
        assert_eq!(grid.modes.mouse_mode, MouseMode::Drag);
        assert!(grid.modes.mouse_sgr);
        assert!(grid.modes.bracketed_paste);
    }

    #[test]
    fn input_and_mouse_encoding_match_xterm() {
        assert_eq!(encode_key(TermKey::Up, KeyMods::default(), false), b"\x1b[A");
        assert_eq!(encode_key(TermKey::Up, KeyMods::default(), true), b"\x1bOA");
        assert_eq!(encode_ctrl_char('c'), Some(3));
        assert_eq!(encode_paste("hi\x1b[201~there", true), b"\x1b[200~hithere\x1b[201~");
        assert_eq!(
            encode_mouse(MouseButton::Left, 4, 2, true, false, KeyMods::default(), true),
            Some(b"\x1b[<0;5;3M".to_vec())
        );
    }

    #[test]
    fn link_detection_parses_local_files_and_rejects_urls() {
        assert_eq!(split_path_and_location("src/main.rs:42:7"), ("src/main.rs", Some(42), Some(7)));
        assert_eq!(split_path_and_location(r"C:\code\app.rs:12"), (r"C:\code\app.rs", Some(12), None));
        assert_eq!(split_path_and_location("src/lib.rs(9,3)"), ("src/lib.rs", Some(9), Some(3)));

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let line = "error at src/lib.rs:10:2 and https://example.com/a.rs:1";
        let link = detect_link_at(line, 12, &[manifest_dir]).expect("existing Cargo crate file should resolve");
        assert_eq!(link.line, Some(10));
        assert_eq!(link.column, Some(2));
        assert!(detect_link_at(line, 35, &[manifest_dir]).is_none(), "URLs must never be detected as clickable links");

        // MSVC / PowerShell `path(line,col)` links must preserve their balanced trailing `)`.
        let msvc_line = "warning in src/lib.rs(9,3): unused item";
        let msvc_link = detect_link_at(msvc_line, 15, &[manifest_dir]).expect("MSVC path(line,col) should resolve");
        assert_eq!(msvc_link.line, Some(9));
        assert_eq!(msvc_link.column, Some(3));
        assert_eq!(msvc_link.col_start, 11);
        assert_eq!(msvc_link.col_end, 26);

        let wrapped_msvc = "(src/lib.rs(12,4))";
        let wrapped_link =
            detect_link_at(wrapped_msvc, 5, &[manifest_dir]).expect("parenthesized MSVC link should resolve");
        assert_eq!(wrapped_link.line, Some(12));
        assert_eq!(wrapped_link.column, Some(4));
    }

    #[test]
    fn wide_chars_and_combining_marks_track_cursor_and_wrap_cleanly() {
        assert_eq!(char_display_width('A'), 1);
        assert_eq!(char_display_width('中'), 2);
        assert_eq!(char_display_width('🚀'), 2);
        assert_eq!(char_display_width('\u{0301}'), 0);

        let mut grid = Grid::new(5, 3, 10);
        // "a" (col 0) + combining acute (no advance) + "中" (cols 1..2) + "b" (col 3) + "文" (cannot fit at col 4 -> wraps to row 1 cols 0..1)
        feed(&mut grid, "a\u{0301}中b文".as_bytes());
        assert_eq!(grid.cursor(), (1, 2));
        let r0 = grid.abs_row(0).unwrap();
        assert_eq!(r0.cells[0].ch, 'a');
        assert_eq!(r0.cells[1].ch, '中');
        assert!(r0.cells[1].flags.contains(AttrFlags::WIDE));
        assert!(r0.cells[2].flags.contains(AttrFlags::WIDE_CONT));
        assert_eq!(r0.cells[3].ch, 'b');
        assert_eq!(r0.cells[4].ch, ' ');
        assert!(r0.wrapped);
        assert_eq!(r0.text(), "a中b");

        let r1 = grid.abs_row(1).unwrap();
        assert_eq!(r1.cells[0].ch, '文');
        assert!(r1.cells[0].flags.contains(AttrFlags::WIDE));
        assert!(r1.cells[1].flags.contains(AttrFlags::WIDE_CONT));
        assert_eq!(r1.text(), "文");
    }

    #[test]
    fn decscusr_sets_and_resets_cursor_style_override() {
        let mut grid = Grid::new(20, 4, 10);
        assert_eq!(grid.cursor_style_override, None);

        feed(&mut grid, b"\x1b[5 q");
        assert_eq!(grid.cursor_style_override, Some(CursorStyle::Bar));
        feed(&mut grid, b"\x1b[3 q");
        assert_eq!(grid.cursor_style_override, Some(CursorStyle::Underline));
        feed(&mut grid, b"\x1b[2 q");
        assert_eq!(grid.cursor_style_override, Some(CursorStyle::Block));
        feed(&mut grid, b"\x1b[0 q");
        assert_eq!(grid.cursor_style_override, None);

        feed(&mut grid, b"\x1b[6 q");
        assert_eq!(grid.cursor_style_override, Some(CursorStyle::Bar));
        // RIS full reset clears cursor_style_override.
        feed(&mut grid, b"\x1bc");
        assert_eq!(grid.cursor_style_override, None);
    }

    #[test]
    fn decset_2026_toggles_synchronized_output() {
        let mut grid = Grid::new(20, 4, 10);
        assert!(!grid.modes.synchronized_output);
        feed(&mut grid, b"\x1b[?2026h");
        assert!(grid.modes.synchronized_output);
        feed(&mut grid, b"\x1b[?2026l");
        assert!(!grid.modes.synchronized_output);
    }

    #[test]
    fn colon_sgr_truecolor_and_subparams_parse_correctly() {
        let mut grid = Grid::new(30, 4, 10);
        // ITU T.416 `38:2::R:G:B`, `48:2:0:R:G:B`, `38:2:R:G:B`, `38:5:IDX`, and curly underline `4:3`.
        feed(&mut grid, b"\x1b[38:2::10:20:30;48:2:0:40:50:60;4:3mA\x1b[0;38:2:70:80:90;38:5:200mB");
        let row = grid.abs_row(0).unwrap();
        assert_eq!(row.cells[0].ch, 'A');
        assert_eq!(row.cells[0].fg, Color::Rgb(10, 20, 30));
        assert_eq!(row.cells[0].bg, Color::Rgb(40, 50, 60));
        assert!(row.cells[0].flags.contains(AttrFlags::UNDERLINE));
        assert!(!row.cells[0].flags.contains(AttrFlags::ITALIC), "4:3 subparam must not leak as SGR 3 (italic)");

        assert_eq!(row.cells[1].ch, 'B');
        assert_eq!(row.cells[1].fg, Color::Indexed(200));
    }

    #[test]
    fn scrollback_trims_trailing_blank_cells_safely() {
        let mut grid = Grid::new(100, 2, 10);
        feed(&mut grid, b"hi\r\n\r\nnow");
        assert_eq!(grid.scrollback_len(), 1);
        let sb0 = grid.abs_row(0).unwrap();
        assert_eq!(sb0.cells.len(), 2, "trailing default-blank cells should be trimmed in scrollback");
        assert_eq!(sb0.text(), "hi");
        assert_eq!(grid.extract_text((0, 0), (2, 10)), "hi\n\nnow");
    }
}
