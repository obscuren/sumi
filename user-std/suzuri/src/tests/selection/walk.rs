//! Any output, any use of the mouse and pictures at any time, against a simple screen in
//! which each written letter is one of its own.
use super::*;
use std::collections::HashSet;

const COLS: usize = 7;
const ROWS: usize = 6;
const HISTORY: usize = 5;

/// A letter, and which one it is.
type Cell = (char, u32);
type Row = Vec<Cell>;

#[derive(Default)]
struct Model {
    /// The history, then the screen.
    rows: Vec<Row>,
    /// The screen that a program has put aside, with its history.
    aside: Option<Vec<Row>>,
    /// The last cells of rows that go on in the next one.
    wrapped: HashSet<u32>,
    written: u32,
}
impl Model {
    fn cell(&mut self, c: char) -> Cell {
        self.written += 1;
        (c, self.written)
    }
    fn blank(&mut self) -> Row {
        (0..COLS).map(|_| self.cell(' ')).collect()
    }
    /// The first row of the screen.
    fn top(&self) -> usize {
        self.rows.len() - ROWS
    }
    fn erase(&mut self, row: usize, cols: std::ops::Range<usize>) {
        let row = self.top() + row;
        for col in cols {
            self.rows[row][col] = self.cell(' ')
        }
    }
    /// Rows `from..to` of the screen move up. Those from the very top go into the history.
    fn up(&mut self, from: usize, to: usize, n: usize) {
        for _ in 0..n {
            let blank = self.blank();
            let top = self.top();
            if from > 0 || self.aside.is_some() {
                self.rows.remove(top + from);
                self.rows.insert(top + to - 1, blank);
            } else {
                self.rows.insert(top + to, blank);
                if self.top() > HISTORY {
                    self.rows.remove(0);
                }
            }
        }
    }
    fn down(&mut self, from: usize, to: usize, n: usize) {
        for _ in 0..n {
            let (blank, top) = (self.blank(), self.top());
            self.rows.remove(top + to - 1);
            self.rows.insert(top + from, blank);
        }
    }
    fn print(&mut self, mut row: usize, mut col: usize, text: &str) {
        for c in text.chars() {
            if col == COLS {
                let last = self.rows[self.top() + row][COLS - 1].1;
                self.wrapped.insert(last);
                col = 0;
                if row + 1 == ROWS {
                    self.up(0, ROWS, 1)
                } else {
                    row += 1
                }
            }
            let place = self.top() + row;
            self.rows[place][col] = self.cell(c);
            col += 1;
        }
    }
    /// The cells between two places, counted row by row from the oldest one.
    fn cells(&self, a: usize, b: usize) -> Vec<Cell> {
        let all = self.rows.iter().flatten().copied();
        all.skip(a.min(b)).take(a.abs_diff(b) + 1).collect()
    }
    fn text(&self, a: usize, b: usize) -> String {
        let cells = self.cells(a, b);
        let mut text = String::new();
        for (i, (c, id)) in cells.iter().enumerate() {
            text.push(*c);
            let end = (a.min(b) + i + 1).is_multiple_of(COLS) && i + 1 < cells.len();
            if end && !self.wrapped.contains(id) {
                text.truncate(text.trim_end_matches(' ').len());
                text.push('\n')
            }
        }
        text
    }
    fn find(&self, id: u32) -> Option<usize> {
        self.rows.iter().flatten().position(|cell| cell.1 == id)
    }
}
/// What was selected, and where it was then.
struct Marked {
    cells: Vec<Cell>,
    text: String,
    col: usize,
    /// The letter at which the mouse went down.
    anchor: u32,
    dragging: bool,
}
impl Marked {
    fn new(m: &Model, a: usize, b: usize, dragging: bool) -> Self {
        Self {
            cells: m.cells(a, b),
            text: m.text(a, b),
            col: a.min(b) % COLS,
            anchor: m.cells(a, a)[0].1,
            dragging,
        }
    }
    /// Where it is now, if nothing has touched it.
    fn place(&self, m: &Model) -> Option<usize> {
        let at = m.find(self.cells[0].1)?;
        let whole = m.cells(at, at + self.cells.len() - 1) == self.cells;
        (whole && at % COLS == self.col).then_some(at)
    }
}

