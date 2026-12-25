//! What output does to a selection. What a copy takes must be what is shown as
//! selected, also between output and the next picture.
use super::*;

mod told;
mod walk;

/// The selected cells of a picture have their colours turned round.
const TURNED: u32 = 0x00ff_ffff;

struct Screen {
    p: Pane,
    t: Bounded,
    px: Vec<u32>,
    /// The letters of the last picture.
    seen: Vec<Vec<char>>,
}
impl Screen {
    fn new(cols: u32, rows: u32) -> Self {
        let (w, h) = Pane::new(720, 440).unwrap().0.cell_size();
        let (w, h) = (2 * PADDING + cols * w, 2 * PADDING + rows * h);
        let (mut p, t) = Pane::new(w, h).unwrap();
        assert_eq!((t.cols(), t.rows()), (cols as usize, rows as usize));
        // Its cell has other colours.
        p.cursor(false);
        let mut s = Self {
            p,
            t,
            px: vec![0; (w * h) as usize],
            seen: Vec::new(),
        };
        s.look();
        s
    }
    /// The window gets another size.
    fn resize(&mut self, cols: usize, rows: usize) {
        let (w, h) = self.p.cell_size();
        let (w, h) = (2 * PADDING + cols as u32 * w, 2 * PADDING + rows as u32 * h);
        self.p.resize(&mut self.t, w, h).unwrap();
        assert_eq!((self.t.cols(), self.t.rows()), (cols, rows));
        self.px = vec![0; (w * h) as usize];
    }
    /// The next picture, if there is one.
    fn look(&mut self) -> bool {
        let new = self.p.needs_frame(&mut self.t);
        if new {
            self.p.paint(&self.t, &mut self.px).unwrap();
            self.p.committed();
            self.seen = letters(&self.t)
        }
        new
    }
    fn print(&mut self, text: &str) {
        self.t.feed(text.as_bytes())
    }
    fn at(&self, row: usize, col: usize) -> (i32, i32) {
        let (w, h) = self.p.cell_size();
        let middle = |n: usize, side: u32| (PADDING + n as u32 * side + side / 2) as i32;
        (middle(col, w), middle(row, h))
    }
    fn button(&mut self, value: i32, (row, col): (usize, usize)) -> Option<Shortcut> {
        self.mouse(BUTTON, 1, value, (row, col))
    }
    fn motion(&mut self, to: (usize, usize)) {
        self.mouse(MOTION, 0, 1, to);
    }
    fn wheel(&mut self, up: i32) {
        self.mouse(MOTION, SCROLL, -up, (0, 0));
    }
    fn mouse(&mut self, kind: u16, code: u16, value: i32, at: (usize, usize)) -> Option<Shortcut> {
        let e = LocalInput {
            kind,
            value,
            position: Some(self.at(at.0, at.1)),
            ..key(code, 0)
        };
        let mut jobs = Jobs::new();
        self.p.input(&mut self.t, &mut jobs, &[e], &[]).1
    }
    fn drag(&mut self, from: (usize, usize), to: (usize, usize)) {
        self.look();
        self.button(1, from);
        self.motion(to);
        self.button(0, to);
        self.look();
    }
    fn copy(&self) -> Option<String> {
        self.p.selected(&self.t)
    }
    /// The places that the last picture shows as selected.
    fn turned(&self) -> Vec<(usize, usize)> {
        let (w, h) = self.p.cell_size();
        let bg = XRGB.pixel(TERM_BG.0, TERM_BG.1, TERM_BG.2);
        let mut all = Vec::new();
        for row in 0..self.t.rows() {
            for col in 0..self.t.cols() {
                let x = PADDING as usize + col * w as usize;
                let y = PADDING as usize + row * h as usize;
                match self.px[y * self.p.dimensions().0 as usize + x] {
                    px if px == bg => (),
                    px if px == bg ^ TURNED => all.push((row, col)),
                    px => panic!("{px:x} at {row}, {col}"),
                }
            }
        }
        all
    }
    /// The text that the last picture shows as selected.
    fn shown(&self) -> String {
        let all = self.turned();
        let mut text = String::new();
        for (i, &(row, col)) in all.iter().enumerate() {
            if i > 0 && all[i - 1].0 != row {
                text.truncate(text.trim_end_matches(' ').len());
                text.push('\n')
            }
            text.push(self.seen[row][col])
        }
        text
    }
}
fn letters(t: &Terminal) -> Vec<Vec<char>> {
    let row = |row| (0..t.cols()).map(|col| t.cell(row, col).c).collect();
    (0..t.rows()).map(row).collect()
}
/// Four rows, and `two` is selected.
fn two() -> Screen {
    let mut s = Screen::new(12, 5);
    s.print("one\r\na two b\r\nthree\r\nfour");
    s.drag((1, 2), (1, 4));
    assert_eq!(s.copy().as_deref(), Some("two"));
    assert_eq!(s.shown(), "two");
    s
}

