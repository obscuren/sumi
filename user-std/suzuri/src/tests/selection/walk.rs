//! Any output, any use of the mouse, any number of rows and pictures at any time, against a
//! simple screen in which each written letter is one of its own.
use super::*;
use std::collections::HashSet;

const COLS: usize = 7;
/// At first. Later there are 2 to 9.
const ROWS: usize = 6;
const HISTORY: usize = 5;

/// A letter, and which one it is.
type Cell = (char, u32);
type Row = Vec<Cell>;

#[derive(Default)]
struct Model {
    /// The history, then the screen.
    rows: Vec<Row>,
    /// How many rows the screen has.
    high: usize,
    /// The screen that a program has put aside, with its history and the row of its cursor.
    aside: Option<(Vec<Row>, usize)>,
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
        self.rows.len() - self.high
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
    /// Another number of rows, with the cursor in this row of the screen.
    fn resize(&mut self, high: usize, cursor: usize) {
        if let Some((mut rows, cursor)) = self.aside.take() {
            let cursor = self.change(&mut rows, high, cursor, HISTORY);
            self.aside = Some((rows, cursor))
        }
        let mut rows = std::mem::take(&mut self.rows);
        let history = if self.aside.is_some() { 0 } else { HISTORY };
        self.change(&mut rows, high, cursor, history);
        self.rows = rows;
        self.high = high
    }
    /// The rows go up as far as the cursor needs it, and what is below it is cut off. A higher
    /// screen gets rows from the history first. Returns the new row of the cursor.
    fn change(&mut self, rows: &mut Vec<Row>, high: usize, cursor: usize, history: usize) -> usize {
        let top = rows.len() - self.high;
        let up = (cursor + 1).saturating_sub(high);
        let new = if high < self.high {
            rows.truncate(top + up + high);
            top + up
        } else {
            top.saturating_sub(high - self.high)
        };
        while rows.len() < new + high {
            let blank = self.blank();
            rows.push(blank)
        }
        rows.drain(..new.saturating_sub(history));
        top + cursor - new
    }
    fn print(&mut self, mut row: usize, mut col: usize, text: &str) {
        for c in text.chars() {
            if col == COLS {
                let last = self.rows[self.top() + row][COLS - 1].1;
                self.wrapped.insert(last);
                col = 0;
                if row + 1 == self.high {
                    self.up(0, self.high, 1)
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
    /// It was too long to copy, and there was output since.
    lost: bool,
}
impl Marked {
    fn new(m: &Model, a: usize, b: usize, dragging: bool) -> Self {
        Self {
            cells: m.cells(a, b),
            text: m.text(a, b),
            col: a.min(b) % COLS,
            anchor: m.cells(a, a)[0].1,
            dragging,
            lost: false,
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
    told: u32,
    resized: u32,
    long: u32,
    ask: bool,
    /// The program may hold output back, so there may be no picture of what it wrote.
    held: bool,
}
impl Walk {
    fn new(seed: u64) -> Self {
        let mut s = Screen::new(COLS as u32, ROWS as u32);
        s.t.set_history(HISTORY);
        // It counts as a change of all rows, but nothing has changed.
        s.t.damage();
        // In every second walk most texts are too long to copy.
        if seed % 2 == 1 {
            s.p.max_copy = 3
        }
        let mut m = Model::default();
        m.high = ROWS;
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
            told: 0,
            resized: 0,
            long: 0,
            ask: false,
            held: false,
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
        let high = self.m.high;
        let (row, col) = (self.any(high), self.any(COLS));
        let n = 1 + self.any(3);
        let go = format!("\x1b[{};{}H", row + 1, col + 1);
        let from = self.any(high - 1);
        let to = from + 2 + self.any(high - from - 1);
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
                (row + 1..high).for_each(|row| self.m.erase(row, 0..COLS));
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
                self.m.up(row, high, n.min(high - row));
                format!("\x1b[{n}M")
            }
            13 => {
                self.m.down(row, high, n.min(high - row));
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
                self.m.up(0, high, 1);
                format!("\x1b[{high};1H\n")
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
                    self.m.up(0, high, last.map_or(least, |n| n + 1));
                }
                (0..high).for_each(|row| self.m.erase(row, 0..COLS));
                "\x1b[2J".into()
            }
            18 if n == 2 && self.m.aside.is_none() => {
                self.m.rows.drain(..top);
                "\x1b[3J".into()
            }
            19 if n == 1 => {
                self.marked = None;
                if let Some((rows, _)) = self.m.aside.take() {
                    self.m.rows = rows;
                    "\x1b[?1049l".into()
                } else {
                    let rows = (0..high).map(|_| self.m.blank()).collect();
                    self.m.aside = Some((std::mem::replace(&mut self.m.rows, rows), row));
                    "\x1b[?1049h".into()
                }
            }
            _ => "\x1b]4;1;rgb:12/34/56\x07\x07".into(),
        };
        // A program can hold back what comes next. What it has written before is there, but no
        // picture shows it. It can end one update and begin another in one go too.
        let (before, after) = match self.any(6) {
            0 => ("", "\x1b[?2026h"),
            1 => ("\x1b[?2026h", "\x1b[?2026l"),
            2 => ("", "\x1b[?2026l\x1b[?2026h"),
            _ => ("", ""),
        };
        // If it holds something back already, that ends first.
        let end = if self.held { "\x1b[?2026l" } else { "" };
        self.held = after.ends_with('h');
        let what = [end, before, &go, &what, after].concat();
        self.log.push(format!("{what:?}"));
        self.s.print(&what);
        self.lose()
    }
    /// A text that is too long to copy is not compared.
    fn lose(&mut self) {
        let max = self.s.p.max_copy;
        if let Some(marked) = &mut self.marked {
            marked.lost |= marked.text.len() > max
        }
    }
    fn resize(&mut self) {
        let high = 2 + (self.m.high - 1 + self.any(7)) % 8;
        let row = self.any(self.m.high);
        // The cursor decides how far the rows go up. A selection is where it was.
        self.log
            .push(format!("{high} rows, with the cursor in {row}"));
        let end = if std::mem::take(&mut self.held) {
            "\x1b[?2026l"
        } else {
            ""
        };
        self.s.print(&format!("{end}\x1b[{};1H", row + 1));
        self.m.resize(high, row);
        self.s.resize(COLS, high);
        self.s.t.set_history(HISTORY);
        self.lose();
        if let Some(marked) = &mut self.marked {
            marked.dragging = false;
            self.resized += u32::from(!marked.lost && marked.place(&self.m).is_some())
        }
        // The last picture is of another size. Somebody can ask before the next one.
        self.ask = false;
        self.check(false);
        self.check(true)
    }
    /// What is held back comes by itself after a time. Nobody knows when that is here, and it is
    /// output too, so it ends a text that is too long.
    fn timed_out(&mut self) -> bool {
        let long = |s: &Marked| s.text.len() > self.s.p.max_copy;
        let over = self.held && self.marked.as_ref().is_some_and(long);
        let over = over && self.s.p.selection.is_none();
        if over {
            self.marked = None
        }
        over
    }
    /// The selected text, also if it is too long to copy.
    fn copy(&self) -> Option<String> {
        match (&self.s.p.selection, &self.marked) {
            (Some(None), Some(marked)) if !marked.lost => self.s.t.selected_text(usize::MAX),
            _ => self.s.copy(),
        }
    }
    /// Where it is in the view.
    fn view(&self) -> Option<(usize, usize)> {
        let marked = self.marked.as_ref()?;
        let from = marked.place(&self.m)?;
        let first = (self.m.top() - self.s.t.display_offset()) * COLS;
        let to = (from + marked.cells.len() - 1).min(first + self.m.high * COLS - 1);
        let from = from.max(first);
        (from <= to).then(|| (from - first, to - first))
    }
    fn mouse(&mut self) {
        let at = (self.any(self.m.high), self.any(COLS));
        let row = self.m.top() - self.s.t.display_offset() + at.0;
        let here = row * COLS + at.1;
        let now = letters(&self.s.t);
        let old = self.copy();
        let fresh = std::mem::take(&mut self.fresh);
        let still = self.view() == self.shown;
        let was = self.s.t.selection();
        let what = self.any(8);
        self.log.push(format!("mouse {what} at {at:?}"));
        match what {
            0 => {
                let up = self.any(5) as i32 - 2;
                let from = self.s.t.display_offset();
                self.s.wheel(up);
                // It moves all rows, and so it ends a text that is too long too.
                if self.s.t.display_offset() != from && !self.held {
                    self.lose()
                }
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
                    assert_eq!(self.copy(), old);
                    return;
                }
                let new = Marked::new(&self.m, here, here, true);
                self.marked = (now[at.0] == self.s.seen[at.0]).then_some(new);
                self.shown = self.view();
                assert_eq!(self.copy(), self.marked.as_ref().map(|s| s.text.clone()));
            }
            n => {
                let end = n == 3;
                if end {
                    self.s.button(0, at);
                } else {
                    self.s.motion(at)
                }
                if self.timed_out() {
                    return;
                }
                let text = self.copy();
                let Some(marked) = &mut self.marked else {
                    return assert_eq!(text, None);
                };
                if !marked.dragging {
                    return assert_eq!(text, old);
                }
                marked.dragging = !end;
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
                    (a + first, b + first)
                        == (from.max(first), to.min(first + self.m.high * COLS - 1))
                }) && text.as_ref() == Some(&new.text)
                {
                    self.marked = Some(new);
                    self.shown = self.view()
                }
            }
        }
    }
    fn check(&mut self, look: bool) {
        let mut look = look;
        if look {
            self.log.push("picture".into());
            // While output is held back there is one only for another reason, such as the mouse.
            look = self.s.look() || !self.held;
        }
        if look {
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
        let rows: Vec<_> = m.rows[first..first + self.m.high].iter().map(row).collect();
        assert_eq!(rows, letters(&self.s.t), "the model is wrong");
        let copy = self.copy();
        // What somebody who asks gets, also before the next picture.
        self.ask = !self.ask;
        let noticed = look || self.ask;
        let told = noticed.then(|| told::told(&mut self.s));
        if self.timed_out() {
            return assert!(told.is_none_or(|told| told.is_none()));
        }
        let m = &self.m;
        let Some(marked) = &self.marked else {
            assert_eq!(copy, None);
            assert!(told.is_none_or(|told| told.is_none()));
            assert!(!look || self.s.turned().is_empty());
            return;
        };
        let place = marked.place(m).filter(|_| !marked.lost);
        if let Some(at) = place {
            assert_eq!(copy.as_ref(), Some(&marked.text));
            self.kept += 1;
            let (last, bottom) = (
                at + marked.cells.len() - 1,
                (first + self.m.high) * COLS - 1,
            );
            if let Some(told) = told {
                let right = (at <= bottom && last >= first * COLS).then(|| {
                    let from = at.max(first * COLS);
                    let above = if from > at { "…" } else { "" };
                    above.to_owned() + &m.text(from, last.min(bottom))
                });
                // The model does not take the end off a line that is cut by the lower edge.
                let trim = |s: String| {
                    let end = if last > bottom { s.trim_end() } else { &s };
                    end.to_owned()
                };
                self.long += u32::from(told.is_some() && marked.text.len() > self.s.p.max_copy);
                assert_eq!(told.map(|told| trim(told.0)), right.map(trim));
                self.told += u32::from(at < first * COLS && last >= first * COLS);
            }
            if look {
                let view = first * COLS..(first + self.m.high) * COLS;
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
        } else if noticed {
            assert_eq!(told, Some(None));
            assert!(!look || self.s.turned().is_empty());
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
    let mut seen = (0, 0, 0, 0, 0, 0);
    let mut more = (0, 0);
    for seed in 0..80 {
        let mut w = Walk::new(seed);
        for _ in 0..120 {
            if w.any(30) == 0 {
                w.resize()
            } else if w.any(3) == 0 {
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
        seen.5 += w.told;
        more.0 += w.resized;
        more.1 += w.long;
    }
    let enough = seen.0 > 1000 && seen.1 > 300 && seen.2 > 50 && seen.3 > 5 && seen.4 > 5;
    let enough = enough && seen.5 > 20 && more.0 > 20 && more.1 > 100;
    assert!(enough, "{seen:?} {more:?}");
}