struct Walk {
    s: Screen,
    m: Model,
    marked: Option<Marked>,
    /// Where the last picture shows it, or where the mouse has put it since.
    shown: Option<(usize, usize)>,
    /// Nothing has happened since the last picture.
    fresh: bool,
    any: u64,
    log: Vec<String>,
    /// How often something was compared that is worth it.
    kept: u32,
    moved: u32,
    waited: u32,
    dragged: u32,
    ended: u32,
}
impl Walk {
    fn new(seed: u64) -> Self {
        let mut s = Screen::new(COLS as u32, ROWS as u32);
        s.t.set_history(HISTORY);
        let mut m = Model::default();
        m.rows = (0..ROWS).map(|_| m.blank()).collect();
        Self {
            s,
            m,
            marked: None,
            shown: None,
            fresh: false,
            any: seed * 2 + 1,
            log: Vec::new(),
            kept: 0,
            moved: 0,
            waited: 0,
            dragged: 0,
            ended: 0,
        }
    }
    fn any(&mut self, n: usize) -> usize {
        self.any ^= self.any << 13;
        self.any ^= self.any >> 7;
        self.any ^= self.any << 17;
        (self.any >> 20) as usize % n
    }
    fn output(&mut self) {
        self.fresh = false;
        let (row, col) = (self.any(ROWS), self.any(COLS));
        let n = 1 + self.any(3);
        let go = format!("\x1b[{};{}H", row + 1, col + 1);
        let from = self.any(ROWS - 1);
        let to = from + 2 + self.any(ROWS - from - 1);
        let top = self.m.top();
        let what = match self.any(20) {
            0..=4 => {
                // Few letters, so the same text often comes again.
                let text: String = (0..1 + self.any(9))
                    .map(|_| ['a', 'b', ' '][self.any(3)])
                    .collect();
                self.m.print(row, col, &text);
                text
            }
            5 => {
                self.m.erase(row, col..COLS);
                "\x1b[K".into()
            }
            6 => {
                self.m.erase(row, 0..col + 1);
                "\x1b[1K".into()
            }
            7 => {
                self.m.erase(row, col..COLS);
                (row + 1..ROWS).for_each(|row| self.m.erase(row, 0..COLS));
                "\x1b[J".into()
            }
            // From the second row the terminal does not erase the first one.
            8 if row != 1 => {
                self.m.erase(row, 0..col + 1);
                (0..row).for_each(|row| self.m.erase(row, 0..COLS));
                "\x1b[1J".into()
            }
            9 => {
                self.m.erase(row, col..COLS.min(col + n));
                format!("\x1b[{n}X")
            }
            10 if col + n < COLS => {
                self.m.rows[top + row][col..].rotate_left(n);
                self.m.erase(row, COLS - n..COLS);
                format!("\x1b[{n}P")
            }
            11 if col + n < COLS => {
                self.m.rows[top + row][col..].rotate_right(n);
                self.m.erase(row, col..col + n);
                format!("\x1b[{n}@")
            }
            12 => {
                self.m.up(row, ROWS, n.min(ROWS - row));
                format!("\x1b[{n}M")
            }
            13 => {
                self.m.down(row, ROWS, n.min(ROWS - row));
                format!("\x1b[{n}L")
            }
            14 => {
                self.m.up(from, to, n.min(to - from));
                format!("\x1b[{};{to}r\x1b[{n}S\x1b[r", from + 1)
            }
            15 => {
                self.m.down(from, to, n.min(to - from));
                format!("\x1b[{};{to}r\x1b[{n}T\x1b[r", from + 1)
            }
            16 | 17 => {
                self.m.up(0, ROWS, 1);
                format!("\x1b[{ROWS};1H\n")
            }
            18 if n == 1 => {
                // The selection ends if it is on the screen, as that is erased.
                let place = self.marked.as_ref().and_then(|s| s.place(&self.m));
                let len = self.marked.as_ref().map_or(0, |s| s.cells.len());
                if place.is_some_and(|at| at + len > top * COLS) {
                    self.marked = None
                }
                let wrapped = &self.m.wrapped;
                let used = |row: &Row| row.iter().any(|c| c.0 != ' ' || wrapped.contains(&c.1));
                let last = self.m.rows[top..].iter().rposition(used);
                if self.m.aside.is_none() {
                    // It takes at least one row if there is no history yet.
                    let least = usize::from(top == 0);
                    self.m.up(0, ROWS, last.map_or(least, |n| n + 1));
                }
                (0..ROWS).for_each(|row| self.m.erase(row, 0..COLS));
                "\x1b[2J".into()
            }
            18 if n == 2 && self.m.aside.is_none() => {
                self.m.rows.drain(..top);
                "\x1b[3J".into()
            }
            19 if n == 1 => {
                self.marked = None;
                if let Some(rows) = self.m.aside.take() {
                    self.m.rows = rows;
                    "\x1b[?1049l".into()
                } else {
                    let rows = (0..ROWS).map(|_| self.m.blank()).collect();
                    self.m.aside = Some(std::mem::replace(&mut self.m.rows, rows));
                    "\x1b[?1049h".into()
                }
            }
            _ => "\x1b]4;1;rgb:12/34/56\x07\x07".into(),
        };
        let what = go + &what;
        self.log.push(format!("{what:?}"));
        self.s.print(&what);
    }
    /// Where it is in the view.
    fn view(&self) -> Option<(usize, usize)> {
        let marked = self.marked.as_ref()?;
        let from = marked.place(&self.m)?;
        let first = (self.m.top() - self.s.t.display_offset()) * COLS;
        let to = (from + marked.cells.len() - 1).min(first + ROWS * COLS - 1);
        let from = from.max(first);
        (from <= to).then(|| (from - first, to - first))
    }
    fn mouse(&mut self) {
        let at = (self.any(ROWS), self.any(COLS));
        let row = self.m.top() - self.s.t.display_offset() + at.0;
        let here = row * COLS + at.1;
        let now = letters(&self.s.t);
        let old = self.s.copy();
        let fresh = std::mem::take(&mut self.fresh);
        let still = self.view() == self.shown;
        let was = self.s.t.selection();
        let what = self.any(8);
        self.log.push(format!("mouse {what} at {at:?}"));
        match what {
            0 => {
                let up = self.any(5) as i32 - 2;
                self.s.wheel(up)
            }
            1 => {
                self.s.p.clear();
                self.marked = None
            }
            // The button is still down.
            2 if self.marked.as_ref().is_some_and(|s| s.dragging) => (),
            2 => {
                let drag = self.s.button(1, at) == Some(Shortcut::Drag);
                let turned = self.s.turned();
                assert!(!drag || turned.contains(&at) && now[at.0] == self.s.seen[at.0]);
                assert!(drag || !fresh || turned.len() < 2 || !turned.contains(&at));
                self.dragged += u32::from(drag);
                if drag {
                    // It is let go at once.
                    assert_eq!(self.s.button(0, at), None);
                    assert_eq!(self.s.copy(), old);
                    return;
                }
                let new = Marked::new(&self.m, here, here, true);
                self.marked = (now[at.0] == self.s.seen[at.0]).then_some(new);
                self.shown = self.view();
                assert_eq!(self.s.copy(), self.marked.as_ref().map(|s| s.text.clone()));
            }
            n => {
                let end = n == 3;
                if end {
                    self.s.button(0, at);
                } else {
                    self.s.motion(at)
                }
                let Some(marked) = &mut self.marked else {
                    return assert!(self.s.copy().is_none());
                };
                if !marked.dragging {
                    return assert_eq!(self.s.copy(), old);
                }
                marked.dragging = !end;
                let text = self.s.copy();
                if old.is_none() {
                    // Its text has changed.
                    assert_eq!(text, None);
                    self.marked = None;
                    return;
                }
                let anchor = self.m.find(marked.anchor);
                // The same text can stand there with other letters. The drag goes on, and
                // this test does not know from where.
                let Some(anchor) = anchor.filter(|_| marked.place(&self.m).is_some()) else {
                    self.s.p.clear();
                    self.marked = None;
                    return;
                };
                let new = Marked::new(&self.m, anchor, here, !end);
                if !still {
                    // The same letters, but not where the picture shows them.
                    assert_eq!((text, self.s.t.selection()), (old, was));
                    self.waited += u32::from(now == self.s.seen);
                    return;
                }
                if now == self.s.seen {
                    assert_eq!(text.as_ref(), Some(&new.text))
                }
                if text.as_ref() != Some(&new.text) {
                    assert_eq!(text, old)
                } else if let Some((a, b)) = self.s.t.selection()
                    && text != old
                {
                    // What is new was in the picture.
                    let rows = a / COLS..=b / COLS;
                    assert_eq!(now[rows.clone()], self.s.seen[rows]);
                }
                if self.s.t.selection().is_some_and(|(a, b)| {
                    let first = (self.m.top() - self.s.t.display_offset()) * COLS;
                    let (from, to) = (anchor.min(here), anchor.max(here));
                    (a + first, b + first) == (from.max(first), to.min(first + ROWS * COLS - 1))
                }) && text.as_ref() == Some(&new.text)
                {
                    self.marked = Some(new);
                    self.shown = self.view()
                }
            }
        }
    }
    fn check(&mut self, look: bool) {
        if look {
            self.log.push("picture".into());
            self.s.look();
            self.fresh = true;
            self.shown = self.view()
        }
        let m = &self.m;
        assert_eq!(
            self.s.t.history(),
            if m.aside.is_some() { 0 } else { m.top() }
        );
        let first = m.top() - self.s.t.display_offset();
        let row = |row: &Row| row.iter().map(|c| c.0).collect::<Vec<_>>();
        let rows: Vec<_> = m.rows[first..first + ROWS].iter().map(row).collect();
        assert_eq!(rows, letters(&self.s.t), "the model is wrong");
        let copy = self.s.copy();
        let Some(marked) = &self.marked else {
            assert_eq!(copy, None);
            assert!(!look || self.s.turned().is_empty());
            return;
        };
        let place = marked.place(m);
        if let Some(at) = place {
            assert_eq!(copy.as_ref(), Some(&marked.text));
            self.kept += 1;
            if look {
                let view = first * COLS..(first + ROWS) * COLS;
                let cells = (at..at + marked.cells.len()).filter(|i| view.contains(i));
                let cells = cells.map(|i| (i / COLS - first, i % COLS));
                assert_eq!(self.s.turned(), cells.collect::<Vec<_>>());
                self.moved += u32::from(!self.s.turned().is_empty());
            }
        } else if copy.is_some() {
            // Other letters that say the same.
            assert_eq!(copy.as_ref(), Some(&marked.text));
            if look {
                let letters = |s: &str| s.replace([' ', '\n'], "");
                assert!(letters(&marked.text).contains(&letters(&self.s.shown())));
            }
        } else if look {
            assert_eq!(self.s.turned(), []);
            self.marked = None;
            self.ended += 1;
        }
    }
}
impl Drop for Walk {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{:#?}", &self.log[self.log.len().saturating_sub(12)..])
        }
    }
}
#[test]
fn a_copy_is_always_what_is_shown_as_selected() {
    let mut seen = (0, 0, 0, 0, 0);
    for seed in 0..60 {
        let mut w = Walk::new(seed);
        for _ in 0..120 {
            if w.any(3) == 0 {
                w.output()
            } else {
                w.mouse()
            }
            let look = w.any(2) == 0;
            w.check(look);
        }
        seen.0 += w.kept;
        seen.1 += w.moved;
        seen.2 += w.ended;
        seen.3 += w.waited;
        seen.4 += w.dragged;
    }
    let enough = seen.0 > 1000 && seen.1 > 300 && seen.2 > 50 && seen.3 > 5 && seen.4 > 5;
    assert!(enough, "{seen:?}");
}
