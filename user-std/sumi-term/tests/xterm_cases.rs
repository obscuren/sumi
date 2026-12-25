//! vttest-style cases: a byte string fed to an 80×24 terminal, then cells, cursor and modes
//! checked (spec §10.3, §21).

use sumi_style::{ANSI, Rgb};
use sumi_term::screen::{CellRange, CursorShape, Flags, MouseReport, Terminal};

fn term() -> Terminal {
    let mut t = Terminal::new(80, 24, 10_000);
    t.damage(); // The first call reports the whole screen; start clean.
    t
}

fn fed(bytes: &str) -> Terminal {
    let mut t = term();
    t.feed(bytes.as_bytes());
    t
}

fn row(t: &Terminal, row: usize) -> String {
    (0..t.cols())
        .map(|c| t.cell(row, c).c)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn cursor(t: &Terminal) -> (usize, usize) {
    let (r, c, _) = t.cursor().expect("cursor visible");
    (r, c)
}

#[test]
fn sgr_31_makes_red_cells() {
    let t = fed("\x1b[31mhi\x1b[0m!");
    assert_eq!(t.cell(0, 0).fg, ANSI[1]);
    assert_eq!(t.cell(0, 1).fg, ANSI[1]);
    assert_eq!(t.cell(0, 2).fg, sumi_style::TERM_FG, "SGR 0 resets");
    assert_eq!(t.cell(0, 0).bg, sumi_style::TERM_BG);
}

#[test]
fn sgr_24_bit_and_256_colours() {
    let t = fed("\x1b[38;2;1;2;3mx\x1b[48;5;196my\x1b[38;5;244mz");
    assert_eq!(t.cell(0, 0).fg, Rgb(1, 2, 3));
    assert_eq!(
        t.cell(0, 1).bg,
        Rgb(255, 0, 0),
        "196 is the cube's pure red"
    );
    assert_eq!(
        t.cell(0, 2).fg,
        Rgb(128, 128, 128),
        "244 is the grey ramp's 128"
    );
}

#[test]
fn bold_brightens_the_basic_colours_and_inverse_swaps() {
    let t = fed("\x1b[1;31ma\x1b[0;7mb");
    assert_eq!(t.cell(0, 0).fg, ANSI[9]);
    assert_eq!(t.cell(0, 1).fg, sumi_style::TERM_BG);
    assert_eq!(t.cell(0, 1).bg, sumi_style::TERM_FG);
}

#[test]
fn cursor_movement() {
    let t = fed("\x1b[5;10H");
    assert_eq!(cursor(&t), (4, 9), "CUP is 1-based");
    let t = fed("\x1b[5;10H\x1b[2A\x1b[3C");
    assert_eq!(cursor(&t), (2, 12));
    let t = fed("\x1b[5;10H\x1b[4B\x1b[20D");
    assert_eq!(cursor(&t), (8, 0), "CUD, and CUB stops at the edge");
}

#[test]
fn erase_in_display_and_line() {
    let mut t = fed("one\r\ntwo\r\nthree");
    t.feed(b"\x1b[2;2H\x1b[K");
    assert_eq!(row(&t, 1), "t");
    t.feed(b"\x1b[3;3H\x1b[1K");
    assert_eq!(row(&t, 2), "   ee");
    t.feed(b"\x1b[1;1H\x1b[2K");
    assert_eq!(row(&t, 0), "");
    t.feed(b"\x1b[2J");
    assert_eq!((row(&t, 1), row(&t, 2)), (String::new(), String::new()));
}

#[test]
fn a_scroll_region_scrolls_only_itself() {
    let mut t = term();
    for i in 1..=24 {
        t.feed(format!("\x1b[{i};1Hrow{i}").as_bytes());
    }
    t.feed(b"\x1b[5;10r\x1b[10;1H\n");
    assert_eq!(row(&t, 3), "row4", "above the region");
    assert_eq!(row(&t, 4), "row6", "row 5 scrolled out of the region");
    assert_eq!(row(&t, 8), "row10");
    assert_eq!(row(&t, 9), "", "the new line at the region's bottom");
    assert_eq!(row(&t, 10), "row11", "below the region");
    assert_eq!(t.display_offset(), 0);
}

#[test]
fn insert_and_delete_lines_and_characters() {
    let mut t = fed("a\r\nb\r\nc\x1b[2;1H\x1b[L");
    assert_eq!(
        (row(&t, 1), row(&t, 2), row(&t, 3)),
        (String::new(), "b".into(), "c".into())
    );
    t.feed(b"\x1b[2;1H\x1b[M");
    assert_eq!((row(&t, 1), row(&t, 2)), ("b".into(), "c".into()));
    let mut t = fed("abcdef\x1b[1;3H\x1b[2@");
    assert_eq!(row(&t, 0), "ab  cdef");
    t.feed(b"\x1b[1;3H\x1b[3P");
    assert_eq!(row(&t, 0), "abdef");
}

#[test]
fn save_and_restore_cursor() {
    let t = fed("\x1b[3;4H\x1b7\x1b[10;10H\x1b8");
    assert_eq!(cursor(&t), (2, 3));
}

#[test]
fn the_alternate_screen_keeps_the_main_one() {
    let mut t = fed("main text");
    t.damage();
    t.feed(b"\x1b[?1049h\x1b[2J\x1b[Halt");
    assert!(t.modes().alt_screen);
    assert_eq!(row(&t, 0), "alt");
    assert_eq!(t.damage().len(), 24, "the whole screen after a mode switch");
    t.feed(b"\x1b[?1049l");
    assert!(!t.modes().alt_screen);
    assert_eq!(row(&t, 0), "main text");
}

#[test]
fn synchronised_output_holds_damage_back() {
    let mut t = term();
    t.feed(b"\x1b[?2026hhello");
    assert!(t.modes().sync_update);
    assert!(t.damage().is_empty(), "no damage until the end");
    assert_eq!(row(&t, 0), "", "nothing drawn yet");
    t.feed(b"\x1b[?2026l");
    assert!(!t.modes().sync_update);
    assert_eq!(row(&t, 0), "hello");
    assert!(!t.damage().is_empty());
}

#[test]
fn a_synchronised_update_that_never_ends_is_ended_by_the_caller() {
    let mut t = term();
    t.feed(b"\x1b[?2026hhello");
    assert!(t.sync_deadline().is_some());
    assert_eq!(t.sync_bytes(), 5, "held back unparsed");
    t.stop_sync();
    assert!(t.sync_deadline().is_none());
    assert_eq!(t.sync_bytes(), 0);
    assert!(!t.modes().sync_update);
    assert_eq!(row(&t, 0), "hello");
    // Ended early (as `consoled` does past a bound): what follows is shown as it comes, and
    // the program's own end of the update changes nothing.
    t.feed(b" world");
    assert_eq!(row(&t, 0), "hello world");
    t.feed(b"\x1b[?2026l!");
    assert_eq!(row(&t, 0), "hello world!");
    assert!(t.sync_deadline().is_none());
}

#[test]
fn bracketed_paste_and_mouse_modes() {
    let t = fed("\x1b[?2004h");
    assert!(t.modes().bracketed_paste);
    let t = fed("\x1b[?1000h\x1b[?1006h");
    let m = t.modes();
    assert_eq!(m.mouse, MouseReport::Click);
    assert!(m.sgr_mouse);
    assert_eq!(fed("\x1b[?1002h").modes().mouse, MouseReport::Drag);
    assert_eq!(fed("\x1b[?1003h").modes().mouse, MouseReport::Motion);
    assert_eq!(fed("").modes().mouse, MouseReport::None);
    let t = fed("\x1b[?1h\x1b=");
    assert!(t.modes().app_cursor && t.modes().app_keypad);
}

#[test]
fn wide_characters_take_two_cells() {
    let t = fed("\u{3042}x");
    assert_eq!(t.cell(0, 0).c, '\u{3042}');
    assert!(t.cell(0, 0).flags.contains(Flags::WIDE_CHAR));
    assert!(t.cell(0, 1).flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(t.cell(0, 2).c, 'x');
    assert_eq!(cursor(&t), (0, 3));
}

#[test]
fn a_combining_accent_stays_in_its_base_cell() {
    let t = fed("e\u{0301}x");
    assert_eq!(t.cell(0, 0).c, 'e');
    assert_eq!(t.zerowidth(0, 0), vec!['\u{0301}']);
    assert_eq!(t.cell(0, 1).c, 'x');
    assert_eq!(cursor(&t), (0, 2));
}

#[test]
fn scrollback_keeps_what_scrolled_off() {
    // 30 lines, the last without a newline: 24 on screen, 6 in the history.
    let mut t = term();
    for i in 1..30 {
        t.feed(format!("line{i}\r\n").as_bytes());
    }
    t.feed(b"line30");
    assert_eq!(row(&t, 0), "line7");
    assert_eq!(row(&t, 23), "line30");
    t.scroll_display(6);
    assert_eq!(t.display_offset(), 6);
    assert_eq!(row(&t, 0), "line1");
    assert_eq!(
        t.damage().len(),
        24,
        "scrolling the view damages everything"
    );
    t.scroll_display(-100);
    assert_eq!(t.display_offset(), 0);
    t.scroll_display(3);
    t.reset_display_offset();
    assert_eq!(t.display_offset(), 0);
}

#[test]
fn history_shrinks_on_request() {
    // 100 lines with room for 50: 50 kept; told to keep 10, the oldest 40 go at once, and
    // the history never grows past 10 again (plan 7c Task 5 fix round 1).
    let mut t = Terminal::new(80, 24, 50);
    for i in 1..=100 {
        t.feed(format!("line{i}\r\n").as_bytes());
    }
    assert_eq!(t.history(), 50);
    t.scroll_display(50);
    t.set_history(10);
    assert_eq!(t.history(), 10);
    assert_eq!(t.display_offset(), 10, "the view stays within what is left");
    assert_eq!(row(&t, 0), "line68");
    t.reset_display_offset();
    for i in 101..=200 {
        t.feed(format!("line{i}\r\n").as_bytes());
    }
    assert_eq!(t.history(), 10);
}

#[test]
fn ris_resets() {
    let mut t = fed("\x1b[31mtext\x1b[?1h\x1b[?25l\x1b[?2004h");
    t.feed(b"\x1bc");
    assert_eq!(row(&t, 0), "");
    let m = t.modes();
    assert!(!m.app_cursor && !m.bracketed_paste);
    assert!(t.cursor().is_some(), "cursor shown again");
    assert_eq!(cursor(&t), (0, 0));
}

#[test]
fn reset_restores_the_modes_and_keeps_the_text() {
    let mut t = fed("shell prompt$ ");
    t.feed(b"\x1b[?1049h\x1b[?25l\x1b[?1h\x1b[?1000h\x1b[?2004h\x1b=\x1b[?2026hpartial");
    t.reset();
    let m = t.modes();
    assert!(!m.alt_screen && !m.app_cursor && !m.app_keypad && !m.bracketed_paste);
    assert!(!m.sync_update);
    assert_eq!(m.mouse, MouseReport::None);
    assert!(t.cursor().is_some());
    assert_eq!(row(&t, 0), "shell prompt$");
    assert_eq!(t.display_offset(), 0);
}

/// A program that ends with a scroll region set and its palette changed (T3-m2): the reset
/// clears both, and keeps the cursor where the program left it.
#[test]
fn reset_clears_the_scroll_region_and_the_colours() {
    let mut t = fed("top");
    // Rows 1 to 5 scroll; colour 1, the text, the background and the cursor colours changed.
    t.feed(
        b"\x1b[1;5r\x1b]4;1;rgb:00/ff/00\x07\x1b]10;rgb:11/22/33\x07\x1b]11;rgb:44/55/66\x07\
          \x1b]12;rgb:77/88/99\x07\x1b[10;7H",
    );
    t.reset();
    assert_eq!(
        cursor(&t),
        (9, 6),
        "the cursor stays where the program left it"
    );
    t.feed(b"\x1b[31mr\x1b[0mn");
    assert_eq!(t.cell(9, 6).fg, ANSI[1], "colour 1 is red again");
    assert_eq!(t.cell(9, 7).fg, sumi_style::TERM_FG);
    assert_eq!(t.cell(9, 7).bg, sumi_style::TERM_BG);
    // A line feed on the last row scrolls the whole screen, not rows 1 to 5.
    t.feed(b"\x1b[24;1H\n");
    assert_eq!(row(&t, 0), "", "the top row scrolled away");
    assert_eq!(row(&t, 8), "      rn");
}

#[test]
fn hiding_the_cursor_and_its_shape() {
    let t = fed("\x1b[?25l");
    assert!(t.cursor().is_none());
    let t = fed("\x1b[6 q");
    assert_eq!(t.cursor().unwrap().2, CursorShape::Beam);
}

/// With one column a wide character would end `alacritty_terminal`, or keep it busy for ever.
#[test]
fn a_new_screen_has_room_for_a_wide_character() {
    let mut t = Terminal::new(1, 0, 10);
    assert_eq!((t.cols(), t.rows()), (2, 1));
    t.feed("\u{3042}".as_bytes());
    assert_eq!(t.cell(0, 0).c, '\u{3042}');
}

#[test]
fn resize_keeps_the_text_and_clamps() {
    let mut t = fed("hello");
    t.resize(40, 10);
    assert_eq!((t.cols(), t.rows()), (40, 10));
    assert_eq!(row(&t, 0), "hello");
    t.resize(0, 0);
    assert_eq!((t.cols(), t.rows()), (2, 1));
    assert_eq!(
        t.cell(5, 5).c,
        ' ',
        "outside the screen is blank, not a panic"
    );
}

#[test]
fn cursor_position_report() {
    let mut t = fed("\x1b[3;5H\x1b[6n");
    assert_eq!(t.take_replies(), b"\x1b[3;5R");
    assert!(t.take_replies().is_empty(), "taken once");
}

#[test]
fn device_attributes_colour_and_size_queries_are_answered() {
    let mut t = term();
    t.set_cell_size((8, 18));
    t.feed(b"\x1b[c");
    let da = t.take_replies();
    assert!(da.starts_with(b"\x1b[?"), "{da:?}");
    t.feed(b"\x1b]11;?\x07");
    let bg = String::from_utf8(t.take_replies()).unwrap();
    assert!(bg.starts_with("\x1b]11;rgb:3232/3333/3232"), "{bg:?}");
    t.feed(b"\x1b]10;?\x1b\\");
    let fg = String::from_utf8(t.take_replies()).unwrap();
    assert!(fg.starts_with("\x1b]10;rgb:d3d3/d2d2/cdcd"), "{fg:?}");
    t.feed(b"\x1b[14t\x1b[18t");
    assert_eq!(t.take_replies(), b"\x1b[4;432;640t\x1b[8;24;80t");
    // A colour the program set is the one reported.
    t.feed(b"\x1b]11;rgb:10/20/30\x07\x1b]11;?\x07");
    let set = String::from_utf8(t.take_replies()).unwrap();
    assert!(set.starts_with("\x1b]11;rgb:1010/2020/3030"), "{set:?}");
}

#[test]
fn a_program_that_asks_and_never_reads_is_bounded() {
    let mut t = term();
    for _ in 0..100_000 {
        t.feed(b"\x1b[6n");
    }
    assert!(t.take_replies().len() < 64 * 1024);
}

#[test]
fn titles_bells_and_clipboard_are_ignored() {
    let mut t = fed("\x1b]0;title\x07\x07\x1b]52;c;aGVsbG8=\x07ok");
    assert_eq!(row(&t, 0), "ok");
    assert!(t.take_replies().is_empty());
}

#[test]
fn damage_after_text_names_the_rows_it_touched() {
    let mut t = term();
    t.feed(b"abc\r\n\r\nxyz");
    let d = t.damage();
    // The cursor's old cell (column 3) is damaged with the text.
    assert!(
        d.contains(&CellRange {
            row: 0,
            left: 0,
            right: 3
        }),
        "{d:?}"
    );
    assert!(d.iter().all(|r| r.row <= 2), "{d:?}");
    assert!(
        t.damage().iter().all(|r| r.row == 2),
        "only the cursor's cell is left"
    );
}

#[test]
fn garbage_does_not_panic() {
    // A seeded stream of arbitrary bytes, cut at arbitrary places.
    let mut t = term();
    let mut x: u32 = 0x1234_5678;
    for _ in 0..200 {
        let mut chunk = Vec::new();
        for _ in 0..257 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            chunk.push(x as u8);
        }
        t.feed(&chunk);
        t.damage();
        t.take_replies();
        let _ = t.cursor();
        let _ = t.cell((x as usize) % 30, (x as usize >> 8) % 100);
    }
    t.reset();
}