#[test]
fn output_elsewhere_keeps_the_selection() {
    for output in [
        "x",
        "\r\nfive",
        "\x1b[1;1Hnew",
        // Beside it, in the same row.
        "\x1b[2;1Hz",
        "\x1b[2;8Hz",
        "\x1b[2;7Hz\x1b[K",
        "\x1b[2;2H\x1b[1K",
        "\x1b[2;2H\x1b[1J",
        "\x1b[2;7H\x1b[J",
        "\x1b[2;7H\x1b[4X",
        "\x1b[2;7H\x1b[2P",
        "\x1b[2;7H\x1b[2@",
        // The same letters again.
        "\x1b[2;1Ha two b",
        "\x1b[2;3H\x1b[31mtwo\x1b[0m",
        // No text at all.
        "\x1b[?25l\x1b[?25h\x07\x1b[2;3H\x1b]2;title\x07",
        "\x1b]4;1;rgb:12/34/56\x07",
        // Rows below it.
        "\x1b[3;1H\x1b[L",
        "\x1b[3;1H\x1b[M",
        "\x1b[3;5r\x1b[5;1H\n\n\n\x1b[r",
    ] {
        let mut s = two();
        s.print(output);
        assert_eq!(s.copy().as_deref(), Some("two"), "{output:?}");
        s.look();
        assert_eq!(s.copy().as_deref(), Some("two"), "{output:?}");
        assert_eq!(s.turned(), [(1, 2), (1, 3), (1, 4)], "{output:?}");
        assert_eq!(s.shown(), "two");
    }
}
#[test]
fn a_changed_cell_ends_the_selection() {
    for output in [
        "\x1b[2;4Hx",
        "\x1b[2;4H ",
        "\x1b[2;5H\u{301}",
        "\x1b[2;4H\u{754c}",
        "\x1b[2;4H\x1b[8mw\x1b[0m",
        "\x1b[2;4H\x1b[K",
        "\x1b[2;4H\x1b[1K",
        "\x1b[2;1H\x1b[2K",
        "\x1b[2;4H\x1b[X",
        "\x1b[2;4H\x1b[P",
        "\x1b[2;1H\x1b[P",
        "\x1b[2;1H\x1b[@",
        "\x1b[2;1H\x1b[4hx\x1b[4l",
        "\x1b[2;1H\x1b[M",
        "\x1b[1;1H\x1b[J",
        "\x1b[4;1H\x1b[1J",
        "\x1b[2J",
        "\x1b[H\x1b[2J\x1b[3J",
        "\x1b[2;4r\x1b[4;1H\n\x1b[r",
        "\x1b[1;2r\x1b[1;1H\x1bM\x1b[r",
        "\x1b#8",
        "\x1bc",
        "\x1b[?1049h",
        "\x1b[?1049h\x1b[?1049l",
    ] {
        let mut s = two();
        s.print(output);
        // Before the next picture as well.
        assert_eq!(s.copy(), None, "{output:?}");
        s.look();
        assert_eq!(s.turned(), [], "{output:?}");
        // It does not come back with the text.
        s.print("\x1bc\r\na two b");
        s.look();
        assert_eq!((s.copy(), s.turned()), (None, vec![]), "{output:?}");
    }
    // Another size.
    let mut s = two();
    let (w, h) = s.p.dimensions();
    s.p.resize(&mut s.t, w + s.p.cell_size().0, h).unwrap();
    assert_eq!(s.copy(), None);
}
#[test]
fn a_selection_stays_with_text_that_moves() {
    // Lines go in above it, and one goes away.
    let mut s = two();
    s.print("\x1b[1;1H\x1b[2L");
    s.look();
    assert_eq!(s.turned(), [(3, 2), (3, 3), (3, 4)]);
    s.print("\x1b[1;1H\x1b[M");
    s.look();
    assert_eq!((s.turned()[0], s.shown().as_str()), ((2, 2), "two"));
    // More text than fits.
    let mut s = two();
    s.print("\r\n\n");
    assert_eq!(s.copy().as_deref(), Some("two"));
    s.look();
    assert_eq!(s.turned(), [(0, 2), (0, 3), (0, 4)]);
    // Out of view. A copy still takes it, and it is there when one looks back.
    s.print("\r\n\n\n");
    s.look();
    assert_eq!((s.copy().as_deref(), s.turned()), (Some("two"), vec![]));
    s.wheel(1);
    s.look();
    assert_eq!(
        (s.copy().as_deref(), s.shown().as_str()),
        (Some("two"), "two")
    );
    // The view stays there with new output, and so does the selection.
    let before = s.turned();
    s.print("more\r\nand more\r\n");
    s.look();
    assert_eq!((s.turned(), s.shown().as_str()), (before, "two"));
    // What goes on far below does not matter to it, and it is not cut by the edge.
    s.wheel(-9);
    s.print("\x1b[2;1H\x1b[J\x1b[1;1H\x1bM\x1bM");
    s.look();
    assert_eq!(s.copy().as_deref(), Some("two"));
    s.print("x\x1b[2J");
    s.look();
    assert_eq!(s.copy().as_deref(), Some("two"));
    s.print("\x1b[3J");
    assert_eq!(s.copy(), None);
}
#[test]
fn a_selection_over_the_edge_of_the_view_is_one() {
    let mut s = two();
    s.drag((0, 0), (2, 1));
    assert_eq!(s.shown(), "one\na two b\nth");
    s.print("\r\n\n\n");
    s.look();
    assert_eq!(s.shown(), "th");
    assert_eq!(s.copy().as_deref(), Some("one\na two b\nth"));
    // The part in view is a part of it.
    s.print("\x1b[1;1HT");
    assert_eq!(s.copy(), None);
    s.look();
    assert_eq!(s.turned(), []);
}
#[test]
fn a_selection_ends_when_its_text_is_gone() {
    let mut s = two();
    let mut lines = 0;
    while s.copy().is_some() {
        assert_eq!(s.copy().as_deref(), Some("two"));
        s.print("line\r\n");
        lines += 1;
        assert!(lines < 100_000);
    }
    assert!(s.t.history() > 100 && lines > s.t.history());
    s.look();
    s.wheel(10_000);
    s.look();
    assert_eq!(s.turned(), []);
}
/// A window gets lower when a sheet opens, and that is where the person asks about it.
#[test]
fn a_selection_stays_with_another_number_of_rows() {
    let mut s = two();
    let is = |s: &mut Screen, row: Option<usize>| {
        // Before the next picture as well.
        for _ in 0..2 {
            let text = row.map(|_| "two".to_owned());
            assert_eq!(told::told(s), text.map(|text| (text, 0)));
            s.look();
        }
        assert_eq!(s.copy().as_deref(), Some("two"));
        let cells = row.map(|row| [(row, 2), (row, 3), (row, 4)]);
        assert_eq!(
            s.turned(),
            cells.iter().flatten().copied().collect::<Vec<_>>()
        );
    };
    // The text goes up with the cursor, out of view, and comes back.
    for (rows, row) in [
        (3, Some(0)),
        (2, None),
        (4, Some(1)),
        (9, Some(1)),
        (5, Some(1)),
    ] {
        s.resize(12, rows);
        is(&mut s, row);
    }
    // A drag does not go on in the other window.
    s.button(1, (2, 0));
    s.motion((2, 1));
    s.resize(12, 4);
    s.motion((2, 4));
    assert_eq!(s.button(0, (2, 4)), None);
    assert_eq!(s.copy().as_deref(), Some("th"));
}
/// The rows are at other places then, and the person has not seen that yet.
#[test]
fn a_press_before_the_picture_of_another_size_selects_nothing() {
    let mut s = two();
    s.resize(12, 3);
    s.button(1, (0, 3));
    s.motion((1, 3));
    s.button(0, (1, 3));
    assert_eq!((s.copy(), told::told(&mut s)), (None, None));
}
#[test]
fn another_size_that_changes_the_text_ends_the_selection() {
    // Another number of columns lays all lines anew.
    let mut s = two();
    s.resize(11, 5);
    assert_eq!((s.copy(), told::told(&mut s)), (None, None));
    s.resize(12, 5);
    s.look();
    assert_eq!((s.copy(), s.turned()), (None, vec![]));
    // The rows below the cursor are cut off.
    for last in [2, 3] {
        let mut s = two();
        s.p.clear();
        s.drag((1, 2), (last, 1));
        s.print("\x1b[1;1H");
        s.resize(12, 2);
        assert_eq!((s.copy(), told::told(&mut s)), (None, None));
        s.look();
        assert_eq!(s.turned(), []);
        s.resize(12, 5);
        assert_eq!((s.copy(), told::told(&mut s)), (None, None));
    }
    // There is no history for the rows above.
    let mut s = Screen::new(12, 5);
    s.print("\x1b[?1049h\x1b[1;1Hone\r\ntwo\r\n\r\n\r\nfive");
    s.drag((0, 0), (1, 2));
    s.resize(12, 4);
    assert_eq!((s.copy(), told::told(&mut s)), (None, None));
    // Nobody can compare what is too long.
    let mut s = told::full(told::WIDE);
    s.resize(200, 49);
    assert_eq!(told::told(&mut s), None);
}
#[test]
fn a_text_of_the_greatest_length_can_be_copied() {
    for (more, copies) in [(0, true), (1, false)] {
        let mut s = Screen::new(200, 50);
        // Each cell has five bytes.
        (0..MAX_COPY / 5).for_each(|_| s.print("a\u{301}\u{301}"));
        s.print(&"b".repeat(MAX_COPY % 5 + more));
        let last = MAX_COPY / 5 + MAX_COPY % 5 + more - 1;
        s.drag((0, 0), (last / 200, last % 200));
        assert_eq!(s.copy().map(|s| s.len()), copies.then_some(MAX_COPY));
    }
}
#[test]
fn a_text_too_long_to_copy_ends_with_any_output() {
    let mut s = Screen::new(200, 50);
    s.print(&"a\u{301}\u{301}".repeat(200 * 49));
    s.drag((0, 0), (48, 199));
    assert_eq!((s.copy(), s.turned().len()), (None, 200 * 49));
    // It would fit now, but it is not what was selected.
    s.print("\x1b[1;1H\x1b[40M");
    assert_eq!(s.copy(), None);
    s.look();
    assert_eq!((s.copy(), s.turned()), (None, vec![]));
    // Scrolling moves all rows, and that ends it too.
    let mut s = told::full(told::WIDE);
    s.print("\r\n\n");
    s.drag((0, 0), (46, 199));
    assert_eq!((s.copy(), s.turned().len()), (None, 200 * 47));
    s.wheel(1);
    assert_eq!(told::told(&mut s), None);
    s.look();
    assert_eq!(s.turned(), []);
}
#[test]
fn a_drag_goes_on_with_its_text() {
    let mut s = Screen::new(12, 5);
    s.print("one\r\ntwo\r\nthree\r\nfour\r\nfive");
    s.look();
    s.button(1, (2, 0));
    s.motion((2, 2));
    s.print("\r\nsix");
    s.look();
    assert_eq!((s.shown().as_str(), s.turned()[0]), ("thr", (1, 0)));
    s.motion((2, 1));
    s.look();
    assert_eq!(s.shown(), "three\nfo");
    // In the other direction, and with a look at older lines.
    s.motion((0, 1));
    s.wheel(1);
    s.look();
    s.motion((0, 0));
    assert_eq!(s.button(0, (0, 0)), Some(Shortcut::Select));
    s.look();
    assert_eq!(s.shown(), "one\ntwo\nt");
    assert_eq!(s.copy(), Some(s.shown()));
}
#[test]
fn a_drag_ends_with_its_text() {
    let mut s = two();
    s.button(1, (2, 0));
    s.motion((2, 2));
    s.print("\x1b[3;2HX");
    // The picture is still the old one.
    let mut released = two();
    released.button(1, (2, 0));
    released.motion((2, 2));
    released.print("\x1b[3;2HX");
    assert_eq!(released.button(0, (2, 2)), None);
    s.motion((2, 3));
    assert_eq!(s.copy(), None);
    s.look();
    s.motion((2, 4));
    assert_eq!(s.button(0, (2, 4)), None);
    s.look();
    assert_eq!((s.copy(), s.turned()), (None, vec![]));
}
/// The pointer is on what the picture shows, and the text there can be another by now.
#[test]
fn nobody_selects_what_was_not_in_the_picture() {
    let mut s = two();
    s.button(1, (2, 0));
    s.motion((2, 2));
    s.print("\r\nfive\r\nsix");
    // `four` is at this place now.
    s.motion((2, 3));
    assert_eq!(s.copy().as_deref(), Some("thr"));
    assert_eq!(s.button(0, (2, 3)), Some(Shortcut::Select));
    s.look();
    assert_eq!(
        (s.copy().as_deref(), s.shown().as_str()),
        (Some("thr"), "thr")
    );
    // Output in other rows does not matter.
    s.button(1, (2, 0));
    s.print("\x1b[1;1Hnew");
    s.motion((2, 2));
    assert_eq!(s.copy().as_deref(), Some("fou"));
    s.button(0, (2, 2));
    s.look();
    // Nor does a press begin on such a row, or take a selection that has come there.
    s.print("\x1b[H\x1b[L");
    assert_eq!(s.button(1, (3, 1)), None);
    assert_eq!(s.copy(), None);
    s.motion((3, 3));
    assert_eq!((s.copy(), s.button(0, (3, 3))), (None, None));
}
/// All rows say the same, so only the place shows that they have moved.
#[test]
fn nobody_selects_more_rows_than_the_picture_shows() {
    let yes = || {
        let mut s = Screen::new(12, 5);
        s.print(&"y\r\n".repeat(20));
        s.print("y");
        s.look();
        s
    };
    let mut s = yes();
    s.button(1, (3, 0));
    s.print("\r\ny\r\ny");
    s.motion((4, 0));
    assert_eq!(s.copy().as_deref(), Some("y"));
    s.look();
    // The next picture shows where it is now.
    assert_eq!(s.turned(), [(1, 0)]);
    s.motion((2, 0));
    s.motion((3, 0));
    assert_eq!(s.copy().as_deref(), Some("y\ny\ny"));
    // A release leaves it as it is, too.
    s.print("\r\ny");
    s.button(0, (4, 0));
    assert_eq!(s.copy().as_deref(), Some("y\ny\ny"));
    // The view moves too.
    let mut s = yes();
    s.button(1, (3, 0));
    s.wheel(1);
    s.motion((4, 0));
    assert_eq!(s.copy().as_deref(), Some("y"));
}
#[test]
fn a_press_beside_the_selection_of_the_picture_drags_nothing() {
    let mut s = Screen::new(12, 5);
    s.print(&"yes\r\n".repeat(20));
    s.print("yes");
    s.drag((3, 0), (4, 1));
    let shown = s.turned();
    s.print("\r\nyes\r\nyes");
    // The selection is in this row by now, but the picture does not show it there.
    assert!(!shown.contains(&(2, 1)));
    assert_eq!(s.button(1, (2, 1)), None);
    assert_eq!(s.copy().as_deref(), Some("e"));
    s.button(0, (2, 1));
    // What the next picture shows can be dragged.
    s.drag((3, 0), (4, 1));
    s.print("\r\nyes");
    s.look();
    assert!(s.turned().contains(&(2, 1)));
    assert_eq!(s.button(1, (2, 1)), Some(Shortcut::Drag));
    assert_eq!(s.copy().as_deref(), Some("yes\nye"));
}
#[test]
fn a_press_on_a_selection_before_its_first_picture_drags_nothing() {
    let select = |s: &mut Screen| {
        s.button(1, (0, 0));
        s.motion((2, 2));
        assert_eq!(s.button(0, (2, 2)), Some(Shortcut::Select));
        assert_eq!(s.copy().as_deref(), Some("yes\nyes\nyes"));
    };
    let mut s = Screen::new(12, 5);
    s.print("yes\r\nyes\r\nyes");
    s.look();
    select(&mut s);
    assert_eq!(s.turned(), []);
    assert_eq!(s.button(1, (1, 1)), None);
    assert_eq!(s.copy().as_deref(), Some("e"));
    s.button(0, (1, 1));
    // It was there before, but the last picture shows that it has ended.
    select(&mut s);
    s.look();
    s.p.clear();
    s.look();
    assert_eq!(s.turned(), []);
    select(&mut s);
    assert_eq!(s.button(1, (1, 1)), None);
    s.button(0, (1, 1));
    select(&mut s);
    s.look();
    assert_eq!(s.button(1, (1, 1)), Some(Shortcut::Drag));
}
#[test]
fn the_last_movement_of_a_batch_counts() {
    let batch = |s: &mut Screen, all: &[(u16, u16, i32, (usize, usize))]| {
        let events: Vec<_> = all
            .iter()
            .map(|&(kind, code, value, at)| LocalInput {
                kind,
                value,
                position: Some(s.at(at.0, at.1)),
                ..key(code, 0)
            })
            .collect();
        s.p.input(&mut s.t, &mut Jobs::new(), &events, &[]).1
    };
    let to = |at| (MOTION, 0, 1, at);
    let mut s = two();
    s.button(1, (0, 0));
    s.print("\x1b[4;1HX");
    // The row of the last one has changed.
    batch(&mut s, &[to((1, 1)), to((3, 1))]);
    assert_eq!(s.copy().as_deref(), Some("o"));
    batch(&mut s, &[to((3, 1)), to((0, 2)), to((0, 1))]);
    assert_eq!(s.copy().as_deref(), Some("on"));
    // What comes between two movements finds the first one done.
    let release = (BUTTON, 1, 0, (1, 0));
    let last = batch(&mut s, &[to((2, 0)), release, to((0, 0))]);
    assert_eq!(last, Some(Shortcut::Select));
    assert_eq!(s.copy().as_deref(), Some("one\na"));
    // Also if the second one, or a release, comes too late for this picture.
    for end in [(MOTION, SCROLL, -1, (0, 0)), (BUTTON, 1, 0, (3, 0))] {
        let mut s = two();
        s.print("\r\n\n");
        s.look();
        s.wheel(9);
        s.look();
        s.button(1, (0, 0));
        s.print("\x1b[3;1HX");
        batch(&mut s, &[to((1, 0)), end, to((3, 0))]);
        assert_eq!(s.copy().as_deref(), Some("one\na"), "{end:?}");
    }
    // Each press has the movements that come after it.
    let press = (BUTTON, 1, 1, (2, 0));
    batch(&mut s, &[press, to((1, 0)), to((2, 2))]);
    assert_eq!(s.copy().as_deref(), Some("thr"));
}
#[test]
fn hidden_text_that_comes_out_was_not_in_the_picture() {
    let mut s = Screen::new(12, 5);
    s.print("a \x1b[8mword\x1b[0m");
    s.look();
    s.button(1, (0, 0));
    s.print("\x1b[1;3Hword");
    s.motion((0, 5));
    assert_eq!(s.copy().as_deref(), Some("a"));
}
#[test]
fn both_halves_of_a_wide_character_are_selected() {
    let mut s = Screen::new(12, 5);
    s.print("a\u{754c}b");
    s.drag((0, 0), (0, 2));
    assert_eq!(s.turned(), [(0, 0), (0, 1), (0, 2)]);
    s.print("\x1b[5;1H\n");
    // Its first row is in the history now.
    s.look();
    assert_eq!(s.copy().as_deref(), Some("a\u{754c}"));
    // Half of it is written over, and all of it is gone.
    let mut s = Screen::new(12, 5);
    s.print("a\u{754c}b");
    s.drag((0, 0), (0, 1));
    s.print("\x1b[1;3Hx");
    assert_eq!(s.copy(), None);
}
#[test]
fn a_copy_without_a_selection_takes_nothing() {
    let mut s = Screen::new(12, 5);
    s.print("one");
    let copy = [key(6, mods::SUPER)];
    let (out, action) = s.p.input(&mut s.t, &mut Jobs::new(), &copy, &[]);
    assert_eq!((out.len(), action), (0, Some(Shortcut::Copy)));
    assert_eq!(s.copy(), None);
}
